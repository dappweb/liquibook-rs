//! Depth and BBO tracking. The unit cases cover the behavior of
//! test/unit/ut_depth.cpp and ut_bbo_order_book.cpp. The randomized case checks
//! after every operation that the tracked depth equals the top levels of the
//! resting limit orders, for every order type the book supports.

use std::collections::BTreeMap;

use liquibook::{
    Depth, DepthBook, DepthLevel, DepthListener, Order, OrderBook, OrderConditions, Side,
    PRICE_UNCHANGED,
};

/// (price, order count, aggregate qty)
type Lvl = (u64, u32, u64);

/// Counts how many times each callback fired.
#[derive(Default)]
struct Counts {
    depth: u32,
    bbo: u32,
}

impl<const SIZE: usize> DepthListener<SIZE> for Counts {
    fn on_depth_change(&mut self, _depth: &Depth<SIZE>) {
        self.depth += 1;
    }
    fn on_bbo_change(&mut self, _depth: &Depth<SIZE>) {
        self.bbo += 1;
    }
}

fn levels<'a>(it: impl Iterator<Item = &'a DepthLevel>) -> Vec<Lvl> {
    it.map(|l| (l.price(), l.order_count(), l.aggregate_qty()))
        .collect()
}

fn book<const SIZE: usize>() -> OrderBook<DepthBook<SIZE>> {
    OrderBook::with_listener("XYZ", DepthBook::new())
}

fn counted_book<const SIZE: usize>() -> OrderBook<DepthBook<SIZE, Counts>> {
    OrderBook::with_listener("XYZ", DepthBook::with_listener(Counts::default()))
}

fn buy(id: u64, price: u64, qty: u64) -> Order {
    Order::limit(id, Side::Buy, price, qty)
}

fn sell(id: u64, price: u64, qty: u64) -> Order {
    Order::limit(id, Side::Sell, price, qty)
}

fn bids<const SIZE: usize, D: DepthListener<SIZE>>(b: &OrderBook<DepthBook<SIZE, D>>) -> Vec<Lvl> {
    levels(b.listener().depth().bids())
}

fn asks<const SIZE: usize, D: DepthListener<SIZE>>(b: &OrderBook<DepthBook<SIZE, D>>) -> Vec<Lvl> {
    levels(b.listener().depth().asks())
}

#[test]
fn aggregates_orders_per_price_best_first() {
    let mut b = book::<5>();
    b.add(&buy(1, 100, 10));
    b.add(&buy(2, 100, 20));
    b.add(&buy(3, 99, 5));
    b.add(&sell(4, 102, 7));
    b.add(&sell(5, 101, 3));
    assert_eq!(bids(&b), [(100, 2, 30), (99, 1, 5)]);
    assert_eq!(asks(&b), [(101, 1, 3), (102, 1, 7)]);
}

#[test]
fn market_orders_are_not_in_depth() {
    let mut b = book::<5>();
    b.add(&Order::market(1, Side::Buy, 50));
    b.add(&Order::market(2, Side::Sell, 50));
    assert!(bids(&b).is_empty());
    assert!(asks(&b).is_empty());
}

#[test]
fn fully_matched_on_accept_never_appears() {
    let mut b = book::<5>();
    b.add(&sell(1, 100, 10));
    assert!(b.add(&buy(2, 100, 10)));
    assert!(bids(&b).is_empty());
    assert!(asks(&b).is_empty());
}

#[test]
fn partial_accept_then_rests_at_open_quantity() {
    let mut b = book::<5>();
    b.add(&sell(1, 100, 4));
    assert!(b.add(&buy(2, 100, 10)));
    assert!(asks(&b).is_empty());
    assert_eq!(bids(&b), [(100, 1, 6)]);
}

#[test]
fn fills_reduce_then_remove_levels() {
    let mut b = book::<5>();
    b.add(&sell(1, 100, 10));
    b.add(&sell(2, 100, 10));
    b.add(&sell(3, 101, 10));

    assert!(b.add(&buy(4, 100, 15)));
    // Order 1 is gone, order 2 has 5 left.
    assert_eq!(asks(&b), [(100, 1, 5), (101, 1, 10)]);

    assert!(b.add(&buy(5, 101, 5)));
    // Order 2 is gone.
    assert_eq!(asks(&b), [(101, 1, 10)]);
}

