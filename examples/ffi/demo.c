/*
 * Build and run from the crate root:
 *   cargo rustc --release --lib --features ffi --crate-type staticlib
 *   cc -O2 -Iinclude examples/ffi/demo.c target/release/libliquibook.a -o target/ffi_demo
 *   ./target/ffi_demo
 */
#include <stdio.h>
#include <string.h>

#include "liquibook_spot.h"

static LqbNewOrder limit(uint64_t id, uint64_t account, uint8_t side, uint64_t price, uint64_t qty) {
    LqbNewOrder o;
    memset(&o, 0, sizeof o);
    o.id = id;
    o.account = account;
    o.side = side;
    o.order_type = LQB_LIMIT;
    o.tif = LQB_GTC;
    o.price = price;
    o.qty = qty;
    o.client_order_id = 1000 + id;
    return o;
}

static void print_events(const char *what, LqbEvents ev) {
    printf("%s\n", what);
    for (size_t i = 0; i < ev.len; i++) {
        const LqbEvent *e = &ev.ptr[i];
        switch (e->kind) {
        case LQB_EV_ACCEPTED:
            printf("  #%llu accepted id=%llu client_order_id=%llu\n", (unsigned long long)e->seq,
                   (unsigned long long)e->id, (unsigned long long)e->client_order_id);
            break;
        case LQB_EV_TRADE:
            printf("  #%llu trade %llu @ %llu taker=%llu maker=%llu notional=%llu\n",
                   (unsigned long long)e->seq, (unsigned long long)e->qty, (unsigned long long)e->price,
                   (unsigned long long)e->id, (unsigned long long)e->id2, (unsigned long long)e->big_lo);
            break;
        case LQB_EV_AUCTION_UNCROSS:
            printf("  #%llu auction uncross %llu @ %llu\n", (unsigned long long)e->seq,
                   (unsigned long long)e->big_lo, (unsigned long long)e->price);
            break;
        case LQB_EV_STATUS_CHANGED:
            printf("  #%llu status -> %u\n", (unsigned long long)e->seq, e->code);
            break;
        default:
            printf("  #%llu event kind=%u id=%llu code=%u\n", (unsigned long long)e->seq, e->kind,
                   (unsigned long long)e->id, e->code);
        }
    }
}

int main(void) {
    LqbSymbolConfig cfg;
    lqb_spot_default_config(&cfg);
    LqbEngine *e = lqb_spot_new(&cfg);
    if (!e) {
        fprintf(stderr, "invalid config\n");
        return 1;
    }

    LqbEvents ev;
    lqb_spot_set_status(e, 1, LQB_STATUS_AUCTION, &ev);
    print_events("open auction", ev);

    LqbNewOrder sell = limit(1, 7, LQB_SELL, 100, 5);
    lqb_spot_new_order(e, 2, &sell, &ev);
    print_events("sell 5 @ 100", ev);
    LqbNewOrder buy = limit(2, 8, LQB_BUY, 102, 3);
    lqb_spot_new_order(e, 3, &buy, &ev);
    print_events("buy 3 @ 102 (rests, book crossed)", ev);

    lqb_spot_set_status(e, 4, LQB_STATUS_NORMAL, &ev);
    print_events("close auction", ev);

    LqbBytes snap;
    lqb_spot_snapshot(e, &snap);
    LqbEngine *copy = lqb_spot_restore(snap.ptr, snap.len);
    uint64_t ask = 0;
    lqb_spot_best_price(copy, LQB_SELL, &ask);
    printf("restored: seq=%llu best ask=%llu hash match=%d\n", (unsigned long long)lqb_spot_seq(copy),
           (unsigned long long)ask, lqb_spot_state_hash(copy) == lqb_spot_state_hash(e));

    lqb_spot_free(copy);
    lqb_spot_free(e);
    return 0;
}
