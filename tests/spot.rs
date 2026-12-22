use liquibook::spot::*;
use liquibook::Side::{Buy, Sell};

fn engine() -> Engine {
    Engine::new(SymbolConfig::default()).unwrap()
}

fn engine_with(config: SymbolConfig) -> Engine {
    Engine::new(config).unwrap()
}

fn run(e: &mut Engine, cmd: Command) -> Vec<EventKind> {
    e.apply(0, &cmd).iter().map(|ev| ev.kind).collect()
}

fn new(e: &mut Engine, o: NewOrder) -> Vec<EventKind> {
    run(e, Command::New(o))
}

/// (price, qty, taker, maker) of every trade.
fn trades(events: &[EventKind]) -> Vec<(u64, u64, u64, u64)> {
    events
        .iter()
        .filter_map(|e| match *e {
            EventKind::Trade {
                price,
                qty,
                taker,
                maker,
                ..
            } => Some((price, qty, taker, maker)),
            _ => None,
        })
        .collect()
}

fn rejected(events: &[EventKind]) -> Option<RejectReason> {
    events.iter().find_map(|e| match *e {
        EventKind::Rejected { reason, .. } => Some(reason),
        _ => None,
    })
}

/// Make the last price `price` with a trade between two scratch accounts.
fn trade_at(e: &mut Engine, next_id: &mut u64, price: u64) {
    *next_id += 2;
    new(e, NewOrder::limit(*next_id, 900, Sell, price, 1));
    let events = new(e, NewOrder::limit(*next_id + 1, 901, Buy, price, 1));
    assert!(
        trades(&events).iter().any(|t| t.0 == price && t.2 == *next_id + 1),
        "no scratch trade at {price}: {events:?}"
    );
}

#[test]
fn market_order_never_rests() {
    let mut e = engine();
    let events = new(&mut e, NewOrder::market(1, 1, Buy, 10));
    assert!(matches!(events[0], EventKind::Accepted { id: 1, .. }));
    assert_eq!(
        events[1],
        EventKind::Expired {
            id: 1,
            open_qty: 10,
            reason: ExpireReason::Market
        }
    );
    assert_eq!(e.open_order_count(), 0);
    assert_eq!(e.best_bid(), None);
}

#[test]
fn market_order_remainder_expires() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Sell, 100, 4));
    let events = new(&mut e, NewOrder::market(2, 2, Buy, 10));
    assert_eq!(trades(&events), vec![(100, 4, 2, 1)]);
    assert!(events.contains(&EventKind::Filled { id: 1 }));
    assert!(events.contains(&EventKind::Expired {
        id: 2,
        open_qty: 6,
        reason: ExpireReason::Market
    }));
    assert_eq!(e.open_order_count(), 0);
}

#[test]
fn price_time_priority_and_maker_price() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Sell, 101, 5));
    new(&mut e, NewOrder::limit(2, 2, Sell, 100, 5));
    new(&mut e, NewOrder::limit(3, 3, Sell, 100, 5));
    let events = new(&mut e, NewOrder::limit(4, 4, Buy, 102, 12));
    assert_eq!(
        trades(&events),
        vec![(100, 5, 4, 2), (100, 5, 4, 3), (101, 2, 4, 1)]
    );
    assert!(events.contains(&EventKind::Filled { id: 4 }));
    let info = e.order(1).unwrap();
    assert_eq!((info.open_qty, info.executed_qty), (3, 2));
}

#[test]
fn cancel_by_id_and_unknown() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Buy, 100, 5));
    let events = run(&mut e, Command::Cancel { id: 1 });
    assert_eq!(
        events[0],
        EventKind::Canceled {
            id: 1,
            open_qty: 5,
            reason: CancelReason::User
        }
    );
    let events = run(&mut e, Command::Cancel { id: 1 });
    assert_eq!(
        events,
        vec![EventKind::CancelRejected {
            id: 1,
            reason: RejectReason::UnknownOrder
        }]
    );
}

#[test]
fn duplicate_open_id_rejected_but_reusable_after_close() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Buy, 100, 5));
    let events = new(&mut e, NewOrder::limit(1, 1, Buy, 99, 5));
    assert_eq!(rejected(&events), Some(RejectReason::DuplicateId));
    run(&mut e, Command::Cancel { id: 1 });
    let events = new(&mut e, NewOrder::limit(1, 1, Buy, 99, 5));
    assert_eq!(rejected(&events), None);
}

