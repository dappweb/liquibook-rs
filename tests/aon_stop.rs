//! All-or-none, fill-or-kill and stop order cases ported from
//! test/unit/ut_all_or_none.cpp, ut_immediate_or_cancel.cpp and ut_stop_orders.cpp.

use liquibook::{Event, Order, OrderBook, OrderConditions, Side, PRICE_UNCHANGED, SIZE_UNCHANGED};

type Book = OrderBook<Vec<Event>>;

const PRC0: u64 = 1250;
const PRC1: u64 = 1251;
const PRC2: u64 = 1252;
const PRC3: u64 = 1253;
const QTY1: u64 = 100;
const QTY2: u64 = 200;
const QTY3: u64 = 300;
const QTY4: u64 = 400;
const QTY6: u64 = 600;
const QTY7: u64 = 700;

const AON: OrderConditions = OrderConditions::ALL_OR_NONE;
const FOK: OrderConditions = OrderConditions::FILL_OR_KILL;

fn book() -> Book {
    OrderBook::with_listener("XYZ", Vec::new())
}

fn buy(id: u64, price: u64, qty: u64) -> Order {
    Order::limit(id, Side::Buy, price, qty)
}

fn sell(id: u64, price: u64, qty: u64) -> Order {
    Order::limit(id, Side::Sell, price, qty)
}

fn aon(order: Order) -> Order {
    order.with_conditions(AON)
}

fn take(book: &mut Book) -> Vec<Event> {
    std::mem::take(book.listener_mut())
}

/// Whether a stop with this id was announced as triggered.
fn has_trigger(events: &[Event], id: u64) -> bool {
    events
        .iter()
        .any(|e| matches!(e, Event::TriggerStop { id: i, .. } if *i == id))
}

/// (inbound, matched, qty, price) of every fill.
fn fills(events: &[Event]) -> Vec<(u64, u64, u64, u64)> {
    events
        .iter()
        .filter_map(|e| match *e {
            Event::Fill {
                inbound,
                matched,
                qty,
                price,
                ..
            } => Some((inbound, matched, qty, price)),
            _ => None,
        })
        .collect()
}

/// Add orders that must not trade, then clear the recorded events.
fn seed(book: &mut Book, orders: &[Order]) {
    for order in orders {
        assert!(!book.add(order), "seed order {} traded", order.id);
    }
    take(book);
}

fn ids<'a>(orders: impl Iterator<Item = &'a liquibook::RestingOrder>) -> Vec<(u64, u64)> {
    orders.map(|o| (o.id, o.open_qty)).collect()
}

#[test]
fn reg_bid_skips_aon_too_large_and_matches_aon() {
    let mut b = book();
    seed(
        &mut b,
        &[
            buy(0, PRC0, QTY1),
            aon(sell(10, PRC1, QTY2)),
            aon(sell(11, PRC1, QTY1)),
            sell(12, PRC2, QTY1),
        ],
    );
    assert!(b.add(&buy(1, PRC1, QTY1)));
    assert_eq!(fills(&take(&mut b)), [(1, 11, QTY1, PRC1)]);
    assert_eq!(ids(b.bids()), [(0, QTY1)]);
    assert_eq!(ids(b.asks()), [(10, QTY2), (12, QTY1)]);
}

#[test]
fn reg_bid_matches_multiple_aons() {
    let mut b = book();
    seed(
        &mut b,
        &[
            buy(0, PRC0, QTY1),
            aon(sell(10, PRC1, QTY1)),
            aon(sell(11, PRC1, QTY1)),
            sell(12, PRC1, QTY7),
        ],
    );
    assert!(b.add(&buy(1, PRC1, QTY4)));
    assert_eq!(
        fills(&take(&mut b)),
        [(1, 10, QTY1, PRC1), (1, 11, QTY1, PRC1), (1, 12, QTY2, PRC1)]
    );
    assert_eq!(ids(b.asks()), [(12, QTY4 + QTY1)]);
}

