#![cfg(feature = "ffi")]

use liquibook::ffi::*;
use liquibook::spot::{encode_command, Command, NewOrder};
use liquibook::Side::Buy;

fn events(out: &LqbEvents) -> &[LqbEvent] {
    unsafe { std::slice::from_raw_parts(out.ptr, out.len) }
}

#[test]
fn layout_matches_header() {
    assert_eq!(std::mem::size_of::<LqbEvent>(), 128);
    assert_eq!(std::mem::size_of::<LqbNewOrder>(), 80);
}

#[test]
fn drive_engine_through_c_abi() {
    unsafe {
        let mut cfg = LqbSymbolConfig::default();
        assert_eq!(lqb_spot_default_config(&mut cfg), LQB_OK);
        let e = lqb_spot_new(&cfg);
        assert!(!e.is_null());
        let mut out = LqbEvents {
            ptr: std::ptr::null(),
            len: 0,
        };

        let sell = LqbNewOrder {
            id: 1,
            account: 1,
            price: 100,
            qty: 5,
            side: 1,
            client_order_id: 42,
            ..LqbNewOrder::default()
        };
        assert_eq!(lqb_spot_new_order(e, 1, &sell, &mut out), LQB_OK);
        let ev = events(&out)[0];
        assert_eq!((ev.kind, ev.id, ev.client_order_id), (1, 1, 42));

        let bad = LqbNewOrder { side: 9, ..sell };
        assert_eq!(lqb_spot_new_order(e, 2, &bad, &mut out), LQB_ERR_INVALID);

        let mut bytes = Vec::new();
        encode_command(
            3,
            &Command::New(NewOrder::limit(2, 2, Buy, 100, 2)),
            &mut bytes,
        );
        assert_eq!(
            lqb_spot_apply_encoded(e, bytes.as_ptr(), bytes.len(), &mut out),
            LQB_OK
        );
        let trade = events(&out).iter().find(|ev| ev.kind == 3).unwrap();
        assert_eq!(
            (trade.qty, trade.big_lo, trade.qty2, trade.qty3),
            (2, 200, 0, 3)
        );
        assert_eq!(
            lqb_spot_apply_encoded(e, bytes.as_ptr(), 3, &mut out),
            LQB_ERR_DECODE
        );

        assert_eq!(lqb_spot_set_status(e, 4, 2, &mut out), LQB_OK);
        assert_eq!((events(&out)[0].kind, events(&out)[0].code), (13, 2));
        assert_eq!(lqb_spot_cancel(e, 5, 1, &mut out), LQB_OK);
        assert_eq!((events(&out)[0].kind, events(&out)[0].code), (9, 23));

        let mut snap = LqbBytes {
            ptr: std::ptr::null(),
            len: 0,
        };
        assert_eq!(lqb_spot_snapshot(e, &mut snap), LQB_OK);
        let copy = lqb_spot_restore(snap.ptr, snap.len);
        assert!(!copy.is_null());
        assert_eq!(lqb_spot_state_hash(copy), lqb_spot_state_hash(e));
        assert_eq!(lqb_spot_seq(copy), lqb_spot_seq(e));
        let mut ask = 0;
        assert_eq!(lqb_spot_best_price(copy, 1, &mut ask), 1);
        assert_eq!(ask, 100);
        assert_eq!(lqb_spot_best_price(copy, 0, &mut ask), 0);

        lqb_spot_free(copy);
        lqb_spot_free(e);
    }
}
