//! Aggregated depth: the best `SIZE` price levels on each side with order
//! count and open quantity, and the change tracking that drives depth and
//! best-bid/offer (BBO) notifications.
//!
//! This follows the C++ `Depth` and `DepthOrderBook`. Levels outside the
//! visible window are kept in excess maps and promoted when a visible level
//! empties. The change stamps decide when listeners are told, so the
//! bookkeeping mirrors the C++ code step for step.

use std::collections::BTreeMap;

use crate::event::{Event, Listener};
use crate::types::{Price, Quantity, Side};

/// Monotonic stamp of a change to the depth.
pub type ChangeId = u32;

/// One aggregated price level. A blank slot has price 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DepthLevel {
    price: Price,
    order_count: u32,
    aggregate_qty: Quantity,
    last_change: ChangeId,
}

impl DepthLevel {
    pub fn price(&self) -> Price {
        self.price
    }

    pub fn order_count(&self) -> u32 {
        self.order_count
    }

    pub fn aggregate_qty(&self) -> Quantity {
        self.aggregate_qty
    }

    pub fn last_change(&self) -> ChangeId {
        self.last_change
    }

    pub fn changed_since(&self, since: ChangeId) -> bool {
        self.last_change > since
    }

    #[inline]
    fn is_blank(&self) -> bool {
        self.price == 0
    }

    fn init(&mut self, price: Price) {
        self.price = price;
        self.order_count = 0;
        self.aggregate_qty = 0;
    }

    /// Copy price and totals. The change stamp only moves when the source is
    /// a real level, as in the C++ `DepthLevel::operator=`.
    #[inline]
    fn copy_from(&mut self, src: &DepthLevel) {
        self.price = src.price;
        self.order_count = src.order_count;
        self.aggregate_qty = src.aggregate_qty;
        if src.price != 0 {
            self.last_change = src.last_change;
        }
    }

    fn add_order(&mut self, qty: Quantity) {
        self.order_count += 1;
        self.aggregate_qty += qty;
    }

    /// Remove `qty` from the level. Returns true if the level is now empty.
    fn close_order(&mut self, qty: Quantity) -> bool {
        match self.order_count {
            0 => panic!("depth level order count too low"),
            1 => {
                self.order_count = 0;
                self.aggregate_qty = 0;
                true
            }
            _ => {
                self.order_count -= 1;
                self.aggregate_qty = self
                    .aggregate_qty
                    .checked_sub(qty)
                    .expect("depth level quantity too low");
                false
            }
        }
    }
}

/// Where a price lives: one of the visible slots, or the excess map.
#[derive(Clone, Copy, Debug)]
enum Loc {
    Visible(usize),
    Excess(Price),
}

/// Aggregated depth of one order book, visible levels `SIZE` per side.
pub struct Depth<const SIZE: usize> {
    /// Best first; blank slots (price 0) trail the real levels.
    bids: [DepthLevel; SIZE],
    asks: [DepthLevel; SIZE],
    /// Levels beyond the visible window. Bids are keyed by price, the best
    /// bid is the largest key; the best ask is the smallest.
    excess_bids: BTreeMap<Price, DepthLevel>,
    excess_asks: BTreeMap<Price, DepthLevel>,
    last_change: ChangeId,
    last_published: ChangeId,
    /// Fill quantity to ignore on each side, because it was matched when the
    /// order was accepted and never entered the depth.
    ignore_bid_fill_qty: Quantity,
    ignore_ask_fill_qty: Quantity,
}

impl<const SIZE: usize> Default for Depth<SIZE> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const SIZE: usize> Depth<SIZE> {
    pub fn new() -> Self {
        assert!(SIZE >= 1, "depth must have at least one level");
        Self {
            bids: [DepthLevel::default(); SIZE],
            asks: [DepthLevel::default(); SIZE],
            excess_bids: BTreeMap::new(),
            excess_asks: BTreeMap::new(),
            last_change: 0,
            last_published: 0,
            ignore_bid_fill_qty: 0,
            ignore_ask_fill_qty: 0,
        }
    }

    /// Visible bid levels, best first.
    pub fn bids(&self) -> impl Iterator<Item = &DepthLevel> {
        self.bids.iter().take_while(|l| !l.is_blank())
    }

    /// Visible ask levels, best first.
    pub fn asks(&self) -> impl Iterator<Item = &DepthLevel> {
        self.asks.iter().take_while(|l| !l.is_blank())
    }