#[test]
fn aon_market_bid_combines_regular_and_aon() {
    let mut b = book();
    seed(
        &mut b,
        &[
            buy(0, PRC0, QTY1),
            sell(10, PRC1, QTY4),
            aon(sell(11, PRC1, QTY4)),
            sell(12, PRC2, QTY1),
            sell(13, PRC2, QTY1),
        ],
    );
    assert!(b.add(&aon(Order::market(1, Side::Buy, QTY6))));
    assert_eq!(
        fills(&take(&mut b)),
        [(1, 10, QTY2, PRC1), (1, 11, QTY4, PRC1)]
    );
    assert_eq!(ids(b.asks()), [(10, QTY2), (12, QTY1), (13, QTY1)]);
}

#[test]
fn aon_market_bid_reaches_across_levels() {
    let mut b = book();
    seed(
        &mut b,
        &[
            buy(0, PRC0, QTY1),
            sell(10, PRC1, QTY4),
            sell(11, PRC2, QTY1),
            aon(sell(12, PRC2, QTY4)),
        ],
    );
    assert!(b.add(&aon(Order::market(1, Side::Buy, QTY6))));
    assert_eq!(
        fills(&take(&mut b)),
        [(1, 10, QTY2, PRC1), (1, 12, QTY4, PRC2)]
    );
    assert_eq!(ids(b.asks()), [(10, QTY2), (11, QTY1)]);
}

#[test]
fn aon_bid_matches_aon_ask() {
    let mut b = book();
    seed(
        &mut b,
        &[buy(0, PRC0, QTY1), aon(sell(10, PRC1, QTY3)), sell(11, PRC2, QTY1)],
    );
    assert!(b.add(&aon(buy(1, PRC1, QTY3))));
    assert_eq!(fills(&take(&mut b)), [(1, 10, QTY3, PRC1)]);
    assert_eq!(ids(b.bids()), [(0, QTY1)]);
    assert_eq!(ids(b.asks()), [(11, QTY1)]);
}

#[test]
fn one_aon_bid_one_aon_ask() {
    let mut b = book();
    seed(&mut b, &[aon(buy(1, PRC1, QTY1))]);
    assert!(b.add(&aon(sell(2, PRC1, QTY1))));
    assert_eq!(fills(&take(&mut b)), [(2, 1, QTY1, PRC1)]);
    assert_eq!(b.bid_count() + b.ask_count(), 0);
}

#[test]
fn two_aon_bids_one_aon_ask() {
    let mut b = book();
    seed(&mut b, &[aon(buy(1, PRC1, QTY1)), aon(buy(2, PRC1, QTY2))]);
    assert!(b.add(&aon(sell(3, PRC1, QTY3))));
    assert_eq!(
        fills(&take(&mut b)),
        [(3, 1, QTY1, PRC1), (3, 2, QTY2, PRC1)]
    );
    assert_eq!(b.bid_count() + b.ask_count(), 0);
}

#[test]
fn resting_aon_bid_completed_by_second_ask() {
    let mut b = book();
    seed(&mut b, &[aon(buy(1, PRC1, QTY3)), sell(2, PRC1, QTY1)]);
    assert_eq!(b.bid_count(), 1);
    assert_eq!(b.ask_count(), 1);

    // The new ask cannot fill the AON bid alone, but together with the
    // resting ask it can, once it is on the book.
    assert!(b.add(&sell(3, PRC1, QTY2)));
    assert_eq!(
        fills(&take(&mut b)),
        [(1, 2, QTY1, PRC1), (1, 3, QTY2, PRC1)]
    );
    assert_eq!(b.bid_count() + b.ask_count(), 0);
}

#[test]
fn oversized_aon_ask_stays_on_book() {
    let mut b = book();
    seed(&mut b, &[buy(1, PRC1, QTY2), aon(sell(2, PRC1, QTY3))]);
    assert!(b.add(&aon(sell(3, PRC1, QTY2))));
    assert_eq!(fills(&take(&mut b)), [(3, 1, QTY2, PRC1)]);
    assert_eq!(b.bid_count(), 0);
    assert_eq!(ids(b.asks()), [(2, QTY3)]);
}

