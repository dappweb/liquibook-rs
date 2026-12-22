//! Port of the matching cases of `test/unit/ut_order_book.cpp`: price
//! ordering of the bid and ask sides, complete, partial and repeated
//! matches, and market orders, checking book sizes, depth levels and the
//! fill quantity, cost and state of every order involved.

use std::collections::HashMap;

use liquibook::{
    DepthBook, DepthLevel, Event, Listener, Order, OrderBook, OrderId, Price, Quantity,
    RestingOrder, Side, MARKET_ORDER_PRICE,
};

type Cost = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OrderState {
    New,
    Accepted,
    Complete,
    Cancelled,
}

/// The C++ `SimpleOrder` bookkeeping: quantities, fill cost and state.
#[derive(Clone, Copy, Debug)]
struct SimpleOrder {
    order_qty: Quantity,
    filled_qty: Quantity,
    filled_cost: Cost,
    state: OrderState,
}

impl SimpleOrder {
    fn open_qty(&self) -> Quantity {
        self.order_qty.saturating_sub(self.filled_qty)
    }

    fn fill(&mut self, qty: Quantity, cost: Cost) {
        self.filled_qty += qty;
        self.filled_cost += cost;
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

/// Applies book events to the orders, as the C++ `SimpleOrderBook` callbacks do.
#[derive(Default)]
struct Orders {
    orders: HashMap<OrderId, SimpleOrder>,
}

impl Orders {
    fn get(&self, id: OrderId) -> &SimpleOrder {
        &self.orders[&id]
    }

    fn get_mut(&mut self, id: OrderId) -> &mut SimpleOrder {
        self.orders.get_mut(&id).expect("unknown order")
    }
}

impl Listener for Orders {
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
            _ => {}
        }
    }
}

type Book = OrderBook<(Orders, DepthBook<5>)>;

struct SimpleOrderBook {
    book: Book,
    next_id: OrderId,
}

impl SimpleOrderBook {
    fn new() -> Self {
        Self {
            book: OrderBook::with_listener("XYZ", (Orders::default(), DepthBook::new())),
            next_id: 0,
        }
    }

    /// `SimpleOrder(is_buy, price, qty)`; price 0 is a market order.
    fn order(&mut self, is_buy: bool, price: Price, qty: Quantity) -> Order {
        self.next_id += 1;
        let side = if is_buy { Side::Buy } else { Side::Sell };
        self.book.listener_mut().0.orders.insert(
            self.next_id,
            SimpleOrder {
                order_qty: qty,
                filled_qty: 0,
                filled_cost: 0,
                state: OrderState::New,
            },
        );
        Order::limit(self.next_id, side, price, qty)
    }

    fn state(&self, order: &Order) -> &SimpleOrder {
        self.book.listener().0.get(order.id)
    }

    fn bids_size(&self) -> usize {
        self.book.bid_count()
    }

    fn asks_size(&self) -> usize {
        self.book.ask_count()
    }

    fn bids_begin(&self) -> &RestingOrder {
        self.book.bids().next().expect("bids empty")
    }

    fn asks_begin(&self) -> &RestingOrder {
        self.book.asks().next().expect("asks empty")
    }
}

fn add_and_verify(
    ob: &mut SimpleOrderBook,
    order: &Order,
    match_expected: bool,
    complete_expected: bool,
) -> bool {
    let matched = ob.book.add(order);
    if matched != match_expected {
        return false;
    }
    let state = ob.state(order).state;
    if complete_expected {
        state == OrderState::Complete
    } else if order.immediate_or_cancel() {
        state == OrderState::Cancelled
    } else {
        state == OrderState::Accepted
    }
}

/// Expected fill of one order across an operation; call `verify` afterwards
/// where the C++ `FillCheck` destructor runs.
struct FillCheck {
    id: OrderId,
    expected_filled_qty: Quantity,
    expected_open_qty: Quantity,
    expected_filled_cost: Cost,
    ioc: bool,
}

