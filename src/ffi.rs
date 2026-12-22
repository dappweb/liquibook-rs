//! C ABI for the spot engine, enabled by the `ffi` feature. The matching C
//! declarations are in `include/liquibook_spot.h`.
//!
//! Every function takes the engine handle returned by `lqb_spot_new` or
//! `lqb_spot_restore`; a handle must not be used from two threads at once.
//! Events and byte buffers handed out by a call stay valid until the next
//! call on the same handle.

use std::ptr;
use std::slice;

use crate::spot::*;
use crate::types::Side;

pub const LQB_OK: i32 = 0;
pub const LQB_ERR_NULL: i32 = -1;
pub const LQB_ERR_INVALID: i32 = -2;
pub const LQB_ERR_DECODE: i32 = -3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LqbSymbolConfig {
    pub qty_scale: u64,
    pub min_price: u64,
    pub max_price: u64,
    pub tick_size: u64,
    pub min_qty: u64,
    pub max_qty: u64,
    pub step_size: u64,
    pub market_min_qty: u64,
    pub market_max_qty: u64,
    pub market_step_size: u64,
    pub min_notional: u64,
    pub max_notional: u64,
    pub bid_up_bps: u32,
    pub bid_down_bps: u32,
    pub ask_up_bps: u32,
    pub ask_down_bps: u32,
    pub iceberg_parts: u32,
    pub max_num_orders: u32,
    pub min_trailing_delta: u32,
    pub max_trailing_delta: u32,
    pub apply_notional_to_market: u8,
    /// Non-zero enables the percent price band given by the `*_bps` fields.
    pub has_percent_price: u8,
    pub emit_depth: u8,
}

impl From<&SymbolConfig> for LqbSymbolConfig {
    fn from(c: &SymbolConfig) -> Self {
        let band = c.percent_price.unwrap_or(PercentPrice {
            bid_up_bps: 0,
            bid_down_bps: 0,
            ask_up_bps: 0,
            ask_down_bps: 0,
        });
        Self {
            qty_scale: c.qty_scale,
            min_price: c.min_price,
            max_price: c.max_price,
            tick_size: c.tick_size,
            min_qty: c.min_qty,
            max_qty: c.max_qty,
            step_size: c.step_size,
            market_min_qty: c.market_min_qty,
            market_max_qty: c.market_max_qty,
            market_step_size: c.market_step_size,
            min_notional: c.min_notional,
            max_notional: c.max_notional,
            bid_up_bps: band.bid_up_bps,
            bid_down_bps: band.bid_down_bps,
            ask_up_bps: band.ask_up_bps,
            ask_down_bps: band.ask_down_bps,
            iceberg_parts: c.iceberg_parts,
            max_num_orders: c.max_num_orders,
            min_trailing_delta: c.min_trailing_delta,
            max_trailing_delta: c.max_trailing_delta,
            apply_notional_to_market: c.apply_notional_to_market as u8,
            has_percent_price: c.percent_price.is_some() as u8,
            emit_depth: c.emit_depth as u8,
        }
    }
}

impl From<&LqbSymbolConfig> for SymbolConfig {
    fn from(c: &LqbSymbolConfig) -> Self {
        Self {
            qty_scale: c.qty_scale,
            min_price: c.min_price,
            max_price: c.max_price,
            tick_size: c.tick_size,
            min_qty: c.min_qty,
            max_qty: c.max_qty,
            step_size: c.step_size,
            market_min_qty: c.market_min_qty,
            market_max_qty: c.market_max_qty,
            market_step_size: c.market_step_size,
            min_notional: c.min_notional,
            max_notional: c.max_notional,
            apply_notional_to_market: c.apply_notional_to_market != 0,
            percent_price: (c.has_percent_price != 0).then_some(PercentPrice {
                bid_up_bps: c.bid_up_bps,
                bid_down_bps: c.bid_down_bps,
                ask_up_bps: c.ask_up_bps,
                ask_down_bps: c.ask_down_bps,
            }),
            iceberg_parts: c.iceberg_parts,
            max_num_orders: c.max_num_orders,
            min_trailing_delta: c.min_trailing_delta,
            max_trailing_delta: c.max_trailing_delta,
            emit_depth: c.emit_depth != 0,
        }
    }
}