#[test]
fn cancel_removes_only_that_order() {
    let mut b = book::<5>();
    let first = buy(1, 100, 10);
    b.add(&first);
    b.add(&buy(2, 100, 20));
    b.cancel(&first);
    assert_eq!(bids(&b), [(100, 1, 20)]);
}

#[test]
fn cancel_last_order_erases_level() {
    let mut b = book::<5>();
    let only = buy(1, 100, 10);
    b.add(&only);
    b.add(&buy(2, 99, 10));
    b.cancel(&only);
    assert_eq!(bids(&b), [(99, 1, 10)]);
}

#[test]
fn replace_changes_quantity_and_price() {
    let mut b = book::<5>();
    let mut order = buy(1, 100, 10);
    b.add(&order);
    b.add(&buy(2, 99, 10));

    b.replace(&mut order, 15, PRICE_UNCHANGED);
    assert_eq!(bids(&b), [(100, 1, 25), (99, 1, 10)]);

    b.replace(&mut order, -5, 98);
    assert_eq!(bids(&b), [(99, 1, 10), (98, 1, 20)]);
}

#[test]
fn replace_to_zero_removes_order() {
    let mut b = book::<5>();
    let mut order = sell(1, 100, 10);
    b.add(&order);
    b.add(&sell(2, 101, 10));
    b.replace(&mut order, -10, PRICE_UNCHANGED);
    assert_eq!(asks(&b), [(101, 1, 10)]);
}

#[test]
fn excess_levels_are_promoted_when_visible_level_empties() {
    let mut b = book::<2>();
    let top = buy(1, 105, 10);
    let second = buy(2, 104, 10);
    b.add(&top);
    b.add(&second);
    // Beyond the two visible levels.
    b.add(&buy(3, 103, 10));
    b.add(&buy(4, 102, 10));
    assert_eq!(bids(&b), [(105, 1, 10), (104, 1, 10)]);

    b.cancel(&top);
    assert_eq!(bids(&b), [(104, 1, 10), (103, 1, 10)]);

    b.cancel(&second);
    assert_eq!(bids(&b), [(103, 1, 10), (102, 1, 10)]);
}

#[test]
fn size_one_tracks_only_best_level() {
    let mut b = book::<1>();
    b.add(&buy(1, 100, 10));
    b.add(&buy(2, 101, 10));
    b.add(&buy(3, 99, 10));
    assert_eq!(bids(&b), [(101, 1, 10)]);
}

#[test]
fn ioc_remainder_leaves_depth() {
    let mut b = book::<5>();
    b.add(&sell(1, 100, 10));
    let ioc = buy(2, 100, 25).with_conditions(OrderConditions::IMMEDIATE_OR_CANCEL);
    assert!(b.add(&ioc));
    assert!(bids(&b).is_empty());
    assert!(asks(&b).is_empty());
}

#[test]
fn bbo_fires_only_when_top_moves() {
    let mut b = counted_book::<2>();
    b.add(&buy(1, 100, 10));
    let c = b.listener().listener();
    assert_eq!((c.depth, c.bbo), (1, 1));

    // A new level behind the best does not move the top.
    b.add(&buy(2, 99, 10));
    let c = b.listener().listener();
    assert_eq!((c.depth, c.bbo), (2, 1));

    // A new best level moves the top.
    b.add(&buy(3, 101, 10));
    let c = b.listener().listener();
    assert_eq!((c.depth, c.bbo), (3, 2));
}

#[test]
fn no_callbacks_without_a_change() {
    let mut b = counted_book::<2>();
    b.add(&buy(1, 100, 10));
    // Unknown order: rejected, depth untouched.
    b.cancel(&buy(9, 100, 10));
    let c = b.listener().listener();
    assert_eq!((c.depth, c.bbo), (1, 1));
}

#[test]
fn triggered_stop_enters_depth_when_it_rests() {
    let mut b = book::<5>();
    b.set_market_price(100);
    b.add(&Order::limit(1, Side::Buy, 101, 10).with_stop_price(105));
    assert!(bids(&b).is_empty());

    // Trading at 105 triggers the buy stop, which rests at 101.
    b.set_market_price(105);
    assert_eq!(bids(&b), [(101, 1, 10)]);
}

