//! Direct port of `test/unit/ut_depth.cpp`: verifies `Depth<5>` level
//! ordering, aggregation, erasure, quantity updates, replacement, and
//! per-slot change stamps.

use liquibook::{ChangeId, Depth, DepthLevel, Price, Quantity};

type SizedDepth = Depth<5>;

struct ChangedChecker {
    last_change: ChangeId,
}

impl ChangedChecker {
    fn new(depth: &SizedDepth) -> Self {
        Self {
            last_change: depth.last_change(),
        }
    }

    fn reset(&mut self, depth: &SizedDepth) {
        self.last_change = depth.last_change();
    }

    fn verify_bid_changed(&self, depth: &SizedDepth, expected: [bool; 5]) {
        let actual = depth
            .bid_levels()
            .map(|l| l.changed_since(self.last_change));
        assert_eq!(actual, expected, "bid changed flags mismatch");
    }

    fn verify_ask_changed(&self, depth: &SizedDepth, expected: [bool; 5]) {
        let actual = depth
            .ask_levels()
            .map(|l| l.changed_since(self.last_change));
        assert_eq!(actual, expected, "ask changed flags mismatch");
    }
}

fn assert_levels(levels: &[DepthLevel; 5], expected: &[(Price, u32, Quantity)]) {
    for (i, &(price, count, qty)) in expected.iter().enumerate() {
        let l = &levels[i];
        assert_eq!(
            (l.price(), l.order_count(), l.aggregate_qty()),
            (price, count, qty),
            "level[{i}] mismatch"
        );
    }
}

#[test]
fn test_add_bid() {
    let mut depth = SizedDepth::new();
    let cc = ChangedChecker::new(&depth);
    depth.add_order(1234, 100, true);
    assert_levels(depth.bid_levels(), &[(1234, 1, 100)]);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
}

#[test]
fn test_add_bids() {
    let mut depth = SizedDepth::new();
    let cc = ChangedChecker::new(&depth);
    depth.add_order(1234, 100, true);
    depth.add_order(1234, 200, true);
    depth.add_order(1234, 300, true);
    assert_levels(depth.bid_levels(), &[(1234, 3, 600)]);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
}

#[test]
fn test_append_bid_levels() {
    let mut depth = SizedDepth::new();
    let cc = ChangedChecker::new(&depth);
    depth.add_order(1236, 300, true);
    depth.add_order(1235, 200, true);
    depth.add_order(1232, 100, true);
    depth.add_order(1235, 400, true);
    assert_levels(
        depth.bid_levels(),
        &[(1236, 1, 300), (1235, 2, 600), (1232, 1, 100)],
    );
    cc.verify_bid_changed(&depth, [true, true, true, false, false]);
}

#[test]
fn test_insert_bid_levels() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 800, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1236, 300, true);
    cc.verify_bid_changed(&depth, [true, true, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, true);
    cc.verify_bid_changed(&depth, [false, true, true, true, false]);
    cc.reset(&depth);

    depth.add_order(1234, 900, true);
    cc.verify_bid_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1231, 700, true);
    cc.verify_bid_changed(&depth, [false, false, false, false, true]);
    cc.reset(&depth);

    depth.add_order(1235, 400, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1231, 500, true);
    cc.verify_bid_changed(&depth, [false, false, false, false, true]);
    cc.reset(&depth);

    depth.add_order(1233, 200, true);
    cc.verify_bid_changed(&depth, [false, false, false, true, true]);
    cc.reset(&depth);

    assert_levels(
        depth.bid_levels(),
        &[
            (1236, 1, 300),
            (1235, 2, 600),
            (1234, 2, 1700),
            (1233, 1, 200),
            (1232, 1, 100),
        ],
    );
}