/// An order request. Enum fields use the `LQB_*` codes of the header.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LqbNewOrder {
    pub id: u64,
    pub account: u64,
    pub price: u64,
    pub qty: u64,
    pub quote_qty: u64,
    pub stop_price: u64,
    pub iceberg_qty: u64,
    pub client_order_id: u64,
    pub user_data: u64,
    pub trailing_delta: u32,
    pub side: u8,
    pub order_type: u8,
    pub tif: u8,
    pub stp: u8,
}

/// One engine event. Which fields are meaningful depends on `kind`; see
/// the header for the mapping.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LqbEvent {
    pub seq: u64,
    pub ts: u64,
    pub trade_id: u64,
    pub id: u64,
    pub id2: u64,
    pub account: u64,
    pub account2: u64,
    pub price: u64,
    pub qty: u64,
    pub qty2: u64,
    pub qty3: u64,
    pub client_order_id: u64,
    pub user_data: u64,
    /// Low and high halves of a 128-bit quantity: trade notional, depth
    /// level quantity or auction quantity.
    pub big_lo: u64,
    pub big_hi: u64,
    pub kind: u16,
    pub code: u8,
    pub side: u8,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LqbBytes {
    pub ptr: *const u8,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LqbEvents {
    pub ptr: *const LqbEvent,
    pub len: usize,
}

/// Opaque engine handle.
pub struct LqbEngine {
    engine: Engine,
    events: Vec<LqbEvent>,
    bytes: Vec<u8>,
}

impl LqbEngine {
    fn wrap(engine: Engine) -> *mut LqbEngine {
        Box::into_raw(Box::new(LqbEngine {
            engine,
            events: Vec::with_capacity(64),
            bytes: Vec::new(),
        }))
    }

    fn run(&mut self, ts: Timestamp, cmd: &Command, out: *mut LqbEvents) -> i32 {
        let events = &mut self.events;
        events.clear();
        self.engine.apply_with(ts, cmd, |e| events.push(flatten(e)));
        if !out.is_null() {
            // SAFETY: the caller passes a valid, writable `LqbEvents`.
            unsafe {
                *out = LqbEvents {
                    ptr: self.events.as_ptr(),
                    len: self.events.len(),
                };
            }
        }
        LQB_OK
    }
}

fn side_code(side: Side) -> u8 {
    match side {
        Side::Buy => 0,
        Side::Sell => 1,
    }
}

fn index_of<T: PartialEq + Copy>(all: &[T], v: T) -> u8 {
    all.iter().position(|x| *x == v).expect("listed variant") as u8
}

const ORDER_TYPES: [OrderType; 7] = [
    OrderType::Limit,
    OrderType::LimitMaker,
    OrderType::Market,
    OrderType::StopLoss,
    OrderType::StopLossLimit,
    OrderType::TakeProfit,
    OrderType::TakeProfitLimit,
];
const TIFS: [TimeInForce; 3] = [TimeInForce::Gtc, TimeInForce::Ioc, TimeInForce::Fok];
const STPS: [StpMode; 4] = [
    StpMode::None,
    StpMode::ExpireTaker,
    StpMode::ExpireMaker,
    StpMode::ExpireBoth,
];
const STATUSES: [TradingStatus; 4] = [
    TradingStatus::Normal,
    TradingStatus::CancelOnly,
    TradingStatus::Halted,
    TradingStatus::Auction,
];
const REJECT_REASONS: [RejectReason; 25] = [
    RejectReason::DuplicateId,
    RejectReason::DuplicateListId,
    RejectReason::UnknownOrder,
    RejectReason::InvalidQuantity,
    RejectReason::InvalidPrice,
    RejectReason::InvalidStopPrice,
    RejectReason::InvalidTimeInForce,
    RejectReason::InvalidIceberg,
    RejectReason::InvalidTrailingDelta,
    RejectReason::InvalidOrderList,
    RejectReason::PriceFilter,
    RejectReason::LotSize,
    RejectReason::MarketLotSize,
    RejectReason::MinNotional,
    RejectReason::MaxNotional,
    RejectReason::PercentPrice,
    RejectReason::IcebergParts,
    RejectReason::MaxNumOrders,
    RejectReason::WouldTake,
    RejectReason::WouldTriggerImmediately,
    RejectReason::InvalidAmendQty,
    RejectReason::NotAmendable,
    RejectReason::CancelFailed,
    RejectReason::TradingStatus,
    RejectReason::InvalidConfig,
];
const CANCEL_REASONS: [CancelReason; 4] = [
    CancelReason::User,
    CancelReason::CancelAll,
    CancelReason::CancelReplace,
    CancelReason::OrderList,
];
const EXPIRE_REASONS: [ExpireReason; 4] = [
    ExpireReason::ImmediateOrCancel,
    ExpireReason::FillOrKill,
    ExpireReason::Market,
    ExpireReason::SelfTrade,
];
const LIST_STATUSES: [ListStatus; 3] = [
    ListStatus::ExecStarted,
    ListStatus::AllDone,
    ListStatus::Rejected,
];

fn split(v: u128) -> (u64, u64) {
    (v as u64, (v >> 64) as u64)
}

fn flatten(e: &Event) -> LqbEvent {
    let mut f = LqbEvent {
        seq: e.seq,
        ts: e.ts,
        ..LqbEvent::default()
    };
    match e.kind {
        EventKind::Accepted {
            id,
            account,
            side,
            order_type,
            price,
            qty,
            quote_qty,
            stop_price,
            client_order_id,
            user_data,
        } => {
            f.kind = 1;
            f.id = id;
            f.account = account;
            f.side = side_code(side);
            f.code = index_of(&ORDER_TYPES, order_type);
            f.price = price;
            f.qty = qty;
            f.qty2 = quote_qty;
            f.qty3 = stop_price;
            f.client_order_id = client_order_id;
            f.user_data = user_data;
        }
        EventKind::Rejected { id, reason } => {
            f.kind = 2;
            f.id = id;
            f.code = index_of(&REJECT_REASONS, reason);
        }
        EventKind::Trade {
            trade_id,
            price,
            qty,
            taker_side,
            taker,
            maker,
            taker_account,
            maker_account,
            notional,
            taker_open,
            maker_open,
        } => {
            f.kind = 3;
            f.trade_id = trade_id;
            f.price = price;
            f.qty = qty;
            f.side = side_code(taker_side);
            f.id = taker;
            f.id2 = maker;
            f.account = taker_account;
            f.account2 = maker_account;
            (f.big_lo, f.big_hi) = split(notional);
            f.qty2 = taker_open;
            f.qty3 = maker_open;
        }
        EventKind::Filled { id } => {
            f.kind = 4;
            f.id = id;
        }
        EventKind::Canceled {
            id,
            open_qty,
            reason,
        } => {
            f.kind = 5;
            f.id = id;
            f.qty = open_qty;
            f.code = index_of(&CANCEL_REASONS, reason);
        }
        EventKind::Expired {
            id,
            open_qty,
            reason,
        } => {
            f.kind = 6;
            f.id = id;
            f.qty = open_qty;
            f.code = index_of(&EXPIRE_REASONS, reason);
        }
        EventKind::Triggered { id } => {
            f.kind = 7;
            f.id = id;
        }
        EventKind::Amended {
            id,
            new_qty,
            open_qty,
        } => {
            f.kind = 8;
            f.id = id;
            f.qty = new_qty;
            f.qty2 = open_qty;
        }
        EventKind::CancelRejected { id, reason } => {
            f.kind = 9;
            f.id = id;
            f.code = index_of(&REJECT_REASONS, reason);
        }
        EventKind::AmendRejected { id, reason } => {
            f.kind = 10;
            f.id = id;
            f.code = index_of(&REJECT_REASONS, reason);
        }
        EventKind::ListStatus { list_id, status } => {
            f.kind = 11;
            f.id = list_id;
            f.code = index_of(&LIST_STATUSES, status);
        }
        EventKind::Depth {
            side,
            price,
            qty,
            count,
        } => {
            f.kind = 12;
            f.side = side_code(side);
            f.price = price;
            (f.big_lo, f.big_hi) = split(qty);
            f.qty = count as u64;
        }
        EventKind::StatusChanged { status } => {
            f.kind = 13;
            f.code = index_of(&STATUSES, status);
        }
        EventKind::ConfigUpdated => f.kind = 14,
        EventKind::ControlRejected { reason } => {
            f.kind = 15;
            f.code = index_of(&REJECT_REASONS, reason);
        }
        EventKind::AuctionUncross { price, qty } => {
            f.kind = 16;
            f.price = price;
            (f.big_lo, f.big_hi) = split(qty);
        }
    }
    f
}

fn to_order(o: &LqbNewOrder) -> Option<NewOrder> {
    let side = match o.side {
        0 => Side::Buy,
        1 => Side::Sell,
        _ => return None,
    };
    Some(NewOrder {
        id: o.id,
        account: o.account,
        side,
        order_type: *ORDER_TYPES.get(o.order_type as usize)?,
        tif: *TIFS.get(o.tif as usize)?,
        price: o.price,
        qty: o.qty,
        quote_qty: o.quote_qty,
        stop_price: o.stop_price,
        trailing_delta: o.trailing_delta,
        iceberg_qty: o.iceberg_qty,
        stp: *STPS.get(o.stp as usize)?,
        client_order_id: o.client_order_id,
        user_data: o.user_data,
    })
}

/// # Safety
/// `e` must be null or a handle from this library that is not freed.
unsafe fn handle<'a>(e: *mut LqbEngine) -> Option<&'a mut LqbEngine> {
    // SAFETY: guaranteed by the caller.
    unsafe { e.as_mut() }
}

/// Fill `out` with the default symbol rules.
///
/// # Safety
/// `out` must point to a writable `LqbSymbolConfig`.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_default_config(out: *mut LqbSymbolConfig) -> i32 {
    if out.is_null() {
        return LQB_ERR_NULL;
    }
    // SAFETY: checked for null; validity is guaranteed by the caller.
    unsafe { *out = LqbSymbolConfig::from(&SymbolConfig::default()) };
    LQB_OK
}

