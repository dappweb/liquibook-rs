//! Randomized command streams against the spot engine, checking invariants
//! after every command and determinism across snapshot, restore and replay.

use std::collections::{BTreeMap, HashMap};

use liquibook::spot::*;
use liquibook::Side::{self, Buy, Sell};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.below(hi - lo + 1)
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

struct Gen {
    rng: Rng,
    next_id: u64,
    next_list: u64,
    ids: Vec<u64>,
}

impl Gen {
    fn side(&mut self) -> Side {
        if self.rng.chance(50) {
            Buy
        } else {
            Sell
        }
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.ids.push(self.next_id);
        self.next_id
    }

    fn known_id(&mut self) -> u64 {
        if self.ids.is_empty() || self.rng.chance(5) {
            return 999_999;
        }
        let i = self.rng.below(self.ids.len() as u64) as usize;
        self.ids[i]
    }

    fn stp(&mut self) -> StpMode {
        match self.rng.below(8) {
            0 => StpMode::ExpireTaker,
            1 => StpMode::ExpireMaker,
            2 => StpMode::ExpireBoth,
            _ => StpMode::None,
        }
    }

    fn order(&mut self) -> NewOrder {
        let id = self.id();
        let account = self.rng.range(1, 4);
        let side = self.side();
        let price = self.rng.range(95, 105);
        let qty = self.rng.range(1, 10);
        let stop = self.rng.range(93, 107);
        let o = match self.rng.below(16) {
            0..=4 => NewOrder::limit(id, account, side, price, qty),
            5 => NewOrder::limit(id, account, side, price, qty).with_tif(TimeInForce::Ioc),
            6 => NewOrder::limit(id, account, side, price, qty).with_tif(TimeInForce::Fok),
            7 => NewOrder::limit_maker(id, account, side, price, qty),
            8 => NewOrder::market(id, account, side, qty),
            9 => NewOrder::market_quote(id, account, side, self.rng.range(50, 2000)),
            10 => NewOrder::stop_loss(id, account, side, stop, qty),
            11 => NewOrder::stop_loss_limit(id, account, side, stop, price, qty),
            12 => NewOrder::take_profit(id, account, side, stop, qty),
            13 => NewOrder::take_profit_limit(id, account, side, stop, price, qty),
            14 => {
                let activation = if self.rng.chance(50) { 0 } else { stop };
                NewOrder::stop_loss(id, account, side, activation, qty)
                    .with_trailing_delta(self.rng.range(10, 500) as u32)
            }
            _ => NewOrder::limit(id, account, side, price, qty.max(2) * 3).with_iceberg(qty.max(2)),
        };
        o.with_stp(self.stp())
            .with_client_order_id(self.rng.range(0, 1000))
            .with_user_data(self.rng.range(0, 1000))
    }

    fn oco_pair(&mut self) -> (NewOrder, NewOrder) {
        let account = self.rng.range(1, 4);
        let side = self.side();
        let qty = self.rng.range(1, 10);
        let (a, b) = (self.id(), self.id());
        match side {
            Sell => (
                NewOrder::limit_maker(a, account, Sell, self.rng.range(101, 106), qty),
                NewOrder::stop_loss(b, account, Sell, self.rng.range(94, 99), qty),
            ),
            Buy => (
                NewOrder::stop_loss(a, account, Buy, self.rng.range(101, 106), qty),
                NewOrder::limit_maker(b, account, Buy, self.rng.range(94, 99), qty),
            ),
        }
    }