#[test]
fn test_insert_bid_levels_past_5() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 800, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1236, 300, true);
    cc.verify_bid_changed(&depth, [true, true, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1231, 700, true);
    cc.verify_bid_changed(&depth, [false, false, false, true, false]);
    cc.reset(&depth);

    depth.add_order(1234, 900, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, true);
    cc.verify_bid_changed(&depth, [false, true, true, true, true]);
    cc.reset(&depth);

    depth.add_order(1235, 200, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1231, 500, true);
    cc.verify_bid_changed(&depth, [false, false, false, false, true]);
    cc.reset(&depth);

    depth.add_order(1230, 200, true);
    cc.verify_bid_changed(&depth, [false, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1229, 200, true);
    cc.verify_bid_changed(&depth, [false, false, false, false, false]);
    cc.reset(&depth);

    assert_levels(
        depth.bid_levels(),
        &[
            (1236, 1, 300),
            (1235, 2, 600),
            (1234, 2, 1700),
            (1232, 1, 100),
            (1231, 2, 1200),
        ],
    );
}

#[test]
fn test_insert_bid_levels_truncate_5() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 800, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1236, 300, true);
    cc.verify_bid_changed(&depth, [true, true, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1231, 700, true);
    cc.verify_bid_changed(&depth, [false, false, false, true, false]);
    cc.reset(&depth);

    depth.add_order(1234, 900, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, true);
    cc.verify_bid_changed(&depth, [false, true, true, true, true]);
    cc.reset(&depth);

    depth.add_order(1235, 200, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1231, 500, true);
    cc.verify_bid_changed(&depth, [false, false, false, false, true]);
    cc.reset(&depth);

    depth.add_order(1230, 200, true);
    cc.verify_bid_changed(&depth, [false, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1238, 200, true);
    cc.verify_bid_changed(&depth, [true, true, true, true, true]);
    cc.reset(&depth);

    depth.add_order(1238, 250, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1237, 500, true);
    cc.verify_bid_changed(&depth, [false, true, true, true, true]);
    cc.reset(&depth);

    assert_levels(
        depth.bid_levels(),
        &[
            (1238, 2, 450),
            (1237, 1, 500),
            (1236, 1, 300),
            (1235, 2, 600),
            (1234, 2, 1700),
        ],
    );
}

#[test]
fn test_close_bid() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 300, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1234, 500, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    assert!(!depth.close_order(1234, 300, true));
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    assert_levels(depth.bid_levels(), &[(1234, 1, 500)]);
}

#[test]
fn test_close_erase_bid() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1235, 300, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1234, 500, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1233, 200, true);
    cc.verify_bid_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    assert!(!depth.close_order(1235, 300, true));
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    assert!(depth.close_order(1235, 400, true));
    cc.verify_bid_changed(&depth, [true, true, true, false, false]);
    assert_levels(depth.bid_levels(), &[(1234, 1, 500), (1233, 1, 200)]);
}

#[test]
fn test_add_close_add_bid() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 300, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.close_order(1234, 300, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1233, 200, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    assert_levels(depth.bid_levels(), &[(1233, 1, 200), (0, 0, 0)]);
}

#[test]
fn test_add_close_add_higher_bid() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 300, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.close_order(1234, 300, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    assert_levels(depth.bid_levels(), &[(1235, 1, 200), (0, 0, 0)]);
}

#[test]
fn test_close_bids_free_levels() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 800, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1236, 300, true);
    cc.verify_bid_changed(&depth, [true, true, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, true);
    cc.verify_bid_changed(&depth, [false, true, true, true, false]);
    cc.reset(&depth);

    depth.add_order(1234, 900, true);
    cc.verify_bid_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1231, 700, true);
    cc.verify_bid_changed(&depth, [false, false, false, false, true]);
    cc.reset(&depth);

    depth.add_order(1235, 400, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1231, 500, true);
    cc.verify_bid_changed(&depth, [false, false, false, false, true]);
    cc.reset(&depth);

    depth.close_order(1234, 900, true);
    cc.verify_bid_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.close_order(1232, 100, true);
    cc.verify_bid_changed(&depth, [false, false, false, true, true]);
    cc.reset(&depth);

    depth.close_order(1236, 300, true);
    cc.verify_bid_changed(&depth, [true, true, true, true, false]);
    cc.reset(&depth);

    assert_levels(
        depth.bid_levels(),
        &[
            (1235, 2, 600),
            (1234, 1, 800),
            (1231, 2, 1200),
            (0, 0, 0),
            (0, 0, 0),
        ],
    );

    depth.add_order(1233, 350, true);
    cc.verify_bid_changed(&depth, [false, false, true, true, false]);
    cc.reset(&depth);

    depth.add_order(1236, 300, true);
    cc.verify_bid_changed(&depth, [true, true, true, true, true]);
    cc.reset(&depth);

    depth.add_order(1231, 700, true);
    cc.verify_bid_changed(&depth, [false, false, false, false, true]);
    cc.reset(&depth);

    assert_levels(
        depth.bid_levels(),
        &[
            (1236, 1, 300),
            (1235, 2, 600),
            (1234, 1, 800),
            (1233, 1, 350),
            (1231, 3, 1900),
        ],
    );
}

