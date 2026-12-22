//! Port of `test/unit/ut_listeners.cpp`: verifies which callbacks the order
//! book (order, order book, trade) and the depth book (depth, BBO) deliver.
//!
//! The C++ listener interfaces map onto the Rust event stream as follows:
//! - `OrderListener::on_accept`        -> `Event::Accept` / `Event::AcceptStop`
//! - `OrderListener::on_reject`        -> `Event::Reject`
//! - `OrderListener::on_fill`          -> `Event::Fill` (one per trade, inbound order)
//! - `OrderListener::on_cancel`        -> `Event::Cancel` / `Event::CancelStop` / `Event::Expire`
//! - `OrderListener::on_cancel_reject` -> `Event::CancelReject`
//! - `OrderListener::on_replace`       -> `Event::Replace`
//! - `OrderListener::on_replace_reject`-> `Event::ReplaceReject`
//! - `OrderBookListener::on_order_book_change` -> `Event::BookUpdate`
//! - `TradeListener::on_trade(qty, price)`     -> `Event::Fill { qty, price, .. }`
//! - `DepthListener::on_depth_change` -> `DepthListener::on_depth_change` of a `DepthBook<5, _>`
//! - `BboListener::on_bbo_change`     -> `DepthListener::on_bbo_change` of a `DepthBook<5, _>`

use liquibook::{
    Depth, DepthBook, DepthListener, Event, Listener, Order, OrderBook, OrderId, Price, Quantity,
    Side, PRICE_UNCHANGED,
};

fn buy(id: OrderId, price: Price, qty: Quantity) -> Order {
    Order::limit(id, Side::Buy, price, qty)
}

fn sell(id: OrderId, price: Price, qty: Quantity) -> Order {
    Order::limit(id, Side::Sell, price, qty)
}

#[derive(Default)]
struct TradeCbListener {
    quantities: Vec<Quantity>,
    prices: Vec<Price>,
}

impl TradeCbListener {
    fn reset(&mut self) {
        self.quantities.clear();
        self.prices.clear();
    }
}

impl Listener for TradeCbListener {
    fn on_event(&mut self, event: &Event) {
        if let Event::Fill { qty, price, .. } = *event {
            self.quantities.push(qty);
            self.prices.push(price);
        }
    }
}

#[derive(Default)]
struct OrderCbListener {
    accepts: Vec<OrderId>,
    rejects: Vec<OrderId>,
    fills: Vec<OrderId>,
    cancels: Vec<OrderId>,
    cancel_rejects: Vec<OrderId>,
    replaces: Vec<OrderId>,
    replace_rejects: Vec<OrderId>,
}

impl OrderCbListener {
    fn reset(&mut self) {
        self.accepts.clear();
        self.rejects.clear();
        self.fills.clear();
        self.cancels.clear();
        self.cancel_rejects.clear();
        self.replaces.clear();
        self.replace_rejects.clear();
    }
}

impl Listener for OrderCbListener {
    fn on_event(&mut self, event: &Event) {
        match *event {
            Event::Accept { id, .. } | Event::AcceptStop { id } => self.accepts.push(id),
            Event::Reject { id, .. } => self.rejects.push(id),
            Event::Fill { inbound, .. } => self.fills.push(inbound),
            Event::Cancel { id, .. } | Event::CancelStop { id } | Event::Expire { id, .. } => {
                self.cancels.push(id)
            }
            Event::CancelReject { id, .. } => self.cancel_rejects.push(id),
            Event::Replace { id, .. } => self.replaces.push(id),
            Event::ReplaceReject { id, .. } => self.replace_rejects.push(id),
            Event::TriggerStop { .. } | Event::BookUpdate => {}
        }
    }
}

#[test]
fn order_callbacks() {
    let order0 = sell(0, 3250, 100);
    let order1 = buy(1, 3250, 800);
    let order2 = sell(2, 3230, 0);
    let mut order3 = sell(3, 3240, 200);
    let order4 = buy(4, 3250, 600);

    let mut order_book = OrderBook::with_listener("XYZ", OrderCbListener::default());
    // Add order, should be accepted
    order_book.add(&order0);
    assert_eq!(1, order_book.listener().accepts.len());
    order_book.listener_mut().reset();
    // Add matching order, should be accepted, followed by a fill
    order_book.add(&order1);
    assert_eq!(1, order_book.listener().accepts.len());
    assert_eq!(1, order_book.listener().fills.len());
    order_book.listener_mut().reset();
    // Add invalid order, should be rejected
    order_book.add(&order2);
    assert_eq!(1, order_book.listener().rejects.len());
    order_book.listener_mut().reset();
    // Cancel only valid order, should be cancelled
    order_book.cancel(&order1);
    assert_eq!(1, order_book.listener().cancels.len());
    order_book.listener_mut().reset();
    // Cancel filled order, should be rejected
    order_book.cancel(&order0);
    assert_eq!(1, order_book.listener().cancel_rejects.len());
    order_book.listener_mut().reset();
    // Add a new order and replace it, should be replaced
    order_book.add(&order3);
    order_book.replace(&mut order3, 0, 3250);
    assert_eq!(1, order_book.listener().accepts.len());
    assert_eq!(1, order_book.listener().replaces.len());
    order_book.listener_mut().reset();
    // Add matching order, should be accepted, followed by a fill
    order_book.add(&order4);
    assert_eq!(1, order_book.listener().accepts.len());
    assert_eq!(1, order_book.listener().fills.len());
    order_book.listener_mut().reset();
    // Replace matched order, with too large of a size decrease, replace
    // should be rejected
    order_book.replace(&mut order3, -500, PRICE_UNCHANGED);
    assert_eq!(0, order_book.listener().replaces.len());
    assert_eq!(1, order_book.listener().replace_rejects.len());
}

