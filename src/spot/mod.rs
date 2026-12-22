//! A spot exchange matching engine with Binance-style order semantics.
//!
//! Unlike [`OrderBook`](crate::OrderBook), which keeps the semantics of the
//! C++ Liquibook it was ported from, this engine follows the rules of a
//! modern spot exchange:
//!
//! - market orders never rest; an unfilled remainder expires, and a market
//!   order can be sized in quote currency;
//! - post-only (`LimitMaker`), IOC and FOK orders, self-trade prevention;
//! - stop-loss / take-profit orders (market or limit), trailing stops,
//!   iceberg orders, OCO, OTO and OTOCO order lists;
//! - amending down keeps time priority; cancel-replace; mass cancel;
//! - symbol filters: tick size, lot sizes, notional, percent price band,
//!   iceberg parts and open-order limits;
//! - O(1) cancel by order id, a sequence number on every event and
//!   incremental depth updates;
//! - deterministic state machine with a checksummed command journal,
//!   snapshots and replay;
//! - trading status (normal, cancel-only, halted, call auction with a
//!   single-price uncross) and rule updates as journaled commands;
//! - optional `serde` support and a C ABI (`ffi` feature).

mod book;
mod codec;
mod engine;
mod filters;
mod types;

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

pub use codec::{
    crc32, decode_command, encode_command, read_journal, DecodeError, JournalRead, JournalWriter,
};
pub use engine::{BookSnapshot, Engine, ListKind, OrderInfo, OrderState};
pub use filters::{PercentPrice, SymbolConfig};
pub use types::*;

/// A fast hasher for integer keys (the rustc `FxHash`).
#[derive(Default, Clone, Copy)]
pub(crate) struct FxHasher(u64);

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.add(b as u64);
        }
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

impl FxHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

pub(crate) type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;