    fn command(&mut self) -> Command {
        match self.rng.below(102) {
            100 => Command::SetStatus(match self.rng.below(20) {
                0..=9 => TradingStatus::Normal,
                10..=14 => TradingStatus::Auction,
                15..=17 => TradingStatus::CancelOnly,
                _ => TradingStatus::Halted,
            }),
            101 => Command::UpdateConfig(SymbolConfig {
                max_num_orders: self.rng.range(4, 12) as u32,
                tick_size: if self.rng.chance(10) { 0 } else { 1 },
                ..config()
            }),
            0..=59 => Command::New(self.order()),
            60..=71 => Command::Cancel {
                id: self.known_id(),
            },
            72..=73 => Command::CancelAll {
                account: if self.rng.chance(80) {
                    Some(self.rng.range(1, 4))
                } else {
                    None
                },
            },
            74..=79 => Command::Amend {
                id: self.known_id(),
                new_qty: self.rng.range(1, 9),
            },
            80..=85 => Command::CancelReplace {
                cancel_id: self.known_id(),
                mode: if self.rng.chance(50) {
                    CancelReplaceMode::StopOnFailure
                } else {
                    CancelReplaceMode::AllowFailure
                },
                order: self.order(),
            },
            86..=90 => {
                self.next_list += 1;
                let (above, below) = self.oco_pair();
                Command::Oco {
                    list_id: self.next_list,
                    above,
                    below,
                }
            }
            91..=95 => {
                self.next_list += 1;
                let id = self.id();
                let account = self.rng.range(1, 4);
                let side = self.side();
                let working = NewOrder::limit(
                    id,
                    account,
                    side,
                    self.rng.range(95, 105),
                    self.rng.range(1, 10),
                );
                let mut pending = self.order();
                pending.account = account;
                Command::Oto {
                    list_id: self.next_list,
                    working,
                    pending,
                }
            }
            96..=99 => {
                self.next_list += 1;
                let id = self.id();
                let (mut above, mut below) = self.oco_pair();
                let account = self.rng.range(1, 4);
                above.account = account;
                below.account = account;
                let working = NewOrder::limit(
                    id,
                    account,
                    self.side(),
                    self.rng.range(95, 105),
                    self.rng.range(1, 10),
                );
                Command::Otoco {
                    list_id: self.next_list,
                    working,
                    above,
                    below,
                }
            }
            _ => unreachable!(),
        }
    }
}

fn config() -> SymbolConfig {
    SymbolConfig {
        max_num_orders: 8,
        iceberg_parts: 10,
        ..SymbolConfig::default()
    }
}

/// Per-order bookkeeping derived from events alone.
#[derive(Default)]
struct Ledger {
    requested: HashMap<u64, Option<u64>>,
    /// Current total quantity (after amendments); None for quote-sized orders.
    target: HashMap<u64, Option<u64>>,
    traded: HashMap<u64, u64>,
    terminal: HashMap<u64, u32>,
    depth: [BTreeMap<u64, (u128, u32)>; 2],
}