impl FillCheck {
    fn new(ob: &SimpleOrderBook, order: &Order, filled_qty: Quantity, filled_cost: Cost) -> Self {
        let o = ob.state(order);
        let expected_filled_qty = o.filled_qty + filled_qty;
        Self {
            id: order.id,
            expected_filled_qty,
            expected_open_qty: o.order_qty - expected_filled_qty,
            expected_filled_cost: o.filled_cost + filled_cost,
            ioc: order.immediate_or_cancel(),
        }
    }

    fn verify(&self, ob: &SimpleOrderBook) {
        let o = ob.book.listener().0.get(self.id);
        assert_eq!(
            o.filled_qty, self.expected_filled_qty,
            "order {}: unexpected filled quantity",
            self.id
        );
        assert_eq!(
            o.open_qty(),
            self.expected_open_qty,
            "order {}: unexpected open quantity",
            self.id
        );
        assert_eq!(
            o.filled_cost, self.expected_filled_cost,
            "order {}: unexpected filled cost",
            self.id
        );
        if self.expected_open_qty == 0 {
            assert_eq!(
                o.state,
                OrderState::Complete,
                "order {}: unexpected state with no open quantity",
                self.id
            );
        } else if self.ioc {
            assert_eq!(
                o.state,
                OrderState::Cancelled,
                "order {}: unexpected state for IOC with open quantity",
                self.id
            );
        } else {
            assert_eq!(
                o.state,
                OrderState::Accepted,
                "order {}: unexpected state with open quantity",
                self.id
            );
        }
    }
}

/// Walks the visible depth levels in order, like the C++ `DepthCheck`.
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

    // N/A: the C++ check also rejects levels marked `is_excess`; Rust depth
    // levels have no such flag because excess levels never occupy a visible slot.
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
        matched
    }

    fn verify_bid(&mut self, ob: &SimpleOrderBook, price: Price, count: u32, qty: Quantity) -> bool {
        let level = ob.book.listener().1.depth().bid_levels()[self.next_bid];
        self.next_bid += 1;
        Self::verify_depth(&level, price, count, qty)
    }

    fn verify_ask(&mut self, ob: &SimpleOrderBook, price: Price, count: u32, qty: Quantity) -> bool {
        let level = ob.book.listener().1.depth().ask_levels()[self.next_ask];
        self.next_ask += 1;
        Self::verify_depth(&level, price, count, qty)
    }
}

/// Whether `price` sorts strictly before `key` on a side, as the C++
/// `ComparablePrice` orders it: market orders first, then best price first.
fn sorts_before(is_buy: bool, price: Price, key: Price) -> bool {
    if price == MARKET_ORDER_PRICE {
        key != MARKET_ORDER_PRICE
    } else if key == MARKET_ORDER_PRICE {
        false
    } else if is_buy {
        price > key
    } else {
        price < key
    }
}

/// `multimap::lower_bound`: the first order not sorting before `key`.
fn lower_bound<'a>(
    mut side: impl Iterator<Item = &'a RestingOrder>,
    is_buy: bool,
    key: Price,
) -> &'a RestingOrder {
    side.find(|o| !sorts_before(is_buy, o.price, key))
        .expect("lower_bound at end")
}

/// `multimap::upper_bound`: the first order sorting after `key`.
fn upper_bound<'a>(
    mut side: impl Iterator<Item = &'a RestingOrder>,
    is_buy: bool,
    key: Price,
) -> &'a RestingOrder {
    side.find(|o| sorts_before(is_buy, key, o.price))
        .expect("upper_bound at end")
}

