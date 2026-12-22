//! Verbatim port of `test/unit/ut_all_or_none.cpp`: all-or-none matching
//! against regular and AON orders on both sides, plus replaces that make a
//! resting AON order matchable.
//!
//! The Rust book does not own order objects, so the C++ `SimpleOrder` state
//! (order quantity, fills, cost, state) is rebuilt here from the book's
//! events by `SimpleOrders`, mirroring `SimpleOrderBook::perform_callback`.

use std::collections::HashMap;

use liquibook::{
    DepthBook, Event, Listener, Order, OrderBook, OrderConditions, OrderId, Price, Quantity,
    Side, MARKET_ORDER_PRICE, PRICE_UNCHANGED,
};

type Cost = u64;

const AON: OrderConditions = OrderConditions::ALL_OR_NONE;
const NO_CONDITIONS: OrderConditions = OrderConditions::NONE;

const QTY1: Quantity = 100;
const QTY2: Quantity = QTY1 + QTY1;
const QTY3: Quantity = QTY2 + QTY1;
const QTY4: Quantity = QTY2 + QTY2;
const QTY6: Quantity = QTY2 + QTY4;
const QTY7: Quantity = 700;
const QTY_NONE: Quantity = 0;

const PRC0: Price = 1250;
const PRC1: Price = 1251;
const PRC2: Price = 1252;
const PRC3: Price = 1253;
const PRC_NONE: Price = 0;

const BUY_SIDE: bool = true;
const SELL_SIDE: bool = false;
const EXPECT_MATCH: bool = true;
const EXPECT_NO_MATCH: bool = false;
const EXPECT_COMPLETE: bool = true;
const EXPECT_NO_COMPLETE: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OrderState {
    New,
    Accepted,
    Complete,
    Cancelled,
}

#[derive(Clone, Copy, Debug)]
struct SimpleOrder {
    state: OrderState,
    order_qty: Quantity,
    price: Price,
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

    fn replace(&mut self, size_delta: i64, new_price: Price) {
        if self.state == OrderState::Accepted {
            self.order_qty = self.order_qty.wrapping_add_signed(size_delta);
            self.price = new_price;
        }
    }
}

#[derive(Default)]
struct SimpleOrders {
    last_order_id: OrderId,
    orders: HashMap<OrderId, SimpleOrder>,
}

impl SimpleOrders {
    fn get_mut(&mut self, id: OrderId) -> &mut SimpleOrder {
        self.orders.get_mut(&id).expect("unknown order id")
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
            Event::Cancel { id, .. } | Event::CancelStop { id } => self.get_mut(id).cancel(),
            Event::Replace {
                id,
                size_delta,
                new_price,
                ..
            } => self.get_mut(id).replace(size_delta, new_price),
            _ => {}
        }
    }
}

type SimpleOrderBook = OrderBook<(SimpleOrders, DepthBook<5>)>;

fn new_book() -> SimpleOrderBook {
    OrderBook::with_listener("XYZ", (SimpleOrders::default(), DepthBook::new()))
}

fn new_order(book: &mut SimpleOrderBook, is_buy: bool, price: Price, qty: Quantity) -> Order {
    let orders = &mut book.listener_mut().0;
    orders.last_order_id += 1;
    let id = orders.last_order_id;
    orders.orders.insert(
        id,
        SimpleOrder {
            state: OrderState::New,
            order_qty: qty,
            price,
            filled_qty: 0,
            filled_cost: 0,
        },
    );
    let side = if is_buy { Side::Buy } else { Side::Sell };
    Order::limit(id, side, price, qty)
}

fn simple(book: &SimpleOrderBook, order: &Order) -> SimpleOrder {
    book.listener().0.orders[&order.id]
}