/// Create an engine, or return null if the configuration is invalid.
///
/// # Safety
/// `config` must point to a valid `LqbSymbolConfig`.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_new(config: *const LqbSymbolConfig) -> *mut LqbEngine {
    // SAFETY: guaranteed by the caller.
    let Some(config) = (unsafe { config.as_ref() }) else {
        return ptr::null_mut();
    };
    match Engine::new(SymbolConfig::from(config)) {
        Ok(engine) => LqbEngine::wrap(engine),
        Err(_) => ptr::null_mut(),
    }
}

/// # Safety
/// `e` must be null or a live handle; it is invalid afterwards.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_free(e: *mut LqbEngine) {
    if !e.is_null() {
        // SAFETY: the handle came from `Box::into_raw` and is freed once.
        drop(unsafe { Box::from_raw(e) });
    }
}

/// Submit an order.
///
/// # Safety
/// `e` must be a live handle, `order` a valid `LqbNewOrder` and `out`
/// null or a writable `LqbEvents`.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_new_order(
    e: *mut LqbEngine,
    ts: u64,
    order: *const LqbNewOrder,
    out: *mut LqbEvents,
) -> i32 {
    // SAFETY: guaranteed by the caller.
    let (Some(h), Some(order)) = (unsafe { handle(e) }, unsafe { order.as_ref() }) else {
        return LQB_ERR_NULL;
    };
    let Some(order) = to_order(order) else {
        return LQB_ERR_INVALID;
    };
    h.run(ts, &Command::New(order), out)
}

