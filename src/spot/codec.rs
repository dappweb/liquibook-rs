//! Binary encoding of commands, the command journal and engine snapshots.
//!
//! All integers are little-endian. A journal is a sequence of records, each
//! `len: u32, crc32: u32, payload[len]` where the payload is a timestamp and
//! a command. A snapshot is the canonical serialization of the engine state
//! followed by its CRC-32, so equal states give equal bytes.

use std::fmt;
use std::io::{self, Write};

use super::book::Node;
use super::engine::{Engine, ListKind, OrderList, Pending};
use super::filters::{PercentPrice, SymbolConfig};
use super::types::*;
use crate::types::Side;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Truncated,
    InvalidTag {
        what: &'static str,
        tag: u8,
    },
    BadMagic,
    UnsupportedVersion(u32),
    /// A complete record or snapshot failed its checksum.
    Checksum {
        offset: usize,
    },
    TrailingBytes,
    InvalidConfig(&'static str),
    /// The snapshot is well formed but describes an impossible state.
    InvalidState(&'static str),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(f, "truncated input"),
            Self::InvalidTag { what, tag } => write!(f, "invalid {what} tag {tag}"),
            Self::BadMagic => write!(f, "not a spot engine snapshot"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported snapshot version {v}"),
            Self::Checksum { offset } => write!(f, "checksum mismatch at offset {offset}"),
            Self::TrailingBytes => write!(f, "trailing bytes"),
            Self::InvalidConfig(e) => write!(f, "invalid config: {e}"),
            Self::InvalidState(e) => write!(f, "invalid state: {e}"),
        }
    }
}

impl std::error::Error for DecodeError {}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// CRC-32 (IEEE 802.3).
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in bytes {
        c = CRC_TABLE[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

/// FNV-1a, 64-bit.
pub(super) fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

struct Writer<'a> {
    buf: &'a mut Vec<u8>,
}

impl Writer<'_> {
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn bool(&mut self, v: bool) {
        self.u8(v as u8);
    }
    fn opt_u64(&mut self, v: Option<u64>) {
        match v {
            None => self.u8(0),
            Some(v) => {
                self.u8(1);
                self.u64(v);
            }
        }
    }
    fn len(&mut self, n: usize) {
        self.u32(n as u32);
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.pos.checked_add(n).ok_or(DecodeError::Truncated)?;
        let bytes = self.buf.get(self.pos..end).ok_or(DecodeError::Truncated)?;
        self.pos = end;
        Ok(bytes)
    }
    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn bool(&mut self) -> Result<bool, DecodeError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            tag => Err(DecodeError::InvalidTag { what: "bool", tag }),
        }
    }
    fn opt_u64(&mut self) -> Result<Option<u64>, DecodeError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.u64()?)),
            tag => Err(DecodeError::InvalidTag {
                what: "option",
                tag,
            }),
        }
    }
    /// A collection length, bounded by the bytes left so a corrupt length
    /// cannot trigger a huge allocation.
    fn len(&mut self) -> Result<usize, DecodeError> {
        let n = self.u32()? as usize;
        if n > self.buf.len() - self.pos {
            return Err(DecodeError::Truncated);
        }
        Ok(n)
    }
    fn finish(&self) -> Result<(), DecodeError> {
        if self.pos == self.buf.len() {
            Ok(())
        } else {
            Err(DecodeError::TrailingBytes)
        }
    }
}

macro_rules! tag_enum {
    ($put:ident, $get:ident, $ty:ty, $what:literal, [$($variant:path),+ $(,)?]) => {
        fn $put(w: &mut Writer, v: $ty) {
            let tags = [$($variant),+];
            w.u8(tags.iter().position(|t| *t == v).unwrap() as u8);
        }
        fn $get(r: &mut Reader) -> Result<$ty, DecodeError> {
            let tags = [$($variant),+];
            let tag = r.u8()?;
            tags.get(tag as usize).copied().ok_or(DecodeError::InvalidTag { what: $what, tag })
        }
    };
}

