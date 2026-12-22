//! Commands, orders and events of the spot matching engine.

use super::filters::SymbolConfig;
use crate::types::{OrderId, Price, Quantity, Side};

pub type AccountId = u64;
pub type ListId = u64;
pub type Seq = u64;
pub type TradeId = u64;
/// Supplied with every command by the sequencer; the engine never reads a clock.
pub type Timestamp = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum OrderType {
    Limit,
    /// Post-only: rejected if it would trade on entry.
    LimitMaker,
    /// Never rests: the unfilled remainder expires.
    Market,
    /// Market order once the last price reaches the stop price.
    StopLoss,
    StopLossLimit,
    TakeProfit,
    TakeProfitLimit,
}

impl OrderType {
    pub fn is_conditional(self) -> bool {
        matches!(
            self,
            Self::StopLoss | Self::StopLossLimit | Self::TakeProfit | Self::TakeProfitLimit
        )
    }

    pub fn has_limit_price(self) -> bool {
        matches!(
            self,
            Self::Limit | Self::LimitMaker | Self::StopLossLimit | Self::TakeProfitLimit
        )
    }

    /// The type a conditional order becomes once triggered.
    pub fn triggered(self) -> Self {
        match self {
            Self::StopLoss | Self::TakeProfit => Self::Market,
            Self::StopLossLimit | Self::TakeProfitLimit => Self::Limit,
            other => other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TimeInForce {
    Gtc,
    Ioc,
    Fok,
}

/// Self-trade prevention, applied with the taker's mode when the taker and
/// a maker belong to the same account.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum StpMode {
    None,
    ExpireTaker,
    ExpireMaker,
    ExpireBoth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CancelReplaceMode {
    /// Place the new order only if the cancel succeeds. The new order is
    /// validated first; if it is invalid nothing is cancelled.
    StopOnFailure,
    /// Place the new order whether or not the cancel succeeds.
    AllowFailure,
}

/// An order request. Prices are in quote minor units per whole base unit;
/// quantities are in base minor units (see `SymbolConfig::qty_scale`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NewOrder {
    /// Unique among the open orders of the symbol.
    pub id: OrderId,
    pub account: AccountId,
    pub side: Side,
    pub order_type: OrderType,
    pub tif: TimeInForce,
    /// Limit price; 0 for market and stop-market types.
    pub price: Price,
    /// Base quantity; 0 when `quote_qty` is used.
    pub qty: Quantity,
    /// Market orders only: quote amount to spend (buy) or receive (sell).
    pub quote_qty: u64,
    /// Trigger price of a conditional order. For a trailing order it is the
    /// activation price, or 0 to activate immediately.
    pub stop_price: Price,
    /// Trailing distance in basis points; 0 for a fixed stop.
    pub trailing_delta: u32,
    /// Displayed quantity of an iceberg order; 0 for a fully displayed order.
    pub iceberg_qty: Quantity,
    pub stp: StpMode,
    /// Caller's own order reference, echoed in `Accepted` and `OrderInfo`.
    pub client_order_id: u64,
    /// Opaque caller data, e.g. a gateway session or trace id.
    pub user_data: u64,
}

impl NewOrder {
    pub fn new(id: OrderId, account: AccountId, side: Side, order_type: OrderType) -> Self {
        Self {
            id,
            account,
            side,
            order_type,
            tif: TimeInForce::Gtc,
            price: 0,
            qty: 0,
            quote_qty: 0,
            stop_price: 0,
            trailing_delta: 0,
            iceberg_qty: 0,
            stp: StpMode::None,
            client_order_id: 0,
            user_data: 0,
        }
    }

    pub fn limit(id: OrderId, account: AccountId, side: Side, price: Price, qty: Quantity) -> Self {
        Self {
            price,
            qty,
            ..Self::new(id, account, side, OrderType::Limit)
        }
    }

    pub fn limit_maker(
        id: OrderId,
        account: AccountId,
        side: Side,
        price: Price,
        qty: Quantity,
    ) -> Self {
        Self {
            price,
            qty,
            ..Self::new(id, account, side, OrderType::LimitMaker)
        }
    }

    pub fn market(id: OrderId, account: AccountId, side: Side, qty: Quantity) -> Self {
        Self {
            qty,
            ..Self::new(id, account, side, OrderType::Market)
        }
    }

    pub fn market_quote(id: OrderId, account: AccountId, side: Side, quote_qty: u64) -> Self {
        Self {
            quote_qty,
            ..Self::new(id, account, side, OrderType::Market)
        }
    }

    pub fn stop_loss(
        id: OrderId,
        account: AccountId,
        side: Side,
        stop_price: Price,
        qty: Quantity,
    ) -> Self {
        Self {
            stop_price,
            qty,
            ..Self::new(id, account, side, OrderType::StopLoss)
        }
    }

    pub fn stop_loss_limit(
        id: OrderId,
        account: AccountId,
        side: Side,
        stop_price: Price,
        price: Price,
        qty: Quantity,
    ) -> Self {
        Self {
            stop_price,
            price,
            qty,
            ..Self::new(id, account, side, OrderType::StopLossLimit)
        }
    }

    pub fn take_profit(
        id: OrderId,
        account: AccountId,
        side: Side,
        stop_price: Price,
        qty: Quantity,
    ) -> Self {
        Self {
            stop_price,
            qty,
            ..Self::new(id, account, side, OrderType::TakeProfit)
        }
    }

    pub fn take_profit_limit(
        id: OrderId,
        account: AccountId,
        side: Side,
        stop_price: Price,
        price: Price,
        qty: Quantity,
    ) -> Self {
        Self {
            stop_price,
            price,
            qty,
            ..Self::new(id, account, side, OrderType::TakeProfitLimit)
        }
    }

    pub fn with_tif(mut self, tif: TimeInForce) -> Self {
        self.tif = tif;
        self
    }

    pub fn with_stp(mut self, stp: StpMode) -> Self {
        self.stp = stp;
        self
    }

    pub fn with_iceberg(mut self, iceberg_qty: Quantity) -> Self {
        self.iceberg_qty = iceberg_qty;
        self
    }

    pub fn with_trailing_delta(mut self, bps: u32) -> Self {
        self.trailing_delta = bps;
        self
    }

    pub fn with_client_order_id(mut self, client_order_id: u64) -> Self {
        self.client_order_id = client_order_id;
        self
    }

    pub fn with_user_data(mut self, user_data: u64) -> Self {
        self.user_data = user_data;
        self
    }

    /// Conditional orders that trigger when the last price rises to the stop
    /// price: buy stop-loss and sell take-profit. The others trigger when it
    /// falls to the stop price.
    pub(crate) fn triggers_on_rise(&self) -> bool {
        match self.order_type {
            OrderType::StopLoss | OrderType::StopLossLimit => self.side == Side::Buy,
            _ => self.side == Side::Sell,
        }
    }
}

/// Trading phase of the symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TradingStatus {
    /// Continuous trading.
    Normal,
    /// Cancels only: new orders, amends and order lists are rejected.
    CancelOnly,
    /// Nothing but status and configuration changes is accepted.
    Halted,
    /// Call auction: GTC limit orders rest without matching, so the book may
    /// cross; switching to `Normal` uncrosses it at a single price.
    Auction,
}

/// An input to the engine. Commands are applied strictly in sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Command {
    New(NewOrder),
    Cancel {
        id: OrderId,
    },
    /// Cancel the open orders of one account, or of every account.
    CancelAll {
        account: Option<AccountId>,
    },
    /// Reduce an order's total quantity, keeping its time priority.
    Amend {
        id: OrderId,
        new_qty: Quantity,
    },
    CancelReplace {
        cancel_id: OrderId,
        mode: CancelReplaceMode,
        order: NewOrder,
    },
    /// One-cancels-the-other: once a leg trades or triggers, the other is cancelled.
    Oco {
        list_id: ListId,
        above: NewOrder,
        below: NewOrder,
    },
    /// One-triggers-the-other: `pending` is placed once `working` is filled.
    Oto {
        list_id: ListId,
        working: NewOrder,
        pending: NewOrder,
    },
    /// One-triggers-OCO: an OCO pair is placed once `working` is filled.
    Otoco {
        list_id: ListId,
        working: NewOrder,
        above: NewOrder,
        below: NewOrder,
    },
    /// Change the trading phase. Leaving an auction for `Normal` uncrosses
    /// the book.
    SetStatus(TradingStatus),
    /// Replace the symbol rules. Open orders are kept as they are;
    /// `qty_scale` cannot change.
    UpdateConfig(SymbolConfig),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum RejectReason {
    DuplicateId,
    DuplicateListId,
    UnknownOrder,
    InvalidQuantity,
    InvalidPrice,
    InvalidStopPrice,
    InvalidTimeInForce,
    InvalidIceberg,
    InvalidTrailingDelta,
    InvalidOrderList,
    PriceFilter,
    LotSize,
    MarketLotSize,
    MinNotional,
    MaxNotional,
    PercentPrice,
    IcebergParts,
    MaxNumOrders,
    /// A post-only order would trade on entry.
    WouldTake,
    /// A stop order's condition is already met.
    WouldTriggerImmediately,
    InvalidAmendQty,
    NotAmendable,
    /// Cancel-replace in stop-on-failure mode and the cancel failed.
    CancelFailed,
    /// Not allowed in the current trading status.
    TradingStatus,
    /// `UpdateConfig` with invalid rules or a different `qty_scale`.
    InvalidConfig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CancelReason {
    User,
    CancelAll,
    CancelReplace,
    /// Cancelled by its order list, e.g. the other leg of an OCO traded.
    OrderList,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ExpireReason {
    ImmediateOrCancel,
    FillOrKill,
    /// A market order ran out of liquidity.
    Market,
    SelfTrade,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ListStatus {
    ExecStarted,
    AllDone,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum EventKind {
    /// The order passed validation; it is now matching, resting or (for a
    /// conditional order) waiting for its trigger.
    Accepted {
        id: OrderId,
        account: AccountId,
        side: Side,
        order_type: OrderType,
        price: Price,
        qty: Quantity,
        quote_qty: u64,
        stop_price: Price,
        client_order_id: u64,
        user_data: u64,
    },
    Rejected {
        id: OrderId,
        reason: RejectReason,
    },
    Trade {
        trade_id: TradeId,
        price: Price,
        qty: Quantity,
        taker_side: Side,
        taker: OrderId,
        maker: OrderId,
        taker_account: AccountId,
        maker_account: AccountId,
        /// Exactly `price * qty`; the quote amount is `notional / qty_scale`.
        notional: u128,
        /// Open quantity of the taker after this trade; 0 for a market
        /// order sized in quote quantity.
        taker_open: Quantity,
        /// Open quantity of the maker after this trade.
        maker_open: Quantity,
    },
    /// Terminal: the order's whole quantity traded.
    Filled {
        id: OrderId,
    },
    /// Terminal.
    Canceled {
        id: OrderId,
        open_qty: Quantity,
        reason: CancelReason,
    },
    /// Terminal. `open_qty` is 0 for market orders sized in quote quantity.
    Expired {
        id: OrderId,
        open_qty: Quantity,
        reason: ExpireReason,
    },
    /// A conditional order's trigger fired; its matching events follow.
    Triggered {
        id: OrderId,
    },
    Amended {
        id: OrderId,
        new_qty: Quantity,
        open_qty: Quantity,
    },
    CancelRejected {
        id: OrderId,
        reason: RejectReason,
    },
    AmendRejected {
        id: OrderId,
        reason: RejectReason,
    },
    ListStatus {
        list_id: ListId,
        status: ListStatus,
    },
    /// Displayed quantity and order count at a price level after the
    /// command; a quantity of 0 removes the level.
    Depth {
        side: Side,
        price: Price,
        qty: u128,
        count: u32,
    },
    StatusChanged {
        status: TradingStatus,
    },
    ConfigUpdated,
    /// A `SetStatus` or `UpdateConfig` command, or a `CancelAll` while
    /// halted, was refused.
    ControlRejected {
        reason: RejectReason,
    },
    /// An auction uncrossed at `price`, executing `qty`; its trades precede
    /// this event. In auction trades the buy order is reported as the taker.
    AuctionUncross {
        price: Price,
        qty: u128,
    },
}

/// An engine output. `seq` increases by one with every event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Event {
    pub seq: Seq,
    pub ts: Timestamp,
    pub kind: EventKind,
}
