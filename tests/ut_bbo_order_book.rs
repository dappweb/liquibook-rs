//! Port of `test/unit/ut_bbo_order_book.cpp`: verifies BBO (top-of-book)
//! levels, order counts, quantities, and BBO change stamps across matching,
//! market orders, cancels, excess-level restoration, and replaces.
//!
//! The Rust book does not track per-order state, so `Harness` rebuilds the
//! C++ `SimpleOrder` view (state, filled quantity, filled cost) from the
//! book's events, the same way `SimpleOrderBook` applies its callbacks.

use std::collections::HashMap;

use liquibook::{
    ChangeId, DepthBook, Event, Order, OrderBook, OrderId, Price, Quantity, Side,
    MARKET_ORDER_PRICE, PRICE_UNCHANGED, SIZE_UNCHANGED,
};

type Book = OrderBook<(Vec<Event>, DepthBook<5>)>;
type Cost = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OrderState {
    New,
    Accepted,
    Complete,
    Cancelled,
}

struct SimpleOrder {
    order: Order,
    state: OrderState,
    filled_qty: Quantity,
    filled_cost: Cost,
}

impl SimpleOrder {
    fn price(&self) -> Price {
        self.order.price
    }

    fn order_qty(&self) -> Quantity {
        self.order.qty
    }

    fn open_qty(&self) -> Quantity {
        self.order.qty.saturating_sub(self.filled_qty)
    }

    fn fill(&mut self, qty: Quantity, cost: Cost) {
        self.filled_qty += qty;
        self.filled_cost += cost;
        if self.open_qty() == 0 {
            self.state = OrderState::Complete;
        }
    }
}

struct Harness {
    book: Book,
    orders: HashMap<OrderId, SimpleOrder>,
    next_id: OrderId,
}

impl Harness {
    fn new() -> Self {
        Self {
            book: OrderBook::with_listener("XYZ", (Vec::new(), DepthBook::new())),
            orders: HashMap::new(),
            next_id: 0,
        }
    }

    fn order(&mut self, is_buy: bool, price: Price, qty: Quantity) -> OrderId {
        self.next_id += 1;
        let side = if is_buy { Side::Buy } else { Side::Sell };
        let id = self.next_id;
        self.orders.insert(
            id,
            SimpleOrder {
                order: Order::limit(id, side, price, qty),
                state: OrderState::New,
                filled_qty: 0,
                filled_cost: 0,
            },
        );
        id
    }

    fn o(&self, id: OrderId) -> &SimpleOrder {
        &self.orders[&id]
    }

    fn add(&mut self, id: OrderId) -> bool {
        let order = self.orders[&id].order;
        let matched = self.book.add(&order);
        self.apply_events();
        matched
    }

    fn cancel(&mut self, id: OrderId) {
        let order = self.orders[&id].order;
        self.book.cancel(&order);
        self.apply_events();
    }

    fn replace(&mut self, id: OrderId, size_delta: i64, new_price: Price) -> bool {
        let order = &mut self.orders.get_mut(&id).unwrap().order;
        let matched = self.book.replace(order, size_delta, new_price);
        self.apply_events();
        matched
    }

    fn apply_events(&mut self) {
        let events = std::mem::take(&mut self.book.listener_mut().0);
        for event in events {
            match event {
                Event::Accept { id, .. } => {
                    let o = self.orders.get_mut(&id).unwrap();
                    if o.state == OrderState::New {
                        o.state = OrderState::Accepted;
                    }
                }
                Event::Fill {
                    inbound,
                    matched,
                    qty,
                    price,
                    ..
                } => {
                    self.orders.get_mut(&inbound).unwrap().fill(qty, qty * price);
                    self.orders.get_mut(&matched).unwrap().fill(qty, qty * price);
                }
                Event::Cancel { id, .. } | Event::Expire { id, .. } => {
                    let o = self.orders.get_mut(&id).unwrap();
                    if o.state != OrderState::Complete {
                        o.state = OrderState::Cancelled;
                    }
                }
                _ => {}
            }
        }
    }

    fn bid_count(&self) -> usize {
        self.book.bid_count()
    }

    fn ask_count(&self) -> usize {
        self.book.ask_count()
    }

    fn first_bid(&self) -> (OrderId, Quantity) {
        let o = self.book.bids().next().expect("bids not empty");
        (o.id, o.open_qty)
    }

    fn first_ask(&self) -> (OrderId, Quantity) {
        let o = self.book.asks().next().expect("asks not empty");
        (o.id, o.open_qty)
    }
}

fn add_and_verify(
    h: &mut Harness,
    id: OrderId,
    match_expected: bool,
    complete_expected: bool,
) -> bool {
    let matched = h.add(id);
    if matched == match_expected {
        if complete_expected {
            h.o(id).state == OrderState::Complete
        } else {
            h.o(id).state == OrderState::Accepted
        }
    } else {
        false
    }
}

fn cancel_and_verify(h: &mut Harness, id: OrderId, expected_state: OrderState) -> bool {
    h.cancel(id);
    expected_state == h.o(id).state
}

fn replace_and_verify(
    h: &mut Harness,
    id: OrderId,
    size_change: i64,
    new_price: Price,
    expected_state: OrderState,
) -> bool {
    let o = h.o(id);
    let expected_order_qty = o.order_qty() as i64 + size_change;
    let expected_open_qty = o.open_qty() as i64 + size_change;
    let expected_price = if new_price == PRICE_UNCHANGED {
        o.price()
    } else {
        new_price
    };

    h.replace(id, size_change, new_price);

    let o = h.o(id);
    let mut correct = true;
    if expected_state != o.state {
        correct = false;
        println!("State {:?}", o.state);
    }
    if expected_order_qty != o.order_qty() as i64 {
        correct = false;
        println!("Order Qty {}", o.order_qty());
    }
    if expected_open_qty != o.open_qty() as i64 {
        correct = false;
        println!("Open Qty {}", o.open_qty());
    }
    if expected_price != o.price() {
        correct = false;
        println!("Price {}", o.price());
    }
    correct
}

/// Captures the expected fill totals of an order before an operation;
/// `verify` checks them afterwards (the C++ destructor check).
struct FillCheck {
    id: OrderId,
    expected_filled_qty: Quantity,
    expected_open_qty: Quantity,
    expected_filled_cost: Cost,
}

