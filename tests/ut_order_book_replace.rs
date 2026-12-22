//! Port of the cancel, restore, replace and multi-level fill cases of
//! `test/unit/ut_order_book.cpp`. A local `Tracker` listener mirrors the
//! C++ `SimpleOrderBook::perform_callback` updates of `SimpleOrder` state,
//! so order state, quantities and fill cost can be checked as in C++.

use std::collections::HashMap;

use liquibook::{
    ChangeId, DepthBook, DepthLevel, Event, Listener, Order, OrderBook, OrderId, Price, Quantity,
    Side, PRICE_UNCHANGED, SIZE_UNCHANGED,
};

type Cost = u64;
type Book = OrderBook<(Tracker, DepthBook<5>)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    New,
    Accepted,
    Complete,
    Cancelled,
}

/// Mirror of the C++ `SimpleOrder` state kept outside the book.
#[derive(Clone, Copy, Debug)]
struct SimpleOrder {
    state: State,
    order_qty: Quantity,
    price: Price,
    filled_qty: Quantity,
    filled_cost: Cost,
}

impl SimpleOrder {
    fn new(price: Price, qty: Quantity) -> Self {
        Self {
            state: State::New,
            order_qty: qty,
            price,
            filled_qty: 0,
            filled_cost: 0,
        }
    }

    fn open_qty(&self) -> Quantity {
        self.order_qty.saturating_sub(self.filled_qty)
    }

    fn accept(&mut self) {
        if self.state == State::New {
            self.state = State::Accepted;
        }
    }

    fn fill(&mut self, qty: Quantity, cost: Cost) {
        self.filled_qty += qty;
        self.filled_cost += cost;
        if self.open_qty() == 0 {
            self.state = State::Complete;
        }
    }

    fn cancel(&mut self) {
        if self.state != State::Complete {
            self.state = State::Cancelled;
        }
    }

    fn replace(&mut self, size_delta: i64, new_price: Price) {
        if self.state == State::Accepted {
            self.order_qty = self.order_qty.saturating_add_signed(size_delta);
            self.price = new_price;
        }
    }
}

#[derive(Default)]
struct Tracker {
    orders: HashMap<OrderId, SimpleOrder>,
}

impl Listener for Tracker {
    fn on_event(&mut self, event: &Event) {
        match *event {
            Event::Accept { id, price, qty, .. } => self
                .orders
                .entry(id)
                .or_insert_with(|| SimpleOrder::new(price, qty))
                .accept(),
            Event::Fill {
                inbound,
                matched,
                qty,
                price,
                ..
            } => {
                let cost = qty * price;
                self.orders
                    .get_mut(&matched)
                    .expect("matched order tracked")
                    .fill(qty, cost);
                self.orders
                    .get_mut(&inbound)
                    .expect("inbound order tracked")
                    .fill(qty, cost);
            }
            Event::Cancel { id, .. } | Event::CancelStop { id } => {
                if let Some(o) = self.orders.get_mut(&id) {
                    o.cancel();
                }
            }
            Event::Replace {
                id,
                size_delta,
                new_price,
                ..
            } => {
                if let Some(o) = self.orders.get_mut(&id) {
                    o.replace(size_delta, new_price);
                }
            }
            _ => {}
        }
    }
}

fn book() -> Book {
    OrderBook::with_listener("XYZ", (Tracker::default(), DepthBook::new()))
}

fn buy(id: OrderId, price: Price, qty: Quantity) -> Order {
    Order::limit(id, Side::Buy, price, qty)
}

fn sell(id: OrderId, price: Price, qty: Quantity) -> Order {
    Order::limit(id, Side::Sell, price, qty)
}

/// The `SimpleOrder` view of `order`; untracked orders are still new.
fn simple(b: &Book, order: &Order) -> SimpleOrder {
    b.listener()
        .0
        .orders
        .get(&order.id)
        .copied()
        .unwrap_or_else(|| SimpleOrder::new(order.price, order.qty))
}

fn add_and_verify(
    b: &mut Book,
    order: &Order,
    match_expected: bool,
    complete_expected: bool,
) -> bool {
    let matched = b.add(order);
    if matched != match_expected {
        return false;
    }
    let state = simple(b, order).state;
    if complete_expected {
        state == State::Complete
    } else {
        state == State::Accepted
    }
}

fn cancel_and_verify(b: &mut Book, order: &Order, expected_state: State) -> bool {
    b.cancel(order);
    simple(b, order).state == expected_state
}

fn replace_and_verify(b: &mut Book, order: &mut Order, size_change: i64, new_price: Price) -> bool {
    replace_and_verify_state(b, order, size_change, new_price, State::Accepted, 0)
}

fn replace_and_verify_state(
    b: &mut Book,
    order: &mut Order,
    size_change: i64,
    new_price: Price,
    expected_state: State,
    match_qty: Quantity,
) -> bool {
    let before = simple(b, order);
    let expected_order_qty = before.order_qty as i64 + size_change;
    let expected_open_qty = before.open_qty() as i64 + size_change - match_qty as i64;
    let expected_price = if new_price == PRICE_UNCHANGED {
        before.price
    } else {
        new_price
    };

    b.replace(order, size_change, new_price);

    let after = simple(b, order);
    let mut correct = true;
    if expected_state != after.state {
        correct = false;
        eprintln!("State {:?}", after.state);
    }
    if expected_order_qty != after.order_qty as i64 {
        correct = false;
        eprintln!("Order Qty {}", after.order_qty);
    }
    if expected_open_qty != after.open_qty() as i64 {
        correct = false;
        eprintln!("Open Qty {}", after.open_qty());
    }
    if expected_price != after.price {
        correct = false;
        eprintln!("Price {}", after.price);
    }
    correct
}

/// C++ `FillCheck`: captures expectations at construction; `verify` plays
/// the role of the destructor.
struct FillCheck {
    id: OrderId,
    expected_filled_qty: Quantity,
    expected_open_qty: Quantity,
    expected_filled_cost: Cost,
}

impl FillCheck {
    fn new(b: &Book, order: &Order, filled_qty: Quantity, filled_cost: Cost) -> Self {
        let o = simple(b, order);
        let expected_filled_qty = o.filled_qty + filled_qty;
        Self {
            id: order.id,
            expected_filled_qty,
            expected_open_qty: o.order_qty - expected_filled_qty,
            expected_filled_cost: o.filled_cost + filled_cost,
        }
    }

    fn verify(&self, b: &Book) {
        let o = b.listener().0.orders[&self.id];
        assert_eq!(
            self.expected_filled_qty, o.filled_qty,
            "Unexpected filled quantity for order {}",
            self.id
        );
        assert_eq!(
            self.expected_open_qty,
            o.open_qty(),
            "Unexpected open quantity for order {}",
            self.id
        );
        assert_eq!(
            self.expected_filled_cost, o.filled_cost,
            "Unexpected filled cost for order {}",
            self.id
        );
        if self.expected_open_qty == 0 {
            assert_eq!(
                State::Complete,
                o.state,
                "Unexpected state with no open quantity for order {}",
                self.id
            );
        } else {
            assert_eq!(
                State::Accepted,
                o.state,
                "Unexpected state with open quantity for order {}",
                self.id
            );
        }
    }
}

