use crate::types::{OrderId, Price, Quantity, Side};

/// A state change produced by an order book operation.
///
/// Events carry the side and price of the orders they concern, so a consumer
/// such as [`DepthBook`](crate::DepthBook) can maintain aggregates without
/// looking the orders up again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The order was accepted; `filled_qty` of `qty` was matched on entry.
    Accept {
        id: OrderId,
        side: Side,
        price: Price,
        qty: Quantity,
        filled_qty: Quantity,
    },
    /// A stop order was accepted and is waiting for its stop price.
    AcceptStop { id: OrderId },
    /// A stop order's stop price was reached. Its matching events follow.
    TriggerStop {
        id: OrderId,
        side: Side,
        price: Price,
        qty: Quantity,
    },
    Reject { id: OrderId, reason: &'static str },
    /// A trade between the inbound order and a resting order.
    Fill {
        inbound: OrderId,
        inbound_side: Side,
        /// Limit price of the inbound order, or 0 for a market order.
        inbound_price: Price,
        matched: OrderId,
        /// Limit price of the resting order, or 0 for a market order.
        matched_price: Price,
        qty: Quantity,
        /// Execution price.
        price: Price,
        inbound_filled: bool,
        matched_filled: bool,
    },
    /// A resting order was removed with `open_qty` unfilled.
    Cancel {
        id: OrderId,
        side: Side,
        /// Price the order was resting at.
        price: Price,
        open_qty: Quantity,
    },
    /// A stop order was removed before it was triggered.
    CancelStop { id: OrderId },
    /// The unfilled remainder of an immediate-or-cancel order was dropped.
    /// The remainder never rested on the book.
    Expire {
        id: OrderId,
        side: Side,
        price: Price,
        open_qty: Quantity,
    },
    CancelReject { id: OrderId, reason: &'static str },
    /// A resting order was changed. `open_qty` and `price` are the values
    /// before the change; `size_delta` is the applied change to the open
    /// quantity and `new_price` the price after it.
    Replace {
        id: OrderId,
        side: Side,
        price: Price,
        open_qty: Quantity,
        size_delta: i64,
        new_price: Price,
    },
    ReplaceReject { id: OrderId, reason: &'static str },
    /// Emitted once at the end of every operation that changed the book.
    BookUpdate,
}

/// Receives the events of each operation once the book is consistent again.
pub trait Listener {
    fn on_event(&mut self, event: &Event);
}

impl Listener for () {
    #[inline]
    fn on_event(&mut self, _event: &Event) {}
}

impl Listener for Vec<Event> {
    #[inline]
    fn on_event(&mut self, event: &Event) {
        self.push(*event);
    }
}

/// Deliver events to two listeners, in order.
impl<A: Listener, B: Listener> Listener for (A, B) {
    #[inline]
    fn on_event(&mut self, event: &Event) {
        self.0.on_event(event);
        self.1.on_event(event);
    }
}