// The C++ cases insert directly into the `Bids`/`Asks` multimaps, which the
// Rust book does not expose; they are ported by resting the orders on a book
// with an empty contra side and iterating the side in priority order.
#[test]
fn bids_multimap_sort_correct() {
    let mut ob = SimpleOrderBook::new();
    let order0 = ob.order(true, 1250, 100);
    let order1 = ob.order(true, 1255, 100);
    let order2 = ob.order(true, 1240, 100);
    let order3 = ob.order(true, MARKET_ORDER_PRICE, 100);
    let order4 = ob.order(true, 1245, 100);

    // Insert out of price order
    for o in [&order0, &order1, &order2, &order3, &order4] {
        ob.book.add(o);
    }

    // Should access in price order
    let expected_order = [&order3, &order1, &order0, &order4, &order2];
    let bids: Vec<&RestingOrder> = ob.book.bids().collect();
    assert_eq!(bids.len(), expected_order.len());
    for (expected, bid) in expected_order.iter().zip(&bids) {
        assert_eq!(expected.price, bid.price);
        assert_eq!(expected.id, bid.id);
    }

    // Should be able to search and find
    assert_eq!(upper_bound(ob.book.bids(), true, 1245).price, 1240);
    assert_eq!(lower_bound(ob.book.bids(), true, 1245).price, 1245);
}

#[test]
fn asks_multimap_sort_correct() {
    let mut ob = SimpleOrderBook::new();
    let order0 = ob.order(false, 3250, 100);
    let order1 = ob.order(false, 3235, 800);
    let order2 = ob.order(false, 3230, 200);
    let order3 = ob.order(false, 0, 200);
    let order4 = ob.order(false, 3245, 100);
    let order5 = ob.order(false, 3265, 200);

    // Insert out of price order
    for o in [&order0, &order1, &order2, &order3, &order4, &order5] {
        ob.book.add(o);
    }

    // Should access in price order
    let expected_order = [&order3, &order2, &order1, &order4, &order0, &order5];
    let asks: Vec<&RestingOrder> = ob.book.asks().collect();
    assert_eq!(asks.len(), expected_order.len());
    for (expected, ask) in expected_order.iter().zip(&asks) {
        assert_eq!(expected.price, ask.price);
        assert_eq!(expected.id, ask.id);
    }

    assert_eq!(upper_bound(ob.book.asks(), false, 3235).price, 3245);
    assert_eq!(lower_bound(ob.book.asks(), false, 3235).price, 3235);
}

#[test]
fn add_complete_bid() {
    let mut ob = SimpleOrderBook::new();
    let ask1 = ob.order(false, 1252, 100);
    let ask0 = ob.order(false, 1251, 100);
    let bid1 = ob.order(true, 1251, 100);
    let bid0 = ob.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &ask1, false, false));

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(2, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1251, 1, 100));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&ob, &bid1, 100, 125100);
        let fc2 = FillCheck::new(&ob, &ask0, 100, 125100);
        assert!(add_and_verify(&mut ob, &bid1, true, true));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(1, ob.asks_size());
}

const IS_BUY: bool = true;
const IS_SELL: bool = false;

#[test]
fn add_complete_ask() {
    let mut ob = SimpleOrderBook::new();
    let ask0 = ob.order(IS_SELL, 1251, 100);
    let ask1 = ob.order(IS_SELL, 1250, 100);
    let bid0 = ob.order(IS_BUY, 1250, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &ask0, false, false));

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(1, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1251, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&ob, &ask1, 100, 125000);
        let fc2 = FillCheck::new(&ob, &bid0, 100, 125000);
        assert!(add_and_verify(&mut ob, &ask1, true, true));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 0, 0, 0));
    assert!(dc.verify_ask(&ob, 1251, 1, 100));

    // Verify sizes
    assert_eq!(0, ob.bids_size());
    assert_eq!(1, ob.asks_size());
}

#[test]
fn add_multi_match_bid() {
    let mut ob = SimpleOrderBook::new();
    let ask1 = ob.order(false, 1252, 100);
    let ask0 = ob.order(false, 1251, 300);
    let ask2 = ob.order(false, 1251, 200);
    let bid1 = ob.order(true, 1251, 500);
    let bid0 = ob.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &ask1, false, false));
    assert!(add_and_verify(&mut ob, &ask2, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1251, 2, 500));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(3, ob.asks_size());

    // Match - complete
    {
        let fc1 = FillCheck::new(&ob, &bid1, 500, 1251 * 500);
        let fc2 = FillCheck::new(&ob, &ask2, 200, 1251 * 200);
        let fc3 = FillCheck::new(&ob, &ask0, 300, 1251 * 300);
        assert!(add_and_verify(&mut ob, &bid1, true, true));
        fc3.verify(&ob);
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(1, ob.asks_size());

    // Verify remaining
    assert_eq!(ask1.id, ob.asks_begin().id);
}

