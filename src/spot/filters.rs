//! Symbol trading rules, modelled on the Binance spot filters.

use super::types::{NewOrder, OrderType, RejectReason, TimeInForce};
use crate::types::{Price, Quantity, Side};

/// Allowed price band relative to the last trade price, in basis points
/// (10000 = 1x), as in `PERCENT_PRICE_BY_SIDE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PercentPrice {
    pub bid_up_bps: u32,
    pub bid_down_bps: u32,
    pub ask_up_bps: u32,
    pub ask_down_bps: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SymbolConfig {
    /// Base minor units per whole base unit: the notional of `qty` at
    /// `price` is `price * qty / qty_scale` quote minor units.
    pub qty_scale: u64,
    /// `PRICE_FILTER`; applies to limit and stop prices.
    pub min_price: Price,
    pub max_price: Price,
    pub tick_size: Price,
    /// `LOT_SIZE`.
    pub min_qty: Quantity,
    pub max_qty: Quantity,
    pub step_size: Quantity,
    /// `MARKET_LOT_SIZE`; applies to market and stop-market orders.
    pub market_min_qty: Quantity,
    pub market_max_qty: Quantity,
    pub market_step_size: Quantity,
    /// `NOTIONAL`, in quote minor units; `max_notional` 0 means unlimited.
    pub min_notional: u64,
    pub max_notional: u64,
    /// Check market orders against the notional limits using the last price.
    pub apply_notional_to_market: bool,
    pub percent_price: Option<PercentPrice>,
    /// `ICEBERG_PARTS`; 0 disables iceberg orders.
    pub iceberg_parts: u32,
    /// `MAX_NUM_ORDERS` per account, counting resting and conditional
    /// orders; 0 means unlimited.
    pub max_num_orders: u32,
    /// `TRAILING_DELTA` bounds in basis points; `max_trailing_delta` 0
    /// disables trailing orders.
    pub min_trailing_delta: u32,
    pub max_trailing_delta: u32,
    /// Emit `EventKind::Depth` for every price level a command changed.
    pub emit_depth: bool,
}

impl Default for SymbolConfig {
    fn default() -> Self {
        Self {
            qty_scale: 1,
            min_price: 1,
            max_price: Price::MAX,
            tick_size: 1,
            min_qty: 1,
            max_qty: Quantity::MAX,
            step_size: 1,
            market_min_qty: 1,
            market_max_qty: Quantity::MAX,
            market_step_size: 1,
            min_notional: 0,
            max_notional: 0,
            apply_notional_to_market: false,
            percent_price: None,
            iceberg_parts: 10,
            max_num_orders: 0,
            min_trailing_delta: 10,
            max_trailing_delta: 2000,
            emit_depth: true,
        }
    }
}

