//! The exchange: one order book per symbol.

use std::collections::BTreeMap;
use std::rc::Rc;

use liquibook::{OrderId, Side};

use crate::depth_feed_publisher::DepthFeedPublisher;
use crate::example_order_book::{new_order_book, ExampleOrderBook};
use crate::order::Order;

pub struct Exchange {
    order_books: BTreeMap<String, ExampleOrderBook>,
    depth_listener: Rc<DepthFeedPublisher>,
    trade_listener: Rc<DepthFeedPublisher>,
    next_order_id: OrderId,
}

impl Exchange {
    pub fn new(
        depth_listener: Rc<DepthFeedPublisher>,
        trade_listener: Rc<DepthFeedPublisher>,
    ) -> Self {
        Self {
            order_books: BTreeMap::new(),
            depth_listener,
            trade_listener,
            next_order_id: 0,
        }
    }

    /// Permanently add an order book to the exchange.
    pub fn add_order_book(&mut self, symbol: &str) {
        let book = new_order_book(
            symbol,
            Rc::clone(&self.depth_listener),
            Rc::clone(&self.trade_listener),
        );
        self.order_books.entry(symbol.to_string()).or_insert(book);
    }

    /// Handle an incoming order. Listeners are called before this returns.
    pub fn add_order(&mut self, symbol: &str, order: &Order) {
        if let Some(book) = self.order_books.get_mut(symbol) {
            self.next_order_id += 1;
            let side = if order.is_buy() { Side::Buy } else { Side::Sell };
            book.add(&liquibook::Order::limit(
                self.next_order_id,
                side,
                order.price(),
                order.order_qty(),
            ));
        }
    }
}