impl FillCheck {
    fn new(h: &Harness, id: OrderId, filled_qty: Quantity, filled_cost: Cost) -> Self {
        let o = h.o(id);
        let expected_filled_qty = o.filled_qty + filled_qty;
        Self {
            id,
            expected_filled_qty,
            expected_open_qty: o.order_qty() - expected_filled_qty,
            expected_filled_cost: o.filled_cost + filled_cost,
        }
    }

    fn verify(self, h: &Harness) {
        let o = h.o(self.id);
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
        if self.expected_open_qty == 0 {
            assert_eq!(
                o.state,
                OrderState::Complete,
                "Unexpected state with no open quantity (order {})",
                self.id
            );
        } else {
            assert_eq!(
                o.state,
                OrderState::Accepted,
                "Unexpected state with open quantity (order {})",
                self.id
            );
        }
    }
}

/// Walks the visible depth levels from the best, one level per call.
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
        matched
    }

    fn verify_bid(&mut self, h: &Harness, price: Price, count: u32, qty: Quantity) -> bool {
        let level = &h.book.listener().1.depth().bid_levels()[self.next_bid];
        self.next_bid += 1;
        Self::verify_depth(level, price, count, qty)
    }

    fn verify_ask(&mut self, h: &Harness, price: Price, count: u32, qty: Quantity) -> bool {
        let level = &h.book.listener().1.depth().ask_levels()[self.next_ask];
        self.next_ask += 1;
        Self::verify_depth(level, price, count, qty)
    }
}

struct ChangedChecker {
    last_change: ChangeId,
}

impl ChangedChecker {
    fn new(h: &Harness) -> Self {
        Self {
            last_change: h.book.listener().1.depth().last_change(),
        }
    }

    fn reset(&mut self, h: &Harness) {
        self.last_change = h.book.listener().1.depth().last_change();
    }

    fn verify_bbo_changed(&self, h: &Harness, bid_changed: bool, ask_changed: bool) -> bool {
        let d = h.book.listener().1.depth();
        let mut matched = true;
        if d.bid_levels()[0].changed_since(self.last_change) != bid_changed {
            println!("best bid changed_since != {bid_changed}");
            matched = false;
        }
        if d.ask_levels()[0].changed_since(self.last_change) != ask_changed {
            println!("best ask changed_since != {ask_changed}");
            matched = false;
        }
        matched
    }
}

/// Adds a resting book of 11 asks (1250..1258) and 13 bids (1249..1241)
/// shared by the restore-depth cases. Returns (asks, bids) ids by index.
fn add_deep_book(h: &mut Harness) -> ([OrderId; 11], [OrderId; 13]) {
    let ask10 = h.order(false, 1258, 600);
    let ask9 = h.order(false, 1257, 700);
    let ask8 = h.order(false, 1256, 100);
    let ask7 = h.order(false, 1256, 100);
    let ask6 = h.order(false, 1255, 500);
    let ask5 = h.order(false, 1255, 200);
    let ask4 = h.order(false, 1254, 300);
    let ask3 = h.order(false, 1252, 200);
    let ask2 = h.order(false, 1252, 100);
    let ask1 = h.order(false, 1251, 400);
    let ask0 = h.order(false, 1250, 500);

    let bid0 = h.order(true, 1249, 100);
    let bid1 = h.order(true, 1249, 200);
    let bid2 = h.order(true, 1249, 200);
    let bid3 = h.order(true, 1248, 400);
    let bid4 = h.order(true, 1246, 600);
    let bid5 = h.order(true, 1246, 500);
    let bid6 = h.order(true, 1245, 200);
    let bid7 = h.order(true, 1245, 100);
    let bid8 = h.order(true, 1245, 200);
    let bid9 = h.order(true, 1244, 700);
    let bid10 = h.order(true, 1244, 300);
    let bid11 = h.order(true, 1242, 300);
    let bid12 = h.order(true, 1241, 400);

    let asks = [
        ask0, ask1, ask2, ask3, ask4, ask5, ask6, ask7, ask8, ask9, ask10,
    ];
    let bids = [
        bid0, bid1, bid2, bid3, bid4, bid5, bid6, bid7, bid8, bid9, bid10, bid11, bid12,
    ];

    // No match
    for &id in asks.iter().chain(bids.iter()) {
        assert!(add_and_verify(h, id, false, false));
    }

    // Verify sizes
    assert_eq!(13, h.bid_count());
    assert_eq!(11, h.ask_count());
    (asks, bids)
}

#[test]
fn bbo_bids_multimap_sort_correct() {
    // N/A: the C++ case inserts into the `SimpleOrderBook::Bids` multimap
    // keyed by `ComparablePrice` directly. The Rust book does not expose its
    // containers, so the orders rest in an otherwise empty book and the
    // priority-ordered `bids()` iterator stands in for the multimap.
    let mut h = Harness::new();
    let order0 = h.order(true, 1250, 100);
    let order1 = h.order(true, 1255, 100);
    let order2 = h.order(true, 1240, 100);
    let order3 = h.order(true, 0, 100);
    let order4 = h.order(true, 1245, 100);

    // Insert out of price order
    for id in [order0, order1, order2, order3, order4] {
        h.add(id);
    }

    // Should access in price order
    let expected_order = [order3, order1, order0, order4, order2];
    let bids: Vec<_> = h.book.bids().copied().collect();
    assert_eq!(expected_order.len(), bids.len());
    for (bid, &expected) in bids.iter().zip(expected_order.iter()) {
        if h.o(expected).price() == MARKET_ORDER_PRICE {
            assert_eq!(MARKET_ORDER_PRICE, bid.price);
        } else {
            assert_eq!(h.o(expected).price(), bid.price);
        }
        assert_eq!(expected, bid.id);
    }

    // Should be able to search and find
    // upper_bound(1245): first entry sorting after 1245.
    let upper = bids
        .iter()
        .find(|o| o.price != MARKET_ORDER_PRICE && o.price < 1245)
        .unwrap();
    assert_eq!(h.o(upper.id).price(), 1240);
    // lower_bound(1245): first entry not sorting before 1245.
    let lower = bids
        .iter()
        .find(|o| o.price != MARKET_ORDER_PRICE && o.price <= 1245)
        .unwrap();
    assert_eq!(h.o(lower.id).price(), 1245);
}

