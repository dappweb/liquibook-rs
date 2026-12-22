//! Port of `test/unit/ut_immediate_or_cancel.cpp`: immediate-or-cancel and
//! fill-or-kill orders on both sides, with no, partial, full and multi-level
//! matches, checking fills, order states, book sizes and depth.

use std::collections::HashMap;

use liquibook::{
    DepthBook, DepthLevel, Event, Listener, Order, OrderBook, OrderConditions, OrderId, Price,
    Quantity, Side,
};

const IOC: OrderConditions = OrderConditions::IMMEDIATE_OR_CANCEL;
const FOK: OrderConditions = OrderConditions::FILL_OR_KILL;
const NO_CONDITIONS: OrderConditions = OrderConditions::NONE;

type Cost = u64;

/// `simple::OrderState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OrderState {
    New,
    Accepted,
    Complete,
    Cancelled,
}

/// The application-side state of a `simple::SimpleOrder`.
#[derive(Clone, Copy, Debug)]
struct SimpleOrder {
    state: OrderState,
    order_qty: Quantity,
    filled_qty: Quantity,
    filled_cost: Cost,
}

impl SimpleOrder {
    fn open_qty(&self) -> Quantity {
        self.order_qty.saturating_sub(self.filled_qty)
    }

    fn fill(&mut self, fill_qty: Quantity, fill_cost: Cost) {
        self.filled_qty += fill_qty;
        self.filled_cost += fill_cost;
        if self.open_qty() == 0 {
            self.state = OrderState::Complete;
        }
    }

    fn accept(&mut self) {
        if self.state == OrderState::New {
            self.state = OrderState::Accepted;
        }
    }

    fn cancel(&mut self) {
        if self.state != OrderState::Complete {
            self.state = OrderState::Cancelled;
        }
    }
}

/// Applies book events to the orders, as `SimpleOrderBook::perform_callback` does.
#[derive(Default)]
struct SimpleOrders {
    orders: HashMap<OrderId, SimpleOrder>,
    last_order_id: OrderId,
}

impl SimpleOrders {
    fn get_mut(&mut self, id: OrderId) -> &mut SimpleOrder {
        self.orders.get_mut(&id).expect("unknown order")
    }
}

impl Listener for SimpleOrders {
    fn on_event(&mut self, event: &Event) {
        match *event {
            Event::Accept { id, .. } | Event::AcceptStop { id } => self.get_mut(id).accept(),
            Event::Fill {
                inbound,
                matched,
                qty,
                price,
                ..
            } => {
                let fill_cost = qty * price;
                self.get_mut(matched).fill(qty, fill_cost);
                self.get_mut(inbound).fill(qty, fill_cost);
            }
            // The C++ book reports the dropped IOC remainder as a cancel.
            Event::Cancel { id, .. } | Event::CancelStop { id } | Event::Expire { id, .. } => {
                self.get_mut(id).cancel()
            }
            _ => {}
        }
    }
}

type SimpleOrderBook = OrderBook<(SimpleOrders, DepthBook<5>)>;

fn new_book() -> SimpleOrderBook {
    OrderBook::with_listener("XYZ", (SimpleOrders::default(), DepthBook::new()))
}

/// `SimpleOrder(is_buy, price, qty, stop_price, conditions)`.
fn new_order_ext(
    book: &mut SimpleOrderBook,
    is_buy: bool,
    price: Price,
    qty: Quantity,
    stop_price: Price,
    conditions: OrderConditions,
) -> Order {
    let orders = &mut book.listener_mut().0;
    orders.last_order_id += 1;
    let id = orders.last_order_id;
    orders.orders.insert(
        id,
        SimpleOrder {
            state: OrderState::New,
            order_qty: qty,
            filled_qty: 0,
            filled_cost: 0,
        },
    );
    let side = if is_buy { Side::Buy } else { Side::Sell };
    Order::limit(id, side, price, qty)
        .with_stop_price(stop_price)
        .with_conditions(conditions)
}

fn new_order(book: &mut SimpleOrderBook, is_buy: bool, price: Price, qty: Quantity) -> Order {
    new_order_ext(book, is_buy, price, qty, 0, NO_CONDITIONS)
}

fn simple(book: &SimpleOrderBook, order: &Order) -> SimpleOrder {
    book.listener().0.orders[&order.id]
}

/// `order_book.add(order, conditions)`: the book combines `conditions` with
/// the order's own conditions.
fn add_with(book: &mut SimpleOrderBook, order: &Order, conditions: OrderConditions) -> bool {
    book.add(&order.with_conditions(order.conditions | conditions))
}

