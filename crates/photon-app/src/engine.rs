use crate::events::{Command, Event, JobId, JobState, ResourceView};
use crate::{calibration, services};
use crossbeam_channel::{Receiver, Sender, unbounded};
use parking_lot::Mutex;
use photon_core::CancelToken;
use photon_cuda::CudaDevice;
use photon_resources::Ledger;
use photon_telemetry::Sampler;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

type Notify = Arc<dyn Fn() + Send + Sync>;

/// Work for the GPU worker thread (owner of the CUDA context).
enum WorkerMsg {
    Estimate(u64, Command),
    Run(JobId, CancelToken, Command),
}

/// The asynchronous engine facade. Dropping it stops telemetry and lets workers finish.
pub struct Engine {
    events: Receiver<Event>,
    tx: Sender<Event>,
    worker: Sender<WorkerMsg>,
    notify: Notify,
    jobs: Arc<Mutex<HashMap<JobId, CancelToken>>>,
    next_job: AtomicU64,
    next_plan: AtomicU64,
    /// Set to stop the running Gaia pack install.
    pack_cancel: Arc<std::sync::atomic::AtomicBool>,
    sampler: Option<Sampler>,
    /// Develop previews: one at a time, the newest request wins.
    preview: crate::preview_worker::PreviewWorker,
}

/// Shared between the worker (writes) and the telemetry sink (reads).
#[derive(Default)]
struct Shared {
    vram: Option<Arc<Ledger>>,
    ram: Option<Arc<Ledger>>,
    cuda: Option<Result<String, String>>,
}

impl Engine {
    /// Starts the GPU worker and telemetry. `notify` is called (from any thread) whenever
    /// events are waiting; the UI drains them with [`Engine::drain`].
    pub fn start(scratch: PathBuf, notify: impl Fn() + Send + Sync + 'static) -> Engine {
        let notify: Notify = Arc::new(notify);
        let (tx, events) = unbounded();
        let (wtx, wrx) = unbounded();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let jobs = Arc::new(Mutex::new(HashMap::new()));
        let ram = Ledger::new("RAM", 0);
        shared.lock().ram = Some(ram.clone());
        {
            let (tx, notify, shared) = (tx.clone(), notify.clone(), shared.clone());
            let jobs = jobs.clone();
            std::thread::Builder::new()
                .name("photon-gpu-worker".into())
                .spawn(move || worker(wrx, tx, notify, shared, ram, jobs))
                .expect("spawn GPU worker");
        }
        let sampler = {
            let (tx, notify, shared) = (tx.clone(), notify.clone(), shared.clone());
            Sampler::spawn(4.0, 0, scratch, move |snap| {
                let s = shared.lock();
                let view = ResourceView {
                    snapshot: snap.clone(),
                    vram_job: s.vram.as_ref().map(|l| l.snapshot()),
                    ram_job: s.ram.as_ref().map(|l| l.snapshot()),
                    cuda: s.cuda.clone().unwrap_or_else(|| Err("starting…".into())),
                };
                drop(s);
                if tx.send(Event::Resource(Box::new(view))).is_ok() {
                    notify();
                }
            })
        };
        let (tx_preview, notify_preview) = (tx.clone(), notify.clone());
        Engine {
            events,
            tx,
            worker: wtx,
            notify,
            jobs,
            next_job: AtomicU64::new(1),
            next_plan: AtomicU64::new(1),
            pack_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            sampler: Some(sampler),
            preview: crate::preview_worker::PreviewWorker::spawn(tx_preview, notify_preview),
        }
    }