#[test]
fn test_increase_bid() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1236, 300, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, true);
    cc.verify_bid_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1232, 37, true);
    cc.verify_bid_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1232, 41, true);
    cc.verify_bid_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1235, 201, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    assert_levels(
        depth.bid_levels(),
        &[(1236, 1, 300), (1235, 2, 801), (1232, 1, 178)],
    );
}

#[test]
fn test_decrease_bid() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1236, 300, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, true);
    cc.verify_bid_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1236, -37, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1236, -41, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1235, -201, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    assert_levels(
        depth.bid_levels(),
        &[(1236, 1, 222), (1235, 2, 399), (1232, 1, 100)],
    );
}

#[test]
fn test_increase_decrease_bid() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1236, 300, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, true);
    cc.verify_bid_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1236, 37, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1235, -41, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1232, 60, true);
    cc.verify_bid_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1236, -41, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1236, 210, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    assert_levels(
        depth.bid_levels(),
        &[(1236, 1, 506), (1235, 2, 559), (1232, 1, 160)],
    );
}

#[test]
fn test_add_ask() {
    let mut depth = SizedDepth::new();
    let cc = ChangedChecker::new(&depth);
    depth.add_order(1234, 100, false);
    assert_levels(depth.ask_levels(), &[(1234, 1, 100)]);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
}

#[test]
fn test_add_asks() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 100, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1234, 200, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1234, 300, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);

    assert_levels(depth.ask_levels(), &[(1234, 3, 600)]);
}

#[test]
fn test_append_ask_levels() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1236, 300, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, false);
    cc.verify_ask_changed(&depth, [true, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, false);
    cc.verify_ask_changed(&depth, [true, true, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, false);
    cc.verify_ask_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    assert_levels(
        depth.ask_levels(),
        &[(1232, 1, 100), (1235, 2, 600), (1236, 1, 300)],
    );
}

#[test]
fn test_insert_ask_levels() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 800, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, false);
    cc.verify_ask_changed(&depth, [true, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1236, 300, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, false);
    cc.verify_ask_changed(&depth, [false, false, true, true, false]);
    cc.reset(&depth);

    depth.add_order(1234, 900, false);
    cc.verify_ask_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1231, 700, false);
    depth.add_order(1235, 400, false);
    depth.add_order(1231, 500, false);

    assert_levels(
        depth.ask_levels(),
        &[
            (1231, 2, 1200),
            (1232, 1, 100),
            (1234, 2, 1700),
            (1235, 2, 600),
            (1236, 1, 300),
        ],
    );
}

#[test]
fn test_insert_ask_levels_past_5() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 800, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, false);
    cc.verify_ask_changed(&depth, [true, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1236, 300, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1231, 700, false);
    cc.verify_ask_changed(&depth, [true, true, true, true, false]);
    cc.reset(&depth);

    depth.add_order(1234, 900, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, false);
    cc.verify_ask_changed(&depth, [false, false, false, true, true]);
    cc.reset(&depth);

    depth.add_order(1235, 200, false);
    cc.verify_ask_changed(&depth, [false, false, false, true, false]);
    cc.reset(&depth);

    depth.add_order(1231, 500, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1230, 200, false);
    cc.verify_ask_changed(&depth, [true, true, true, true, true]);
    cc.reset(&depth);

    depth.add_order(1229, 200, false);
    cc.verify_ask_changed(&depth, [true, true, true, true, true]);
    cc.reset(&depth);

    assert_levels(
        depth.ask_levels(),
        &[
            (1229, 1, 200),
            (1230, 1, 200),
            (1231, 2, 1200),
            (1232, 1, 100),
            (1234, 2, 1700),
        ],
    );
}