#[test]
fn add_multi_match_ask() {
    let mut ob = SimpleOrderBook::new();
    let ask1 = ob.order(false, 9252, 100);
    let ask0 = ob.order(false, 9251, 300);
    let ask2 = ob.order(false, 9251, 200);
    let ask3 = ob.order(false, 9250, 600);
    let bid0 = ob.order(true, 9250, 100);
    let bid1 = ob.order(true, 9250, 500);
    let bid2 = ob.order(true, 9248, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &bid1, false, false));
    assert!(add_and_verify(&mut ob, &bid2, false, false));
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &ask1, false, false));
    assert!(add_and_verify(&mut ob, &ask2, false, false));

    // Verify sizes
    assert_eq!(3, ob.bids_size());
    assert_eq!(3, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 9250, 2, 600));
    assert!(dc.verify_bid(&ob, 9248, 1, 100));
    assert!(dc.verify_ask(&ob, 9251, 2, 500));
    assert!(dc.verify_ask(&ob, 9252, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&ob, &ask3, 600, 9250 * 600);
        let fc2 = FillCheck::new(&ob, &bid0, 100, 9250 * 100);
        let fc3 = FillCheck::new(&ob, &bid1, 500, 9250 * 500);
        assert!(add_and_verify(&mut ob, &ask3, true, true));
        fc3.verify(&ob);
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 9248, 1, 100));
    assert!(dc.verify_ask(&ob, 9251, 2, 500));
    assert!(dc.verify_ask(&ob, 9252, 1, 100));

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(3, ob.asks_size());

    // Verify remaining
    assert_eq!(bid2.id, ob.bids_begin().id);
}

#[test]
fn add_partial_match_bid() {
    let mut ob = SimpleOrderBook::new();
    let ask0 = ob.order(false, 7253, 300);
    let ask1 = ob.order(false, 7252, 100);
    let ask2 = ob.order(false, 7251, 200);
    let bid1 = ob.order(true, 7251, 350);
    let bid0 = ob.order(true, 7250, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &ask1, false, false));
    assert!(add_and_verify(&mut ob, &ask2, false, false));

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(3, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 7250, 1, 100));
    assert!(dc.verify_ask(&ob, 7251, 1, 200));
    assert!(dc.verify_ask(&ob, 7252, 1, 100));
    assert!(dc.verify_ask(&ob, 7253, 1, 300));

    // Match - partial
    {
        let fc1 = FillCheck::new(&ob, &bid1, 200, 7251 * 200);
        let fc2 = FillCheck::new(&ob, &ask2, 200, 7251 * 200);
        assert!(add_and_verify(&mut ob, &bid1, true, false));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify sizes
    assert_eq!(2, ob.bids_size());
    assert_eq!(2, ob.asks_size());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 7251, 1, 150));
    assert!(dc.verify_bid(&ob, 7250, 1, 100));
    assert!(dc.verify_ask(&ob, 7252, 1, 100));
    assert!(dc.verify_ask(&ob, 7253, 1, 300));

    // Verify remaining
    assert_eq!(ask1.id, ob.asks_begin().id);
    assert_eq!(bid1.id, ob.bids_begin().id);
}