fn add_and_verify(
    book: &mut SimpleOrderBook,
    order: &Order,
    match_expected: bool,
    complete_expected: bool,
    conditions: OrderConditions,
) -> bool {
    let matched = add_with(book, order, conditions);
    if matched == match_expected {
        let state = simple(book, order).state;
        if complete_expected {
            OrderState::Complete == state
        } else if conditions.intersects(OrderConditions::IMMEDIATE_OR_CANCEL) {
            OrderState::Cancelled == state
        } else {
            OrderState::Accepted == state
        }
    } else {
        false
    }
}

/// `FillCheck`: captures expectations at construction; `verify` is the C++
/// destructor check and must be called where the C++ scope ends.
struct FillCheck {
    id: OrderId,
    expected_filled_qty: Quantity,
    expected_open_qty: Quantity,
    expected_filled_cost: Cost,
    conditions: OrderConditions,
}

impl FillCheck {
    fn new(
        book: &SimpleOrderBook,
        order: &Order,
        filled_qty: Quantity,
        filled_cost: Cost,
        conditions: OrderConditions,
    ) -> Self {
        let o = simple(book, order);
        let expected_filled_qty = o.filled_qty + filled_qty;
        Self {
            id: order.id,
            expected_filled_qty,
            expected_open_qty: o.order_qty - expected_filled_qty,
            expected_filled_cost: o.filled_cost + filled_cost,
            conditions,
        }
    }

    fn verify(&self, book: &SimpleOrderBook) {
        let o = book.listener().0.orders[&self.id];
        assert_eq!(
            o.filled_qty, self.expected_filled_qty,
            "Unexpected filled quantity (order {})",
            self.id
        );
        assert_eq!(
            o.open_qty(),
            self.expected_open_qty,
            "Unexpected open quantity (order {})",
            self.id
        );
        assert_eq!(
            o.filled_cost, self.expected_filled_cost,
            "Unexpected filled cost (order {})",
            self.id
        );
        if o.state != OrderState::Complete && self.expected_open_qty == 0 {
            panic!(
                "Unexpected state with no open quantity (order {}): {:?}",
                self.id, o.state
            );
        } else if self.expected_open_qty != 0 {
            let ioc = self
                .conditions
                .intersects(OrderConditions::IMMEDIATE_OR_CANCEL);
            if o.state != OrderState::Accepted && !ioc {
                panic!(
                    "Unexpected state with open quantity (order {}): {:?}",
                    self.id, o.state
                );
            }
            if o.state != OrderState::Cancelled && ioc {
                panic!(
                    "Unexpected state for IOC with open quantity (order {}): {:?}",
                    self.id, o.state
                );
            }
        }
    }
}

/// Verify fill checks in C++ destructor order (reverse of declaration).
fn verify_fills(book: &SimpleOrderBook, checks: &[FillCheck]) {
    for fc in checks.iter().rev() {
        fc.verify(book);
    }
}

/// `DepthCheck`: walks the visible levels from the best one.
struct DepthCheck {
    next_bid: usize,
    next_ask: usize,
}

impl DepthCheck {
    fn new() -> Self {
        Self {
            next_bid: 0,
            next_ask: 0,
        }
    }

    fn verify_depth(level: &DepthLevel, price: Price, count: u32, qty: Quantity) -> bool {
        let mut matched = true;
        if level.price() != price {
            println!("Price {} expecting {}", level.price(), price);
            matched = false;
        }
        if level.order_count() != count {
            println!(
                "Level: {} Count {} expecting {}",
                level.price(),
                level.order_count(),
                count
            );
            matched = false;
        }
        if level.aggregate_qty() != qty {
            println!(
                "Level: {} Quantity {} expecting {}",
                level.price(),
                level.aggregate_qty(),
                qty
            );
            matched = false;
        }
        // N/A: the C++ `level.is_excess()` check has no counterpart; Rust
        // keeps excess levels in separate maps, so a visible slot is never excess.
        matched
    }

    fn verify_bid(
        &mut self,
        book: &SimpleOrderBook,
        price: Price,
        count: u32,
        qty: Quantity,
    ) -> bool {
        let level = book.listener().1.depth().bid_levels()[self.next_bid];
        self.next_bid += 1;
        Self::verify_depth(&level, price, count, qty)
    }

    fn verify_ask(
        &mut self,
        book: &SimpleOrderBook,
        price: Price,
        count: u32,
        qty: Quantity,
    ) -> bool {
        let level = book.listener().1.depth().ask_levels()[self.next_ask];
        self.next_ask += 1;
        Self::verify_depth(&level, price, count, qty)
    }

