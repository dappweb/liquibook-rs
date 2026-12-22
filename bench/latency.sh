#!/bin/sh
# Compare per-order insert latency of the C++ and Rust order books on the same
# order stream, both timed with the platform's monotonic clock.
# Usage: bench/latency.sh [orders]
set -e
cd "$(dirname "$0")/.."
ROOT=..
ORDERS=${1:-10000}

${CXX:-c++} -std=c++17 -O3 -DNDEBUG -I"$ROOT/src" \
  bench/cpp_latency.cpp "$ROOT/src/simple/simple_order.cpp" -o bench/cpp_latency
cargo build --release --example latency --quiet

OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
bench/cpp_latency "$ORDERS" > "$OUT/cpp.txt"
target/release/examples/latency "$ORDERS" > "$OUT/rust.txt"

python3 - "$OUT/cpp.txt" "$OUT/rust.txt" "$ORDERS" <<'EOF'
import sys

SECTIONS = [
    ("testing order book with depth", "depth (5)"),
    ("testing order book with bbo", "bbo (1)"),
    ("testing order book without depth", "no depth"),
]

def parse(path):
    samples, current = {}, None
    for line in open(path):
        line = line.strip()
        names = [label for header, label in SECTIONS if line == header]
        if names:
            current = names[0]
            samples[current] = []
        elif current is not None and line.isdigit():
            samples[current].append(int(line))
    return samples

def stats(values):
    values = sorted(values)
    n = len(values)
    pct = lambda p: values[min(n - 1, int(p * n))]
    return [pct(0.50), pct(0.90), pct(0.99), pct(0.999),
            sum(values) / n, values[-1]]

cpp, rust = parse(sys.argv[1]), parse(sys.argv[2])
cols = ["p50", "p90", "p99", "p99.9", "mean", "max"]
print(f"\nPer-order insert latency (ns), {sys.argv[3]} orders, steady clock\n")
print(f"{'book':<10} {'impl':<5}" + "".join(f"{c:>10}" for c in cols))
print("-" * (16 + 10 * len(cols)))
for _, label in SECTIONS:
    for impl, data in (("C++", cpp), ("Rust", rust)):
        row = stats(data[label])
        print(f"{label:<10} {impl:<5}" +
              "".join(f"{v:>10.1f}" if i == 4 else f"{v:>10}"
                      for i, v in enumerate(row)))
    print()
EOF