#[test]
fn test_insert_ask_levels_truncate_5() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 800, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, false);
    cc.verify_ask_changed(&depth, [true, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1236, 300, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1231, 700, false);
    cc.verify_ask_changed(&depth, [true, true, true, true, false]);
    cc.reset(&depth);

    depth.add_order(1234, 900, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, false);
    cc.verify_ask_changed(&depth, [false, false, false, true, true]);
    cc.reset(&depth);

    depth.add_order(1235, 200, false);
    cc.verify_ask_changed(&depth, [false, false, false, true, false]);
    cc.reset(&depth);

    depth.add_order(1231, 500, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1230, 200, false);
    cc.verify_ask_changed(&depth, [true, true, true, true, true]);
    cc.reset(&depth);

    depth.add_order(1238, 200, false);
    cc.verify_ask_changed(&depth, [false, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 250, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1237, 500, false);
    cc.verify_ask_changed(&depth, [false, false, false, false, false]);
    cc.reset(&depth);

    assert_levels(
        depth.ask_levels(),
        &[
            (1230, 1, 200),
            (1231, 2, 1200),
            (1232, 2, 350),
            (1234, 2, 1700),
            (1235, 2, 600),
        ],
    );
}

#[test]
fn test_close_ask() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 300, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1234, 500, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    assert!(!depth.close_order(1234, 300, false));
    assert_levels(depth.ask_levels(), &[(1234, 1, 500)]);
}

#[test]
fn test_close_erase_ask() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1233, 300, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1234, 500, false);
    cc.verify_ask_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1233, 400, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    assert!(!depth.close_order(1233, 300, false));
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    assert!(depth.close_order(1233, 400, false));
    cc.verify_ask_changed(&depth, [true, true, false, false, false]);
    cc.reset(&depth);

    assert_levels(depth.ask_levels(), &[(1234, 1, 500)]);
}

#[test]
fn test_add_close_add_ask() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 300, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.close_order(1234, 300, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1233, 200, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    assert_levels(depth.ask_levels(), &[(1233, 1, 200), (0, 0, 0)]);
}

#[test]
fn test_add_close_add_higher_ask() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 300, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.close_order(1234, 300, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    assert_levels(depth.ask_levels(), &[(1235, 1, 200), (0, 0, 0)]);
}

#[test]
fn test_close_asks_free_levels() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1234, 800, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, false);
    cc.verify_ask_changed(&depth, [true, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1236, 300, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, false);
    cc.verify_ask_changed(&depth, [false, false, true, true, false]);
    cc.reset(&depth);

    depth.add_order(1234, 900, false);
    cc.verify_ask_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1231, 700, false);
    cc.verify_ask_changed(&depth, [true, true, true, true, true]);
    cc.reset(&depth);

    depth.add_order(1235, 400, false);
    cc.verify_ask_changed(&depth, [false, false, false, true, false]);
    cc.reset(&depth);

    depth.add_order(1231, 500, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.close_order(1234, 900, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.close_order(1232, 100, false);
    cc.verify_ask_changed(&depth, [false, true, true, true, true]);
    cc.reset(&depth);

    depth.close_order(1236, 100, false);
    cc.verify_ask_changed(&depth, [false, false, false, true, false]);
    cc.reset(&depth);

    assert_levels(
        depth.ask_levels(),
        &[
            (1231, 2, 1200),
            (1234, 1, 800),
            (1235, 2, 600),
            (0, 0, 0),
            (0, 0, 0),
        ],
    );

    depth.add_order(1233, 350, false);
    depth.add_order(1236, 300, false);
    depth.add_order(1231, 700, false);

    assert_levels(
        depth.ask_levels(),
        &[
            (1231, 3, 1900),
            (1233, 1, 350),
            (1234, 1, 800),
            (1235, 2, 600),
            (1236, 1, 300),
        ],
    );
}

#[test]
fn test_increase_ask() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1236, 300, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, false);
    cc.verify_ask_changed(&depth, [true, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, false);
    cc.verify_ask_changed(&depth, [true, true, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, false);
    cc.verify_ask_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1232, 37, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1232, 41, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1235, 201, false);
    cc.verify_ask_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    assert_levels(
        depth.ask_levels(),
        &[(1232, 1, 178), (1235, 2, 801), (1236, 1, 300)],
    );
}

