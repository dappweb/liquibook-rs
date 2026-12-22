use liquibook::{
    Event, Order, OrderBook, OrderConditions, Side, MARKET_ORDER_PRICE, PRICE_UNCHANGED,
    SIZE_UNCHANGED,
};

type Book = OrderBook<Vec<Event>>;

fn book() -> Book {
    OrderBook::with_listener("XYZ", Vec::new())
}

fn buy(id: u64, price: u64, qty: u64) -> Order {
    Order::limit(id, Side::Buy, price, qty)
}

fn sell(id: u64, price: u64, qty: u64) -> Order {
    Order::limit(id, Side::Sell, price, qty)
}

/// Events emitted since the last call.
fn take(book: &mut Book) -> Vec<Event> {
    std::mem::take(book.listener_mut())
}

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

fn levels<'a>(orders: impl Iterator<Item = &'a liquibook::RestingOrder>) -> Vec<(u64, u64, u64)> {
    orders.map(|o| (o.id, o.price, o.open_qty)).collect()
}

#[test]
fn bids_sorted_market_first_then_highest() {
    let mut b = book();
    for o in [
        buy(0, 1250, 100),
        buy(1, 1255, 100),
        buy(2, 1240, 100),
        Order::market(3, Side::Buy, 100),
        buy(4, 1245, 100),
    ] {
        assert!(!b.add(&o));
    }
    let ids: Vec<u64> = b.bids().map(|o| o.id).collect();
    assert_eq!(ids, [3, 1, 0, 4, 2]);
    assert_eq!(b.best_bid(), Some(1255));
}

#[test]
fn asks_sorted_market_first_then_lowest() {
    let mut b = book();
    for o in [
        sell(0, 3250, 100),
        sell(1, 3235, 800),
        sell(2, 3230, 200),
        Order::market(3, Side::Sell, 200),
        sell(4, 3245, 100),
        sell(5, 3265, 200),
    ] {
        assert!(!b.add(&o));
    }
    let ids: Vec<u64> = b.asks().map(|o| o.id).collect();
    assert_eq!(ids, [3, 2, 1, 4, 0, 5]);
    assert_eq!(b.best_ask(), Some(3230));
}

#[test]
fn add_complete_bid() {
    let mut b = book();
    assert!(!b.add(&buy(1, 1250, 100)));
    assert!(!b.add(&sell(2, 1251, 100)));
    assert!(!b.add(&sell(3, 1252, 100)));
    take(&mut b);

    assert!(b.add(&buy(4, 1251, 100)));
    let events = take(&mut b);
    assert_eq!(
        events,
        [
            Event::Accept {
                id: 4,
                side: Side::Buy,
                price: 1251,
                qty: 100,
                filled_qty: 100
            },
            Event::Fill {
                inbound: 4,
                inbound_side: Side::Buy,
                inbound_price: 1251,
                matched: 2,
                matched_price: 1251,
                qty: 100,
                price: 1251,
                inbound_filled: true,
                matched_filled: true
            },
            Event::BookUpdate,
        ]
    );
    assert_eq!(levels(b.bids()), [(1, 1250, 100)]);
    assert_eq!(levels(b.asks()), [(3, 1252, 100)]);
    assert_eq!(b.market_price(), 1251);
}

#[test]
fn add_complete_ask() {
    let mut b = book();
    b.add(&buy(1, 1250, 100));
    b.add(&sell(2, 1251, 100));
    take(&mut b);

    assert!(b.add(&sell(3, 1250, 100)));
    assert_eq!(fills(&take(&mut b)), [(3, 1, 100, 1250)]);
    assert_eq!(b.bid_count(), 0);
    assert_eq!(levels(b.asks()), [(2, 1251, 100)]);
}

#[test]
fn multi_match_in_time_priority() {
    let mut b = book();
    b.add(&buy(1, 1250, 100));
    b.add(&sell(2, 1251, 300));
    b.add(&sell(3, 1252, 100));
    b.add(&sell(4, 1251, 200));
    take(&mut b);

    assert!(b.add(&buy(5, 1251, 500)));
    assert_eq!(
        fills(&take(&mut b)),
        [(5, 2, 300, 1251), (5, 4, 200, 1251)]
    );
    assert_eq!(levels(b.bids()), [(1, 1250, 100)]);
    assert_eq!(levels(b.asks()), [(3, 1252, 100)]);
}