/// C++ `DepthCheck`: walks the visible depth levels in order.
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

    fn reset(&mut self) {
        self.next_bid = 0;
        self.next_ask = 0;
    }

    // N/A: the C++ check also fails on `level.is_excess()`; Rust depth levels
    // in the visible slots are never excess, so there is nothing to check.
    fn verify_depth(level: &DepthLevel, price: Price, count: u32, qty: Quantity) -> bool {
        let mut matched = true;
        if level.price() != price {
            eprintln!("Price {} expecting {}", level.price(), price);
            matched = false;
        }
        if level.order_count() != count {
            eprintln!(
                "Level: {} Count {} expecting {}",
                level.price(),
                level.order_count(),
                count
            );
            matched = false;
        }
        if level.aggregate_qty() != qty {
            eprintln!(
                "Level: {} Quantity {} expecting {}",
                level.price(),
                level.aggregate_qty(),
                qty
            );
            matched = false;
        }
        matched
    }

    fn verify_bid(&mut self, b: &Book, price: Price, count: u32, qty: Quantity) -> bool {
        let level = b.listener().1.depth().bid_levels()[self.next_bid];
        self.next_bid += 1;
        Self::verify_depth(&level, price, count, qty)
    }

    fn verify_ask(&mut self, b: &Book, price: Price, count: u32, qty: Quantity) -> bool {
        let level = b.listener().1.depth().ask_levels()[self.next_ask];
        self.next_ask += 1;
        Self::verify_depth(&level, price, count, qty)
    }

    fn bids(&mut self, b: &Book, expected: &[(Price, u32, Quantity)]) {
        for (i, &(price, count, qty)) in expected.iter().enumerate() {
            assert!(
                self.verify_bid(b, price, count, qty),
                "bid level {i} mismatch"
            );
        }
    }

    fn asks(&mut self, b: &Book, expected: &[(Price, u32, Quantity)]) {
        for (i, &(price, count, qty)) in expected.iter().enumerate() {
            assert!(
                self.verify_ask(b, price, count, qty),
                "ask level {i} mismatch"
            );
        }
    }
}

/// C++ `test::ChangedChecker<5>`.
struct ChangedChecker {
    last_change: ChangeId,
}

impl ChangedChecker {
    fn new(b: &Book) -> Self {
        Self {
            last_change: b.listener().1.depth().last_change(),
        }
    }

    fn reset(&mut self, b: &Book) {
        self.last_change = b.listener().1.depth().last_change();
    }

    fn verify_side(&self, levels: &[DepthLevel; 5], expected: [bool; 5]) -> bool {
        let mut matched = true;
        for (i, (level, &exp)) in levels.iter().zip(expected.iter()).enumerate() {
            if level.changed_since(self.last_change) != exp {
                matched = false;
                if exp {
                    eprintln!("expected change level[{i}] {}", level.price());
                } else {
                    eprintln!("unexpected change level[{i}] {}", level.price());
                }
            }
        }
        matched
    }

    fn verify_bid_changed(&self, b: &Book, expected: [bool; 5]) -> bool {
        self.verify_side(b.listener().1.depth().bid_levels(), expected)
    }

    fn verify_ask_changed(&self, b: &Book, expected: [bool; 5]) -> bool {
        self.verify_side(b.listener().1.depth().ask_levels(), expected)
    }
}

/// Resting bids as (price, id), in book order.
fn bid_entries(b: &Book) -> Vec<(Price, OrderId)> {
    b.bids().map(|o| (o.price, o.id)).collect()
}

/// Resting asks as (price, id), in book order.
fn ask_entries(b: &Book) -> Vec<(Price, OrderId)> {
    b.asks().map(|o| (o.price, o.id)).collect()
}

const T: bool = true;
const F: bool = false;

#[test]
fn cancel_bid() {
    let mut b = book();
    let ask2 = sell(12, 1252, 100);
    let ask1 = sell(11, 1251, 100);
    let ask0 = sell(10, 1251, 100);
    let bid0 = buy(0, 1250, 100);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));
    assert!(add_and_verify(&mut b, &ask2, false, false));

    // Verify sizes
    assert_eq!(1, b.bid_count());
    assert_eq!(3, b.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_ask(&b, 1251, 2, 200));
    assert!(dc.verify_ask(&b, 1252, 1, 100));

    // Cancel bid
    assert!(cancel_and_verify(&mut b, &bid0, State::Cancelled));

    // Cancel correctness
    assert!(cancel_and_verify(&mut b, &ask1, State::Cancelled));
    assert!(cancel_and_verify(&mut b, &ask1, State::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 0, 0, 0));
    assert!(dc.verify_ask(&b, 1251, 1, 100));
    assert!(dc.verify_ask(&b, 1252, 1, 100));

    // Verify sizes
    assert_eq!(0, b.bid_count());
    assert_eq!(2, b.ask_count());
}

#[test]
fn cancel_ask_and_match() {
    let mut b = book();
    let ask1 = sell(11, 1252, 100);
    let ask0 = sell(10, 1251, 100);
    let bid2 = buy(2, 1252, 100);
    let bid0 = buy(0, 1250, 100);
    let bid1 = buy(1, 1250, 100);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify sizes
    assert_eq!(2, b.bid_count());
    assert_eq!(2, b.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1250, 2, 200));
    assert!(dc.verify_ask(&b, 1251, 1, 100));
    assert!(dc.verify_ask(&b, 1252, 1, 100));

    // Cancel bid
    assert!(cancel_and_verify(&mut b, &ask0, State::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1250, 2, 200));
    assert!(dc.verify_ask(&b, 1252, 1, 100));
    assert!(dc.verify_ask(&b, 0, 0, 0));

    // Match - partial
    {
        let fc1 = FillCheck::new(&b, &bid2, 100, 1252 * 100);
        let fc2 = FillCheck::new(&b, &ask1, 100, 1252 * 100);
        assert!(add_and_verify(&mut b, &bid2, true, true));
        fc2.verify(&b);
        fc1.verify(&b);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1250, 2, 200));
    assert!(dc.verify_ask(&b, 0, 0, 0));

    // Cancel bid
    assert!(cancel_and_verify(&mut b, &bid0, State::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_ask(&b, 0, 0, 0));

    // Verify sizes
    assert_eq!(1, b.bid_count());
    assert_eq!(0, b.ask_count());
}

#[test]
fn cancel_bid_fail() {
    let mut b = book();
    let ask0 = sell(10, 1251, 100);
    let ask1 = sell(11, 1250, 100);
    let bid0 = buy(0, 1250, 100);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));

    // Verify sizes
    assert_eq!(1, b.bid_count());
    assert_eq!(1, b.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&b, 1251, 1, 100));
    assert!(dc.verify_ask(&b, 0, 0, 0));
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_bid(&b, 0, 0, 0));

    // Match - complete
    {
        let fc1 = FillCheck::new(&b, &ask1, 100, 125000);
        let fc2 = FillCheck::new(&b, &bid0, 100, 125000);
        assert!(add_and_verify(&mut b, &ask1, true, true));
        fc2.verify(&b);
        fc1.verify(&b);
    }

    // Verify sizes
    assert_eq!(0, b.bid_count());
    assert_eq!(1, b.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&b, 1251, 1, 100));
    assert!(dc.verify_ask(&b, 0, 0, 0));
    assert!(dc.verify_bid(&b, 0, 0, 0));

    // Cancel a filled order
    assert!(cancel_and_verify(&mut b, &bid0, State::Complete));

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&b, 1251, 1, 100));
    assert!(dc.verify_ask(&b, 0, 0, 0));
    assert!(dc.verify_bid(&b, 0, 0, 0));
}

#[test]
fn cancel_ask_fail() {
    let mut b = book();
    let ask1 = sell(11, 1252, 100);
    let ask0 = sell(10, 1251, 100);
    let bid1 = buy(1, 1251, 100);
    let bid0 = buy(0, 1250, 100);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify sizes
    assert_eq!(1, b.bid_count());
    assert_eq!(2, b.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&b, 1251, 1, 100));
    assert!(dc.verify_ask(&b, 1252, 1, 100));
    assert!(dc.verify_ask(&b, 0, 0, 0));
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_bid(&b, 0, 0, 0));

    // Match - complete
    {
        let fc1 = FillCheck::new(&b, &bid1, 100, 125100);
        let fc2 = FillCheck::new(&b, &ask0, 100, 125100);
        assert!(add_and_verify(&mut b, &bid1, true, true));
        fc2.verify(&b);
        fc1.verify(&b);
    }

    // Verify sizes
    assert_eq!(1, b.bid_count());
    assert_eq!(1, b.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&b, 1252, 1, 100));
    assert!(dc.verify_ask(&b, 0, 0, 0));
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_bid(&b, 0, 0, 0));

    // Cancel a filled order
    assert!(cancel_and_verify(&mut b, &ask0, State::Complete));

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&b, 1252, 1, 100));
    assert!(dc.verify_ask(&b, 0, 0, 0));
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_bid(&b, 0, 0, 0));
}

