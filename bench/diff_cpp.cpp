// Differential test driver for the C++ DepthOrderBook. Replays an ops file
// written by examples/diff_driver.rs and prints events, depth and BBO
// callbacks, and book and depth state after every operation, in the same
// format as the Rust driver.
//
// Usage: diff_cpp <ops-file>
#include <book/order.h>
#include <book/depth_order_book.h>

#include <algorithm>
#include <cstdio>
#include <fstream>
#include <memory>
#include <sstream>
#include <string>
#include <vector>

using namespace liquibook;
using book::Price;
using book::Quantity;

class DiffOrder : public book::Order {
public:
  DiffOrder(uint64_t id, bool is_buy, Price price, Quantity qty, Price stop)
  : id_(id), is_buy_(is_buy), price_(price), qty_(qty), stop_(stop) {}
  bool is_buy() const override { return is_buy_; }
  Price price() const override { return price_; }
  Price stop_price() const override { return stop_; }
  Quantity order_qty() const override { return qty_; }
  void replace(int64_t delta, Price price) { qty_ += delta; price_ = price; }
  uint64_t id_;
private:
  bool is_buy_;
  Price price_;
  Quantity qty_;
  Price stop_;
};

typedef book::DepthOrderBook<DiffOrder*, 5> Book;
typedef Book::DepthTracker Tracker;

struct Log : public book::OrderListener<DiffOrder*> {
  void on_accept(DiffOrder* const& o) override { printf("accept %llu\n", id(o)); }
  void on_trigger_stop(DiffOrder* const& o) override { printf("trigger %llu\n", id(o)); }
  void on_reject(DiffOrder* const& o, const char*) override { printf("reject %llu\n", id(o)); }
  void on_fill(DiffOrder* const& o, DiffOrder* const& m, Quantity q, Price p) override {
    printf("fill %llu %llu %llu %llu\n", id(o), id(m), (unsigned long long)q, (unsigned long long)p);
  }
  void on_cancel(DiffOrder* const& o) override { printf("cancel %llu\n", id(o)); }
  void on_cancel_reject(DiffOrder* const& o, const char*) override { printf("cancel_reject %llu\n", id(o)); }
  void on_replace(DiffOrder* const& o, const int64_t& delta, Price p) override {
    printf("replace %llu %lld %llu\n", id(o), (long long)delta, (unsigned long long)p);
    o->replace(delta, p);
  }
  void on_replace_reject(DiffOrder* const& o, const char*) override { printf("replace_reject %llu\n", id(o)); }
  static unsigned long long id(DiffOrder* o) { return o->id_; }
};

// Depth and BBO callbacks.
static std::string top(const book::DepthLevel* first) {
  if (first->price() == 0) return "0 0";
  return std::to_string(first->price()) + " " + std::to_string(first->aggregate_qty());
}

struct Notes : public book::DepthListener<Book>, public book::BboListener<Book> {
  void on_depth_change(const Book*, const Tracker*) override { printf("dchange\n"); }
  void on_bbo_change(const Book*, const Tracker* d) override {
    printf("bbo %s %s\n", top(d->bids()).c_str(), top(d->asks()).c_str());
  }
};

static std::string side(const Book::TrackerMap& orders) {
  std::string out;
  for (auto& entry : orders) {
    if (!out.empty()) out += ' ';
    out += std::to_string(entry.second.ptr()->id_) + ":" + std::to_string(entry.second.open_qty());
  }
  return out;
}

static std::string depth_side(const book::DepthLevel* first) {
  std::string s;
  for (int i = 0; i < 5 && first[i].price() != 0; ++i) {
    if (!s.empty()) s += ' ';
    s += std::to_string(first[i].price()) + ":" + std::to_string(first[i].order_count()) + ":" +
         std::to_string(first[i].aggregate_qty());
  }
  return s;
}

static void snapshot(Book& book) {
  std::vector<uint64_t> stops;
  for (auto& e : book.stopBids()) stops.push_back(e.second.ptr()->id_);
  for (auto& e : book.stopAsks()) stops.push_back(e.second.ptr()->id_);
  std::sort(stops.begin(), stops.end());
  std::string s;
  for (auto id : stops) {
    if (!s.empty()) s += ' ';
    s += std::to_string(id);
  }
  printf("book mp=%llu bids=[%s] asks=[%s] stops=[%s]\n",
         (unsigned long long)book.market_price(), side(book.bids()).c_str(),
         side(book.asks()).c_str(), s.c_str());
  printf("depth bids=[%s] asks=[%s]\n", depth_side(book.depth().bids()).c_str(),
         depth_side(book.depth().asks()).c_str());
}

int main(int argc, char** argv) {
  if (argc != 2) {
    fprintf(stderr, "usage: diff_cpp <ops-file>\n");
    return 2;
  }
  std::ifstream in(argv[1]);
  Book book;
  Log log;
  Notes notes;
  book.set_order_listener(&log);
  book.set_depth_listener(&notes);
  book.set_bbo_listener(&notes);
  std::vector<std::unique_ptr<DiffOrder>> orders;
  const book::OrderConditions codes[] = {
    book::oc_no_conditions, book::oc_all_or_none,
    book::oc_immediate_or_cancel, book::oc_fill_or_kill};

  std::string line;
  while (std::getline(in, line)) {
    std::istringstream op(line);
    char kind;
    op >> kind;
    if (kind == 'M') {
      Price price;
      op >> price;
      book.set_market_price(price);
      continue;
    }
    if (kind == 'A') {
      uint64_t id;
      char s;
      Price price, stop;
      Quantity qty;
      int code;
      op >> id >> s >> price >> qty >> stop >> code;
      orders.emplace_back(new DiffOrder(id, s == 'B', price, qty, stop));
      bool matched = book.add(orders.back().get(), codes[code]);
      printf("ret %d\n", matched ? 1 : 0);
    } else if (kind == 'C') {
      size_t id;
      op >> id;
      book.cancel(orders[id].get());
    } else if (kind == 'R') {
      size_t id;
      int64_t delta;
      Price price;
      op >> id >> delta >> price;
      bool matched = book.replace(orders[id].get(), delta, price);
      printf("ret %d\n", matched ? 1 : 0);
    }
    snapshot(book);
  }
}