/// # Safety
/// As for `lqb_spot_new_order`.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_cancel(
    e: *mut LqbEngine,
    ts: u64,
    id: u64,
    out: *mut LqbEvents,
) -> i32 {
    // SAFETY: guaranteed by the caller.
    let Some(h) = (unsafe { handle(e) }) else {
        return LQB_ERR_NULL;
    };
    h.run(ts, &Command::Cancel { id }, out)
}

/// Cancel every open order of `account`, or of all accounts when
/// `all_accounts` is non-zero.
///
/// # Safety
/// As for `lqb_spot_new_order`.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_cancel_all(
    e: *mut LqbEngine,
    ts: u64,
    all_accounts: u8,
    account: u64,
    out: *mut LqbEvents,
) -> i32 {
    // SAFETY: guaranteed by the caller.
    let Some(h) = (unsafe { handle(e) }) else {
        return LQB_ERR_NULL;
    };
    let account = (all_accounts == 0).then_some(account);
    h.run(ts, &Command::CancelAll { account }, out)
}

/// # Safety
/// As for `lqb_spot_new_order`.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_amend(
    e: *mut LqbEngine,
    ts: u64,
    id: u64,
    new_qty: u64,
    out: *mut LqbEvents,
) -> i32 {
    // SAFETY: guaranteed by the caller.
    let Some(h) = (unsafe { handle(e) }) else {
        return LQB_ERR_NULL;
    };
    h.run(ts, &Command::Amend { id, new_qty }, out)
}