/// Shared setup of the restore cases: 11 asks (ids 100..) and 13 bids
/// (ids 0..), added asks first, with the initial size and depth checks.
fn restore_book() -> (Book, Vec<Order>, Vec<Order>, DepthCheck) {
    let mut b = book();
    let asks: Vec<Order> = [
        (1250, 500),
        (1251, 400),
        (1252, 100),
        (1252, 200),
        (1254, 300),
        (1255, 200),
        (1255, 500),
        (1256, 100),
        (1256, 100),
        (1257, 700),
        (1258, 600),
    ]
    .iter()
    .enumerate()
    .map(|(i, &(p, q))| sell(100 + i as OrderId, p, q))
    .collect();
    let bids: Vec<Order> = [
        (1249, 100),
        (1249, 200),
        (1249, 200),
        (1248, 400),
        (1246, 600),
        (1246, 500),
        (1245, 200),
        (1245, 100),
        (1245, 200),
        (1244, 700),
        (1244, 300),
        (1242, 300),
        (1241, 400),
    ]
    .iter()
    .enumerate()
    .map(|(i, &(p, q))| buy(i as OrderId, p, q))
    .collect();

    // No match
    for ask in &asks {
        assert!(add_and_verify(&mut b, ask, false, false));
    }
    for bid in &bids {
        assert!(add_and_verify(&mut b, bid, false, false));
    }

    // Verify sizes
    assert_eq!(13, b.bid_count());
    assert_eq!(11, b.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    dc.bids(
        &b,
        &[
            (1249, 3, 500),
            (1248, 1, 400),
            (1246, 2, 1100),
            (1245, 3, 500),
            (1244, 2, 1000),
        ],
    );
    dc.asks(
        &b,
        &[
            (1250, 1, 500),
            (1251, 1, 400),
            (1252, 2, 300),
            (1254, 1, 300),
            (1255, 2, 700),
        ],
    );
    (b, asks, bids, dc)
}

#[test]
fn cancel_bid_restore() {
    let (mut b, _asks, bids, mut dc) = restore_book();
    let initial_asks = [
        (1250, 1, 500),
        (1251, 1, 400),
        (1252, 2, 300),
        (1254, 1, 300),
        (1255, 2, 700),
    ];

    // Cancel a bid level (erase)
    assert!(cancel_and_verify(&mut b, &bids[3], State::Cancelled));

    // Verify depth
    dc.reset();
    dc.bids(
        &b,
        &[
            (1249, 3, 500),
            (1246, 2, 1100),
            (1245, 3, 500),
            (1244, 2, 1000),
            (1242, 1, 300), // Restored
        ],
    );
    dc.asks(&b, &initial_asks);

    // Cancel common bid levels (not erased)
    assert!(cancel_and_verify(&mut b, &bids[7], State::Cancelled));
    assert!(cancel_and_verify(&mut b, &bids[4], State::Cancelled));

    // Verify depth
    dc.reset();
    dc.bids(
        &b,
        &[
            (1249, 3, 500),
            (1246, 1, 500), // Cxl 600
            (1245, 2, 400), // Cxl 100
            (1244, 2, 1000),
            (1242, 1, 300),
        ],
    );
    dc.asks(&b, &initial_asks);

    // Cancel the best bid level (erased)
    assert!(cancel_and_verify(&mut b, &bids[1], State::Cancelled));
    assert!(cancel_and_verify(&mut b, &bids[0], State::Cancelled));
    assert!(cancel_and_verify(&mut b, &bids[2], State::Cancelled));

    // Verify depth
    dc.reset();
    dc.bids(
        &b,
        &[
            (1246, 1, 500),
            (1245, 2, 400),
            (1244, 2, 1000),
            (1242, 1, 300),
            (1241, 1, 400),
        ],
    );
    dc.asks(&b, &initial_asks);
}

#[test]
fn cancel_ask_restore() {
    let (mut b, asks, _bids, mut dc) = restore_book();
    let initial_bids = [
        (1249, 3, 500),
        (1248, 1, 400),
        (1246, 2, 1100),
        (1245, 3, 500),
        (1244, 2, 1000),
    ];

    // Cancel an ask level (erase)
    assert!(cancel_and_verify(&mut b, &asks[1], State::Cancelled));

    // Verify depth
    dc.reset();
    dc.bids(&b, &initial_bids);
    dc.asks(
        &b,
        &[
            (1250, 1, 500),
            (1252, 2, 300),
            (1254, 1, 300),
            (1255, 2, 700),
            (1256, 2, 200), // Restored
        ],
    );

    // Cancel common ask levels (not erased)
    assert!(cancel_and_verify(&mut b, &asks[2], State::Cancelled));
    assert!(cancel_and_verify(&mut b, &asks[6], State::Cancelled));

    // Verify depth
    dc.reset();
    dc.bids(&b, &initial_bids);
    dc.asks(
        &b,
        &[
            (1250, 1, 500),
            (1252, 1, 200), // Cxl 100
            (1254, 1, 300),
            (1255, 1, 200), // Cxl 500
            (1256, 2, 200),
        ],
    );

    // Cancel the best ask level (erased)
    assert!(cancel_and_verify(&mut b, &asks[0], State::Cancelled));

    // Verify depth
    dc.reset();
    dc.bids(&b, &initial_bids);
    dc.asks(
        &b,
        &[
            (1252, 1, 200),
            (1254, 1, 300),
            (1255, 1, 200),
            (1256, 2, 200),
            (1257, 1, 700), // Restored
        ],
    );
}

#[test]
fn fill_complete_bid_restore_depth() {
    let (mut b, _asks, bids, mut dc) = restore_book();

    // Fill the top bid level (erase) and add an ask level (insert)
    let cross_ask = sell(200, 1249, 800);
    {
        let fc1 = FillCheck::new(&b, &bids[0], 100, 1249 * 100);
        let fc2 = FillCheck::new(&b, &bids[1], 200, 1249 * 200);
        let fc3 = FillCheck::new(&b, &bids[2], 200, 1249 * 200);
        let fc4 = FillCheck::new(&b, &cross_ask, 500, 1249 * 500);
        assert!(add_and_verify(&mut b, &cross_ask, true, false));
        fc4.verify(&b);
        fc3.verify(&b);
        fc2.verify(&b);
        fc1.verify(&b);
    }

    // Verify depth
    dc.reset();
    dc.bids(
        &b,
        &[
            (1248, 1, 400),
            (1246, 2, 1100),
            (1245, 3, 500),
            (1244, 2, 1000),
            (1242, 1, 300), // Restored
        ],
    );
    dc.asks(
        &b,
        &[
            (1249, 1, 300), // Inserted
            (1250, 1, 500),
            (1251, 1, 400),
            (1252, 2, 300),
            (1254, 1, 300),
        ],
    );

    // Fill the top bid level (erase) but do not add an ask level (no insert)
    let cross_ask2 = sell(201, 1248, 400);
    {
        let fc1 = FillCheck::new(&b, &bids[3], 400, 1248 * 400);
        let fc4 = FillCheck::new(&b, &cross_ask2, 400, 1248 * 400);
        assert!(add_and_verify(&mut b, &cross_ask2, true, true));
        fc4.verify(&b);
        fc1.verify(&b);
    }

    // Verify depth
    dc.reset();
    dc.bids(
        &b,
        &[
            (1246, 2, 1100),
            (1245, 3, 500),
            (1244, 2, 1000),
            (1242, 1, 300),
            (1241, 1, 400), // Restored
        ],
    );
    dc.asks(
        &b,
        &[
            (1249, 1, 300),
            (1250, 1, 500),
            (1251, 1, 400),
            (1252, 2, 300),
            (1254, 1, 300),
        ],
    );

    // Fill the top bid level (erase) and add ask level (insert),
    //    but nothing to restore
    let cross_ask3 = sell(202, 1246, 2400);
    {
        let fc1 = FillCheck::new(&b, &bids[4], 600, 1246 * 600);
        let fc2 = FillCheck::new(&b, &bids[5], 500, 1246 * 500);
        let fc3 = FillCheck::new(&b, &cross_ask3, 1100, 1246 * 1100);
        assert!(add_and_verify(&mut b, &cross_ask3, true, false));
        fc3.verify(&b);
        fc2.verify(&b);
        fc1.verify(&b);
    }

    // Verify depth
    dc.reset();
    dc.bids(
        &b,
        &[
            (1245, 3, 500),
            (1244, 2, 1000),
            (1242, 1, 300),
            (1241, 1, 400),
            (0, 0, 0), // Nothing to restore
        ],
    );
    dc.asks(
        &b,
        &[
            (1246, 1, 1300),
            (1249, 1, 300),
            (1250, 1, 500),
            (1251, 1, 400),
            (1252, 2, 300),
        ],
    );

    // Partial fill the top bid level (reduce)
    let cross_ask4 = sell(203, 1245, 250);
    {
        let fc1 = FillCheck::new(&b, &bids[6], 200, 1245 * 200);
        let fc2 = FillCheck::new(&b, &bids[7], 50, 1245 * 50);
        let fc3 = FillCheck::new(&b, &cross_ask4, 250, 1245 * 250);
        assert!(add_and_verify(&mut b, &cross_ask4, true, true));
        fc3.verify(&b);
        fc2.verify(&b);
        fc1.verify(&b);
    }

    // Verify depth
    dc.reset();
    dc.bids(
        &b,
        &[
            (1245, 2, 250), // 1 filled, 1 reduced
            (1244, 2, 1000),
            (1242, 1, 300),
            (1241, 1, 400),
            (0, 0, 0),
        ],
    );
    dc.asks(
        &b,
        &[
            (1246, 1, 1300),
            (1249, 1, 300),
            (1250, 1, 500),
            (1251, 1, 400),
            (1252, 2, 300),
        ],
    );
}

#[test]
fn fill_complete_ask_restore_depth() {
    let (mut b, asks, _bids, mut dc) = restore_book();

    // Fill the top ask level (erase) and add a bid level (insert)
    let cross_bid = buy(200, 1250, 800);
    {
        let fc1 = FillCheck::new(&b, &asks[0], 500, 1250 * 500);
        let fc4 = FillCheck::new(&b, &cross_bid, 500, 1250 * 500);
        assert!(add_and_verify(&mut b, &cross_bid, true, false));
        fc4.verify(&b);
        fc1.verify(&b);
    }

    // Verify depth
    dc.reset();
    let bids_after_insert = [
        (1250, 1, 300),
        (1249, 3, 500),
        (1248, 1, 400),
        (1246, 2, 1100),
        (1245, 3, 500),
    ];
    dc.bids(&b, &bids_after_insert);
    dc.asks(
        &b,
        &[
            (1251, 1, 400),
            (1252, 2, 300),
            (1254, 1, 300),
            (1255, 2, 700),
            (1256, 2, 200), // Restored
        ],
    );

    // Fill the top ask level (erase) but do not add an bid level (no insert)
    let cross_bid2 = buy(201, 1251, 400);
    {
        let fc1 = FillCheck::new(&b, &asks[1], 400, 1251 * 400);
        let fc4 = FillCheck::new(&b, &cross_bid2, 400, 1251 * 400);
        assert!(add_and_verify(&mut b, &cross_bid2, true, true));
        fc4.verify(&b);
        fc1.verify(&b);
    }

    // Verify depth
    dc.reset();
    dc.bids(&b, &bids_after_insert);
    dc.asks(
        &b,
        &[
            (1252, 2, 300),
            (1254, 1, 300),
            (1255, 2, 700),
            (1256, 2, 200),
            (1257, 1, 700), // Restored
        ],
    );

    // Fill the top ask level (erase) and add bid level (insert),
    //    but nothing to restore
    let cross_bid3 = buy(202, 1252, 2400);
    {
        let fc1 = FillCheck::new(&b, &asks[2], 100, 1252 * 100);
        let fc2 = FillCheck::new(&b, &asks[3], 200, 1252 * 200);
        let fc3 = FillCheck::new(&b, &cross_bid3, 300, 1252 * 300);
        assert!(add_and_verify(&mut b, &cross_bid3, true, false));
        fc3.verify(&b);
        fc2.verify(&b);
        fc1.verify(&b);
    }

    // Verify depth
    dc.reset();
    let bids_after_insert2 = [
        (1252, 1, 2100), // Insert
        (1250, 1, 300),
        (1249, 3, 500),
        (1248, 1, 400),
        (1246, 2, 1100),
    ];
    dc.bids(&b, &bids_after_insert2);
    dc.asks(
        &b,
        &[
            (1254, 1, 300),
            (1255, 2, 700),
            (1256, 2, 200),
            (1257, 1, 700),
            (1258, 1, 600), // Restored
        ],
    );

    // Fill the top ask level (erase) but nothing to restore
    let cross_bid4 = buy(203, 1254, 300);
    {
        let fc2 = FillCheck::new(&b, &asks[4], 300, 1254 * 300);
        let fc3 = FillCheck::new(&b, &cross_bid4, 300, 1254 * 300);
        assert!(add_and_verify(&mut b, &cross_bid4, true, true));
        fc3.verify(&b);
        fc2.verify(&b);
    }

    // Verify depth
    dc.reset();
    dc.bids(&b, &bids_after_insert2);
    dc.asks(
        &b,
        &[
            (1255, 2, 700),
            (1256, 2, 200),
            (1257, 1, 700),
            (1258, 1, 600),
            (0, 0, 0), // Nothing to restore
        ],
    );

    // Partial fill the top ask level (reduce)
    let cross_bid5 = buy(204, 1255, 550);
    {
        let fc1 = FillCheck::new(&b, &asks[5], 200, 1255 * 200);
        let fc2 = FillCheck::new(&b, &asks[6], 350, 1255 * 350);
        let fc3 = FillCheck::new(&b, &cross_bid5, 550, 1255 * 550);
        assert!(add_and_verify(&mut b, &cross_bid5, true, true));
        fc3.verify(&b);
        fc2.verify(&b);
        fc1.verify(&b);
    }

    // Verify depth
    dc.reset();
    dc.bids(&b, &bids_after_insert2);
    dc.asks(
        &b,
        &[
            (1255, 1, 150), // 1 filled, 1 reduced
            (1256, 2, 200),
            (1257, 1, 700),
            (1258, 1, 600),
            (0, 0, 0),
        ],
    );
}

#[test]
fn replace_size_increase() {
    let mut b = book();
    let mut cc = ChangedChecker::new(&b);
    let mut ask0 = sell(10, 1252, 300);
    let ask1 = sell(11, 1251, 200);
    let mut bid0 = buy(0, 1250, 100);
    let bid1 = buy(1, 1249, 100);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_bid(&b, 1249, 1, 100));
    assert!(dc.verify_ask(&b, 1251, 1, 200));
    assert!(dc.verify_ask(&b, 1252, 1, 300));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, T, F, F, F]));
    cc.reset(&b);

    // Replace size
    assert!(replace_and_verify(&mut b, &mut bid0, 25, PRICE_UNCHANGED));
    assert!(replace_and_verify(&mut b, &mut ask0, 50, PRICE_UNCHANGED));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, F, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [F, T, F, F, F]));
    cc.reset(&b);

    // Verify orders
    assert_eq!(125, simple(&b, &bid0).order_qty);
    assert_eq!(350, simple(&b, &ask0).order_qty);

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1250, 1, 125));
    assert!(dc.verify_bid(&b, 1249, 1, 100));
    assert!(dc.verify_ask(&b, 1251, 1, 200));
    assert!(dc.verify_ask(&b, 1252, 1, 350));
}