    /// All `SIZE` bid slots, including trailing blank slots (price 0).
    pub fn bid_levels(&self) -> &[DepthLevel; SIZE] {
        &self.bids
    }

    /// All `SIZE` ask slots, including trailing blank slots (price 0).
    pub fn ask_levels(&self) -> &[DepthLevel; SIZE] {
        &self.asks
    }

    fn side(&self, is_bid: bool) -> &[DepthLevel; SIZE] {
        if is_bid {
            &self.bids
        } else {
            &self.asks
        }
    }

    fn side_mut(&mut self, is_bid: bool) -> &mut [DepthLevel; SIZE] {
        if is_bid {
            &mut self.bids
        } else {
            &mut self.asks
        }
    }

    fn excess_mut(&mut self, is_bid: bool) -> &mut BTreeMap<Price, DepthLevel> {
        if is_bid {
            &mut self.excess_bids
        } else {
            &mut self.excess_asks
        }
    }

    fn level_mut(&mut self, is_bid: bool, loc: Loc) -> &mut DepthLevel {
        match loc {
            Loc::Visible(i) => &mut self.side_mut(is_bid)[i],
            Loc::Excess(price) => self
                .excess_mut(is_bid)
                .get_mut(&price)
                .expect("excess level exists"),
        }
    }

    /// Find the level at `price`. With `create`, a visible slot is taken or
    /// made for it, shifting worse levels out to the excess map.
    fn find(&mut self, price: Price, is_bid: bool, create: bool) -> Option<Loc> {
        enum Scan {
            Found(usize),
            Blank(usize),
            Insert(usize),
            Past,
        }
        let mut scan = Scan::Past;
        for (i, level) in self.side(is_bid).iter().enumerate() {
            if level.price == price {
                scan = Scan::Found(i);
                break;
            }
            if create && level.is_blank() {
                scan = Scan::Blank(i);
                break;
            }
            let worse_than_price = if is_bid {
                level.price < price
            } else {
                level.price > price
            };
            if create && worse_than_price {
                scan = Scan::Insert(i);
                break;
            }
        }
        match scan {
            Scan::Found(i) => Some(Loc::Visible(i)),
            Scan::Blank(i) => {
                self.side_mut(is_bid)[i].init(price);
                Some(Loc::Visible(i))
            }
            Scan::Insert(i) => {
                self.insert_level_before(is_bid, i, price);
                Some(Loc::Visible(i))
            }
            Scan::Past => {
                let excess = self.excess_mut(is_bid);
                if create {
                    excess.entry(price).or_insert(DepthLevel {
                        price,
                        ..DepthLevel::default()
                    });
                    Some(Loc::Excess(price))
                } else if excess.contains_key(&price) {
                    Some(Loc::Excess(price))
                } else {
                    None
                }
            }
        }
    }

    /// Insert a level at visible index `idx`, pushing the last visible level
    /// into the excess map.
    fn insert_level_before(&mut self, is_bid: bool, idx: usize, price: Price) {
        let last = SIZE - 1;
        let displaced = self.side(is_bid)[last];
        if !displaced.is_blank() {
            self.excess_mut(is_bid).insert(displaced.price, displaced);
        }
        self.last_change += 1;
        let stamp = self.last_change;
        let side = self.side_mut(is_bid);
        for c in (idx..last).rev() {
            let src = side[c];
            side[c + 1].copy_from(&src);
            if !src.is_blank() {
                side[c + 1].last_change = stamp;
            }
        }
        side[idx].init(price);
    }

    /// Remove a visible level, shifting worse levels up and promoting the
    /// best excess level into the last slot.
    fn erase_visible(&mut self, is_bid: bool, idx: usize) {
        let last = SIZE - 1;
        self.last_change += 1;
        let stamp = self.last_change;
        let side = self.side_mut(is_bid);
        for c in idx..last {
            if !side[c].is_blank() || c == idx {
                let src = side[c + 1];
                side[c].copy_from(&src);
                side[c].last_change = stamp;
            }
        }
        if idx == last || !self.side(is_bid)[last].is_blank() {
            let excess = self.excess_mut(is_bid);
            let restored = if is_bid {
                excess.pop_last()
            } else {
                excess.pop_first()
            };
            let slot = &mut self.side_mut(is_bid)[last];
            match restored {
                Some((_, level)) => {
                    slot.price = level.price;
                    slot.order_count = level.order_count;
                    slot.aggregate_qty = level.aggregate_qty;
                }
                None => slot.init(0),
            }
            slot.last_change = stamp;
        }
    }