#[test]
fn aon_ask_combines_bids_across_levels() {
    let mut b = book();
    seed(
        &mut b,
        &[
            sell(0, PRC2, QTY1),
            aon(buy(10, PRC0, QTY4)),
            aon(buy(11, PRC1, QTY1)),
            buy(12, PRC1, QTY4),
        ],
    );
    assert!(b.add(&aon(sell(1, PRC0, QTY6))));
    assert_eq!(
        fills(&take(&mut b)),
        [(1, 11, QTY1, PRC1), (1, 12, QTY1, PRC1), (1, 10, QTY4, PRC0)]
    );
    assert_eq!(ids(b.bids()), [(12, QTY3)]);
    assert_eq!(ids(b.asks()), [(0, QTY1)]);
}

#[test]
fn aon_ask_matches_aon_bid() {
    let mut b = book();
    seed(
        &mut b,
        &[sell(0, PRC2, QTY1), buy(10, PRC0, QTY4), aon(buy(11, PRC1, QTY2))],
    );
    assert!(b.add(&aon(sell(1, PRC1, QTY2))));
    assert_eq!(fills(&take(&mut b)), [(1, 11, QTY2, PRC1)]);
    assert_eq!(ids(b.bids()), [(10, QTY4)]);
}

fn replace_setup(b: &mut Book) -> Order {
    let bid1 = aon(buy(1, PRC1, QTY2));
    seed(
        b,
        &[
            buy(0, PRC0, QTY1),
            bid1,
            sell(10, PRC1, QTY1),
            sell(11, PRC2, QTY1),
            sell(12, PRC3, QTY1),
        ],
    );
    assert_eq!(b.bid_count(), 2);
    assert_eq!(b.ask_count(), 3);
    bid1
}

#[test]
fn replace_aon_bid_smaller_matches() {
    let mut b = book();
    let mut bid1 = replace_setup(&mut b);
    assert!(b.replace(&mut bid1, -(QTY1 as i64), PRICE_UNCHANGED));
    assert_eq!(fills(&take(&mut b)), [(1, 10, QTY1, PRC1)]);
    assert_eq!(ids(b.bids()), [(0, QTY1)]);
    assert_eq!(ids(b.asks()), [(11, QTY1), (12, QTY1)]);
}

#[test]
fn replace_aon_bid_price_matches() {
    let mut b = book();
    let mut bid1 = replace_setup(&mut b);
    assert!(b.replace(&mut bid1, SIZE_UNCHANGED, PRC2));
    assert_eq!(
        fills(&take(&mut b)),
        [(1, 10, QTY1, PRC1), (1, 11, QTY1, PRC2)]
    );
    assert_eq!(ids(b.bids()), [(0, QTY1)]);
    assert_eq!(ids(b.asks()), [(12, QTY1)]);
}

#[test]
fn replace_bid_larger_matches_aon() {
    let mut b = book();
    let mut bid1 = buy(1, PRC1, QTY1);
    seed(
        &mut b,
        &[
            buy(0, PRC0, QTY1),
            bid1,
            aon(sell(10, PRC1, QTY2)),
            sell(11, PRC2, QTY1),
            sell(12, PRC3, QTY1),
        ],
    );
    assert!(b.replace(&mut bid1, QTY1 as i64, PRICE_UNCHANGED));
    assert_eq!(fills(&take(&mut b)), [(1, 10, QTY2, PRC1)]);
    assert_eq!(ids(b.bids()), [(0, QTY1)]);
    assert_eq!(ids(b.asks()), [(11, QTY1), (12, QTY1)]);
}

#[test]
fn fill_or_kill_partial_is_killed() {
    let mut b = book();
    seed(&mut b, &[sell(10, PRC1, QTY1)]);
    assert!(!b.add(&buy(1, PRC1, QTY2).with_conditions(FOK)));
    assert_eq!(
        take(&mut b),
        [
            Event::Accept {
                id: 1,
                side: Side::Buy,
                price: PRC1,
                qty: QTY2,
                filled_qty: 0
            },
            Event::Expire {
                id: 1,
                side: Side::Buy,
                price: PRC1,
                open_qty: QTY2
            },
            Event::BookUpdate,
        ]
    );
    assert_eq!(b.bid_count(), 0);
    assert_eq!(ids(b.asks()), [(10, QTY1)]);
}