#[test]
fn replace_size_decrease() {
    let mut b = book();
    let mut cc = ChangedChecker::new(&b);
    let ask1 = sell(11, 1252, 200);
    let mut ask0 = sell(10, 1252, 300);
    let bid1 = buy(1, 1251, 100);
    let mut bid0 = buy(0, 1250, 100);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1251, 1, 100));
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_ask(&b, 1252, 2, 500));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, F, F, F, F]));
    cc.reset(&b);

    // Replace size
    assert!(replace_and_verify(&mut b, &mut bid0, -60, PRICE_UNCHANGED));
    assert!(replace_and_verify(&mut b, &mut ask0, -150, PRICE_UNCHANGED));

    // Verify orders
    assert_eq!(40, simple(&b, &bid0).order_qty);
    assert_eq!(150, simple(&b, &ask0).order_qty);

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 100));
    assert!(dc.verify_bid(&b, 1250, 1, 40));
    assert!(dc.verify_ask(&b, 1252, 2, 350));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [F, T, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, F, F, F, F]));
    cc.reset(&b);
}

#[test]
fn replace_size_decrease_cancel() {
    let mut b = book();
    let mut cc = ChangedChecker::new(&b);
    let ask1 = sell(11, 1252, 200);
    let mut ask0 = sell(10, 1252, 300);
    let mut bid1 = buy(1, 1251, 400);
    let bid0 = buy(0, 1250, 100);
    let bid2 = buy(2, 1249, 700);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));
    assert!(add_and_verify(&mut b, &bid2, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&b, 1252, 2, 500));
    assert!(dc.verify_bid(&b, 1251, 1, 400));
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_bid(&b, 1249, 1, 700));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, T, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, F, F, F, F]));
    cc.reset(&b);

    // Partial Fill existing book
    let cross_bid = buy(3, 1252, 125);
    let cross_ask = sell(12, 1251, 100);

    // Bid matching best ask
    {
        let fc1 = FillCheck::new(&b, &cross_bid, 125, 1252 * 125);
        let fc2 = FillCheck::new(&b, &ask0, 125, 1252 * 125);
        assert!(add_and_verify(&mut b, &cross_bid, true, true));
        fc2.verify(&b);
        fc1.verify(&b);
    }

    assert!(cc.verify_bid_changed(&b, [F, F, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, F, F, F, F]));
    cc.reset(&b);

    // Ask matching best bid
    {
        let fc1 = FillCheck::new(&b, &cross_ask, 100, 1251 * 100);
        let fc2 = FillCheck::new(&b, &bid1, 100, 1251 * 100);
        assert!(add_and_verify(&mut b, &cross_ask, true, true));
        fc2.verify(&b);
        fc1.verify(&b);
    }

    assert!(cc.verify_bid_changed(&b, [T, F, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [F, F, F, F, F]));

    // Verify quantity
    assert_eq!(175, simple(&b, &ask0).open_qty());
    assert_eq!(300, simple(&b, &bid1).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 300));
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_bid(&b, 1249, 1, 700));
    assert!(dc.verify_ask(&b, 1252, 2, 375));

    // Replace size - cancel
    assert!(replace_and_verify_state(
        &mut b,
        &mut ask0,
        -175,
        PRICE_UNCHANGED,
        State::Cancelled,
        0
    ));

    // Verify orders
    assert_eq!(125, simple(&b, &ask0).order_qty);
    assert_eq!(0, simple(&b, &ask0).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 300));
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_bid(&b, 1249, 1, 700));
    assert!(dc.verify_ask(&b, 1252, 1, 200));

    // Replace size - reduce level
    assert!(replace_and_verify_state(
        &mut b,
        &mut bid1,
        -100,
        PRICE_UNCHANGED,
        State::Accepted,
        0
    ));

    // Verify orders
    assert_eq!(300, simple(&b, &bid1).order_qty);
    assert_eq!(200, simple(&b, &bid1).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 200));
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_bid(&b, 1249, 1, 700));
    assert!(dc.verify_ask(&b, 1252, 1, 200));

    // Replace size - cancel and erase level
    assert!(replace_and_verify_state(
        &mut b,
        &mut bid1,
        -200,
        PRICE_UNCHANGED,
        State::Cancelled,
        0
    ));

    // Verify orders
    assert_eq!(100, simple(&b, &bid1).order_qty);
    assert_eq!(0, simple(&b, &bid1).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_bid(&b, 1249, 1, 700));
    assert!(dc.verify_ask(&b, 1252, 1, 200));
}