tag_enum!(put_side, get_side, Side, "side", [Side::Buy, Side::Sell]);
tag_enum!(
    put_type,
    get_type,
    OrderType,
    "order type",
    [
        OrderType::Limit,
        OrderType::LimitMaker,
        OrderType::Market,
        OrderType::StopLoss,
        OrderType::StopLossLimit,
        OrderType::TakeProfit,
        OrderType::TakeProfitLimit,
    ]
);
tag_enum!(
    put_tif,
    get_tif,
    TimeInForce,
    "time in force",
    [TimeInForce::Gtc, TimeInForce::Ioc, TimeInForce::Fok,]
);
tag_enum!(
    put_stp,
    get_stp,
    StpMode,
    "stp mode",
    [
        StpMode::None,
        StpMode::ExpireTaker,
        StpMode::ExpireMaker,
        StpMode::ExpireBoth,
    ]
);
tag_enum!(
    put_mode,
    get_mode,
    CancelReplaceMode,
    "cancel-replace mode",
    [
        CancelReplaceMode::StopOnFailure,
        CancelReplaceMode::AllowFailure,
    ]
);
tag_enum!(
    put_status,
    get_status,
    TradingStatus,
    "trading status",
    [
        TradingStatus::Normal,
        TradingStatus::CancelOnly,
        TradingStatus::Halted,
        TradingStatus::Auction,
    ]
);
tag_enum!(
    put_kind,
    get_kind,
    ListKind,
    "list kind",
    [ListKind::Oco, ListKind::Oto, ListKind::Otoco]
);

fn put_order(w: &mut Writer, o: &NewOrder) {
    w.u64(o.id);
    w.u64(o.account);
    put_side(w, o.side);
    put_type(w, o.order_type);
    put_tif(w, o.tif);
    w.u64(o.price);
    w.u64(o.qty);
    w.u64(o.quote_qty);
    w.u64(o.stop_price);
    w.u32(o.trailing_delta);
    w.u64(o.iceberg_qty);
    put_stp(w, o.stp);
    w.u64(o.client_order_id);
    w.u64(o.user_data);
}

fn get_order(r: &mut Reader) -> Result<NewOrder, DecodeError> {
    Ok(NewOrder {
        id: r.u64()?,
        account: r.u64()?,
        side: get_side(r)?,
        order_type: get_type(r)?,
        tif: get_tif(r)?,
        price: r.u64()?,
        qty: r.u64()?,
        quote_qty: r.u64()?,
        stop_price: r.u64()?,
        trailing_delta: r.u32()?,
        iceberg_qty: r.u64()?,
        stp: get_stp(r)?,
        client_order_id: r.u64()?,
        user_data: r.u64()?,
    })
}

fn put_command(w: &mut Writer, cmd: &Command) {
    match cmd {
        Command::New(o) => {
            w.u8(0);
            put_order(w, o);
        }
        Command::Cancel { id } => {
            w.u8(1);
            w.u64(*id);
        }
        Command::CancelAll { account } => {
            w.u8(2);
            w.opt_u64(*account);
        }
        Command::Amend { id, new_qty } => {
            w.u8(3);
            w.u64(*id);
            w.u64(*new_qty);
        }
        Command::CancelReplace {
            cancel_id,
            mode,
            order,
        } => {
            w.u8(4);
            w.u64(*cancel_id);
            put_mode(w, *mode);
            put_order(w, order);
        }
        Command::Oco {
            list_id,
            above,
            below,
        } => {
            w.u8(5);
            w.u64(*list_id);
            put_order(w, above);
            put_order(w, below);
        }
        Command::Oto {
            list_id,
            working,
            pending,
        } => {
            w.u8(6);
            w.u64(*list_id);
            put_order(w, working);
            put_order(w, pending);
        }
        Command::Otoco {
            list_id,
            working,
            above,
            below,
        } => {
            w.u8(7);
            w.u64(*list_id);
            put_order(w, working);
            put_order(w, above);
            put_order(w, below);
        }
        Command::SetStatus(status) => {
            w.u8(8);
            put_status(w, *status);
        }
        Command::UpdateConfig(config) => {
            w.u8(9);
            put_config(w, config);
        }
    }
}