    fn erase_level(&mut self, is_bid: bool, loc: Loc) {
        match loc {
            Loc::Excess(price) => {
                self.excess_mut(is_bid).remove(&price);
            }
            Loc::Visible(idx) => self.erase_visible(is_bid, idx),
        }
    }

    /// Ignore `qty` of the fills on one side, which were matched at accept time.
    pub fn ignore_fill_qty(&mut self, qty: Quantity, is_bid: bool) {
        let slot = if is_bid {
            &mut self.ignore_bid_fill_qty
        } else {
            &mut self.ignore_ask_fill_qty
        };
        assert_eq!(*slot, 0, "unexpected ignored fill quantity");
        *slot = qty;
    }

    /// Add an order's open quantity at `price`.
    pub fn add_order(&mut self, price: Price, qty: Quantity, is_bid: bool) {
        let copy = self.last_change;
        if let Some(loc) = self.find(price, is_bid, true) {
            self.level_mut(is_bid, loc).add_order(qty);
            // Only visible levels count as a change.
            if let Loc::Visible(_) = loc {
                self.last_change = copy + 1;
                self.level_mut(is_bid, loc).last_change = copy + 1;
            }
        }
    }

    /// Apply a fill of a resting order at `price`.
    pub fn fill_order(&mut self, price: Price, fill_qty: Quantity, filled: bool, is_bid: bool) {
        let pending = if is_bid {
            self.ignore_bid_fill_qty
        } else {
            self.ignore_ask_fill_qty
        };
        if pending != 0 {
            let left = pending
                .checked_sub(fill_qty)
                .expect("ignored fill quantity exceeded");
            if is_bid {
                self.ignore_bid_fill_qty = left;
            } else {
                self.ignore_ask_fill_qty = left;
            }
        } else if filled {
            self.close_order(price, fill_qty, is_bid);
        } else {
            self.change_qty_order(price, -(fill_qty as i64), is_bid);
        }
    }

    /// Remove `open_qty` from an order at `price`. Returns true if a visible
    /// level was erased.
    pub fn close_order(&mut self, price: Price, open_qty: Quantity, is_bid: bool) -> bool {
        let Some(loc) = self.find(price, is_bid, false) else {
            return false;
        };
        if self.level_mut(is_bid, loc).close_order(open_qty) {
            self.erase_level(is_bid, loc);
            return true;
        }
        self.last_change += 1;
        let stamp = self.last_change;
        self.level_mut(is_bid, loc).last_change = stamp;
        false
    }

    /// Change the open quantity of an order at `price` by `delta`.
    pub fn change_qty_order(&mut self, price: Price, delta: i64, is_bid: bool) {
        if delta == 0 {
            return;
        }
        // Not found means the level is beyond what we track; nothing to do.
        let Some(loc) = self.find(price, is_bid, false) else {
            return;
        };
        let level = self.level_mut(is_bid, loc);
        if delta > 0 {
            level.aggregate_qty += delta.unsigned_abs();
        } else {
            level.aggregate_qty = level
                .aggregate_qty
                .checked_sub(delta.unsigned_abs())
                .expect("depth level quantity too low");
        }
        self.last_change += 1;
        let stamp = self.last_change;
        self.level_mut(is_bid, loc).last_change = stamp;
    }

    /// Move an order from `(cur_price, cur_qty)` to `(new_price, new_qty)`.
    pub fn replace_order(
        &mut self,
        cur_price: Price,
        new_price: Price,
        cur_qty: Quantity,
        new_qty: Quantity,
        is_bid: bool,
    ) {
        if cur_price == new_price {
            self.change_qty_order(cur_price, new_qty as i64 - cur_qty as i64, is_bid);
        } else {
            self.add_order(new_price, new_qty, is_bid);
            self.close_order(cur_price, cur_qty, is_bid);
        }
    }

    /// Whether anything changed since the last publish.
    pub fn changed(&self) -> bool {
        self.last_change > self.last_published
    }

    pub fn last_change(&self) -> ChangeId {
        self.last_change
    }

    pub fn last_published_change(&self) -> ChangeId {
        self.last_published
    }

    pub fn published(&mut self) {
        self.last_published = self.last_change;
    }
}

/// Receives depth updates. Both callbacks default to doing nothing.
pub trait DepthListener<const SIZE: usize> {
    /// The visible depth changed.
    fn on_depth_change(&mut self, _depth: &Depth<SIZE>) {}
    /// The best bid or the best ask changed.
    fn on_bbo_change(&mut self, _depth: &Depth<SIZE>) {}
}

