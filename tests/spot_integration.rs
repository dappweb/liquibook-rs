//! Integration interfaces: trading status, call auction, rule updates,
//! ledger fields, book snapshots, batch application and the codecs.

use liquibook::spot::*;
use liquibook::Side::{Buy, Sell};

fn engine() -> Engine {
    Engine::new(SymbolConfig::default()).unwrap()
}

fn run(e: &mut Engine, cmd: Command) -> Vec<EventKind> {
    e.apply(0, &cmd).iter().map(|ev| ev.kind).collect()
}

fn new(e: &mut Engine, o: NewOrder) -> Vec<EventKind> {
    run(e, Command::New(o))
}

fn status(e: &mut Engine, s: TradingStatus) -> Vec<EventKind> {
    run(e, Command::SetStatus(s))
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

#[test]
fn halted_refuses_everything_but_control() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Sell, 100, 5));
    assert_eq!(
        status(&mut e, TradingStatus::Halted),
        [EventKind::StatusChanged {
            status: TradingStatus::Halted
        }]
    );
    let reason = RejectReason::TradingStatus;
    assert_eq!(
        new(&mut e, NewOrder::limit(2, 2, Buy, 100, 5)),
        [EventKind::Rejected { id: 2, reason }]
    );
    assert_eq!(
        run(&mut e, Command::Cancel { id: 1 }),
        [EventKind::CancelRejected { id: 1, reason }]
    );
    assert_eq!(
        run(&mut e, Command::Amend { id: 1, new_qty: 3 }),
        [EventKind::AmendRejected { id: 1, reason }]
    );
    assert_eq!(
        run(&mut e, Command::CancelAll { account: None }),
        [EventKind::ControlRejected { reason }]
    );
    let events = run(
        &mut e,
        Command::Oco {
            list_id: 9,
            above: NewOrder::limit_maker(3, 2, Sell, 120, 1),
            below: NewOrder::stop_loss(4, 2, Sell, 90, 1),
        },
    );
    assert!(events.contains(&EventKind::ListStatus {
        list_id: 9,
        status: ListStatus::Rejected
    }));
    assert_eq!(e.order(1).unwrap().open_qty, 5);
    e.check_invariants().unwrap();
}

#[test]
fn cancel_only_allows_cancels() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Sell, 100, 5));
    new(&mut e, NewOrder::limit(2, 1, Sell, 101, 5));
    status(&mut e, TradingStatus::CancelOnly);
    assert_eq!(
        new(&mut e, NewOrder::limit(3, 2, Buy, 100, 5)),
        [EventKind::Rejected {
            id: 3,
            reason: RejectReason::TradingStatus
        }]
    );
    assert!(matches!(
        run(&mut e, Command::Cancel { id: 1 })[0],
        EventKind::Canceled { id: 1, .. }
    ));
    assert!(matches!(
        run(&mut e, Command::CancelAll { account: Some(1) })[0],
        EventKind::Canceled { id: 2, .. }
    ));
    assert_eq!(e.open_order_count(), 0);
}

#[test]
fn auction_accumulates_then_uncrosses_at_one_price() {
    let mut e = engine();
    status(&mut e, TradingStatus::Auction);
    new(&mut e, NewOrder::limit(1, 1, Sell, 99, 4));
    new(&mut e, NewOrder::limit(2, 2, Sell, 101, 6));
    new(&mut e, NewOrder::limit(3, 3, Buy, 102, 5));
    new(&mut e, NewOrder::limit(4, 4, Buy, 100, 3));
    // The book is crossed while the auction runs.
    assert_eq!((e.best_bid(), e.best_ask()), (Some(102), Some(99)));
    e.check_invariants().unwrap();
    // At 100: buys 8, sells 4. At 101: buys 5, sells 10. At 102: 5 vs 10.
    // 101 and 102 both execute 5 with imbalance 5; the lower price wins.
    assert_eq!(e.auction_price(), Some((101, 5)));

    let events = status(&mut e, TradingStatus::Normal);
    assert_eq!(trades(&events), [(101, 4, 3, 1), (101, 1, 3, 2)]);
    let uncross = events
        .iter()
        .position(|k| *k == EventKind::AuctionUncross { price: 101, qty: 5 })
        .unwrap();
    assert!(events[uncross..]
        .iter()
        .all(|k| !matches!(k, EventKind::Trade { .. })));
    assert_eq!(e.last_price(), Some(101));
    assert_eq!((e.best_bid(), e.best_ask()), (Some(100), Some(101)));
    assert_eq!(e.order(2).unwrap().open_qty, 5);
    assert_eq!(e.auction_price(), None);
    e.check_invariants().unwrap();
}

#[test]
fn auction_prefers_last_price_on_ties() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Sell, 105, 1));
    new(&mut e, NewOrder::limit(2, 2, Buy, 105, 1));
    status(&mut e, TradingStatus::Auction);
    new(&mut e, NewOrder::limit(3, 1, Sell, 100, 2));
    new(&mut e, NewOrder::limit(4, 2, Buy, 104, 2));
    assert_eq!(e.auction_price(), Some((104, 2)));
}

