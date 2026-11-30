//! `epicphoton gaia-pack`: builds the offline Gaia DR3 pack from the public TAP services, or
//! installs a prepared one (ADR-011).

use clap::Args;
use std::process::ExitCode;

const ATTRIBUTION: &str = "ESA/Gaia/DPAC, Gaia DR3 (CC BY-SA 3.0 IGO)";

#[derive(Args)]
pub struct GaiaPackArgs {
    /// Faintest G magnitude kept when building (12: about 3.6 million stars, wide fields).
    /// Building queries the public services for every slice of the sky: about 45 minutes
    /// for G 12 (2026-11-30); users should install a prepared pack instead.
    #[arg(long, default_value_t = 12.0)]
    pub g_max: f32,
    /// Install a prepared pack (`.epgaia`) from a file or an http(s) URL instead of building.
    #[arg(long, value_name = "FILE_OR_URL")]
    pub install: Option<String>,
    /// SHA-256 published with the pack; the install is refused when it differs.
    #[arg(long, requires = "install")]
    pub sha256: Option<String>,
}

pub fn gaia_pack(a: &GaiaPackArgs, json: bool) -> anyhow::Result<ExitCode> {
    let t = std::time::Instant::now();
    if let Some(src) = &a.install {
        eprintln!(
            "Installing the Gaia pack {src} into {}",
            photon_app::gaia_pack::pack_dir().display()
        );
        let mut shown = 0u64;
        let p = photon_app::gaia_install::install(src, a.sha256.as_deref(), &mut |done, total| {
            if done >= shown + (8 << 20) || Some(done) == total {
                shown = done;
                match total {
                    Some(t) => eprintln!("{:>6.1} / {:.1} MB", done as f64 / 1e6, t as f64 / 1e6),
                    None => eprintln!("{:>6.1} MB", done as f64 / 1e6),
                }
            }
            true
        })?;
        if a.sha256.is_none() {
            eprintln!("warning: no --sha256 given; the file was checked for structure only");
        }
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "pack": p.path, "stars": p.stars, "bytes": p.bytes, "g_max": p.g_max,
                    "sha256": p.sha256, "checksum_verified": a.sha256.is_some(),
                    "seconds": t.elapsed().as_secs_f64(), "attribution": ATTRIBUTION
                })
            );
        } else {
            println!(
                "Pack installed: {} ({} stars, G ≤ {}, {:.1} MB, {:.0} s). Gaia data: {ATTRIBUTION}.",
                p.path.display(),
                p.stars,
                p.g_max,
                p.bytes as f64 / 1e6,
                t.elapsed().as_secs_f64()
            );
        }
        return Ok(ExitCode::SUCCESS);
    }
    eprintln!(
        "Downloading Gaia DR3 stars with G < {} (public coordinates and magnitudes; \
         resumable) into {}",
        a.g_max,
        photon_app::gaia_pack::pack_dir().display()
    );
    let (path, stars) = photon_app::gaia_pack::download(a.g_max, &mut |done, all, n, what| {
        eprintln!("[{done:>3}/{all}] {n:>9} stars · {what}");
    })?;
    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let sha = photon_app::gaia_install::sha256_file(&path)?;
    if json {
        println!(
            "{}",
            serde_json::json!({
                "pack": path, "stars": stars, "bytes": bytes, "g_max": a.g_max, "sha256": sha,
                "seconds": t.elapsed().as_secs_f64(), "attribution": ATTRIBUTION
            })
        );
    } else {
        println!(
            "Pack written: {} ({stars} stars, {:.1} MB, {:.0} s, SHA-256 {sha}). Gaia data: {ATTRIBUTION}.",
            path.display(),
            bytes as f64 / 1e6,
            t.elapsed().as_secs_f64()
        );
    }
    Ok(ExitCode::SUCCESS)
}
