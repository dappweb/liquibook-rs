//! The example's order book: a liquibook `OrderBook` with depth tracking,
//! whose trades and depth changes go to the feed publisher under the book's
//! symbol.

use std::rc::Rc;

use liquibook::{Depth, DepthBook, DepthListener, Event, Listener, OrderBook};

use crate::depth_feed_publisher::DepthFeedPublisher;

/// Number of depth levels tracked per side.
pub const DEPTH_SIZE: usize = 5;

pub type ExampleOrderBook = OrderBook<(TradeFeed, DepthBook<DEPTH_SIZE, DepthFeed>)>;

pub fn new_order_book(
    symbol: &str,
    depth_listener: Rc<DepthFeedPublisher>,
    trade_listener: Rc<DepthFeedPublisher>,
) -> ExampleOrderBook {
    let trades = TradeFeed {
        symbol: symbol.to_string(),
        listener: trade_listener,
    };
    let depth = DepthBook::with_listener(DepthFeed {
        symbol: symbol.to_string(),
        listener: depth_listener,
    });
    OrderBook::with_listener(symbol, (trades, depth))
}

/// Reports every fill as a trade.
pub struct TradeFeed {
    symbol: String,
    listener: Rc<DepthFeedPublisher>,
}

impl Listener for TradeFeed {
    fn on_event(&mut self, event: &Event) {
        if let Event::Fill { qty, price, .. } = *event {
            self.listener.on_trade(&self.symbol, qty, qty * price);
        }
    }
}

/// Reports depth changes.
pub struct DepthFeed {
    symbol: String,
    listener: Rc<DepthFeedPublisher>,
}

impl DepthListener<DEPTH_SIZE> for DepthFeed {
    fn on_depth_change(&mut self, depth: &Depth<DEPTH_SIZE>) {
        self.listener.on_depth_change(&self.symbol, depth);
    }
}