#[test]
fn replace_size_decrease_too_much() {
    let mut b = book();
    let ask1 = sell(11, 1252, 200);
    let mut ask0 = sell(10, 1252, 300);
    let bid1 = buy(1, 1251, 100);
    let bid0 = buy(0, 1250, 100);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1251, 1, 100));
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_ask(&b, 1252, 2, 500));

    let cross_bid = buy(2, 1252, 200);
    // Partial fill existing order
    {
        let fc1 = FillCheck::new(&b, &cross_bid, 200, 1252 * 200);
        let fc2 = FillCheck::new(&b, &ask0, 200, 1252 * 200);
        assert!(add_and_verify(&mut b, &cross_bid, true, true));
        fc2.verify(&b);
        fc1.verify(&b);
    }

    // Verify open quantity
    assert_eq!(100, simple(&b, &ask0).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 100));
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_ask(&b, 1252, 2, 300));

    // Replace size - not enough left
    assert!(!b.replace(&mut ask0, -150, PRICE_UNCHANGED));

    // Verify change
    assert_eq!(State::Cancelled, simple(&b, &ask0).state);
    assert_eq!(200, simple(&b, &ask0).order_qty);
    assert_eq!(0, simple(&b, &ask0).open_qty());

    // Verify depth unchanged
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 100));
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_ask(&b, 1252, 1, 200));
}

#[test]
fn replace_size_increase_decrease() {
    let mut b = book();
    let ask1 = sell(11, 1252, 200);
    let mut ask0 = sell(10, 1251, 300);
    let _bid1 = buy(1, 1251, 100);
    let mut bid0 = buy(0, 1250, 100);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1250, 1, 100));
    assert!(dc.verify_ask(&b, 1251, 1, 300));
    assert!(dc.verify_ask(&b, 1252, 1, 200));

    // Replace size
    assert!(replace_and_verify(&mut b, &mut ask0, 50, PRICE_UNCHANGED));
    assert!(replace_and_verify(&mut b, &mut bid0, 25, PRICE_UNCHANGED));

    assert!(replace_and_verify(&mut b, &mut ask0, -100, PRICE_UNCHANGED));
    assert!(replace_and_verify(&mut b, &mut bid0, 25, PRICE_UNCHANGED));

    assert!(replace_and_verify(&mut b, &mut ask0, 300, PRICE_UNCHANGED));
    assert!(replace_and_verify(&mut b, &mut bid0, -75, PRICE_UNCHANGED));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1250, 1, 75));
    assert!(dc.verify_ask(&b, 1251, 1, 550));
    assert!(dc.verify_ask(&b, 1252, 1, 200));
}

#[test]
fn replace_bid_price_change() {
    let mut b = book();
    let mut cc = ChangedChecker::new(&b);
    let ask0 = sell(10, 1253, 300);
    let ask1 = sell(11, 1252, 200);
    let mut bid1 = buy(1, 1251, 140);
    let mut bid0 = buy(0, 1250, 120);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1251, 1, 140));
    assert!(dc.verify_bid(&b, 1250, 1, 120));
    assert!(dc.verify_ask(&b, 1252, 1, 200));
    assert!(dc.verify_ask(&b, 1253, 1, 300));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, T, F, F, F]));
    cc.reset(&b);

    // Replace price increase 1250 -> 1251
    assert!(replace_and_verify(&mut b, &mut bid0, SIZE_UNCHANGED, 1251));

    // Verify price change in book
    assert_eq!(bid_entries(&b), [(1251, bid1.id), (1251, bid0.id)]);

    // Verify order
    assert_eq!(1251, simple(&b, &bid0).price);
    assert_eq!(120, simple(&b, &bid0).order_qty);

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 2, 260));
    assert!(dc.verify_ask(&b, 1252, 1, 200));
    assert!(dc.verify_ask(&b, 1253, 1, 300));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [F, F, F, F, F]));
    cc.reset(&b);

    // Replace price decrease 1251 -> 1250
    assert!(replace_and_verify(&mut b, &mut bid1, SIZE_UNCHANGED, 1250));

    // Verify price change in book
    assert_eq!(bid_entries(&b), [(1251, bid0.id), (1250, bid1.id)]);

    // Verify order
    assert_eq!(1250, simple(&b, &bid1).price);
    assert_eq!(140, simple(&b, &bid1).order_qty);

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 120));
    assert!(dc.verify_bid(&b, 1250, 1, 140));
    assert!(dc.verify_bid(&b, 0, 0, 0));
    assert!(dc.verify_ask(&b, 1252, 1, 200));
    assert!(dc.verify_ask(&b, 1253, 1, 300));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [F, F, F, F, F]));
}

