//! Turns trades and depth changes into FAST messages for the subscribers.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use liquibook::{Depth, DepthLevel, Quantity};

use crate::depth_feed_connection::DepthFeedConnection;
use crate::example_order_book::DEPTH_SIZE;
use crate::fast::{FieldSet, Value};
use crate::template_consumer::{
    ID_ASKS, ID_BIDS, ID_COST, ID_LEVEL_NUM, ID_ORDER_COUNT, ID_PRICE, ID_QTY, ID_SIZE, ID_SYMBOL,
    ID_TIMESTAMP,
};

#[derive(Default)]
pub struct DepthFeedPublisher {
    connection: Option<Arc<DepthFeedConnection>>,
}

impl DepthFeedPublisher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_connection(&mut self, connection: Arc<DepthFeedConnection>) {
        self.connection = Some(connection);
    }

    fn connection(&self) -> &DepthFeedConnection {
        self.connection.as_ref().expect("connection not set")
    }

    /// Publish a trade. `cost` is quantity times price.
    pub fn on_trade(&self, symbol: &str, qty: Quantity, cost: u64) {
        let mut message = FieldSet::new();
        println!("Got trade for {symbol} qty {qty} cost {cost}");
        build_trade_message(&mut message, symbol, qty, cost);
        self.connection().send_trade(&mut message);
    }

    /// Publish the changed levels, or every level to subscribers that have
    /// not had this symbol yet.
    pub fn on_depth_change(&self, symbol: &str, depth: &Depth<DEPTH_SIZE>) {
        let mut message = FieldSet::new();
        build_depth_message(&mut message, symbol, depth, false);
        if !self.connection().send_incr_update(symbol, &mut message) {
            let mut full_message = FieldSet::new();
            build_depth_message(&mut full_message, symbol, depth, true);
            self.connection().send_full_update(symbol, &mut full_message);
        }
    }
}

fn build_trade_message(message: &mut FieldSet, symbol: &str, qty: Quantity, cost: u64) {
    message.add_field(ID_TIMESTAMP, uint32(time_stamp().into()));
    message.add_field(ID_SYMBOL, Value::Ascii(symbol.to_string()));
    message.add_field(ID_QTY, uint32(qty));
    message.add_field(ID_COST, uint32(cost));
}

fn build_depth_message(
    message: &mut FieldSet,
    symbol: &str,
    depth: &Depth<DEPTH_SIZE>,
    full_message: bool,
) {
    message.add_field(ID_TIMESTAMP, uint32(time_stamp().into()));
    message.add_field(ID_SYMBOL, Value::Ascii(symbol.to_string()));

    let last_published_change = depth.last_published_change();
    let changed_levels = |levels: &[DepthLevel]| -> Vec<FieldSet> {
        levels
            .iter()
            .enumerate()
            .filter(|(_, level)| full_message || level.changed_since(last_published_change))
            .map(|(index, level)| build_depth_level(level, index))
            .collect()
    };
    let bids = changed_levels(depth.bid_levels());
    let asks = changed_levels(depth.ask_levels());
    println!(
        "Encoding {} depth message for symbol {} with {} bids, {} asks",
        if full_message { "full" } else { "incr" },
        symbol,
        bids.len(),
        asks.len()
    );
    message.add_field(ID_BIDS, Value::Sequence(bids));
    message.add_field(ID_ASKS, Value::Sequence(asks));
}

fn build_depth_level(level: &DepthLevel, level_index: usize) -> FieldSet {
    let mut level_fields = FieldSet::new();
    level_fields.add_field(ID_LEVEL_NUM, Value::UInt(u64::from(level_index as u8)));
    level_fields.add_field(ID_ORDER_COUNT, uint32(level.order_count().into()));
    level_fields.add_field(ID_PRICE, uint32(level.price()));
    level_fields.add_field(ID_SIZE, uint32(level.aggregate_qty()));
    level_fields
}

/// A `uInt32` field value, truncated like the C++ `FieldUInt32::create`.
fn uint32(v: u64) -> Value {
    Value::UInt(u64::from(v as u32))
}

fn time_stamp() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32)
}
