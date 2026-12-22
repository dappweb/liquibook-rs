use std::collections::{BTreeMap, VecDeque};
use std::ops::Bound::{Excluded, Unbounded};

use crate::event::{Event, Listener};
use crate::types::{Order, OrderId, Price, Quantity, Side, MARKET_ORDER_PRICE, PRICE_UNCHANGED};

/// An order waiting in the book.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestingOrder {
    pub id: OrderId,
    pub price: Price,
    pub open_qty: Quantity,
    pub all_or_none: bool,
    pub is_buy: bool,
}

impl RestingOrder {
    fn new(order: &Order) -> Self {
        Self {
            id: order.id,
            price: order.price,
            open_qty: order.qty,
            all_or_none: order.all_or_none(),
            is_buy: order.is_buy(),
        }
    }

    #[inline]
    fn side(&self) -> Side {
        if self.is_buy {
            Side::Buy
        } else {
            Side::Sell
        }
    }
}

type Level = VecDeque<RestingOrder>;

/// Location of a resting order; stays valid while the matching pass that
/// produced it runs, because filled orders are only removed by `sweep`.
#[derive(Clone, Copy, Debug)]
struct Pos {
    /// `None` for the queue of resting market orders.
    level: Option<Price>,
    index: usize,
}

impl Pos {
    fn price(&self) -> Price {
        self.level.unwrap_or(MARKET_ORDER_PRICE)
    }
}

/// One side of the book: resting market orders first, then price levels.
struct BookSide {
    is_buy: bool,
    market: Level,
    levels: BTreeMap<Price, Level>,
    /// Number of resting all-or-none orders; zero enables the fast match path.
    aon_count: usize,
    /// Emptied level queues kept for reuse to avoid reallocating.
    spare: Vec<Level>,
}

impl BookSide {
    fn new(is_buy: bool) -> Self {
        Self {
            is_buy,
            market: Level::new(),
            levels: BTreeMap::new(),
            aon_count: 0,
            spare: Vec::new(),
        }
    }

    fn insert(&mut self, order: RestingOrder) {
        self.aon_count += order.all_or_none as usize;
        if order.price == MARKET_ORDER_PRICE {
            self.market.push_back(order);
        } else {
            let spare = &mut self.spare;
            self.levels
                .entry(order.price)
                .or_insert_with(|| spare.pop().unwrap_or_default())
                .push_back(order);
        }
    }

    fn remove(&mut self, price: Price, id: OrderId) -> Option<RestingOrder> {
        let removed = if price == MARKET_ORDER_PRICE {
            let pos = self.market.iter().position(|o| o.id == id)?;
            self.market.remove(pos)
        } else {
            let level = self.levels.get_mut(&price)?;
            let pos = level.iter().position(|o| o.id == id)?;
            let removed = level.remove(pos);
            if level.is_empty() {
                let level = self.levels.remove(&price).unwrap();
                self.spare.push(level);
            }
            removed
        }?;
        self.aon_count -= removed.all_or_none as usize;
        Some(removed)
    }

    /// Drop filled orders from the given queues.
    fn sweep(&mut self, levels: &[Option<Price>]) {
        let mut removed_aons = 0;
        let mut keep = |o: &RestingOrder| {
            if o.open_qty == 0 {
                removed_aons += o.all_or_none as usize;
                false
            } else {
                true
            }
        };
        for &key in levels {
            match key {
                None => self.market.retain(&mut keep),
                Some(price) => {
                    if let Some(level) = self.levels.get_mut(&price) {
                        level.retain(&mut keep);
                        if level.is_empty() {
                            let level = self.levels.remove(&price).unwrap();
                            self.spare.push(level);
                        }
                    }
                }
            }
        }
        self.aon_count -= removed_aons;
    }

    fn at(&self, pos: Pos) -> &RestingOrder {
        match pos.level {
            None => &self.market[pos.index],
            Some(price) => &self.levels[&price][pos.index],
        }
    }

    fn at_mut(&mut self, pos: Pos) -> &mut RestingOrder {
        match pos.level {
            None => &mut self.market[pos.index],
            Some(price) => &mut self.levels.get_mut(&price).unwrap()[pos.index],
        }
    }

    fn len(&self) -> usize {
        self.market.len() + self.levels.values().map(VecDeque::len).sum::<usize>()
    }