#[test]
fn fill_or_kill_full_across_levels() {
    let mut b = book();
    seed(&mut b, &[sell(10, PRC1, QTY1), sell(11, PRC2, QTY1)]);
    assert!(b.add(&buy(1, PRC2, QTY2).with_conditions(FOK)));
    assert_eq!(
        fills(&take(&mut b)),
        [(1, 10, QTY1, PRC1), (1, 11, QTY1, PRC2)]
    );
    assert_eq!(b.bid_count() + b.ask_count(), 0);
}

#[test]
fn canceled_aon_no_longer_blocks_fast_path() {
    let mut b = book();
    let resting_aon = aon(sell(10, PRC1, QTY4));
    seed(&mut b, &[resting_aon, sell(11, PRC1, QTY1)]);
    b.cancel(&resting_aon);
    assert!(b.add(&buy(1, PRC1, QTY1)));
    assert_eq!(fills(&take(&mut b)), [(1, 11, QTY1, PRC1)]);
    assert_eq!(b.ask_count(), 0);
}

const PRC53: u64 = 53;
const PRC54: u64 = 54;
const PRC55: u64 = 55;
const PRC56: u64 = 56;
const PRC57: u64 = 57;
const PRC58: u64 = 58;

fn stop_buy(id: u64, stop: u64) -> Order {
    Order::market(id, Side::Buy, QTY1).with_stop_price(stop)
}

fn stop_sell(id: u64, stop: u64) -> Order {
    Order::market(id, Side::Sell, QTY1).with_stop_price(stop)
}

fn establish_market_at_55(b: &mut Book) {
    b.add(&buy(100, PRC55, QTY1));
    assert!(b.add(&Order::market(101, Side::Sell, QTY1)));
    assert_eq!(b.market_price(), PRC55);
    take(b);
}

#[test]
fn stop_orders_off_market_do_not_trade() {
    let mut b = book();
    establish_market_at_55(&mut b);
    assert!(!b.add(&stop_buy(1, PRC56)));
    assert!(!b.add(&stop_sell(2, PRC54)));
    let events = take(&mut b);
    assert!(events.contains(&Event::AcceptStop { id: 1 }));
    assert!(events.contains(&Event::AcceptStop { id: 2 }));
    assert_eq!(b.stop_orders().count(), 2);
    assert_eq!(b.bid_count() + b.ask_count(), 0);
}

#[test]
fn stop_orders_at_market_go_to_market() {
    let mut b = book();
    establish_market_at_55(&mut b);
    assert!(!b.add(&stop_buy(1, PRC55)));
    assert!(b.add(&stop_sell(2, PRC55)));
    assert_eq!(fills(&take(&mut b)), [(2, 1, QTY1, PRC55)]);
    assert_eq!(b.stop_orders().count(), 0);
}

#[test]
fn stop_orders_trigger_when_stop_price_reached() {
    let mut b = book();
    b.set_market_price(PRC55);
    seed(&mut b, &[buy(1, PRC53, QTY1), sell(2, PRC57, QTY1)]);
    assert!(!b.add(&stop_buy(3, PRC56)));
    assert!(!b.add(&stop_sell(4, PRC54)));
    take(&mut b);

    // A trade at 56 triggers the buy stop, which takes the ask at 57.
    assert!(!b.add(&aon(buy(5, PRC56, 1000))));
    assert!(b.add(&aon(sell(6, PRC56, 1000))));
    let events = take(&mut b);
    assert_eq!(
        fills(&events),
        [(6, 5, 1000, PRC56), (3, 2, QTY1, PRC57)]
    );
    assert!(has_trigger(&events, 3));
    assert_eq!(b.market_price(), PRC57);

    // A trade at 54 triggers the sell stop, which takes the bid at 53.
    assert!(!b.add(&aon(buy(7, PRC54, 1000))));
    assert!(b.add(&aon(sell(8, PRC54, 1000))));
    assert_eq!(
        fills(&take(&mut b)),
        [(8, 7, 1000, PRC54), (4, 1, QTY1, PRC53)]
    );
    assert_eq!(b.market_price(), PRC53);
    assert_eq!(b.stop_orders().count(), 0);
}

