//! Order matching engine, ported from the C++ Liquibook library.
//!
//! The book matches inbound orders against resting orders using
//! price-time priority and reports every state change as an [`Event`]
//! delivered to a [`Listener`] after each operation completes.
//!
//! [`DepthBook`] is a [`Listener`] that maintains aggregated depth
//! (the best `SIZE` levels per side) and publishes depth and BBO changes.

mod depth;
mod event;
#[cfg(feature = "ffi")]
pub mod ffi;
mod order_book;
pub mod spot;
mod types;

pub use depth::{ChangeId, Depth, DepthBook, DepthLevel, DepthListener};
pub use event::{Event, Listener};
pub use order_book::{OrderBook, RestingOrder};
pub use types::{
    Order, OrderConditions, OrderId, Price, Quantity, Side, MARKET_ORDER_PRICE, PRICE_UNCHANGED,
    SIZE_UNCHANGED,
};
