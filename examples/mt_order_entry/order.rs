//! The application's order record, ported from `Order.h` / `Order.cpp`.
//!
//! In C++ the book holds `std::shared_ptr<Order>` and calls back with it. The
//! Rust book instead takes a plain [`liquibook::Order`] value and reports
//! events by numeric id, so this record keeps the request it submitted
//! (`request`, needed again for cancel and replace) and is looked up by id
//! when the market handles each event.
//!
//! The integer widths of the C++ fields (`int32_t` open quantity, `uint32_t`
//! fill cost) are kept, with wrapping arithmetic, so the display matches.

use std::fmt;

use liquibook::{OrderConditions, Price, Quantity, Side, SIZE_UNCHANGED};

/// Order life cycle states.
#[allow(dead_code)] // Unknown, PartialFilled and the *Requested states are never recorded, as in C++.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Submitted,
    Rejected,
    Accepted,
    ModifyRequested,
    ModifyRejected,
    Modified,
    PartialFilled,
    Filled,
    CancelRequested,
    CancelRejected,
    Cancelled,
    Unknown,
}

/// One entry in an order's history.
#[derive(Clone, Debug)]
pub struct StateChange {
    pub state: State,
    pub description: String,
}

impl StateChange {
    fn new(state: State, description: impl Into<String>) -> Self {
        Self {
            state,
            description: description.into(),
        }
    }
}

impl fmt::Display for StateChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self.state {
            State::Submitted => "Submitted ",
            State::Rejected => "Rejected ",
            State::Accepted => "Accepted ",
            State::ModifyRequested => "ModifyRequested ",
            State::ModifyRejected => "ModifyRejected ",
            State::Modified => "Modified ",
            State::PartialFilled => "PartialFilled ",
            State::Filled => "Filled ",
            State::CancelRequested => "CancelRequested ",
            State::CancelRejected => "CancelRejected ",
            State::Cancelled => "Cancelled ",
            State::Unknown => "Unknown ",
        };
        write!(f, "{{{name}{}}}", self.description)
    }
}

pub struct Order {
    id: String,
    buy_side: bool,
    symbol: String,
    quantity: Quantity,
    price: Price,
    stop_price: Price,
    aon: bool,
    ioc: bool,
    /// Never updated, as in the C++ version, so "Filled:" is never shown.
    quantity_filled: Quantity,
    quantity_on_market: i32,
    fill_cost: u32,
    history: Vec<StateChange>,
    verbose: bool,
    /// What was given to the book; the book updates it on replace.
    pub request: liquibook::Order,
}

impl Order {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: u64,
        buy_side: bool,
        quantity: Quantity,
        symbol: String,
        price: Price,
        stop_price: Price,
        aon: bool,
        ioc: bool,
    ) -> Self {
        let side = if buy_side { Side::Buy } else { Side::Sell };
        let mut conditions = OrderConditions::NONE;
        if aon {
            conditions = conditions | OrderConditions::ALL_OR_NONE;
        }
        if ioc {
            conditions = conditions | OrderConditions::IMMEDIATE_OR_CANCEL;
        }
        let request = liquibook::Order::limit(id, side, price, quantity)
            .with_stop_price(stop_price)
            .with_conditions(conditions);
        Self {
            id: id.to_string(),
            buy_side,
            symbol,
            quantity,
            price,
            stop_price,
            aon,
            ioc,
            quantity_filled: 0,
            quantity_on_market: 0,
            fill_cost: 0,
            history: Vec::new(),
            verbose: false,
            request,
        }
    }

    pub fn order_id(&self) -> &str {
        &self.id
    }

    pub fn is_buy(&self) -> bool {
        self.buy_side
    }

    pub fn symbol(&self) -> &str {
        &self.symbol
    }

    pub fn current_state(&self) -> &StateChange {
        self.history.last().expect("order has a history")
    }

    /// Set verbose display; returns `self` for chaining into a display, like C++.
    pub fn verbose(&mut self, verbose: bool) -> &mut Self {
        self.verbose = verbose;
        self
    }

    pub fn on_submitted(&mut self) {
        let side = if self.buy_side { "BUY " } else { "SELL " };
        let price = if self.price == 0 {
            "MKT".to_string()
        } else {
            self.price.to_string()
        };
        let msg = format!("{side}{} {} @{price}", self.quantity, self.symbol);
        self.history.push(StateChange::new(State::Submitted, msg));
    }

    pub fn on_accepted(&mut self) {
        self.quantity_on_market = self.quantity as i32;
        self.history.push(StateChange::new(State::Accepted, ""));
    }

    pub fn on_rejected(&mut self, reason: &str) {
        self.history.push(StateChange::new(State::Rejected, reason));
    }

    pub fn on_filled(&mut self, fill_qty: Quantity, fill_cost: u64) {
        self.quantity_on_market = self.quantity_on_market.wrapping_sub(fill_qty as i32);
        self.fill_cost = self.fill_cost.wrapping_add(fill_cost as u32);
        let msg = format!("{fill_qty} for {fill_cost}");
        self.history.push(StateChange::new(State::Filled, msg));
    }

    pub fn on_cancelled(&mut self) {
        self.quantity_on_market = 0;
        self.history.push(StateChange::new(State::Cancelled, ""));
    }

    pub fn on_cancel_rejected(&mut self, reason: &str) {
        self.history.push(StateChange::new(State::CancelRejected, reason));
    }

    /// `size_delta` is an `int32_t` in the C++ signature, so it is truncated.
    pub fn on_replaced(&mut self, size_delta: i32, new_price: Price) {
        let mut msg = String::new();
        if i64::from(size_delta) != SIZE_UNCHANGED {
            self.quantity = self.quantity.wrapping_add_signed(i64::from(size_delta));
            self.quantity_on_market = self.quantity_on_market.wrapping_add(size_delta);
            msg.push_str(&format!("Quantity change: {size_delta} "));
        }
        if new_price != liquibook::PRICE_UNCHANGED {
            self.price = new_price;
            msg.push_str(&format!("New Price {new_price}"));
        }
        self.history.push(StateChange::new(State::Modified, msg));
    }

    pub fn on_replace_rejected(&mut self, reason: &str) {
        self.history.push(StateChange::new(State::ModifyRejected, reason));
    }
}

impl fmt::Display for Order {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[#{}", self.id)?;
        write!(f, " {}", if self.buy_side { "BUY" } else { "SELL" })?;
        write!(f, " {}", self.quantity)?;
        write!(f, " {}", self.symbol)?;
        if self.price == 0 {
            write!(f, " MKT")?;
        } else {
            write!(f, " ${}", self.price)?;
        }
        if self.stop_price != 0 {
            write!(f, " STOP {}", self.stop_price)?;
        }
        write!(
            f,
            "{}{}",
            if self.aon { " AON" } else { "" },
            if self.ioc { " IOC" } else { "" }
        )?;
        let on_market = self.quantity_on_market as u32;
        if on_market != 0 {
            write!(f, " Open: {on_market}")?;
        }
        if self.quantity_filled != 0 {
            write!(f, " Filled: {}", self.quantity_filled)?;
        }
        if self.fill_cost != 0 {
            write!(f, " Cost: {}", self.fill_cost)?;
        }
        if self.verbose {
            for event in &self.history {
                write!(f, "\n\t{event}")?;
            }
        } else {
            write!(f, " Last Event:{}", self.current_state())?;
        }
        write!(f, "]")
    }
}
