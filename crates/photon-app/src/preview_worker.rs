//! The Develop preview worker: one render at a time, the newest request wins.
//!
//! Every edit in Develop asks for a preview. Rendering each request in its own thread made
//! renders of stale settings run in parallel and slow each other down. Here a single thread
//! renders; a request arriving while another waits replaces it, and one arriving while a render
//! runs cancels that render at its next checkpoint (between the costly stages of
//! [`crate::develop::preview`]). When edits follow each other within [`QUIET`], the worker
//! waits for that quiet time before rendering, so a burst of clicks gives one render; a single
//! edit after a pause renders at once (curve edits stay immediate).

use crate::events::Event;
use crossbeam_channel::Sender;
use photon_core::{CancelToken, ImageF32, PhotonError, Result};
use photon_processing::develop::DevelopParams;
use std::cell::RefCell;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Quiet time awaited between edits that follow each other closely.
pub const QUIET: Duration = Duration::from_millis(400);

pub(crate) struct Job {
    pub seq: u64,
    pub image: Arc<ImageF32>,
    pub params: DevelopParams,
    pub max_side: u32,
    pub mask_tint: [u8; 3],
}

#[derive(Default)]
struct Slot {
    pending: Option<Job>,
    /// When the last request arrived.
    last: Option<Instant>,
    /// The running render's token.
    running: Option<CancelToken>,
    /// The waiting request came after a pause, with nothing rendering: it renders at once.
    isolated: bool,
}

pub(crate) struct PreviewWorker {
    slot: Arc<(Mutex<Slot>, Condvar)>,
}

thread_local! {
    static CANCEL: RefCell<Option<CancelToken>> = const { RefCell::new(None) };
}

/// `Err(Cancelled)` when the render running on this thread was superseded; `Ok` elsewhere.
pub(crate) fn checkpoint() -> Result<()> {
    CANCEL.with(|c| c.borrow().as_ref().map_or(Ok(()), |t| t.check()))
}

fn with_cancel<T>(token: &CancelToken, f: impl FnOnce() -> T) -> T {
    CANCEL.with(|c| *c.borrow_mut() = Some(token.clone()));
    let out = f();
    CANCEL.with(|c| *c.borrow_mut() = None);
    out
}

impl PreviewWorker {
    pub fn spawn(tx: Sender<Event>, notify: Arc<dyn Fn() + Send + Sync>) -> PreviewWorker {
        let slot: Arc<(Mutex<Slot>, Condvar)> = Arc::default();
        let shared = slot.clone();
        std::thread::Builder::new()
            .name("photon-preview".into())
            .spawn(move || run(&shared, &tx, &*notify))
            .expect("spawn preview worker");
        PreviewWorker { slot }
    }

    /// Queues `job` in place of any waiting one and cancels the running render.
    pub fn submit(&self, job: Job) {
        let (lock, cv) = &*self.slot;
        let Ok(mut s) = lock.lock() else { return };
        s.isolated = s.running.is_none()
            && s.pending.is_none()
            && s.last.is_none_or(|t| t.elapsed() >= QUIET);
        s.pending = Some(job);
        s.last = Some(Instant::now());
        if let Some(t) = &s.running {
            t.cancel();
        }
        cv.notify_all();
    }
}

fn run(slot: &(Mutex<Slot>, Condvar), tx: &Sender<Event>, notify: &dyn Fn()) {
    let (lock, cv) = slot;
    loop {
        let job = {
            let Ok(mut s) = lock.lock() else { return };
            // Wait for a request, then for a quiet time if requests keep coming.
            loop {
                if s.pending.is_some() {
                    let since = s.last.map_or(QUIET, |t| t.elapsed());
                    if since >= QUIET || s.isolated {
                        break;
                    }
                    let Ok((g, _)) = cv.wait_timeout(s, QUIET - since) else {
                        return;
                    };
                    s = g;
                } else {
                    let Ok(g) = cv.wait(s) else { return };
                    s = g;
                }
            }
            let token = CancelToken::new();
            s.running = Some(token.clone());
            s.pending.take().map(|j| (j, token))
        };
        let Some((job, token)) = job else { continue };
        let result = with_cancel(&token, || {
            crate::develop::preview(
                &job.image,
                &job.params,
                job.max_side,
                "Developed".into(),
                Some(job.mask_tint),
            )
        });
        if let Ok(mut s) = lock.lock() {
            s.running = None;
        }
        let ev = match result {
            Ok(preview) => Event::Developed {
                seq: job.seq,
                preview,
            },
            // Superseded: the newer request is waiting, it will answer.
            Err(PhotonError::Cancelled) => continue,
            Err(e) => Event::DevelopFailed {
                seq: job.seq,
                error: e.to_string(),
            },
        };
        if tx.send(ev).is_ok() {
            notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use photon_core::ImageGeometry;

    fn job(seq: u64, image: &Arc<ImageF32>) -> Job {
        Job {
            seq,
            image: image.clone(),
            params: DevelopParams::default(),
            max_side: 64,
            mask_tint: [0, 200, 220],
        }
    }

    #[test]
    fn a_burst_of_requests_renders_the_newest_and_skips_the_ones_replaced_while_waiting() {
        let g = ImageGeometry::new(96, 64, 3).unwrap();
        let data = (0..g.samples_usize().unwrap())
            .map(|i| 100.0 + (i % 97) as f32)
            .collect();
        let image = Arc::new(ImageF32 { geometry: g, data });
        let (tx, rx) = crossbeam_channel::unbounded();
        let w = PreviewWorker::spawn(tx, Arc::new(|| {}));
        for seq in 1..=3 {
            w.submit(job(seq, &image));
        }
        let mut seen = Vec::new();
        while let Ok(ev) = rx.recv_timeout(Duration::from_secs(30)) {
            match ev {
                Event::Developed { seq, .. } => seen.push(seq),
                Event::DevelopFailed { error, .. } => panic!("{error}"),
                _ => {}
            }
            if seen.last() == Some(&3) {
                break;
            }
        }
        assert_eq!(
            seen.last(),
            Some(&3),
            "the newest request answers: {seen:?}"
        );
        assert!(
            !seen.contains(&2),
            "replaced while waiting, never rendered: {seen:?}"
        );
    }
}