fn add_and_verify(
    book: &mut SimpleOrderBook,
    order: &mut Order,
    match_expected: bool,
    complete_expected: bool,
    conditions: OrderConditions,
) -> bool {
    order.conditions = conditions;
    let matched = book.add(order);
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

fn replace_and_verify(
    book: &mut SimpleOrderBook,
    order: &mut Order,
    size_change: i32,
    new_price: Price,
    expected_state: OrderState,
    match_qty: Quantity,
) -> bool {
    let before = simple(book, order);
    let expected_order_qty = before.order_qty.wrapping_add_signed(size_change as i64);
    let expected_open_qty = before
        .open_qty()
        .wrapping_add_signed(size_change as i64)
        .wrapping_sub(match_qty);
    let expected_price = if new_price == PRICE_UNCHANGED {
        before.price
    } else {
        new_price
    };

    book.replace(order, size_change as i64, new_price);

    let after = simple(book, order);
    let mut correct = true;
    if expected_state != after.state {
        correct = false;
        println!("State {:?}", after.state);
    }
    if expected_order_qty != after.order_qty {
        correct = false;
        println!("Order Qty {}", after.order_qty);
    }
    if expected_open_qty != after.open_qty() {
        correct = false;
        println!("Open Qty {}", after.open_qty());
    }
    if expected_price != after.price {
        correct = false;
        println!("Price {}", after.price);
    }
    correct
}

/// The C++ `FillCheck` verifies in its destructor; here `verify` is called
/// explicitly at the end of the scope, in reverse construction order.
struct FillCheck {
    id: OrderId,
    expected_filled_qty: Quantity,
    expected_open_qty: Quantity,
    expected_filled_cost: Cost,
    conditions: OrderConditions,
}

impl FillCheck {
    fn new(book: &SimpleOrderBook, order: &Order, filled_qty: Quantity, filled_cost: Cost) -> Self {
        let o = simple(book, order);
        let expected_filled_qty = o.filled_qty + filled_qty;
        Self {
            id: order.id,
            expected_filled_qty,
            expected_open_qty: o.order_qty.wrapping_sub(expected_filled_qty),
            expected_filled_cost: o.filled_cost + filled_cost,
            conditions: NO_CONDITIONS,
        }
    }

    fn verify(&self, book: &SimpleOrderBook) {
        let o = book.listener().0.orders[&self.id];
        assert_eq!(
            self.expected_filled_qty, o.filled_qty,
            "Unexpected filled quantity (order {})",
            self.id
        );
        assert_eq!(
            self.expected_open_qty,
            o.open_qty(),
            "Unexpected open quantity (order {})",
            self.id
        );
        assert_eq!(
            self.expected_filled_cost, o.filled_cost,
            "Unexpected filled cost (order {})",
            self.id
        );
        if o.state != OrderState::Complete && self.expected_open_qty == 0 {
            panic!(
                "Unexpected state with no open quantity (order {}): state {:?} expected {:?}",
                self.id,
                o.state,
                OrderState::Complete
            );
        } else if self.expected_open_qty != 0 {
            let ioc = self
                .conditions
                .intersects(OrderConditions::IMMEDIATE_OR_CANCEL);
            assert!(
                o.state == OrderState::Accepted || ioc,
                "Unexpected state with open quantity (order {}): state {:?} expected {:?}",
                self.id,
                o.state,
                OrderState::Accepted
            );
            assert!(
                o.state == OrderState::Cancelled || !ioc,
                "Unexpected state for IOC with open quantity (order {}): state {:?} expected {:?}",
                self.id,
                o.state,
                OrderState::Cancelled
            );
        }
    }
}

/// Walks the visible depth slots like the C++ `DepthCheck` pointers.
struct DepthCheck {
    next_bid: usize,
    next_ask: usize,
}

impl DepthCheck {
    fn new() -> Self {
        let mut dc = Self {
            next_bid: 0,
            next_ask: 0,
        };
        dc.reset();
        dc
    }

    fn verify_depth(
        level: &liquibook::DepthLevel,
        price: Price,
        count: u32,
        qty: Quantity,
    ) -> bool {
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
        // N/A: `DepthLevel::is_excess()` is not exposed in Rust; excess levels
        // live in separate maps and never appear in the visible slots.
        matched
    }

    fn verify_bid(&mut self, book: &SimpleOrderBook, price: Price, count: u32, qty: Quantity) -> bool {
        let level = book.listener().1.depth().bid_levels()[self.next_bid];
        self.next_bid += 1;
        Self::verify_depth(&level, price, count, qty)
    }

    fn verify_ask(&mut self, book: &SimpleOrderBook, price: Price, count: u32, qty: Quantity) -> bool {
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
fn reg_bid_match_aon() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask2 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask1 = new_order(ob, SELL_SIDE, PRC1, QTY1); // AON
    let mut ask0 = new_order(ob, SELL_SIDE, PRC1, QTY2); // AON, but skipped
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY1);
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY1);

    // No match
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut ask2, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(3, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 2, QTY1 + QTY2));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Match - complete
    {
        let fc1 = FillCheck::new(ob, &bid1, QTY1, PRC1 * QTY1);
        let fc2 = FillCheck::new(ob, &ask1, QTY1, PRC1 * QTY1);
        assert!(add_and_verify(ob, &mut bid1, EXPECT_MATCH, EXPECT_COMPLETE, NO_CONDITIONS));
        fc2.verify(ob);
        fc1.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY2));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(2, ob.ask_count());
}