impl SymbolConfig {
    pub fn check(&self) -> Result<(), &'static str> {
        if self.qty_scale == 0 {
            return Err("qty_scale must be positive");
        }
        if self.tick_size == 0 || self.step_size == 0 || self.market_step_size == 0 {
            return Err("tick and step sizes must be positive");
        }
        if self.min_price == 0 || self.min_price > self.max_price {
            return Err("invalid price range");
        }
        if self.min_qty == 0 || self.min_qty > self.max_qty {
            return Err("invalid quantity range");
        }
        if self.market_min_qty == 0 || self.market_min_qty > self.market_max_qty {
            return Err("invalid market quantity range");
        }
        if self.min_trailing_delta > self.max_trailing_delta || self.max_trailing_delta >= 10_000 {
            return Err("invalid trailing delta range");
        }
        Ok(())
    }

    pub(crate) fn valid_price(&self, price: Price) -> bool {
        price >= self.min_price
            && price <= self.max_price
            && (price - self.min_price).is_multiple_of(self.tick_size)
    }

    pub(crate) fn valid_lot(&self, qty: Quantity, market: bool) -> bool {
        let (min, max, step) = if market {
            (
                self.market_min_qty,
                self.market_max_qty,
                self.market_step_size,
            )
        } else {
            (self.min_qty, self.max_qty, self.step_size)
        };
        qty >= min && qty <= max && (qty - min).is_multiple_of(step)
    }

    /// `price * qty` against the notional limits, exactly.
    fn check_notional(&self, price: Price, qty: Quantity) -> Result<(), RejectReason> {
        let value = price as u128 * qty as u128;
        let scale = self.qty_scale as u128;
        if value < self.min_notional as u128 * scale {
            return Err(RejectReason::MinNotional);
        }
        if self.max_notional != 0 && value > self.max_notional as u128 * scale {
            return Err(RejectReason::MaxNotional);
        }
        Ok(())
    }

    fn check_quote(&self, quote: u64) -> Result<(), RejectReason> {
        if quote < self.min_notional {
            return Err(RejectReason::MinNotional);
        }
        if self.max_notional != 0 && quote > self.max_notional {
            return Err(RejectReason::MaxNotional);
        }
        Ok(())
    }

    fn check_percent_price(
        &self,
        side: Side,
        price: Price,
        last: Option<Price>,
    ) -> Result<(), RejectReason> {
        let (Some(band), Some(last)) = (self.percent_price, last) else {
            return Ok(());
        };
        let (up, down) = match side {
            Side::Buy => (band.bid_up_bps, band.bid_down_bps),
            Side::Sell => (band.ask_up_bps, band.ask_down_bps),
        };
        let p = price as u128 * 10_000;
        let last = last as u128;
        if p > last * up as u128 || p < last * down as u128 {
            return Err(RejectReason::PercentPrice);
        }
        Ok(())
    }

    /// Checks that depend only on the order and the last price.
    pub(crate) fn validate(&self, o: &NewOrder, last: Option<Price>) -> Result<(), RejectReason> {
        let ty = o.order_type;
        // Market and stop-market orders are sized by the market lot.
        let market_sized = ty.triggered() == OrderType::Market;

        if ty == OrderType::Market {
            if o.price != 0 {
                return Err(RejectReason::InvalidPrice);
            }
            if o.iceberg_qty != 0 {
                return Err(RejectReason::InvalidIceberg);
            }
            if (o.qty == 0) == (o.quote_qty == 0) {
                return Err(RejectReason::InvalidQuantity);
            }
        } else if o.quote_qty != 0 || o.qty == 0 {
            return Err(RejectReason::InvalidQuantity);
        }

        if ty.has_limit_price() {
            if o.price == 0 {
                return Err(RejectReason::InvalidPrice);
            }
            if !self.valid_price(o.price) {
                return Err(RejectReason::PriceFilter);
            }
        } else if o.price != 0 {
            return Err(RejectReason::InvalidPrice);
        }

        if ty == OrderType::LimitMaker && o.tif != TimeInForce::Gtc {
            return Err(RejectReason::InvalidTimeInForce);
        }

        if ty.is_conditional() {
            if o.trailing_delta == 0 {
                if o.stop_price == 0 {
                    return Err(RejectReason::InvalidStopPrice);
                }
            } else if self.max_trailing_delta == 0
                || o.trailing_delta < self.min_trailing_delta
                || o.trailing_delta > self.max_trailing_delta
            {
                return Err(RejectReason::InvalidTrailingDelta);
            }
            if o.stop_price != 0 && !self.valid_price(o.stop_price) {
                return Err(RejectReason::InvalidStopPrice);
            }
        } else if o.stop_price != 0 || o.trailing_delta != 0 {
            return Err(RejectReason::InvalidStopPrice);
        }

        if o.qty != 0 && !self.valid_lot(o.qty, market_sized) {
            return Err(if market_sized {
                RejectReason::MarketLotSize
            } else {
                RejectReason::LotSize
            });
        }

        if o.iceberg_qty != 0 {
            if !ty.has_limit_price() || o.tif != TimeInForce::Gtc {
                return Err(RejectReason::InvalidIceberg);
            }
            if o.iceberg_qty >= o.qty || !self.valid_lot(o.iceberg_qty, false) {
                return Err(RejectReason::InvalidIceberg);
            }
            if self.iceberg_parts == 0 || o.qty.div_ceil(o.iceberg_qty) > self.iceberg_parts as u64
            {
                return Err(RejectReason::IcebergParts);
            }
        }

        if ty.has_limit_price() {
            self.check_notional(o.price, o.qty)?;
            self.check_percent_price(o.side, o.price, last)?;
        } else if self.apply_notional_to_market {
            if o.quote_qty != 0 {
                self.check_quote(o.quote_qty)?;
            } else {
                // Stop-market orders are estimated at their stop price.
                let reference = if ty == OrderType::Market {
                    last
                } else {
                    Some(o.stop_price)
                };
                if let Some(price) = reference.filter(|p| *p != 0) {
                    self.check_notional(price, o.qty)?;
                }
            }
        }
        Ok(())
    }
}