    fn reset(&mut self) {
        self.next_bid = 0;
        self.next_ask = 0;
    }
}

#[test]
fn ioc_from_order_cancels_unfilled_remainder() {
    let mut order_book = new_book();
    let ask = new_order(&mut order_book, false, 1250, 40);
    let bid = new_order_ext(
        &mut order_book,
        true,
        1250,
        100,
        0,
        OrderConditions::IMMEDIATE_OR_CANCEL,
    );

    assert!(!order_book.add(&ask));
    assert!(order_book.add(&bid));
    assert_eq!(simple(&order_book, &bid).filled_qty, 40);
    assert_eq!(simple(&order_book, &bid).state, OrderState::Cancelled);
    assert_eq!(order_book.bid_count(), 0);
}

#[test]
fn aon_from_order_combines_with_explicit_ioc() {
    let mut order_book = new_book();
    let ask = new_order(&mut order_book, false, 1250, 40);
    let bid = new_order_ext(
        &mut order_book,
        true,
        1250,
        100,
        0,
        OrderConditions::ALL_OR_NONE,
    );

    assert!(!order_book.add(&ask));
    assert!(!add_with(
        &mut order_book,
        &bid,
        OrderConditions::IMMEDIATE_OR_CANCEL
    ));
    assert_eq!(simple(&order_book, &ask).open_qty(), 40);
    assert_eq!(simple(&order_book, &bid).filled_qty, 0);
    assert_eq!(simple(&order_book, &bid).state, OrderState::Cancelled);
    assert_eq!(order_book.bid_count(), 0);
}

#[test]
fn ioc_bid_no_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let _ask0 = new_order(&mut order_book, false, 1250, 100);
    let bid0 = new_order(&mut order_book, true, 1250, 100);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // No Match - will cancel order
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 0, 0, IOC);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        // let fc3 = FillCheck::new(&order_book, &ask0, 0, 0, NO_CONDITIONS);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &bid0, false, false, IOC));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn ioc_bid_partial_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1250, 100);
    let bid0 = new_order(&mut order_book, true, 1250, 300);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask0,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(3, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1250, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // Partial Match - will cancel order
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 100, 125000, IOC);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 100, 125000, NO_CONDITIONS);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &bid0, true, false, IOC));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn ioc_bid_full_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1250, 400);
    let bid0 = new_order(&mut order_book, true, 1250, 300);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask0,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(3, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1250, 1, 400));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // Full Match - will complete order
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 300, 1250 * 300, IOC);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 300, 1250 * 300, NO_CONDITIONS);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &bid0, true, true, IOC));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(3, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1250, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn ioc_bid_multi_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1250, 400);
    let bid0 = new_order(&mut order_book, true, 1251, 500);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask0,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(3, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1250, 1, 400));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // Full Match - will complete order
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 500, 625100, IOC);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 400, 1250 * 400, NO_CONDITIONS);
        let fc4 = FillCheck::new(&order_book, &ask1, 100, 1251 * 100, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &bid0, true, true, IOC));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(1, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn fok_bid_no_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let _ask0 = new_order(&mut order_book, false, 1250, 100);
    let bid0 = new_order(&mut order_book, true, 1250, 100);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // No Match - will cancel order
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 0, 0, FOK);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        // let fc3 = FillCheck::new(&order_book, &ask0, 0, 0, NO_CONDITIONS);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &bid0, false, false, FOK));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn fok_bid_partial_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1250, 100);
    let bid0 = new_order(&mut order_book, true, 1250, 300);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask0,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(3, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1250, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // Partial Match - will not fill and will cancel order
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 0, 0, FOK);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 0, 0, NO_CONDITIONS);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &bid0, false, false, FOK));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(3, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1250, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn fok_bid_full_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1250, 400);
    let bid0 = new_order(&mut order_book, true, 1250, 300);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask0,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(3, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1250, 1, 400));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // Full Match - will complete order
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 300, 1250 * 300, FOK);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 300, 1250 * 300, NO_CONDITIONS);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &bid0, true, true, FOK));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(3, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1250, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn fok_bid_multi_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1250, 400);
    let bid0 = new_order(&mut order_book, true, 1251, 500);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask0,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(3, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1250, 1, 400));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // Full Match - will complete order
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 500, 625100, FOK);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 400, 1250 * 400, NO_CONDITIONS);
        let fc4 = FillCheck::new(&order_book, &ask1, 100, 1251 * 100, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &bid0, true, true, FOK));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(1, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn ioc_ask_no_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1250, 100);
    let _bid0 = new_order(&mut order_book, true, 1250, 100);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // No Match - will cancel order
    {
        // let fc0 = FillCheck::new(&order_book, &bid0, 0, 0, NO_CONDITIONS);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 0, 0, IOC);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &ask0, false, false, IOC));
        verify_fills(&order_book, &[fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn ioc_ask_partial_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1250, 300);
    let bid0 = new_order(&mut order_book, true, 1250, 100);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid0,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(3, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1250, 1, 100));
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // Partial Match - will cancel order
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 100, 125000, NO_CONDITIONS);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 100, 125000, IOC);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &ask0, true, false, IOC));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn ioc_ask_full_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1250, 300);
    let bid0 = new_order(&mut order_book, true, 1250, 300);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid0,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(3, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1250, 1, 300));
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // Full match
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 300, 1250 * 300, NO_CONDITIONS);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 300, 1250 * 300, IOC);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &ask0, true, true, IOC));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn ioc_ask_multi_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1249, 400);
    let bid0 = new_order(&mut order_book, true, 1250, 300);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid0,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(3, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1250, 1, 300));
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // Full match
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 300, 1250 * 300, NO_CONDITIONS);
        let fc1 = FillCheck::new(&order_book, &bid1, 100, 1249 * 100, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 400, 499900, IOC);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &ask0, true, true, IOC));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(1, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn fok_ask_no_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1250, 100);
    let _bid0 = new_order(&mut order_book, true, 1250, 100);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // No Match - will cancel order
    {
        // let fc0 = FillCheck::new(&order_book, &bid0, 0, 0, NO_CONDITIONS);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 0, 0, FOK);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &ask0, false, false, FOK));
        verify_fills(&order_book, &[fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn fok_ask_partial_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1250, 300);
    let bid0 = new_order(&mut order_book, true, 1250, 100);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid0,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(3, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1250, 1, 100));
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // Partial Match - will not fill and will cancel order
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 0, 0, NO_CONDITIONS);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 0, 0, FOK);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &ask0, false, false, FOK));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(3, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1250, 1, 100));
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn fok_ask_full_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1250, 300);
    let bid0 = new_order(&mut order_book, true, 1250, 300);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid0,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(3, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1250, 1, 300));
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // Full Match
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 300, 1250 * 300, NO_CONDITIONS);
        let fc1 = FillCheck::new(&order_book, &bid1, 0, 0, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 300, 1250 * 300, FOK);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &ask0, true, true, FOK));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(2, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}

