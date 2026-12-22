#!/bin/sh
# Differential test: replay the same random order streams through the C++ and
# Rust books with depth tracking, and compare the output after every operation.
#
# safe mode: limit orders without conditions or AON, plus cancels and replaces.
#   Every line must match, including depth and BBO callbacks and the depth
#   snapshot after each operation.
# full mode: adds IOC, FOK, market and stop orders. Only events and book state
#   are compared, because the C++ depth tracker mishandles some of these (see
#   examples/diff_driver.rs).
#
# Usage: bench/diff.sh [seeds] [ops-per-seed]
set -e
cd "$(dirname "$0")/.."
ROOT=..
SEEDS=${1:-200}
OPS=${2:-2000}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

# multimap::find may return any order at the price, but OrderBook::find_on_market
# and find_in_stop_orders only search forward from it, so they can miss orders
# queued earlier at the same price. Compare against a copy that searches from
# the first order at the price instead.
mkdir -p "$WORK/src"
cp -R "$ROOT/src/book" "$WORK/src/book"
sed -i.orig 's/sideMap\.find(key)/sideMap.lower_bound(key)/' "$WORK/src/book/order_book.h"
${CXX:-c++} -std=c++17 -O2 -I"$WORK/src" bench/diff_cpp.cpp -o "$WORK/diff_cpp"
cargo build --release --example diff_driver --quiet

# Keep only the lines that both sides are required to match in a mode.
normalize() {
  if [ "$1" = full ]; then
    sed -E '/^(dchange|bbo|depth|trigger)( |$)/d' "$2"
  else
    cat "$2"
  fi
}

run_mode() {
  mode=$1
  failed=0
  skipped=0
  seed=1
  while [ "$seed" -le "$SEEDS" ]; do
    target/release/examples/diff_driver "$seed" "$OPS" "$WORK/ops.txt" "$mode" > "$WORK/rust.raw"
    "$WORK/diff_cpp" "$WORK/ops.txt" > "$WORK/cpp.raw" 2> "$WORK/cpp.err"
    if [ -s "$WORK/cpp.err" ]; then
      # The C++ depth tracker threw inside a callback, which drops that
      # callback's events. Only full mode can reach this (see above).
      if [ "$mode" = full ]; then
        skipped=$((skipped + 1))
        seed=$((seed + 1))
        continue
      fi
      echo "[$mode] seed $seed: C++ reported: $(head -1 "$WORK/cpp.err")"
      failed=$((failed + 1))
      [ "$failed" -ge 3 ] && break
      seed=$((seed + 1))
      continue
    fi
    normalize "$mode" "$WORK/rust.raw" > "$WORK/rust.log"
    normalize "$mode" "$WORK/cpp.raw" > "$WORK/cpp.log"
    if ! cmp -s "$WORK/rust.log" "$WORK/cpp.log"; then
      echo "[$mode] seed $seed differs:"
      diff "$WORK/cpp.log" "$WORK/rust.log" | head -20
      failed=$((failed + 1))
      [ "$failed" -ge 3 ] && break
    fi
    seed=$((seed + 1))
  done
  if [ "$failed" -ne 0 ]; then
    return 1
  fi
  echo "[$mode] $((SEEDS - skipped)) seeds x $OPS ops identical"
  if [ "$skipped" -gt 0 ]; then
    echo "[$mode] $skipped seeds skipped: the C++ depth tracker threw (known C++ defect)"
  fi
}

run_mode safe
run_mode full