fn get_command(r: &mut Reader) -> Result<Command, DecodeError> {
    Ok(match r.u8()? {
        0 => Command::New(get_order(r)?),
        1 => Command::Cancel { id: r.u64()? },
        2 => Command::CancelAll {
            account: r.opt_u64()?,
        },
        3 => Command::Amend {
            id: r.u64()?,
            new_qty: r.u64()?,
        },
        4 => Command::CancelReplace {
            cancel_id: r.u64()?,
            mode: get_mode(r)?,
            order: get_order(r)?,
        },
        5 => Command::Oco {
            list_id: r.u64()?,
            above: get_order(r)?,
            below: get_order(r)?,
        },
        6 => Command::Oto {
            list_id: r.u64()?,
            working: get_order(r)?,
            pending: get_order(r)?,
        },
        7 => Command::Otoco {
            list_id: r.u64()?,
            working: get_order(r)?,
            above: get_order(r)?,
            below: get_order(r)?,
        },
        8 => Command::SetStatus(get_status(r)?),
        9 => Command::UpdateConfig(get_config(r)?),
        tag => {
            return Err(DecodeError::InvalidTag {
                what: "command",
                tag,
            })
        }
    })
}

/// Append the encoding of `(ts, cmd)` to `out`.
pub fn encode_command(ts: Timestamp, cmd: &Command, out: &mut Vec<u8>) {
    let mut w = Writer { buf: out };
    w.u64(ts);
    put_command(&mut w, cmd);
}

pub fn decode_command(bytes: &[u8]) -> Result<(Timestamp, Command), DecodeError> {
    let mut r = Reader::new(bytes);
    let ts = r.u64()?;
    let cmd = get_command(&mut r)?;
    r.finish()?;
    Ok((ts, cmd))
}

/// Appends commands to a journal before they are applied.
pub struct JournalWriter<W: Write> {
    out: W,
    buf: Vec<u8>,
}