#[test]
fn test_decrease_ask() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1236, 300, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, false);
    cc.verify_ask_changed(&depth, [true, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, false);
    cc.verify_ask_changed(&depth, [true, true, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, false);
    cc.verify_ask_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1236, -37, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1236, -41, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1235, -201, false);
    cc.verify_ask_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    assert_levels(
        depth.ask_levels(),
        &[(1232, 1, 100), (1235, 2, 399), (1236, 1, 222)],
    );
}

#[test]
fn test_increase_decrease_ask() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1236, 300, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, false);
    cc.verify_ask_changed(&depth, [true, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, false);
    cc.verify_ask_changed(&depth, [true, true, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, false);
    cc.verify_ask_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1236, 37, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1235, -41, false);
    cc.verify_ask_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1232, 51, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1236, -41, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.change_qty_order(1236, 201, false);
    cc.verify_ask_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    assert_levels(
        depth.ask_levels(),
        &[(1232, 1, 151), (1235, 2, 559), (1236, 1, 497)],
    );
}

#[test]
fn test_replace_bid() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1236, 300, true);
    cc.verify_bid_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, true);
    cc.verify_bid_changed(&depth, [false, false, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, true);
    cc.verify_bid_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    assert_levels(
        depth.bid_levels(),
        &[(1236, 1, 300), (1235, 2, 600), (1232, 1, 100)],
    );

    depth.replace_order(1235, 1237, 200, 200, true);
    assert_levels(
        depth.bid_levels(),
        &[
            (1237, 1, 200),
            (1236, 1, 300),
            (1235, 1, 400),
            (1232, 1, 100),
        ],
    );
    cc.verify_bid_changed(&depth, [true, true, true, true, false]);
}

#[test]
fn test_replace_ask() {
    let mut depth = SizedDepth::new();
    let mut cc = ChangedChecker::new(&depth);

    depth.add_order(1236, 300, false);
    cc.verify_ask_changed(&depth, [true, false, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 200, false);
    cc.verify_ask_changed(&depth, [true, true, false, false, false]);
    cc.reset(&depth);

    depth.add_order(1232, 100, false);
    cc.verify_ask_changed(&depth, [true, true, true, false, false]);
    cc.reset(&depth);

    depth.add_order(1235, 400, false);
    cc.verify_ask_changed(&depth, [false, true, false, false, false]);
    cc.reset(&depth);

    assert_levels(
        depth.ask_levels(),
        &[(1232, 1, 100), (1235, 2, 600), (1236, 1, 300)],
    );

    depth.replace_order(1235, 1237, 200, 200, false);
    assert_levels(
        depth.ask_levels(),
        &[
            (1232, 1, 100),
            (1235, 1, 400),
            (1236, 1, 300),
            (1237, 1, 200),
        ],
    );
    cc.verify_ask_changed(&depth, [false, true, false, true, false]);
}

#[test]
fn test_fill_bid_price_not_in_depth() {
    let mut depth = SizedDepth::new();
    depth.add_order(990, 100, true);
    depth.add_order(1000, 100, false);
    let before = depth.last_change();
    depth.fill_order(980, 10, false, true);
    assert_levels(depth.bid_levels(), &[(990, 1, 100)]);
    assert_levels(depth.ask_levels(), &[(1000, 1, 100)]);
    assert_eq!(before, depth.last_change());
}

#[test]
fn test_fill_ask_price_not_in_depth() {
    let mut depth = SizedDepth::new();
    depth.add_order(990, 100, true);
    depth.add_order(1000, 100, false);
    let before = depth.last_change();
    depth.fill_order(1010, 10, false, false);
    assert_levels(depth.ask_levels(), &[(1000, 1, 100)]);
    assert_eq!(before, depth.last_change());
    depth.ignore_fill_qty(5, false);
    depth.ignore_fill_qty(5, true);
}
