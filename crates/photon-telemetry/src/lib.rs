//! Hardware telemetry (ADR-001 §7.5).
//!
//! Sources are kept apart and never confused: NVML for card-wide GPU metrics (global VRAM,
//! temperature, power, utilisation), NVML per-process VRAM where the driver reports it (not
//! under Windows WDDM, where it is `None`), and the OS for RAM, this process's RSS and free
//! disk space. Bytes the engine itself allocated come from its ledgers, not from here.
//! A value a platform does not report is `None` and is displayed as "—". Nothing leaves the
//! machine.

#![forbid(unsafe_code)]

use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::enums::device::UsedGpuMemory;
use parking_lot::Mutex;
use photon_resources::Availability;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, Serialize)]
pub struct GpuSample {
    pub index: u32,
    pub name: String,
    pub driver_version: Option<String>,
    pub vram_total: u64,
    pub vram_used: u64,
    pub vram_free: u64,
    pub temperature_c: Option<u32>,
    pub power_w: Option<f32>,
    pub util_gpu_pct: Option<u32>,
    pub util_mem_pct: Option<u32>,
    /// VRAM NVML attributes to this process; `None` when unavailable (always on WDDM).
    pub process_vram: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct HostSample {
    pub ram_total: Option<u64>,
    pub ram_available: Option<u64>,
    pub process_rss: Option<u64>,
    pub disk_path: PathBuf,
    pub disk_free: Option<u64>,
    pub disk_total: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Snapshot {
    /// Monotonic sequence number; consumers drop stale snapshots.
    pub seq: u64,
    /// Seconds since the sampler started.
    pub t: f64,
    pub gpu: Option<GpuSample>,
    /// Why GPU metrics are missing (no driver, no NVML, no device).
    pub gpu_unavailable: Option<String>,
    pub host: HostSample,
}

impl Snapshot {
    pub fn availability(&self) -> Availability {
        Availability {
            vram_total: self.gpu.as_ref().map(|g| g.vram_total),
            vram_free: self.gpu.as_ref().map(|g| g.vram_free),
            ram_total: self.host.ram_total,
            ram_available: self.host.ram_available,
            disk_free: self.host.disk_free,
        }
    }
}

/// A synchronous probe. Not `Sync`: own it on one thread (the [`Sampler`] does).
pub struct Probe {
    nvml: Result<Nvml, String>,
    gpu_index: u32,
    sys: Option<sysinfo::System>,
    disks: Option<sysinfo::Disks>,
    pid: Option<sysinfo::Pid>,
    disk_path: PathBuf,
    start: Instant,
    seq: u64,
}

impl Probe {
    pub fn new(gpu_index: u32, disk_path: impl Into<PathBuf>) -> Probe {
        let nvml = Nvml::init().map_err(|e| format!("NVML unavailable: {e}"));
        if let Err(e) = &nvml {
            tracing::info!("{e}");
        }
        Probe {
            nvml,
            gpu_index,
            sys: sysinfo::System::new().ok(),
            disks: sysinfo::Disks::new_with_refreshed_list().ok(),
            pid: sysinfo::get_current_pid().ok(),
            disk_path: disk_path.into(),
            start: Instant::now(),
            seq: 0,
        }
    }

    pub fn set_disk_path(&mut self, p: impl Into<PathBuf>) {
        self.disk_path = p.into();
    }

    pub fn sample(&mut self) -> Snapshot {
        self.seq += 1;
        let (gpu, gpu_unavailable) = match self.gpu() {
            Ok(g) => (Some(g), None),
            Err(e) => (None, Some(e)),
        };
        Snapshot {
            seq: self.seq,
            t: self.start.elapsed().as_secs_f64(),
            gpu,
            gpu_unavailable,
            host: self.host(),
        }
    }

    fn gpu(&self) -> Result<GpuSample, String> {
        let nvml = self.nvml.as_ref().map_err(Clone::clone)?;
        let d = nvml
            .device_by_index(self.gpu_index)
            .map_err(|e| format!("GPU {}: {e}", self.gpu_index))?;
        let mem = d.memory_info().map_err(|e| format!("memory info: {e}"))?;
        let util = d.utilization_rates().ok();
        let my_pid = std::process::id();
        let process_vram = d.running_compute_processes().ok().and_then(|ps| {
            ps.into_iter()
                .find(|p| p.pid == my_pid)
                .and_then(|p| match p.used_gpu_memory {
                    UsedGpuMemory::Used(b) => Some(b),
                    UsedGpuMemory::Unavailable => None,
                })
        });
        Ok(GpuSample {
            index: self.gpu_index,
            name: d.name().unwrap_or_else(|_| "NVIDIA GPU".into()),
            driver_version: nvml.sys_driver_version().ok(),
            vram_total: mem.total,
            vram_used: mem.used,
            vram_free: mem.free,
            temperature_c: d.temperature(TemperatureSensor::Gpu).ok(),
            power_w: d.power_usage().ok().map(|mw| mw as f32 / 1000.0),
            util_gpu_pct: util.as_ref().map(|u| u.gpu),
            util_mem_pct: util.as_ref().map(|u| u.memory),
            process_vram,
        })
    }

    fn host(&mut self) -> HostSample {
        let mut h = HostSample {
            disk_path: self.disk_path.clone(),
            ..Default::default()
        };
        if let Some(sys) = self.sys.as_mut() {
            sys.refresh_memory();
            h.ram_total = Some(sys.total_memory()).filter(|v| *v > 0);
            h.ram_available = h.ram_total.map(|_| sys.available_memory());
            if let Some(pid) = self.pid {
                sys.refresh_processes_specifics(
                    sysinfo::ProcessesToUpdate::Some(&[pid]),
                    false,
                    sysinfo::ProcessRefreshKind::nothing().with_memory(),
                );
                h.process_rss = sys.process(pid).map(|p| p.memory());
            }
        }
        if let Some(disks) = self.disks.as_mut() {
            disks.refresh(false);
            if let Some(d) = disk_for(disks, &self.disk_path) {
                h.disk_free = Some(d.available_space());
                h.disk_total = Some(d.total_space());
            }
        }
        h
    }
}

/// The disk whose mount point is the longest prefix of `path`.
fn disk_for<'a>(disks: &'a sysinfo::Disks, path: &Path) -> Option<&'a sysinfo::Disk> {
    // The destination may not exist yet: use its nearest existing ancestor, made absolute.
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let existing = absolute
        .ancestors()
        .find(|p| p.exists())
        .unwrap_or(&absolute);
    let abs = std::fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());
    let norm = |p: &Path| {
        p.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_ascii_lowercase()
    };
    let target = norm(&abs);
    disks
        .into_iter()
        .filter(|d| target.starts_with(&norm(d.mount_point())))
        .max_by_key(|d| d.mount_point().as_os_str().len())
}