#[test]
fn reg_bid_match_multi() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask2 = new_order(ob, SELL_SIDE, PRC1, QTY7);
    let mut ask1 = new_order(ob, SELL_SIDE, PRC1, QTY1); // AON
    let mut ask0 = new_order(ob, SELL_SIDE, PRC1, QTY1); // AON
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY4);
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY1);

    // No match
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut ask2, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(3, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 3, QTY7 + QTY1 + QTY1));

    // Match - complete
    {
        let fc0 = FillCheck::new(ob, &bid1, QTY4, PRC1 * QTY4);
        let fc1 = FillCheck::new(ob, &ask0, QTY1, PRC1 * QTY1);
        let fc2 = FillCheck::new(ob, &ask1, QTY1, PRC1 * QTY1);
        let fc3 = FillCheck::new(ob, &ask2, QTY2, PRC1 * QTY2);
        assert!(add_and_verify(ob, &mut bid1, EXPECT_MATCH, EXPECT_COMPLETE, NO_CONDITIONS));
        fc3.verify(ob);
        fc2.verify(ob);
        fc1.verify(ob);
        fc0.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY4 + QTY1));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(1, ob.ask_count());
}

#[test]
fn aon_bid_no_match() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask1 = new_order(ob, SELL_SIDE, PRC2, QTY1); // no match, price
    let mut ask0 = new_order(ob, SELL_SIDE, PRC1, QTY1);
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY3); // no match, AON
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY1); // no match, price

    // No match
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(2, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Match - complete
    {
        let fc1 = FillCheck::new(ob, &bid1, QTY_NONE, PRC_NONE);
        let fc2 = FillCheck::new(ob, &ask0, QTY_NONE, PRC_NONE);
        assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
        fc2.verify(ob);
        fc1.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC1, 1, QTY3));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Verify sizes
    assert_eq!(2, ob.bid_count());
    assert_eq!(2, ob.ask_count());
}

#[test]
fn aon_bid_match_reg() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask1 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask0 = new_order(ob, SELL_SIDE, PRC1, QTY4);
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY3); // AON
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY1);

    // No match
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(2, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY4));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Match - complete
    {
        let fc1 = FillCheck::new(ob, &bid1, QTY3, PRC1 * QTY3);
        let fc2 = FillCheck::new(ob, &ask0, QTY3, PRC1 * QTY3);
        assert!(add_and_verify(ob, &mut bid1, EXPECT_MATCH, EXPECT_COMPLETE, AON));
        fc2.verify(ob);
        fc1.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(2, ob.ask_count());
}