impl Ledger {
    fn record(&mut self, e: &Engine, cmd: &Command, events: &[Event], prev_seq: u64) {
        for (i, ev) in events.iter().enumerate() {
            assert_eq!(ev.seq, prev_seq + 1 + i as u64, "sequence gap");
        }
        // Requested quantities; held list orders are accepted in later commands.
        let sizes = &mut self.requested;
        let mut note = |o: &NewOrder| {
            sizes.insert(o.id, (o.quote_qty == 0).then_some(o.qty));
        };
        match cmd {
            Command::New(o) | Command::CancelReplace { order: o, .. } => note(o),
            Command::Oco { above, below, .. } => {
                note(above);
                note(below);
            }
            Command::Oto {
                working, pending, ..
            } => {
                note(working);
                note(pending);
            }
            Command::Otoco {
                working,
                above,
                below,
                ..
            } => {
                note(working);
                note(above);
                note(below);
            }
            _ => {}
        }
        for ev in events {
            match ev.kind {
                EventKind::Accepted {
                    id, qty, quote_qty, ..
                } => {
                    let size = if quote_qty == 0 { Some(qty) } else { None };
                    assert_eq!(self.requested.get(&id).copied().flatten(), size);
                    assert!(
                        self.target.insert(id, size).is_none(),
                        "accepted twice: {id}"
                    );
                }
                EventKind::Trade {
                    qty, taker, maker, ..
                } => {
                    assert!(qty > 0);
                    for id in [taker, maker] {
                        assert!(self.target.contains_key(&id), "trade by unaccepted {id}");
                        assert_eq!(self.terminal.get(&id), None, "trade after close: {id}");
                        *self.traded.entry(id).or_default() += qty;
                        if let Some(Some(target)) = self.target.get(&id) {
                            assert!(self.traded[&id] <= *target, "overfill of {id}");
                        }
                    }
                }
                EventKind::Amended { id, new_qty, .. } => {
                    self.target.insert(id, Some(new_qty));
                }
                EventKind::Filled { id } => {
                    *self.terminal.entry(id).or_default() += 1;
                    if let Some(Some(target)) = self.target.get(&id) {
                        assert_eq!(self.traded.get(&id).copied().unwrap_or(0), *target, "{id}");
                    }
                }
                EventKind::Canceled { id, open_qty, .. }
                | EventKind::Expired { id, open_qty, .. } => {
                    *self.terminal.entry(id).or_default() += 1;
                    if let Some(Some(target)) = self.target.get(&id) {
                        let traded = self.traded.get(&id).copied().unwrap_or(0);
                        assert_eq!(traded + open_qty, *target, "open qty of {id}");
                    }
                }
                EventKind::Depth {
                    side,
                    price,
                    qty,
                    count,
                } => {
                    let book = &mut self.depth[(side == Sell) as usize];
                    if count == 0 {
                        assert_eq!(qty, 0);
                        book.remove(&price);
                    } else {
                        book.insert(price, (qty, count));
                    }
                }
                _ => {}
            }
        }
        for (&id, &n) in &self.terminal {
            assert_eq!(n, 1, "order {id} closed {n} times");
            assert!(e.order(id).is_none(), "closed order {id} still open");
        }
        for &id in self.target.keys() {
            if !self.terminal.contains_key(&id) {
                assert!(e.order(id).is_some(), "open order {id} missing");
            }
        }
        for (i, side) in [Buy, Sell].into_iter().enumerate() {
            let mirror: Vec<(u64, u128, u32)> = self.depth[i]
                .iter()
                .map(|(p, (q, c))| (*p, *q, *c))
                .collect();
            let mut actual = e.depth(side, usize::MAX);
            actual.sort_unstable_by_key(|l| l.0);
            assert_eq!(mirror, actual, "depth events disagree with the book");
        }
        if let (Some(bid), Some(ask), TradingStatus::Normal) =
            (e.best_bid(), e.best_ask(), e.status())
        {
            assert!(bid < ask, "crossed book {bid} >= {ask}");
        }
    }
}

/// Counts of the event kinds a run produced, to make sure the generator
/// reaches every feature.
#[derive(Default, Debug)]
struct Coverage {
    trades: u64,
    triggered: u64,
    trailing_triggered: u64,
    self_trade: u64,
    fok_expired: u64,
    amended: u64,
    list_done: u64,
    list_canceled_leg: u64,
    held_released: u64,
    iceberg_refills: u64,
    would_take: u64,
    would_trigger: u64,
    max_orders: u64,
    auction_uncross: u64,
    status_refused: u64,
    config_updated: u64,
}