    fn best_price(&self) -> Option<Price> {
        if self.is_buy {
            self.levels.keys().next_back().copied()
        } else {
            self.levels.keys().next().copied()
        }
    }

    /// The next level after `price` in matching priority.
    fn next_price(&self, price: Price) -> Option<Price> {
        if self.is_buy {
            self.levels.range(..price).next_back().map(|(p, _)| *p)
        } else {
            self.levels
                .range((Excluded(price), Unbounded))
                .next()
                .map(|(p, _)| *p)
        }
    }

    /// Resting orders in matching priority.
    fn iter(&self) -> Box<dyn Iterator<Item = &RestingOrder> + '_> {
        let market = self.market.iter();
        if self.is_buy {
            Box::new(market.chain(self.levels.values().rev().flatten()))
        } else {
            Box::new(market.chain(self.levels.values().flatten()))
        }
    }
}

/// Walks a side in matching priority without removing anything.
struct Cursor {
    next: Pos,
}

impl Cursor {
    fn new() -> Self {
        Self {
            next: Pos {
                level: None,
                index: 0,
            },
        }
    }

    /// Yields the next position, recording each queue entered in `touched`.
    fn next(&mut self, side: &BookSide, touched: &mut Vec<Option<Price>>) -> Option<Pos> {
        loop {
            let len = match self.next.level {
                None => side.market.len(),
                Some(price) => side.levels[&price].len(),
            };
            if self.next.index < len {
                if self.next.index == 0 {
                    touched.push(self.next.level);
                }
                let pos = self.next;
                self.next.index += 1;
                return Some(pos);
            }
            let price = match self.next.level {
                None => side.best_price(),
                Some(price) => side.next_price(price),
            }?;
            self.next = Pos {
                level: Some(price),
                index: 0,
            };
        }
    }
}

type StopMap = BTreeMap<Price, VecDeque<Order>>;

/// Book state other than the two sides being matched.
struct Ctx {
    market_price: Price,
    events: Vec<Event>,
    stop_bids: StopMap,
    stop_asks: StopMap,
    /// Stop orders that were triggered and await submission.
    pending: Vec<Order>,
}

impl Ctx {
    #[inline]
    fn set_market_price(&mut self, price: Price) {
        let old = self.market_price;
        self.market_price = price;
        if self.stop_bids.is_empty() && self.stop_asks.is_empty() {
            return;
        }
        if price > old || old == MARKET_ORDER_PRICE {
            // Buy stops trigger once the market rises to their stop price.
            while let Some(entry) = self.stop_bids.first_entry() {
                if *entry.key() > price {
                    break;
                }
                self.pending.extend(entry.remove());
            }
        } else if price < old {
            while let Some(entry) = self.stop_asks.last_entry() {
                if *entry.key() < price {
                    break;
                }
                self.pending.extend(entry.remove());
            }
        }
    }
}

/// The limit order book of a single security.
pub struct OrderBook<L: Listener = ()> {
    symbol: String,
    bids: BookSide,
    asks: BookSide,
    ctx: Ctx,
    listener: L,
}

impl OrderBook<()> {
    pub fn new(symbol: impl Into<String>) -> Self {
        Self::with_listener(symbol, ())
    }
}

impl<L: Listener> OrderBook<L> {
    pub fn with_listener(symbol: impl Into<String>, listener: L) -> Self {
        Self {
            symbol: symbol.into(),
            bids: BookSide::new(true),
            asks: BookSide::new(false),
            ctx: Ctx {
                market_price: MARKET_ORDER_PRICE,
                events: Vec::with_capacity(16),
                stop_bids: StopMap::new(),
                stop_asks: StopMap::new(),
                pending: Vec::new(),
            },
            listener,
        }
    }

    pub fn symbol(&self) -> &str {
        &self.symbol
    }

    pub fn listener(&self) -> &L {
        &self.listener
    }

    pub fn listener_mut(&mut self) -> &mut L {
        &mut self.listener
    }

    /// The price of the last trade, or `MARKET_ORDER_PRICE` if none.
    pub fn market_price(&self) -> Price {
        self.ctx.market_price
    }