#[test]
fn stop_orders_cancel_before_trigger() {
    let mut b = book();
    b.set_market_price(PRC55);
    let bid = stop_buy(1, PRC56);
    let ask = stop_sell(2, PRC54);
    b.add(&bid);
    b.add(&ask);
    take(&mut b);

    b.cancel(&bid);
    b.cancel(&ask);
    let events = take(&mut b);
    assert!(events.contains(&Event::CancelStop { id: 1 }));
    assert!(events.contains(&Event::CancelStop { id: 2 }));
    assert_eq!(b.stop_orders().count(), 0);

    b.cancel(&bid);
    assert!(matches!(take(&mut b)[..], [Event::CancelReject { id: 1, .. }]));
}

/// The C++ book checks stops from the highest buy stop down and stops at the
/// first one not reached, so a lower buy stop behind a higher one never fires.
#[test]
fn every_reached_buy_stop_triggers() {
    let mut b = book();
    b.set_market_price(PRC55);
    b.add(&stop_buy(1, PRC56));
    b.add(&stop_buy(2, PRC58));
    b.add(&sell(3, PRC57, QTY1));
    b.add(&sell(4, PRC57, QTY1));
    take(&mut b);

    b.add(&buy(5, PRC57, QTY1));
    let events = take(&mut b);
    assert_eq!(fills(&events), [(5, 3, QTY1, PRC57), (1, 4, QTY1, PRC57)]);
    assert!(has_trigger(&events, 1));
    let waiting: Vec<u64> = b.stop_orders().map(|o| o.id).collect();
    assert_eq!(waiting, [2]);
}

#[test]
fn triggered_stop_can_trigger_another() {
    let mut b = book();
    b.set_market_price(PRC55);
    b.add(&stop_buy(1, PRC56));
    b.add(&stop_buy(2, PRC57));
    seed(&mut b, &[sell(10, PRC56, QTY1), sell(11, PRC57, QTY1), sell(12, PRC58, QTY1)]);

    b.add(&buy(3, PRC56, QTY1));
    let events = take(&mut b);
    assert_eq!(
        fills(&events),
        [(3, 10, QTY1, PRC56), (1, 11, QTY1, PRC57), (2, 12, QTY1, PRC58)]
    );
    assert_eq!(b.market_price(), PRC58);
    assert_eq!(b.stop_orders().count(), 0);
}

#[test]
fn triggered_ioc_stop_cancels_remainder() {
    let mut b = book();
    b.set_market_price(PRC55);
    let stop = Order::limit(1, Side::Buy, PRC57, QTY2)
        .with_stop_price(PRC56)
        .with_conditions(OrderConditions::IMMEDIATE_OR_CANCEL);
    b.add(&stop);
    seed(&mut b, &[sell(10, PRC56, QTY1), sell(11, PRC57, QTY1)]);

    b.add(&buy(2, PRC56, QTY1));
    let events = take(&mut b);
    assert_eq!(fills(&events), [(2, 10, QTY1, PRC56), (1, 11, QTY1, PRC57)]);
    assert!(events.contains(&Event::Expire {
        id: 1,
        side: Side::Buy,
        price: PRC57,
        open_qty: QTY1
    }));
    assert_eq!(b.bid_count(), 0);
}

#[test]
fn setting_market_price_triggers_stops() {
    let mut b = book();
    b.set_market_price(PRC55);
    b.add(&stop_buy(1, PRC56));
    seed(&mut b, &[sell(10, PRC57, QTY1)]);

    b.set_market_price(PRC56);
    let events = take(&mut b);
    assert_eq!(fills(&events), [(1, 10, QTY1, PRC57)]);
    assert!(has_trigger(&events, 1));
}
