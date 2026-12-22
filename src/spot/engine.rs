//! The spot matching engine: a deterministic state machine over [`Command`]s.
//!
//! Given the same configuration and the same sequence of `(timestamp,
//! command)` inputs, the engine produces the same events and the same state,
//! which is what makes journal replay and hot standbys possible. It reads no
//! clock, uses no randomness and never iterates a hash map.

use std::cmp::Reverse;
use std::collections::{BTreeMap, VecDeque};

use super::book::{Book, Node, NIL};
use super::filters::SymbolConfig;
use super::types::*;
use super::FxMap;
use crate::types::{OrderId, Price, Quantity, Side};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Loc {
    Book(u32),
    Pending(u32),
    /// Waiting inside an OTO / OTOCO list for its working order to fill.
    Held(ListId),
}

/// A conditional order waiting for its trigger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pending {
    pub order: NewOrder,
    pub list: ListId,
    /// Arrival order, the time priority among orders with the same trigger.
    pub ord: u64,
    /// A trailing order is tracking `extreme` (0 until the first price).
    pub activated: bool,
    pub extreme: Price,
    /// Triggered and queued for submission within the current command.
    pub triggered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ListKind {
    Oco,
    Oto,
    Otoco,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OrderList {
    pub kind: ListKind,
    /// Orders of the list that are on the market.
    pub live: Vec<OrderId>,
    /// Orders placed once the working order fills.
    pub held: Vec<NewOrder>,
    pub working: Option<OrderId>,
    /// The live orders cancel each other.
    pub oco: bool,
    /// The OCO has already cancelled the other legs.
    pub fired: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LegEvent {
    /// First trade of a resting order that is not complete yet.
    Executed,
    Triggered,
    Filled,
    /// Cancelled or expired.
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum OrderState {
    Resting,
    Pending,
    Held,
}

/// A snapshot of one open order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OrderInfo {
    pub id: OrderId,
    pub account: AccountId,
    pub side: Side,
    pub state: OrderState,
    pub price: Price,
    pub stop_price: Price,
    pub orig_qty: Quantity,
    pub executed_qty: Quantity,
    pub open_qty: Quantity,
    /// Displayed part of `open_qty`; 0 unless resting.
    pub visible_qty: Quantity,
    pub list: ListId,
    pub client_order_id: u64,
    pub user_data: u64,
}

/// Aggregated price levels of both sides as of event `seq`: apply the
/// `Depth` events with a greater `seq` on top of it to stay current.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BookSnapshot {
    pub seq: Seq,
    pub status: TradingStatus,
    pub last_price: Option<Price>,
    /// Best first: (price, displayed qty, orders).
    pub bids: Vec<(Price, u128, u32)>,
    pub asks: Vec<(Price, u128, u32)>,
}

struct Taker {
    id: OrderId,
    account: AccountId,
    side: Side,
    limit: Option<Price>,
    remaining: Quantity,
    /// Remaining quote amount times `qty_scale`, for quote-sized market orders.
    quote: Option<u128>,
    stp: StpMode,
    executed: Quantity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MatchEnd {
    Done,
    NoLiquidity,
    QuoteSpent,
    SelfTrade,
}

#[inline]
fn opposite(side: Side) -> Side {
    match side {
        Side::Buy => Side::Sell,
        Side::Sell => Side::Buy,
    }
}

/// Can a taker on `side` with limit `limit` trade at `maker_price`?
#[inline]
fn crosses(side: Side, limit: Price, maker_price: Price) -> bool {
    match side {
        Side::Buy => maker_price <= limit,
        Side::Sell => maker_price >= limit,
    }
}

pub struct Engine {
    pub(super) config: SymbolConfig,
    pub(super) book: Book,
    pub(super) pending: Vec<Option<Pending>>,
    pending_free: Vec<u32>,
    rise: BTreeMap<(Price, u64), u32>,
    fall: BTreeMap<(Price, u64), u32>,
    trailing: BTreeMap<u64, u32>,
    pub(super) lists: BTreeMap<ListId, OrderList>,
    pub(super) status: TradingStatus,
    index: FxMap<OrderId, Loc>,
    open_orders: FxMap<AccountId, u32>,
    pub(super) last_price: Option<Price>,
    pub(super) seq: Seq,
    pub(super) trade_id: TradeId,
    pub(super) next_ord: u64,
    ts: Timestamp,
    events: Vec<Event>,
    path: Vec<Price>,
    triggered: VecDeque<OrderId>,
    list_work: VecDeque<(ListId, OrderId, LegEvent)>,
}

impl Engine {
    pub fn new(config: SymbolConfig) -> Result<Self, &'static str> {
        config.check()?;
        Ok(Self {
            book: Book::new(config.emit_depth),
            config,
            pending: Vec::new(),
            pending_free: Vec::new(),
            rise: BTreeMap::new(),
            fall: BTreeMap::new(),
            trailing: BTreeMap::new(),
            lists: BTreeMap::new(),
            status: TradingStatus::Normal,
            index: FxMap::default(),
            open_orders: FxMap::default(),
            last_price: None,
            seq: 0,
            trade_id: 0,
            next_ord: 0,
            ts: 0,
            events: Vec::with_capacity(32),
            path: Vec::new(),
            triggered: VecDeque::new(),
            list_work: VecDeque::new(),
        })
    }

    pub fn config(&self) -> &SymbolConfig {
        &self.config
    }

    pub fn last_price(&self) -> Option<Price> {
        self.last_price
    }

    pub fn status(&self) -> TradingStatus {
        self.status
    }

    /// Sequence number of the last event emitted.
    pub fn seq(&self) -> Seq {
        self.seq
    }

    pub fn best_bid(&self) -> Option<Price> {
        self.book.best(Side::Buy).map(|(p, _)| p)
    }

    pub fn best_ask(&self) -> Option<Price> {
        self.book.best(Side::Sell).map(|(p, _)| p)
    }

    /// Up to `levels` price levels of a side, best first: (price, displayed qty, orders).
    pub fn depth(&self, side: Side, levels: usize) -> Vec<(Price, u128, u32)> {
        self.book.depth(side).take(levels).collect()
    }

    /// Up to `levels` levels per side, consistent with event `seq`.
    pub fn book_snapshot(&self, levels: usize) -> BookSnapshot {
        BookSnapshot {
            seq: self.seq,
            status: self.status,
            last_price: self.last_price,
            bids: self.depth(Side::Buy, levels),
            asks: self.depth(Side::Sell, levels),
        }
    }

    /// The price and quantity at which the book would uncross now:
    /// maximum executable quantity, then minimum imbalance, then the price
    /// closest to the last trade price, then the lowest price. `None` if
    /// the book is not crossed.
    pub fn auction_price(&self) -> Option<(Price, u128)> {
        let (bid, ask) = (self.best_bid()?, self.best_ask()?);
        if bid < ask {
            return None;
        }
        let bids = self.book.open_by_level(Side::Buy);
        let asks = self.book.open_by_level(Side::Sell);
        let mut prices: Vec<Price> = bids
            .iter()
            .chain(&asks)
            .map(|(p, _)| *p)
            .filter(|p| (ask..=bid).contains(p))
            .collect();
        prices.sort_unstable();
        prices.dedup();
        let mut best: Option<(Price, u128, u128, u64)> = None;
        for p in prices {
            let buy: u128 = bids.iter().filter(|(q, _)| *q >= p).map(|(_, v)| v).sum();
            let sell: u128 = asks.iter().filter(|(q, _)| *q <= p).map(|(_, v)| v).sum();
            let (exec, imbalance) = (buy.min(sell), buy.abs_diff(sell));
            let distance = self.last_price.map_or(0, |last| last.abs_diff(p));
            let better = best.is_none_or(|(_, e, i, d)| {
                (exec, Reverse(imbalance), Reverse(distance)) > (e, Reverse(i), Reverse(d))
            });
            if better {
                best = Some((p, exec, imbalance, distance));
            }
        }
        best.filter(|b| b.1 > 0).map(|(p, exec, ..)| (p, exec))
    }

    /// Number of open orders: resting, conditional and held.
    pub fn open_order_count(&self) -> usize {
        self.index.len()
    }

    /// Resting and conditional orders of an account, as counted by `max_num_orders`.
    pub fn open_orders_of(&self, account: AccountId) -> u32 {
        self.open_orders.get(&account).copied().unwrap_or(0)
    }

    pub fn order(&self, id: OrderId) -> Option<OrderInfo> {
        Some(match *self.index.get(&id)? {
            Loc::Book(slot) => {
                let n = self.book.node(slot);
                OrderInfo {
                    id,
                    account: n.account,
                    side: n.side,
                    state: OrderState::Resting,
                    price: n.price,
                    stop_price: 0,
                    orig_qty: n.orig_qty,
                    executed_qty: n.executed,
                    open_qty: n.open(),
                    visible_qty: n.visible,
                    list: n.list,
                    client_order_id: n.client_order_id,
                    user_data: n.user_data,
                }
            }
            Loc::Pending(slot) => {
                let p = self.pending[slot as usize].as_ref()?;
                pending_info(&p.order, OrderState::Pending, p.list)
            }
            Loc::Held(list_id) => {
                let o = self.lists.get(&list_id)?.held.iter().find(|o| o.id == id)?;
                pending_info(o, OrderState::Held, list_id)
            }
        })
    }

    /// Apply one command and return the events it produced.
    pub fn apply(&mut self, ts: Timestamp, cmd: &Command) -> &[Event] {
        self.events.clear();
        self.ts = ts;
        let allowed = match self.status {
            TradingStatus::Halted => false,
            TradingStatus::CancelOnly => {
                matches!(cmd, Command::Cancel { .. } | Command::CancelAll { .. })
            }
            TradingStatus::Normal | TradingStatus::Auction => true,
        };
        match cmd {
            Command::SetStatus(status) => self.cmd_set_status(*status),
            Command::UpdateConfig(config) => self.cmd_update_config(config),
            _ if !allowed => self.refuse(cmd),
            Command::New(o) => self.cmd_new(o),
            Command::Cancel { id } => {
                if !self.cancel_order(*id, CancelReason::User) {
                    self.emit(EventKind::CancelRejected {
                        id: *id,
                        reason: RejectReason::UnknownOrder,
                    });
                }
            }
            Command::CancelAll { account } => self.cmd_cancel_all(*account),
            Command::Amend { id, new_qty } => self.cmd_amend(*id, *new_qty),
            Command::CancelReplace {
                cancel_id,
                mode,
                order,
            } => self.cmd_cancel_replace(*cancel_id, *mode, order),
            Command::Oco {
                list_id,
                above,
                below,
            } => self.cmd_oco(*list_id, above, below),
            Command::Oto {
                list_id,
                working,
                pending,
            } => self.cmd_oto(*list_id, working, &[*pending], ListKind::Oto),
            Command::Otoco {
                list_id,
                working,
                above,
                below,
            } => self.cmd_oto(*list_id, working, &[*above, *below], ListKind::Otoco),
        }
        self.drain();
        self.flush_depth();
        &self.events
    }

    /// Apply one command and pass each event to `sink`.
    pub fn apply_with(&mut self, ts: Timestamp, cmd: &Command, mut sink: impl FnMut(&Event)) {
        for event in self.apply(ts, cmd) {
            sink(event);
        }
    }

    /// Apply commands in order, passing every event to `sink`.
    pub fn apply_batch<'a>(
        &mut self,
        cmds: impl IntoIterator<Item = &'a (Timestamp, Command)>,
        mut sink: impl FnMut(&Event),
    ) {
        for (ts, cmd) in cmds {
            self.apply_with(*ts, cmd, &mut sink);
        }
    }

    // ----- commands -----

    /// Reject a command the trading status does not allow.
    fn refuse(&mut self, cmd: &Command) {
        let reason = RejectReason::TradingStatus;
        match cmd {
            Command::New(o) => self.emit(EventKind::Rejected { id: o.id, reason }),
            Command::Cancel { id } => self.emit(EventKind::CancelRejected { id: *id, reason }),
            Command::Amend { id, .. } => self.emit(EventKind::AmendRejected { id: *id, reason }),
            Command::CancelReplace {
                cancel_id, order, ..
            } => {
                self.emit(EventKind::CancelRejected {
                    id: *cancel_id,
                    reason,
                });
                self.emit(EventKind::Rejected {
                    id: order.id,
                    reason,
                });
            }
            Command::Oco {
                list_id,
                above,
                below,
            } => self.reject_list(*list_id, &[above.id, below.id], reason),
            Command::Oto {
                list_id,
                working,
                pending,
            } => self.reject_list(*list_id, &[working.id, pending.id], reason),
            Command::Otoco {
                list_id,
                working,
                above,
                below,
            } => self.reject_list(*list_id, &[working.id, above.id, below.id], reason),
            Command::CancelAll { .. } | Command::SetStatus(_) | Command::UpdateConfig(_) => {
                self.emit(EventKind::ControlRejected { reason })
            }
        }
    }

    fn cmd_set_status(&mut self, status: TradingStatus) {
        self.status = status;
        self.emit(EventKind::StatusChanged { status });
        if status == TradingStatus::Normal {
            self.uncross();
        }
    }

    fn cmd_update_config(&mut self, config: &SymbolConfig) {
        if config.check().is_err() || config.qty_scale != self.config.qty_scale {
            self.emit(EventKind::ControlRejected {
                reason: RejectReason::InvalidConfig,
            });
            return;
        }
        self.config = config.clone();
        self.book.track_dirty = config.emit_depth;
        self.emit(EventKind::ConfigUpdated);
    }

    fn cmd_new(&mut self, o: &NewOrder) {
        let checked = self
            .check_capacity(o.account, 1)
            .and_then(|_| self.check_new(o));
        match checked {
            Ok(()) => self.place(o, 0),
            Err(reason) => self.emit(EventKind::Rejected { id: o.id, reason }),
        }
    }

    fn cmd_cancel_all(&mut self, account: Option<AccountId>) {
        let selected = |a: AccountId| account.is_none_or(|x| x == a);
        let mut ids = Vec::new();
        for side in [Side::Buy, Side::Sell] {
            for slot in self.book.side_slots(side) {
                let n = self.book.node(slot);
                if selected(n.account) {
                    ids.push(n.id);
                }
            }
        }
        let mut pending: Vec<(u64, OrderId)> = self
            .pending
            .iter()
            .flatten()
            .filter(|p| selected(p.order.account))
            .map(|p| (p.ord, p.order.id))
            .collect();
        pending.sort_unstable();
        ids.extend(pending.into_iter().map(|(_, id)| id));
        for list in self.lists.values() {
            ids.extend(
                list.held
                    .iter()
                    .filter(|o| selected(o.account))
                    .map(|o| o.id),
            );
        }
        for id in ids {
            self.cancel_order(id, CancelReason::CancelAll);
        }
    }

    fn cmd_amend(&mut self, id: OrderId, new_qty: Quantity) {
        let result = match self.index.get(&id).copied() {
            None => Err(RejectReason::UnknownOrder),
            Some(Loc::Held(_)) => Err(RejectReason::NotAmendable),
            Some(Loc::Book(slot)) => {
                let n = *self.book.node(slot);
                if new_qty >= n.orig_qty
                    || new_qty <= n.executed
                    || !self.config.valid_lot(new_qty, false)
                {
                    Err(RejectReason::InvalidAmendQty)
                } else {
                    let open = new_qty - n.executed;
                    self.book.reduce(slot, new_qty, open);
                    Ok(open)
                }
            }
            Some(Loc::Pending(slot)) => {
                let market = self.pending[slot as usize]
                    .as_ref()
                    .map(|p| p.order.order_type.triggered() == OrderType::Market)
                    .unwrap_or(false);
                let valid_lot = self.config.valid_lot(new_qty, market);
                let p = self.pending[slot as usize].as_mut().expect("pending order");
                if new_qty >= p.order.qty
                    || !valid_lot
                    || (p.order.iceberg_qty != 0 && p.order.iceberg_qty >= new_qty)
                {
                    Err(RejectReason::InvalidAmendQty)
                } else {
                    p.order.qty = new_qty;
                    Ok(new_qty)
                }
            }
        };
        match result {
            Ok(open_qty) => self.emit(EventKind::Amended {
                id,
                new_qty,
                open_qty,
            }),
            Err(reason) => self.emit(EventKind::AmendRejected { id, reason }),
        }
    }

    fn cmd_cancel_replace(&mut self, cancel_id: OrderId, mode: CancelReplaceMode, o: &NewOrder) {
        if mode == CancelReplaceMode::StopOnFailure {
            let pre = self
                .check_status(o)
                .and_then(|_| self.config.validate(o, self.last_price))
                .and_then(|_| {
                    if o.id != cancel_id && self.index.contains_key(&o.id) {
                        Err(RejectReason::DuplicateId)
                    } else {
                        Ok(())
                    }
                });
            if let Err(reason) = pre {
                self.emit(EventKind::Rejected { id: o.id, reason });
                return;
            }
        }
        if !self.cancel_order(cancel_id, CancelReason::CancelReplace) {
            self.emit(EventKind::CancelRejected {
                id: cancel_id,
                reason: RejectReason::UnknownOrder,
            });
            if mode == CancelReplaceMode::StopOnFailure {
                self.emit(EventKind::Rejected {
                    id: o.id,
                    reason: RejectReason::CancelFailed,
                });
                return;
            }
        }
        self.drain();
        self.cmd_new(o);
    }

    fn cmd_oco(&mut self, list_id: ListId, above: &NewOrder, below: &NewOrder) {
        let checked = self
            .check_list_id(list_id)
            .and_then(|_| check_oco_pair(above, below))
            .and_then(|_| self.check_capacity(above.account, 2))
            .and_then(|_| self.check_new(above))
            .and_then(|_| self.check_new(below));
        if let Err(reason) = checked {
            self.reject_list(list_id, &[above.id, below.id], reason);
            return;
        }
        self.emit(EventKind::ListStatus {
            list_id,
            status: ListStatus::ExecStarted,
        });
        self.lists.insert(
            list_id,
            OrderList {
                kind: ListKind::Oco,
                live: vec![above.id, below.id],
                held: Vec::new(),
                working: None,
                oco: true,
                fired: false,
            },
        );
        self.place(above, list_id);
        self.place(below, list_id);
    }

    fn cmd_oto(&mut self, list_id: ListId, working: &NewOrder, held: &[NewOrder], kind: ListKind) {
        let mut ids = vec![working.id];
        ids.extend(held.iter().map(|o| o.id));
        let checked = self
            .check_list_id(list_id)
            .and_then(|_| {
                let working_ok =
                    matches!(working.order_type, OrderType::Limit | OrderType::LimitMaker);
                let mut sorted = ids.clone();
                sorted.sort_unstable();
                sorted.dedup();
                if working_ok && sorted.len() == ids.len() {
                    Ok(())
                } else {
                    Err(RejectReason::InvalidOrderList)
                }
            })
            .and_then(|_| match held {
                [above, below] => check_oco_pair(above, below),
                _ => Ok(()),
            })
            .and_then(|_| self.check_capacity(working.account, 1))
            .and_then(|_| self.check_new(working))
            .and_then(|_| {
                held.iter().try_for_each(|o| {
                    if self.index.contains_key(&o.id) {
                        return Err(RejectReason::DuplicateId);
                    }
                    self.config.validate(o, self.last_price)
                })
            });
        if let Err(reason) = checked {
            self.reject_list(list_id, &ids, reason);
            return;
        }
        self.emit(EventKind::ListStatus {
            list_id,
            status: ListStatus::ExecStarted,
        });
        for o in held {
            self.index.insert(o.id, Loc::Held(list_id));
        }
        self.lists.insert(
            list_id,
            OrderList {
                kind,
                live: vec![working.id],
                held: held.to_vec(),
                working: Some(working.id),
                oco: false,
                fired: false,
            },
        );
        self.place(working, list_id);
    }

    // ----- validation -----

    fn check_capacity(&self, account: AccountId, n: u32) -> Result<(), RejectReason> {
        let max = self.config.max_num_orders;
        if max != 0 && self.open_orders_of(account) + n > max {
            return Err(RejectReason::MaxNumOrders);
        }
        Ok(())
    }

    fn check_list_id(&self, list_id: ListId) -> Result<(), RejectReason> {
        if list_id == 0 {
            Err(RejectReason::InvalidOrderList)
        } else if self.lists.contains_key(&list_id) {
            Err(RejectReason::DuplicateListId)
        } else {
            Ok(())
        }
    }

    /// Everything that can reject a new order, without changing state.
    fn check_new(&self, o: &NewOrder) -> Result<(), RejectReason> {
        if self.index.contains_key(&o.id) {
            return Err(RejectReason::DuplicateId);
        }
        self.check_status(o)?;
        self.config.validate(o, self.last_price)?;
        if o.order_type == OrderType::LimitMaker {
            if let Some((best, _)) = self.book.best(opposite(o.side)) {
                if crosses(o.side, o.price, best) {
                    return Err(RejectReason::WouldTake);
                }
            }
        }
        if o.order_type.is_conditional()
            && o.trailing_delta == 0
            && self.condition_met(o, o.stop_price)
        {
            return Err(RejectReason::WouldTriggerImmediately);
        }
        Ok(())
    }

    /// During an auction only GTC limit orders are accepted.
    fn check_status(&self, o: &NewOrder) -> Result<(), RejectReason> {
        if self.status == TradingStatus::Auction
            && (o.order_type != OrderType::Limit || o.tif != TimeInForce::Gtc)
        {
            return Err(RejectReason::TradingStatus);
        }
        Ok(())
    }

    fn condition_met(&self, o: &NewOrder, price: Price) -> bool {
        match self.last_price {
            Some(last) if o.triggers_on_rise() => last >= price,
            Some(last) => last <= price,
            None => false,
        }
    }

    fn reject_list(&mut self, list_id: ListId, ids: &[OrderId], reason: RejectReason) {
        for &id in ids {
            self.emit(EventKind::Rejected { id, reason });
        }
        self.emit(EventKind::ListStatus {
            list_id,
            status: ListStatus::Rejected,
        });
    }

    // ----- order lifecycle -----

    /// Place a validated order.
    fn place(&mut self, o: &NewOrder, list: ListId) {
        self.emit(EventKind::Accepted {
            id: o.id,
            account: o.account,
            side: o.side,
            order_type: o.order_type,
            price: o.price,
            qty: o.qty,
            quote_qty: o.quote_qty,
            stop_price: o.stop_price,
            client_order_id: o.client_order_id,
            user_data: o.user_data,
        });
        if o.order_type.is_conditional() {
            self.add_pending(o, list);
        } else {
            self.submit(o, o.order_type, list);
        }
    }

    /// Match an order of type `ty` (Limit, LimitMaker or Market) and rest,
    /// expire or complete it.
    fn submit(&mut self, o: &NewOrder, ty: OrderType, list: ListId) {
        if self.status == TradingStatus::Auction {
            self.rest(o, 0, o.qty, list);
            return;
        }
        let quote = (ty == OrderType::Market && o.quote_qty != 0)
            .then(|| o.quote_qty as u128 * self.config.qty_scale as u128);
        let mut taker = Taker {
            id: o.id,
            account: o.account,
            side: o.side,
            limit: (ty != OrderType::Market).then_some(o.price),
            remaining: if quote.is_some() {
                Quantity::MAX
            } else {
                o.qty
            },
            quote,
            stp: o.stp,
            executed: 0,
        };
        let fok = ty == OrderType::Limit && o.tif == TimeInForce::Fok;
        if fok && !self.fok_fillable(&taker) {
            self.expire(o.id, o.qty, ExpireReason::FillOrKill, list);
            return;
        }

        let end = self.match_taker(&mut taker);

        if quote.is_some() {
            if end == MatchEnd::QuoteSpent && taker.executed > 0 {
                self.complete(o.id, list);
            } else {
                let reason = if end == MatchEnd::SelfTrade {
                    ExpireReason::SelfTrade
                } else {
                    ExpireReason::Market
                };
                self.expire(o.id, 0, reason, list);
            }
            return;
        }

        let open = taker.remaining;
        if open == 0 {
            self.complete(o.id, list);
        } else if end == MatchEnd::SelfTrade {
            self.expire(o.id, open, ExpireReason::SelfTrade, list);
        } else if ty == OrderType::Market {
            self.expire(o.id, open, ExpireReason::Market, list);
        } else if o.tif == TimeInForce::Ioc {
            self.expire(o.id, open, ExpireReason::ImmediateOrCancel, list);
        } else if fok {
            self.expire(o.id, open, ExpireReason::FillOrKill, list);
        } else {
            self.rest(o, taker.executed, open, list);
            if taker.executed > 0 {
                self.leg(list, o.id, LegEvent::Executed);
            }
        }
    }

    fn complete(&mut self, id: OrderId, list: ListId) {
        self.emit(EventKind::Filled { id });
        self.leg(list, id, LegEvent::Filled);
    }

    fn expire(&mut self, id: OrderId, open_qty: Quantity, reason: ExpireReason, list: ListId) {
        self.emit(EventKind::Expired {
            id,
            open_qty,
            reason,
        });
        self.leg(list, id, LegEvent::Ended);
    }

    fn rest(&mut self, o: &NewOrder, executed: Quantity, open: Quantity, list: ListId) {
        let (visible, hidden) = if o.iceberg_qty != 0 {
            let slice = o.iceberg_qty.min(open);
            (slice, open - slice)
        } else {
            (open, 0)
        };
        let slot = self.book.insert(
            Node::new(
                o.id,
                o.account,
                o.side,
                o.price,
                visible,
                hidden,
                o.iceberg_qty,
                o.qty,
                executed,
                o.stp,
                list,
            )
            .with_refs(o.client_order_id, o.user_data),
        );
        self.index.insert(o.id, Loc::Book(slot));
        self.inc_open(o.account);
    }

    fn match_taker(&mut self, t: &mut Taker) -> MatchEnd {
        let contra = opposite(t.side);
        while t.remaining > 0 {
            let Some((price, slot)) = self.book.best(contra) else {
                return MatchEnd::NoLiquidity;
            };
            if let Some(limit) = t.limit {
                if !crosses(t.side, limit, price) {
                    return MatchEnd::NoLiquidity;
                }
            }
            let maker = *self.book.node(slot);
            if maker.account == t.account {
                match t.stp {
                    StpMode::None => {}
                    StpMode::ExpireTaker => return MatchEnd::SelfTrade,
                    StpMode::ExpireMaker => {
                        self.expire_maker(slot);
                        continue;
                    }
                    StpMode::ExpireBoth => {
                        self.expire_maker(slot);
                        return MatchEnd::SelfTrade;
                    }
                }
            }
            let mut qty = maker.visible.min(t.remaining);
            if let Some(quote) = t.quote {
                let step = self.config.market_step_size as u128;
                let affordable = quote / price as u128 / step * step;
                qty = qty.min(affordable.min(Quantity::MAX as u128) as Quantity);
                if qty == 0 {
                    return MatchEnd::QuoteSpent;
                }
                t.quote = Some(quote - price as u128 * qty as u128);
            }
            self.trade(t, slot, &maker, price, qty);
        }
        MatchEnd::Done
    }

    fn trade(&mut self, t: &mut Taker, slot: u32, maker: &Node, price: Price, qty: Quantity) {
        self.trade_id += 1;
        t.remaining -= qty;
        t.executed += qty;
        self.book.fill(slot, qty);
        self.last_price = Some(price);
        self.path.push(price);
        self.emit(EventKind::Trade {
            trade_id: self.trade_id,
            price,
            qty,
            taker_side: t.side,
            taker: t.id,
            maker: maker.id,
            taker_account: t.account,
            maker_account: maker.account,
            notional: price as u128 * qty as u128,
            taker_open: if t.quote.is_some() { 0 } else { t.remaining },
            maker_open: self.book.node(slot).open(),
        });
        self.settle(slot, qty);
    }

    /// After a resting order traded `qty`: complete it, or refresh its
    /// iceberg slice and report its first execution to its list.
    fn settle(&mut self, slot: u32, qty: Quantity) {
        let node = *self.book.node(slot);
        let first_fill = node.executed == qty;
        if node.visible == 0 && node.hidden == 0 {
            self.book.remove(slot);
            self.index.remove(&node.id);
            self.dec_open(node.account);
            self.complete(node.id, node.list);
        } else {
            if node.visible == 0 {
                self.book.refresh(slot);
            }
            if first_fill {
                self.leg(node.list, node.id, LegEvent::Executed);
            }
        }
    }

    // ----- call auction -----

    /// Match the crossed part of the book at single prices until it no
    /// longer crosses.
    fn uncross(&mut self) {
        while let Some((price, _)) = self.auction_price() {
            if !self.uncross_at(price) {
                break;
            }
        }
    }

    /// Match bids at or above `price` against asks at or below it, in
    /// priority order. When both orders of a pair belong to one account
    /// and either asks for self-trade prevention, the sell order expires.
    fn uncross_at(&mut self, price: Price) -> bool {
        let mut executed: u128 = 0;
        let mut changed = false;
        while let (Some((bid_price, bid)), Some((ask_price, ask))) =
            (self.book.best(Side::Buy), self.book.best(Side::Sell))
        {
            if bid_price < price || ask_price > price {
                break;
            }
            changed = true;
            let (b, a) = (*self.book.node(bid), *self.book.node(ask));
            if b.account == a.account && (b.stp != StpMode::None || a.stp != StpMode::None) {
                self.expire_maker(ask);
                continue;
            }
            let qty = b.visible.min(a.visible);
            self.trade_id += 1;
            self.book.fill(bid, qty);
            self.book.fill(ask, qty);
            self.last_price = Some(price);
            self.path.push(price);
            self.emit(EventKind::Trade {
                trade_id: self.trade_id,
                price,
                qty,
                taker_side: Side::Buy,
                taker: b.id,
                maker: a.id,
                taker_account: b.account,
                maker_account: a.account,
                notional: price as u128 * qty as u128,
                taker_open: self.book.node(bid).open(),
                maker_open: self.book.node(ask).open(),
            });
            self.settle(bid, qty);
            self.settle(ask, qty);
            executed += qty as u128;
        }
        if executed > 0 {
            self.emit(EventKind::AuctionUncross {
                price,
                qty: executed,
            });
        }
        changed
    }

    fn expire_maker(&mut self, slot: u32) {
        let node = self.book.remove(slot);
        self.index.remove(&node.id);
        self.dec_open(node.account);
        self.expire(node.id, node.open(), ExpireReason::SelfTrade, node.list);
    }

    /// Whether a fill-or-kill order can be filled completely, taking
    /// self-trade prevention and iceberg reserves into account.
    fn fok_fillable(&self, t: &Taker) -> bool {
        let need = t.remaining as u128;
        let (side, limit) = (t.side, t.limit.unwrap_or(0));
        let mut have: u128 = 0;
        for level in self
            .book
            .crossing_levels(opposite(side), move |p| crosses(side, limit, p))
        {
            let mut hidden: u128 = 0;
            let mut slot = level.head;
            while slot != NIL {
                let n = self.book.node(slot);
                slot = self.book.next(slot);
                if n.account == t.account && t.stp != StpMode::None {
                    if t.stp == StpMode::ExpireMaker {
                        continue;
                    }
                    return have >= need;
                }
                have += n.visible as u128;
                hidden += n.hidden as u128;
                if have >= need {
                    return true;
                }
            }
            // Reserves refill behind the level's other orders.
            have += hidden;
            if have >= need {
                return true;
            }
        }
        false
    }

    /// Remove an open order. Returns false if there is none with this id.
    fn cancel_order(&mut self, id: OrderId, reason: CancelReason) -> bool {
        match self.index.get(&id).copied() {
            None => false,
            Some(Loc::Book(slot)) => {
                let n = self.book.remove(slot);
                self.index.remove(&id);
                self.dec_open(n.account);
                self.emit(EventKind::Canceled {
                    id,
                    open_qty: n.open(),
                    reason,
                });
                self.leg(n.list, id, LegEvent::Ended);
                true
            }
            Some(Loc::Pending(slot)) => {
                self.disarm(slot);
                let p = self.take_pending(slot);
                self.emit(EventKind::Canceled {
                    id,
                    open_qty: p.order.qty,
                    reason,
                });
                self.leg(p.list, id, LegEvent::Ended);
                true
            }
            Some(Loc::Held(list_id)) => {
                self.cancel_held(list_id, id, reason);
                true
            }
        }
    }

    /// Cancelling an order still held by its list cancels the whole list.
    fn cancel_held(&mut self, list_id: ListId, id: OrderId, reason: CancelReason) {
        let Some(list) = self.lists.get_mut(&list_id) else {
            return;
        };
        let held = std::mem::take(&mut list.held);
        let working = list.working;
        for o in held {
            self.index.remove(&o.id);
            self.emit(EventKind::Canceled {
                id: o.id,
                open_qty: o.qty,
                reason: if o.id == id {
                    reason
                } else {
                    CancelReason::OrderList
                },
            });
        }
        match working {
            Some(w) => {
                self.cancel_order(w, CancelReason::OrderList);
            }
            None => self.finish_list(list_id),
        }
    }

    // ----- conditional orders -----

    fn add_pending(&mut self, o: &NewOrder, list: ListId) {
        let ord = self.next_ord;
        self.next_ord += 1;
        let mut p = Pending {
            order: *o,
            list,
            ord,
            activated: false,
            extreme: 0,
            triggered: false,
        };
        if o.trailing_delta != 0 && (o.stop_price == 0 || self.condition_met(o, o.stop_price)) {
            p.activated = true;
            p.extreme = self.last_price.unwrap_or(0);
        }
        let slot = self.insert_pending(p);
        self.index.insert(o.id, Loc::Pending(slot));
        self.inc_open(o.account);
    }

    pub(super) fn insert_pending(&mut self, p: Pending) -> u32 {
        let slot = match self.pending_free.pop() {
            Some(slot) => {
                self.pending[slot as usize] = Some(p);
                slot
            }
            None => {
                self.pending.push(Some(p));
                (self.pending.len() - 1) as u32
            }
        };
        if p.activated {
            self.trailing.insert(p.ord, slot);
        } else if p.order.triggers_on_rise() {
            self.rise.insert((p.order.stop_price, p.ord), slot);
        } else {
            self.fall.insert((p.order.stop_price, p.ord), slot);
        }
        slot
    }

    fn disarm(&mut self, slot: u32) {
        let p = self.pending[slot as usize].expect("pending order");
        if p.triggered {
            return;
        }
        if p.activated {
            self.trailing.remove(&p.ord);
        } else if p.order.triggers_on_rise() {
            self.rise.remove(&(p.order.stop_price, p.ord));
        } else {
            self.fall.remove(&(p.order.stop_price, p.ord));
        }
    }

    fn take_pending(&mut self, slot: u32) -> Pending {
        let p = self.pending[slot as usize].take().expect("pending order");
        self.pending_free.push(slot);
        self.index.remove(&p.order.id);
        self.dec_open(p.order.account);
        p
    }

    /// Run the triggers over the trade prices of the command so far.
    fn eval_triggers(&mut self) {
        let path = std::mem::take(&mut self.path);
        for &price in &path {
            while let Some(entry) = self.rise.first_entry() {
                if entry.key().0 > price {
                    break;
                }
                let slot = entry.remove();
                self.reached(slot, price);
            }
            while let Some(entry) = self.fall.last_entry() {
                if entry.key().0 < price {
                    break;
                }
                let slot = entry.remove();
                self.reached(slot, price);
            }
            if self.trailing.is_empty() {
                continue;
            }
            let mut hits = Vec::new();
            for (&ord, &slot) in &self.trailing {
                let p = self.pending[slot as usize].as_mut().expect("pending order");
                if trail(p, price) {
                    hits.push((ord, slot));
                }
            }
            for (ord, slot) in hits {
                self.trailing.remove(&ord);
                self.mark_triggered(slot);
            }
        }
        self.path = path;
        self.path.clear();
    }

    /// The stop price of a disarmed order was reached at `price`.
    fn reached(&mut self, slot: u32, price: Price) {
        let p = self.pending[slot as usize].as_mut().expect("pending order");
        if p.order.trailing_delta != 0 && !p.activated {
            p.activated = true;
            p.extreme = price;
            let ord = p.ord;
            self.trailing.insert(ord, slot);
        } else {
            self.mark_triggered(slot);
        }
    }

    fn mark_triggered(&mut self, slot: u32) {
        let p = self.pending[slot as usize].as_mut().expect("pending order");
        p.triggered = true;
        let id = p.order.id;
        self.triggered.push_back(id);
    }

    fn fire(&mut self, id: OrderId) {
        let Some(Loc::Pending(slot)) = self.index.get(&id).copied() else {
            return;
        };
        let p = self.take_pending(slot);
        self.emit(EventKind::Triggered { id });
        if p.list != 0 {
            self.on_leg(p.list, id, LegEvent::Triggered);
        }
        self.submit(&p.order, p.order.order_type.triggered(), p.list);
    }

    // ----- order lists -----

    #[inline]
    fn leg(&mut self, list: ListId, id: OrderId, event: LegEvent) {
        if list != 0 {
            self.list_work.push_back((list, id, event));
        }
    }

    fn on_leg(&mut self, list_id: ListId, id: OrderId, event: LegEvent) {
        let Some(list) = self.lists.get_mut(&list_id) else {
            return;
        };
        if matches!(event, LegEvent::Filled | LegEvent::Ended) {
            list.live.retain(|x| *x != id);
        }
        let mut cancel = Vec::new();
        let mut release = false;
        let mut drop_held = Vec::new();
        if list.working == Some(id) {
            match event {
                LegEvent::Filled => {
                    list.working = None;
                    release = true;
                }
                LegEvent::Ended => {
                    list.working = None;
                    drop_held = std::mem::take(&mut list.held);
                }
                _ => {}
            }
        } else if list.oco && !list.fired {
            list.fired = true;
            cancel = list.live.iter().copied().filter(|x| *x != id).collect();
        }
        for other in cancel {
            self.cancel_order(other, CancelReason::OrderList);
        }
        for o in drop_held {
            self.index.remove(&o.id);
            self.emit(EventKind::Canceled {
                id: o.id,
                open_qty: o.qty,
                reason: CancelReason::OrderList,
            });
        }
        if release {
            self.release(list_id);
        }
        self.finish_list(list_id);
    }

    /// The working order filled: place the held orders.
    fn release(&mut self, list_id: ListId) {
        let Some(list) = self.lists.get_mut(&list_id) else {
            return;
        };
        let held = std::mem::take(&mut list.held);
        for o in &held {
            self.index.remove(&o.id);
        }
        let mut checked = Ok(());
        for o in &held {
            checked = checked.and_then(|_| self.check_new(o));
        }
        if let Err(reason) = checked {
            for o in &held {
                self.emit(EventKind::Rejected { id: o.id, reason });
            }
            return;
        }
        let list = self.lists.get_mut(&list_id).expect("order list");
        list.oco = list.kind == ListKind::Otoco;
        list.live.extend(held.iter().map(|o| o.id));
        for o in &held {
            self.place(o, list_id);
        }
    }

    fn finish_list(&mut self, list_id: ListId) {
        let done = self
            .lists
            .get(&list_id)
            .is_some_and(|l| l.live.is_empty() && l.held.is_empty() && l.working.is_none());
        if done {
            self.lists.remove(&list_id);
            self.emit(EventKind::ListStatus {
                list_id,
                status: ListStatus::AllDone,
            });
        }
    }

    // ----- bookkeeping -----

    /// Settle everything the command set in motion: order-list reactions
    /// first, then stop triggers, one triggered order at a time.
    pub(super) fn drain(&mut self) {
        loop {
            if let Some((list, id, event)) = self.list_work.pop_front() {
                self.on_leg(list, id, event);
            } else if !self.path.is_empty() {
                self.eval_triggers();
            } else if let Some(id) = self.triggered.pop_front() {
                self.fire(id);
            } else {
                break;
            }
        }
    }

    fn flush_depth(&mut self) {
        if self.book.dirty.is_empty() {
            return;
        }
        let mut dirty = std::mem::take(&mut self.book.dirty);
        dirty.sort_unstable();
        dirty.dedup();
        for &(key, price) in &dirty {
            let side = if key == 0 { Side::Buy } else { Side::Sell };
            let (qty, count) = self
                .book
                .level(side, price)
                .map_or((0, 0), |l| (l.qty, l.count));
            self.emit(EventKind::Depth {
                side,
                price,
                qty,
                count,
            });
        }
        dirty.clear();
        self.book.dirty = dirty;
    }

    #[inline]
    fn emit(&mut self, kind: EventKind) {
        self.seq += 1;
        self.events.push(Event {
            seq: self.seq,
            ts: self.ts,
            kind,
        });
    }

    #[inline]
    fn inc_open(&mut self, account: AccountId) {
        *self.open_orders.entry(account).or_insert(0) += 1;
    }

    #[inline]
    fn dec_open(&mut self, account: AccountId) {
        if let Some(n) = self.open_orders.get_mut(&account) {
            *n -= 1;
            if *n == 0 {
                self.open_orders.remove(&account);
            }
        }
    }

    /// Verify the internal consistency of the engine in O(n): level
    /// aggregates, the order index, trigger tables, order lists and
    /// per-account counts. Meant for tests and debugging.
    pub fn check_invariants(&self) -> Result<(), String> {
        self.book.check()?;
        let mut counts: BTreeMap<AccountId, u32> = BTreeMap::new();
        let mut indexed = 0usize;
        for side in [Side::Buy, Side::Sell] {
            for slot in self.book.side_slots(side) {
                let n = self.book.node(slot);
                if self.index.get(&n.id) != Some(&Loc::Book(slot)) {
                    return Err(format!("resting order {} is not indexed", n.id));
                }
                *counts.entry(n.account).or_default() += 1;
                indexed += 1;
            }
        }
        let mut pending = 0usize;
        for (slot, p) in self.pending.iter().enumerate() {
            let Some(p) = p else { continue };
            let slot = slot as u32;
            let id = p.order.id;
            if self.index.get(&id) != Some(&Loc::Pending(slot)) {
                return Err(format!("conditional order {id} is not indexed"));
            }
            if p.triggered {
                return Err(format!("triggered order {id} was not submitted"));
            }
            let armed = if p.activated {
                self.trailing.get(&p.ord) == Some(&slot)
            } else if p.order.triggers_on_rise() {
                self.rise.get(&(p.order.stop_price, p.ord)) == Some(&slot)
            } else {
                self.fall.get(&(p.order.stop_price, p.ord)) == Some(&slot)
            };
            if !armed {
                return Err(format!("conditional order {id} has no trigger"));
            }
            *counts.entry(p.order.account).or_default() += 1;
            pending += 1;
        }
        indexed += pending;
        if self.rise.len() + self.fall.len() + self.trailing.len() != pending {
            return Err("stale trigger entries".into());
        }
        for (&list_id, list) in &self.lists {
            for o in &list.held {
                if self.index.get(&o.id) != Some(&Loc::Held(list_id)) {
                    return Err(format!("held order {} is not indexed", o.id));
                }
                indexed += 1;
            }
            for &id in &list.live {
                if self.order(id).is_none_or(|o| o.list != list_id) {
                    return Err(format!("list {list_id} leg {id} is not open"));
                }
            }
            if list.live.is_empty() && list.held.is_empty() && list.working.is_none() {
                return Err(format!("list {list_id} is finished but kept"));
            }
        }
        if indexed != self.index.len() {
            return Err("index holds closed orders".into());
        }
        let actual: BTreeMap<AccountId, u32> =
            self.open_orders.iter().map(|(a, n)| (*a, *n)).collect();
        if actual != counts {
            return Err("per-account open order counts are wrong".into());
        }
        if let (Some(bid), Some(ask)) = (self.best_bid(), self.best_ask()) {
            // An auction leaves the book crossed until trading returns to normal.
            if bid >= ask && self.status == TradingStatus::Normal {
                return Err(format!("crossed book: {bid} >= {ask}"));
            }
        }
        if !self.path.is_empty() || !self.triggered.is_empty() || !self.list_work.is_empty() {
            return Err("work left over from the last command".into());
        }
        Ok(())
    }

    // ----- restore support -----

    pub(super) fn restore_resting(&mut self, node: Node) {
        let slot = self.book.insert(node);
        self.index.insert(node.id, Loc::Book(slot));
        self.inc_open(node.account);
    }

    pub(super) fn restore_pending(&mut self, p: Pending) {
        let slot = self.insert_pending(p);
        self.index.insert(p.order.id, Loc::Pending(slot));
        self.inc_open(p.order.account);
    }

    pub(super) fn restore_list(&mut self, list_id: ListId, list: OrderList) {
        for o in &list.held {
            self.index.insert(o.id, Loc::Held(list_id));
        }
        self.lists.insert(list_id, list);
    }

    pub(super) fn clear_dirty(&mut self) {
        self.book.dirty.clear();
    }

    /// Pending orders in arrival order.
    pub(super) fn pending_in_order(&self) -> Vec<Pending> {
        let mut all: Vec<Pending> = self.pending.iter().flatten().copied().collect();
        all.sort_unstable_by_key(|p| p.ord);
        all
    }
}

