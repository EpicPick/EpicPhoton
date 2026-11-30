//! The asynchronous engine end to end: import → estimate → stack → export, through threads and
//! events exactly as the desktop UI drives it. Runs on CUDA when available, else on the CPU.

use photon_app::{Command, Engine, Event, FrameRow, JobState};
use photon_io::synthetic::{SynthSpec, write_dataset};
use photon_resources::BudgetPolicy;
use photon_stacking::{Algorithm, BackendKind, StackParams};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn wait_for(engine: &Engine, timeout: Duration, mut f: impl FnMut(&Event) -> bool) -> Vec<Event> {
    let start = Instant::now();
    let mut seen = Vec::new();
    while start.elapsed() < timeout {
        for e in engine.drain() {
            let done = f(&e);
            seen.push(e);
            if done {
                return seen;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!(
        "timed out; saw {} events: {:?}",
        seen.len(),
        seen.iter()
            .map(|e| format!("{e:?}").chars().take(80).collect::<String>())
            .collect::<Vec<_>>()
    );
}

#[test]
fn engine_imports_plans_stacks_and_exports() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("lights");
    write_dataset(
        &data,
        &SynthSpec {
            width: 320,
            height: 240,
            frames: 12,
            ..Default::default()
        },
    )
    .unwrap();
    std::fs::write(data.join("broken.fits"), b"SIMPLE  =  not really").unwrap();

    let woke = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let w = woke.clone();
    let engine = Engine::start(dir.path().to_path_buf(), move || {
        w.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });

    engine.send(Command::ImportFolder {
        path: data.clone(),
        recursive: false,
        slots: Vec::new(),
    });
    let evs = wait_for(&engine, Duration::from_secs(30), |e| {
        matches!(e, Event::ImportFinished { .. })
    });
    let Some(Event::ImportFinished { rows, .. }) = evs
        .into_iter()
        .find(|e| matches!(e, Event::ImportFinished { .. }))
    else {
        unreachable!()
    };
    let frames: Vec<_> = rows
        .iter()
        .filter_map(|r| {
            if let FrameRow::Frame(f) = r {
                Some(f.clone())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(frames.len(), 12);
    assert_eq!(
        rows.iter()
            .filter(|r| matches!(r, FrameRow::Failed { .. }))
            .count(),
        1,
        "unreadable files stay listed with a reason"
    );
    let frames = Arc::new(frames);

    // Wait until the worker has tried CUDA, then pick the backend it can actually run.
    let evs = wait_for(
        &engine,
        Duration::from_secs(30),
        |e| matches!(e, Event::Resource(v) if !matches!(&v.cuda, Err(m) if m.starts_with("starting"))),
    );
    let cuda_ok = evs
        .iter()
        .rev()
        .find_map(|e| {
            if let Event::Resource(v) = e {
                Some(v.cuda.is_ok())
            } else {
                None
            }
        })
        .unwrap_or(false);
    let backend = if cuda_ok {
        BackendKind::Cuda
    } else {
        BackendKind::Cpu
    };
    let params = StackParams::new(
        Algorithm::SigmaClip {
            klow: 3.0,
            khigh: 3.0,
            max_iter: 10,
        },
        backend,
    );

    let seq = engine
        .send(Command::Estimate {
            frames: frames.clone(),
            params: params.clone(),
            policy: BudgetPolicy::default(),
            output_dir: dir.path().into(),
            prepare: None,
        })
        .unwrap();
    let evs = wait_for(
        &engine,
        Duration::from_secs(30),
        |e| matches!(e, Event::PlanReady { seq: s, .. } | Event::PlanFailed { seq: s, .. } if *s == seq),
    );
    let plan = evs
        .into_iter()
        .find_map(|e| {
            if let Event::PlanReady { plan, .. } = e {
                Some(plan)
            } else {
                None
            }
        })
        .expect("plan");
    assert!(plan.preflight.viable(), "{:?}", plan.preflight.blockers);

    let out = dir.path().join("results").join("stack.fits");
    let id = engine
        .send(Command::StartStack {
            frames,
            params,
            policy: BudgetPolicy::default(),
            output: out.clone(),
            overwrite: false,
            prepare: None,
        })
        .unwrap();
    let evs = wait_for(
        &engine,
        Duration::from_secs(60),
        |e| matches!(e, Event::JobStateChanged { state, .. } if state.is_terminal()),
    );
    let states: Vec<JobState> = evs
        .iter()
        .filter_map(|e| {
            if let Event::JobStateChanged { id: j, state } = e {
                (j.0 == id).then_some(*state)
            } else {
                None
            }
        })
        .collect();
    let failure = evs.iter().find_map(|e| {
        if let Event::JobFailed { error, .. } = e {
            Some(error.clone())
        } else {
            None
        }
    });
    assert_eq!(
        states.last(),
        Some(&JobState::Completed),
        "states {states:?}, error {failure:?}"
    );
    assert!(states.contains(&JobState::Running));
    assert!(
        evs.iter().any(|e| matches!(e, Event::PreviewReady(_))),
        "result preview sent to the UI"
    );
    assert!(evs.iter().any(|e| matches!(e, Event::JobCompleted { .. })));
    assert!(
        out.exists(),
        "output folder created on the worker and FITS written"
    );
    assert!(
        woke.load(std::sync::atomic::Ordering::Relaxed) > 0,
        "the UI waker is called"
    );
    eprintln!("engine stacked on {backend:?}");
}

#[test]
fn recursive_import_builds_and_reloads_a_complete_master_set() {
    use photon_app::calibration::{Session, masters_dir, pick_calibration};
    use photon_io::synthetic::{CalibSpec, write_calibration_dataset};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_calibration_dataset(
        root,
        &CalibSpec {
            width: 48,
            height: 32,
            lights: 2,
            bias: 2,
            darks: 2,
            flats: 2,
            darkflats: 2,
            ..Default::default()
        },
    )
    .unwrap();
    let engine = Engine::start(root.to_path_buf(), || {});
    let import = || {
        engine.send(Command::ImportFolder {
            path: root.into(),
            recursive: true,
            slots: Vec::new(),
        });
        wait_for(&engine, Duration::from_secs(30), |e| {
            matches!(e, Event::ImportFinished { .. })
        })
        .into_iter()
        .find_map(|e| match e {
            Event::ImportFinished { rows, masters, .. } => Some((rows, masters)),
            _ => None,
        })
        .unwrap()
    };
    let (rows, masters) = import();
    assert_eq!(rows.len(), 10, "ground truth does not enter the library");
    assert!(masters.is_empty());
    let session = Arc::new(Session::from_rows(&rows));
    let id = engine
        .send(Command::BuildMasters {
            session: session.clone(),
            output_dir: masters_dir(root),
            backend: BackendKind::Cpu,
            policy: BudgetPolicy::default(),
        })
        .unwrap();
    let events = wait_for(
        &engine,
        Duration::from_secs(30),
        |e| matches!(e, Event::JobStateChanged { id: job, state } if job.0 == id && state.is_terminal()),
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::MastersBuilt { masters, .. } if masters.len() == 4))
    );
    let (rows, masters) = import();
    assert_eq!(rows.len(), 10, "masters do not enter the raw library");
    let selected = pick_calibration(&session.lights, &masters);
    assert_eq!(masters.len(), 4);
    assert!(selected.bias.is_some() && selected.dark.is_some() && selected.flat.is_some());
    assert!(selected.check(&session.lights).1.is_empty());
}