    /// Establish the market price, e.g. at start of day. Until a market price
    /// exists, a market order cannot trade against another market order and
    /// stop orders go straight to the market. Stops reached by the new price
    /// are triggered immediately.
    pub fn set_market_price(&mut self, price: Price) {
        self.ctx.set_market_price(price);
        if !self.ctx.pending.is_empty() {
            self.submit_pending_orders();
            self.ctx.events.push(Event::BookUpdate);
        }
        self.dispatch();
    }

    pub fn bids(&self) -> impl Iterator<Item = &RestingOrder> {
        self.bids.iter()
    }

    pub fn asks(&self) -> impl Iterator<Item = &RestingOrder> {
        self.asks.iter()
    }

    pub fn bid_count(&self) -> usize {
        self.bids.len()
    }

    pub fn ask_count(&self) -> usize {
        self.asks.len()
    }

    /// Stop orders waiting for their stop price, buys then sells.
    pub fn stop_orders(&self) -> impl Iterator<Item = &Order> {
        self.ctx
            .stop_bids
            .values()
            .chain(self.ctx.stop_asks.values())
            .flatten()
    }

    /// Highest resting limit bid price.
    pub fn best_bid(&self) -> Option<Price> {
        self.bids.best_price()
    }

    /// Lowest resting limit ask price.
    pub fn best_ask(&self) -> Option<Price> {
        self.asks.best_price()
    }

    /// Match `order` against the book and rest any remainder, or hold it
    /// until its stop price is reached. Returns true if `order` traded.
    pub fn add(&mut self, order: &Order) -> bool {
        let mut matched = false;
        if order.qty == 0 {
            self.ctx.events.push(Event::Reject {
                id: order.id,
                reason: "size must be positive",
            });
        } else {
            if order.stop_price != 0 && self.add_stop_order(order) {
                self.ctx.events.push(Event::AcceptStop { id: order.id });
            } else {
                let accept_index = self.ctx.events.len();
                self.ctx.events.push(Event::Accept {
                    id: order.id,
                    side: order.side,
                    price: order.price,
                    qty: order.qty,
                    filled_qty: 0,
                });
                let open_qty;
                (matched, open_qty) = self.submit_order(order);
                self.ctx.events[accept_index] = Event::Accept {
                    id: order.id,
                    side: order.side,
                    price: order.price,
                    qty: order.qty,
                    filled_qty: order.qty - open_qty,
                };
                if order.immediate_or_cancel() && open_qty > 0 {
                    self.ctx.events.push(Event::Expire {
                        id: order.id,
                        side: order.side,
                        price: order.price,
                        open_qty,
                    });
                }
            }
            self.submit_pending_orders();
            self.ctx.events.push(Event::BookUpdate);
        }
        self.dispatch();
        matched
    }

    /// Remove a resting or stop order. `order` must carry its current side,
    /// price and stop price.
    pub fn cancel(&mut self, order: &Order) {
        let side = match order.side {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        };
        if let Some(removed) = side.remove(order.price, order.id) {
            self.ctx.events.push(Event::Cancel {
                id: order.id,
                side: order.side,
                price: order.price,
                open_qty: removed.open_qty,
            });
            self.ctx.events.push(Event::BookUpdate);
        } else if order.stop_price != 0 && self.remove_stop_order(order) {
            self.ctx.events.push(Event::CancelStop { id: order.id });
            self.ctx.events.push(Event::BookUpdate);
        } else {
            self.ctx.events.push(Event::CancelReject {
                id: order.id,
                reason: "not found",
            });
        }
        self.dispatch();
    }

