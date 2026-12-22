//! The example's order: a side, a price in dollars and a quantity.

use liquibook::{Price, Quantity};

/// Book prices are in cents.
pub const PRECISION: u8 = 100;

pub struct Order {
    is_buy: bool,
    price: f64,
    qty: Quantity,
}

impl Order {
    pub fn new(buy: bool, price: f64, qty: Quantity) -> Self {
        Self {
            is_buy: buy,
            price,
            qty,
        }
    }

    pub fn is_buy(&self) -> bool {
        self.is_buy
    }

    pub fn order_qty(&self) -> Quantity {
        self.qty
    }

    /// The price in book units, truncated as in the C++ example.
    pub fn price(&self) -> Price {
        (self.price * f64::from(PRECISION)) as Price
    }
}