#[test]
fn bbo_asks_multimap_sort_correct() {
    // N/A: see `bbo_bids_multimap_sort_correct`. The C++ map key of a
    // market ask is `MARKET_ORDER_ASK_SORT_PRICE`; the Rust book has no sort
    // key, so the resting market ask is checked for `MARKET_ORDER_PRICE`.
    let mut h = Harness::new();
    let order0 = h.order(false, 3250, 100);
    let order1 = h.order(false, 3235, 800);
    let order2 = h.order(false, 3230, 200);
    let order3 = h.order(false, 0, 200);
    let order4 = h.order(false, 3245, 100);
    let order5 = h.order(false, 3265, 200);

    // Insert out of price order
    for id in [order0, order1, order2, order3, order4, order5] {
        h.add(id);
    }

    // Should access in price order
    let expected_order = [order3, order2, order1, order4, order0, order5];
    let asks: Vec<_> = h.book.asks().copied().collect();
    assert_eq!(expected_order.len(), asks.len());
    for (ask, &expected) in asks.iter().zip(expected_order.iter()) {
        if h.o(expected).price() == MARKET_ORDER_PRICE {
            assert_eq!(MARKET_ORDER_PRICE, ask.price);
        } else {
            assert_eq!(h.o(expected).price(), ask.price);
        }
        assert_eq!(expected, ask.id);
    }

    // upper_bound(3235): first entry sorting after 3235.
    let upper = asks
        .iter()
        .find(|o| o.price != MARKET_ORDER_PRICE && o.price > 3235)
        .unwrap();
    assert_eq!(h.o(upper.id).price(), 3245);
    // lower_bound(3235): first entry not sorting before 3235.
    let lower = asks
        .iter()
        .find(|o| o.price != MARKET_ORDER_PRICE && o.price >= 3235)
        .unwrap();
    assert_eq!(h.o(lower.id).price(), 3235);
}

#[test]
fn bbo_add_complete_bid() {
    let mut h = Harness::new();
    let mut cc = ChangedChecker::new(&h);
    let ask1 = h.order(false, 1252, 100);
    let ask0 = h.order(false, 1251, 100);
    let bid1 = h.order(true, 1251, 100);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(2, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1251, 1, 100));
    assert!(cc.verify_bbo_changed(&h, true, true));
    cc.reset(&h);

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, bid1, 100, 125100);
        let fc2 = FillCheck::new(&h, ask0, 100, 125100);
        assert!(add_and_verify(&mut h, bid1, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1252, 1, 100));
    assert!(cc.verify_bbo_changed(&h, false, true));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(1, h.ask_count());
}

#[test]
fn bbo_add_complete_ask() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 1251, 100);
    let ask1 = h.order(false, 1250, 100);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1251, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, ask1, 100, 125000);
        let fc2 = FillCheck::new(&h, bid0, 100, 125000);
        assert!(add_and_verify(&mut h, ask1, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 0, 0, 0));
    assert!(dc.verify_ask(&h, 1251, 1, 100));

    // Verify sizes
    assert_eq!(0, h.bid_count());
    assert_eq!(1, h.ask_count());
}

#[test]
fn bbo_add_multi_match_bid() {
    let mut h = Harness::new();
    let mut cc = ChangedChecker::new(&h);
    let ask1 = h.order(false, 1252, 100);
    let ask0 = h.order(false, 1251, 300);
    let ask2 = h.order(false, 1251, 200);
    let bid1 = h.order(true, 1251, 500);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));
    assert!(add_and_verify(&mut h, ask2, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1251, 2, 500));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(3, h.ask_count());
    cc.reset(&h);

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, bid1, 500, 1251 * 500);
        let fc2 = FillCheck::new(&h, ask2, 200, 1251 * 200);
        let fc3 = FillCheck::new(&h, ask0, 300, 1251 * 300);
        assert!(add_and_verify(&mut h, bid1, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1252, 1, 100));
    assert!(cc.verify_bbo_changed(&h, false, true));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify remaining
    assert_eq!(ask1, h.first_ask().0);
}

#[test]
fn bbo_add_multi_match_ask() {
    let mut h = Harness::new();
    let ask1 = h.order(false, 9252, 100);
    let ask0 = h.order(false, 9251, 300);
    let ask2 = h.order(false, 9251, 200);
    let ask3 = h.order(false, 9250, 600);
    let bid0 = h.order(true, 9250, 100);
    let bid1 = h.order(true, 9250, 500);
    let bid2 = h.order(true, 9248, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));
    assert!(add_and_verify(&mut h, bid2, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));
    assert!(add_and_verify(&mut h, ask2, false, false));

    // Verify sizes
    assert_eq!(3, h.bid_count());
    assert_eq!(3, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 9250, 2, 600));
    assert!(dc.verify_ask(&h, 9251, 2, 500));

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, ask3, 600, 9250 * 600);
        let fc2 = FillCheck::new(&h, bid0, 100, 9250 * 100);
        let fc3 = FillCheck::new(&h, bid1, 500, 9250 * 500);
        assert!(add_and_verify(&mut h, ask3, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 9248, 1, 100));
    assert!(dc.verify_ask(&h, 9251, 2, 500));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(3, h.ask_count());

    // Verify remaining
    assert_eq!(bid2, h.first_bid().0);
}

#[test]
fn bbo_add_partial_match_bid() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 7253, 300);
    let ask1 = h.order(false, 7252, 100);
    let ask2 = h.order(false, 7251, 200);
    let bid1 = h.order(true, 7251, 350);
    let bid0 = h.order(true, 7250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));
    assert!(add_and_verify(&mut h, ask2, false, false));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(3, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 7250, 1, 100));
    assert!(dc.verify_ask(&h, 7251, 1, 200));

    // Match - partial
    {
        let fc1 = FillCheck::new(&h, bid1, 200, 7251 * 200);
        let fc2 = FillCheck::new(&h, ask2, 200, 7251 * 200);
        assert!(add_and_verify(&mut h, bid1, true, false));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify sizes
    assert_eq!(2, h.bid_count());
    assert_eq!(2, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 7251, 1, 150));
    assert!(dc.verify_ask(&h, 7252, 1, 100));

    // Verify remaining
    assert_eq!(ask1, h.first_ask().0);
    assert_eq!(bid1, h.first_bid().0);
}

