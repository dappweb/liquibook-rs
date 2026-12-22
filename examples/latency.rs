//! Per-order insert latency, a port of `test/latency/lt_order_book.cpp`.
//!
//! The order stream comes from the C library's `srand`/`rand`, seeded with
//! the order count as in the C++ test, so both programs insert the same
//! orders when run on the same platform. The output is the same: one line
//! per order with the nanoseconds between consecutive timestamps, each taken
//! just before an `add` (the last one after the final `add`).
//!
//! Usage: cargo run --release --example latency [orders]

use std::os::raw::{c_int, c_uint};
use std::time::Instant;

use liquibook::{DepthBook, Event, Listener, Order, OrderBook, Side};

extern "C" {
    fn srand(seed: c_uint);
    fn rand() -> c_int;
}

fn c_rand() -> u64 {
    // SAFETY: `rand` has no preconditions; this program is single-threaded.
    unsafe { rand() as u64 }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OrderState {
    New,
    Accepted,
    Complete,
    Cancelled,
}

/// Application-side order record, updated from book events the way
/// `SimpleOrderBook::perform_callback` updates each `SimpleOrder`.
#[derive(Clone, Copy)]
struct SimpleOrder {
    state: OrderState,
    order_qty: u64,
    filled_qty: u64,
    filled_cost: u64,
}

impl SimpleOrder {
    fn accept(&mut self) {
        if self.state == OrderState::New {
            self.state = OrderState::Accepted;
        }
    }

    fn fill(&mut self, qty: u64, cost: u64) {
        self.filled_qty += qty;
        self.filled_cost += cost;
        if self.filled_qty >= self.order_qty {
            self.state = OrderState::Complete;
        }
    }

    fn cancel(&mut self) {
        if self.state != OrderState::Complete {
            self.state = OrderState::Cancelled;
        }
    }
}

/// The `SimpleOrderBook` part of the C++ book: order state tracking.
struct SimpleOrders {
    orders: Vec<SimpleOrder>,
    fill_id: u32,
}

impl SimpleOrders {
    fn new(orders: &[Order]) -> Self {
        Self {
            orders: orders
                .iter()
                .map(|o| SimpleOrder {
                    state: OrderState::New,
                    order_qty: o.qty,
                    filled_qty: 0,
                    filled_cost: 0,
                })
                .collect(),
            fill_id: 0,
        }
    }
}

impl Listener for SimpleOrders {
    fn on_event(&mut self, event: &Event) {
        match *event {
            Event::Accept { id, .. } | Event::AcceptStop { id } => self.orders[id as usize].accept(),
            Event::Fill {
                inbound,
                matched,
                qty,
                price,
                ..
            } => {
                self.fill_id += 1;
                let cost = qty * price;
                self.orders[matched as usize].fill(qty, cost);
                self.orders[inbound as usize].fill(qty, cost);
            }
            Event::Cancel { id, .. } | Event::CancelStop { id } => self.orders[id as usize].cancel(),
            _ => {}
        }
    }
}

/// `SimpleOrderBook<SIZE>`: a depth book plus order state tracking.
type SimpleOrderBook<const SIZE: usize> = OrderBook<(DepthBook<SIZE>, SimpleOrders)>;

fn simple_order_book<const SIZE: usize>(orders: &[Order]) -> SimpleOrderBook<SIZE> {
    OrderBook::with_listener("", (DepthBook::new(), SimpleOrders::new(orders)))
}

fn build_histogram(timestamps: &[Instant]) {
    println!("Latency (ns) ");
    for pair in timestamps.windows(2) {
        println!("{}", pair[1].duration_since(pair[0]).as_nanos());
    }
}

fn run_test<L: Listener>(order_book: &mut OrderBook<L>, orders: &[Order], timestamps: &mut Vec<Instant>) {
    for order in orders {
        // Take timestamp at start of each order
        timestamps.push(Instant::now());
        order_book.add(order);
    }
    // Take timestamp at end
    timestamps.push(Instant::now());
}

fn build_and_run_test<L: Listener>(
    num_to_try: u32,
    dry_run: bool,
    make_book: impl FnOnce(&[Order]) -> OrderBook<L>,
) {
    let orders: Vec<Order> = (0..num_to_try)
        .map(|i| {
            let is_buy = i % 2 == 0;
            let delta = if is_buy { 1880 } else { 1884 };
            // ASK 1884..=1893, the first six crossable;
            // BID 1880..=1889, the top six crossable.
            let price = c_rand() % 10 + delta;
            let qty = (c_rand() % 10 + 1) * 100;
            let side = if is_buy { Side::Buy } else { Side::Sell };
            Order::limit(i as u64, side, price, qty)
        })
        .collect();
    let mut order_book = make_book(&orders);
    let mut timestamps = Vec::with_capacity(orders.len() + 1);

    run_test(&mut order_book, &orders, &mut timestamps);
    println!(" - complete!");
    if !dry_run {
        println!("Building histogram");
        build_histogram(&timestamps);
    }
}

fn main() {
    let num_to_try = std::env::args()
        .nth(1)
        .and_then(|a| a.parse::<u32>().ok())
        .filter(|&n| n != 0)
        .unwrap_or(10000);
    println!("{num_to_try} order latency test of order book");
    // SAFETY: `srand` has no preconditions; this program is single-threaded.
    unsafe { srand(num_to_try) };

    println!("starting dry run");
    build_and_run_test(num_to_try, true, simple_order_book::<5>);

    println!("testing order book with depth");
    build_and_run_test(num_to_try, false, simple_order_book::<5>);

    println!("testing order book with bbo");
    build_and_run_test(num_to_try, false, simple_order_book::<1>);

    println!("testing order book without depth");
    build_and_run_test(num_to_try, false, |_| OrderBook::new(""));
}
