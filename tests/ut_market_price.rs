//! Port of `test/unit/ut_market_price.cpp`: market-to-market orders only
//! trade once a market price exists, either from a previous trade or set
//! explicitly.
//!
//! The C++ `SimpleOrder` state is rebuilt from the event stream by
//! `SimpleOrders`, following `SimpleOrderBook::perform_callback`:
//! `Event::Accept`/`AcceptStop` -> `accept()`, `Event::Fill` -> `fill()` on
//! both orders with cost `qty * price`, `Event::Cancel`/`CancelStop`/`Expire`
//! -> `cancel()`, `Event::Replace` -> `replace()`.

use std::collections::HashMap;

use liquibook::{DepthBook, Event, Listener, Order, OrderBook, OrderId, Price, Quantity, Side};

const SIDE_BUY: Side = Side::Buy;
const SIDE_SELL: Side = Side::Sell;

const PRC_MKT: Price = 0;
const PRC0: Price = 9900;

const Q100: Quantity = 100;

const EXPECT_MATCH: bool = true;
const EXPECT_NO_MATCH: bool = false;

const EXPECT_COMPLETE: bool = true;

type Cost = u64;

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

    fn accept(&mut self) {
        if self.state == OrderState::New {
            self.state = OrderState::Accepted;
        }
    }

    fn fill(&mut self, qty: Quantity, cost: Cost) {
        self.filled_qty += qty;
        self.filled_cost += cost;
        if self.open_qty() == 0 {
            self.state = OrderState::Complete;
        }
    }

    fn cancel(&mut self) {
        if self.state != OrderState::Complete {
            self.state = OrderState::Cancelled;
        }
    }

    fn replace(&mut self, size_delta: i64, new_price: Price) {
        if self.state == OrderState::Accepted {
            self.order_qty = self.order_qty.saturating_add_signed(size_delta);
            self.price = new_price;
        }
    }
}

#[derive(Default)]
struct SimpleOrders(HashMap<OrderId, SimpleOrder>);

impl SimpleOrders {
    fn register(&mut self, order: &Order) {
        self.0.entry(order.id).or_insert(SimpleOrder {
            state: OrderState::New,
            order_qty: order.qty,
            price: order.price,
            filled_qty: 0,
            filled_cost: 0,
        });
    }

    fn get(&self, id: OrderId) -> &SimpleOrder {
        self.0.get(&id).expect("order registered")
    }

    fn get_mut(&mut self, id: OrderId) -> &mut SimpleOrder {
        self.0.get_mut(&id).expect("order registered")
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
                let cost = qty * price;
                self.get_mut(matched).fill(qty, cost);
                self.get_mut(inbound).fill(qty, cost);
            }
            Event::Cancel { id, .. } | Event::CancelStop { id } | Event::Expire { id, .. } => {
                self.get_mut(id).cancel()
            }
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

/// `SimpleOrderBook<5>`: an order book with depth that updates its orders.
type SimpleOrderBook = OrderBook<(SimpleOrders, DepthBook<5>)>;

fn simple_order_book() -> SimpleOrderBook {
    OrderBook::with_listener("XYZ", (SimpleOrders::default(), DepthBook::new()))
}

fn simple_order(id: OrderId, side: Side, price: Price, qty: Quantity) -> Order {
    Order::limit(id, side, price, qty)
}

fn state(book: &SimpleOrderBook, order: &Order) -> SimpleOrder {
    *book.listener().0.get(order.id)
}

fn add_and_verify(
    order_book: &mut SimpleOrderBook,
    order: &Order,
    match_expected: bool,
    complete_expected: bool,
) -> bool {
    order_book.listener_mut().0.register(order);
    let matched = order_book.add(order);
    if matched == match_expected {
        let st = state(order_book, order).state;
        if complete_expected {
            // State should be complete
            OrderState::Complete == st
        } else if order.immediate_or_cancel() {
            // State should be cancelled
            OrderState::Cancelled == st
        } else {
            // State should be accepted
            OrderState::Accepted == st
        }
    } else {
        false
    }
}

/// C++ `FillCheck`: captures the expected fill totals on construction and
/// verifies them when its scope ends (here, an explicit `verify`).
struct FillCheck {
    order: Order,
    expected_filled_qty: Quantity,
    expected_open_qty: Quantity,
    expected_filled_cost: Cost,
}

impl FillCheck {
    fn new(book: &mut SimpleOrderBook, order: &Order, filled_qty: Quantity, filled_cost: Cost) -> Self {
        book.listener_mut().0.register(order);
        let o = state(book, order);
        let expected_filled_qty = o.filled_qty + filled_qty;
        Self {
            order: *order,
            expected_filled_qty,
            expected_open_qty: o.order_qty - expected_filled_qty,
            expected_filled_cost: o.filled_cost + filled_cost,
        }
    }