impl<W: Write> JournalWriter<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            buf: Vec::with_capacity(128),
        }
    }

    pub fn append(&mut self, ts: Timestamp, cmd: &Command) -> io::Result<()> {
        self.buf.clear();
        self.buf.extend_from_slice(&[0; 8]);
        encode_command(ts, cmd, &mut self.buf);
        let len = (self.buf.len() - 8) as u32;
        let crc = crc32(&self.buf[8..]);
        self.buf[..4].copy_from_slice(&len.to_le_bytes());
        self.buf[4..8].copy_from_slice(&crc.to_le_bytes());
        self.out.write_all(&self.buf)
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }

    pub fn get_ref(&self) -> &W {
        &self.out
    }

    pub fn into_inner(self) -> W {
        self.out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalRead {
    pub records: Vec<(Timestamp, Command)>,
    /// Length of the prefix holding complete records; truncate the file
    /// here before appending again.
    pub valid_len: usize,
    /// The journal ends with an incomplete record, as after a crash
    /// during a write.
    pub torn_tail: bool,
}

pub fn read_journal(bytes: &[u8]) -> Result<JournalRead, DecodeError> {
    let mut records = Vec::new();
    let mut pos = 0;
    loop {
        let rest = &bytes[pos..];
        if rest.is_empty() {
            return Ok(JournalRead {
                records,
                valid_len: pos,
                torn_tail: false,
            });
        }
        let len = rest
            .get(..4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
        let complete = len.filter(|len| rest.len() >= 8 + len);
        let Some(len) = complete else {
            return Ok(JournalRead {
                records,
                valid_len: pos,
                torn_tail: true,
            });
        };
        let crc = u32::from_le_bytes(rest[4..8].try_into().unwrap());
        let payload = &rest[8..8 + len];
        if crc32(payload) != crc {
            return Err(DecodeError::Checksum { offset: pos });
        }
        records.push(decode_command(payload)?);
        pos += 8 + len;
    }
}

const MAGIC: &[u8; 8] = b"LQBSPOT\0";
const VERSION: u32 = 2;

fn put_config(w: &mut Writer, c: &SymbolConfig) {
    for v in [
        c.qty_scale,
        c.min_price,
        c.max_price,
        c.tick_size,
        c.min_qty,
        c.max_qty,
        c.step_size,
        c.market_min_qty,
        c.market_max_qty,
        c.market_step_size,
        c.min_notional,
        c.max_notional,
    ] {
        w.u64(v);
    }
    w.bool(c.apply_notional_to_market);
    match c.percent_price {
        None => w.u8(0),
        Some(p) => {
            w.u8(1);
            for v in [p.bid_up_bps, p.bid_down_bps, p.ask_up_bps, p.ask_down_bps] {
                w.u32(v);
            }
        }
    }
    for v in [
        c.iceberg_parts,
        c.max_num_orders,
        c.min_trailing_delta,
        c.max_trailing_delta,
    ] {
        w.u32(v);
    }
    w.bool(c.emit_depth);
}

fn get_config(r: &mut Reader) -> Result<SymbolConfig, DecodeError> {
    let mut u = [0u64; 12];
    for v in &mut u {
        *v = r.u64()?;
    }
    let apply_notional_to_market = r.bool()?;
    let percent_price = match r.u8()? {
        0 => None,
        1 => Some(PercentPrice {
            bid_up_bps: r.u32()?,
            bid_down_bps: r.u32()?,
            ask_up_bps: r.u32()?,
            ask_down_bps: r.u32()?,
        }),
        tag => {
            return Err(DecodeError::InvalidTag {
                what: "option",
                tag,
            })
        }
    };
    Ok(SymbolConfig {
        qty_scale: u[0],
        min_price: u[1],
        max_price: u[2],
        tick_size: u[3],
        min_qty: u[4],
        max_qty: u[5],
        step_size: u[6],
        market_min_qty: u[7],
        market_max_qty: u[8],
        market_step_size: u[9],
        min_notional: u[10],
        max_notional: u[11],
        apply_notional_to_market,
        percent_price,
        iceberg_parts: r.u32()?,
        max_num_orders: r.u32()?,
        min_trailing_delta: r.u32()?,
        max_trailing_delta: r.u32()?,
        emit_depth: r.bool()?,
    })
}

impl Engine {
    /// Serialize the complete engine state. Two engines with the same state
    /// produce identical bytes.
    pub fn snapshot(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut w = Writer { buf: &mut buf };
        w.buf.extend_from_slice(MAGIC);
        w.u32(VERSION);
        put_config(&mut w, &self.config);
        w.opt_u64(self.last_price);
        w.u64(self.seq);
        w.u64(self.trade_id);
        w.u64(self.next_ord);
        put_status(&mut w, self.status);

        let slots: Vec<u32> = [Side::Buy, Side::Sell]
            .into_iter()
            .flat_map(|side| self.book.side_slots(side))
            .collect();
        w.len(slots.len());
        for slot in slots {
            let n = self.book.node(slot);
            w.u64(n.id);
            w.u64(n.account);
            put_side(&mut w, n.side);
            w.u64(n.price);
            w.u64(n.visible);
            w.u64(n.hidden);
            w.u64(n.iceberg);
            w.u64(n.orig_qty);
            w.u64(n.executed);
            put_stp(&mut w, n.stp);
            w.u64(n.list);
            w.u64(n.client_order_id);
            w.u64(n.user_data);
        }

        let pending = self.pending_in_order();
        w.len(pending.len());
        for p in &pending {
            put_order(&mut w, &p.order);
            w.u64(p.list);
            w.u64(p.ord);
            w.bool(p.activated);
            w.u64(p.extreme);
        }

        w.len(self.lists.len());
        for (&list_id, list) in &self.lists {
            w.u64(list_id);
            put_kind(&mut w, list.kind);
            w.len(list.live.len());
            for &id in &list.live {
                w.u64(id);
            }
            w.len(list.held.len());
            for o in &list.held {
                put_order(&mut w, o);
            }
            w.opt_u64(list.working);
            w.bool(list.oco);
            w.bool(list.fired);
        }

        let crc = crc32(&buf);
        buf.extend_from_slice(&crc.to_le_bytes());
        buf
    }

    /// Rebuild an engine from [`Engine::snapshot`] output.
    pub fn restore(bytes: &[u8]) -> Result<Engine, DecodeError> {
        let body_len = bytes.len().checked_sub(4).ok_or(DecodeError::Truncated)?;
        let (body, crc) = bytes.split_at(body_len);
        if crc32(body) != u32::from_le_bytes(crc.try_into().unwrap()) {
            return Err(DecodeError::Checksum { offset: body_len });
        }
        let mut r = Reader::new(body);
        if r.take(8)? != MAGIC {
            return Err(DecodeError::BadMagic);
        }
        let version = r.u32()?;
        if version != VERSION {
            return Err(DecodeError::UnsupportedVersion(version));
        }
        let config = get_config(&mut r)?;
        let mut engine = Engine::new(config).map_err(DecodeError::InvalidConfig)?;
        engine.last_price = r.opt_u64()?;
        engine.seq = r.u64()?;
        engine.trade_id = r.u64()?;
        engine.next_ord = r.u64()?;
        engine.status = get_status(&mut r)?;

        for _ in 0..r.len()? {
            let id = r.u64()?;
            let account = r.u64()?;
            let side = get_side(&mut r)?;
            let price = r.u64()?;
            let visible = r.u64()?;
            let hidden = r.u64()?;
            let iceberg = r.u64()?;
            let orig_qty = r.u64()?;
            let executed = r.u64()?;
            let stp = get_stp(&mut r)?;
            let list = r.u64()?;
            let client_order_id = r.u64()?;
            let user_data = r.u64()?;
            if engine.order(id).is_some() {
                return Err(DecodeError::InvalidState("duplicate order id"));
            }
            if visible == 0 {
                return Err(DecodeError::InvalidState(
                    "resting order with nothing displayed",
                ));
            }
            engine.restore_resting(
                Node::new(
                    id, account, side, price, visible, hidden, iceberg, orig_qty, executed, stp,
                    list,
                )
                .with_refs(client_order_id, user_data),
            );
        }

        for _ in 0..r.len()? {
            let order = get_order(&mut r)?;
            let p = Pending {
                order,
                list: r.u64()?,
                ord: r.u64()?,
                activated: r.bool()?,
                extreme: r.u64()?,
                triggered: false,
            };
            if engine.order(order.id).is_some() {
                return Err(DecodeError::InvalidState("duplicate order id"));
            }
            if !order.order_type.is_conditional() {
                return Err(DecodeError::InvalidState(
                    "pending order is not conditional",
                ));
            }
            engine.restore_pending(p);
        }

        for _ in 0..r.len()? {
            let list_id = r.u64()?;
            let kind = get_kind(&mut r)?;
            let live = (0..r.len()?)
                .map(|_| r.u64())
                .collect::<Result<Vec<_>, _>>()?;
            let held = (0..r.len()?)
                .map(|_| get_order(&mut r))
                .collect::<Result<Vec<_>, _>>()?;
            let list = OrderList {
                kind,
                live,
                held,
                working: r.opt_u64()?,
                oco: r.bool()?,
                fired: r.bool()?,
            };
            engine.restore_list(list_id, list);
        }
        r.finish()?;
        engine.clear_dirty();
        Ok(engine)
    }

    /// FNV-1a hash of the snapshot, for comparing replicas.
    pub fn state_hash(&self) -> u64 {
        fnv1a(&self.snapshot())
    }

    /// Apply journaled commands in order, discarding their events.
    pub fn replay<'a>(&mut self, records: impl IntoIterator<Item = &'a (Timestamp, Command)>) {
        for (ts, cmd) in records {
            self.apply(*ts, cmd);
        }
    }
}
