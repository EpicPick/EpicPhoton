//! Overlapped preparation passes: reading the next lights, the device work of the current one
//! and the CPU analysis of the previous ones run at the same time.
//!
//! Each frame goes through three stages: `read` (any reader thread; file decoding, and
//! calibration and demosaicing when there is no GPU), `device` (the calling thread, one frame at
//! a time, in arrival order: the job's single GPU context) and `cpu` (any worker thread; star
//! detection or background medians). Every stage computes one frame from that frame's data
//! only, so the results do not depend on the order or the overlap: they are those of the serial
//! loop, bit for bit. At most `slots` frames are between the start of `read` and the end of
//! `cpu` (a token per slot), which bounds the RAM the caller reserved for them.

use crossbeam_channel::{select, unbounded};
use photon_core::{CancelToken, Result};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

/// Thread-seconds spent in each stage (summed over the frames), and the wall time.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct PassTimes {
    pub wall_s: f64,
    pub read_s: f64,
    pub device_s: f64,
    pub cpu_s: f64,
    /// Frames allowed in flight at once, and the RAM reserved for them on the job's ledger.
    pub slots: usize,
    pub ram_reserved: u64,
}

/// Runs the three stages over items `0..n`; returns the `cpu` results in item order. `done`
/// runs on the calling thread as each item completes (progress). The first error stops the
/// pass: no new item starts, items in flight finish, and that error is returned.
#[allow(clippy::too_many_arguments)]
pub fn run<A: Send, B: Send, R: Send>(
    n: usize,
    slots: usize,
    cancel: &CancelToken,
    read: impl Fn(usize) -> Result<A> + Sync,
    mut device: impl FnMut(usize, A) -> Result<B>,
    cpu: impl Fn(usize, B) -> Result<R> + Sync,
    mut done: impl FnMut(usize),
) -> Result<(Vec<R>, PassTimes)> {
    let t0 = Instant::now();
    let slots = slots.max(1);
    let readers = slots.min(3);
    let workers = slots.min(4);
    let (token_tx, token_rx) = unbounded::<()>();
    for _ in 0..slots {
        let _ = token_tx.send(());
    }
    let (a_tx, a_rx) = unbounded::<(usize, Result<A>, f64)>();
    let (b_tx, b_rx) = unbounded::<(usize, B)>();
    let (r_tx, r_rx) = unbounded::<(usize, Result<R>, f64)>();
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let mut times = PassTimes {
        slots,
        ..Default::default()
    };
    let outcome = std::thread::scope(|s| {
        for _ in 0..readers {
            let (token_rx, a_tx) = (token_rx.clone(), a_tx.clone());
            let (read, next, stop) = (&read, &next, &stop);
            s.spawn(move || {
                while token_rx.recv().is_ok() && !stop.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    let t = Instant::now();
                    let a = read(i);
                    if a_tx.send((i, a, t.elapsed().as_secs_f64())).is_err() {
                        break;
                    }
                }
            });
        }
        for _ in 0..workers {
            let (b_rx, r_tx, token_tx) = (b_rx.clone(), r_tx.clone(), token_tx.clone());
            let cpu = &cpu;
            s.spawn(move || {
                while let Ok((i, b)) = b_rx.recv() {
                    let t = Instant::now();
                    let r = cpu(i, b);
                    let secs = t.elapsed().as_secs_f64();
                    let _ = token_tx.send(());
                    if r_tx.send((i, r, secs)).is_err() {
                        break;
                    }
                }
            });
        }
        // The calling thread keeps only the ends it uses: when it returns, readers see the
        // closed channels and workers drain theirs.
        drop((token_rx, a_tx, r_tx, token_tx));
        let mut results: Vec<Option<R>> = (0..n).map(|_| None).collect();
        let mut finished = 0;
        // Once every item is read the readers' channel closes; select on one that never
        // delivers instead (a closed channel is always ready).
        let never = crossbeam_channel::never();
        let mut reading = true;
        let main = (|| -> Result<()> {
            while finished < n {
                select! {
                    recv(if reading { &a_rx } else { &never }) -> msg => {
                        let Ok((i, a, secs)) = msg else {
                            reading = false;
                            continue;
                        };
                        times.read_s += secs;
                        cancel.check()?;
                        let t = Instant::now();
                        let b = device(i, a?)?;
                        times.device_s += t.elapsed().as_secs_f64();
                        let _ = b_tx.send((i, b));
                    }
                    recv(r_rx) -> msg => {
                        // Closed only if every worker is gone: the item count check reports it.
                        let Ok((i, r, secs)) = msg else { break };
                        times.cpu_s += secs;
                        results[i] = Some(r?);
                        finished += 1;
                        done(i);
                    }
                }
            }
            Ok(())
        })();
        stop.store(true, Ordering::Relaxed);
        drop(b_tx);
        drop(a_rx);
        drop(r_rx);
        main.map(|()| results)
    });
    times.wall_s = t0.elapsed().as_secs_f64();
    let results = outcome?;
    let out: Option<Vec<R>> = results.into_iter().collect();
    let out = out.ok_or_else(|| {
        photon_core::PhotonError::InvalidParameter("a preparation stage ended early".into())
    })?;
    Ok((out, times))
}

/// Frames in flight: the most of `max` whose working sets `ram` can reserve at once (at least
/// one, the serial loop). The reservation lasts as long as the returned guard.
pub fn reserve_slots(
    ram: &std::sync::Arc<photon_resources::Ledger>,
    frame_bytes: u64,
    max: usize,
) -> Result<(usize, photon_resources::Reservation)> {
    for k in (2..=max).rev() {
        if let Ok(r) = ram.reserve(frame_bytes.saturating_mul(k as u64)) {
            return Ok((k, r));
        }
    }
    Ok((1, ram.reserve(frame_bytes)?))
}

#[cfg(test)]
#[path = "pipeline_tests.rs"]
mod tests;