/// A triggered stop that fills completely must leave no depth behind. The C++
/// book applies the fills before it adds the stop, so it keeps a phantom 1000
/// at 104 here.
#[test]
fn triggered_stop_that_fills_leaves_no_depth() {
    let mut b = book::<5>();
    b.set_market_price(100);
    b.add(&sell(1, 103, 1000));
    b.add(&Order::limit(2, Side::Buy, 104, 1000).with_stop_price(102));
    b.add(&sell(3, 102, 10));
    // A trade at 102 triggers the buy stop, which then takes the ask at 103.
    assert!(b.add(&buy(4, 102, 10)));
    assert!(bids(&b).is_empty());
    assert!(asks(&b).is_empty());
}

/// Cancelling the unfilled remainder of an IOC order removes exactly that
/// remainder. The C++ book passes a zero quantity here, so it keeps 300 extra
/// in the level's aggregate quantity.
#[test]
fn ioc_remainder_is_removed_from_quantity() {
    let mut b = book::<5>();
    b.add(&buy(1, 100, 500));
    let ioc = buy(2, 100, 300).with_conditions(OrderConditions::IMMEDIATE_OR_CANCEL);
    b.add(&ioc);
    assert_eq!(bids(&b), [(100, 1, 500)]);
}

/// Top `n` non-market levels of one side, computed from the resting orders.
fn oracle(orders: Vec<(u64, u64)>, is_bid: bool, n: usize) -> Vec<Lvl> {
    let mut map: BTreeMap<u64, (u32, u64)> = BTreeMap::new();
    for (price, qty) in orders {
        if price == 0 {
            continue;
        }
        let e = map.entry(price).or_default();
        e.0 += 1;
        e.1 += qty;
    }
    let mut out: Vec<Lvl> = map.into_iter().map(|(p, (c, q))| (p, c, q)).collect();
    if is_bid {
        out.reverse();
    }
    out.truncate(n);
    out
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn randomized<const SIZE: usize>(seed: u64, ops: usize) {
    let mut rng = Lcg(seed);
    let mut b = book::<SIZE>();
    let mut orders: Vec<Order> = Vec::new();
    b.set_market_price(100);

    for step in 0..ops {
        let roll = rng.below(100);
        if orders.is_empty() || roll < 55 {
            let id = orders.len() as u64;
            let side = if rng.below(2) == 0 { Side::Buy } else { Side::Sell };
            let price = 95 + rng.below(11);
            let qty = (1 + rng.below(10)) * 100;
            let mut order = match rng.below(100) {
                0..=7 => Order::market(id, side, qty),
                _ => Order::limit(id, side, price, qty),
            };
            match rng.below(100) {
                0..=59 => {}
                60..=72 => order = order.with_conditions(OrderConditions::ALL_OR_NONE),
                73..=84 => order = order.with_conditions(OrderConditions::IMMEDIATE_OR_CANCEL),
                85..=92 => order = order.with_conditions(OrderConditions::FILL_OR_KILL),
                _ => {}
            }
            if order.is_limit() && rng.below(10) == 0 {
                order = order.with_stop_price(95 + rng.below(11));
            }
            b.add(&order);
            orders.push(order);
        } else if roll < 75 {
            let id = rng.below(orders.len() as u64) as usize;
            b.cancel(&orders[id]);
        } else {
            let id = rng.below(orders.len() as u64) as usize;
            let delta = (rng.below(7) as i64 - 3) * 100;
            let price = if rng.below(2) == 0 {
                PRICE_UNCHANGED
            } else {
                95 + rng.below(11)
            };
            b.replace(&mut orders[id], delta, price);
        }

        let want_bids = oracle(b.bids().map(|o| (o.price, o.open_qty)).collect(), true, SIZE);
        let want_asks = oracle(b.asks().map(|o| (o.price, o.open_qty)).collect(), false, SIZE);
        assert_eq!(bids(&b), want_bids, "bids differ at step {step} (seed {seed})");
        assert_eq!(asks(&b), want_asks, "asks differ at step {step} (seed {seed})");
    }
}

#[test]
fn randomized_depth_matches_book_size_1() {
    for seed in 1..=60 {
        randomized::<1>(seed, 400);
    }
}

#[test]
fn randomized_depth_matches_book_size_2() {
    for seed in 1..=60 {
        randomized::<2>(seed, 400);
    }
}

#[test]
fn randomized_depth_matches_book_size_5() {
    for seed in 1..=60 {
        randomized::<5>(seed, 400);
    }
}