#[test]
fn replace_ask_price_change() {
    let mut b = book();
    let mut cc = ChangedChecker::new(&b);

    let mut ask0 = sell(10, 1253, 300);
    let mut ask1 = sell(11, 1252, 200);
    let bid1 = buy(1, 1251, 140);
    let bid0 = buy(0, 1250, 120);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, T, F, F, F]));
    cc.reset(&b);

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1251, 1, 140));
    assert!(dc.verify_bid(&b, 1250, 1, 120));
    assert!(dc.verify_ask(&b, 1252, 1, 200));
    assert!(dc.verify_ask(&b, 1253, 1, 300));

    // Replace price increase 1252 -> 1253
    assert!(replace_and_verify(&mut b, &mut ask1, SIZE_UNCHANGED, 1253));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [F, F, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, T, F, F, F]));
    cc.reset(&b);

    // Verify price change in book
    assert_eq!(ask_entries(&b), [(1253, ask0.id), (1253, ask1.id)]);

    // Verify order
    assert_eq!(1253, simple(&b, &ask1).price);
    assert_eq!(200, simple(&b, &ask1).order_qty);

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 140));
    assert!(dc.verify_bid(&b, 1250, 1, 120));
    assert!(dc.verify_ask(&b, 1253, 2, 500));

    // Replace price decrease 1253 -> 1252
    assert!(replace_and_verify(&mut b, &mut ask0, SIZE_UNCHANGED, 1252));

    // Verify price change in book
    assert_eq!(ask_entries(&b), [(1252, ask0.id), (1253, ask1.id)]);

    // Verify order
    assert_eq!(1252, simple(&b, &ask0).price);
    assert_eq!(300, simple(&b, &ask0).order_qty);

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 140));
    assert!(dc.verify_bid(&b, 1250, 1, 120));
    assert!(dc.verify_ask(&b, 1252, 1, 300));
    assert!(dc.verify_ask(&b, 1253, 1, 200));
    assert!(dc.verify_ask(&b, 0, 0, 0));
}

#[test]
fn replace_bid_price_change_erase() {
    let mut b = book();
    let ask0 = sell(10, 1253, 300);
    let ask1 = sell(11, 1252, 200);
    let mut bid1 = buy(1, 1251, 140);
    let mut bid0 = buy(0, 1250, 120);
    let bid2 = buy(2, 1249, 100);
    let bid3 = buy(3, 1248, 200);
    let bid4 = buy(4, 1247, 400);
    let bid5 = buy(5, 1246, 800);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));
    assert!(add_and_verify(&mut b, &bid2, false, false));
    assert!(add_and_verify(&mut b, &bid3, false, false));
    assert!(add_and_verify(&mut b, &bid4, false, false));
    assert!(add_and_verify(&mut b, &bid5, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1251, 1, 140));
    assert!(dc.verify_bid(&b, 1250, 1, 120));
    assert!(dc.verify_bid(&b, 1249, 1, 100));
    assert!(dc.verify_bid(&b, 1248, 1, 200));
    assert!(dc.verify_bid(&b, 1247, 1, 400));
    assert!(dc.verify_ask(&b, 1252, 1, 200));
    assert!(dc.verify_ask(&b, 1253, 1, 300));

    // Replace price increase 1250 -> 1251
    assert!(replace_and_verify(&mut b, &mut bid0, SIZE_UNCHANGED, 1251));

    // Verify price change in book
    assert_eq!(
        bid_entries(&b)[..3],
        [(1251, bid1.id), (1251, bid0.id), (1249, bid2.id)]
    );

    // Verify order
    assert_eq!(1251, simple(&b, &bid0).price);
    assert_eq!(120, simple(&b, &bid0).order_qty);

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 2, 260));
    assert!(dc.verify_bid(&b, 1249, 1, 100));
    assert!(dc.verify_bid(&b, 1248, 1, 200));
    assert!(dc.verify_bid(&b, 1247, 1, 400));
    assert!(dc.verify_bid(&b, 1246, 1, 800));
    assert!(dc.verify_ask(&b, 1252, 1, 200));
    assert!(dc.verify_ask(&b, 1253, 1, 300));

    // Replace price decrease 1251 -> 1250
    assert!(replace_and_verify(&mut b, &mut bid1, SIZE_UNCHANGED, 1250));

    // Verify price change in book
    assert_eq!(
        bid_entries(&b)[..3],
        [(1251, bid0.id), (1250, bid1.id), (1249, bid2.id)]
    );

    // Verify order
    assert_eq!(1250, simple(&b, &bid1).price);
    assert_eq!(140, simple(&b, &bid1).order_qty);

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 120));
    assert!(dc.verify_bid(&b, 1250, 1, 140));
    assert!(dc.verify_bid(&b, 1249, 1, 100));
    assert!(dc.verify_bid(&b, 1248, 1, 200));
    assert!(dc.verify_bid(&b, 1247, 1, 400));
    assert!(dc.verify_ask(&b, 1252, 1, 200));
    assert!(dc.verify_ask(&b, 1253, 1, 300));
}

#[test]
fn replace_ask_price_change_erase() {
    let mut b = book();
    let ask5 = sell(15, 1258, 304);
    let ask4 = sell(14, 1256, 330);
    let ask3 = sell(13, 1255, 302);
    let ask2 = sell(12, 1254, 310);
    let mut ask0 = sell(10, 1253, 300);
    let mut ask1 = sell(11, 1252, 200);
    let bid1 = buy(1, 1251, 140);
    let bid0 = buy(0, 1250, 120);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));
    assert!(add_and_verify(&mut b, &ask2, false, false));
    assert!(add_and_verify(&mut b, &ask3, false, false));
    assert!(add_and_verify(&mut b, &ask4, false, false));
    assert!(add_and_verify(&mut b, &ask5, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1251, 1, 140));
    assert!(dc.verify_bid(&b, 1250, 1, 120));
    assert!(dc.verify_ask(&b, 1252, 1, 200));
    assert!(dc.verify_ask(&b, 1253, 1, 300));
    assert!(dc.verify_ask(&b, 1254, 1, 310));
    assert!(dc.verify_ask(&b, 1255, 1, 302));
    assert!(dc.verify_ask(&b, 1256, 1, 330));

    // Replace price increase 1252 -> 1253
    assert!(replace_and_verify(&mut b, &mut ask1, SIZE_UNCHANGED, 1253));

    // Verify price change in book
    assert_eq!(
        ask_entries(&b)[..3],
        [(1253, ask0.id), (1253, ask1.id), (1254, ask2.id)]
    );

    // Verify order
    assert_eq!(1253, simple(&b, &ask1).price);
    assert_eq!(200, simple(&b, &ask1).order_qty);

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 140));
    assert!(dc.verify_bid(&b, 1250, 1, 120));
    assert!(dc.verify_ask(&b, 1253, 2, 500));
    assert!(dc.verify_ask(&b, 1254, 1, 310));
    assert!(dc.verify_ask(&b, 1255, 1, 302));
    assert!(dc.verify_ask(&b, 1256, 1, 330));
    assert!(dc.verify_ask(&b, 1258, 1, 304));

    // Replace price decrease 1253 -> 1252
    assert!(replace_and_verify(&mut b, &mut ask0, SIZE_UNCHANGED, 1252));

    // Verify price change in book
    assert_eq!(
        ask_entries(&b)[..3],
        [(1252, ask0.id), (1253, ask1.id), (1254, ask2.id)]
    );

    // Verify order
    assert_eq!(1252, simple(&b, &ask0).price);
    assert_eq!(300, simple(&b, &ask0).order_qty);

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 140));
    assert!(dc.verify_bid(&b, 1250, 1, 120));
    assert!(dc.verify_ask(&b, 1252, 1, 300));
    assert!(dc.verify_ask(&b, 1253, 1, 200));
    assert!(dc.verify_ask(&b, 1254, 1, 310));
    assert!(dc.verify_ask(&b, 1255, 1, 302));
    assert!(dc.verify_ask(&b, 1256, 1, 330));
}

