use super::*;
use photon_core::PhotonError;
use photon_resources::Ledger;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

/// Uneven, item-dependent delays so that stages finish out of order.
fn jitter(i: usize, salt: usize) {
    std::thread::sleep(Duration::from_micros(
        ((i * 7919 + salt * 104_729) % 13) as u64 * 150,
    ));
}

#[test]
fn results_come_back_in_item_order_and_equal_the_serial_loop() {
    for slots in [1, 2, 3, 6, 9] {
        let n = 57;
        let reads = AtomicUsize::new(0);
        let mut device_order = Vec::new();
        let mut done = Vec::new();
        let (out, times) = run(
            n,
            slots,
            &CancelToken::new(),
            |i| {
                reads.fetch_add(1, Ordering::Relaxed);
                jitter(i, 1);
                Ok(i as u64 * 3)
            },
            |i, a| {
                device_order.push(i);
                Ok(a + 1)
            },
            |i, b| {
                jitter(i, 2);
                Ok((i, b * b))
            },
            |i| done.push(i),
        )
        .unwrap();
        let serial: Vec<(usize, u64)> = (0..n).map(|i| (i, (i as u64 * 3 + 1).pow(2))).collect();
        assert_eq!(out, serial, "slots {slots}");
        assert_eq!(reads.load(Ordering::Relaxed), n, "each item read once");
        device_order.sort_unstable();
        done.sort_unstable();
        assert_eq!(device_order, (0..n).collect::<Vec<_>>());
        assert_eq!(done, (0..n).collect::<Vec<_>>());
        assert_eq!(times.slots, slots);
        assert!(times.wall_s > 0.0 && times.read_s > 0.0 && times.cpu_s > 0.0);
    }
}

#[test]
fn never_more_items_in_flight_than_slots() {
    for slots in [1, 2, 4] {
        let live = AtomicU64::new(0);
        let peak = AtomicU64::new(0);
        run(
            40,
            slots,
            &CancelToken::new(),
            |i| {
                let now = live.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                jitter(i, 3);
                Ok(i)
            },
            |_, a| Ok(a),
            |i, b| {
                jitter(i, 4);
                live.fetch_sub(1, Ordering::SeqCst);
                Ok(b)
            },
            |_| {},
        )
        .unwrap();
        assert!(peak.load(Ordering::SeqCst) <= slots as u64, "slots {slots}");
        assert_eq!(live.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn an_error_in_any_stage_is_returned_without_hanging() {
    let fail = |stage: usize| {
        run(
            30,
            4,
            &CancelToken::new(),
            |i| {
                jitter(i, 5);
                if stage == 0 && i == 11 {
                    Err(PhotonError::InvalidParameter("read 11".into()))
                } else {
                    Ok(i)
                }
            },
            |i, a| {
                if stage == 1 && i == 11 {
                    Err(PhotonError::InvalidParameter("device 11".into()))
                } else {
                    Ok(a)
                }
            },
            |i, b| {
                jitter(i, 6);
                if stage == 2 && i == 11 {
                    Err(PhotonError::InvalidParameter("cpu 11".into()))
                } else {
                    Ok(b)
                }
            },
            |_| {},
        )
    };
    for (stage, what) in [(0, "read 11"), (1, "device 11"), (2, "cpu 11")] {
        match fail(stage) {
            Err(PhotonError::InvalidParameter(m)) => assert_eq!(m, what),
            other => panic!("stage {stage}: {other:?}"),
        }
    }
}

#[test]
fn cancellation_stops_the_pass() {
    let cancel = CancelToken::new();
    let res = run(
        1000,
        3,
        &cancel,
        |i| {
            if i == 5 {
                cancel.cancel();
            }
            Ok(i)
        },
        |_, a| Ok(a),
        |_, b| Ok(b),
        |_| {},
    );
    assert!(matches!(res, Err(PhotonError::Cancelled)), "{res:?}");
}

#[test]
fn no_items_and_one_slot() {
    let (out, _) = run(
        0,
        4,
        &CancelToken::new(),
        Ok,
        |_, a| Ok(a),
        |_, b| Ok(b),
        |_| {},
    )
    .unwrap();
    assert!(out.is_empty());
    let (out, t) = run(
        5,
        0,
        &CancelToken::new(),
        Ok,
        |_, a| Ok(a),
        |_, b| Ok(b),
        |_| {},
    )
    .unwrap();
    assert_eq!(out, vec![0, 1, 2, 3, 4]);
    assert_eq!(t.slots, 1, "zero slots means the serial loop");
}

#[test]
fn slots_follow_the_ram_budget() {
    let ram = Ledger::new("RAM (test)", 3_500);
    {
        let (k, _r) = reserve_slots(&ram, 1_000, 6).unwrap();
        assert_eq!(k, 3);
        assert_eq!(ram.snapshot().in_use, 3_000);
    }
    assert_eq!(ram.snapshot().in_use, 0, "released with the guard");
    let (k, _r) = reserve_slots(&ram, 1_000, 2).unwrap();
    assert_eq!(k, 2, "never more than asked");
    drop(_r);
    assert!(
        reserve_slots(&ram, 4_000, 6).is_err(),
        "not even one frame fits"
    );
    assert_eq!(ram.snapshot().in_use, 0);
}