    /// Change the size and/or price of a resting order. The order loses its
    /// time priority and is matched again. On success `order` is updated to
    /// the new price and quantity so it can be used for later requests.
    /// Stop orders that have not been triggered cannot be replaced.
    /// Returns true if the re-entered order traded.
    pub fn replace(&mut self, order: &mut Order, size_delta: i64, new_price: Price) -> bool {
        let side = match order.side {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        };
        let Some(mut resting) = side.remove(order.price, order.id) else {
            self.ctx.events.push(Event::ReplaceReject {
                id: order.id,
                reason: "not found",
            });
            self.dispatch();
            return false;
        };

        let old_price = order.price;
        let price = if new_price == PRICE_UNCHANGED {
            order.price
        } else {
            new_price
        };
        // A reduction larger than the open quantity removes what is left.
        let size_delta = size_delta.max(-(resting.open_qty as i64));
        self.ctx.events.push(Event::Replace {
            id: order.id,
            side: order.side,
            price: old_price,
            open_qty: resting.open_qty,
            size_delta,
            new_price: price,
        });

        order.qty = order.qty.saturating_add_signed(size_delta);
        order.price = price;
        let new_open_qty = resting.open_qty.saturating_add_signed(size_delta);

        let mut matched = false;
        if new_open_qty == 0 {
            self.ctx.events.push(Event::Cancel {
                id: order.id,
                side: order.side,
                price: old_price,
                open_qty: 0,
            });
        } else {
            resting.open_qty = new_open_qty;
            resting.price = price;
            (matched, _) = self.add_order(order.side, resting, false);
            self.submit_pending_orders();
        }
        self.ctx.events.push(Event::BookUpdate);
        self.dispatch();
        matched
    }

    /// Hold a stop order whose stop price has not been reached yet.
    /// Returns false if it should go to the market now.
    fn add_stop_order(&mut self, order: &Order) -> bool {
        let market = self.ctx.market_price;
        let (stopped, stops) = match order.side {
            Side::Buy => (market < order.stop_price, &mut self.ctx.stop_bids),
            Side::Sell => (order.stop_price < market, &mut self.ctx.stop_asks),
        };
        let stopped = stopped && market != MARKET_ORDER_PRICE;
        if stopped {
            stops.entry(order.stop_price).or_default().push_back(*order);
        }
        stopped
    }

    fn remove_stop_order(&mut self, order: &Order) -> bool {
        let stops = match order.side {
            Side::Buy => &mut self.ctx.stop_bids,
            Side::Sell => &mut self.ctx.stop_asks,
        };
        let Some(queue) = stops.get_mut(&order.stop_price) else {
            return false;
        };
        let Some(pos) = queue.iter().position(|o| o.id == order.id) else {
            return false;
        };
        queue.remove(pos);
        if queue.is_empty() {
            stops.remove(&order.stop_price);
        }
        true
    }

    /// Submit triggered stops, including any that their trades trigger.
    fn submit_pending_orders(&mut self) {
        while !self.ctx.pending.is_empty() {
            for order in std::mem::take(&mut self.ctx.pending) {
                // Announced before matching so that consumers see the order
                // on the market before its fills.
                self.ctx.events.push(Event::TriggerStop {
                    id: order.id,
                    side: order.side,
                    price: order.price,
                    qty: order.qty,
                });
                let (_, open_qty) = self.submit_order(&order);
                if order.immediate_or_cancel() && open_qty > 0 {
                    self.ctx.events.push(Event::Expire {
                        id: order.id,
                        side: order.side,
                        price: order.price,
                        open_qty,
                    });
                }
            }
        }
    }

    /// Match a new or triggered order. Returns whether it traded and its open quantity.
    fn submit_order(&mut self, order: &Order) -> (bool, Quantity) {
        let ioc = order.immediate_or_cancel();
        self.add_order(order.side, RestingOrder::new(order), ioc)
    }

    /// Match, then rest the remainder unless immediate-or-cancel.
    /// Returns whether anything traded and the remaining open quantity.
    fn add_order(&mut self, side: Side, mut inbound: RestingOrder, ioc: bool) -> (bool, Quantity) {
        let (contra, own) = match side {
            Side::Buy => (&mut self.asks, &mut self.bids),
            Side::Sell => (&mut self.bids, &mut self.asks),
        };
        let ctx = &mut self.ctx;

        if !inbound.all_or_none && contra.aon_count == 0 {
            let matched = match_simple(contra, &mut inbound, ctx);
            if inbound.open_qty > 0 && !ioc {
                own.insert(inbound);
            }
            return (matched, inbound.open_qty);
        }

        let mut deferred_aons = Vec::new();
        let mut contra_touched = Vec::new();
        let mut matched = match_order(
            contra,
            &mut inbound,
            ctx,
            &mut deferred_aons,
            &mut contra_touched,
        );
        if inbound.open_qty > 0 && !ioc {
            own.insert(inbound);
            // The new order may complete resting all-or-none orders it skipped.
            let mut own_touched = Vec::new();
            for pos in deferred_aons {
                let mut deferred = *contra.at(pos);
                if deferred.open_qty == 0 {
                    continue;
                }
                matched |= match_order(own, &mut deferred, ctx, &mut Vec::new(), &mut own_touched);
                contra.at_mut(pos).open_qty = deferred.open_qty;
            }
            own.sweep(&own_touched);
        }
        contra.sweep(&contra_touched);
        (matched, inbound.open_qty)
    }