#[test]
fn ioc_remainder_expires() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Sell, 100, 3));
    let events = new(
        &mut e,
        NewOrder::limit(2, 2, Buy, 100, 5).with_tif(TimeInForce::Ioc),
    );
    assert_eq!(trades(&events), vec![(100, 3, 2, 1)]);
    assert!(events.contains(&EventKind::Expired {
        id: 2,
        open_qty: 2,
        reason: ExpireReason::ImmediateOrCancel
    }));
    assert_eq!(e.best_bid(), None);
}

#[test]
fn fok_all_or_nothing() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Sell, 100, 3));
    new(&mut e, NewOrder::limit(2, 1, Sell, 101, 3));
    let events = new(
        &mut e,
        NewOrder::limit(3, 2, Buy, 101, 7).with_tif(TimeInForce::Fok),
    );
    assert!(trades(&events).is_empty());
    assert!(events.contains(&EventKind::Expired {
        id: 3,
        open_qty: 7,
        reason: ExpireReason::FillOrKill
    }));
    let events = new(
        &mut e,
        NewOrder::limit(4, 2, Buy, 101, 6).with_tif(TimeInForce::Fok),
    );
    assert_eq!(trades(&events), vec![(100, 3, 4, 1), (101, 3, 4, 2)]);
    assert!(events.contains(&EventKind::Filled { id: 4 }));
}

#[test]
fn fok_counts_iceberg_reserve() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Sell, 100, 10).with_iceberg(2));
    let events = new(
        &mut e,
        NewOrder::limit(2, 2, Buy, 100, 10).with_tif(TimeInForce::Fok),
    );
    assert_eq!(trades(&events).iter().map(|t| t.1).sum::<u64>(), 10);
    assert!(events.contains(&EventKind::Filled { id: 2 }));
}

#[test]
fn post_only_rejected_when_it_would_take() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Sell, 100, 3));
    let events = new(&mut e, NewOrder::limit_maker(2, 2, Buy, 100, 1));
    assert_eq!(rejected(&events), Some(RejectReason::WouldTake));
    let events = new(&mut e, NewOrder::limit_maker(3, 2, Buy, 99, 1));
    assert_eq!(rejected(&events), None);
    assert_eq!(e.best_bid(), Some(99));
}

#[test]
fn self_trade_prevention_modes() {
    // Expire taker: nothing trades, the maker stays.
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 7, Sell, 100, 5));
    let events = new(
        &mut e,
        NewOrder::limit(2, 7, Buy, 100, 5).with_stp(StpMode::ExpireTaker),
    );
    assert!(trades(&events).is_empty());
    assert!(events.contains(&EventKind::Expired {
        id: 2,
        open_qty: 5,
        reason: ExpireReason::SelfTrade
    }));
    assert!(e.order(1).is_some());

    // Expire maker: the own maker goes, matching continues behind it.
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 7, Sell, 100, 5));
    new(&mut e, NewOrder::limit(2, 8, Sell, 100, 5));
    let events = new(
        &mut e,
        NewOrder::limit(3, 7, Buy, 100, 5).with_stp(StpMode::ExpireMaker),
    );
    assert!(events.contains(&EventKind::Expired {
        id: 1,
        open_qty: 5,
        reason: ExpireReason::SelfTrade
    }));
    assert_eq!(trades(&events), vec![(100, 5, 3, 2)]);

    // Expire both.
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 7, Sell, 100, 5));
    let events = new(
        &mut e,
        NewOrder::limit(2, 7, Buy, 100, 5).with_stp(StpMode::ExpireBoth),
    );
    assert!(trades(&events).is_empty());
    assert_eq!(e.open_order_count(), 0);

    // No STP: same account trades.
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 7, Sell, 100, 5));
    let events = new(&mut e, NewOrder::limit(2, 7, Buy, 100, 5));
    assert_eq!(trades(&events), vec![(100, 5, 2, 1)]);
}