#[test]
fn aon_bid_match_multi() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask3 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask2 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask1 = new_order(ob, SELL_SIDE, PRC1, QTY4); // AON no match
    let mut ask0 = new_order(ob, SELL_SIDE, PRC1, QTY4);
    let mut bid1 = new_order(ob, BUY_SIDE, MARKET_ORDER_PRICE, QTY6); // AON
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY1);

    // No match
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut ask2, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask3, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(4, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 2, QTY4 + QTY4));
    assert!(dc.verify_ask(ob, PRC2, 2, QTY1 + QTY1));

    // Match - complete
    {
        let fc1 = FillCheck::new(ob, &bid1, QTY6, PRC1 * QTY2 + PRC1 * QTY4);
        let fc2 = FillCheck::new(ob, &ask0, QTY2, PRC1 * QTY2);
        let fc3 = FillCheck::new(ob, &ask1, QTY4, PRC1 * QTY4);
        let fc4 = FillCheck::new(ob, &ask2, 0, 0);
        let fc5 = FillCheck::new(ob, &ask3, 0, 0);
        assert!(add_and_verify(ob, &mut bid1, EXPECT_MATCH, EXPECT_COMPLETE, AON));
        fc5.verify(ob);
        fc4.verify(ob);
        fc3.verify(ob);
        fc2.verify(ob);
        fc1.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY2));
    assert!(dc.verify_ask(ob, PRC2, 2, QTY1 + QTY1));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(3, ob.ask_count());
}

#[test]
fn aon_bid_no_match_multi() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask2 = new_order(ob, SELL_SIDE, PRC2, QTY4); // AON no match
    let mut ask1 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask0 = new_order(ob, SELL_SIDE, PRC1, QTY4);
    let mut bid1 = new_order(ob, BUY_SIDE, MARKET_ORDER_PRICE, QTY6); // AON
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY1);

    // No match
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask2, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(3, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY4));
    assert!(dc.verify_ask(ob, PRC2, 2, QTY4 + QTY1));

    // Match - complete
    {
        let fc0 = FillCheck::new(ob, &bid0, QTY_NONE, PRC_NONE);
        let fc1 = FillCheck::new(ob, &bid1, QTY6, QTY2 * PRC1 + QTY4 * PRC2); // filled 600 @ 751000
        let fc2 = FillCheck::new(ob, &ask0, QTY2, QTY2 * PRC1); // filled 200 @ 250200
        let fc3 = FillCheck::new(ob, &ask1, QTY_NONE, PRC_NONE); // 0
        let fc4 = FillCheck::new(ob, &ask2, QTY4, QTY4 * PRC2); // filled 400 @ 500800
        assert!(add_and_verify(ob, &mut bid1, EXPECT_MATCH, EXPECT_COMPLETE, AON));
        fc4.verify(ob);
        fc3.verify(ob);
        fc2.verify(ob);
        fc1.verify(ob);
        fc0.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY2));
}

#[test]
fn aon_bid_match_aon() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask1 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask0 = new_order(ob, SELL_SIDE, PRC1, QTY3); // AON
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY3); // AON
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY1);

    // No match
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(2, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY3));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Match - complete
    {
        let fc1 = FillCheck::new(ob, &bid1, QTY3, PRC1 * QTY3);
        let fc2 = FillCheck::new(ob, &ask0, QTY3, PRC1 * QTY3);
        assert!(add_and_verify(ob, &mut bid1, EXPECT_MATCH, EXPECT_COMPLETE, AON));
        fc2.verify(ob);
        fc1.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(1, ob.ask_count());
}

#[test]
fn reg_ask_match_aon() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask0 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask1 = new_order(ob, SELL_SIDE, PRC1, QTY1);
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY2); // AON, but skipped
    let mut bid2 = new_order(ob, BUY_SIDE, PRC1, QTY1); // AON
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY1);

    // No match
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut bid2, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(3, ob.bid_count());
    assert_eq!(1, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 2, QTY3));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Match - complete
    {
        let fc1 = FillCheck::new(ob, &bid2, QTY1, PRC1 * QTY1);
        let fc2 = FillCheck::new(ob, &ask1, QTY1, PRC1 * QTY1);
        assert!(add_and_verify(ob, &mut ask1, EXPECT_MATCH, EXPECT_COMPLETE, NO_CONDITIONS));
        fc2.verify(ob);
        fc1.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC1, 1, QTY2));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Verify sizes
    assert_eq!(2, ob.bid_count());
    assert_eq!(1, ob.ask_count());
}