#[test]
fn add_partial_match_ask() {
    let mut ob = SimpleOrderBook::new();
    let ask0 = ob.order(false, 1253, 300);
    let ask1 = ob.order(false, 1251, 400);
    let bid1 = ob.order(true, 1251, 350);
    let bid0 = ob.order(true, 1250, 100);
    let bid2 = ob.order(true, 1250, 200);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &bid1, false, false));
    assert!(add_and_verify(&mut ob, &bid2, false, false));

    // Verify sizes
    assert_eq!(3, ob.bids_size());
    assert_eq!(1, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 1251, 1, 350));
    assert!(dc.verify_bid(&ob, 1250, 2, 300));
    assert!(dc.verify_ask(&ob, 1253, 1, 300));

    // Match - partial
    {
        let fc1 = FillCheck::new(&ob, &ask1, 350, 1251 * 350);
        let fc2 = FillCheck::new(&ob, &bid1, 350, 1251 * 350);
        assert!(add_and_verify(&mut ob, &ask1, true, false));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify sizes
    assert_eq!(2, ob.bids_size());
    assert_eq!(2, ob.asks_size());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1250, 2, 300));
    assert!(dc.verify_ask(&ob, 1251, 1, 50));
    assert!(dc.verify_ask(&ob, 1253, 1, 300));

    // Verify remaining
    assert_eq!(bid0.id, ob.bids_begin().id);
    assert_eq!(ask1.id, ob.asks_begin().id);
}

#[test]
fn add_multi_partial_match_bid() {
    let mut ob = SimpleOrderBook::new();
    let ask1 = ob.order(false, 1252, 100);
    let ask2 = ob.order(false, 1251, 200);
    let ask0 = ob.order(false, 1251, 300);
    let bid1 = ob.order(true, 1251, 750);
    let bid0 = ob.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &ask1, false, false));
    assert!(add_and_verify(&mut ob, &ask2, false, false));

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(3, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1251, 2, 500));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    // Match - partial
    {
        let fc1 = FillCheck::new(&ob, &bid1, 500, 1251 * 500);
        let fc2 = FillCheck::new(&ob, &ask0, 300, 1251 * 300);
        let fc3 = FillCheck::new(&ob, &ask2, 200, 1251 * 200);
        assert!(add_and_verify(&mut ob, &bid1, true, false));
        fc3.verify(&ob);
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify sizes
    assert_eq!(2, ob.bids_size());
    assert_eq!(1, ob.asks_size());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1251, 1, 250));
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    // Verify remaining
    assert_eq!(ask1.id, ob.asks_begin().id);
    assert_eq!(bid1.id, ob.bids_begin().id);
}

#[test]
fn add_multi_partial_match_ask() {
    let mut ob = SimpleOrderBook::new();
    let ask0 = ob.order(false, 1253, 300);
    let ask1 = ob.order(false, 1251, 700);
    let bid1 = ob.order(true, 1251, 370);
    let bid2 = ob.order(true, 1251, 200);
    let bid0 = ob.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &bid1, false, false));
    assert!(add_and_verify(&mut ob, &bid2, false, false));

    // Verify sizes
    assert_eq!(3, ob.bids_size());
    assert_eq!(1, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 1251, 2, 570));
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1253, 1, 300));

    // Match - partial
    {
        let fc1 = FillCheck::new(&ob, &ask1, 570, 1251 * 570);
        let fc2 = FillCheck::new(&ob, &bid1, 370, 1251 * 370);
        let fc3 = FillCheck::new(&ob, &bid2, 200, 1251 * 200);
        assert!(add_and_verify(&mut ob, &ask1, true, false));
        fc3.verify(&ob);
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(2, ob.asks_size());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1251, 1, 130));
    assert!(dc.verify_ask(&ob, 1253, 1, 300));

    // Verify remaining
    assert_eq!(bid0.id, ob.bids_begin().id);
    assert_eq!(100, ob.bids_begin().open_qty);
    assert_eq!(ask1.id, ob.asks_begin().id);
    assert_eq!(130, ob.asks_begin().open_qty);
}