#[test]
fn market_order_sized_in_quote() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Sell, 100, 5));
    new(&mut e, NewOrder::limit(2, 1, Sell, 101, 5));
    let events = new(&mut e, NewOrder::market_quote(3, 2, Buy, 700));
    // 5 @ 100 = 500, then 1 @ 101; 99 left cannot buy another unit.
    assert_eq!(trades(&events), vec![(100, 5, 3, 1), (101, 1, 3, 2)]);
    assert!(events.contains(&EventKind::Filled { id: 3 }));

    let events = new(&mut e, NewOrder::market_quote(4, 2, Buy, 10_000));
    assert_eq!(trades(&events), vec![(101, 4, 4, 2)]);
    assert!(events.contains(&EventKind::Expired {
        id: 4,
        open_qty: 0,
        reason: ExpireReason::Market
    }));
}

#[test]
fn stop_loss_triggers_on_fall_and_rejects_immediate_trigger() {
    let mut e = engine();
    let mut ids = 1000;
    trade_at(&mut e, &mut ids, 100);
    let events = new(&mut e, NewOrder::stop_loss(1, 1, Sell, 100, 2));
    assert_eq!(rejected(&events), Some(RejectReason::WouldTriggerImmediately));
    let events = new(&mut e, NewOrder::stop_loss(2, 1, Sell, 95, 2));
    assert_eq!(rejected(&events), None);
    assert_eq!(e.order(2).unwrap().state, OrderState::Pending);

    new(&mut e, NewOrder::limit(3, 2, Buy, 90, 5));
    ids += 2;
    new(&mut e, NewOrder::limit(ids, 900, Sell, 94, 1));
    let events = new(&mut e, NewOrder::limit(ids + 1, 901, Buy, 94, 1));
    let triggered = events
        .iter()
        .position(|e| *e == EventKind::Triggered { id: 2 })
        .expect("stop triggered");
    let stop_trade = events
        .iter()
        .position(|e| matches!(e, EventKind::Trade { taker: 2, .. }))
        .expect("stop traded");
    assert!(triggered < stop_trade);
    assert!(trades(&events).contains(&(90, 2, 2, 3)));
    assert!(events.contains(&EventKind::Filled { id: 2 }));
}

#[test]
fn take_profit_triggers_on_rise() {
    let mut e = engine();
    let mut ids = 1000;
    trade_at(&mut e, &mut ids, 100);
    new(&mut e, NewOrder::take_profit_limit(1, 1, Sell, 105, 104, 2));
    trade_at(&mut e, &mut ids, 103);
    assert_eq!(e.order(1).unwrap().state, OrderState::Pending);
    trade_at(&mut e, &mut ids, 106);
    // Triggered into a limit sell at 104 that rests (no bids).
    let info = e.order(1).unwrap();
    assert_eq!((info.state, info.price, info.open_qty), (OrderState::Resting, 104, 2));
}

#[test]
fn trailing_stop_follows_the_high() {
    let mut e = engine();
    let mut ids = 1000;
    trade_at(&mut e, &mut ids, 100);
    let events = new(
        &mut e,
        NewOrder::stop_loss(1, 1, Sell, 0, 1).with_trailing_delta(1000),
    );
    assert_eq!(rejected(&events), None);
    new(&mut e, NewOrder::limit(2, 2, Buy, 50, 10));
    trade_at(&mut e, &mut ids, 110);
    trade_at(&mut e, &mut ids, 100);
    assert!(e.order(1).is_some(), "100 is within 10% of the 110 high");
    ids += 2;
    new(&mut e, NewOrder::limit(ids, 900, Sell, 99, 1));
    let events = new(&mut e, NewOrder::limit(ids + 1, 901, Buy, 99, 1));
    assert!(events.contains(&EventKind::Triggered { id: 1 }));
    assert!(trades(&events).contains(&(50, 1, 1, 2)));
}

#[test]
fn trailing_stop_with_activation_price() {
    let mut e = engine();
    let mut ids = 1000;
    trade_at(&mut e, &mut ids, 100);
    // Sell take-profit trailing 5%, activated once the price reaches 120.
    new(
        &mut e,
        NewOrder::take_profit(1, 1, Sell, 120, 1).with_trailing_delta(500),
    );
    new(&mut e, NewOrder::limit(2, 2, Buy, 50, 10));
    trade_at(&mut e, &mut ids, 90);
    trade_at(&mut e, &mut ids, 119);
    assert!(e.order(1).is_some());
    trade_at(&mut e, &mut ids, 130);
    trade_at(&mut e, &mut ids, 124);
    assert!(e.order(1).is_some(), "124 is within 5% of 130");
    ids += 2;
    new(&mut e, NewOrder::limit(ids, 900, Sell, 123, 1));
    let events = new(&mut e, NewOrder::limit(ids + 1, 901, Buy, 123, 1));
    assert!(events.contains(&EventKind::Triggered { id: 1 }));
}

