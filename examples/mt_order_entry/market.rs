//! The market: order books by symbol plus the application's orders, ported
//! from `Market.h` / `Market.cpp`.
//!
//! Listener mapping. The C++ `Market` implements five listener interfaces
//! (order, trade, order book, BBO, depth) and the book calls them as it
//! drains its callback queue at the end of each operation. The Rust book
//! delivers [`Event`]s to one [`Listener`] it owns, also at the end of each
//! operation. [`BookListener`] records them, running them through a
//! [`DepthBook`] first for depth books so that the depth and BBO reports
//! land before the "Book Change" line, as in C++. After each book call the
//! market drains the record and prints it:
//!
//! | Rust event                           | C++ callback                     |
//! |--------------------------------------|----------------------------------|
//! | `Accept`, `AcceptStop`               | `on_accept`                      |
//! | `Reject`                             | `on_reject`                      |
//! | `Fill`                               | `on_fill` then `on_trade`        |
//! | `Cancel`, `CancelStop`, `Expire`     | `on_cancel`                      |
//! | `CancelReject`                       | `on_cancel_reject`               |
//! | `Replace`                            | `on_replace`                     |
//! | `ReplaceReject`                      | `on_replace_reject`              |
//! | `BookUpdate`                         | `on_order_book_change`           |
//! | `TriggerStop`                        | `on_trigger_stop` (not printed)  |
//! | `DepthListener::on_depth_change`     | `on_depth_change`                |
//! | `DepthListener::on_bbo_change`       | `on_bbo_change`                  |
//!
//! As in C++, the fill cost passed to `on_fill`/`on_trade` is the fill price.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write;

use liquibook::{
    Depth, DepthBook, DepthLevel, DepthListener, Event, Listener, OrderBook, Price, Quantity,
    RestingOrder, MARKET_ORDER_PRICE, PRICE_UNCHANGED, SIZE_UNCHANGED,
};

use crate::order::Order;
use crate::util::{
    next_token, prompt_for_int32, prompt_for_price, prompt_for_string, prompt_for_uint32,
    string_to_price, to_int32, to_uint32, trim, INVALID_INT32, INVALID_UINT32,
};

/// Visible depth levels, the default `Depth<>` size in C++.
const DEPTH_SIZE: usize = 5;

/// Output of one book operation, in delivery order.
enum Notice {
    Event(Event),
    /// A formatted depth or BBO report.
    Text(String),
}

/// Formats depth and BBO changes as the C++ `Market` does.
struct DepthPrinter {
    symbol: String,
    reports: Vec<String>,
}

fn display_depth_level(out: &mut String, level: &DepthLevel) {
    // C++ also prints " EXCESS" for excess levels, but only visible levels
    // are displayed and the Rust depth keeps no excess flag on them.
    let _ = writeln!(
        out,
        "\tPrice {} Count: {} Quantity: {} Change id#: {}",
        level.price(),
        level.order_count(),
        level.aggregate_qty(),
        level.last_change()
    );
}

/// The C++ loop stops when it reaches the last level, so the last visible
/// level is never shown; that is reproduced here.
fn publish_side(out: &mut String, title: &str, levels: &[DepthLevel], published: u32) {
    let mut need_title = true;
    for level in &levels[..levels.len() - 1] {
        if level.aggregate_qty() != 0 && level.last_change() > published {
            if need_title {
                let _ = write!(out, "\n\t{title}:\n");
                need_title = false;
            }
            display_depth_level(out, level);
        }
    }
}

fn change_status(depth: &Depth<DEPTH_SIZE>) -> String {
    format!(
        "{} Change Id: {} Published: {}",
        if depth.changed() { " Changed" } else { " Unchanged" },
        depth.last_change(),
        depth.last_published_change()
    )
}

impl DepthListener<DEPTH_SIZE> for DepthPrinter {
    fn on_depth_change(&mut self, depth: &Depth<DEPTH_SIZE>) {
        let mut out = format!("\tDepth Change:  {}{}", self.symbol, change_status(depth));
        let published = depth.last_published_change();
        publish_side(&mut out, "BIDS", depth.bid_levels(), published);
        publish_side(&mut out, "ASKS", depth.ask_levels(), published);
        out.push('\n');
        self.reports.push(out);
    }

    fn on_bbo_change(&mut self, depth: &Depth<DEPTH_SIZE>) {
        self.reports.push(format!(
            "\tBBO Change:  {}{}\n",
            self.symbol,
            change_status(depth)
        ));
    }
}

/// The listener owned by each book. `depth` is present for depth books.
struct BookListener {
    depth: Option<DepthBook<DEPTH_SIZE, DepthPrinter>>,
    notices: Vec<Notice>,
}