#[test]
fn repeat_match_bid() {
    let mut ob = SimpleOrderBook::new();
    let ask3 = ob.order(false, 1251, 400);
    let ask2 = ob.order(false, 1251, 200);
    let ask1 = ob.order(false, 1251, 300);
    let ask0 = ob.order(false, 1251, 100);
    let bid1 = ob.order(true, 1251, 900);
    let bid0 = ob.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &bid1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 1251, 1, 900));
    assert!(dc.verify_bid(&ob, 1250, 1, 100));

    // Match - repeated
    {
        let fc1 = FillCheck::new(&ob, &bid1, 100, 125100);
        let fc2 = FillCheck::new(&ob, &ask0, 100, 125100);
        assert!(add_and_verify(&mut ob, &ask0, true, true));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1251, 1, 800));
    assert!(dc.verify_bid(&ob, 1250, 1, 100));

    {
        let fc1 = FillCheck::new(&ob, &bid1, 300, 1251 * 300);
        let fc2 = FillCheck::new(&ob, &ask1, 300, 1251 * 300);
        assert!(add_and_verify(&mut ob, &ask1, true, true));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1251, 1, 500));
    assert!(dc.verify_bid(&ob, 1250, 1, 100));

    {
        let fc1 = FillCheck::new(&ob, &bid1, 200, 1251 * 200);
        let fc2 = FillCheck::new(&ob, &ask2, 200, 1251 * 200);
        assert!(add_and_verify(&mut ob, &ask2, true, true));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1251, 1, 300));
    assert!(dc.verify_bid(&ob, 1250, 1, 100));

    {
        let fc1 = FillCheck::new(&ob, &bid1, 300, 1251 * 300);
        let fc2 = FillCheck::new(&ob, &ask3, 300, 1251 * 300);
        assert!(add_and_verify(&mut ob, &ask3, true, false));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1251, 1, 100));

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(1, ob.asks_size());
}

#[test]
fn repeat_match_ask() {
    let mut ob = SimpleOrderBook::new();
    let ask0 = ob.order(false, 1252, 100);
    let ask1 = ob.order(false, 1251, 900);
    let bid0 = ob.order(true, 1251, 100);
    let bid1 = ob.order(true, 1251, 300);
    let bid2 = ob.order(true, 1251, 200);
    let bid3 = ob.order(true, 1251, 400);

    // No match
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&ob, 1251, 1, 900));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    assert_eq!(ask1.id, ob.asks_begin().id);

    // Match - repeated
    {
        let fc1 = FillCheck::new(&ob, &ask1, 100, 125100);
        let fc2 = FillCheck::new(&ob, &bid0, 100, 125100);
        assert!(add_and_verify(&mut ob, &bid0, true, true));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&ob, 1251, 1, 800));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    {
        let fc1 = FillCheck::new(&ob, &ask1, 300, 1251 * 300);
        let fc2 = FillCheck::new(&ob, &bid1, 300, 1251 * 300);
        assert!(add_and_verify(&mut ob, &bid1, true, true));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&ob, 1251, 1, 500));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    {
        let fc1 = FillCheck::new(&ob, &ask1, 200, 1251 * 200);
        let fc2 = FillCheck::new(&ob, &bid2, 200, 1251 * 200);
        assert!(add_and_verify(&mut ob, &bid2, true, true));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&ob, 1251, 1, 300));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    {
        let fc1 = FillCheck::new(&ob, &ask1, 300, 1251 * 300);
        let fc2 = FillCheck::new(&ob, &bid3, 300, 1251 * 300);
        assert!(add_and_verify(&mut ob, &bid3, true, false));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1251, 1, 100));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(1, ob.asks_size());
}

#[test]
fn add_market_order_bid() {
    let mut ob = SimpleOrderBook::new();
    let ask1 = ob.order(false, 1252, 100);
    let ask0 = ob.order(false, 1251, 100);
    let bid1 = ob.order(true, 0, 100);
    let bid0 = ob.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &ask1, false, false));

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(2, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1251, 1, 100));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&ob, &bid1, 100, 125100);
        let fc2 = FillCheck::new(&ob, &ask0, 100, 125100);
        assert!(add_and_verify(&mut ob, &bid1, true, true));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(1, ob.asks_size());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));
}

