//! Port of `test/unit/ut_stop_orders.cpp`: stop orders held off the market,
//! traded immediately when already on the market, triggered by a trade at
//! their stop price, and cancelled before they trigger.

use std::collections::HashMap;

use liquibook::{
    DepthBook, Event, Listener, Order, OrderBook, OrderConditions, OrderId, Price, Quantity, Side,
};

const SIDE_BUY: bool = true;
const SIDE_SELL: bool = false;

const PRC_MKT: Price = 0;
const PRC53: Price = 53;
const PRC54: Price = 54;
const PRC55: Price = 55;
const PRC56: Price = 56;
const PRC57: Price = 57;

const Q100: Quantity = 100;
const Q1000: Quantity = 1000;

const EXPECT_MATCH: bool = true;
const EXPECT_NO_MATCH: bool = false;

const EXPECT_COMPLETE: bool = true;
const EXPECT_NO_COMPLETE: bool = false;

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

fn add_and_verify(
    book: &mut SimpleOrderBook,
    order: &Order,
    match_expected: bool,
    complete_expected: bool,
    conditions: OrderConditions,
) -> bool {
    // The book combines `conditions` with the order's own conditions.
    let matched = book.add(&order.with_conditions(order.conditions | conditions));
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

fn cancel_and_verify(
    book: &mut SimpleOrderBook,
    order: &Order,
    expected_state: OrderState,
) -> bool {
    book.cancel(order);
    expected_state == simple(book, order).state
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

#[test]
fn stop_orders_off_market_no_trade() {
    let mut book = new_book();
    let order0 = new_order(&mut book, SIDE_BUY, PRC55, Q100);
    let order1 = new_order(&mut book, SIDE_SELL, PRC_MKT, Q100);

    // Enter order to generate a trade establishing market price
    assert!(add_and_verify(
        &mut book,
        &order0,
        EXPECT_NO_MATCH,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut book,
        &order1,
        EXPECT_MATCH,
        EXPECT_COMPLETE,
        NO_CONDITIONS
    ));

    assert_eq!(PRC55, book.market_price());

    let order2 = new_order_ext(&mut book, SIDE_BUY, PRC_MKT, Q100, PRC56, NO_CONDITIONS);
    let order3 = new_order_ext(&mut book, SIDE_SELL, PRC_MKT, Q100, PRC54, NO_CONDITIONS);
    assert!(add_and_verify(
        &mut book,
        &order2,
        EXPECT_NO_MATCH,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut book,
        &order3,
        EXPECT_NO_MATCH,
        false,
        NO_CONDITIONS
    ));

    // Orders were accepted, but not traded
    assert_eq!(OrderState::Accepted, simple(&book, &order2).state);
    assert_eq!(OrderState::Accepted, simple(&book, &order3).state);
}

#[test]
fn stop_market_orders_on_market_trade_immediately() {
    let mut book = new_book();
    let order0 = new_order(&mut book, SIDE_BUY, PRC55, Q100);
    let order1 = new_order(&mut book, SIDE_SELL, PRC_MKT, Q100);

    // Enter order to generate a trade establishing market price
    assert!(add_and_verify(
        &mut book,
        &order0,
        EXPECT_NO_MATCH,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut book,
        &order1,
        EXPECT_MATCH,
        EXPECT_COMPLETE,
        NO_CONDITIONS
    ));

    assert_eq!(PRC55, book.market_price());

    let order2 = new_order_ext(&mut book, SIDE_BUY, PRC_MKT, Q100, PRC55, NO_CONDITIONS);
    let order3 = new_order_ext(&mut book, SIDE_SELL, PRC_MKT, Q100, PRC55, NO_CONDITIONS);
    assert!(add_and_verify(
        &mut book,
        &order2,
        EXPECT_NO_MATCH,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut book,
        &order3,
        EXPECT_MATCH,
        EXPECT_COMPLETE,
        NO_CONDITIONS
    ));
}

#[test]
fn stop_market_orders_trade_when_stop_price_reached() {
    let mut book = new_book();
    let order0 = new_order(&mut book, SIDE_BUY, PRC53, Q100);
    let order1 = new_order(&mut book, SIDE_SELL, PRC57, Q100);
    book.set_market_price(PRC55);

    // Enter seed orders and be sure they don't trade with each other.
    assert!(add_and_verify(
        &mut book,
        &order0,
        EXPECT_NO_MATCH,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut book,
        &order1,
        EXPECT_NO_MATCH,
        false,
        NO_CONDITIONS
    ));

    // enter stop orders.  Be sure they don't trade yet
    let order2 = new_order_ext(&mut book, SIDE_BUY, PRC_MKT, Q100, PRC56, NO_CONDITIONS);
    let order3 = new_order_ext(&mut book, SIDE_SELL, PRC_MKT, Q100, PRC54, NO_CONDITIONS);
    assert!(add_and_verify(
        &mut book,
        &order2,
        EXPECT_NO_MATCH,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut book,
        &order3,
        EXPECT_NO_MATCH,
        false,
        NO_CONDITIONS
    ));

    let order4 = new_order_ext(
        &mut book,
        SIDE_BUY,
        PRC56,
        Q1000,
        0,
        OrderConditions::ALL_OR_NONE,
    );
    let order5 = new_order_ext(
        &mut book,
        SIDE_SELL,
        PRC56,
        Q1000,
        0,
        OrderConditions::ALL_OR_NONE,
    );

    // Scope for fill checks
    {
        let fc0 = FillCheck::new(&book, &order0, 0, 0, NO_CONDITIONS);
        let fc1 = FillCheck::new(&book, &order1, Q100, Q100 * PRC57, NO_CONDITIONS);
        let fc2 = FillCheck::new(&book, &order2, Q100, Q100 * PRC57, NO_CONDITIONS);
        // Trade at 56 which should trigger order2 which should trade with order 1 at order 1's price
        assert!(add_and_verify(
            &mut book,
            &order4,
            EXPECT_NO_MATCH,
            EXPECT_NO_COMPLETE,
            OrderConditions::ALL_OR_NONE
        ));
        assert!(add_and_verify(
            &mut book,
            &order5,
            EXPECT_MATCH,
            EXPECT_COMPLETE,
            OrderConditions::ALL_OR_NONE
        ));
        verify_fills(&book, &[fc0, fc1, fc2]);
    }
    assert_eq!(PRC57, book.market_price());

    let order6 = new_order_ext(
        &mut book,
        SIDE_BUY,
        PRC54,
        Q1000,
        0,
        OrderConditions::ALL_OR_NONE,
    );
    let order7 = new_order_ext(
        &mut book,
        SIDE_SELL,
        PRC54,
        Q1000,
        0,
        OrderConditions::ALL_OR_NONE,
    );

    // Scope for fill checks
    {
        let fc0 = FillCheck::new(&book, &order0, Q100, Q100 * PRC53, NO_CONDITIONS);
        let fc3 = FillCheck::new(&book, &order3, Q100, Q100 * PRC53, NO_CONDITIONS);
        // Trade at 54 which should trigger order3 which should trade with order 0 at order 0's price
        assert!(add_and_verify(
            &mut book,
            &order6,
            EXPECT_NO_MATCH,
            EXPECT_NO_COMPLETE,
            OrderConditions::ALL_OR_NONE
        ));
        assert!(add_and_verify(
            &mut book,
            &order7,
            EXPECT_MATCH,
            EXPECT_COMPLETE,
            OrderConditions::ALL_OR_NONE
        ));
        verify_fills(&book, &[fc0, fc3]);
    }
    assert_eq!(PRC53, book.market_price());
}

#[test]
fn stop_orders_cancel_before_trigger() {
    let mut book = new_book();
    book.set_market_price(PRC55);

    let bid = new_order_ext(&mut book, SIDE_BUY, PRC_MKT, Q100, PRC56, NO_CONDITIONS);
    let ask = new_order_ext(&mut book, SIDE_SELL, PRC_MKT, Q100, PRC54, NO_CONDITIONS);
    assert!(add_and_verify(
        &mut book,
        &bid,
        EXPECT_NO_MATCH,
        false,
        NO_CONDITIONS
    ));
    assert!(add_and_verify(
        &mut book,
        &ask,
        EXPECT_NO_MATCH,
        false,
        NO_CONDITIONS
    ));

    // Orders were accepted, but not traded
    assert_eq!(OrderState::Accepted, simple(&book, &bid).state);
    assert_eq!(OrderState::Accepted, simple(&book, &ask).state);
    // Cancel bid and ask
    assert!(cancel_and_verify(&mut book, &bid, OrderState::Cancelled));
    assert!(cancel_and_verify(&mut book, &ask, OrderState::Cancelled));
}