#[test]
fn reg_ask_match_multi() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask0 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask1 = new_order(ob, SELL_SIDE, PRC0, QTY4);
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY1); // AON
    let mut bid2 = new_order(ob, BUY_SIDE, PRC1, QTY1); // AON
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY7);

    // Calculate some expected results
    // ask1(400) matches bid 1(100), bid2(100), and part(200) of bid0
    // leaving 500 shares of bid 0)
    let bid0_fill_qty: Quantity = QTY4 - QTY1 - QTY1;
    let bid0_remain_qty: Quantity = QTY7 - bid0_fill_qty;
    let bid0_fill_amount: Cost = bid0_fill_qty * PRC0;
    let bid1_fill_amount: Cost = PRC1 * QTY1;
    let bid2_fill_amount: Cost = PRC1 * QTY1;
    let ask1_fill_amount: Cost = bid1_fill_amount + bid2_fill_amount + bid0_fill_amount;

    // No match
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut bid2, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));

    // Verify sizes
    assert_eq!(3, ob.bid_count());
    assert_eq!(1, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 2, QTY2));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY7));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Match - complete
    {
        let fc0 = FillCheck::new(ob, &bid1, QTY1, PRC1 * QTY1);
        let fc1 = FillCheck::new(ob, &bid2, QTY1, PRC1 * QTY1);
        let fc2 = FillCheck::new(ob, &bid0, QTY2, PRC0 * QTY2);
        let fc3 = FillCheck::new(ob, &ask1, QTY4, ask1_fill_amount);
        assert!(add_and_verify(ob, &mut ask1, EXPECT_MATCH, EXPECT_COMPLETE, NO_CONDITIONS));
        fc3.verify(ob);
        fc2.verify(ob);
        fc1.verify(ob);
        fc0.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC0, 1, bid0_remain_qty));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(1, ob.ask_count());
}

#[test]
fn aon_ask_no_match() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask0 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask1 = new_order(ob, SELL_SIDE, PRC1, QTY4); // AON
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY1);
    let mut bid2 = new_order(ob, BUY_SIDE, PRC1, QTY1);
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY7);

    // No match
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid2, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(3, ob.bid_count());
    assert_eq!(1, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 2, QTY2));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY7));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Match - complete
    {
        let fc0 = FillCheck::new(ob, &bid1, QTY_NONE, PRC_NONE);
        let fc1 = FillCheck::new(ob, &bid2, QTY_NONE, PRC_NONE);
        let fc2 = FillCheck::new(ob, &bid0, QTY_NONE, PRC_NONE);
        let fc3 = FillCheck::new(ob, &ask1, QTY_NONE, PRC_NONE);
        assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
        fc3.verify(ob);
        fc2.verify(ob);
        fc1.verify(ob);
        fc0.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC1, 2, QTY2));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY7));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY4));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Verify sizes
    assert_eq!(3, ob.bid_count());
    assert_eq!(2, ob.ask_count());
}

#[test]
fn aon_ask_match_reg() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask0 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask1 = new_order(ob, SELL_SIDE, PRC1, QTY1); // AON
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY1);
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY7);

    // No match
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(2, ob.bid_count());
    assert_eq!(1, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 1, QTY1));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY7));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Match - complete
    {
        let fc0 = FillCheck::new(ob, &bid1, QTY1, PRC1 * QTY1);
        let fc3 = FillCheck::new(ob, &ask1, QTY1, PRC1 * QTY1);
        assert!(add_and_verify(ob, &mut ask1, EXPECT_MATCH, EXPECT_COMPLETE, AON));
        fc3.verify(ob);
        fc0.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY7));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(1, ob.ask_count());
}