    /// Takes every waiting event without blocking.
    pub fn drain(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    pub fn watch_disk(&self, p: PathBuf) {
        if let Some(s) = &self.sampler {
            s.watch_disk(p);
        }
    }

    fn emit(&self, e: Event) {
        if self.tx.send(e).is_ok() {
            (self.notify)();
        }
    }

    /// Sends a command. Returns the plan sequence for `Estimate`, the job id for `StartStack`.
    pub fn send(&self, cmd: Command) -> Option<u64> {
        match cmd {
            Command::ImportFolder {
                path,
                recursive,
                slots,
            } => {
                let (tx, notify) = (self.tx.clone(), self.notify.clone());
                std::thread::Builder::new()
                    .name("photon-import".into())
                    .spawn(move || {
                        let t0 = Instant::now();
                        let last = AtomicU64::new(0);
                        let progress = |done, total| {
                            // Coalesce progress to ~20 Hz.
                            let now = t0.elapsed().as_millis() as u64;
                            if done == total
                                || now.saturating_sub(last.load(Ordering::Relaxed)) >= 50
                            {
                                last.store(now, Ordering::Relaxed);
                                let _ = tx.send(Event::ImportProgress { done, total });
                                notify();
                            }
                        };
                        let res = if slots.is_empty() {
                            services::import_folder_with_notes(&path, recursive, progress)
                        } else {
                            services::import_session(&path, &slots, progress)
                        };
                        let ev = match res {
                            Ok((rows, notes)) => Event::ImportFinished {
                                masters: calibration::find_masters(&calibration::masters_dir(
                                    &path,
                                )),
                                folder: path,
                                rows,
                                elapsed_s: t0.elapsed().as_secs_f64(),
                                notes,
                            },
                            Err(e) => Event::ImportFailed {
                                folder: path,
                                error: e.to_string(),
                            },
                        };
                        let _ = tx.send(ev);
                        notify();
                    })
                    .expect("spawn import");
                None
            }
            Command::InspectImport { path } => {
                let (tx, notify) = (self.tx.clone(), self.notify.clone());
                std::thread::Builder::new()
                    .name("photon-inspect".into())
                    .spawn(move || {
                        let result = services::inspect_import(&path).map_err(|e| e.to_string());
                        let _ = tx.send(Event::ImportInspected { path, result });
                        notify();
                    })
                    .expect("spawn import inspection");
                None
            }
            Command::RetireRawGroup { source, project } => {
                let (tx, notify) = (self.tx.clone(), self.notify.clone());
                std::thread::spawn(move || {
                    #[cfg(feature = "camera-raw")]
                    let result =
                        crate::raw::retire_group(&source, &project).map_err(|e| e.to_string());
                    #[cfg(not(feature = "camera-raw"))]
                    let result = {
                        let _ = &project;
                        Ok(false)
                    };
                    let _ = tx.send(Event::RawGroupRetired { source, result });
                    notify();
                });
                None
            }
            Command::DevelopPreview {
                image,
                params,
                max_side,
                mask_tint,
            } => {
                let seq = self.next_plan.fetch_add(1, Ordering::Relaxed);
                self.preview.submit(crate::preview_worker::Job {
                    seq,
                    image,
                    params,
                    max_side,
                    mask_tint,
                });
                Some(seq)
            }
            Command::DualBandThumbs {
                image,
                params,
                leak,
                side,
            } => {
                let seq = self.next_plan.fetch_add(1, Ordering::Relaxed);
                let (tx, notify) = (self.tx.clone(), self.notify.clone());
                std::thread::spawn(move || {
                    let result = crate::dual_band::thumbnails(&image, &params, leak, side)
                        .map_err(|e| e.to_string());
                    let _ = tx.send(Event::DualBandThumbs { seq, result });
                    notify();
                });
                Some(seq)
            }
            Command::DevelopExport {
                source,
                params,
                output,
            } => {
                let seq = self.next_plan.fetch_add(1, Ordering::Relaxed);
                let (tx, notify) = (self.tx.clone(), self.notify.clone());
                std::thread::spawn(move || {
                    let result = crate::develop::develop_file(&source, &params, &output, false)
                        .map(Box::new)
                        .map_err(|e| e.to_string());
                    let _ = tx.send(Event::DevelopExported { seq, result });
                    notify();
                });
                Some(seq)
            }
            Command::DetectSession { path } => {
                let (tx, notify) = (self.tx.clone(), self.notify.clone());
                std::thread::spawn(move || {
                    let folders = crate::auto::session_folders(&path).map_err(|e| e.to_string());
                    let _ = tx.send(Event::SessionDetected { path, folders });
                    notify();
                });
                None
            }
            Command::QueryGaiaPack => {
                let (tx, notify) = (self.tx.clone(), self.notify.clone());
                std::thread::spawn(move || {
                    let installed = crate::gaia_pack::installed(0.0).map(|p| crate::PackInfo {
                        g_max: p.g_max,
                        stars: p.stars,
                        bytes: std::fs::metadata(crate::gaia_pack::pack_path(p.g_max))
                            .map(|m| m.len())
                            .unwrap_or(0),
                    });
                    let _ = tx.send(Event::GaiaPackStatus { installed });
                    notify();
                });
                None
            }
            Command::InstallGaiaPack { source, sha256 } => {
                let seq = self.next_plan.fetch_add(1, Ordering::Relaxed);
                let (tx, notify) = (self.tx.clone(), self.notify.clone());
                let cancel = self.pack_cancel.clone();
                cancel.store(false, Ordering::Relaxed);
                std::thread::spawn(move || {
                    let mut shown = 0u64;
                    let result = crate::gaia_install::install(
                        &source,
                        sha256.as_deref(),
                        &mut |done, total| {
                            // One event per MB at most.
                            if done >= shown + (1 << 20) || Some(done) == total {
                                shown = done;
                                let _ = tx.send(Event::GaiaPackProgress { seq, done, total });
                                notify();
                            }
                            !cancel.load(Ordering::Relaxed)
                        },
                    )
                    .map(|p| crate::PackInfo {
                        g_max: p.g_max,
                        stars: p.stars,
                        bytes: p.bytes,
                    })
                    .map_err(|e| e.to_string());
                    let _ = tx.send(Event::GaiaPackInstalled { seq, result });
                    notify();
                });
                Some(seq)
            }
            Command::CancelGaiaPack => {
                self.pack_cancel.store(true, Ordering::Relaxed);
                None
            }
            Command::ResolveObject { name } => {
                let seq = self.next_plan.fetch_add(1, Ordering::Relaxed);
                let (tx, notify) = (self.tx.clone(), self.notify.clone());
                std::thread::spawn(move || {
                    let result = crate::sesame::resolve(&name)
                        .map(|((ra, dec), source)| (ra, dec, source))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(Event::ObjectResolved { seq, name, result });
                    notify();
                });
                Some(seq)
            }
            Command::PreviewFrame { path } => {
                let (tx, notify) = (self.tx.clone(), self.notify.clone());
                std::thread::spawn(move || {
                    let ev = match services::preview_frame(&path) {
                        Ok(p) => Event::PreviewReady(p),
                        Err(e) => Event::PreviewFailed {
                            path,
                            error: e.to_string(),
                        },
                    };
                    let _ = tx.send(ev);
                    notify();
                });
                None
            }
            cmd @ Command::Estimate { .. } => {
                let seq = self.next_plan.fetch_add(1, Ordering::Relaxed);
                let _ = self.worker.send(WorkerMsg::Estimate(seq, cmd));
                Some(seq)
            }
            cmd @ (Command::StartStack { .. }
            | Command::BuildMasters { .. }
            | Command::AnalyzeFrames { .. }) => Some(self.queue_job(cmd)),
            #[cfg(feature = "camera-raw")]
            cmd @ Command::ImportRaw { .. } => Some(self.queue_job(cmd)),
            Command::Cancel(id) => {
                if let Some(c) = self.jobs.lock().get(&id) {
                    c.cancel();
                    self.emit(Event::JobStateChanged {
                        id,
                        state: JobState::Cancelling,
                    });
                }
                None
            }
        }
    }

    fn queue_job(&self, cmd: Command) -> u64 {
        let id = JobId(self.next_job.fetch_add(1, Ordering::Relaxed));
        let cancel = CancelToken::new();
        self.jobs.lock().insert(id, cancel.clone());
        self.emit(Event::JobStateChanged {
            id,
            state: JobState::Queued,
        });
        let _ = self.worker.send(WorkerMsg::Run(id, cancel, cmd));
        id.0
    }
}

fn worker(
    rx: Receiver<WorkerMsg>,
    tx: Sender<Event>,
    notify: Notify,
    shared: Arc<Mutex<Shared>>,
    ram: Arc<Ledger>,
    jobs: Arc<Mutex<HashMap<JobId, CancelToken>>>,
) {
    let emit = |e: Event| {
        if let Event::JobStateChanged { id, state } = &e
            && state.is_terminal()
        {
            jobs.lock().remove(id);
        }
        if tx.send(e).is_ok() {
            notify();
        }
    };
    // Measure the context's VRAM cost from NVML before/after creating it (approximate when
    // other processes allocate meanwhile; labelled as measured, not exact).
    let mut probe = photon_telemetry::Probe::new(0, std::env::temp_dir());
    let before = probe.sample().gpu.map(|g| g.vram_free);
    let device = match CudaDevice::open(0, 0) {
        Ok(d) => {
            let i = d.info();
            shared.lock().cuda = Some(Ok(format!(
                "{} · sm_{}{}",
                i.name, i.compute_capability.0, i.compute_capability.1
            )));
            shared.lock().vram = Some(d.ledger().clone());
            Some(d)
        }
        Err(e) => {
            tracing::warn!("CUDA unavailable: {e}");
            shared.lock().cuda = Some(Err(e.to_string()));
            None
        }
    };
    let after = probe.sample().gpu.map(|g| g.vram_free);
    let context_bytes = match (before, after, &device) {
        (Some(b), Some(a), Some(_)) if b > a => Some(b - a),
        _ => None,
    };
    for msg in rx {
        match msg {
            #[cfg(feature = "camera-raw")]
            WorkerMsg::Run(
                id,
                cancel,
                Command::ImportRaw {
                    source,
                    project,
                    options,
                    policy,
                },
            ) => {
                emit(Event::JobStateChanged {
                    id,
                    state: JobState::Running,
                });
                let result = crate::raw::import_group(
                    &source,
                    &project,
                    &options,
                    policy,
                    &cancel,
                    |done, total| emit(Event::RawProgress { id, done, total }),
                );
                let state = match result {
                    Ok(count) => {
                        emit(Event::RawImported { id, count });
                        JobState::Completed
                    }
                    Err(error)
                        if matches!(
                            error.downcast_ref::<photon_core::PhotonError>(),
                            Some(photon_core::PhotonError::Cancelled)
                        ) =>
                    {
                        JobState::Cancelled
                    }
                    Err(error) => {
                        emit(Event::JobFailed {
                            id,
                            error: format!("{error:#}"),
                        });
                        JobState::Failed
                    }
                };
                emit(Event::JobStateChanged { id, state });
            }
            WorkerMsg::Estimate(
                seq,
                Command::Estimate {
                    frames,
                    params,
                    policy,
                    output_dir,
                    prepare,
                },
            ) => {
                probe.set_disk_path(output_dir);
                let availability = probe.sample().availability();
                let replan = |f: &[photon_core::FrameInfo],
                              p: &photon_stacking::StackParams,
                              r: services::Reserved| {
                    services::plan_stack_reserved(
                        f,
                        p,
                        policy,
                        availability,
                        device.as_ref(),
                        context_bytes,
                        r,
                    )
                };
                let planned = match prepare.as_ref().filter(|o| o.needed(&frames)) {
                    Some(o) => crate::pipeline::plan_prepared(&frames, &params, o, &replan),
                    None => replan(&frames, &params, Default::default()),
                };
                let ev = match planned {
                    Ok(plan) => Event::PlanReady {
                        seq,
                        plan: Box::new(plan),
                    },
                    Err(e) => Event::PlanFailed {
                        seq,
                        error: e.to_string(),
                    },
                };
                emit(ev);
            }
            WorkerMsg::Run(
                id,
                cancel,
                Command::BuildMasters {
                    session,
                    output_dir,
                    backend,
                    policy,
                },
            ) => {
                emit(Event::JobStateChanged {
                    id,
                    state: JobState::Running,
                });
                let mut last = Instant::now();
                let result = cancel.check().and_then(|()| {
                    calibration::build_master_set(
                        &session,
                        &output_dir,
                        backend,
                        policy,
                        device.as_ref(),
                        &ram,
                        &cancel,
                        &mut |_, progress| {
                            if progress.done_units == progress.total_units
                                || last.elapsed().as_millis() >= 100
                            {
                                last = Instant::now();
                                emit(Event::StepProgress {
                                    id,
                                    progress: progress.clone(),
                                });
                            }
                        },
                    )
                });
                let state = match result {
                    Ok(reports) => {
                        emit(Event::MastersBuilt {
                            id,
                            masters: reports.into_iter().map(|r| r.master).collect(),
                        });
                        JobState::Completed
                    }
                    Err(photon_core::PhotonError::Cancelled) => JobState::Cancelled,
                    Err(error) => {
                        emit(Event::JobFailed {
                            id,
                            error: error.to_string(),
                        });
                        JobState::Failed
                    }
                };
                emit(Event::JobStateChanged { id, state });
            }
            WorkerMsg::Run(
                id,
                cancel,
                Command::AnalyzeFrames {
                    frames,
                    calibration,
                    options,
                    policy,
                },
            ) => {
                emit(Event::JobStateChanged {
                    id,
                    state: JobState::Running,
                });
                let availability = probe.sample().availability();
                let budgets = policy.budgets(&availability, 0, 0);
                ram.set_budget(budgets.ram.unwrap_or(u64::MAX));
                if let Some(d) = device.as_ref() {
                    d.ledger().set_budget(budgets.vram.unwrap_or(0));
                    d.ledger().reset_peak();
                }
                let mut last = Instant::now();
                let result = crate::prepare::analyze_frames(
                    &frames,
                    calibration.as_ref(),
                    &options,
                    device.as_ref(),
                    &ram,
                    &cancel,
                    &mut |p| {
                        if p.done_units == p.total_units || last.elapsed().as_millis() >= 100 {
                            last = Instant::now();
                            emit(Event::StepProgress {
                                id,
                                progress: p.clone(),
                            });
                        }
                    },
                );
                let state = match result {
                    Ok(list) => {
                        emit(Event::FramesAnalyzed {
                            id,
                            metrics: frames
                                .iter()
                                .zip(list)
                                .map(|(f, (_, m))| (f.path.clone(), m))
                                .collect(),
                        });
                        JobState::Completed
                    }
                    Err(photon_core::PhotonError::Cancelled) => JobState::Cancelled,
                    Err(error) => {
                        emit(Event::JobFailed {
                            id,
                            error: error.to_string(),
                        });
                        JobState::Failed
                    }
                };
                emit(Event::JobStateChanged { id, state });
            }
            WorkerMsg::Run(
                id,
                cancel,
                Command::StartStack {
                    frames,
                    params,
                    policy,
                    output,
                    overwrite,
                    prepare: Some(opts),
                },
            ) if opts.needed(&frames) => {
                if let Some(dir) = output.parent()
                    && let Err(e) = std::fs::create_dir_all(dir)
                {
                    emit(Event::JobFailed {
                        id,
                        error: format!("cannot create {}: {e}", dir.display()),
                    });
                    emit(Event::JobStateChanged {
                        id,
                        state: JobState::Failed,
                    });
                    continue;
                }
                probe.set_disk_path(output.parent().map(PathBuf::from).unwrap_or_default());
                let availability = probe.sample().availability();
                let replan = |f: &[photon_core::FrameInfo],
                              p: &photon_stacking::StackParams,
                              r: services::Reserved| {
                    services::plan_stack_reserved(
                        f,
                        p,
                        policy,
                        availability,
                        device.as_ref(),
                        context_bytes,
                        r,
                    )
                };
                let preflight = crate::pipeline::plan_prepared(&frames, &params, &opts, &replan);
                let (ram_budget, vram_budget) = match preflight {
                    Ok(p) if p.preflight.viable() => {
                        (p.ram_ledger_budget, p.preflight.budgets.vram)
                    }
                    Ok(p) => {
                        let why = p
                            .preflight
                            .blockers
                            .iter()
                            .map(|b| b.message.clone())
                            .collect::<Vec<_>>()
                            .join(" ");
                        emit(Event::JobFailed { id, error: why });
                        emit(Event::JobStateChanged {
                            id,
                            state: JobState::Failed,
                        });
                        continue;
                    }
                    Err(e) => {
                        emit(Event::JobFailed {
                            id,
                            error: e.to_string(),
                        });
                        emit(Event::JobStateChanged {
                            id,
                            state: JobState::Failed,
                        });
                        continue;
                    }
                };
                emit(Event::JobStateChanged {
                    id,
                    state: JobState::Running,
                });
                let mut last = Instant::now();
                let mut on_progress = |p: &photon_stacking::Progress| {
                    if p.done_units == p.total_units || last.elapsed().as_millis() >= 100 {
                        last = Instant::now();
                        emit(Event::StepProgress {
                            id,
                            progress: p.clone(),
                        });
                    }
                };
                let r = crate::pipeline::run_prepared_stack(
                    &frames,
                    &params,
                    &opts,
                    ram_budget,
                    vram_budget,
                    &replan,
                    device.as_ref(),
                    &output,
                    overwrite,
                    &cancel,
                    &ram,
                    &mut on_progress,
                );
                match r {
                    Ok((out, report, prep)) => {
                        emit(Event::Prepared {
                            id,
                            reports: prep.reports,
                            reference: prep.reference,
                            common_rect: prep.common_rect,
                        });
                        let photon_stacking::StackOutput { image, stats, .. } = out;
                        emit(Event::PreviewReady(services::preview_of(
                            std::sync::Arc::new(image),
                            format!("Stack · {}", params.algorithm.label()),
                        )));
                        emit(Event::JobCompleted { id, stats, report });
                        emit(Event::JobStateChanged {
                            id,
                            state: JobState::Completed,
                        });
                    }
                    Err(photon_core::PhotonError::Cancelled) => emit(Event::JobStateChanged {
                        id,
                        state: JobState::Cancelled,
                    }),
                    Err(e) => {
                        emit(Event::JobFailed {
                            id,
                            error: e.to_string(),
                        });
                        emit(Event::JobStateChanged {
                            id,
                            state: JobState::Failed,
                        });
                    }
                }
            }
            WorkerMsg::Run(
                id,
                cancel,
                Command::StartStack {
                    frames,
                    params,
                    policy,
                    output,
                    overwrite,
                    prepare: _,
                },
            ) => {
                if cancel.is_cancelled() {
                    emit(Event::JobStateChanged {
                        id,
                        state: JobState::Cancelled,
                    });
                    continue;
                }
                if let Some(dir) = output.parent()
                    && let Err(e) = std::fs::create_dir_all(dir)
                {
                    emit(Event::JobFailed {
                        id,
                        error: format!("cannot create {}: {e}", dir.display()),
                    });
                    emit(Event::JobStateChanged {
                        id,
                        state: JobState::Failed,
                    });
                    continue;
                }
                // Re-plan at launch against what is free now (ADR-001 §7.2).
                probe.set_disk_path(output.parent().map(PathBuf::from).unwrap_or_default());
                let availability = probe.sample().availability();
                let plan = match services::plan_stack(
                    &frames,
                    &params,
                    policy,
                    availability,
                    device.as_ref(),
                    context_bytes,
                ) {
                    Ok(p) if p.preflight.viable() => p,
                    Ok(p) => {
                        let why = p
                            .preflight
                            .blockers
                            .iter()
                            .map(|b| b.message.clone())
                            .collect::<Vec<_>>()
                            .join(" ");
                        emit(Event::JobFailed { id, error: why });
                        emit(Event::JobStateChanged {
                            id,
                            state: JobState::Failed,
                        });
                        continue;
                    }
                    Err(e) => {
                        emit(Event::JobFailed {
                            id,
                            error: e.to_string(),
                        });
                        emit(Event::JobStateChanged {
                            id,
                            state: JobState::Failed,
                        });
                        continue;
                    }
                };
                emit(Event::JobStateChanged {
                    id,
                    state: JobState::Running,
                });
                let mut last = Instant::now();
                let mut on_progress = |p: &photon_stacking::Progress| {
                    if p.done_units == p.total_units || last.elapsed().as_millis() >= 100 {
                        last = Instant::now();
                        emit(Event::StepProgress {
                            id,
                            progress: p.clone(),
                        });
                    }
                };
                let r = services::run_stack(
                    &frames,
                    &params,
                    &plan,
                    device.as_ref(),
                    &output,
                    overwrite,
                    &cancel,
                    &ram,
                    &mut on_progress,
                );
                match r {
                    Ok((out, report)) => {
                        let photon_stacking::StackOutput { image, stats, .. } = out;
                        emit(Event::PreviewReady(services::preview_of(
                            std::sync::Arc::new(image),
                            format!("Stack · {}", plan.algorithm.label()),
                        )));
                        emit(Event::JobCompleted { id, stats, report });
                        emit(Event::JobStateChanged {
                            id,
                            state: JobState::Completed,
                        });
                    }
                    Err(photon_core::PhotonError::Cancelled) => emit(Event::JobStateChanged {
                        id,
                        state: JobState::Cancelled,
                    }),
                    Err(e) => {
                        emit(Event::JobFailed {
                            id,
                            error: e.to_string(),
                        });
                        emit(Event::JobStateChanged {
                            id,
                            state: JobState::Failed,
                        });
                    }
                }
            }
            _ => {}
        }
    }
}