#[test]
fn bbo_add_partial_match_ask() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 1253, 300);
    let ask1 = h.order(false, 1251, 400);
    let bid1 = h.order(true, 1251, 350);
    let bid0 = h.order(true, 1250, 100);
    let bid2 = h.order(true, 1250, 200);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));
    assert!(add_and_verify(&mut h, bid2, false, false));

    // Verify sizes
    assert_eq!(3, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1251, 1, 350));
    assert!(dc.verify_ask(&h, 1253, 1, 300));

    // Match - partial
    {
        let fc1 = FillCheck::new(&h, ask1, 350, 1251 * 350);
        let fc2 = FillCheck::new(&h, bid1, 350, 1251 * 350);
        assert!(add_and_verify(&mut h, ask1, true, false));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify sizes
    assert_eq!(2, h.bid_count());
    assert_eq!(2, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 2, 300));
    assert!(dc.verify_ask(&h, 1251, 1, 50));

    // Verify remaining
    assert_eq!(bid0, h.first_bid().0);
    assert_eq!(ask1, h.first_ask().0);
}

#[test]
fn bbo_add_multi_partial_match_bid() {
    let mut h = Harness::new();
    let ask1 = h.order(false, 1252, 100);
    let ask2 = h.order(false, 1251, 200);
    let ask0 = h.order(false, 1251, 300);
    let bid1 = h.order(true, 1251, 750);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));
    assert!(add_and_verify(&mut h, ask2, false, false));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(3, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1251, 2, 500));

    // Match - partial
    {
        let fc1 = FillCheck::new(&h, bid1, 500, 1251 * 500);
        let fc2 = FillCheck::new(&h, ask0, 300, 1251 * 300);
        let fc3 = FillCheck::new(&h, ask2, 200, 1251 * 200);
        assert!(add_and_verify(&mut h, bid1, true, false));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify sizes
    assert_eq!(2, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 250));
    assert!(dc.verify_ask(&h, 1252, 1, 100));

    // Verify remaining
    assert_eq!(ask1, h.first_ask().0);
    assert_eq!(bid1, h.first_bid().0);
}

#[test]
fn bbo_add_multi_partial_match_ask() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 1253, 300);
    let ask1 = h.order(false, 1251, 700);
    let bid1 = h.order(true, 1251, 370);
    let bid2 = h.order(true, 1251, 200);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));
    assert!(add_and_verify(&mut h, bid2, false, false));

    // Verify sizes
    assert_eq!(3, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1251, 2, 570));
    assert!(dc.verify_ask(&h, 1253, 1, 300));

    // Match - partial
    {
        let fc1 = FillCheck::new(&h, ask1, 570, 1251 * 570);
        let fc2 = FillCheck::new(&h, bid1, 370, 1251 * 370);
        let fc3 = FillCheck::new(&h, bid2, 200, 1251 * 200);
        assert!(add_and_verify(&mut h, ask1, true, false));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(2, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1251, 1, 130));

    // Verify remaining
    assert_eq!(bid0, h.first_bid().0);
    assert_eq!(100, h.first_bid().1);
    assert_eq!(ask1, h.first_ask().0);
    assert_eq!(130, h.first_ask().1);
}

#[test]
fn bbo_repeat_match_bid() {
    let mut h = Harness::new();
    let ask3 = h.order(false, 1251, 400);
    let ask2 = h.order(false, 1251, 200);
    let ask1 = h.order(false, 1251, 300);
    let ask0 = h.order(false, 1251, 100);
    let bid1 = h.order(true, 1251, 900);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1251, 1, 900));

    // Match - repeated
    {
        let fc1 = FillCheck::new(&h, bid1, 100, 125100);
        let fc2 = FillCheck::new(&h, ask0, 100, 125100);
        assert!(add_and_verify(&mut h, ask0, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 800));

    {
        let fc1 = FillCheck::new(&h, bid1, 300, 1251 * 300);
        let fc2 = FillCheck::new(&h, ask1, 300, 1251 * 300);
        assert!(add_and_verify(&mut h, ask1, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 500));

    {
        let fc1 = FillCheck::new(&h, bid1, 200, 1251 * 200);
        let fc2 = FillCheck::new(&h, ask2, 200, 1251 * 200);
        assert!(add_and_verify(&mut h, ask2, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 300));

    {
        let fc1 = FillCheck::new(&h, bid1, 300, 1251 * 300);
        let fc2 = FillCheck::new(&h, ask3, 300, 1251 * 300);
        assert!(add_and_verify(&mut h, ask3, true, false));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1251, 1, 100));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(1, h.ask_count());
}

#[test]
fn bbo_repeat_match_ask() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 1252, 100);
    let ask1 = h.order(false, 1251, 900);
    let bid0 = h.order(true, 1251, 100);
    let bid1 = h.order(true, 1251, 300);
    let bid2 = h.order(true, 1251, 200);
    let bid3 = h.order(true, 1251, 400);

    // No match
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&h, 1251, 1, 900));

    assert_eq!(ask1, h.first_ask().0);

    // Match - repeated
    {
        let fc1 = FillCheck::new(&h, ask1, 100, 125100);
        let fc2 = FillCheck::new(&h, bid0, 100, 125100);
        assert!(add_and_verify(&mut h, bid0, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&h, 1251, 1, 800));

    {
        let fc1 = FillCheck::new(&h, ask1, 300, 1251 * 300);
        let fc2 = FillCheck::new(&h, bid1, 300, 1251 * 300);
        assert!(add_and_verify(&mut h, bid1, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&h, 1251, 1, 500));

    {
        let fc1 = FillCheck::new(&h, ask1, 200, 1251 * 200);
        let fc2 = FillCheck::new(&h, bid2, 200, 1251 * 200);
        assert!(add_and_verify(&mut h, bid2, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&h, 1251, 1, 300));

    {
        let fc1 = FillCheck::new(&h, ask1, 300, 1251 * 300);
        let fc2 = FillCheck::new(&h, bid3, 300, 1251 * 300);
        assert!(add_and_verify(&mut h, bid3, true, false));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 100));
    assert!(dc.verify_ask(&h, 1252, 1, 100));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(1, h.ask_count());
}

#[test]
fn bbo_add_market_order_bid() {
    let mut h = Harness::new();
    let ask1 = h.order(false, 1252, 100);
    let ask0 = h.order(false, 1251, 100);
    let bid1 = h.order(true, 0, 100);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(2, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1251, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, bid1, 100, 125100);
        let fc2 = FillCheck::new(&h, ask0, 100, 125100);
        assert!(add_and_verify(&mut h, bid1, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1252, 1, 100));
}

#[test]
fn bbo_add_market_order_ask() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 1252, 100);
    let ask1 = h.order(false, 0, 100);
    let bid1 = h.order(true, 1251, 100);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));

    // Verify sizes
    assert_eq!(2, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1251, 1, 100));
    assert!(dc.verify_ask(&h, 1252, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, bid1, 100, 125100);
        let fc2 = FillCheck::new(&h, ask1, 100, 125100);
        assert!(add_and_verify(&mut h, ask1, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1252, 1, 100));
}

