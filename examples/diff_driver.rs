//! Differential test driver. Generates a random stream of adds, cancels and
//! replaces, writes it to an ops file for `bench/diff_cpp.cpp`, applies it to
//! the Rust book with depth tracking, and prints the events, depth callbacks,
//! and book and depth state after every operation. The output format matches
//! the C++ driver line for line.
//!
//! Usage: diff_driver <seed> <ops> <ops-file> <safe|full>
//!
//! `safe` generates only limit orders with no conditions or AON, plus cancels
//! and replaces. In this mode the C++ depth tracker has no known defects, so
//! every line, including depth and BBO callbacks, must match.
//!
//! `full` adds market orders, IOC, FOK, and stop orders. The C++ depth tracker
//! mishandles some of these (it adds a stop's quantity without checking that it
//! is a limit order, and it passes a zero quantity when cancelling an IOC
//! remainder), so `bench/diff.sh` compares only events and book state in this
//! mode. The generator also avoids two replace cases the C++ book gets wrong:
//! a price change while the contra side holds AON or waiting stops, and more
//! than one waiting stop per side.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::rc::Rc;

use liquibook::{
    Depth, DepthBook, DepthListener, Event, Listener, Order, OrderBook, OrderConditions, Side,
};

type Out = Rc<RefCell<String>>;

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Order events, one line each.
struct Log(Out);

impl Listener for Log {
    fn on_event(&mut self, event: &Event) {
        let mut out = self.0.borrow_mut();
        match *event {
            Event::Accept { id, .. } | Event::AcceptStop { id } => writeln!(out, "accept {id}"),
            Event::Reject { id, .. } => writeln!(out, "reject {id}"),
            Event::Fill {
                inbound,
                matched,
                qty,
                price,
                ..
            } => writeln!(out, "fill {inbound} {matched} {qty} {price}"),
            Event::Cancel { id, .. } | Event::CancelStop { id } | Event::Expire { id, .. } => {
                writeln!(out, "cancel {id}")
            }
            Event::CancelReject { id, .. } => writeln!(out, "cancel_reject {id}"),
            Event::Replace {
                id,
                size_delta,
                new_price,
                ..
            } => writeln!(out, "replace {id} {size_delta} {new_price}"),
            Event::ReplaceReject { id, .. } => writeln!(out, "replace_reject {id}"),
            Event::TriggerStop { id, .. } => writeln!(out, "trigger {id}"),
            Event::BookUpdate => Ok(()),
        }
        .unwrap();
    }
}

/// Depth and BBO callbacks, one line each.
struct Notes(Out);

/// `price qty` of the best level on a side, or `0 0` when the side is empty.
fn top<'a>(mut levels: impl Iterator<Item = &'a liquibook::DepthLevel>) -> String {
    match levels.next() {
        Some(l) => format!("{} {}", l.price(), l.aggregate_qty()),
        None => "0 0".to_string(),
    }
}

impl<const SIZE: usize> DepthListener<SIZE> for Notes {
    fn on_depth_change(&mut self, _depth: &Depth<SIZE>) {
        writeln!(self.0.borrow_mut(), "dchange").unwrap();
    }

    fn on_bbo_change(&mut self, depth: &Depth<SIZE>) {
        writeln!(
            self.0.borrow_mut(),
            "bbo {} {}",
            top(depth.bids()),
            top(depth.asks())
        )
        .unwrap();
    }
}

type Book = OrderBook<(Log, DepthBook<5, Notes>)>;