#[test]
fn add_market_order_ask() {
    let mut ob = SimpleOrderBook::new();
    let ask0 = ob.order(false, 1252, 100);
    let ask1 = ob.order(false, 0, 100);
    let bid1 = ob.order(true, 1251, 100);
    let bid0 = ob.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &bid1, false, false));

    // Verify sizes
    assert_eq!(2, ob.bids_size());
    assert_eq!(1, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 1251, 1, 100));
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&ob, &bid1, 100, 125100);
        let fc2 = FillCheck::new(&ob, &ask1, 100, 125100);
        assert!(add_and_verify(&mut ob, &ask1, true, true));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(1, ob.asks_size());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 1252, 1, 100));
}

#[test]
fn add_market_order_bid_multiple_match() {
    let mut ob = SimpleOrderBook::new();
    let ask1 = ob.order(false, 12520, 300);
    let ask0 = ob.order(false, 12510, 200);
    let bid1 = ob.order(true, 0, 500);
    let bid0 = ob.order(true, 12500, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &ask1, false, false));

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(2, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 12500, 1, 100));
    assert!(dc.verify_ask(&ob, 12510, 1, 200));
    assert!(dc.verify_ask(&ob, 12520, 1, 300));

    // Match - complete
    {
        let fc1 = FillCheck::new(&ob, &bid1, 500, 12510 * 200 + 12520 * 300);
        let fc2 = FillCheck::new(&ob, &ask0, 200, 12510 * 200);
        let fc3 = FillCheck::new(&ob, &ask1, 300, 12520 * 300);
        assert!(add_and_verify(&mut ob, &bid1, true, true));
        fc3.verify(&ob);
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(0, ob.asks_size());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 12500, 1, 100));
    assert!(dc.verify_ask(&ob, 0, 0, 0));
}

#[test]
fn add_market_order_ask_multiple_match() {
    let mut ob = SimpleOrderBook::new();
    let ask0 = ob.order(false, 12520, 100);
    let ask1 = ob.order(false, 0, 600);
    let bid1 = ob.order(true, 12510, 200);
    let bid0 = ob.order(true, 12500, 400);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &bid1, false, false));

    // Verify sizes
    assert_eq!(2, ob.bids_size());
    assert_eq!(1, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 12510, 1, 200));
    assert!(dc.verify_bid(&ob, 12500, 1, 400));
    assert!(dc.verify_ask(&ob, 12520, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&ob, &bid0, 400, 12500 * 400);
        let fc2 = FillCheck::new(&ob, &bid1, 200, 12510 * 200);
        let fc3 = FillCheck::new(&ob, &ask1, 600, 12500 * 400 + 12510 * 200);
        assert!(add_and_verify(&mut ob, &ask1, true, true));
        fc3.verify(&ob);
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify sizes
    assert_eq!(0, ob.bids_size());
    assert_eq!(1, ob.asks_size());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 0, 0, 0));
    assert!(dc.verify_ask(&ob, 12520, 1, 100));
}

#[test]
fn match_market_order_bid() {
    let mut ob = SimpleOrderBook::new();
    let ask0 = ob.order(false, 1253, 100);
    let bid1 = ob.order(true, 0, 100);
    let bid0 = ob.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &bid1, false, false));

    // Verify sizes
    assert_eq!(2, ob.bids_size());
    assert_eq!(0, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_bid(&ob, 0, 0, 0));
    assert!(dc.verify_ask(&ob, 0, 0, 0));

    // Match - complete
    {
        let fc1 = FillCheck::new(&ob, &bid1, 100, 125300);
        let fc2 = FillCheck::new(&ob, &ask0, 100, 125300);
        assert!(add_and_verify(&mut ob, &ask0, true, true));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(0, ob.asks_size());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_ask(&ob, 0, 0, 0));
}

