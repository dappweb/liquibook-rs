//! Throughput of the Binance-style spot engine.
//!
//! cargo run --release --example spot_perf [-- <orders>]

use liquibook::spot::{Command, Engine, NewOrder, SymbolConfig};
use liquibook::Side;
use std::time::Instant;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn engine() -> Engine {
    Engine::new(SymbolConfig {
        max_num_orders: u32::MAX,
        emit_depth: false,
        ..SymbolConfig::default()
    })
    .unwrap()
}

fn report(name: &str, ops: usize, start: Instant) {
    let ns = start.elapsed().as_nanos() as f64 / ops as f64;
    println!("{name:<34} {ops:>9} ops  {ns:>8.1} ns/op  {:>6.2} M ops/s", 1e3 / ns);
}

fn main() {
    let n: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_000_000);

    // Resting inserts spread over 1000 levels per side.
    let mut e = engine();
    let mut rng = Rng(0x9e3779b97f4a7c15);
    let start = Instant::now();
    for id in 1..=n as u64 {
        let buy = id % 2 == 0;
        let off = rng.next() % 1000;
        let (side, price) = if buy {
            (Side::Buy, 100_000 - 1 - off)
        } else {
            (Side::Sell, 100_000 + 1 + off)
        };
        e.apply(id, &Command::New(NewOrder::limit(id, id % 64, side, price, 10)));
    }
    report("insert (non-crossing)", n, start);

    // Cancel in random order: every cancel hits the middle of a queue.
    let mut ids: Vec<u64> = (1..=n as u64).collect();
    for i in (1..ids.len()).rev() {
        ids.swap(i, rng.next() as usize % (i + 1));
    }
    let start = Instant::now();
    for &id in &ids {
        e.apply(0, &Command::Cancel { id });
    }
    report("cancel (random order)", n, start);
    assert_eq!(e.best_bid(), None);

    // Mixed flow: 70% limit, 20% cancel, 10% marketable.
    let mut e = engine();
    let mut live: Vec<u64> = Vec::new();
    let mut trades = 0usize;
    let start = Instant::now();
    for id in 1..=n as u64 {
        let r = rng.next() % 100;
        let side = if rng.next().is_multiple_of(2) { Side::Buy } else { Side::Sell };
        let cmd = if r < 20 && !live.is_empty() {
            let i = rng.next() as usize % live.len();
            Command::Cancel { id: live.swap_remove(i) }
        } else if r < 30 {
            Command::New(NewOrder::market(id, id % 64, side, 1 + rng.next() % 50))
        } else {
            let off = rng.next() % 50;
            let price = match side {
                Side::Buy => 100_000 - 5 + off.min(10),
                Side::Sell => 100_000 + 5 - off.min(10),
            };
            live.push(id);
            Command::New(NewOrder::limit(id, id % 64, side, price, 1 + rng.next() % 20))
        };
        trades += e
            .apply(id, &cmd)
            .iter()
            .filter(|ev| matches!(ev.kind, liquibook::spot::EventKind::Trade { .. }))
            .count();
    }
    report("mixed (70/20/10)", n, start);
    println!("  trades: {trades}, price levels after: {}", e.depth(Side::Buy, usize::MAX).len()
        + e.depth(Side::Sell, usize::MAX).len());
}
