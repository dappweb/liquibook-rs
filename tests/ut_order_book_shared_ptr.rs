//! Port of `test/unit/ut_order_book_shared_ptr.cpp`.
//!
//! N/A: the C++ file checks that `OrderBook` works with
//! `std::shared_ptr<SimpleOrder>` as its order pointer type. The Rust book
//! has no order pointer type parameter: it copies each `Order` (a `Copy`
//! value) and refers back to it only by `OrderId`, so there is no shared
//! ownership to test. What is kept is the observable behaviour: the book
//! accepts, matches and cancels orders correctly while the caller holds its
//! own copy of each order, and the caller's order state, rebuilt from the
//! events as `SharedPtrOrderBook::perform_callback` does, is as expected.
//!
//! Event mapping used by `SimpleOrders`: `Event::Accept` -> `accept()`,
//! `Event::Fill` -> `fill()` on both orders with cost `qty * price`,
//! `Event::Cancel` -> `cancel()`, `Event::Replace` -> `replace()`.

use std::collections::HashMap;

use liquibook::{Event, Listener, Order, OrderBook, OrderId, Price, Quantity, Side};

type Cost = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OrderState {
    New,
    Accepted,
    Complete,
    Cancelled,
}

#[derive(Clone, Copy, Debug)]
struct SimpleOrder {
    state: OrderState,
    order_qty: Quantity,
    filled_qty: Quantity,
    filled_cost: Cost,
}

impl SimpleOrder {
    fn open_qty(&self) -> Quantity {
        self.order_qty.saturating_sub(self.filled_qty)
    }

    fn accept(&mut self) {
        if self.state == OrderState::New {
            self.state = OrderState::Accepted;
        }
    }

    fn fill(&mut self, qty: Quantity, cost: Cost) {
        self.filled_qty += qty;
        self.filled_cost += cost;
        if self.open_qty() == 0 {
            self.state = OrderState::Complete;
        }
    }

    fn cancel(&mut self) {
        if self.state != OrderState::Complete {
            self.state = OrderState::Cancelled;
        }
    }

    fn replace(&mut self, size_delta: i64) {
        if self.state == OrderState::Accepted {
            self.order_qty = self.order_qty.saturating_add_signed(size_delta);
        }
    }
}

#[derive(Default)]
struct SimpleOrders(HashMap<OrderId, SimpleOrder>);

impl SimpleOrders {
    fn register(&mut self, order: &Order) {
        self.0.entry(order.id).or_insert(SimpleOrder {
            state: OrderState::New,
            order_qty: order.qty,
            filled_qty: 0,
            filled_cost: 0,
        });
    }

    fn get(&self, id: OrderId) -> &SimpleOrder {
        self.0.get(&id).expect("order registered")
    }

    fn get_mut(&mut self, id: OrderId) -> &mut SimpleOrder {
        self.0.get_mut(&id).expect("order registered")
    }
}

impl Listener for SimpleOrders {
    fn on_event(&mut self, event: &Event) {
        match *event {
            Event::Accept { id, .. } => self.get_mut(id).accept(),
            Event::Fill {
                inbound,
                matched,
                qty,
                price,
                ..
            } => {
                let fill_cost = price * qty;
                self.get_mut(inbound).fill(qty, fill_cost);
                self.get_mut(matched).fill(qty, fill_cost);
            }
            Event::Cancel { id, .. } => self.get_mut(id).cancel(),
            Event::Replace { id, size_delta, .. } => self.get_mut(id).replace(size_delta),
            _ => {}
        }
    }
}

type SharedPtrOrderBook = OrderBook<SimpleOrders>;

fn shared_ptr_order_book() -> SharedPtrOrderBook {
    OrderBook::with_listener("XYZ", SimpleOrders::default())
}

fn simple_order(id: OrderId, is_buy: bool, price: Price, qty: Quantity) -> Order {
    let side = if is_buy { Side::Buy } else { Side::Sell };
    Order::limit(id, side, price, qty)
}

fn state(book: &SharedPtrOrderBook, order: &Order) -> SimpleOrder {
    *book.listener().get(order.id)
}

fn add_and_verify(
    order_book: &mut SharedPtrOrderBook,
    order: &Order,
    match_expected: bool,
    complete_expected: bool,
) -> bool {
    order_book.listener_mut().register(order);
    let matched = order_book.add(order);
    if matched == match_expected {
        let st = state(order_book, order).state;
        if complete_expected {
            // State should be complete
            OrderState::Complete == st
        } else if order.immediate_or_cancel() {
            // State should be cancelled
            OrderState::Cancelled == st
        } else {
            // State should be accepted
            OrderState::Accepted == st
        }
    } else {
        false
    }
}