#[test]
fn bbo_add_market_order_bid_multiple_match() {
    let mut h = Harness::new();
    let ask1 = h.order(false, 12520, 300);
    let ask0 = h.order(false, 12510, 200);
    let bid1 = h.order(true, 0, 500);
    let bid0 = h.order(true, 12500, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(2, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 12500, 1, 100));
    assert!(dc.verify_ask(&h, 12510, 1, 200));

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, bid1, 500, 12510 * 200 + 12520 * 300);
        let fc2 = FillCheck::new(&h, ask0, 200, 12510 * 200);
        let fc3 = FillCheck::new(&h, ask1, 300, 12520 * 300);
        assert!(add_and_verify(&mut h, bid1, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(0, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 12500, 1, 100));
    assert!(dc.verify_ask(&h, 0, 0, 0));
}

#[test]
fn bbo_add_market_order_ask_multiple_match() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 12520, 100);
    let ask1 = h.order(false, 0, 600);
    let bid1 = h.order(true, 12510, 200);
    let bid0 = h.order(true, 12500, 400);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));

    // Verify sizes
    assert_eq!(2, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 12510, 1, 200));
    assert!(dc.verify_ask(&h, 12520, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, bid0, 400, 12500 * 400);
        let fc2 = FillCheck::new(&h, bid1, 200, 12510 * 200);
        let fc3 = FillCheck::new(&h, ask1, 600, 12500 * 400 + 12510 * 200);
        assert!(add_and_verify(&mut h, ask1, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify sizes
    assert_eq!(0, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 0, 0, 0));
    assert!(dc.verify_ask(&h, 12520, 1, 100));
}

#[test]
fn bbo_match_market_order_bid() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 1253, 100);
    let bid1 = h.order(true, 0, 100);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));

    // Verify sizes
    assert_eq!(2, h.bid_count());
    assert_eq!(0, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 0, 0, 0));

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, bid1, 100, 125300);
        let fc2 = FillCheck::new(&h, ask0, 100, 125300);
        assert!(add_and_verify(&mut h, ask0, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(0, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 0, 0, 0));
}

#[test]
fn bbo_match_market_order_ask() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 1252, 100);
    let ask1 = h.order(false, 0, 100);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify sizes
    assert_eq!(0, h.bid_count());
    assert_eq!(2, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&h, 1252, 1, 100));
    assert!(dc.verify_bid(&h, 0, 0, 0));

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, bid0, 100, 125000);
        let fc2 = FillCheck::new(&h, ask1, 100, 125000);
        assert!(add_and_verify(&mut h, bid0, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify sizes
    assert_eq!(0, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&h, 1252, 1, 100));
}

#[test]
fn bbo_match_multiple_market_order_bid() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 1253, 400);
    let bid1 = h.order(true, 0, 100);
    let bid2 = h.order(true, 0, 200);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));
    assert!(add_and_verify(&mut h, bid2, false, false));

    // Verify sizes
    assert_eq!(3, h.bid_count());
    assert_eq!(0, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&h, 0, 0, 0));
    assert!(dc.verify_bid(&h, 1250, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, bid1, 100, 1253 * 100);
        let fc2 = FillCheck::new(&h, bid2, 200, 1253 * 200);
        let fc3 = FillCheck::new(&h, ask0, 300, 1253 * 300);
        assert!(add_and_verify(&mut h, ask0, true, false));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&h, 1253, 1, 100));
    assert!(dc.verify_bid(&h, 1250, 1, 100));
}

#[test]
fn bbo_match_multiple_market_order_ask() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 1252, 100);
    let ask2 = h.order(false, 0, 400);
    let ask1 = h.order(false, 0, 100);
    let bid0 = h.order(true, 1250, 300);

    // No match
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));
    assert!(add_and_verify(&mut h, ask2, false, false));

    // Verify sizes
    assert_eq!(0, h.bid_count());
    assert_eq!(3, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&h, 1252, 1, 100));
    assert!(dc.verify_bid(&h, 0, 0, 0));

    // Match - partial
    {
        let fc1 = FillCheck::new(&h, bid0, 300, 1250 * 300);
        let fc2 = FillCheck::new(&h, ask1, 100, 1250 * 100);
        let fc3 = FillCheck::new(&h, ask2, 200, 1250 * 200);
        assert!(add_and_verify(&mut h, bid0, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify sizes
    assert_eq!(0, h.bid_count());
    assert_eq!(2, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&h, 1252, 1, 100));
    assert!(dc.verify_bid(&h, 0, 0, 0));
}

#[test]
fn bbo_cancel_bid() {
    let mut h = Harness::new();
    let ask1 = h.order(false, 1252, 100);
    let ask0 = h.order(false, 1251, 100);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(2, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1251, 1, 100));

    // Cancel bid
    assert!(cancel_and_verify(&mut h, bid0, OrderState::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 0, 0, 0));
    assert!(dc.verify_ask(&h, 1251, 1, 100));

    // Verify sizes
    assert_eq!(0, h.bid_count());
    assert_eq!(2, h.ask_count());
}

#[test]
fn bbo_cancel_ask_and_match() {
    let mut h = Harness::new();
    let ask1 = h.order(false, 1252, 100);
    let ask0 = h.order(false, 1251, 100);
    let bid2 = h.order(true, 1252, 100);
    let bid0 = h.order(true, 1250, 100);
    let bid1 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify sizes
    assert_eq!(2, h.bid_count());
    assert_eq!(2, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1250, 2, 200));
    assert!(dc.verify_ask(&h, 1251, 1, 100));

    // Cancel bid
    assert!(cancel_and_verify(&mut h, ask0, OrderState::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 2, 200));
    assert!(dc.verify_ask(&h, 1252, 1, 100));

    // Match - partial
    {
        let fc1 = FillCheck::new(&h, bid2, 100, 1252 * 100);
        let fc2 = FillCheck::new(&h, ask1, 100, 1252 * 100);
        assert!(add_and_verify(&mut h, bid2, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 2, 200));
    assert!(dc.verify_ask(&h, 0, 0, 0));

    // Cancel bid
    assert!(cancel_and_verify(&mut h, bid0, OrderState::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 0, 0, 0));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(0, h.ask_count());
}