impl<const SIZE: usize> DepthListener<SIZE> for () {}

/// A [`Listener`] that maintains a [`Depth`] from the book's events and
/// publishes depth and BBO changes once per book operation.
///
/// Compose it with other listeners as a tuple, for example
/// `OrderBook::with_listener("XYZ", (DepthBook::<5>::new(), MyTradeFeed))`.
pub struct DepthBook<const SIZE: usize, D: DepthListener<SIZE> = ()> {
    depth: Depth<SIZE>,
    listener: D,
}

impl<const SIZE: usize> DepthBook<SIZE, ()> {
    pub fn new() -> Self {
        Self::with_listener(())
    }
}

impl<const SIZE: usize> Default for DepthBook<SIZE, ()> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const SIZE: usize, D: DepthListener<SIZE>> DepthBook<SIZE, D> {
    pub fn with_listener(listener: D) -> Self {
        Self {
            depth: Depth::new(),
            listener,
        }
    }

    pub fn depth(&self) -> &Depth<SIZE> {
        &self.depth
    }

    pub fn listener(&self) -> &D {
        &self.listener
    }

    pub fn listener_mut(&mut self) -> &mut D {
        &mut self.listener
    }

    fn publish(&mut self) {
        if !self.depth.changed() {
            return;
        }
        self.listener.on_depth_change(&self.depth);
        let since = self.depth.last_published;
        let top_moved =
            self.depth.bids[0].last_change > since || self.depth.asks[0].last_change > since;
        if top_moved {
            self.listener.on_bbo_change(&self.depth);
        }
        self.depth.last_published = self.depth.last_change;
    }
}

impl<const SIZE: usize, D: DepthListener<SIZE>> Listener for DepthBook<SIZE, D> {
    fn on_event(&mut self, event: &Event) {
        match *event {
            Event::Accept {
                side,
                price,
                qty,
                filled_qty,
                ..
            } => {
                // Market orders have no depth. A limit order fully matched on
                // accept never rests, so its fills must be ignored later.
                if price != 0 {
                    let is_bid = side == Side::Buy;
                    if filled_qty == qty {
                        self.depth.ignore_fill_qty(filled_qty, is_bid);
                    } else {
                        self.depth.add_order(price, qty, is_bid);
                    }
                }
            }
            Event::TriggerStop {
                side, price, qty, ..
            } => {
                if price != 0 {
                    self.depth.add_order(price, qty, side == Side::Buy);
                }
            }
            Event::Fill {
                inbound_side,
                inbound_price,
                matched_price,
                qty,
                inbound_filled,
                matched_filled,
                ..
            } => {
                let inbound_bid = inbound_side == Side::Buy;
                if matched_price != 0 {
                    self.depth
                        .fill_order(matched_price, qty, matched_filled, !inbound_bid);
                }
                if inbound_price != 0 {
                    self.depth
                        .fill_order(inbound_price, qty, inbound_filled, inbound_bid);
                }
            }
            Event::Cancel {
                side,
                price,
                open_qty,
                ..
            } => {
                // A zero-quantity cancel only follows a replace that already
                // removed the order from the depth.
                if price != 0 && open_qty != 0 {
                    self.depth.close_order(price, open_qty, side == Side::Buy);
                }
            }
            Event::Expire {
                side,
                price,
                open_qty,
                ..
            } => {
                // The unfilled remainder of an IOC/FOK order was counted at
                // accept (or trigger) time and never rested, so it leaves the
                // depth now. The C++ book passes 0 here and leaves the
                // quantity behind; this port does not.
                if price != 0 && open_qty != 0 {
                    self.depth.close_order(price, open_qty, side == Side::Buy);
                }
            }
            Event::Replace {
                side,
                price,
                open_qty,
                size_delta,
                new_price,
                ..
            } => {
                let is_bid = side == Side::Buy;
                let new_open = open_qty.saturating_add_signed(size_delta);
                let was_limit = price != 0;
                let is_limit = new_price != 0 && new_open != 0;
                match (was_limit, is_limit) {
                    (true, true) => {
                        self.depth
                            .replace_order(price, new_price, open_qty, new_open, is_bid)
                    }
                    (true, false) => {
                        self.depth.close_order(price, open_qty, is_bid);
                    }
                    (false, true) => self.depth.add_order(new_price, new_open, is_bid),
                    (false, false) => {}
                }
            }
            Event::BookUpdate => self.publish(),
            _ => {}
        }
    }
}
