//! Insert throughput, comparable with `bench/cpp_bench.cpp`: both generate the
//! same order stream as `test/perf/pt_order_book.cpp` from the same LCG.
//!
//! Usage: cargo run --release --example perf [orders] [runs]

use std::time::Instant;

use liquibook::{DepthBook, Event, Listener, Order, OrderBook, Side};

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

#[derive(Default)]
struct Stats {
    fills: u64,
    volume: u64,
    notional: u64,
}

impl Listener for Stats {
    #[inline]
    fn on_event(&mut self, event: &Event) {
        if let Event::Fill { qty, price, .. } = *event {
            self.fills += 1;
            self.volume += qty;
            self.notional += qty * price;
        }
    }
}

fn run<L: Listener>(orders: &[Order], make: impl Fn() -> L, runs: usize) -> (f64, OrderBook<L>) {
    let mut best = f64::MAX;
    let mut last = None;
    for _ in 0..runs {
        let mut book = OrderBook::with_listener("XYZ", make());
        let start = Instant::now();
        for order in orders {
            book.add(order);
        }
        let ns = start.elapsed().as_nanos() as f64 / orders.len() as f64;
        best = best.min(ns);
        last = Some(book);
    }
    (best, last.unwrap())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let n: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(2_000_000);
    let runs: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(5);

    let mut rng = Lcg(42);
    let orders: Vec<Order> = (0..n)
        .map(|i| {
            let is_buy = i % 2 == 0;
            let base = if is_buy { 1880 } else { 1884 };
            let price = rng.next() % 10 + base;
            let qty = (rng.next() % 10 + 1) * 100;
            let side = if is_buy { Side::Buy } else { Side::Sell };
            Order::limit(i as u64, side, price, qty)
        })
        .collect();

    let (ns, book) = run(&orders, || (), runs);
    println!(
        "rust plain  best {:6.1} ns/order  {:5.2} M orders/s  resting={}",
        ns,
        1e3 / ns,
        book.bid_count() + book.ask_count()
    );

    let (ns, book) = run(&orders, Stats::default, runs);
    let s = book.listener();
    println!(
        "rust stats  best {:6.1} ns/order  {:5.2} M orders/s  resting={} fills={} volume={} notional={}",
        ns,
        1e3 / ns,
        book.bid_count() + book.ask_count(),
        s.fills,
        s.volume,
        s.notional
    );

    let (ns, book) = run(&orders, DepthBook::<5>::new, runs);
    let depth = book.listener().depth();
    println!(
        "rust depth5 best {:6.1} ns/order  {:5.2} M orders/s  resting={} bid_levels={} ask_levels={}",
        ns,
        1e3 / ns,
        book.bid_count() + book.ask_count(),
        depth.bids().count(),
        depth.asks().count(),
    );
}