fn cancel_and_verify(
    order_book: &mut SharedPtrOrderBook,
    order: &Order,
    expected_state: OrderState,
) -> bool {
    order_book.cancel(order);
    expected_state == state(order_book, order).state
}

/// C++ `FillCheck`: captures the expected fill totals on construction and
/// verifies them when its scope ends (here, an explicit `verify`).
struct SharedFillCheck {
    order: Order,
    expected_filled_qty: Quantity,
    expected_open_qty: Quantity,
    expected_filled_cost: Cost,
}

impl SharedFillCheck {
    fn new(
        book: &mut SharedPtrOrderBook,
        order: &Order,
        filled_qty: Quantity,
        filled_cost: Cost,
    ) -> Self {
        book.listener_mut().register(order);
        let o = state(book, order);
        let expected_filled_qty = o.filled_qty + filled_qty;
        Self {
            order: *order,
            expected_filled_qty,
            expected_open_qty: o.order_qty - expected_filled_qty,
            expected_filled_cost: o.filled_cost + filled_cost,
        }
    }

    fn verify(&self, book: &SharedPtrOrderBook) {
        let o = state(book, &self.order);
        assert_eq!(
            self.expected_filled_qty, o.filled_qty,
            "Unexpected filled quantity (order {})",
            self.order.id
        );
        assert_eq!(
            self.expected_open_qty,
            o.open_qty(),
            "Unexpected open quantity (order {})",
            self.order.id
        );
        assert_eq!(
            self.expected_filled_cost, o.filled_cost,
            "Unexpected filled cost (order {})",
            self.order.id
        );
        if self.expected_open_qty == 0 {
            assert_eq!(
                OrderState::Complete,
                o.state,
                "Unexpected state with no open quantity (order {})",
                self.order.id
            );
        } else {
            let ioc = self.order.immediate_or_cancel();
            if !ioc {
                assert_eq!(
                    OrderState::Accepted,
                    o.state,
                    "Unexpected state with open quantity (order {})",
                    self.order.id
                );
            }
            if ioc {
                assert_eq!(
                    OrderState::Cancelled,
                    o.state,
                    "Unexpected state for IOC with open quantity (order {})",
                    self.order.id
                );
            }
        }
    }
}

#[test]
fn shared_pointer_build() {
    let mut order_book = shared_ptr_order_book();
    // N/A: `SimpleOrderPtr(new SimpleOrder(..))` heap allocation and
    // reference counting; the caller keeps plain copies.
    let ask1 = simple_order(0, false, 1252, 100);
    let ask0 = simple_order(1, false, 1251, 100);
    let bid1 = simple_order(2, true, 1251, 100);
    let bid0 = simple_order(3, true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut order_book, &bid0, false, false));
    assert!(add_and_verify(&mut order_book, &ask0, false, false));
    assert!(add_and_verify(&mut order_book, &ask1, false, false));

    // Verify sizes
    assert_eq!(1, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Match - complete
    {
        let fc1 = SharedFillCheck::new(&mut order_book, &bid1, 100, 125100);
        let fc2 = SharedFillCheck::new(&mut order_book, &ask0, 100, 125100);
        assert!(add_and_verify(&mut order_book, &bid1, true, true));
        fc2.verify(&order_book);
        fc1.verify(&order_book);
    }

    // Verify sizes
    assert_eq!(1, order_book.bid_count());
    assert_eq!(1, order_book.ask_count());
}

#[test]
fn shared_cancel_bid() {
    let mut order_book = shared_ptr_order_book();
    // N/A: `SimpleOrderPtr(new SimpleOrder(..))` heap allocation and
    // reference counting; the caller keeps plain copies.
    let ask1 = simple_order(0, false, 1252, 100);
    let ask0 = simple_order(1, false, 1251, 100);
    let bid0 = simple_order(2, true, 1250, 100);

    // No match
    assert!(add_and_verify(&mut order_book, &bid0, false, false));
    assert!(add_and_verify(&mut order_book, &ask0, false, false));
    assert!(add_and_verify(&mut order_book, &ask1, false, false));

    // Verify sizes
    assert_eq!(1, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());

    // Cancel bid
    assert!(cancel_and_verify(
        &mut order_book,
        &bid0,
        OrderState::Cancelled
    ));

    // Verify sizes
    assert_eq!(0, order_book.bid_count());
    assert_eq!(2, order_book.ask_count());
}