#[test]
fn fok_ask_multi_match() {
    let mut order_book = new_book();
    let ask2 = new_order(&mut order_book, false, 1252, 100);
    let ask1 = new_order(&mut order_book, false, 1251, 100);
    let ask0 = new_order(&mut order_book, false, 1249, 400);
    let bid0 = new_order(&mut order_book, true, 1250, 300);
    let bid1 = new_order(&mut order_book, true, 1249, 100);
    let bid2 = new_order(&mut order_book, true, 1248, 100);

    // No match
    assert!(add_and_verify(
        &mut order_book,
        &ask1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &ask2,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid0,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid1,
        false,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut order_book,
        &bid2,
        false,
        false,
        NO_CONDITIONS
    ));

    // Verify sizes
    assert_eq!(3, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&order_book, 1250, 1, 300));
    assert!(dc.verify_bid(&order_book, 1249, 1, 100));
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));

    // Full match
    {
        let fc0 = FillCheck::new(&order_book, &bid0, 300, 1250 * 300, NO_CONDITIONS);
        let fc1 = FillCheck::new(&order_book, &bid1, 100, 1249 * 100, NO_CONDITIONS);
        let fc2 = FillCheck::new(&order_book, &bid2, 0, 0, NO_CONDITIONS);
        let fc3 = FillCheck::new(&order_book, &ask0, 400, 499900, FOK);
        let fc4 = FillCheck::new(&order_book, &ask1, 0, 0, NO_CONDITIONS);
        let fc5 = FillCheck::new(&order_book, &ask2, 0, 0, NO_CONDITIONS);
        assert!(add_and_verify(&mut order_book, &ask0, true, true, FOK));
        verify_fills(&order_book, &[fc0, fc1, fc2, fc3, fc4, fc5]);
    }

    // Verify sizes
    assert_eq!(1, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&order_book, 1248, 1, 100));
    assert!(dc.verify_ask(&order_book, 1251, 1, 100));
    assert!(dc.verify_ask(&order_book, 1252, 1, 100));
}