#[test]
fn partial_fill_rests_remainder() {
    let mut b = book();
    b.add(&sell(1, 1251, 100));
    take(&mut b);

    assert!(b.add(&buy(2, 1251, 350)));
    let events = take(&mut b);
    assert_eq!(
        events[0],
        Event::Accept {
            id: 2,
            side: Side::Buy,
            price: 1251,
            qty: 350,
            filled_qty: 100
        }
    );
    assert_eq!(b.ask_count(), 0);
    assert_eq!(levels(b.bids()), [(2, 1251, 250)]);
}

#[test]
fn sweeps_levels_at_resting_prices() {
    let mut b = book();
    b.add(&sell(1, 1250, 100));
    b.add(&sell(2, 1252, 100));
    b.add(&sell(3, 1254, 100));
    take(&mut b);

    assert!(b.add(&buy(4, 1253, 300)));
    assert_eq!(
        fills(&take(&mut b)),
        [(4, 1, 100, 1250), (4, 2, 100, 1252)]
    );
    assert_eq!(levels(b.bids()), [(4, 1253, 100)]);
    assert_eq!(levels(b.asks()), [(3, 1254, 100)]);
}

#[test]
fn market_order_takes_resting_limit_prices() {
    let mut b = book();
    b.add(&sell(1, 1250, 100));
    b.add(&sell(2, 1260, 100));
    take(&mut b);

    assert!(b.add(&Order::market(3, Side::Buy, 150)));
    assert_eq!(
        fills(&take(&mut b)),
        [(3, 1, 100, 1250), (3, 2, 50, 1260)]
    );
    assert_eq!(levels(b.asks()), [(2, 1260, 50)]);
}

#[test]
fn resting_market_order_trades_at_inbound_limit_price() {
    let mut b = book();
    assert!(!b.add(&Order::market(1, Side::Buy, 100)));
    take(&mut b);

    assert!(b.add(&sell(2, 1255, 100)));
    assert_eq!(fills(&take(&mut b)), [(2, 1, 100, 1255)]);
    assert_eq!(b.bid_count(), 0);
}

#[test]
fn market_to_market_needs_market_price() {
    let mut b = book();
    b.add(&Order::market(1, Side::Buy, 100));
    assert!(!b.add(&Order::market(2, Side::Sell, 100)));
    assert_eq!(b.bid_count(), 1);
    assert_eq!(b.ask_count(), 1);

    let mut b = book();
    b.set_market_price(1300);
    b.add(&Order::market(1, Side::Buy, 100));
    take(&mut b);
    assert!(b.add(&Order::market(2, Side::Sell, 100)));
    assert_eq!(fills(&take(&mut b)), [(2, 1, 100, 1300)]);
}

#[test]
fn immediate_or_cancel_cancels_remainder() {
    let mut b = book();
    b.add(&sell(1, 1251, 100));
    take(&mut b);

    let ioc = buy(2, 1251, 300).with_conditions(OrderConditions::IMMEDIATE_OR_CANCEL);
    assert!(b.add(&ioc));
    let events = take(&mut b);
    assert_eq!(fills(&events), [(2, 1, 100, 1251)]);
    assert!(events.contains(&Event::Expire {
        id: 2,
        side: Side::Buy,
        price: 1251,
        open_qty: 200
    }));
    assert_eq!(b.bid_count(), 0);
    assert_eq!(b.ask_count(), 0);
}

#[test]
fn immediate_or_cancel_without_match_never_rests() {
    let mut b = book();
    let ioc = buy(1, 1251, 100).with_conditions(OrderConditions::IMMEDIATE_OR_CANCEL);
    assert!(!b.add(&ioc));
    assert_eq!(
        take(&mut b),
        [
            Event::Accept {
                id: 1,
                side: Side::Buy,
                price: 1251,
                qty: 100,
                filled_qty: 0
            },
            Event::Expire {
                id: 1,
                side: Side::Buy,
                price: 1251,
                open_qty: 100
            },
            Event::BookUpdate,
        ]
    );
    assert_eq!(b.bid_count(), 0);
}

#[test]
fn rejects_zero_quantity() {
    let mut b = book();
    b.add(&buy(1, 1250, 0));
    assert_eq!(
        take(&mut b),
        [Event::Reject {
            id: 1,
            reason: "size must be positive"
        }]
    );
    assert_eq!(b.bid_count(), 0);
}