#[test]
fn auction_accepts_only_resting_limit_orders() {
    let mut e = engine();
    status(&mut e, TradingStatus::Auction);
    for o in [
        NewOrder::market(1, 1, Buy, 1),
        NewOrder::limit(2, 1, Buy, 100, 1).with_tif(TimeInForce::Ioc),
        NewOrder::limit_maker(3, 1, Buy, 100, 1),
        NewOrder::stop_loss(4, 1, Sell, 90, 1),
    ] {
        assert_eq!(
            new(&mut e, o),
            [EventKind::Rejected {
                id: o.id,
                reason: RejectReason::TradingStatus
            }]
        );
    }
}

#[test]
fn auction_self_trade_expires_the_sell_order() {
    let mut e = engine();
    status(&mut e, TradingStatus::Auction);
    new(
        &mut e,
        NewOrder::limit(1, 1, Sell, 100, 2).with_stp(StpMode::ExpireTaker),
    );
    new(&mut e, NewOrder::limit(2, 2, Sell, 100, 2));
    new(&mut e, NewOrder::limit(3, 1, Buy, 100, 2));
    let events = status(&mut e, TradingStatus::Normal);
    assert!(events.contains(&EventKind::Expired {
        id: 1,
        open_qty: 2,
        reason: ExpireReason::SelfTrade
    }));
    assert_eq!(trades(&events), [(100, 2, 3, 2)]);
    e.check_invariants().unwrap();
}

#[test]
fn auction_trade_fires_stop_orders() {
    let mut e = engine();
    new(&mut e, NewOrder::stop_loss_limit(1, 1, Buy, 110, 120, 1));
    status(&mut e, TradingStatus::Auction);
    new(&mut e, NewOrder::limit(2, 2, Sell, 110, 1));
    new(&mut e, NewOrder::limit(3, 3, Buy, 110, 1));
    let events = status(&mut e, TradingStatus::Normal);
    assert!(events.contains(&EventKind::Triggered { id: 1 }));
    e.check_invariants().unwrap();
}

#[test]
fn update_config_applies_or_rejects() {
    let mut e = engine();
    let tighter = SymbolConfig {
        min_qty: 10,
        ..e.config().clone()
    };
    assert_eq!(
        run(&mut e, Command::UpdateConfig(tighter.clone())),
        [EventKind::ConfigUpdated]
    );
    assert_eq!(e.config(), &tighter);
    assert_eq!(
        new(&mut e, NewOrder::limit(1, 1, Buy, 100, 5)),
        [EventKind::Rejected {
            id: 1,
            reason: RejectReason::LotSize
        }]
    );

    let rescaled = SymbolConfig {
        qty_scale: tighter.qty_scale * 10,
        ..tighter.clone()
    };
    let invalid = SymbolConfig {
        tick_size: 0,
        ..tighter.clone()
    };
    for config in [rescaled, invalid] {
        assert_eq!(
            run(&mut e, Command::UpdateConfig(config)),
            [EventKind::ControlRejected {
                reason: RejectReason::InvalidConfig
            }]
        );
    }
    assert_eq!(e.config(), &tighter);
}

#[test]
fn ledger_fields_on_accept_trade_and_order() {
    let mut e = engine();
    let sell = NewOrder::limit(1, 1, Sell, 250, 5)
        .with_client_order_id(77)
        .with_user_data(0xfeed);
    assert!(matches!(
        new(&mut e, sell)[0],
        EventKind::Accepted {
            client_order_id: 77,
            user_data: 0xfeed,
            ..
        }
    ));
    let info = e.order(1).unwrap();
    assert_eq!((info.client_order_id, info.user_data), (77, 0xfeed));

    let events = new(&mut e, NewOrder::limit(2, 2, Buy, 250, 3));
    let trade = events
        .iter()
        .find(|k| matches!(k, EventKind::Trade { .. }))
        .unwrap();
    assert!(matches!(
        trade,
        EventKind::Trade {
            notional: 750,
            taker_open: 0,
            maker_open: 2,
            ..
        }
    ));
}

#[test]
fn quote_sized_market_order_reports_no_taker_open() {
    let mut e = engine();
    new(&mut e, NewOrder::limit(1, 1, Sell, 10, 100));
    let events = new(&mut e, NewOrder::market_quote(2, 2, Buy, 50));
    assert!(events.iter().any(|k| matches!(
        k,
        EventKind::Trade {
            qty: 5,
            notional: 50,
            taker_open: 0,
            maker_open: 95,
            ..
        }
    )));
}