impl Listener for BookListener {
    fn on_event(&mut self, event: &Event) {
        if let Some(depth) = &mut self.depth {
            depth.on_event(event);
            let reports = &mut depth.listener_mut().reports;
            self.notices.extend(reports.drain(..).map(Notice::Text));
        }
        self.notices.push(Notice::Event(*event));
    }
}

type Book = OrderBook<BookListener>;

pub struct Market {
    order_id_seed: u32,
    log: Box<dyn Write>,
    orders: BTreeMap<String, Order>,
    books: BTreeMap<String, Book>,
}

impl Market {
    pub fn new(log: Box<dyn Write>) -> Self {
        Self {
            order_id_seed: 0,
            log,
            orders: BTreeMap::new(),
            books: BTreeMap::new(),
        }
    }

    /// The log stream, shared with the command loop.
    pub fn out(&mut self) -> &mut dyn Write {
        &mut *self.log
    }

    /// What to display to the user when requesting input.
    pub fn prompt() -> &'static str {
        "\t(B)uy\n\t(S)ell\n\t(M)odify\n\t(C)ancel\n\t(D)isplay\n"
    }

    /// Help for the user's input; the C++ default stream is `std::cout`.
    pub fn help(out: &mut dyn Write) {
        let _ = write!(
            out,
            "Buy: Create a new Buy order and add it to the book\n\
             Sell: Create a new Sell order and add it to the book\n\
             \x20 Arguments for BUY or SELL\n\
             \x20    <Quantity>\n\
             \x20    <Symbol>\n\
             \x20    <Price> or MARKET\n\
             \x20    AON            (optional)\n\
             \x20    IOC            (optional)\n\
             \x20    STOP <Price>   (optional)\n\
             \x20    ;              end of order\n\
             \n\
             Modify: Request Modify an existing order\n\
             \x20 Arguments:\n\
             \x20    <order#>\n\
             \x20    PRICE <new price>\n\
             \x20    QUANTITY <new initial quantity>\n\
             \x20    ;              end of modify requet\n\
             \n\
             Cancel: Request cancel an existing order\n\
             \x20 Arguments:\n\
             \x20    <order#>\n\
             \x20    ;              end of cancel request (optional)\n\
             \n\
             Display: Display status of an existing order\n\
             \x20 Arguments:\n\
             \x20    +       (enable verbose display)\n\
             \x20    <order#> or <symbol> or \"all\"\n\
             \n"
        );
        let _ = out.flush();
    }

    /// Apply a user command that has been parsed into tokens.
    pub fn apply(&mut self, tokens: &[String]) -> bool {
        match tokens[0].as_str() {
            "BUY" | "B" => self.do_add(true, tokens, 1),
            "SELL" | "S" => self.do_add(false, tokens, 1),
            "CANCEL" | "C" => self.do_cancel(tokens, 1),
            "MODIFY" | "M" => self.do_modify(tokens, 1),
            "DISPLAY" | "D" => self.do_display(tokens, 1),
            _ => false,
        }
    }

    fn do_add(&mut self, is_buy: bool, tokens: &[String], mut pos: usize) -> bool {
        // Quantity
        let qty_str = next_token(tokens, &mut pos);
        let quantity = Quantity::from(if qty_str.is_empty() {
            prompt_for_uint32("Quantity")
        } else {
            to_uint32(&qty_str)
        });
        if quantity == 0 || quantity > 1_000_000_000 {
            let _ = writeln!(self.out(), "--Expecting quantity");
            return false;
        }

        // Symbol
        let mut symbol = next_token(tokens, &mut pos);
        if symbol.is_empty() {
            symbol = prompt_for_string("Symbol", true);
        }
        if !self.symbol_is_defined(&symbol) {
            if symbol.starts_with('+') || symbol.starts_with('!') {
                let use_depth = symbol.starts_with('!');
                symbol.remove(0);
                if !self.symbol_is_defined(&symbol) {
                    self.add_book(&symbol, use_depth);
                }
            } else {
                let mut book_type = String::new();
                while book_type != "S" && book_type != "D" && book_type != "N" {
                    book_type = prompt_for_string(
                        &format!(
                            "New Symbol {symbol}. \nAdd [S]imple book, or [D]epth book, or 'N' to cancel request.\n[SDN}}"
                        ),
                        true,
                    );
                }
                if book_type == "N" {
                    let _ = writeln!(self.out(), "Request ignored");
                    return false;
                }
                self.add_book(&symbol, book_type == "D");
            }
        }

        // Price
        let price_str = next_token(tokens, &mut pos);
        let price = if price_str.is_empty() {
            prompt_for_price("Limit Price or MKT")
        } else {
            string_to_price(&price_str)
        };
        if price > 10_000_000 {
            let _ = writeln!(self.out(), "--Expecting price or MARKET");
            return false;
        }

        // Options: AON, IOC, STOP
        let mut aon = false;
        let mut ioc = false;
        let mut stop_price: Price = 0;
        let mut go = false;
        while !go {
            let mut prompted = false;
            let mut option_ok = false;
            let mut option = next_token(tokens, &mut pos);
            if option.is_empty() {
                prompted = true;
                option = prompt_for_string("AON, or IOC, or STOP, or END", true);
            }
            match option.as_str() {
                ";" | "E" | "END" => {
                    go = true;
                    option_ok = true;
                }
                "A" | "AON" => {
                    aon = true;
                    option_ok = true;
                }
                "I" | "IOC" => {
                    ioc = true;
                    option_ok = true;
                }
                "S" | "STOP" => {
                    let stop_str = next_token(tokens, &mut pos);
                    if stop_str.is_empty() {
                        stop_price = Price::from(prompt_for_uint32("Stop Price"));
                        prompted = true;
                    } else {
                        stop_price = string_to_price(&stop_str);
                    }
                    option_ok = stop_price <= 10_000_000;
                }
                _ => {}
            }
            if !option_ok {
                let _ = writeln!(self.out(), "Unknown option {option}");
                if !prompted {
                    let _ = writeln!(self.out(), "--Expecting AON IOC STOP or END");
                    return false;
                }
            }
        }

        self.order_id_seed = self.order_id_seed.wrapping_add(1);
        let id = u64::from(self.order_id_seed);
        let mut order = Order::new(id, is_buy, quantity, symbol.clone(), price, stop_price, aon, ioc);

        if !self.books.contains_key(&symbol) {
            let _ = writeln!(self.out(), "--No order book for symbol{symbol}");
            return false;
        }

        order.on_submitted();
        let _ = writeln!(self.out(), "ADDING order:  {order}");

        let request = order.request;
        self.orders.insert(order.order_id().to_string(), order);
        let book = self.books.get_mut(&symbol).expect("book exists");
        book.add(&request);
        self.process_notices(&symbol);
        true
    }

    fn do_cancel(&mut self, tokens: &[String], mut position: usize) -> bool {
        let Some(id) = self.find_existing_order_tokens(tokens, &mut position) else {
            return false;
        };
        let order = &self.orders[&id];
        let symbol = order.symbol().to_string();
        let request = order.request;
        let _ = writeln!(self.log, "Requesting Cancel: {order}");
        self.books
            .get_mut(&symbol)
            .expect("book exists")
            .cancel(&request);
        self.process_notices(&symbol);
        true
    }

    fn do_modify(&mut self, tokens: &[String], mut position: usize) -> bool {
        let Some(id) = self.find_existing_order_tokens(tokens, &mut position) else {
            return false;
        };

        // Options: PRICE (price), QUANTITY (delta)
        let mut quantity_change: i64 = SIZE_UNCHANGED;
        let mut price: Price = PRICE_UNCHANGED;
        let mut go = false;
        while !go {
            let mut prompted = false;
            let mut option_ok = false;
            let mut option = next_token(tokens, &mut position);
            if option.is_empty() {
                prompted = true;
                option = prompt_for_string("PRICE, or QUANTITY, or END", true);
            }
            match option.as_str() {
                ";" | "E" | "END" => {
                    go = true;
                    option_ok = true;
                }
                "P" | "PRICE" => {
                    let price_str = next_token(tokens, &mut position);
                    let new_price = if price_str.is_empty() {
                        prompt_for_uint32("New Price")
                    } else {
                        to_uint32(&price_str)
                    };
                    if new_price > 0 && new_price != INVALID_UINT32 {
                        price = Price::from(new_price);
                        option_ok = true;
                    } else {
                        let _ = writeln!(self.out(), "Invalid price");
                    }
                }
                "Q" | "QUANTITY" => {
                    let qty_str = next_token(tokens, &mut position);
                    let qty = if qty_str.is_empty() {
                        prompt_for_int32("Change in quantity")
                    } else {
                        to_int32(&qty_str)
                    };
                    if qty != INVALID_INT32 {
                        quantity_change = i64::from(qty);
                        option_ok = true;
                    } else {
                        let _ = writeln!(self.out(), "Invalid quantity change.");
                    }
                }
                _ => {}
            }
            if !option_ok {
                let _ = writeln!(self.out(), "Unknown or invalid option {option}");
                if !prompted {
                    let _ = writeln!(
                        self.out(),
                        "--Expecting PRICE <price>, or QUANTITY <change>, or  END"
                    );
                    return false;
                }
            }
        }

        let order = self.orders.get_mut(&id).expect("order exists");
        let symbol = order.symbol().to_string();
        self.books
            .get_mut(&symbol)
            .expect("book exists")
            .replace(&mut order.request, quantity_change, price);
        self.process_notices(&symbol);
        let mut line = String::from("Requested Modify");
        if quantity_change != SIZE_UNCHANGED {
            let _ = write!(line, " QUANTITY  += {quantity_change}");
        }
        if price != PRICE_UNCHANGED {
            let _ = write!(line, " PRICE {price}");
        }
        let _ = writeln!(self.out(), "{line}");
        true
    }

    fn do_display(&mut self, tokens: &[String], mut pos: usize) -> bool {
        let mut verbose = false;
        let mut parameter = next_token(tokens, &mut pos);
        if parameter.is_empty() {
            parameter = prompt_for_string("+ or #OrderId or -orderOffset or symbol or \"ALL\"", true);
        } else {
            pos -= 1; // Don't consume this parameter yet.
        }
        if parameter.starts_with('+') {
            verbose = true;
            if parameter.len() > 1 {
                parameter.remove(0);
            } else {
                pos += 1; // Now consume the first parameter, whether or not it's there.
                parameter = next_token(tokens, &mut pos);
                if parameter.is_empty() {
                    parameter =
                        prompt_for_string("#OrderId or -orderOffset or symbol or \"ALL\"", true);
                }
            }
        }
        let first = parameter.chars().next();
        if matches!(first, Some('#' | '-')) || first.is_some_and(|c| c.is_ascii_digit()) {
            // As in C++, the id is looked up as typed: no '#' stripping or
            // relative addressing here.
            if let Some(id) = self.find_existing_order(&parameter) {
                let line = self.orders[&id].to_string();
                let _ = writeln!(self.out(), "{line}");
                return true;
            }
        }

        // Not an order id. Try for a symbol.
        let symbol = parameter;
        if self.symbol_is_defined(&symbol) {
            for order in self.orders.values_mut() {
                if order.symbol() == symbol {
                    let _ = writeln!(self.log, "{}", order.verbose(verbose));
                    order.verbose(false);
                }
            }
            let book = &self.books[&symbol];
            let _ = Self::log_book(&mut *self.log, book);
            true
        } else if symbol == "ALL" {
            for order in self.orders.values_mut() {
                let _ = writeln!(self.log, "{}", order.verbose(verbose));
                order.verbose(false);
            }
            for (symbol, book) in &self.books {
                let _ = writeln!(self.log, "Order book for {symbol}");
                let _ = Self::log_book(&mut *self.log, book);
            }
            true
        } else {
            let _ = writeln!(self.out(), "--Unknown symbol: {symbol}");
            false
        }
    }

    /// `OrderBook::log`: asks worst first, then bids best first. Stop orders
    /// that have not been triggered are not shown.
    fn log_book(out: &mut dyn Write, book: &Book) -> std::io::Result<()> {
        fn key(order: &RestingOrder) -> String {
            let side = if order.is_buy { "Buy at " } else { "Sell at " };
            if order.price == MARKET_ORDER_PRICE {
                format!("{side}Market")
            } else {
                format!("{side}{}", order.price)
            }
        }
        let asks: Vec<&RestingOrder> = book.asks().collect();
        for ask in asks.iter().rev() {
            writeln!(out, "  Ask {} @ {}", ask.open_qty, key(ask))?;
        }
        for bid in book.bids() {
            writeln!(out, "  Bid {} @ {}", bid.open_qty, key(bid))?;
        }
        Ok(())
    }

    fn symbol_is_defined(&self, symbol: &str) -> bool {
        self.books.contains_key(symbol)
    }

    fn add_book(&mut self, symbol: &str, use_depth_book: bool) {
        let depth = if use_depth_book {
            let _ = writeln!(self.out(), "Create new depth order book for {symbol}");
            Some(DepthBook::with_listener(DepthPrinter {
                symbol: symbol.to_string(),
                reports: Vec::new(),
            }))
        } else {
            let _ = writeln!(self.out(), "Create new order book for {symbol}");
            None
        };
        let listener = BookListener {
            depth,
            notices: Vec::new(),
        };
        self.books
            .insert(symbol.to_string(), OrderBook::with_listener(symbol, listener));
    }

    /// Read an order id from the tokens (or the console), accepting `#id` and
    /// `-offset` relative to the next order id. Returns the order's key.
    fn find_existing_order_tokens(&mut self, tokens: &[String], position: &mut usize) -> Option<String> {
        let mut order_id = trim(&next_token(tokens, position));
        if order_id.is_empty() {
            order_id = trim(&prompt_for_string("Order Id#", true));
        }
        if let Some(rest) = order_id.strip_prefix('#') {
            order_id = trim(rest);
            if order_id.is_empty() {
                let _ = writeln!(self.out(), "--Expecting #orderID");
                return None;
            }
        }
        if order_id.starts_with('-') {
            let offset = to_int32(&order_id);
            if offset == INVALID_INT32 {
                let _ = writeln!(self.out(), "--Expecting orderID or offset");
                return None;
            }
            let number = self
                .order_id_seed
                .wrapping_add(1)
                .wrapping_add(offset as u32);
            order_id = number.to_string();
        }
        self.find_existing_order(&order_id)
    }

    fn find_existing_order(&mut self, order_id: &str) -> Option<String> {
        let Some(order) = self.orders.get(order_id) else {
            let _ = writeln!(self.out(), "--Can't find OrderID #{order_id}");
            return None;
        };
        let symbol = order.symbol().to_string();
        if !self.books.contains_key(&symbol) {
            let _ = writeln!(self.out(), "--No order book for symbol{symbol}");
            return None;
        }
        Some(order_id.to_string())
    }

    /// Print what the last operation on `symbol`'s book reported, as the C++
    /// listener callbacks would have.
    fn process_notices(&mut self, symbol: &str) {
        let book = self.books.get_mut(symbol).expect("book exists");
        let notices = std::mem::take(&mut book.listener_mut().notices);
        for notice in notices {
            match notice {
                Notice::Text(text) => {
                    let _ = self.log.write_all(text.as_bytes());
                }
                Notice::Event(event) => self.on_event(symbol, &event),
            }
        }
        let _ = self.log.flush();
    }

    fn order(&mut self, id: u64) -> &mut Order {
        self.orders
            .get_mut(&id.to_string())
            .expect("event for a known order")
    }

    fn on_event(&mut self, symbol: &str, event: &Event) {
        match *event {
            Event::Accept { id, .. } | Event::AcceptStop { id } => {
                let order = self.order(id);
                order.on_accepted();
                let line = format!("\tAccepted: {order}");
                let _ = writeln!(self.log, "{line}");
            }
            Event::Reject { id, reason } => {
                let order = self.order(id);
                order.on_rejected(reason);
                let line = format!("\tRejected: {order} {reason}");
                let _ = writeln!(self.log, "{line}");
            }
            Event::Fill {
                inbound,
                matched,
                qty,
                price,
                ..
            } => {
                self.order(inbound).on_filled(qty, price);
                self.order(matched).on_filled(qty, price);
                for id in [inbound, matched] {
                    let order = self.order(id);
                    let verb = if order.is_buy() { "\tBought: " } else { "\tSold: " };
                    let line = format!("{verb}{qty} Shares for {price} {order}");
                    let _ = writeln!(self.log, "{line}");
                }
                let _ = writeln!(self.log, "\tTrade: {qty} {symbol} Cost {price}");
            }
            Event::Cancel { id, .. } | Event::CancelStop { id } | Event::Expire { id, .. } => {
                let order = self.order(id);
                order.on_cancelled();
                let line = format!("\tCanceled: {order}");
                let _ = writeln!(self.log, "{line}");
            }
            Event::CancelReject { id, reason } => {
                let order = self.order(id);
                order.on_cancel_rejected(reason);
                let line = format!("\tCancel Reject: {order} {reason}");
                let _ = writeln!(self.log, "{line}");
            }
            Event::Replace {
                id,
                size_delta,
                new_price,
                ..
            } => {
                let order = self.order(id);
                order.on_replaced(size_delta as i32, new_price);
                let mut line = String::from("\tModify ");
                if size_delta != SIZE_UNCHANGED {
                    let _ = write!(line, " QUANTITY  += {size_delta}");
                }
                if new_price != PRICE_UNCHANGED {
                    let _ = write!(line, " PRICE {new_price}");
                }
                let _ = write!(line, "{order}");
                let _ = writeln!(self.log, "{line}");
            }
            Event::ReplaceReject { id, reason } => {
                let order = self.order(id);
                order.on_replace_rejected(reason);
                let line = format!("\tReplace Reject: {order} {reason}");
                let _ = writeln!(self.log, "{line}");
            }
            Event::TriggerStop { .. } => {}
            Event::BookUpdate => {
                let _ = writeln!(self.log, "\tBook Change:  {symbol}");
            }
        }
    }
}