#[test]
fn aon_ask_match_multi() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask0 = new_order(ob, SELL_SIDE, PRC2, QTY1); // no match due to price
    let mut ask1 = new_order(ob, SELL_SIDE, PRC0, QTY6); // AON
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY1); // AON
    let mut bid2 = new_order(ob, BUY_SIDE, PRC1, QTY1);
    let mut bid3 = new_order(ob, BUY_SIDE, PRC1, QTY1);
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY7);

    // No match
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut bid2, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid3, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(4, ob.bid_count());
    assert_eq!(1, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 3, QTY3));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY7));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Match - complete
    {
        let b1_cost: Cost = PRC1 * QTY1;
        let fc0 = FillCheck::new(ob, &bid1, QTY1, b1_cost);
        let b2_cost: Cost = PRC1 * QTY1;
        let fc1 = FillCheck::new(ob, &bid2, QTY1, b2_cost);
        let b3_cost: Cost = PRC1 * QTY1;
        let fc2 = FillCheck::new(ob, &bid3, QTY1, b3_cost);
        let b0_fill: Quantity = QTY6 - QTY1 - QTY1 - QTY1;
        let b0_cost: Cost = b0_fill * PRC0;
        let fc3 = FillCheck::new(ob, &bid0, b0_fill, b0_cost);
        let a1_cost: Cost = b0_cost + b1_cost + b2_cost + b3_cost;
        let fc4 = FillCheck::new(ob, &ask1, QTY6, a1_cost);
        assert!(add_and_verify(ob, &mut ask1, EXPECT_MATCH, EXPECT_COMPLETE, AON));
        fc4.verify(ob);
        fc3.verify(ob);
        fc2.verify(ob);
        fc1.verify(ob);
        fc0.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY4));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(1, ob.ask_count());
}

#[test]
fn one_aon_bid_one_aon_ask() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY1); // AON
    let mut ask1 = new_order(ob, SELL_SIDE, PRC1, QTY1); // AON

    // Prime the order book: No Matches
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(0, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 1, QTY1));

    // Add matching order
    {
        let fc1 = FillCheck::new(ob, &bid1, QTY1, QTY1 * PRC1);
        let fc3 = FillCheck::new(ob, &ask1, QTY1, QTY1 * PRC1);
        assert!(add_and_verify(ob, &mut ask1, EXPECT_MATCH, EXPECT_COMPLETE, AON));
        fc3.verify(ob);
        fc1.verify(ob);
    }

    // Verify sizes
    assert_eq!(0, ob.bid_count());
    assert_eq!(0, ob.ask_count());
}

#[test]
fn two_aon_bid_one_aon_ask() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY1); // AON
    let mut bid2 = new_order(ob, BUY_SIDE, PRC1, QTY2); // AON
    let mut ask1 = new_order(ob, SELL_SIDE, PRC1, QTY3); // AON

    // Prime the order book: No Matches
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut bid2, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));

    // Verify sizes
    assert_eq!(2, ob.bid_count());
    assert_eq!(0, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 2, QTY1 + QTY2));

    // Add matching order
    {
        let fc1 = FillCheck::new(ob, &bid1, QTY1, QTY1 * PRC1);
        let fc2 = FillCheck::new(ob, &bid2, QTY2, QTY2 * PRC1);
        let fc3 = FillCheck::new(ob, &ask1, QTY3, QTY3 * PRC1);
        assert!(add_and_verify(ob, &mut ask1, EXPECT_MATCH, EXPECT_COMPLETE, AON));
        fc3.verify(ob);
        fc2.verify(ob);
        fc1.verify(ob);
    }

    // Verify sizes
    assert_eq!(0, ob.bid_count());
    assert_eq!(0, ob.ask_count());
}

#[test]
fn one_aon_bid_two_ask() {
    let mut order_book = new_book();
    let ob = &mut order_book;

    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY3); // AON
    let mut ask1 = new_order(ob, SELL_SIDE, PRC1, QTY1); // No Conditions
    let mut ask2 = new_order(ob, SELL_SIDE, PRC1, QTY2); // No Conditions

    // Prime the order book: No Matches
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));

    // Add an order that does NOT meet the AON condition
    assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, NO_CONDITIONS));
    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(1, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 1, QTY3));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY1));

    // Add matching order
    {
        let fc1 = FillCheck::new(ob, &bid1, QTY3, QTY3 * PRC1);
        let fc2 = FillCheck::new(ob, &ask1, QTY1, QTY1 * PRC1);
        let fc3 = FillCheck::new(ob, &ask2, QTY2, QTY2 * PRC1);
        assert!(add_and_verify(ob, &mut ask2, EXPECT_MATCH, EXPECT_COMPLETE, NO_CONDITIONS));
        fc3.verify(ob);
        fc2.verify(ob);
        fc1.verify(ob);
    }

    // Verify sizes
    assert_eq!(0, ob.bid_count());
    assert_eq!(0, ob.ask_count());
}

