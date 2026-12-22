use std::ops::BitOr;

pub type Price = u64;
pub type Quantity = u64;
pub type OrderId = u64;

/// Price used for market orders, which match any contra price.
pub const MARKET_ORDER_PRICE: Price = 0;
/// Passed to `OrderBook::replace` to keep the current price.
pub const PRICE_UNCHANGED: Price = 0;
/// Passed to `OrderBook::replace` to keep the current size.
pub const SIZE_UNCHANGED: i64 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Side {
    Buy,
    Sell,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OrderConditions(u8);

impl OrderConditions {
    pub const NONE: Self = Self(0);
    pub const ALL_OR_NONE: Self = Self(1);
    pub const IMMEDIATE_OR_CANCEL: Self = Self(1 << 1);
    pub const FILL_OR_KILL: Self = Self(1 | 1 << 1);

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

impl BitOr for OrderConditions {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// An order as submitted to the book.
///
/// `id` must be unique among orders resting in the same book; it is how
/// events refer back to the application's own order records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Order {
    pub id: OrderId,
    pub side: Side,
    /// Limit price, or `MARKET_ORDER_PRICE` for a market order.
    pub price: Price,
    pub qty: Quantity,
    /// Hold the order off the market until the market price reaches this
    /// price (at or above for a buy, at or below for a sell); 0 for none.
    pub stop_price: Price,
    pub conditions: OrderConditions,
}

impl Order {
    pub fn limit(id: OrderId, side: Side, price: Price, qty: Quantity) -> Self {
        Self {
            id,
            side,
            price,
            qty,
            stop_price: 0,
            conditions: OrderConditions::NONE,
        }
    }

    pub fn market(id: OrderId, side: Side, qty: Quantity) -> Self {
        Self::limit(id, side, MARKET_ORDER_PRICE, qty)
    }

    pub fn with_conditions(mut self, conditions: OrderConditions) -> Self {
        self.conditions = conditions;
        self
    }

    pub fn with_stop_price(mut self, stop_price: Price) -> Self {
        self.stop_price = stop_price;
        self
    }

    #[inline]
    pub fn all_or_none(&self) -> bool {
        self.conditions.contains(OrderConditions::ALL_OR_NONE)
    }

    #[inline]
    pub fn immediate_or_cancel(&self) -> bool {
        self.conditions
            .contains(OrderConditions::IMMEDIATE_OR_CANCEL)
    }

    #[inline]
    pub fn is_buy(&self) -> bool {
        self.side == Side::Buy
    }

    #[inline]
    pub fn is_limit(&self) -> bool {
        self.price != MARKET_ORDER_PRICE
    }
}