#[test]
fn bbo_cancel_bid_fail() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 1251, 100);
    let ask1 = h.order(false, 1250, 100);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&h, 1251, 1, 100));
    assert!(dc.verify_bid(&h, 1250, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, ask1, 100, 125000);
        let fc2 = FillCheck::new(&h, bid0, 100, 125000);
        assert!(add_and_verify(&mut h, ask1, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify sizes
    assert_eq!(0, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&h, 1251, 1, 100));
    assert!(dc.verify_bid(&h, 0, 0, 0));

    // Cancel a filled order
    assert!(cancel_and_verify(&mut h, bid0, OrderState::Complete));

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&h, 1251, 1, 100));
    assert!(dc.verify_bid(&h, 0, 0, 0));
}

#[test]
fn bbo_cancel_ask_fail() {
    let mut h = Harness::new();
    let ask1 = h.order(false, 1252, 100);
    let ask0 = h.order(false, 1251, 100);
    let bid1 = h.order(true, 1251, 100);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(2, h.ask_count());

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_ask(&h, 1251, 1, 100));
    assert!(dc.verify_bid(&h, 1250, 1, 100));

    // Match - complete
    {
        let fc1 = FillCheck::new(&h, bid1, 100, 125100);
        let fc2 = FillCheck::new(&h, ask0, 100, 125100);
        assert!(add_and_verify(&mut h, bid1, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify sizes
    assert_eq!(1, h.bid_count());
    assert_eq!(1, h.ask_count());

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&h, 1252, 1, 100));
    assert!(dc.verify_bid(&h, 1250, 1, 100));

    // Cancel a filled order
    assert!(cancel_and_verify(&mut h, ask0, OrderState::Complete));

    // Verify depth
    dc.reset();
    assert!(dc.verify_ask(&h, 1252, 1, 100));
    assert!(dc.verify_bid(&h, 1250, 1, 100));
}

#[test]
fn bbo_cancel_bid_restore() {
    let mut h = Harness::new();
    let (_asks, bids) = add_deep_book(&mut h);

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1249, 3, 500));
    assert!(dc.verify_ask(&h, 1250, 1, 500));

    // Cancel a bid level (erase)
    assert!(cancel_and_verify(&mut h, bids[3], OrderState::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1249, 3, 500));
    assert!(dc.verify_ask(&h, 1250, 1, 500));

    // Cancel common bid levels (not erased)
    assert!(cancel_and_verify(&mut h, bids[7], OrderState::Cancelled));
    assert!(cancel_and_verify(&mut h, bids[4], OrderState::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1249, 3, 500));
    assert!(dc.verify_ask(&h, 1250, 1, 500));

    // Cancel the best bid level (erased)
    assert!(cancel_and_verify(&mut h, bids[1], OrderState::Cancelled));
    assert!(cancel_and_verify(&mut h, bids[0], OrderState::Cancelled));
    assert!(cancel_and_verify(&mut h, bids[2], OrderState::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1246, 1, 500));
    assert!(dc.verify_ask(&h, 1250, 1, 500));
}

#[test]
fn bbo_cancel_ask_restore() {
    let mut h = Harness::new();
    let (asks, _bids) = add_deep_book(&mut h);

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1249, 3, 500));
    assert!(dc.verify_ask(&h, 1250, 1, 500));

    // Cancel an ask level (erase)
    assert!(cancel_and_verify(&mut h, asks[1], OrderState::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1249, 3, 500));
    assert!(dc.verify_ask(&h, 1250, 1, 500));

    // Cancel common ask levels (not erased)
    assert!(cancel_and_verify(&mut h, asks[2], OrderState::Cancelled));
    assert!(cancel_and_verify(&mut h, asks[6], OrderState::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1249, 3, 500));
    assert!(dc.verify_ask(&h, 1250, 1, 500));

    // Cancel the best ask level (erased)
    assert!(cancel_and_verify(&mut h, asks[0], OrderState::Cancelled));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1249, 3, 500));
    assert!(dc.verify_ask(&h, 1252, 1, 200));
}

#[test]
fn bbo_fill_complete_bid_restore_depth() {
    let mut h = Harness::new();
    let (_asks, bids) = add_deep_book(&mut h);

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1249, 3, 500));
    assert!(dc.verify_ask(&h, 1250, 1, 500));

    // Fill the top bid level (erase) and add an ask level (insert)
    let cross_ask = h.order(false, 1249, 800);
    {
        let fc1 = FillCheck::new(&h, bids[0], 100, 1249 * 100);
        let fc2 = FillCheck::new(&h, bids[1], 200, 1249 * 200);
        let fc3 = FillCheck::new(&h, bids[2], 200, 1249 * 200);
        let fc4 = FillCheck::new(&h, cross_ask, 500, 1249 * 500);
        assert!(add_and_verify(&mut h, cross_ask, true, false));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
        fc4.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1248, 1, 400));
    assert!(dc.verify_ask(&h, 1249, 1, 300)); // Inserted

    // Fill the top bid level (erase) but do not add an ask level (no insert)
    let cross_ask2 = h.order(false, 1248, 400);
    {
        let fc1 = FillCheck::new(&h, bids[3], 400, 1248 * 400);
        let fc4 = FillCheck::new(&h, cross_ask2, 400, 1248 * 400);
        assert!(add_and_verify(&mut h, cross_ask2, true, true));
        fc1.verify(&h);
        fc4.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1246, 2, 1100));
    assert!(dc.verify_ask(&h, 1249, 1, 300));

    // Fill the top bid level (erase) and add ask level (insert),
    //    but nothing to restore
    let cross_ask3 = h.order(false, 1246, 2400);
    {
        let fc1 = FillCheck::new(&h, bids[4], 600, 1246 * 600);
        let fc2 = FillCheck::new(&h, bids[5], 500, 1246 * 500);
        let fc3 = FillCheck::new(&h, cross_ask3, 1100, 1246 * 1100);
        assert!(add_and_verify(&mut h, cross_ask3, true, false));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1245, 3, 500));
    assert!(dc.verify_ask(&h, 1246, 1, 1300));

    // Partial fill the top bid level (reduce)
    let cross_ask4 = h.order(false, 1245, 250);
    {
        let fc1 = FillCheck::new(&h, bids[6], 200, 1245 * 200);
        let fc2 = FillCheck::new(&h, bids[7], 50, 1245 * 50);
        let fc3 = FillCheck::new(&h, cross_ask4, 250, 1245 * 250);
        assert!(add_and_verify(&mut h, cross_ask4, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1245, 2, 250)); // 1 filled, 1 reduced
    assert!(dc.verify_ask(&h, 1246, 1, 1300));
}