fn pending_info(o: &NewOrder, state: OrderState, list: ListId) -> OrderInfo {
    OrderInfo {
        id: o.id,
        account: o.account,
        side: o.side,
        state,
        price: o.price,
        stop_price: o.stop_price,
        orig_qty: o.qty,
        executed_qty: 0,
        open_qty: o.qty,
        visible_qty: 0,
        list,
        client_order_id: o.client_order_id,
        user_data: o.user_data,
    }
}

/// Track the price extreme of an activated trailing order; true once the
/// price has retraced `trailing_delta` from it.
fn trail(p: &mut Pending, price: Price) -> bool {
    if p.extreme == 0 {
        p.extreme = price;
        return false;
    }
    let delta = p.order.trailing_delta as u128;
    let (price_bp, extreme) = (price as u128 * 10_000, p.extreme as u128);
    match p.order.side {
        // A sell trails the high and fires on a drop.
        Side::Sell => {
            if price > p.extreme {
                p.extreme = price;
                false
            } else {
                price_bp <= extreme * (10_000 - delta)
            }
        }
        // A buy trails the low and fires on a rise.
        Side::Buy => {
            if price < p.extreme {
                p.extreme = price;
                false
            } else {
                price_bp >= extreme * (10_000 + delta)
            }
        }
    }
}

fn check_oco_pair(above: &NewOrder, below: &NewOrder) -> Result<(), RejectReason> {
    let leg_ok =
        |o: &NewOrder| o.order_type == OrderType::LimitMaker || o.order_type.is_conditional();
    let key = |o: &NewOrder| {
        if o.order_type == OrderType::LimitMaker {
            o.price
        } else {
            o.stop_price
        }
    };
    let ordered = key(above) == 0 || key(below) == 0 || key(above) > key(below);
    let both_makers =
        above.order_type == OrderType::LimitMaker && below.order_type == OrderType::LimitMaker;
    if above.side == below.side
        && above.qty == below.qty
        && above.id != below.id
        && leg_ok(above)
        && leg_ok(below)
        && !both_makers
        && ordered
    {
        Ok(())
    } else {
        Err(RejectReason::InvalidOrderList)
    }
}