    fn dispatch(&mut self) {
        for event in self.ctx.events.drain(..) {
            self.listener.on_event(&event);
        }
    }
}

/// Matching when neither the inbound order nor any contra order is
/// all-or-none: always trade against the front of the best queue.
fn match_simple(contra: &mut BookSide, inbound: &mut RestingOrder, ctx: &mut Ctx) -> bool {
    let mut matched = false;

    if !contra.market.is_empty() {
        while inbound.open_qty > 0 {
            let Some(resting) = contra.market.front_mut() else {
                break;
            };
            // Market against market with no market price cannot trade.
            if create_trade(inbound, resting, Quantity::MAX, ctx) == 0 {
                break;
            }
            matched = true;
            if resting.open_qty == 0 {
                contra.market.pop_front();
            }
        }
    }

    while inbound.open_qty > 0 {
        let entry = if contra.is_buy {
            contra.levels.last_entry()
        } else {
            contra.levels.first_entry()
        };
        let Some(mut entry) = entry else {
            break;
        };
        if !crosses(contra.is_buy, *entry.key(), inbound.price) {
            break;
        }
        let level = entry.get_mut();
        while inbound.open_qty > 0 {
            let Some(resting) = level.front_mut() else {
                break;
            };
            create_trade(inbound, resting, Quantity::MAX, ctx);
            matched = true;
            if resting.open_qty == 0 {
                level.pop_front();
            }
        }
        if level.is_empty() {
            contra.spare.push(entry.remove());
        }
    }
    matched
}

/// General matching that handles all-or-none orders on either side.
/// Filled contra orders stay in place with zero open quantity until swept;
/// every queue visited is recorded in `touched`. Resting all-or-none orders
/// that the inbound order could not satisfy are added to `deferred_aons`.
fn match_order(
    contra: &mut BookSide,
    inbound: &mut RestingOrder,
    ctx: &mut Ctx,
    deferred_aons: &mut Vec<Pos>,
    touched: &mut Vec<Option<Price>>,
) -> bool {
    if inbound.all_or_none {
        match_aon_order(contra, inbound, ctx, deferred_aons, touched)
    } else {
        match_regular_order(contra, inbound, ctx, deferred_aons, touched)
    }
}

fn match_regular_order(
    contra: &mut BookSide,
    inbound: &mut RestingOrder,
    ctx: &mut Ctx,
    deferred_aons: &mut Vec<Pos>,
    touched: &mut Vec<Option<Price>>,
) -> bool {
    let mut matched = false;
    let mut cursor = Cursor::new();
    while inbound.open_qty > 0 {
        let Some(pos) = cursor.next(contra, touched) else {
            break;
        };
        if !crosses(contra.is_buy, pos.price(), inbound.price) {
            break;
        }
        let current = *contra.at(pos);
        if current.open_qty == 0 {
            continue;
        }
        if current.all_or_none && current.open_qty > inbound.open_qty {
            deferred_aons.push(pos);
            continue;
        }
        if create_trade(inbound, contra.at_mut(pos), Quantity::MAX, ctx) > 0 {
            matched = true;
        }
    }
    matched
}

