// Insert throughput of the C++ OrderBook, comparable with examples/perf.rs:
// both generate the same order stream as test/perf/pt_order_book.cpp from
// the same LCG.
//
// Build: see bench/run.sh
#include <book/depth_order_book.h>
#include <simple/simple_order.h>

#include <algorithm>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <vector>

using namespace liquibook;
typedef book::OrderBook<simple::SimpleOrder*> Book;
typedef book::DepthOrderBook<simple::SimpleOrder*, 5> DepthBook;

struct Lcg {
  uint64_t s;
  uint64_t next() {
    s = s * 6364136223846793005ULL + 1442695040888963407ULL;
    return s >> 33;
  }
};

struct Stats : public book::TradeListener<Book> {
  uint64_t fills = 0, volume = 0, notional = 0;
  void on_trade(const Book*, book::Quantity qty, book::Price price) override {
    ++fills;
    volume += qty;
    notional += qty * price;
  }
};

int main(int argc, char** argv) {
  size_t n = argc > 1 ? strtoull(argv[1], nullptr, 10) : 2000000;
  int runs = argc > 2 ? atoi(argv[2]) : 5;

  std::vector<simple::SimpleOrder> orders;
  orders.reserve(n);
  Lcg rng{42};
  for (size_t i = 0; i < n; ++i) {
    bool is_buy = i % 2 == 0;
    uint64_t base = is_buy ? 1880 : 1884;
    book::Price price = rng.next() % 10 + base;
    book::Quantity qty = (rng.next() % 10 + 1) * 100;
    orders.emplace_back(is_buy, price, qty);
  }

  for (int with_stats = 0; with_stats < 2; ++with_stats) {
    double best = 1e18;
    size_t resting = 0;
    Stats last;
    for (int r = 0; r < runs; ++r) {
      Book book;
      Stats stats;
      if (with_stats) {
        book.set_trade_listener(&stats);
      }
      auto start = std::chrono::steady_clock::now();
      for (auto& order : orders) {
        book.add(&order);
      }
      auto end = std::chrono::steady_clock::now();
      double ns = std::chrono::duration<double, std::nano>(end - start).count() / n;
      best = std::min(best, ns);
      resting = book.bids().size() + book.asks().size();
      last = stats;
    }
    if (with_stats) {
      printf("cpp  stats  best %6.1f ns/order  %5.2f M orders/s  resting=%zu fills=%llu volume=%llu notional=%llu\n",
             best, 1e3 / best, resting,
             (unsigned long long)last.fills, (unsigned long long)last.volume,
             (unsigned long long)last.notional);
    } else {
      printf("cpp  plain  best %6.1f ns/order  %5.2f M orders/s  resting=%zu\n",
             best, 1e3 / best, resting);
    }
  }

  // Same stream through DepthOrderBook with 5 visible levels per side.
  {
    double best = 1e18;
    size_t resting = 0, bid_levels = 0, ask_levels = 0;
    for (int r = 0; r < runs; ++r) {
      DepthBook book;
      auto start = std::chrono::steady_clock::now();
      for (auto& order : orders) {
        book.add(&order);
      }
      auto end = std::chrono::steady_clock::now();
      double ns = std::chrono::duration<double, std::nano>(end - start).count() / n;
      best = std::min(best, ns);
      resting = book.bids().size() + book.asks().size();
      bid_levels = 0;
      ask_levels = 0;
      const auto& d = book.depth();
      for (int i = 0; i < 5; ++i) {
        bid_levels += d.bids()[i].price() != 0;
        ask_levels += d.asks()[i].price() != 0;
      }
    }
    printf("cpp  depth5 best %6.1f ns/order  %5.2f M orders/s  resting=%zu bid_levels=%zu ask_levels=%zu\n",
           best, 1e3 / best, resting, bid_levels, ask_levels);
  }
}
