#!/bin/sh
# Compare insert throughput of the C++ and Rust order books on the same order stream.
# Usage: bench/run.sh [orders] [runs]
set -e
cd "$(dirname "$0")/.."
ROOT=..

${CXX:-c++} -std=c++17 -O3 -DNDEBUG -I"$ROOT/src" \
  bench/cpp_bench.cpp "$ROOT/src/simple/simple_order.cpp" -o bench/cpp_bench
cargo build --release --example perf --quiet

bench/cpp_bench "$@"
target/release/examples/perf "$@"