#[test]
fn cancel_resting_order() {
    let mut b = book();
    let order = buy(1, 1250, 100);
    b.add(&order);
    b.add(&buy(2, 1250, 200));
    take(&mut b);

    b.cancel(&order);
    assert_eq!(
        take(&mut b),
        [
            Event::Cancel {
                id: 1,
                side: Side::Buy,
                price: 1250,
                open_qty: 100
            },
            Event::BookUpdate
        ]
    );
    assert_eq!(levels(b.bids()), [(2, 1250, 200)]);

    b.cancel(&order);
    assert_eq!(
        take(&mut b),
        [Event::CancelReject {
            id: 1,
            reason: "not found"
        }]
    );
}

#[test]
fn cancel_partially_filled_reports_open_qty() {
    let mut b = book();
    let order = sell(1, 1250, 300);
    b.add(&order);
    b.add(&buy(2, 1250, 100));
    take(&mut b);

    b.cancel(&order);
    assert_eq!(
        take(&mut b)[0],
        Event::Cancel {
            id: 1,
            side: Side::Sell,
            price: 1250,
            open_qty: 200
        }
    );
    assert_eq!(b.ask_count(), 0);
}

#[test]
fn cancel_filled_order_is_rejected() {
    let mut b = book();
    let order = sell(1, 1250, 100);
    b.add(&order);
    b.add(&buy(2, 1250, 100));
    take(&mut b);

    b.cancel(&order);
    assert!(matches!(take(&mut b)[..], [Event::CancelReject { id: 1, .. }]));
}

#[test]
fn replace_size_decrease_and_increase() {
    let mut b = book();
    let mut order = buy(1, 1250, 300);
    b.add(&order);
    take(&mut b);

    assert!(!b.replace(&mut order, -100, PRICE_UNCHANGED));
    assert_eq!(
        take(&mut b),
        [
            Event::Replace {
                id: 1,
                side: Side::Buy,
                price: 1250,
                open_qty: 300,
                size_delta: -100,
                new_price: 1250
            },
            Event::BookUpdate
        ]
    );
    assert_eq!(order.qty, 200);
    assert_eq!(levels(b.bids()), [(1, 1250, 200)]);

    assert!(!b.replace(&mut order, 500, PRICE_UNCHANGED));
    assert_eq!(order.qty, 700);
    assert_eq!(levels(b.bids()), [(1, 1250, 700)]);
}

#[test]
fn replace_loses_time_priority() {
    let mut b = book();
    let mut first = buy(1, 1250, 100);
    b.add(&first);
    b.add(&buy(2, 1250, 100));
    b.replace(&mut first, 100, PRICE_UNCHANGED);
    let ids: Vec<u64> = b.bids().map(|o| o.id).collect();
    assert_eq!(ids, [2, 1]);
}

#[test]
fn replace_price_change_can_trade() {
    let mut b = book();
    let mut order = buy(1, 1250, 100);
    b.add(&order);
    b.add(&sell(2, 1252, 100));
    take(&mut b);

    assert!(b.replace(&mut order, SIZE_UNCHANGED, 1252));
    assert_eq!(fills(&take(&mut b)), [(1, 2, 100, 1252)]);
    assert_eq!(order.price, 1252);
    assert_eq!(b.bid_count(), 0);
    assert_eq!(b.ask_count(), 0);
}

#[test]
fn replace_reducing_to_zero_cancels() {
    let mut b = book();
    let mut order = sell(1, 1250, 300);
    b.add(&order);
    b.add(&buy(2, 1250, 100));
    take(&mut b);

    // Asking to remove more than is open removes only the open quantity.
    b.replace(&mut order, -500, PRICE_UNCHANGED);
    assert_eq!(
        take(&mut b),
        [
            Event::Replace {
                id: 1,
                side: Side::Sell,
                price: 1250,
                open_qty: 200,
                size_delta: -200,
                new_price: 1250
            },
            Event::Cancel {
                id: 1,
                side: Side::Sell,
                price: 1250,
                open_qty: 0
            },
            Event::BookUpdate
        ]
    );
    assert_eq!(b.ask_count(), 0);
}

#[test]
fn replace_unknown_order_is_rejected() {
    let mut b = book();
    let mut order = buy(1, 1250, 100);
    assert!(!b.replace(&mut order, 100, 1260));
    assert!(matches!(
        take(&mut b)[..],
        [Event::ReplaceReject { id: 1, .. }]
    ));
    assert_eq!(order, buy(1, 1250, 100));
}

#[test]
fn market_price_follows_last_trade() {
    let mut b = book();
    assert_eq!(b.market_price(), MARKET_ORDER_PRICE);
    b.add(&sell(1, 1250, 100));
    b.add(&sell(2, 1255, 100));
    b.add(&buy(3, 1260, 200));
    assert_eq!(b.market_price(), 1255);
}