#[test]
fn match_market_order_ask() {
    let mut ob = SimpleOrderBook::new();
    let ask0 = ob.order(false, 1252, 100);
    let ask1 = ob.order(false, 0, 100);
    let bid0 = ob.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &ask1, false, false));

    // Verify sizes
    assert_eq!(0, ob.bids_size());
    assert_eq!(2, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&ob, 1252, 1, 100));
    assert!(dc.verify_ask(&ob, 0, 0, 0));
    assert!(dc.verify_bid(&ob, 0, 0, 0));

    // Match - complete
    {
        let fc1 = FillCheck::new(&ob, &bid0, 100, 125000);
        let fc2 = FillCheck::new(&ob, &ask1, 100, 125000);
        assert!(add_and_verify(&mut ob, &bid0, true, true));
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify sizes
    assert_eq!(0, ob.bids_size());
    assert_eq!(1, ob.asks_size());

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&ob, 1252, 1, 100));
    assert!(dc.verify_ask(&ob, 0, 0, 0));
    assert!(dc.verify_bid(&ob, 0, 0, 0));
}

#[test]
fn match_multiple_market_order_bid() {
    let mut ob = SimpleOrderBook::new();
    let ask0 = ob.order(false, 1253, 400);
    let bid1 = ob.order(true, 0, 100);
    let bid2 = ob.order(true, 0, 200);
    let bid0 = ob.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut ob, &bid0, false, false));
    assert!(add_and_verify(&mut ob, &bid1, false, false));
    assert!(add_and_verify(&mut ob, &bid2, false, false));

    // Verify sizes
    assert_eq!(3, ob.bids_size());
    assert_eq!(0, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&ob, 0, 0, 0));
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_bid(&ob, 0, 0, 0));

    // Match - complete
    {
        let fc1 = FillCheck::new(&ob, &bid1, 100, 1253 * 100);
        let fc2 = FillCheck::new(&ob, &bid2, 200, 1253 * 200);
        let fc3 = FillCheck::new(&ob, &ask0, 300, 1253 * 300);
        assert!(add_and_verify(&mut ob, &ask0, true, false));
        fc3.verify(&ob);
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify sizes
    assert_eq!(1, ob.bids_size());
    assert_eq!(1, ob.asks_size());

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&ob, 1253, 1, 100));
    assert!(dc.verify_ask(&ob, 0, 0, 0));
    assert!(dc.verify_bid(&ob, 1250, 1, 100));
    assert!(dc.verify_bid(&ob, 0, 0, 0));
}

#[test]
fn match_multiple_market_order_ask() {
    let mut ob = SimpleOrderBook::new();
    let ask0 = ob.order(false, 1252, 100);
    let ask2 = ob.order(false, 0, 400);
    let ask1 = ob.order(false, 0, 100);
    let bid0 = ob.order(true, 1250, 300);

    // No match
    assert!(add_and_verify(&mut ob, &ask0, false, false));
    assert!(add_and_verify(&mut ob, &ask1, false, false));
    assert!(add_and_verify(&mut ob, &ask2, false, false));

    // Verify sizes
    assert_eq!(0, ob.bids_size());
    assert_eq!(3, ob.asks_size());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&ob, 1252, 1, 100));
    assert!(dc.verify_ask(&ob, 0, 0, 0));
    assert!(dc.verify_bid(&ob, 0, 0, 0));

    // Match - partial
    {
        let fc1 = FillCheck::new(&ob, &bid0, 300, 1250 * 300);
        let fc2 = FillCheck::new(&ob, &ask1, 100, 1250 * 100);
        let fc3 = FillCheck::new(&ob, &ask2, 200, 1250 * 200);
        assert!(add_and_verify(&mut ob, &bid0, true, true));
        fc3.verify(&ob);
        fc2.verify(&ob);
        fc1.verify(&ob);
    }

    // Verify sizes
    assert_eq!(0, ob.bids_size());
    assert_eq!(2, ob.asks_size());

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&ob, 1252, 1, 100));
    assert!(dc.verify_ask(&ob, 0, 0, 0));
    assert!(dc.verify_bid(&ob, 0, 0, 0));
}