#[derive(Default)]
struct OrderBookCbListener {
    changes: usize,
}

impl OrderBookCbListener {
    fn reset(&mut self) {
        self.changes = 0;
    }
}

impl Listener for OrderBookCbListener {
    fn on_event(&mut self, event: &Event) {
        if let Event::BookUpdate = event {
            self.changes += 1;
        }
    }
}

#[test]
fn order_book_callbacks() {
    let order0 = sell(0, 3250, 100);
    let order1 = buy(1, 3250, 800);
    let order2 = sell(2, 3230, 0);
    let mut order3 = sell(3, 3240, 200);
    let order4 = buy(4, 3250, 600);

    let mut order_book = OrderBook::with_listener("XYZ", OrderBookCbListener::default());
    // Add order, should be accepted
    order_book.add(&order0);
    assert_eq!(1, order_book.listener().changes);
    order_book.listener_mut().reset();
    // Add matching order, should be accepted, followed by a fill
    order_book.add(&order1);
    assert_eq!(1, order_book.listener().changes);
    order_book.listener_mut().reset();
    // Add invalid order, should be rejected
    order_book.add(&order2);
    assert_eq!(0, order_book.listener().changes); // NO CHANGE
    order_book.listener_mut().reset();
    // Cancel only valid order, should be cancelled
    order_book.cancel(&order1);
    assert_eq!(1, order_book.listener().changes);
    order_book.listener_mut().reset();
    // Cancel filled order, should be rejected
    order_book.cancel(&order0);
    assert_eq!(0, order_book.listener().changes); // NO CHANGE
    order_book.listener_mut().reset();
    // Add a new order and replace it, should be replaced
    order_book.add(&order3);
    order_book.replace(&mut order3, 0, 3250);
    assert_eq!(2, order_book.listener().changes);
    order_book.listener_mut().reset();
    // Add matching order, should be accepted, followed by a fill
    order_book.add(&order4);
    assert_eq!(1, order_book.listener().changes);
    order_book.listener_mut().reset();
    // Replace matched order, with too large of a size decrease, replace
    // should be rejected
    order_book.replace(&mut order3, -500, PRICE_UNCHANGED);
    assert_eq!(0, order_book.listener().changes); // NO CHANGE
}

#[derive(Default)]
struct DepthCbListener {
    changes: usize,
}

impl DepthCbListener {
    fn reset(&mut self) {
        self.changes = 0;
    }
}

impl DepthListener<5> for DepthCbListener {
    fn on_depth_change(&mut self, _depth: &Depth<5>) {
        self.changes += 1;
    }
}