#[test]
fn one_bid_two_aon_ask() {
    let mut order_book = new_book();
    let ob = &mut order_book;

    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY2); // No Conditions
    let mut ask1 = new_order(ob, SELL_SIDE, PRC1, QTY3); // AON, larger than the bid
    let mut ask2 = new_order(ob, SELL_SIDE, PRC1, QTY2); // AON, fills the bid completely

    // Prime the order book: No Matches
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, NO_CONDITIONS));

    // Add an AON ask that can NOT fill completely against the bid: No Match
    {
        let fc1 = FillCheck::new(ob, &bid1, 0, 0);
        let fc2 = FillCheck::new(ob, &ask1, 0, 0);
        assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
        fc2.verify(ob);
        fc1.verify(ob);
    }

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(1, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 1, QTY2));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY3));

    // Add an AON ask that exactly fills the bid: Complete Match
    {
        let fc1 = FillCheck::new(ob, &bid1, QTY2, QTY2 * PRC1);
        let fc2 = FillCheck::new(ob, &ask1, 0, 0);
        let fc3 = FillCheck::new(ob, &ask2, QTY2, QTY2 * PRC1);
        assert!(add_and_verify(ob, &mut ask2, EXPECT_MATCH, EXPECT_COMPLETE, AON));
        fc3.verify(ob);
        fc2.verify(ob);
        fc1.verify(ob);
    }

    // Verify sizes: the oversized AON ask remains on the book
    assert_eq!(0, ob.bid_count());
    assert_eq!(1, ob.ask_count());
}

#[test]
fn two_aon_bid_two_aon_ask() {
    // N/A: the C++ body is compiled out with `#if 1`; only the warning runs.
    println!("***** WARNING TEST TestAonsTwoBidTwoAsk is disabled");
}

#[test]
fn aon_ask_no_match_multi() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask0 = new_order(ob, SELL_SIDE, PRC2, QTY1); // no match (price)
    let mut ask1 = new_order(ob, SELL_SIDE, PRC0, QTY6); // AON

    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY4); // AON no match
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY1); // AON
    let mut bid2 = new_order(ob, BUY_SIDE, PRC1, QTY4);

    // No match
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut bid2, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(3, ob.bid_count());
    assert_eq!(1, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 2, QTY1 + QTY4));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY4));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));

    // This test was bogus -- testing a bug in the matching algorithm
    // I fixed the bug and the test started to fail.
    // So fixed the test to expect:
    // Ask1 (600 AON) should match bid0 (400 AON) + bid1(100) + bid 2(100 of 400)
    //
    // Now we need a new test of an AON that should NOT match!

    // No match
    {
        let fc0 = FillCheck::new(ob, &bid0, QTY4, PRC0 * QTY4);
        let fc1 = FillCheck::new(ob, &bid1, QTY1, QTY1 * PRC1);
        let fc2 = FillCheck::new(ob, &bid2, QTY1, PRC1 * QTY1);
        let fc3 = FillCheck::new(ob, &ask1, QTY6, PRC0 * QTY4 + QTY1 * PRC1 + PRC1 * QTY1);
        assert!(add_and_verify(ob, &mut ask1, EXPECT_MATCH, EXPECT_COMPLETE, AON));
        fc3.verify(ob);
        fc2.verify(ob);
        fc1.verify(ob);
        fc0.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC1, 1, QTY4 - QTY1));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(1, ob.ask_count());
}

