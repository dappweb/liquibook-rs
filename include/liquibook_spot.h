/*
 * C interface to the liquibook-rs spot matching engine.
 *
 * Build the library with the `ffi` feature, for example:
 *   cargo rustc --release --lib --features ffi --crate-type staticlib
 * and link target/release/libliquibook.a.
 *
 * An engine handle must not be used from two threads at once. Event
 * arrays and byte buffers returned by a call stay valid until the next
 * call on the same handle.
 */
#ifndef LIQUIBOOK_SPOT_H
#define LIQUIBOOK_SPOT_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define LQB_OK 0
#define LQB_ERR_NULL -1
#define LQB_ERR_INVALID -2
#define LQB_ERR_DECODE -3

/* Side */
#define LQB_BUY 0
#define LQB_SELL 1

/* Order type */
#define LQB_LIMIT 0
#define LQB_LIMIT_MAKER 1
#define LQB_MARKET 2
#define LQB_STOP_LOSS 3
#define LQB_STOP_LOSS_LIMIT 4
#define LQB_TAKE_PROFIT 5
#define LQB_TAKE_PROFIT_LIMIT 6

/* Time in force */
#define LQB_GTC 0
#define LQB_IOC 1
#define LQB_FOK 2

/* Self-trade prevention */
#define LQB_STP_NONE 0
#define LQB_STP_EXPIRE_TAKER 1
#define LQB_STP_EXPIRE_MAKER 2
#define LQB_STP_EXPIRE_BOTH 3

/* Trading status */
#define LQB_STATUS_NORMAL 0
#define LQB_STATUS_CANCEL_ONLY 1
#define LQB_STATUS_HALTED 2
#define LQB_STATUS_AUCTION 3

/* Event kinds and the fields each one uses (besides seq and ts). */
#define LQB_EV_ACCEPTED 1        /* id account side code=order type price qty qty2=quote qty qty3=stop price client_order_id user_data */
#define LQB_EV_REJECTED 2        /* id code=reject reason */
#define LQB_EV_TRADE 3           /* trade_id price qty side=taker side id=taker id2=maker account=taker account2=maker big=notional qty2=taker open qty3=maker open */
#define LQB_EV_FILLED 4          /* id */
#define LQB_EV_CANCELED 5        /* id qty=open qty code=cancel reason */
#define LQB_EV_EXPIRED 6         /* id qty=open qty code=expire reason */
#define LQB_EV_TRIGGERED 7       /* id */
#define LQB_EV_AMENDED 8         /* id qty=new qty qty2=open qty */
#define LQB_EV_CANCEL_REJECTED 9 /* id code=reject reason */
#define LQB_EV_AMEND_REJECTED 10 /* id code=reject reason */
#define LQB_EV_LIST_STATUS 11    /* id=list id code=0 exec started, 1 all done, 2 rejected */
#define LQB_EV_DEPTH 12          /* side price big=level qty qty=order count */
#define LQB_EV_STATUS_CHANGED 13 /* code=trading status */
#define LQB_EV_CONFIG_UPDATED 14
#define LQB_EV_CONTROL_REJECTED 15 /* code=reject reason */
#define LQB_EV_AUCTION_UNCROSS 16  /* price big=executed qty */

/* Reject reasons (the `code` of rejection events), in order:
 * 0 duplicate id, 1 duplicate list id, 2 unknown order, 3 invalid quantity,
 * 4 invalid price, 5 invalid stop price, 6 invalid time in force,
 * 7 invalid iceberg, 8 invalid trailing delta, 9 invalid order list,
 * 10 price filter, 11 lot size, 12 market lot size, 13 min notional,
 * 14 max notional, 15 percent price, 16 iceberg parts, 17 max num orders,
 * 18 would take, 19 would trigger immediately, 20 invalid amend qty,
 * 21 not amendable, 22 cancel failed, 23 trading status, 24 invalid config.
 * Cancel reasons: 0 user, 1 cancel all, 2 cancel replace, 3 order list.
 * Expire reasons: 0 IOC, 1 FOK, 2 market, 3 self trade. */