/// # Safety
/// As for `lqb_spot_new_order`.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_set_status(
    e: *mut LqbEngine,
    ts: u64,
    status: u8,
    out: *mut LqbEvents,
) -> i32 {
    // SAFETY: guaranteed by the caller.
    let Some(h) = (unsafe { handle(e) }) else {
        return LQB_ERR_NULL;
    };
    let Some(&status) = STATUSES.get(status as usize) else {
        return LQB_ERR_INVALID;
    };
    h.run(ts, &Command::SetStatus(status), out)
}

/// # Safety
/// As for `lqb_spot_new_order`, with `config` a valid `LqbSymbolConfig`.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_update_config(
    e: *mut LqbEngine,
    ts: u64,
    config: *const LqbSymbolConfig,
    out: *mut LqbEvents,
) -> i32 {
    // SAFETY: guaranteed by the caller.
    let (Some(h), Some(config)) = (unsafe { handle(e) }, unsafe { config.as_ref() }) else {
        return LQB_ERR_NULL;
    };
    h.run(ts, &Command::UpdateConfig(SymbolConfig::from(config)), out)
}

/// Apply any command in the journal encoding (`encode_command`): a
/// little-endian u64 timestamp followed by the command.
///
/// # Safety
/// As for `lqb_spot_new_order`, with `bytes` readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_apply_encoded(
    e: *mut LqbEngine,
    bytes: *const u8,
    len: usize,
    out: *mut LqbEvents,
) -> i32 {
    // SAFETY: guaranteed by the caller.
    let Some(h) = (unsafe { handle(e) }) else {
        return LQB_ERR_NULL;
    };
    if bytes.is_null() {
        return LQB_ERR_NULL;
    }
    // SAFETY: guaranteed by the caller.
    let input = unsafe { slice::from_raw_parts(bytes, len) };
    match decode_command(input) {
        Ok((ts, cmd)) => h.run(ts, &cmd, out),
        Err(_) => LQB_ERR_DECODE,
    }
}

/// Serialize the engine state into a buffer owned by the handle.
///
/// # Safety
/// `e` must be a live handle and `out` a writable `LqbBytes`.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_snapshot(e: *mut LqbEngine, out: *mut LqbBytes) -> i32 {
    // SAFETY: guaranteed by the caller.
    let Some(h) = (unsafe { handle(e) }) else {
        return LQB_ERR_NULL;
    };
    if out.is_null() {
        return LQB_ERR_NULL;
    }
    h.bytes = h.engine.snapshot();
    // SAFETY: checked for null; validity is guaranteed by the caller.
    unsafe {
        *out = LqbBytes {
            ptr: h.bytes.as_ptr(),
            len: h.bytes.len(),
        }
    };
    LQB_OK
}

/// Rebuild an engine from a snapshot, or return null if it is invalid.
///
/// # Safety
/// `bytes` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_restore(bytes: *const u8, len: usize) -> *mut LqbEngine {
    if bytes.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: guaranteed by the caller.
    let input = unsafe { slice::from_raw_parts(bytes, len) };
    match Engine::restore(input) {
        Ok(engine) => LqbEngine::wrap(engine),
        Err(_) => ptr::null_mut(),
    }
}

/// # Safety
/// `e` must be a live handle.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_state_hash(e: *mut LqbEngine) -> u64 {
    // SAFETY: guaranteed by the caller.
    unsafe { handle(e) }.map_or(0, |h| h.engine.state_hash())
}

/// # Safety
/// `e` must be a live handle.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_seq(e: *mut LqbEngine) -> u64 {
    // SAFETY: guaranteed by the caller.
    unsafe { handle(e) }.map_or(0, |h| h.engine.seq())
}

/// Best price of a side (0 = bid, 1 = ask); returns 0 and writes nothing
/// when the side is empty.
///
/// # Safety
/// `e` must be a live handle and `price` a writable u64.
#[no_mangle]
pub unsafe extern "C" fn lqb_spot_best_price(e: *mut LqbEngine, side: u8, price: *mut u64) -> u8 {
    // SAFETY: guaranteed by the caller.
    let Some(h) = (unsafe { handle(e) }) else {
        return 0;
    };
    let best = match side {
        0 => h.engine.best_bid(),
        1 => h.engine.best_ask(),
        _ => None,
    };
    match best {
        Some(p) if !price.is_null() => {
            // SAFETY: checked for null; validity is guaranteed by the caller.
            unsafe { *price = p };
            1
        }
        _ => 0,
    }
}