#[test]
fn aon_ask_match_aon() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask0 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask1 = new_order(ob, SELL_SIDE, PRC1, QTY2); // AON
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY2); // AON
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY4);

    // No match
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));

    // Verify sizes
    assert_eq!(2, ob.bid_count());
    assert_eq!(1, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));
    assert!(dc.verify_bid(ob, PRC1, 1, QTY2));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY4));

    // Match complete
    {
        let fc1 = FillCheck::new(ob, &bid1, QTY2, PRC1 * QTY2);
        let fc3 = FillCheck::new(ob, &ask1, QTY2, PRC1 * QTY2);
        assert!(add_and_verify(ob, &mut ask1, EXPECT_MATCH, EXPECT_COMPLETE, AON));
        fc3.verify(ob);
        fc1.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY4));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(1, ob.ask_count());
}

#[test]
fn replace_aon_bid_smaller_match() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask2 = new_order(ob, SELL_SIDE, PRC3, QTY1);
    let mut ask1 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask0 = new_order(ob, SELL_SIDE, PRC1, QTY1);
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY2); // AON
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY1);

    // No match
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask2, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(2, ob.bid_count());
    assert_eq!(3, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 1, QTY2));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC3, 1, QTY1));

    // Match - complete
    {
        let fc2 = FillCheck::new(ob, &ask0, QTY1, PRC1 * QTY1);
        assert!(replace_and_verify(
            ob,
            &mut bid1,
            -(QTY1 as i32),
            PRICE_UNCHANGED,
            OrderState::Complete,
            QTY1
        ));
        fc2.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC3, 1, QTY1));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(2, ob.ask_count());
}

#[test]
fn replace_aon_bid_price_match() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask2 = new_order(ob, SELL_SIDE, PRC3, QTY1);
    let mut ask1 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask0 = new_order(ob, SELL_SIDE, PRC1, QTY1);
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY2); // AON
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY1);

    // No match
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask2, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(2, ob.bid_count());
    assert_eq!(3, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 1, QTY2));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC3, 1, QTY1));

    // Match - complete
    {
        let fc1 = FillCheck::new(ob, &ask0, QTY1, PRC1 * QTY1);
        let fc2 = FillCheck::new(ob, &ask1, QTY1, PRC2 * QTY1);
        assert!(replace_and_verify(
            ob,
            &mut bid1,
            QTY_NONE as i32,
            PRC2,
            OrderState::Complete,
            QTY2
        ));
        fc2.verify(ob);
        fc1.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC3, 1, QTY1));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(1, ob.ask_count());
}

#[test]
fn replace_bid_larger_match_aon() {
    let mut order_book = new_book();
    let ob = &mut order_book;
    let mut ask2 = new_order(ob, SELL_SIDE, PRC3, QTY1);
    let mut ask1 = new_order(ob, SELL_SIDE, PRC2, QTY1);
    let mut ask0 = new_order(ob, SELL_SIDE, PRC1, QTY2); // AON
    let mut bid1 = new_order(ob, BUY_SIDE, PRC1, QTY1);
    let mut bid0 = new_order(ob, BUY_SIDE, PRC0, QTY1);

    // No match
    assert!(add_and_verify(ob, &mut bid0, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut bid1, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask0, EXPECT_NO_MATCH, EXPECT_NO_COMPLETE, AON));
    assert!(add_and_verify(ob, &mut ask1, EXPECT_NO_MATCH, false, NO_CONDITIONS));
    assert!(add_and_verify(ob, &mut ask2, EXPECT_NO_MATCH, false, NO_CONDITIONS));

    // Verify sizes
    assert_eq!(2, ob.bid_count());
    assert_eq!(3, ob.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(ob, PRC1, 1, QTY1));
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC1, 1, QTY2));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC3, 1, QTY1));

    // Match - complete
    {
        let fc2 = FillCheck::new(ob, &ask0, QTY2, QTY2 * PRC1);
        assert!(replace_and_verify(
            ob,
            &mut bid1,
            QTY1 as i32,
            PRICE_UNCHANGED,
            OrderState::Complete,
            QTY2
        ));
        fc2.verify(ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(ob, PRC0, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC2, 1, QTY1));
    assert!(dc.verify_ask(ob, PRC3, 1, QTY1));

    // Verify sizes
    assert_eq!(1, ob.bid_count());
    assert_eq!(2, ob.ask_count());
}