fn run_seed(seed: u64, ops: usize) -> Coverage {
    let mut cov = Coverage::default();
    let mut gen = Gen {
        rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
        next_id: 0,
        next_list: 0,
        ids: Vec::new(),
    };
    let commands: Vec<(Timestamp, Command)> = (0..ops).map(|i| (i as u64, gen.command())).collect();

    let mut engine = Engine::new(config()).unwrap();
    let mut ledger = Ledger::default();
    let mut all_events = Vec::new();
    let split = ops / 2;
    let mut snapshot = None;
    let mut trailing_ids = Vec::new();
    let mut held_ids = Vec::new();
    for (i, (ts, cmd)) in commands.iter().enumerate() {
        if i == split {
            snapshot = Some(engine.snapshot());
        }
        let prev = engine.seq();
        let trailing: Vec<u64> = match cmd {
            Command::New(o) if o.trailing_delta != 0 => vec![o.id],
            _ => Vec::new(),
        };
        trailing_ids.extend(trailing);
        let events = engine.apply(*ts, cmd).to_vec();
        if let Err(e) = engine.check_invariants() {
            panic!("seed {seed} cmd {i} {cmd:?}: {e}");
        }
        ledger.record(&engine, cmd, &events, prev);
        for ev in &events {
            match ev.kind {
                EventKind::Trade { maker, .. } => {
                    cov.trades += 1;
                    if let Some(info) = engine.order(maker) {
                        if info.visible_qty != 0 && info.open_qty > info.visible_qty {
                            cov.iceberg_refills += 1;
                        }
                    }
                }
                EventKind::Triggered { id } => {
                    cov.triggered += 1;
                    cov.trailing_triggered += trailing_ids.contains(&id) as u64;
                }
                EventKind::Expired {
                    reason: ExpireReason::SelfTrade,
                    ..
                } => cov.self_trade += 1,
                EventKind::Expired {
                    reason: ExpireReason::FillOrKill,
                    ..
                } => cov.fok_expired += 1,
                EventKind::Amended { .. } => cov.amended += 1,
                EventKind::ListStatus {
                    status: ListStatus::AllDone,
                    ..
                } => cov.list_done += 1,
                EventKind::Canceled {
                    reason: CancelReason::OrderList,
                    ..
                } => cov.list_canceled_leg += 1,
                EventKind::Accepted { id, .. } if held_ids.contains(&id) => cov.held_released += 1,
                EventKind::Rejected { reason, .. } => match reason {
                    RejectReason::WouldTake => cov.would_take += 1,
                    RejectReason::WouldTriggerImmediately => cov.would_trigger += 1,
                    RejectReason::MaxNumOrders => cov.max_orders += 1,
                    RejectReason::TradingStatus => cov.status_refused += 1,
                    _ => {}
                },
                EventKind::AuctionUncross { .. } => cov.auction_uncross += 1,
                EventKind::ConfigUpdated => cov.config_updated += 1,
                _ => {}
            }
        }
        match cmd {
            Command::Oto { pending, .. } => held_ids.push(pending.id),
            Command::Otoco { above, below, .. } => held_ids.extend([above.id, below.id]),
            _ => {}
        }
        all_events.push(events);
    }

    // Restore mid-stream and continue: same events, same final state.
    let mut restored = Engine::restore(&snapshot.unwrap()).unwrap();
    for (i, (ts, cmd)) in commands.iter().enumerate().skip(split) {
        assert_eq!(
            restored.apply(*ts, cmd),
            all_events[i].as_slice(),
            "seed {seed} cmd {i}"
        );
    }
    assert_eq!(restored.state_hash(), engine.state_hash());

    // Journal and replay from scratch.
    let mut journal = JournalWriter::new(Vec::new());
    for (ts, cmd) in &commands {
        journal.append(*ts, cmd).unwrap();
    }
    let records = read_journal(&journal.into_inner()).unwrap().records;
    assert_eq!(records, commands);
    let mut replayed = Engine::new(config()).unwrap();
    replayed.replay(&records);
    assert_eq!(replayed.state_hash(), engine.state_hash());
    cov
}

#[test]
fn random_streams_keep_invariants_and_replay() {
    let mut total = Coverage::default();
    for seed in 1..=300 {
        let c = run_seed(seed, 400);
        total.trades += c.trades;
        total.triggered += c.triggered;
        total.trailing_triggered += c.trailing_triggered;
        total.self_trade += c.self_trade;
        total.fok_expired += c.fok_expired;
        total.amended += c.amended;
        total.list_done += c.list_done;
        total.list_canceled_leg += c.list_canceled_leg;
        total.held_released += c.held_released;
        total.iceberg_refills += c.iceberg_refills;
        total.would_take += c.would_take;
        total.would_trigger += c.would_trigger;
        total.max_orders += c.max_orders;
        total.auction_uncross += c.auction_uncross;
        total.status_refused += c.status_refused;
        total.config_updated += c.config_updated;
    }
    println!("{total:#?}");
    let counts = [
        total.trades,
        total.triggered,
        total.trailing_triggered,
        total.self_trade,
        total.fok_expired,
        total.amended,
        total.list_done,
        total.list_canceled_leg,
        total.held_released,
        total.iceberg_refills,
        total.would_take,
        total.would_trigger,
        total.max_orders,
        total.auction_uncross,
        total.status_refused,
        total.config_updated,
    ];
    assert!(
        counts.iter().all(|&n| n >= 20),
        "feature not exercised: {total:#?}"
    );
}

#[test]
fn long_random_stream() {
    run_seed(12345, 20_000);
}
