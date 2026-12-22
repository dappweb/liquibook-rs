# liquibook-rs

High-performance, zero-dependency, deterministic order matching engine in Rust, open-sourced by [DappWeb](https://dappweb.ai) under the MIT License.

![liquibook-rs vs Binance spot matching](docs/liquibook-rs-vs-binance.jpg)

It provides two engines in one crate:

1. **`liquibook::OrderBook` / `DepthOrderBook`** — A faithful Rust port of [OCI Liquibook](https://github.com/enewhuis/liquibook), passing all 246 C++ unit-test parity cases.
2. **`liquibook::spot::Engine`** — A production-oriented, Binance-style spot matching engine built as a pure deterministic state machine.

## Spot Engine Highlights (`liquibook::spot`)

- **Core Semantics & Performance**: Market orders never rest; O(1) cancel via slab + intrusive doubly-linked FIFO price levels + index; contiguous event sequence numbers and trade IDs; exact integer arithmetic with overflow checks.
- **Order Types**: `Limit`, `LimitMaker` (post-only), `Market` (base or quote-sized `quoteOrderQty`), `StopLoss`, `StopLossLimit`, `TakeProfit`, `TakeProfitLimit`, `GTC` / `IOC` / `FOK`, four Self-Trade Prevention (`STP`) modes, priority-preserving `Amend`, atomic `CancelReplace`, and per-account `CancelAll`.
- **Symbol Filters**: Tick size, lot size, market lot size, min/max notional, percent price band, max iceberg parts, per-account max open orders, and trailing delta bounds.
- **Determinism & Disaster Recovery**: Pure `Engine::apply(ts, &Command) -> &[Event]` state machine (no wall clock, no RNG, no hash-map iteration); CRC32-framed binary input journal with torn-tail recovery; canonical snapshots with `state_hash()` and full replay verification.
- **Advanced Orders**: Iceberg orders, trailing stop (with optional activation price), `OCO`, `OTO`, and `OTOCO`.

## Integration Interfaces

Everything below goes through the same journaled, deterministic command stream, so replay and snapshots reproduce it exactly.

- **Trading status**: `Command::SetStatus(TradingStatus::{Normal, CancelOnly, Halted, Auction})`. `Halted` refuses every order command, `CancelOnly` accepts only `Cancel` / `CancelAll`, and refusals carry `RejectReason::TradingStatus`.
- **Call auction**: in `Auction` status, limit GTC orders rest without matching. `Engine::auction_price()` reports the indicative price and volume. Returning to `Normal` uncrosses the book at one price: the price that executes the most, then has the smallest imbalance, then is closest to the last price, then is the lowest. The engine then emits `AuctionUncross { price, qty }`.
- **Rule updates**: `Command::UpdateConfig(SymbolConfig)` changes filters at runtime. An invalid config, or one that changes `qty_scale`, is refused with `ControlRejected { InvalidConfig }`.
- **Ledger fields**: `Trade` carries an exact `notional` (`price * qty`, u128) and the remaining `taker_open` / `maker_open`. `NewOrder::with_client_order_id` / `with_user_data` are echoed in `Accepted` and `Engine::order()`, and kept in snapshots.
- **Book snapshot**: `Engine::book_snapshot(levels)` returns aggregated levels tagged with the event `seq`. Applying `Depth` events with a greater `seq` keeps a mirror current.
- **Callbacks and batches**: `apply_with(ts, &cmd, |event| ..)` and `apply_batch(&cmds, |event| ..)`.
- **Optional features** (the default build has no dependencies):
  - `serde`: `Serialize` / `Deserialize` for commands, events, orders, configs and snapshots.
  - `ffi`: a C ABI, declared in [`include/liquibook_spot.h`](include/liquibook_spot.h). See [`examples/ffi/demo.c`](examples/ffi/demo.c):

```bash
cargo rustc --release --lib --features ffi --crate-type staticlib
cc -O2 -Iinclude examples/ffi/demo.c target/release/libliquibook.a -o target/ffi_demo && ./target/ffi_demo
```

## Benchmarks (`examples/spot_perf.rs`, 1,000,000 ops, `--release`)

| Workload | Latency | Throughput |
| --- | ---: | ---: |
| Insert (non-crossing, 1,000 levels/side) | ~76 ns/op | ~13.1 M ops/s |
| Cancel (random order, 10k → 1M orders) | 84 – 351 ns/op | 2.8 – 11.9 M ops/s |
| Mixed flow (70% limit / 20% cancel / 10% market) | ~40 ns/op | ~24.8 M ops/s |

## Quick Start

```bash
cargo test --release --all-targets --all-features
cargo run --release --example spot_perf
```

## License

Licensed under the [MIT License](LICENSE).

The `OrderBook` / `DepthOrderBook` compatibility layer is inspired by OCI Liquibook (BSD-3-Clause, Copyright Object Computing, Inc.).