    fn verify(&self, book: &SimpleOrderBook) {
        let o = state(book, &self.order);
        assert_eq!(
            self.expected_filled_qty, o.filled_qty,
            "Unexpected filled quantity (order {})",
            self.order.id
        );
        assert_eq!(
            self.expected_open_qty,
            o.open_qty(),
            "Unexpected open quantity (order {})",
            self.order.id
        );
        assert_eq!(
            self.expected_filled_cost, o.filled_cost,
            "Unexpected filled cost (order {})",
            self.order.id
        );
        if self.expected_open_qty == 0 {
            assert_eq!(
                OrderState::Complete,
                o.state,
                "Unexpected state with no open quantity (order {})",
                self.order.id
            );
        } else {
            let ioc = self.order.immediate_or_cancel();
            if !ioc {
                assert_eq!(
                    OrderState::Accepted,
                    o.state,
                    "Unexpected state with open quantity (order {})",
                    self.order.id
                );
            }
            if ioc {
                assert_eq!(
                    OrderState::Cancelled,
                    o.state,
                    "Unexpected state for IOC with open quantity (order {})",
                    self.order.id
                );
            }
        }
    }
}

#[test]
fn no_mkt_to_mkt_without_previous_trade() {
    let mut order_book = simple_order_book();
    let order0 = simple_order(0, SIDE_BUY, PRC_MKT, Q100);
    let order1 = simple_order(1, SIDE_SELL, PRC_MKT, Q100);

    // Check that no market-to-market trade happens without a prior trade
    assert!(add_and_verify(&mut order_book, &order0, EXPECT_NO_MATCH, false));
    assert!(add_and_verify(&mut order_book, &order1, EXPECT_NO_MATCH, false));

    let fc0 = FillCheck::new(&mut order_book, &order0, 0, 0);
    let fc1 = FillCheck::new(&mut order_book, &order1, 0, 0);

    assert_eq!(0, order_book.market_price());

    fc1.verify(&order_book);
    fc0.verify(&order_book);
}

#[test]
fn trade_sets_market_price() {
    let mut order_book = simple_order_book();
    let order0 = simple_order(0, SIDE_BUY, PRC_MKT, Q100);
    let order1 = simple_order(1, SIDE_SELL, PRC_MKT, Q100);

    // Check that no market-to-market trade happens without a prior trade
    assert!(add_and_verify(&mut order_book, &order0, EXPECT_NO_MATCH, false));
    assert!(add_and_verify(&mut order_book, &order1, EXPECT_NO_MATCH, false));

    assert_eq!(0, order_book.market_price());

    let order2 = simple_order(2, SIDE_BUY, PRC0, Q100);

    // Scope for fill checks
    {
        let fc0 = FillCheck::new(&mut order_book, &order0, 0, 0);
        let fc1 = FillCheck::new(&mut order_book, &order1, Q100, Q100 * PRC0);
        let fc2 = FillCheck::new(&mut order_book, &order2, Q100, Q100 * PRC0);
        assert!(add_and_verify(&mut order_book, &order2, EXPECT_MATCH, EXPECT_COMPLETE));
        fc2.verify(&order_book);
        fc1.verify(&order_book);
        fc0.verify(&order_book);
    }
    assert_eq!(PRC0, order_book.market_price());

    let order3 = simple_order(3, SIDE_SELL, PRC_MKT, Q100);
    // Scope for fill checks
    {
        let fc0 = FillCheck::new(&mut order_book, &order0, Q100, Q100 * PRC0);
        let fc3 = FillCheck::new(&mut order_book, &order3, Q100, Q100 * PRC0);
        assert!(add_and_verify(&mut order_book, &order3, EXPECT_MATCH, EXPECT_COMPLETE));
        fc3.verify(&order_book);
        fc0.verify(&order_book);
    }
    assert_eq!(PRC0, order_book.market_price());
}

#[test]
fn explicitly_setting_market_price_allows_market_to_market_trades() {
    let mut order_book = simple_order_book();
    let order0 = simple_order(0, SIDE_BUY, PRC_MKT, Q100);
    let order1 = simple_order(1, SIDE_SELL, PRC_MKT, Q100);

    // Check that no market-to-market trade happens without a prior trade
    assert!(add_and_verify(&mut order_book, &order0, EXPECT_NO_MATCH, false));
    assert!(add_and_verify(&mut order_book, &order1, EXPECT_NO_MATCH, false));

    // IF WE MAKE THE MANUAL SETTING OF MARKET PRICE RETROACTIVE
    // FIX THIS TEST TO REFLECT THAT

    // Scope for fill checks
    {
        let fc0 = FillCheck::new(&mut order_book, &order0, 0, 0);
        let fc1 = FillCheck::new(&mut order_book, &order1, 0, 0);
        order_book.set_market_price(PRC0);
        fc1.verify(&order_book);
        fc0.verify(&order_book);
    }

    let order2 = simple_order(2, SIDE_BUY, PRC_MKT, Q100);
    let order3 = simple_order(3, SIDE_SELL, PRC_MKT, Q100);
    // Scope for fill checks
    {
        let fc0 = FillCheck::new(&mut order_book, &order0, Q100, Q100 * PRC0);
        let fc1 = FillCheck::new(&mut order_book, &order1, Q100, Q100 * PRC0);
        let fc2 = FillCheck::new(&mut order_book, &order2, Q100, Q100 * PRC0);
        let fc3 = FillCheck::new(&mut order_book, &order3, Q100, Q100 * PRC0);
        assert!(add_and_verify(&mut order_book, &order2, EXPECT_MATCH, EXPECT_COMPLETE));
        assert!(add_and_verify(&mut order_book, &order3, EXPECT_MATCH, EXPECT_COMPLETE));
        fc3.verify(&order_book);
        fc2.verify(&order_book);
        fc1.verify(&order_book);
        fc0.verify(&order_book);
    }
}