fn depth_side<'a>(levels: impl Iterator<Item = &'a liquibook::DepthLevel>) -> String {
    levels
        .map(|l| format!("{}:{}:{}", l.price(), l.order_count(), l.aggregate_qty()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn snapshot(book: &Book, out: &mut String) {
    let side = |orders: &mut dyn Iterator<Item = &liquibook::RestingOrder>| {
        orders
            .map(|o| format!("{}:{}", o.id, o.open_qty))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut stops: Vec<u64> = book.stop_orders().map(|o| o.id).collect();
    stops.sort_unstable();
    let stops: Vec<String> = stops.iter().map(u64::to_string).collect();
    writeln!(
        out,
        "book mp={} bids=[{}] asks=[{}] stops=[{}]",
        book.market_price(),
        side(&mut book.bids()),
        side(&mut book.asks()),
        stops.join(" ")
    )
    .unwrap();
    let depth = book.listener().1.depth();
    writeln!(
        out,
        "depth bids=[{}] asks=[{}]",
        depth_side(depth.bids()),
        depth_side(depth.asks())
    )
    .unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, seed, ops, ops_file, mode] = &args[..] else {
        eprintln!("usage: diff_driver <seed> <ops> <ops-file> <safe|full>");
        std::process::exit(2);
    };
    let seed: u64 = seed.parse().unwrap();
    let ops: usize = ops.parse().unwrap();
    let full = match mode.as_str() {
        "safe" => false,
        "full" => true,
        other => {
            eprintln!("unknown mode {other}");
            std::process::exit(2);
        }
    };

    let mut rng = Lcg(seed);
    let mut ops_out = BufWriter::new(File::create(ops_file).unwrap());
    let stdout = std::io::stdout();
    let mut log_out = BufWriter::new(stdout.lock());

    let out: Out = Rc::new(RefCell::new(String::new()));
    let mut book = OrderBook::with_listener(
        "XYZ",
        (
            Log(out.clone()),
            DepthBook::with_listener(Notes(out.clone())),
        ),
    );
    let mut orders: Vec<Order> = Vec::new();

    if seed.is_multiple_of(2) {
        writeln!(ops_out, "M 100").unwrap();
        book.set_market_price(100);
    }

    for _ in 0..ops {
        let roll = rng.below(100);
        if orders.is_empty() || roll < 60 {
            let id = orders.len() as u64;
            let side = if rng.below(2) == 0 { Side::Buy } else { Side::Sell };
            let mut price = 95 + rng.below(11);
            let qty = (1 + rng.below(10)) * 100;
            let (code, conditions) = if full {
                match rng.below(100) {
                    0..=69 => (0, OrderConditions::NONE),
                    70..=81 => (1, OrderConditions::ALL_OR_NONE),
                    82..=90 => (2, OrderConditions::IMMEDIATE_OR_CANCEL),
                    _ => (3, OrderConditions::FILL_OR_KILL),
                }
            } else {
                match rng.below(100) {
                    0..=69 => (0, OrderConditions::NONE),
                    _ => (1, OrderConditions::ALL_OR_NONE),
                }
            };
            if code >= 2 && rng.below(3) == 0 {
                price = 0;
            }
            let mut stop_price = 0;
            let stop_waiting = book.stop_orders().any(|o| o.side == side);
            if full && code <= 1 && rng.below(8) == 0 && !stop_waiting {
                stop_price = 95 + rng.below(11);
            }
            let order = Order {
                id,
                side,
                price,
                qty,
                stop_price,
                conditions,
            };
            let side_code = if side == Side::Buy { 'B' } else { 'S' };
            writeln!(ops_out, "A {id} {side_code} {price} {qty} {stop_price} {code}").unwrap();
            let matched = book.add(&order);
            orders.push(order);
            writeln!(out.borrow_mut(), "ret {}", matched as u8).unwrap();
        } else if roll < 80 {
            let id = rng.below(orders.len() as u64) as usize;
            writeln!(ops_out, "C {id}").unwrap();
            book.cancel(&orders[id]);
        } else {
            let id = rng.below(orders.len() as u64) as usize;
            let delta = (rng.below(7) as i64 - 3) * 100;
            let mut price = if rng.below(2) == 0 { 0 } else { 95 + rng.below(11) };
            let side = orders[id].side;
            let contra_has_aon = match side {
                Side::Buy => book.asks().any(|o| o.all_or_none),
                Side::Sell => book.bids().any(|o| o.all_or_none),
            };
            let contra_has_stop = book.stop_orders().any(|o| o.side != side);
            if contra_has_aon || contra_has_stop {
                price = 0;
            }
            // In safe mode, keep the open quantity above zero. Reducing an order
            // to zero goes through a C++ path that differs in when it reports a
            // depth change (for a level outside the visible depth, and with a
            // price change, a BBO callback with no change). That path is covered
            // by the unit tests instead.
            let open = book
                .bids()
                .chain(book.asks())
                .find(|o| o.id == id as u64)
                .map_or(0, |o| o.open_qty);
            let delta = if !full && open as i64 + delta <= 0 { 0 } else { delta };
            writeln!(ops_out, "R {id} {delta} {price}").unwrap();
            let matched = book.replace(&mut orders[id], delta, price);
            writeln!(out.borrow_mut(), "ret {}", matched as u8).unwrap();
        }
        let mut text = std::mem::take(&mut *out.borrow_mut());
        snapshot(&book, &mut text);
        log_out.write_all(text.as_bytes()).unwrap();
    }
}