#[test]
fn depth_callbacks() {
    let buy0 = buy(0, 3250, 100);
    let buy1 = buy(1, 3249, 800);
    let buy2 = buy(2, 3248, 300);
    let buy3 = buy(3, 3247, 200);
    let buy4 = buy(4, 3246, 600);
    let buy5 = buy(5, 3245, 300);
    let buy6 = buy(6, 3244, 100);
    let sell0 = sell(7, 3250, 300);
    let sell1 = sell(8, 3251, 200);
    let sell2 = sell(9, 3252, 200);
    let sell3 = sell(10, 3253, 400);
    let sell4 = sell(11, 3254, 300);
    let sell5 = sell(12, 3255, 100);
    let sell6 = sell(13, 3255, 100);

    let mut order_book = OrderBook::with_listener(
        "XYZ",
        DepthBook::<5, _>::with_listener(DepthCbListener::default()),
    );
    // Add buy orders, should be accepted
    order_book.add(&buy0);
    order_book.add(&buy1);
    order_book.add(&buy2);
    order_book.add(&buy3);
    order_book.add(&buy4);
    assert_eq!(5, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();

    // Add buy orders past end, should be accepted, but not affect depth
    order_book.add(&buy5);
    order_book.add(&buy6);
    assert_eq!(0, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();

    // Add sell orders, should be accepted and affect depth
    order_book.add(&sell5);
    order_book.add(&sell4);
    order_book.add(&sell3);
    order_book.add(&sell2);
    order_book.add(&sell1);
    order_book.add(&sell0);
    assert_eq!(6, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();

    // Add sell order past end, should be accepted, but not affect depth
    order_book.add(&sell6);
    assert_eq!(0, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();
}

#[derive(Default)]
struct BboCbListener {
    changes: usize,
}

impl BboCbListener {
    fn reset(&mut self) {
        self.changes = 0;
    }
}

impl DepthListener<5> for BboCbListener {
    fn on_bbo_change(&mut self, _depth: &Depth<5>) {
        self.changes += 1;
    }
}

#[test]
fn bbo_callbacks() {
    let buy0 = buy(0, 3250, 100);
    let buy1 = buy(1, 3249, 800);
    let buy2 = buy(2, 3248, 300);
    let buy3 = buy(3, 3247, 200);
    let buy4 = buy(4, 3246, 600);
    let buy5 = buy(5, 3245, 300);
    let buy6 = buy(6, 3244, 100);
    let sell0 = sell(7, 3250, 300);
    let sell1 = sell(8, 3251, 200);
    let sell2 = sell(9, 3252, 200);
    let sell3 = sell(10, 3253, 400);
    let sell4 = sell(11, 3254, 300);
    let sell5 = sell(12, 3255, 100);
    let sell6 = sell(13, 3255, 100);

    let mut order_book = OrderBook::with_listener(
        "XYZ",
        DepthBook::<5, _>::with_listener(BboCbListener::default()),
    );
    // Add buy orders, should be accepted
    order_book.add(&buy0);
    assert_eq!(1, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();
    order_book.add(&buy1);
    assert_eq!(0, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();
    order_book.add(&buy2);
    assert_eq!(0, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();
    order_book.add(&buy3);
    assert_eq!(0, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();
    order_book.add(&buy4);
    assert_eq!(0, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();

    // Add buy orders past end, should be accepted, but not affect depth
    order_book.add(&buy5);
    assert_eq!(0, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();
    order_book.add(&buy6);
    assert_eq!(0, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();

    // Add sell orders, should be accepted and affect bbo
    order_book.add(&sell2);
    assert_eq!(1, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();
    order_book.add(&sell1);
    assert_eq!(1, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();
    order_book.add(&sell0);
    assert_eq!(1, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();
    // Add sell orders worse than best bid, should not effect bbo
    order_book.add(&sell5);
    assert_eq!(0, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();
    order_book.add(&sell4);
    assert_eq!(0, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();
    order_book.add(&sell3);
    assert_eq!(0, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();

    // Add sell order past end, should be accepted, but not affect depth
    order_book.add(&sell6);
    assert_eq!(0, order_book.listener().listener().changes);
    order_book.listener_mut().listener_mut().reset();
}

#[test]
fn trade_callbacks() {
    let order0 = sell(0, 3250, 100);
    let order1 = buy(1, 3250, 800);
    let order2 = sell(2, 3230, 0);
    let mut order3 = sell(3, 3240, 200);
    let order4 = buy(4, 3250, 600);

    let mut order_book = OrderBook::with_listener("XYZ", TradeCbListener::default());
    // Add order, should be accepted
    order_book.add(&order0);
    assert_eq!(0, order_book.listener().quantities.len());
    order_book.listener_mut().reset();
    // Add matching order, should result in a trade
    order_book.add(&order1);
    assert_eq!(1, order_book.listener().quantities.len());
    assert_eq!(1, order_book.listener().prices.len());
    assert_eq!(100, order_book.listener().quantities[0]);
    // The trade callback passes the fixed-point price, not a cost
    assert_eq!(3250, order_book.listener().prices[0]);
    order_book.listener_mut().reset();
    // Add invalid order, should be rejected
    order_book.add(&order2);
    assert_eq!(0, order_book.listener().quantities.len());
    order_book.listener_mut().reset();
    // Cancel only valid order, should be cancelled
    order_book.cancel(&order1);
    assert_eq!(0, order_book.listener().quantities.len());
    order_book.listener_mut().reset();
    // Cancel filled order, should be rejected
    order_book.cancel(&order0);
    assert_eq!(0, order_book.listener().quantities.len());
    order_book.listener_mut().reset();
    // Add a new order and replace it, should be replaced
    order_book.add(&order3);
    order_book.replace(&mut order3, 0, 3250);
    assert_eq!(0, order_book.listener().quantities.len());
    order_book.listener_mut().reset();
    // Add matching order, should be accepted, followed by a fill
    order_book.add(&order4);
    assert_eq!(1, order_book.listener().quantities.len());
    assert_eq!(1, order_book.listener().prices.len());
    order_book.listener_mut().reset();
    // Replace matched order, with too large of a size decrease, replace
    // should be rejected
    order_book.replace(&mut order3, -500, PRICE_UNCHANGED);
    assert_eq!(0, order_book.listener().quantities.len());
}
