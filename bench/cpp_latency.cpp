// Per-order insert latency of the C++ book: test/latency/lt_order_book.cpp
// with clock_gettime(CLOCK_REALTIME) replaced by std::chrono::steady_clock,
// the same monotonic clock Rust's std::time::Instant reads, so both programs
// time the same orders with the same clock resolution.
#include <simple/simple_order_book.h>
#include <book/types.h>

#include <chrono>
#include <iostream>
#include <stdlib.h>

using namespace liquibook;
using namespace liquibook::book;

typedef simple::SimpleOrderBook<5> FullDepthOrderBook;
typedef simple::SimpleOrderBook<1> BboOrderBook;
typedef book::OrderBook<simple::SimpleOrder*> NoDepthOrderBook;

typedef std::chrono::steady_clock Clock;

void build_histogram(Clock::time_point* timestamps, int count) {
  std::cout << "Latency (ns) " << std::endl;
  for (int i = 1; i <= count; ++i) {
    std::cout << std::chrono::duration_cast<std::chrono::nanoseconds>(
                     timestamps[i] - timestamps[i - 1]).count()
              << std::endl;
  }
}

template <class TypedOrderBook, class TypedOrder>
int run_test(TypedOrderBook& order_book, TypedOrder** orders,
             Clock::time_point* timestamps) {
  TypedOrder** pp_order = orders;
  Clock::time_point* timestamp = timestamps;
  do {
    // Take timestamp at start of each order
    *timestamp = Clock::now();
    order_book.add(*pp_order);
    ++pp_order;
    ++timestamp;
  } while (*pp_order != nullptr);
  // Take timestamp at end
  *timestamp = Clock::now();
  return int(pp_order - orders);
}

template <class TypedOrderBook>
bool build_and_run_test(uint32_t num_to_try, bool dry_run = false) {
  TypedOrderBook order_book;
  simple::SimpleOrder** orders = new simple::SimpleOrder*[num_to_try + 1];
  Clock::time_point* timestamps = new Clock::time_point[num_to_try + 1];

  for (uint32_t i = 0; i < num_to_try; ++i) {
    bool is_buy((i % 2) == 0);
    uint32_t delta = is_buy ? 1880 : 1884;
    // ASK 1884..1893, the first six crossable;
    // BID 1880..1889, the top six crossable.
    Price price = (rand() % 10) + delta;
    Quantity qty = ((rand() % 10) + 1) * 100;
    orders[i] = new simple::SimpleOrder(is_buy, price, qty);
  }
  orders[num_to_try] = nullptr; // Final null

  run_test(order_book, orders, timestamps);
  for (uint32_t i = 0; i <= num_to_try; ++i) {
    delete orders[i];
  }
  delete [] orders;
  std::cout << " - complete!" << std::endl;
  if (!dry_run) {
    std::cout << "Building histogram" << std::endl;
    build_histogram(timestamps, num_to_try);
  }
  delete [] timestamps;

  return true;
}

int main(int argc, const char* argv[])
{
  uint32_t num_to_try = 10000;
  if (argc > 1) {
    num_to_try = atoi(argv[1]);
    if (!num_to_try) {
      num_to_try = 10000;
    }
  }
  std::cout << num_to_try << " order latency test of order book" << std::endl;
  srand(num_to_try);

  {
    std::cout << "starting dry run" << std::endl;
    build_and_run_test<FullDepthOrderBook>(num_to_try, true);
  }

  {
    std::cout << "testing order book with depth" << std::endl;
    build_and_run_test<FullDepthOrderBook>(num_to_try);
  }

  {
    std::cout << "testing order book with bbo" << std::endl;
    build_and_run_test<BboOrderBook>(num_to_try);
  }

  {
    std::cout << "testing order book without depth" << std::endl;
    build_and_run_test<NoDepthOrderBook>(num_to_try);
  }
}