/// Samples on a dedicated thread at a fixed rate and hands each snapshot to `sink`; the latest
/// one is also kept for synchronous readers. The UI coalesces; the GPU is never waited on.
pub struct Sampler {
    latest: Arc<Mutex<Option<Snapshot>>>,
    disk_path: Arc<Mutex<Option<PathBuf>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Sampler {
    pub fn spawn(
        hz: f64,
        gpu_index: u32,
        disk_path: PathBuf,
        sink: impl Fn(&Snapshot) + Send + 'static,
    ) -> Sampler {
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let new_path: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
        let period = Duration::from_secs_f64(1.0 / hz.clamp(0.2, 20.0));
        let (l, s, np) = (latest.clone(), stop.clone(), new_path.clone());
        let thread = std::thread::Builder::new()
            .name("photon-telemetry".into())
            .spawn(move || {
                let mut probe = Probe::new(gpu_index, disk_path);
                while !s.load(Ordering::Acquire) {
                    if let Some(p) = np.lock().take() {
                        probe.set_disk_path(p);
                    }
                    let snap = probe.sample();
                    sink(&snap);
                    *l.lock() = Some(snap);
                    std::thread::sleep(period);
                }
            })
            .expect("spawn telemetry thread");
        Sampler {
            latest,
            disk_path: new_path,
            stop,
            thread: Some(thread),
        }
    }

    pub fn latest(&self) -> Option<Snapshot> {
        self.latest.lock().clone()
    }

    /// Watches free space on the volume holding `p` from the next sample on.
    pub fn watch_disk(&self, p: PathBuf) {
        *self.disk_path.lock() = Some(p);
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_reports_host_memory_and_marks_missing_gpu_explicitly() {
        let mut p = Probe::new(0, std::env::temp_dir());
        let s = p.sample();
        assert_eq!(s.seq, 1);
        assert!(s.host.ram_total.unwrap_or(0) > 0, "RAM total from the OS");
        assert!(s.host.disk_free.is_some(), "free space of the temp volume");
        // Either a real GPU sample or an explicit reason, never both, never neither.
        assert!(s.gpu.is_some() ^ s.gpu_unavailable.is_some());
        if let Some(g) = &s.gpu {
            assert!(g.vram_total >= g.vram_free && g.vram_total > 0);
            eprintln!(
                "{} {:?} total {} free {} temp {:?} power {:?} process {:?}",
                g.name,
                g.driver_version,
                g.vram_total,
                g.vram_free,
                g.temperature_c,
                g.power_w,
                g.process_vram
            );
        }
        assert_eq!(p.sample().seq, 2);
    }
}
