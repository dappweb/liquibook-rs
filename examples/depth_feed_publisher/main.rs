//! Depth feed publisher, a port of the C++ `examples/depth_feed_publisher`.
//!
//! Generates a random limit order for a random NASDAQ-100 symbol every
//! second and publishes trades and depth changes, as FAST messages encoded
//! with `templates/depth.xml`, to every subscriber connected over TCP.
//!
//! Usage: depth_feed_publisher [-p <port>] [-t <template file>]
//!
//! The port defaults to 10003 and the template file to
//! `./templates/depth.xml` (a built-in copy is used if it is not found).
//! Run `depth_feed_subscriber` to watch the feed.

// Shared with depth_feed_subscriber, which uses the parts this binary does not.
#[allow(dead_code)]
mod depth_feed_connection;
mod depth_feed_publisher;
mod example_order_book;
mod exchange;
#[allow(dead_code)]
mod fast;
mod order;
#[allow(dead_code)]
mod template_consumer;
mod xml;

use std::env;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use liquibook::Quantity;

use depth_feed_connection::DepthFeedConnection;
use depth_feed_publisher::DepthFeedPublisher;
use exchange::Exchange;
use order::Order;

struct SecurityInfo {
    symbol: &'static str,
    ref_price: f64,
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    match run(&args) {
        Ok(never) => match never {},
        Err(error) => {
            eprintln!("Exception caught at main level: {error}");
            ExitCode::from(255)
        }
    }
}

fn run(args: &[String]) -> Result<std::convert::Infallible, String> {
    // Feed connection
    let connection = Arc::new(DepthFeedConnection::new(args)?);

    // Open connection in background thread
    connection
        .accept()
        .map_err(|e| format!("cannot listen: {e}"))?;
    let acceptor = Arc::clone(&connection);
    thread::spawn(move || acceptor.run());

    // Create feed publisher
    let mut feed = DepthFeedPublisher::new();
    feed.set_connection(connection);
    let feed = Rc::new(feed);

    // Create exchange
    let mut exchange = Exchange::new(Rc::clone(&feed), feed);

    // Create securities
    let securities = create_securities();

    // Populate exchange with securities
    populate_exchange(&mut exchange, &securities);

    // Generate random orders
    generate_orders(&mut exchange, &securities)
}

fn create_securities() -> Vec<SecurityInfo> {
    const SECURITIES: &[(&str, f64)] = &[
        ("AAPL", 436.36),
        ("ADBE", 45.06),
        ("ADI", 43.93),
        ("ADP", 67.09),
        ("ADSK", 38.34),
        ("AKAM", 43.65),
        ("ALTR", 31.90),
        ("ALXN", 96.28),
        ("AMAT", 14.623),
        ("AMGN", 104.88),
        ("AMZN", 247.74),
        ("ATVI", 14.69),
        ("AVGO", 31.38),
        ("BBBY", 68.81),
        ("BIDU", 85.09),
        ("BIIB", 214.89),
        ("BMC", 45.325),
        ("BRCM", 35.60),
        ("CA", 26.97),
        ("CELG", 116.901),
        ("CERN", 95.24),
        ("CHKP", 46.43),
        ("CHRW", 58.89),
        ("CMCSA", 41.99),
        ("COST", 108.16),
        ("CSCO", 20.425),
        ("CTRX", 57.419),
        ("CTSH", 63.62),
        ("CTXS", 62.38),
        ("DELL", 13.33),
        ("DISCA", 78.18),
        ("DLTR", 47.91),
        ("DTV", 56.56),
        ("EBAY", 52.215),
        ("EQIX", 217.015),
        ("ESRX", 59.26),
        ("EXPD", 35.03),
        ("EXPE", 55.15),
        ("FAST", 48.13),
        ("FB", 27.52),
        ("FFIV", 74.11),
        ("FISV", 87.58),
        ("FOSL", 95.09),
        ("GILD", 50.06),
        ("GOLD", 78.681),
        ("GOOG", 817.08),
        ("GRMN", 33.33),
        ("HSIC", 89.44),
        ("INTC", 23.9673),
        ("INTU", 60.15),
        ("ISRG", 492.3358),
        ("KLAC", 53.83),
        ("KRFT", 50.9001),
        ("LBTYA", 73.99),
        ("LIFE", 73.59),
        ("LINTA", 21.44),
        ("LLTC", 36.25),
        ("MAT", 44.99),
        ("MCHP", 36.1877),
        ("MDLZ", 31.58),
        ("MNST", 55.75),
        ("MSFT", 32.75),
        ("MU", 9.19),
        ("MXIM", 30.59),
        ("MYL", 28.90),
        ("NTAP", 34.17),
        ("NUAN", 18.89),
        ("NVDA", 13.7761),
        ("NWSA", 31.12),
        ("ORCL", 33.19),
        ("ORLY", 107.58),
        ("PAYX", 36.32),
        ("PCAR", 49.52),
        ("PCLN", 697.62),
        ("PRGO", 119.00),
        ("QCOM", 61.925),
        ("REGN", 242.49),
        ("ROST", 65.20),
        ("SBAC", 78.76),
        ("SBUX", 60.07),
        ("SHLD", 49.989),
        ("SIAL", 77.95),
        ("SIRI", 3.36),
        ("SNDK", 51.23),
        ("SPLS", 13.07),
        ("SRCL", 108.15),
        ("STX", 36.82),
        ("SYMC", 24.325),
        ("TXN", 36.28),
        ("VIAB", 66.295),
        ("VMED", 49.56),
        ("VOD", 30.49),
        ("VRSK", 61.1728),
        ("VRTX", 77.255),
        ("WDC", 54.76),
        ("WFM", 89.35),
        ("WYNN", 136.33),
        ("XLNX", 37.59),
        ("XRAY", 42.26),
        ("YHOO", 24.32),
    ];
    SECURITIES
        .iter()
        .map(|&(symbol, ref_price)| SecurityInfo { symbol, ref_price })
        .collect()
}

fn populate_exchange(exchange: &mut Exchange, securities: &[SecurityInfo]) {
    for sec in securities {
        exchange.add_order_book(sec.symbol);
    }
}

/// Linear congruential generator standing in for `std::rand`, returning
/// values in `0..2^31`.
struct Rand(u64);

impl Rand {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }
}

fn generate_orders(exchange: &mut Exchange, securities: &[SecurityInfo]) -> ! {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut rand = Rand(now);

    let num_securities = securities.len() as u32;
    loop {
        // which security
        let index = rand.next() % num_securities;
        let sec = &securities[index as usize];
        // side
        let is_buy = !rand.next().is_multiple_of(2);
        // price
        let price_base = (sec.ref_price * 100.0) as u32;
        let delta_range = price_base / 50; // +/- 2% of base
        let delta = (rand.next() % delta_range) as i32 - (delta_range / 2) as i32;
        let price = f64::from(price_base.wrapping_add_signed(delta)) / 100.0;

        // qty
        let qty: Quantity = (u64::from(rand.next()) % 10 + 1) * 100;

        // order
        let order = Order::new(is_buy, price, qty);

        // add order
        exchange.add_order(sec.symbol, &order);

        // Wait for eyes to read
        thread::sleep(Duration::from_secs(1));
    }
}