fn match_aon_order(
    contra: &mut BookSide,
    inbound: &mut RestingOrder,
    ctx: &mut Ctx,
    deferred_aons: &mut Vec<Pos>,
    touched: &mut Vec<Option<Price>>,
) -> bool {
    let mut matched = false;
    let mut inbound_qty = inbound.open_qty;
    let mut deferred_qty: Quantity = 0;
    // Orders that could help fill the inbound order together with later ones.
    let mut deferred_matches: Vec<Pos> = Vec::new();

    let mut cursor = Cursor::new();
    while inbound.open_qty > 0 {
        let Some(pos) = cursor.next(contra, touched) else {
            break;
        };
        if !crosses(contra.is_buy, pos.price(), inbound.price) {
            break;
        }
        let current = *contra.at(pos);
        let current_qty = current.open_qty;
        if current_qty == 0 {
            continue;
        }

        if current.all_or_none {
            if current_qty > inbound_qty {
                // The inbound order cannot satisfy this order's AON condition.
                deferred_aons.push(pos);
            } else if inbound_qty <= current_qty + deferred_qty {
                // Fill the rest from deferred orders, then trade with this one.
                let needed = inbound_qty - current_qty;
                let traded =
                    try_create_deferred_trades(contra, inbound, &deferred_matches, needed, needed, ctx);
                if traded == needed {
                    inbound_qty -= needed;
                    let traded = create_trade(inbound, contra.at_mut(pos), Quantity::MAX, ctx);
                    if traded > 0 {
                        inbound_qty -= traded;
                        matched = true;
                    }
                }
            } else {
                deferred_qty += current_qty;
                deferred_matches.push(pos);
            }
        } else if inbound_qty <= current_qty + deferred_qty {
            let min_qty = inbound_qty.saturating_sub(current_qty);
            let mut traded =
                try_create_deferred_trades(contra, inbound, &deferred_matches, inbound_qty, min_qty, ctx);
            if inbound_qty <= current_qty + traded {
                traded += create_trade(inbound, contra.at_mut(pos), Quantity::MAX, ctx);
                if traded > 0 {
                    inbound_qty -= traded;
                    matched = true;
                }
            }
        } else {
            deferred_qty += current_qty;
            deferred_matches.push(pos);
        }
    }
    matched
}

/// Trade between `min_qty` and `max_qty` against the deferred orders, in
/// order, or nothing if that range cannot be reached. Returns the traded quantity.
fn try_create_deferred_trades(
    contra: &mut BookSide,
    inbound: &mut RestingOrder,
    deferred: &[Pos],
    max_qty: Quantity,
    min_qty: Quantity,
    ctx: &mut Ctx,
) -> Quantity {
    let mut fills = vec![0; deferred.len()];
    let mut found: Quantity = 0;
    for (fill, &pos) in fills.iter_mut().zip(deferred) {
        if found >= max_qty {
            break;
        }
        let order = contra.at(pos);
        let mut qty = order.open_qty;
        if found + qty > max_qty {
            qty = if order.all_or_none { 0 } else { max_qty - found };
        }
        found += qty;
        *fill = qty;
    }

    let mut traded = 0;
    if found >= min_qty && found <= max_qty {
        for (&fill, &pos) in fills.iter().zip(deferred) {
            if traded >= found {
                break;
            }
            traded += create_trade(inbound, contra.at_mut(pos), fill, ctx);
        }
    }
    traded
}

/// Can a resting order at `resting_price` trade with an inbound order at `inbound_price`?
#[inline]
fn crosses(resting_is_buy: bool, resting_price: Price, inbound_price: Price) -> bool {
    resting_price == MARKET_ORDER_PRICE
        || inbound_price == MARKET_ORDER_PRICE
        || if resting_is_buy {
            resting_price >= inbound_price
        } else {
            resting_price <= inbound_price
        }
}

/// Trade up to `max_qty` at the resting order's price, falling back to the
/// inbound price and then the market price for market orders.
/// Returns the traded quantity, zero if there is no price to trade at.
#[inline]
fn create_trade(
    inbound: &mut RestingOrder,
    resting: &mut RestingOrder,
    max_qty: Quantity,
    ctx: &mut Ctx,
) -> Quantity {
    let mut price = resting.price;
    if price == MARKET_ORDER_PRICE {
        price = inbound.price;
    }
    if price == MARKET_ORDER_PRICE {
        price = ctx.market_price;
    }
    if price == MARKET_ORDER_PRICE {
        return 0;
    }
    let qty = max_qty.min(inbound.open_qty).min(resting.open_qty);
    if qty == 0 {
        return 0;
    }
    inbound.open_qty -= qty;
    resting.open_qty -= qty;
    ctx.set_market_price(price);
    ctx.events.push(Event::Fill {
        inbound: inbound.id,
        inbound_side: inbound.side(),
        inbound_price: inbound.price,
        matched: resting.id,
        matched_price: resting.price,
        qty,
        price,
        inbound_filled: inbound.open_qty == 0,
        matched_filled: resting.open_qty == 0,
    });
    qty
}