#[test]
fn iceberg_shows_a_slice_and_refreshes_to_the_back() {
    let mut e = engine();
    let events = new(&mut e, NewOrder::limit(1, 1, Sell, 100, 25).with_iceberg(10));
    assert!(events.contains(&EventKind::Depth {
        side: Sell,
        price: 100,
        qty: 10,
        count: 1
    }));
    new(&mut e, NewOrder::limit(2, 2, Sell, 100, 5));
    let events = new(&mut e, NewOrder::limit(3, 3, Buy, 100, 17));
    assert_eq!(
        trades(&events),
        vec![(100, 10, 3, 1), (100, 5, 3, 2), (100, 2, 3, 1)]
    );
    let info = e.order(1).unwrap();
    assert_eq!((info.visible_qty, info.open_qty), (8, 13));
    assert_eq!(e.depth(Sell, 1), vec![(100, 8, 1)]);
}

#[test]
fn amend_down_keeps_priority() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Buy, 100, 10));
    new(&mut e, NewOrder::limit(2, 2, Buy, 100, 10));
    let events = run(&mut e, Command::Amend { id: 1, new_qty: 4 });
    assert_eq!(
        events[0],
        EventKind::Amended {
            id: 1,
            new_qty: 4,
            open_qty: 4
        }
    );
    let events = run(&mut e, Command::Amend { id: 1, new_qty: 5 });
    assert_eq!(
        events,
        vec![EventKind::AmendRejected {
            id: 1,
            reason: RejectReason::InvalidAmendQty
        }]
    );
    let events = new(&mut e, NewOrder::limit(3, 3, Sell, 100, 6));
    assert_eq!(trades(&events), vec![(100, 4, 3, 1), (100, 2, 3, 2)]);
    assert_eq!(e.depth(Buy, 1), vec![(100, 8, 1)]);
}

#[test]
fn amend_below_executed_is_rejected() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Buy, 100, 10));
    new(&mut e, NewOrder::limit(2, 2, Sell, 100, 6));
    let events = run(&mut e, Command::Amend { id: 1, new_qty: 6 });
    assert!(matches!(events[0], EventKind::AmendRejected { .. }));
    let events = run(&mut e, Command::Amend { id: 1, new_qty: 7 });
    assert_eq!(
        events[0],
        EventKind::Amended {
            id: 1,
            new_qty: 7,
            open_qty: 1
        }
    );
}

#[test]
fn cancel_replace_modes() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Buy, 100, 10));
    let events = run(
        &mut e,
        Command::CancelReplace {
            cancel_id: 1,
            mode: CancelReplaceMode::StopOnFailure,
            order: NewOrder::limit(2, 1, Buy, 101, 10),
        },
    );
    assert!(events.contains(&EventKind::Canceled {
        id: 1,
        open_qty: 10,
        reason: CancelReason::CancelReplace
    }));
    assert_eq!(e.best_bid(), Some(101));

    // Cancel fails: stop-on-failure places nothing.
    let events = run(
        &mut e,
        Command::CancelReplace {
            cancel_id: 99,
            mode: CancelReplaceMode::StopOnFailure,
            order: NewOrder::limit(3, 1, Buy, 102, 10),
        },
    );
    assert_eq!(rejected(&events), Some(RejectReason::CancelFailed));
    assert!(e.order(3).is_none());

    // Allow-failure places the new order anyway.
    run(
        &mut e,
        Command::CancelReplace {
            cancel_id: 99,
            mode: CancelReplaceMode::AllowFailure,
            order: NewOrder::limit(3, 1, Buy, 102, 10),
        },
    );
    assert!(e.order(3).is_some());

    // An invalid new order in stop-on-failure mode cancels nothing.
    let events = run(
        &mut e,
        Command::CancelReplace {
            cancel_id: 3,
            mode: CancelReplaceMode::StopOnFailure,
            order: NewOrder::limit(4, 1, Buy, 0, 10),
        },
    );
    assert_eq!(rejected(&events), Some(RejectReason::InvalidPrice));
    assert!(e.order(3).is_some());
}