#[test]
fn replace_partially_filled_bid_price_change() {
    let mut b = book();
    let mut cc = ChangedChecker::new(&b);
    let mut bid0 = buy(0, 1250, 300);
    let bid1 = buy(1, 1250, 50);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1250, 2, 350));
    assert!(dc.verify_ask(&b, 0, 0, 0));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, F, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [F, F, F, F, F]));
    cc.reset(&b);

    // Partially fill the first bid for 100
    let ask0 = sell(10, 1250, 100);
    {
        let fc0 = FillCheck::new(&b, &bid0, 100, 100 * 1250);
        let fc1 = FillCheck::new(&b, &ask0, 100, 100 * 1250);
        assert!(add_and_verify(&mut b, &ask0, true, true));
        fc1.verify(&b);
        fc0.verify(&b);
    }

    // Verify order
    assert_eq!(300, simple(&b, &bid0).order_qty);
    assert_eq!(200, simple(&b, &bid0).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1250, 2, 250));
    assert!(dc.verify_ask(&b, 0, 0, 0));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, F, F, F, F]));
    cc.reset(&b);

    // Replace the partially filled bid at a new price
    assert!(replace_and_verify(&mut b, &mut bid0, SIZE_UNCHANGED, 1249));

    // Verify price change in book
    assert_eq!(bid_entries(&b), [(1250, bid1.id), (1249, bid0.id)]);

    // Verify order
    assert_eq!(1249, simple(&b, &bid0).price);
    assert_eq!(300, simple(&b, &bid0).order_qty);
    assert_eq!(200, simple(&b, &bid0).open_qty());

    // Verify depth: the open quantity (200) moved to the new level,
    // not the original order quantity (300)
    dc.reset();
    assert!(dc.verify_bid(&b, 1250, 1, 50));
    assert!(dc.verify_bid(&b, 1249, 1, 200));
    assert!(dc.verify_bid(&b, 0, 0, 0));
    assert!(dc.verify_ask(&b, 0, 0, 0));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [F, F, F, F, F]));
    cc.reset(&b);

    // A later cancel of the replaced order works cleanly
    assert!(cancel_and_verify(&mut b, &bid0, State::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1250, 1, 50));
    assert!(dc.verify_bid(&b, 0, 0, 0));
    assert!(dc.verify_ask(&b, 0, 0, 0));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [F, T, F, F, F]));
    cc.reset(&b);

    // Cancel the remaining bid
    assert!(cancel_and_verify(&mut b, &bid1, State::Cancelled));

    // Verify depth is empty
    dc.reset();
    assert!(dc.verify_bid(&b, 0, 0, 0));
    assert!(dc.verify_ask(&b, 0, 0, 0));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, F, F, F, F]));
}

#[test]
fn replace_partially_filled_ask_price_change() {
    let mut b = book();
    let mut cc = ChangedChecker::new(&b);
    let mut ask0 = sell(10, 1250, 300);
    let ask1 = sell(11, 1250, 50);

    // No match
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&b, 1250, 2, 350));
    assert!(dc.verify_bid(&b, 0, 0, 0));

    // Verify changed stamps
    assert!(cc.verify_ask_changed(&b, [T, F, F, F, F]));
    assert!(cc.verify_bid_changed(&b, [F, F, F, F, F]));
    cc.reset(&b);

    // Partially fill the first ask for 100
    let bid0 = buy(0, 1250, 100);
    {
        let fc0 = FillCheck::new(&b, &ask0, 100, 100 * 1250);
        let fc1 = FillCheck::new(&b, &bid0, 100, 100 * 1250);
        assert!(add_and_verify(&mut b, &bid0, true, true));
        fc1.verify(&b);
        fc0.verify(&b);
    }

    // Verify order
    assert_eq!(300, simple(&b, &ask0).order_qty);
    assert_eq!(200, simple(&b, &ask0).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&b, 1250, 2, 250));
    assert!(dc.verify_bid(&b, 0, 0, 0));

    // Verify changed stamps
    assert!(cc.verify_ask_changed(&b, [T, F, F, F, F]));
    cc.reset(&b);

    // Replace the partially filled ask at a new price
    assert!(replace_and_verify(&mut b, &mut ask0, SIZE_UNCHANGED, 1251));

    // Verify price change in book
    assert_eq!(ask_entries(&b), [(1250, ask1.id), (1251, ask0.id)]);

    // Verify order
    assert_eq!(1251, simple(&b, &ask0).price);
    assert_eq!(300, simple(&b, &ask0).order_qty);
    assert_eq!(200, simple(&b, &ask0).open_qty());

    // Verify depth: the open quantity (200) moved to the new level,
    // not the original order quantity (300)
    dc.reset();
    assert!(dc.verify_ask(&b, 1250, 1, 50));
    assert!(dc.verify_ask(&b, 1251, 1, 200));
    assert!(dc.verify_ask(&b, 0, 0, 0));
    assert!(dc.verify_bid(&b, 0, 0, 0));

    // Verify changed stamps
    assert!(cc.verify_ask_changed(&b, [T, T, F, F, F]));
    assert!(cc.verify_bid_changed(&b, [F, F, F, F, F]));
    cc.reset(&b);

    // A later cancel of the replaced order works cleanly
    assert!(cancel_and_verify(&mut b, &ask0, State::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&b, 1250, 1, 50));
    assert!(dc.verify_ask(&b, 0, 0, 0));
    assert!(dc.verify_bid(&b, 0, 0, 0));

    // Verify changed stamps
    assert!(cc.verify_ask_changed(&b, [F, T, F, F, F]));
    cc.reset(&b);

    // Cancel the remaining ask
    assert!(cancel_and_verify(&mut b, &ask1, State::Cancelled));

    // Verify depth is empty
    dc.reset();
    assert!(dc.verify_ask(&b, 0, 0, 0));
    assert!(dc.verify_bid(&b, 0, 0, 0));

    // Verify changed stamps
    assert!(cc.verify_ask_changed(&b, [T, F, F, F, F]));
}

// When restoring a level into the depth, the orders (and thus the restored
// level) already reflect the post-fill quantity, but the fill callback has
// yet to be processed. As such, a multilevel fill can have fills at the
// restoration price double-counted.
#[test]
fn bid_multi_level_fill_restore() {
    let mut b = book();
    let ask1 = Order::market(11, Side::Sell, 1300);
    let ask0 = sell(10, 1252, 100);
    let bid0 = buy(0, 1251, 200);
    let bid1 = buy(1, 1250, 200);
    let bid2 = buy(2, 1250, 200);
    let bid3 = buy(3, 1248, 200);
    let bid4 = buy(4, 1247, 200);
    let bid5 = buy(5, 1246, 200);
    let bid6 = buy(6, 1245, 200); // Partial match
    let bid7 = buy(7, 1244, 200);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));
    assert!(add_and_verify(&mut b, &bid2, false, false));
    assert!(add_and_verify(&mut b, &bid3, false, false));
    assert!(add_and_verify(&mut b, &bid4, false, false));
    assert!(add_and_verify(&mut b, &bid5, false, false));
    assert!(add_and_verify(&mut b, &bid6, false, false));
    assert!(add_and_verify(&mut b, &bid7, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));

    // Verify sizes
    assert_eq!(8, b.bid_count());
    assert_eq!(1, b.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&b, 1252, 1, 100));
    assert!(dc.verify_bid(&b, 1251, 1, 200));
    assert!(dc.verify_bid(&b, 1250, 2, 400));
    assert!(dc.verify_bid(&b, 1248, 1, 200));
    assert!(dc.verify_bid(&b, 1247, 1, 200));
    assert!(dc.verify_bid(&b, 1246, 1, 200));

    // Match - complete
    {
        let fc0 = FillCheck::new(&b, &bid0, 200, 250200);
        let fc1 = FillCheck::new(&b, &bid1, 200, 250000);
        let fc2 = FillCheck::new(&b, &bid2, 200, 250000);
        let fc3 = FillCheck::new(&b, &bid3, 200, 249600);
        let fc4 = FillCheck::new(&b, &bid4, 200, 249400);
        let fc5 = FillCheck::new(&b, &bid5, 200, 249200);
        let fc6 = FillCheck::new(&b, &bid6, 100, 124500);
        let fc7 = FillCheck::new(&b, &ask1, 1300, 1622900);
        assert!(add_and_verify(&mut b, &ask1, true, true));
        for fc in [fc7, fc6, fc5, fc4, fc3, fc2, fc1, fc0] {
            fc.verify(&b);
        }
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&b, 1252, 1, 100));
    assert!(dc.verify_bid(&b, 1245, 1, 100));
    assert!(dc.verify_bid(&b, 1244, 1, 200));
}

