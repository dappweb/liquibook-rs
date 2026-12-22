//! Price levels with intrusive FIFO queues over a slab of order nodes, so an
//! order can be removed in O(1) once its slot is known.

use std::collections::BTreeMap;

use super::types::{AccountId, ListId, StpMode};
use crate::types::{OrderId, Price, Quantity, Side};

pub(crate) const NIL: u32 = u32::MAX;

/// A resting limit order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Node {
    pub id: OrderId,
    pub account: AccountId,
    pub side: Side,
    pub price: Price,
    /// Displayed open quantity.
    pub visible: Quantity,
    /// Undisplayed reserve of an iceberg order.
    pub hidden: Quantity,
    /// Iceberg slice size, 0 if not an iceberg.
    pub iceberg: Quantity,
    pub orig_qty: Quantity,
    pub executed: Quantity,
    pub stp: StpMode,
    pub list: ListId,
    pub client_order_id: u64,
    pub user_data: u64,
    prev: u32,
    next: u32,
}

impl Node {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: OrderId,
        account: AccountId,
        side: Side,
        price: Price,
        visible: Quantity,
        hidden: Quantity,
        iceberg: Quantity,
        orig_qty: Quantity,
        executed: Quantity,
        stp: StpMode,
        list: ListId,
    ) -> Self {
        Self {
            id,
            account,
            side,
            price,
            visible,
            hidden,
            iceberg,
            orig_qty,
            executed,
            stp,
            list,
            client_order_id: 0,
            user_data: 0,
            prev: NIL,
            next: NIL,
        }
    }

    pub fn with_refs(mut self, client_order_id: u64, user_data: u64) -> Self {
        self.client_order_id = client_order_id;
        self.user_data = user_data;
        self
    }

    pub fn open(&self) -> Quantity {
        self.visible + self.hidden
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Level {
    pub head: u32,
    tail: u32,
    /// Sum of displayed quantities.
    pub qty: u128,
    pub count: u32,
}

pub(crate) struct Book {
    nodes: Vec<Node>,
    free: Vec<u32>,
    bids: BTreeMap<Price, Level>,
    asks: BTreeMap<Price, Level>,
    /// Levels changed since the last drain, as (side, price) with buy = 0.
    pub dirty: Vec<(u8, Price)>,
    pub track_dirty: bool,
}

#[inline]
fn side_key(side: Side) -> u8 {
    match side {
        Side::Buy => 0,
        Side::Sell => 1,
    }
}

impl Book {
    pub fn new(track_dirty: bool) -> Self {
        Self {
            nodes: Vec::new(),
            free: Vec::new(),
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            dirty: Vec::new(),
            track_dirty,
        }
    }

    #[inline]
    fn levels(&self, side: Side) -> &BTreeMap<Price, Level> {
        match side {
            Side::Buy => &self.bids,
            Side::Sell => &self.asks,
        }
    }

    #[inline]
    fn mark(&mut self, side: Side, price: Price) {
        if self.track_dirty {
            self.dirty.push((side_key(side), price));
        }
    }

    /// Best price of a side and the first order queued there.
    #[inline]
    pub fn best(&self, side: Side) -> Option<(Price, u32)> {
        let entry = match side {
            Side::Buy => self.bids.last_key_value(),
            Side::Sell => self.asks.first_key_value(),
        };
        entry.map(|(price, level)| (*price, level.head))
    }

    pub fn level(&self, side: Side, price: Price) -> Option<&Level> {
        self.levels(side).get(&price)
    }

    #[inline]
    pub fn node(&self, slot: u32) -> &Node {
        &self.nodes[slot as usize]
    }

    #[inline]
    pub fn next(&self, slot: u32) -> u32 {
        self.nodes[slot as usize].next
    }

    /// Queue `node` at the back of its price level.
    pub fn insert(&mut self, node: Node) -> u32 {
        let slot = match self.free.pop() {
            Some(slot) => {
                self.nodes[slot as usize] = node;
                slot
            }
            None => {
                self.nodes.push(node);
                (self.nodes.len() - 1) as u32
            }
        };
        let levels = match node.side {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        };
        let level = levels.entry(node.price).or_insert(Level {
            head: NIL,
            tail: NIL,
            qty: 0,
            count: 0,
        });
        level.qty += node.visible as u128;
        level.count += 1;
        link_tail(&mut self.nodes, level, slot);
        self.mark(node.side, node.price);
        slot
    }

    pub fn remove(&mut self, slot: u32) -> Node {
        let node = self.nodes[slot as usize];
        let levels = match node.side {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        };
        let level = levels.get_mut(&node.price).expect("node level");
        unlink(&mut self.nodes, level, slot);
        level.qty -= node.visible as u128;
        level.count -= 1;
        if level.count == 0 {
            levels.remove(&node.price);
        }
        self.free.push(slot);
        self.mark(node.side, node.price);
        node
    }

    /// Trade `qty` of the displayed quantity.
    pub fn fill(&mut self, slot: u32, qty: Quantity) {
        let node = &mut self.nodes[slot as usize];
        node.visible -= qty;
        node.executed += qty;
        let (side, price) = (node.side, node.price);
        let levels = match side {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        };
        levels.get_mut(&price).expect("node level").qty -= qty as u128;
        self.mark(side, price);
    }

    /// Display the next iceberg slice; the order moves to the back of its level.
    pub fn refresh(&mut self, slot: u32) {
        let node = &mut self.nodes[slot as usize];
        let slice = node.iceberg.min(node.hidden);
        node.hidden -= slice;
        node.visible += slice;
        let (side, price) = (node.side, node.price);
        let levels = match side {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        };
        let level = levels.get_mut(&price).expect("node level");
        level.qty += slice as u128;
        unlink(&mut self.nodes, level, slot);
        link_tail(&mut self.nodes, level, slot);
        self.mark(side, price);
    }

    /// Reduce the open quantity in place, keeping time priority.
    pub fn reduce(&mut self, slot: u32, orig_qty: Quantity, open: Quantity) {
        let node = &mut self.nodes[slot as usize];
        let old_visible = node.visible;
        if open > node.visible {
            node.hidden = open - node.visible;
        } else {
            node.visible = open;
            node.hidden = 0;
        }
        node.orig_qty = orig_qty;
        let (side, price, visible) = (node.side, node.price, node.visible);
        let levels = match side {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        };
        levels.get_mut(&price).expect("node level").qty -= (old_visible - visible) as u128;
        self.mark(side, price);
    }

    /// Slots of a side in matching priority.
    pub fn side_slots(&self, side: Side) -> Vec<u32> {
        let mut slots = Vec::new();
        let mut push_level = |level: &Level| {
            let mut slot = level.head;
            while slot != NIL {
                slots.push(slot);
                slot = self.nodes[slot as usize].next;
            }
        };
        match side {
            Side::Buy => self.bids.values().rev().for_each(&mut push_level),
            Side::Sell => self.asks.values().for_each(&mut push_level),
        }
        slots
    }

    /// Levels of a side in matching priority: (price, displayed qty, count).
    pub fn depth(&self, side: Side) -> Box<dyn Iterator<Item = (Price, u128, u32)> + '_> {
        let map = |(price, level): (&Price, &Level)| (*price, level.qty, level.count);
        match side {
            Side::Buy => Box::new(self.bids.iter().rev().map(map)),
            Side::Sell => Box::new(self.asks.iter().map(map)),
        }
    }

    /// Levels of a side in ascending price order with their total open
    /// quantity, iceberg reserves included.
    pub fn open_by_level(&self, side: Side) -> Vec<(Price, u128)> {
        self.levels(side)
            .iter()
            .map(|(&price, level)| {
                let (mut open, mut slot) = (0u128, level.head);
                while slot != NIL {
                    let n = &self.nodes[slot as usize];
                    open += n.open() as u128;
                    slot = n.next;
                }
                (price, open)
            })
            .collect()
    }

    /// Recompute every level from its queue and compare with the aggregates.
    pub fn check(&self) -> Result<(), String> {
        for side in [Side::Buy, Side::Sell] {
            for (&price, level) in self.levels(side) {
                let (mut qty, mut count, mut prev, mut slot) = (0u128, 0u32, NIL, level.head);
                while slot != NIL {
                    let n = &self.nodes[slot as usize];
                    if n.prev != prev || n.side != side || n.price != price {
                        return Err(format!("broken queue at {side:?} {price}"));
                    }
                    if n.visible == 0 {
                        return Err(format!("order {} rests with nothing displayed", n.id));
                    }
                    if n.executed + n.open() != n.orig_qty {
                        return Err(format!("order {} quantities do not add up", n.id));
                    }
                    qty += n.visible as u128;
                    count += 1;
                    prev = slot;
                    slot = n.next;
                }
                if prev != level.tail || qty != level.qty || count != level.count || count == 0 {
                    return Err(format!("level {side:?} {price} aggregates are wrong"));
                }
            }
        }
        Ok(())
    }

    /// Price levels of `side` in matching priority, from the best price
    /// through the last one that `crosses` accepts.
    pub fn crossing_levels<'a>(
        &'a self,
        side: Side,
        crosses: impl Fn(Price) -> bool + 'a,
    ) -> Box<dyn Iterator<Item = &'a Level> + 'a> {
        match side {
            Side::Buy => Box::new(
                self.bids
                    .iter()
                    .rev()
                    .take_while(move |(p, _)| crosses(**p))
                    .map(|(_, l)| l),
            ),
            Side::Sell => Box::new(
                self.asks
                    .iter()
                    .take_while(move |(p, _)| crosses(**p))
                    .map(|(_, l)| l),
            ),
        }
    }
}

fn link_tail(nodes: &mut [Node], level: &mut Level, slot: u32) {
    nodes[slot as usize].prev = level.tail;
    nodes[slot as usize].next = NIL;
    if level.tail == NIL {
        level.head = slot;
    } else {
        nodes[level.tail as usize].next = slot;
    }
    level.tail = slot;
}

fn unlink(nodes: &mut [Node], level: &mut Level, slot: u32) {
    let Node { prev, next, .. } = nodes[slot as usize];
    if prev == NIL {
        level.head = next;
    } else {
        nodes[prev as usize].next = next;
    }
    if next == NIL {
        level.tail = prev;
    } else {
        nodes[next as usize].prev = prev;
    }
}