#[test]
fn bbo_fill_complete_ask_restore_depth() {
    let mut h = Harness::new();
    let (asks, _bids) = add_deep_book(&mut h);

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1249, 3, 500));
    assert!(dc.verify_ask(&h, 1250, 1, 500));

    // Fill the top ask level (erase) and add a bid level (insert)
    let cross_bid = h.order(true, 1250, 800);
    {
        let fc1 = FillCheck::new(&h, asks[0], 500, 1250 * 500);
        let fc4 = FillCheck::new(&h, cross_bid, 500, 1250 * 500);
        assert!(add_and_verify(&mut h, cross_bid, true, false));
        fc1.verify(&h);
        fc4.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 1, 300));
    assert!(dc.verify_ask(&h, 1251, 1, 400));

    // Fill the top ask level (erase) but do not add an bid level (no insert)
    let cross_bid2 = h.order(true, 1251, 400);
    {
        let fc1 = FillCheck::new(&h, asks[1], 400, 1251 * 400);
        let fc4 = FillCheck::new(&h, cross_bid2, 400, 1251 * 400);
        assert!(add_and_verify(&mut h, cross_bid2, true, true));
        fc1.verify(&h);
        fc4.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 1, 300));
    assert!(dc.verify_ask(&h, 1252, 2, 300));

    // Fill the top ask level (erase) and add bid level (insert),
    //    but nothing to restore
    let cross_bid3 = h.order(true, 1252, 2400);
    {
        let fc1 = FillCheck::new(&h, asks[2], 100, 1252 * 100);
        let fc2 = FillCheck::new(&h, asks[3], 200, 1252 * 200);
        let fc3 = FillCheck::new(&h, cross_bid3, 300, 1252 * 300);
        assert!(add_and_verify(&mut h, cross_bid3, true, false));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1252, 1, 2100)); // Insert
    assert!(dc.verify_ask(&h, 1254, 1, 300));

    // Fill the top ask level (erase) but nothing to restore
    let cross_bid4 = h.order(true, 1254, 300);
    {
        let fc2 = FillCheck::new(&h, asks[4], 300, 1254 * 300);
        let fc3 = FillCheck::new(&h, cross_bid4, 300, 1254 * 300);
        assert!(add_and_verify(&mut h, cross_bid4, true, true));
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1252, 1, 2100));
    assert!(dc.verify_ask(&h, 1255, 2, 700));

    // Partial fill the top ask level (reduce)
    let cross_bid5 = h.order(true, 1255, 550);
    {
        let fc1 = FillCheck::new(&h, asks[5], 200, 1255 * 200);
        let fc2 = FillCheck::new(&h, asks[6], 350, 1255 * 350);
        let fc3 = FillCheck::new(&h, cross_bid5, 550, 1255 * 550);
        assert!(add_and_verify(&mut h, cross_bid5, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
        fc3.verify(&h);
    }

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1252, 1, 2100));
    assert!(dc.verify_ask(&h, 1255, 1, 150)); // 1 filled, 1 reduced
}

#[test]
fn bbo_replace_size_decrease() {
    let mut h = Harness::new();
    let mut cc = ChangedChecker::new(&h);
    let ask1 = h.order(false, 1252, 200);
    let ask0 = h.order(false, 1252, 300);
    let bid1 = h.order(true, 1251, 100);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1251, 1, 100));
    assert!(dc.verify_ask(&h, 1252, 2, 500));

    // Verify changed stamps
    assert!(cc.verify_bbo_changed(&h, true, true));
    cc.reset(&h);

    // Replace size
    assert!(replace_and_verify(&mut h, bid0, -60, PRICE_UNCHANGED, OrderState::Accepted));
    assert!(replace_and_verify(&mut h, ask0, -150, PRICE_UNCHANGED, OrderState::Accepted));

    // Verify orders
    assert_eq!(40, h.o(bid0).order_qty());
    assert_eq!(150, h.o(ask0).order_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 100));
    assert!(dc.verify_ask(&h, 1252, 2, 350));

    // Verify changed stamps
    assert!(cc.verify_bbo_changed(&h, false, true));
}

#[test]
fn bbo_replace_size_decrease_cancel() {
    let mut h = Harness::new();
    let _cc = ChangedChecker::new(&h);
    let ask1 = h.order(false, 1252, 200);
    let ask0 = h.order(false, 1252, 300);
    let bid1 = h.order(true, 1251, 400);
    let bid0 = h.order(true, 1250, 100);
    let bid2 = h.order(true, 1249, 700);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));
    assert!(add_and_verify(&mut h, bid2, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1251, 1, 400));
    assert!(dc.verify_ask(&h, 1252, 2, 500));

    // Partial Fill existing book
    let cross_bid = h.order(true, 1252, 125);
    let cross_ask = h.order(false, 1251, 100);

    {
        let fc1 = FillCheck::new(&h, cross_bid, 125, 1252 * 125);
        let fc2 = FillCheck::new(&h, ask0, 125, 1252 * 125);
        assert!(add_and_verify(&mut h, cross_bid, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }
    {
        let fc1 = FillCheck::new(&h, cross_ask, 100, 1251 * 100);
        let fc2 = FillCheck::new(&h, bid1, 100, 1251 * 100);
        assert!(add_and_verify(&mut h, cross_ask, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify quantity
    assert_eq!(175, h.o(ask0).open_qty());
    assert_eq!(300, h.o(bid1).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 300));
    assert!(dc.verify_ask(&h, 1252, 2, 375));

    // Replace size - cancel
    assert!(replace_and_verify(&mut h, ask0, -175, PRICE_UNCHANGED, OrderState::Cancelled));

    // Verify orders
    assert_eq!(125, h.o(ask0).order_qty());
    assert_eq!(0, h.o(ask0).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 300));
    assert!(dc.verify_ask(&h, 1252, 1, 200));

    // Replace size - reduce level
    assert!(replace_and_verify(&mut h, bid1, -100, PRICE_UNCHANGED, OrderState::Accepted));

    // Verify orders
    assert_eq!(300, h.o(bid1).order_qty());
    assert_eq!(200, h.o(bid1).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 200));
    assert!(dc.verify_ask(&h, 1252, 1, 200));

    // Replace size - cancel and erase level
    assert!(replace_and_verify(&mut h, bid1, -200, PRICE_UNCHANGED, OrderState::Cancelled));

    // Verify orders
    assert_eq!(100, h.o(bid1).order_qty());
    assert_eq!(0, h.o(bid1).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1252, 1, 200));
}

