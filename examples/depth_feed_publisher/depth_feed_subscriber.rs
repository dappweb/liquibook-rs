//! Decodes the feed, keeps each symbol's depth and prints it.

use std::collections::BTreeMap;
use std::sync::Arc;

use liquibook::{Price, Quantity};

use crate::fast::{Decoder, FieldSet, TemplateRegistry};
use crate::order::PRECISION;
use crate::template_consumer::{
    ID_ASKS, ID_BIDS, ID_COST, ID_LEVEL_NUM, ID_MSG_TYPE, ID_ORDER_COUNT, ID_PRICE, ID_QTY,
    ID_SEQ_NUM, ID_SIZE, ID_SYMBOL, ID_TIMESTAMP,
};

const MSG_TYPE_DEPTH: u64 = 11;
const MSG_TYPE_TRADE: u64 = 22;

const DEPTH_SIZE: usize = 5;

/// One price level as received from the feed.
#[derive(Clone, Copy, Default)]
struct DepthLevel {
    price: Price,
    aggregate_qty: Quantity,
    order_count: u32,
}

/// The subscriber's copy of a symbol's depth, best level first.
#[derive(Default)]
struct Depth {
    bids: [DepthLevel; DEPTH_SIZE],
    asks: [DepthLevel; DEPTH_SIZE],
}

pub struct DepthFeedSubscriber {
    decoder: Decoder,
    depth_map: BTreeMap<String, Depth>,
    expected_seq: u64,
    /// Received bytes not yet decoded; TCP may split or join messages.
    pending: Vec<u8>,
}

impl DepthFeedSubscriber {
    pub fn new(templates: Arc<TemplateRegistry>) -> Self {
        Self {
            decoder: Decoder::new(templates),
            depth_map: BTreeMap::new(),
            expected_seq: 1,
            pending: Vec::new(),
        }
    }

    /// Handle a reset of the connection.
    pub fn handle_reset(&mut self) {
        self.expected_seq = 1;
        self.pending.clear();
        self.decoder.reset();
    }

    /// Handle received bytes. Returns false on failure.
    pub fn handle_message(&mut self, data: &[u8]) -> bool {
        self.pending.extend_from_slice(data);
        let mut consumed = 0;
        let mut result = true;
        while consumed < self.pending.len() {
            match self.decoder.decode_message(&self.pending[consumed..]) {
                Ok(Some((_, msg, used))) => {
                    consumed += used;
                    if !self.handle_decoded(&msg) {
                        result = false;
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    println!("Could not decode message: {error}");
                    result = false;
                    break;
                }
            }
        }
        self.pending.drain(..consumed);
        result
    }

    fn handle_decoded(&mut self, msg: &FieldSet) -> bool {
        // Examine message contents
        let Some(seq_num) = msg.get_uint(ID_SEQ_NUM) else {
            println!("Could not get seq num from msg");
            return false;
        };
        if seq_num != self.expected_seq {
            println!("ERROR: Got Seq num {seq_num}, expected {}", self.expected_seq);
            return false;
        }
        let Some(msg_type) = msg.get_uint(ID_MSG_TYPE) else {
            println!("Could not get msg type from msg");
            return false;
        };
        let Some(symbol) = msg.get_ascii(ID_SYMBOL) else {
            println!("Could not get symbol from msg");
            return false;
        };
        let Some(timestamp) = msg.get_uint(ID_TIMESTAMP) else {
            println!("Could not get timestamp from msg");
            return false;
        };
        let result = match msg_type {
            MSG_TYPE_DEPTH => self.handle_depth_message(symbol, seq_num, timestamp, msg),
            MSG_TYPE_TRADE => handle_trade_message(symbol, seq_num, timestamp, msg),
            _ => {
                println!("ERROR: Unknown message type {msg_type} seq num {seq_num}");
                return false;
            }
        };
        self.expected_seq += 1;
        result
    }

    fn handle_depth_message(
        &mut self,
        symbol: &str,
        seq_num: u64,
        timestamp: u64,
        msg: &FieldSet,
    ) -> bool {
        println!("{timestamp} Got depth msg {seq_num} for symbol {symbol}");

        // Create or find depth
        let depth = self.depth_map.entry(symbol.to_string()).or_default();

        if let Some(bids) = msg.get_sequence(ID_BIDS) {
            if !set_levels(&mut depth.bids, bids, "Bid") {
                return false;
            }
        }
        if let Some(asks) = msg.get_sequence(ID_ASKS) {
            if !set_levels(&mut depth.asks, asks, "Ask") {
                return false;
            }
        }
        log_depth(depth);
        true
    }
}

/// Store the levels of a depth message on one side.
fn set_levels(levels: &mut [DepthLevel; DEPTH_SIZE], entries: &[FieldSet], side: &str) -> bool {
    for entry in entries {
        let field = |id: &str, what: &str| {
            let value = entry.get_uint(id);
            if value.is_none() {
                println!("Could not get {side} {what} from depth msg");
            }
            value
        };
        let Some(level_num) = field(ID_LEVEL_NUM, "level") else {
            return false;
        };
        let Some(price) = field(ID_PRICE, "price") else {
            return false;
        };
        let Some(order_count) = field(ID_ORDER_COUNT, "count") else {
            return false;
        };
        let Some(aggregate_qty) = field(ID_SIZE, "agg qty") else {
            return false;
        };
        let Some(level) = levels.get_mut(level_num as usize) else {
            println!("{side} level {level_num} out of range in depth msg");
            return false;
        };
        *level = DepthLevel {
            price,
            aggregate_qty,
            order_count: order_count as u32,
        };
    }
    true
}

fn log_depth(depth: &Depth) {
    let precision = f64::from(PRECISION);
    let mut bid = Some(0);
    let mut ask = Some(0);
    println!("----------BID----------    ----------ASK----------");
    while bid.is_some() || ask.is_some() {
        match bid.map(|i| (i, &depth.bids[i])) {
            Some((i, level)) if level.order_count != 0 => {
                print!(
                    "{:8.2} {:9} [{:2}]",
                    level.price as f64 / precision,
                    level.aggregate_qty,
                    level.order_count
                );
                bid = (i + 1 < DEPTH_SIZE).then_some(i + 1);
            }
            _ => {
                // Blank lines
                print!("{:23}", "");
                bid = None;
            }
        }

        match ask.map(|i| (i, &depth.asks[i])) {
            Some((i, level)) if level.order_count != 0 => {
                println!(
                    "    {:8.2} {:9} [{:2}]",
                    level.price as f64 / precision,
                    level.aggregate_qty,
                    level.order_count
                );
                ask = (i + 1 < DEPTH_SIZE).then_some(i + 1);
            }
            _ => {
                // Newline
                println!();
                ask = None;
            }
        }
    }
}

fn handle_trade_message(symbol: &str, seq_num: u64, timestamp: u64, msg: &FieldSet) -> bool {
    // Get trade fields
    let Some(qty) = msg.get_uint(ID_QTY) else {
        println!("Could not qty from trade msg");
        return false;
    };
    let Some(cost) = msg.get_uint(ID_COST) else {
        println!("Could not get cost from trade msg");
        return false;
    };

    let price = cost as f64 / (qty as f64 * f64::from(PRECISION));
    println!("{timestamp} Got trade msg {seq_num} for symbol {symbol}: {qty}@{price}");
    true
}