typedef struct LqbSymbolConfig {
    uint64_t qty_scale;
    uint64_t min_price;
    uint64_t max_price;
    uint64_t tick_size;
    uint64_t min_qty;
    uint64_t max_qty;
    uint64_t step_size;
    uint64_t market_min_qty;
    uint64_t market_max_qty;
    uint64_t market_step_size;
    uint64_t min_notional;
    uint64_t max_notional;
    uint32_t bid_up_bps;
    uint32_t bid_down_bps;
    uint32_t ask_up_bps;
    uint32_t ask_down_bps;
    uint32_t iceberg_parts;
    uint32_t max_num_orders;
    uint32_t min_trailing_delta;
    uint32_t max_trailing_delta;
    uint8_t apply_notional_to_market;
    uint8_t has_percent_price; /* non-zero enables the *_bps band */
    uint8_t emit_depth;
} LqbSymbolConfig;

typedef struct LqbNewOrder {
    uint64_t id;
    uint64_t account;
    uint64_t price;
    uint64_t qty;
    uint64_t quote_qty;
    uint64_t stop_price;
    uint64_t iceberg_qty;
    uint64_t client_order_id;
    uint64_t user_data;
    uint32_t trailing_delta;
    uint8_t side;
    uint8_t order_type;
    uint8_t tif;
    uint8_t stp;
} LqbNewOrder;

typedef struct LqbEvent {
    uint64_t seq;
    uint64_t ts;
    uint64_t trade_id;
    uint64_t id;
    uint64_t id2;
    uint64_t account;
    uint64_t account2;
    uint64_t price;
    uint64_t qty;
    uint64_t qty2;
    uint64_t qty3;
    uint64_t client_order_id;
    uint64_t user_data;
    uint64_t big_lo; /* low 64 bits of a 128-bit quantity */
    uint64_t big_hi; /* high 64 bits */
    uint16_t kind;
    uint8_t code;
    uint8_t side;
    uint32_t _pad;
} LqbEvent;

typedef struct LqbEvents {
    const LqbEvent *ptr;
    size_t len;
} LqbEvents;

typedef struct LqbBytes {
    const uint8_t *ptr;
    size_t len;
} LqbBytes;

typedef struct LqbEngine LqbEngine;

int32_t lqb_spot_default_config(LqbSymbolConfig *out);
/* Returns NULL if the configuration is invalid. */
LqbEngine *lqb_spot_new(const LqbSymbolConfig *config);
void lqb_spot_free(LqbEngine *e);

/* Commands. `out` may be NULL when the events are not needed. */
int32_t lqb_spot_new_order(LqbEngine *e, uint64_t ts, const LqbNewOrder *order, LqbEvents *out);
int32_t lqb_spot_cancel(LqbEngine *e, uint64_t ts, uint64_t id, LqbEvents *out);
int32_t lqb_spot_cancel_all(LqbEngine *e, uint64_t ts, uint8_t all_accounts, uint64_t account, LqbEvents *out);
int32_t lqb_spot_amend(LqbEngine *e, uint64_t ts, uint64_t id, uint64_t new_qty, LqbEvents *out);
int32_t lqb_spot_set_status(LqbEngine *e, uint64_t ts, uint8_t status, LqbEvents *out);
int32_t lqb_spot_update_config(LqbEngine *e, uint64_t ts, const LqbSymbolConfig *config, LqbEvents *out);
/* Any command in the journal encoding: a little-endian u64 timestamp
 * followed by the encoded command. */
int32_t lqb_spot_apply_encoded(LqbEngine *e, const uint8_t *bytes, size_t len, LqbEvents *out);

/* State */
int32_t lqb_spot_snapshot(LqbEngine *e, LqbBytes *out);
/* Returns NULL if the snapshot is invalid. */
LqbEngine *lqb_spot_restore(const uint8_t *bytes, size_t len);
uint64_t lqb_spot_state_hash(LqbEngine *e);
uint64_t lqb_spot_seq(LqbEngine *e);
/* Returns 1 and writes the price, or 0 when the side is empty. */
uint8_t lqb_spot_best_price(LqbEngine *e, uint8_t side, uint64_t *price);

#ifdef __cplusplus
}
#endif

#endif