#[test]
fn ask_multi_level_fill_restore() {
    let mut b = book();
    let ask0 = sell(10, 1251, 200); // Partial match
    let ask1 = sell(11, 1250, 200);
    let ask2 = sell(12, 1250, 300);
    let ask3 = sell(13, 1248, 200);
    let ask4 = sell(14, 1247, 200);
    let ask5 = sell(15, 1245, 200);
    let ask6 = sell(16, 1245, 200);
    let ask7 = sell(17, 1244, 200);
    let bid1 = Order::market(1, Side::Buy, 1550);
    let bid0 = buy(0, 1242, 100);

    // No match
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));
    assert!(add_and_verify(&mut b, &ask2, false, false));
    assert!(add_and_verify(&mut b, &ask3, false, false));
    assert!(add_and_verify(&mut b, &ask4, false, false));
    assert!(add_and_verify(&mut b, &ask5, false, false));
    assert!(add_and_verify(&mut b, &ask6, false, false));
    assert!(add_and_verify(&mut b, &ask7, false, false));
    assert!(add_and_verify(&mut b, &bid0, false, false));

    // Verify sizes
    assert_eq!(8, b.ask_count());
    assert_eq!(1, b.bid_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&b, 1244, 1, 200));
    assert!(dc.verify_ask(&b, 1245, 2, 400));
    assert!(dc.verify_ask(&b, 1247, 1, 200));
    assert!(dc.verify_ask(&b, 1248, 1, 200));
    assert!(dc.verify_ask(&b, 1250, 2, 500));
    assert!(dc.verify_bid(&b, 1242, 1, 100));

    // Match - complete
    {
        let fc7 = FillCheck::new(&b, &ask7, 200, 248800);
        let fc6 = FillCheck::new(&b, &ask6, 200, 249000);
        let fc5 = FillCheck::new(&b, &ask5, 200, 249000);
        let fc4 = FillCheck::new(&b, &ask4, 200, 249400);
        let fc3 = FillCheck::new(&b, &ask3, 200, 249600);
        let fc2 = FillCheck::new(&b, &ask2, 300, 375000);
        let fc1 = FillCheck::new(&b, &ask1, 200, 250000);
        let fc0 = FillCheck::new(&b, &ask0, 50, 62550);
        let fc8 = FillCheck::new(&b, &bid1, 1550, 1933350);
        assert!(add_and_verify(&mut b, &bid1, true, true));
        for fc in [fc8, fc0, fc1, fc2, fc3, fc4, fc5, fc6, fc7] {
            fc.verify(&b);
        }
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&b, 1251, 1, 150));
    assert!(dc.verify_bid(&b, 1242, 1, 100));
}

#[test]
fn replace_bid_match() {
    let mut b = book();
    let mut cc = ChangedChecker::new(&b);
    let ask1 = sell(11, 1254, 200);
    let ask0 = sell(10, 1253, 300);
    let mut bid1 = buy(1, 1251, 140);
    let mut bid0 = buy(0, 1250, 120);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1251, 1, 140));
    assert!(dc.verify_bid(&b, 1250, 1, 120));
    assert!(dc.verify_ask(&b, 1253, 1, 300));
    assert!(dc.verify_ask(&b, 1254, 1, 200));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, T, F, F, F]));
    cc.reset(&b);

    // Replace price increase new best 1250 -> 1252
    assert!(replace_and_verify(&mut b, &mut bid0, SIZE_UNCHANGED, 1252));

    // Verify price change in book
    assert_eq!(bid_entries(&b), [(1252, bid0.id), (1251, bid1.id)]);

    // Verify order
    assert_eq!(1252, simple(&b, &bid0).price);
    assert_eq!(120, simple(&b, &bid0).order_qty);

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1252, 1, 120));
    assert!(dc.verify_bid(&b, 1251, 1, 140));
    assert!(dc.verify_ask(&b, 1253, 1, 300));
    assert!(dc.verify_ask(&b, 1254, 1, 200));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, T, F, F]));
    assert!(cc.verify_ask_changed(&b, [F, F, F, F, F]));
    cc.reset(&b);

    // Match - complete
    {
        let fc0 = FillCheck::new(&b, &ask0, 140, 140 * 1253);
        let fc1 = FillCheck::new(&b, &bid1, 140, 140 * 1253);
        // Replace price increase match 1251 -> 1253
        assert!(replace_and_verify_state(
            &mut b,
            &mut bid1,
            SIZE_UNCHANGED,
            1253,
            State::Complete,
            140
        ));
        fc1.verify(&b);
        fc0.verify(&b);
    }

    // Verify price change in book
    assert_eq!(bid_entries(&b), [(1252, bid0.id)]);

    // Verify order
    assert_eq!(1253, simple(&b, &bid1).price);
    assert_eq!(140, simple(&b, &bid1).order_qty);
    assert_eq!(0, simple(&b, &bid1).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1252, 1, 120));
    assert!(dc.verify_bid(&b, 0, 0, 0));
    assert!(dc.verify_ask(&b, 1253, 1, 160));
    assert!(dc.verify_ask(&b, 1254, 1, 200));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, T, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, F, F, F, F]));
}

#[test]
fn replace_ask_match() {
    let mut b = book();
    let mut cc = ChangedChecker::new(&b);
    let mut ask1 = sell(11, 1254, 200);
    let mut ask0 = sell(10, 1253, 300);
    let bid1 = buy(1, 1251, 140);
    let bid0 = buy(0, 1250, 120);

    // No match
    assert!(add_and_verify(&mut b, &bid0, false, false));
    assert!(add_and_verify(&mut b, &bid1, false, false));
    assert!(add_and_verify(&mut b, &ask0, false, false));
    assert!(add_and_verify(&mut b, &ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&b, 1251, 1, 140));
    assert!(dc.verify_bid(&b, 1250, 1, 120));
    assert!(dc.verify_ask(&b, 1253, 1, 300));
    assert!(dc.verify_ask(&b, 1254, 1, 200));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, T, F, F, F]));
    cc.reset(&b);

    // Replace price decrease new best 1254 -> 1252
    assert!(replace_and_verify(&mut b, &mut ask1, SIZE_UNCHANGED, 1252));

    // Verify price change in book
    assert_eq!(ask_entries(&b), [(1252, ask1.id), (1253, ask0.id)]);

    // Verify order
    assert_eq!(1252, simple(&b, &ask1).price);
    assert_eq!(200, simple(&b, &ask1).order_qty);

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1251, 1, 140));
    assert!(dc.verify_bid(&b, 1250, 1, 120));
    assert!(dc.verify_ask(&b, 1252, 1, 200));
    assert!(dc.verify_ask(&b, 1253, 1, 300));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [F, F, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, T, T, F, F]));
    cc.reset(&b);

    // Match - complete
    {
        let fc0 = FillCheck::new(&b, &ask0, 140, 140 * 1251);
        let fc1 = FillCheck::new(&b, &bid1, 140, 140 * 1251);
        // Replace price decrease match 1253 -> 1251
        assert!(replace_and_verify_state(
            &mut b,
            &mut ask0,
            SIZE_UNCHANGED,
            1251,
            State::Accepted,
            140
        ));
        fc1.verify(&b);
        fc0.verify(&b);
    }

    // Verify price change in book
    assert_eq!(ask_entries(&b), [(1251, ask0.id), (1252, ask1.id)]);

    // Verify order
    assert_eq!(1251, simple(&b, &ask0).price);
    assert_eq!(300, simple(&b, &ask0).order_qty);
    assert_eq!(160, simple(&b, &ask0).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&b, 1250, 1, 120));
    assert!(dc.verify_bid(&b, 0, 0, 0));
    assert!(dc.verify_ask(&b, 1251, 1, 160));
    assert!(dc.verify_ask(&b, 1252, 1, 200));

    // Verify changed stamps
    assert!(cc.verify_bid_changed(&b, [T, T, F, F, F]));
    assert!(cc.verify_ask_changed(&b, [T, T, T, F, F]));
}