#[test]
fn bbo_replace_size_decrease_too_much() {
    let mut h = Harness::new();
    let ask1 = h.order(false, 1252, 200);
    let ask0 = h.order(false, 1252, 300);
    let bid1 = h.order(true, 1251, 100);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1251, 1, 100));
    assert!(dc.verify_ask(&h, 1252, 2, 500));

    let cross_bid = h.order(true, 1252, 200);
    // Partial fill existing order
    {
        let fc1 = FillCheck::new(&h, cross_bid, 200, 1252 * 200);
        let fc2 = FillCheck::new(&h, ask0, 200, 1252 * 200);
        assert!(add_and_verify(&mut h, cross_bid, true, true));
        fc1.verify(&h);
        fc2.verify(&h);
    }

    // Verify open quantity
    assert_eq!(100, h.o(ask0).open_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 100));
    assert!(dc.verify_ask(&h, 1252, 2, 300));

    // Replace size - not enough left
    h.replace(ask0, -150, PRICE_UNCHANGED);

    // Verify ask0 state
    assert_eq!(0, h.o(ask0).open_qty());
    assert_eq!(200, h.o(ask0).order_qty());
    assert_eq!(OrderState::Cancelled, h.o(ask0).state);

    // Verify depth unchanged
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 100));
    assert!(dc.verify_ask(&h, 1252, 1, 200));
}

#[test]
fn bbo_replace_size_increase_decrease() {
    let mut h = Harness::new();
    let ask1 = h.order(false, 1252, 200);
    let ask0 = h.order(false, 1251, 300);
    let _bid1 = h.order(true, 1251, 100);
    let bid0 = h.order(true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1250, 1, 100));
    assert!(dc.verify_ask(&h, 1251, 1, 300));

    // Replace size
    assert!(replace_and_verify(&mut h, ask0, 50, PRICE_UNCHANGED, OrderState::Accepted));
    assert!(replace_and_verify(&mut h, bid0, 25, PRICE_UNCHANGED, OrderState::Accepted));

    assert!(replace_and_verify(&mut h, ask0, -100, PRICE_UNCHANGED, OrderState::Accepted));
    assert!(replace_and_verify(&mut h, bid0, 25, PRICE_UNCHANGED, OrderState::Accepted));

    assert!(replace_and_verify(&mut h, ask0, 300, PRICE_UNCHANGED, OrderState::Accepted));
    assert!(replace_and_verify(&mut h, bid0, -75, PRICE_UNCHANGED, OrderState::Accepted));

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1250, 1, 75));
    assert!(dc.verify_ask(&h, 1251, 1, 550));
}

#[test]
fn bbo_replace_bid_price_change() {
    let mut h = Harness::new();
    let ask0 = h.order(false, 1253, 300);
    let ask1 = h.order(false, 1252, 200);
    let bid1 = h.order(true, 1251, 140);
    let bid0 = h.order(true, 1250, 120);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1251, 1, 140));
    assert!(dc.verify_ask(&h, 1252, 1, 200));

    // Replace price increase
    assert!(replace_and_verify(&mut h, bid0, SIZE_UNCHANGED, 1251, OrderState::Accepted));

    // Verify price change in book
    let bids: Vec<(Price, OrderId)> = h.book.bids().map(|o| (o.price, o.id)).collect();
    assert_eq!(bids, [(1251, bid1), (1251, bid0)]);

    // Verify order
    assert_eq!(1251, h.o(bid0).price());
    assert_eq!(120, h.o(bid0).order_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 2, 260));
    assert!(dc.verify_ask(&h, 1252, 1, 200));

    // Replace price decrease
    assert!(replace_and_verify(&mut h, bid1, SIZE_UNCHANGED, 1250, OrderState::Accepted));

    // Verify price change in book
    let bids: Vec<(Price, OrderId)> = h.book.bids().map(|o| (o.price, o.id)).collect();
    assert_eq!(bids, [(1251, bid0), (1250, bid1)]);

    // Verify order
    assert_eq!(1250, h.o(bid1).price());
    assert_eq!(140, h.o(bid1).order_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 120));
    assert!(dc.verify_ask(&h, 1252, 1, 200));
}

#[test]
fn bbo_replace_ask_price_change() {
    let mut h = Harness::new();
    let _cc = ChangedChecker::new(&h);

    let ask0 = h.order(false, 1253, 300);
    let ask1 = h.order(false, 1252, 200);
    let bid1 = h.order(true, 1251, 140);
    let bid0 = h.order(true, 1250, 120);

    // No match
    assert!(add_and_verify(&mut h, bid0, false, false));
    assert!(add_and_verify(&mut h, bid1, false, false));
    assert!(add_and_verify(&mut h, ask0, false, false));
    assert!(add_and_verify(&mut h, ask1, false, false));

    // Verify depth
    let mut dc = DepthCheck::new();
    assert!(dc.verify_bid(&h, 1251, 1, 140));
    assert!(dc.verify_ask(&h, 1252, 1, 200));

    // Replace price increase 1252 -> 1253
    assert!(replace_and_verify(&mut h, ask1, SIZE_UNCHANGED, 1253, OrderState::Accepted));

    // Verify price change in book
    let asks: Vec<(Price, OrderId)> = h.book.asks().map(|o| (o.price, o.id)).collect();
    assert_eq!(asks, [(1253, ask0), (1253, ask1)]);

    // Verify order
    assert_eq!(1253, h.o(ask1).price());
    assert_eq!(200, h.o(ask1).order_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 140));
    assert!(dc.verify_ask(&h, 1253, 2, 500));

    // Replace price decrease 1253 -> 1252
    assert!(replace_and_verify(&mut h, ask0, SIZE_UNCHANGED, 1252, OrderState::Accepted));

    // Verify price change in book
    let asks: Vec<(Price, OrderId)> = h.book.asks().map(|o| (o.price, o.id)).collect();
    assert_eq!(asks, [(1252, ask0), (1253, ask1)]);

    // Verify order
    assert_eq!(1252, h.o(ask0).price());
    assert_eq!(300, h.o(ask0).order_qty());

    // Verify depth
    dc.reset();
    assert!(dc.verify_bid(&h, 1251, 1, 140));
    assert!(dc.verify_ask(&h, 1252, 1, 300));
}