#[test]
fn cancel_all_by_account() {
    let mut e = engine();
    let mut ids = 1000;
    trade_at(&mut e, &mut ids, 100);
    new(&mut e, NewOrder::limit(1, 1, Buy, 90, 1));
    new(&mut e, NewOrder::limit(2, 2, Buy, 91, 1));
    new(&mut e, NewOrder::limit(3, 1, Sell, 110, 1));
    new(&mut e, NewOrder::stop_loss(4, 1, Sell, 80, 1));
    let events = run(&mut e, Command::CancelAll { account: Some(1) });
    let canceled: Vec<u64> = events
        .iter()
        .filter_map(|e| match *e {
            EventKind::Canceled { id, reason, .. } => {
                assert_eq!(reason, CancelReason::CancelAll);
                Some(id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(canceled, vec![1, 3, 4]);
    assert!(e.order(2).is_some());
    assert_eq!(e.open_orders_of(1), 0);
}

#[test]
fn oco_maker_fill_cancels_stop() {
    let mut e = engine();
    let mut ids = 1000;
    trade_at(&mut e, &mut ids, 100);
    let events = run(
        &mut e,
        Command::Oco {
            list_id: 7,
            above: NewOrder::limit_maker(21, 1, Sell, 110, 3),
            below: NewOrder::stop_loss(22, 1, Sell, 90, 3),
        },
    );
    assert!(events.contains(&EventKind::ListStatus {
        list_id: 7,
        status: ListStatus::ExecStarted
    }));
    let events = new(&mut e, NewOrder::limit(23, 2, Buy, 110, 1));
    assert_eq!(trades(&events), vec![(110, 1, 23, 21)]);
    assert!(events.contains(&EventKind::Canceled {
        id: 22,
        open_qty: 3,
        reason: CancelReason::OrderList
    }));
    let events = run(&mut e, Command::Cancel { id: 21 });
    assert!(events.contains(&EventKind::ListStatus {
        list_id: 7,
        status: ListStatus::AllDone
    }));
    assert_eq!(e.open_order_count(), 0);
}

#[test]
fn oco_stop_trigger_cancels_maker_first() {
    let mut e = engine();
    let mut ids = 1000;
    trade_at(&mut e, &mut ids, 100);
    run(
        &mut e,
        Command::Oco {
            list_id: 7,
            above: NewOrder::limit_maker(31, 1, Sell, 110, 3),
            below: NewOrder::stop_loss(32, 1, Sell, 90, 3),
        },
    );
    new(&mut e, NewOrder::limit(33, 2, Buy, 80, 10));
    ids += 2;
    new(&mut e, NewOrder::limit(ids, 900, Sell, 89, 1));
    let events = new(&mut e, NewOrder::limit(ids + 1, 901, Buy, 89, 1));
    let pos = |k: &EventKind| events.iter().position(|e| e == k).unwrap();
    let cancel = pos(&EventKind::Canceled {
        id: 31,
        open_qty: 3,
        reason: CancelReason::OrderList,
    });
    let trade = events
        .iter()
        .position(|e| matches!(e, EventKind::Trade { taker: 32, .. }))
        .unwrap();
    assert!(pos(&EventKind::Triggered { id: 32 }) < cancel && cancel < trade);
    assert!(events.contains(&EventKind::ListStatus {
        list_id: 7,
        status: ListStatus::AllDone
    }));
}

#[test]
fn oco_validation() {
    let mut e = engine();
    // Legs must share side and quantity, and above must be above below.
    let events = run(
        &mut e,
        Command::Oco {
            list_id: 1,
            above: NewOrder::limit_maker(1, 1, Sell, 90, 3),
            below: NewOrder::stop_loss(2, 1, Sell, 95, 3),
        },
    );
    assert_eq!(rejected(&events), Some(RejectReason::InvalidOrderList));
    assert!(events.contains(&EventKind::ListStatus {
        list_id: 1,
        status: ListStatus::Rejected
    }));
    assert_eq!(e.open_order_count(), 0);
}

#[test]
fn oto_places_pending_after_working_fills() {
    let mut e = engine();
    run(
        &mut e,
        Command::Oto {
            list_id: 9,
            working: NewOrder::limit(41, 4, Buy, 100, 2),
            pending: NewOrder::limit(42, 4, Sell, 120, 2),
        },
    );
    assert_eq!(e.order(42).unwrap().state, OrderState::Held);
    let events = new(&mut e, NewOrder::limit(43, 5, Sell, 100, 2));
    assert!(events.contains(&EventKind::Filled { id: 41 }));
    assert!(events
        .iter()
        .any(|e| matches!(e, EventKind::Accepted { id: 42, .. })));
    assert_eq!(e.order(42).unwrap().state, OrderState::Resting);
    let events = run(&mut e, Command::Cancel { id: 42 });
    assert!(events.contains(&EventKind::ListStatus {
        list_id: 9,
        status: ListStatus::AllDone
    }));
}

#[test]
fn oto_cancelling_working_cancels_held() {
    let mut e = engine();
    run(
        &mut e,
        Command::Oto {
            list_id: 9,
            working: NewOrder::limit(41, 4, Buy, 100, 2),
            pending: NewOrder::limit(42, 4, Sell, 120, 2),
        },
    );
    let events = run(&mut e, Command::Cancel { id: 41 });
    assert!(events.contains(&EventKind::Canceled {
        id: 42,
        open_qty: 2,
        reason: CancelReason::OrderList
    }));
    assert_eq!(e.open_order_count(), 0);
}

#[test]
fn otoco_releases_an_oco_pair() {
    let mut e = engine();
    run(
        &mut e,
        Command::Otoco {
            list_id: 3,
            working: NewOrder::limit(51, 4, Buy, 100, 2),
            above: NewOrder::limit_maker(52, 4, Sell, 130, 2),
            below: NewOrder::stop_loss(53, 4, Sell, 90, 2),
        },
    );
    new(&mut e, NewOrder::limit(54, 5, Sell, 100, 2));
    assert_eq!(e.order(52).unwrap().state, OrderState::Resting);
    assert_eq!(e.order(53).unwrap().state, OrderState::Pending);
    let events = new(&mut e, NewOrder::limit(55, 6, Buy, 130, 1));
    assert!(events.contains(&EventKind::Canceled {
        id: 53,
        open_qty: 2,
        reason: CancelReason::OrderList
    }));
}

#[test]
fn symbol_filters() {
    let config = SymbolConfig {
        min_price: 5,
        tick_size: 5,
        min_qty: 10,
        step_size: 10,
        min_notional: 1000,
        percent_price: Some(PercentPrice {
            bid_up_bps: 11_000,
            bid_down_bps: 9_000,
            ask_up_bps: 11_000,
            ask_down_bps: 9_000,
        }),
        iceberg_parts: 2,
        max_num_orders: 2,
        ..SymbolConfig::default()
    };
    let mut e = engine_with(config);
    let check = |e: &mut Engine, o: NewOrder| rejected(&new(e, o));
    assert_eq!(check(&mut e, NewOrder::limit(1, 1, Buy, 102, 100)), Some(RejectReason::PriceFilter));
    assert_eq!(check(&mut e, NewOrder::limit(1, 1, Buy, 100, 15)), Some(RejectReason::LotSize));
    assert_eq!(check(&mut e, NewOrder::limit(1, 1, Buy, 10, 50)), Some(RejectReason::MinNotional));
    assert_eq!(
        check(&mut e, NewOrder::limit(1, 1, Buy, 100, 100).with_iceberg(30)),
        Some(RejectReason::IcebergParts)
    );
    // Establish a last price of 100 for the percent band.
    assert_eq!(check(&mut e, NewOrder::limit(1, 1, Sell, 100, 10)), None);
    assert_eq!(check(&mut e, NewOrder::limit(2, 2, Buy, 100, 10)), None);
    assert_eq!(check(&mut e, NewOrder::limit(3, 1, Buy, 120, 10)), Some(RejectReason::PercentPrice));
    assert_eq!(check(&mut e, NewOrder::limit(4, 1, Buy, 95, 20)), None);
    assert_eq!(check(&mut e, NewOrder::limit(5, 1, Buy, 95, 20)), None);
    assert_eq!(check(&mut e, NewOrder::limit(6, 1, Buy, 95, 20)), Some(RejectReason::MaxNumOrders));
}

#[test]
fn events_are_sequenced_and_publish_depth() {
    let mut e = engine();
    let first = e.apply(5, &Command::New(NewOrder::limit(1, 1, Buy, 100, 5))).to_vec();
    let second = e.apply(6, &Command::New(NewOrder::limit(2, 2, Sell, 100, 2))).to_vec();
    let seqs: Vec<u64> = first.iter().chain(&second).map(|e| e.seq).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    assert!(first.iter().all(|e| e.ts == 5) && second.iter().all(|e| e.ts == 6));
    assert_eq!(
        second.last().unwrap().kind,
        EventKind::Depth {
            side: Buy,
            price: 100,
            qty: 3,
            count: 1
        }
    );
    assert_eq!(e.seq(), *seqs.last().unwrap());
}

/// An engine with resting, iceberg, conditional, trailing and list orders.
fn busy_engine() -> (Engine, Vec<(Timestamp, Command)>) {
    let mut cmds = vec![
        Command::New(NewOrder::limit(1, 1, Sell, 100, 1)),
        Command::New(NewOrder::limit(2, 2, Buy, 100, 1)),
        Command::New(NewOrder::limit(3, 1, Buy, 95, 10)),
        Command::New(NewOrder::limit(4, 2, Sell, 105, 20).with_iceberg(5)),
        Command::New(NewOrder::stop_loss_limit(5, 3, Sell, 90, 89, 4)),
        Command::New(NewOrder::stop_loss(6, 3, Sell, 0, 2).with_trailing_delta(300)),
        Command::Oco {
            list_id: 1,
            above: NewOrder::limit_maker(7, 4, Sell, 120, 3),
            below: NewOrder::stop_loss(8, 4, Sell, 85, 3),
        },
        Command::Oto {
            list_id: 2,
            working: NewOrder::limit(9, 5, Buy, 96, 2),
            pending: NewOrder::limit(10, 5, Sell, 110, 2),
        },
    ];
    cmds.push(Command::Amend { id: 3, new_qty: 8 });
    let records: Vec<(Timestamp, Command)> =
        cmds.into_iter().enumerate().map(|(i, c)| (i as u64 + 1, c)).collect();
    let mut e = engine();
    e.replay(&records);
    (e, records)
}

#[test]
fn snapshot_round_trip_and_identical_behaviour() {
    let (mut a, _) = busy_engine();
    let snap = a.snapshot();
    let mut b = Engine::restore(&snap).unwrap();
    assert_eq!(b.snapshot(), snap);
    assert_eq!(a.state_hash(), b.state_hash());

    let follow = [
        Command::New(NewOrder::limit(20, 6, Sell, 80, 30)),
        Command::New(NewOrder::limit(21, 7, Buy, 120, 40)),
        Command::CancelAll { account: None },
    ];
    for (i, cmd) in follow.iter().enumerate() {
        let ea = a.apply(100 + i as u64, cmd).to_vec();
        let eb = b.apply(100 + i as u64, cmd).to_vec();
        assert_eq!(ea, eb);
    }
    assert_eq!(a.state_hash(), b.state_hash());
}

#[test]
fn snapshot_rejects_corruption() {
    let (e, _) = busy_engine();
    let mut snap = e.snapshot();
    snap[20] ^= 1;
    assert!(matches!(Engine::restore(&snap), Err(DecodeError::Checksum { .. })));
    assert!(Engine::restore(&[1, 2, 3]).is_err());
}

#[test]
fn journal_round_trip_torn_tail_and_corruption() {
    let (_, records) = busy_engine();
    let mut journal = JournalWriter::new(Vec::new());
    for (ts, cmd) in &records {
        journal.append(*ts, cmd).unwrap();
    }
    let bytes = journal.into_inner();
    let read = read_journal(&bytes).unwrap();
    assert_eq!(read.records, records);
    assert_eq!((read.valid_len, read.torn_tail), (bytes.len(), false));

    // A crash mid-write leaves a partial record, which is ignored.
    let torn = &bytes[..bytes.len() - 3];
    let read = read_journal(torn).unwrap();
    assert_eq!(read.records, records[..records.len() - 1]);
    assert!(read.torn_tail);

    let mut bad = bytes.clone();
    bad[10] ^= 0x40;
    assert!(matches!(read_journal(&bad), Err(DecodeError::Checksum { offset: 0 })));

    // Replaying the journal rebuilds the same state.
    let (original, _) = busy_engine();
    let mut replayed = engine();
    replayed.replay(&read_journal(&bytes).unwrap().records);
    assert_eq!(replayed.state_hash(), original.state_hash());
}