#[test]
fn book_snapshot_stitches_with_depth_events() {
    let config = SymbolConfig {
        emit_depth: true,
        ..SymbolConfig::default()
    };
    let mut e = Engine::new(config).unwrap();
    new(&mut e, NewOrder::limit(1, 1, Sell, 101, 5));
    new(&mut e, NewOrder::limit(2, 1, Buy, 99, 4));
    let snap = e.book_snapshot(10);
    assert_eq!(snap.seq, e.seq());
    assert_eq!(snap.bids, [(99, 4, 1)]);
    assert_eq!(snap.asks, [(101, 5, 1)]);
    assert_eq!(snap.status, TradingStatus::Normal);

    let mut bids = snap.bids.clone();
    let mut asks = snap.asks.clone();
    let mut seq = snap.seq;
    let cmds = [
        (1, Command::New(NewOrder::limit(3, 2, Buy, 101, 2))),
        (2, Command::New(NewOrder::limit(4, 2, Buy, 100, 1))),
        (3, Command::Cancel { id: 2 }),
    ];
    e.apply_batch(&cmds, |ev| {
        assert_eq!(ev.seq, seq + 1);
        seq = ev.seq;
        if let EventKind::Depth {
            side,
            price,
            qty,
            count,
        } = ev.kind
        {
            let levels = if side == Buy { &mut bids } else { &mut asks };
            levels.retain(|l| l.0 != price);
            if qty > 0 {
                levels.push((price, qty, count));
            }
        }
    });
    bids.sort_by_key(|l| std::cmp::Reverse(l.0));
    asks.sort_by_key(|l| l.0);
    let now = e.book_snapshot(10);
    assert_eq!((bids, asks), (now.bids, now.asks));
    assert_eq!(seq, now.seq);
}

#[test]
fn apply_with_matches_apply() {
    let cmds = [
        Command::New(NewOrder::limit(1, 1, Sell, 100, 5)),
        Command::New(NewOrder::limit(2, 2, Buy, 100, 2)),
        Command::Amend { id: 1, new_qty: 4 },
    ];
    let mut a = engine();
    let mut b = engine();
    for cmd in &cmds {
        let expected = a.apply(5, cmd).to_vec();
        let mut got = Vec::new();
        b.apply_with(5, cmd, |ev| got.push(*ev));
        assert_eq!(got, expected);
    }
    assert_eq!(a.state_hash(), b.state_hash());
}

fn session() -> Vec<(Timestamp, Command)> {
    let tighter = SymbolConfig {
        max_num_orders: 50,
        ..SymbolConfig::default()
    };
    vec![
        (
            1,
            Command::New(NewOrder::limit(1, 1, Sell, 101, 5).with_client_order_id(11)),
        ),
        (2, Command::SetStatus(TradingStatus::Auction)),
        (
            3,
            Command::New(NewOrder::limit(2, 2, Buy, 103, 3).with_user_data(22)),
        ),
        (4, Command::UpdateConfig(tighter)),
        (5, Command::New(NewOrder::limit(3, 3, Buy, 102, 4))),
    ]
}

#[test]
fn journal_and_snapshot_keep_status_config_and_refs() {
    let mut journal = JournalWriter::new(Vec::new());
    let mut e = engine();
    for (ts, cmd) in session() {
        journal.append(ts, &cmd).unwrap();
        e.apply(ts, &cmd);
    }
    assert_eq!(e.status(), TradingStatus::Auction);

    let read = read_journal(journal.get_ref()).unwrap();
    assert_eq!(read.records, session());
    let mut replayed = engine();
    replayed.replay(&read.records);
    assert_eq!(replayed.state_hash(), e.state_hash());

    let restored = Engine::restore(&e.snapshot()).unwrap();
    assert_eq!(restored.status(), TradingStatus::Auction);
    assert_eq!(restored.config().max_num_orders, 50);
    assert_eq!(restored.order(1).unwrap().client_order_id, 11);
    assert_eq!(restored.order(2).unwrap().user_data, 22);
    assert_eq!(restored.state_hash(), e.state_hash());
    restored.check_invariants().unwrap();

    let mut a = restored;
    let tail = (6, Command::SetStatus(TradingStatus::Normal));
    let ea = a.apply(tail.0, &tail.1).to_vec();
    let eb = e.apply(tail.0, &tail.1).to_vec();
    assert_eq!(ea, eb);
    assert!(ea
        .iter()
        .any(|ev| matches!(ev.kind, EventKind::AuctionUncross { .. })));
}

#[cfg(feature = "serde")]
#[test]
fn serde_round_trip() {
    let mut e = engine();
    for (ts, cmd) in session() {
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(serde_json::from_str::<Command>(&json).unwrap(), cmd);
        for ev in e.apply(ts, &cmd) {
            let json = serde_json::to_string(ev).unwrap();
            assert_eq!(&serde_json::from_str::<Event>(&json).unwrap(), ev);
        }
    }
    let snap = e.book_snapshot(5);
    let json = serde_json::to_string(&snap).unwrap();
    assert_eq!(serde_json::from_str::<BookSnapshot>(&json).unwrap(), snap);
}
