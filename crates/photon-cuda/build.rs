//! Compiles `kernels/**/*.cu` to PTX with nvcc when a CUDA toolkit is available; otherwise uses
//! the nvcc-generated PTX committed under `kernels/*/generated/`, so the engine and CLI build on
//! machines and CI runners without the toolkit. End users never need the toolkit: the NVIDIA
//! driver JIT-compiles PTX for the installed GPU.
//!
//! nvcc is found from `EPICPHOTON_NVCC`, then `CUDA_PATH/bin`, then `PATH`.
//! Regenerate the committed PTX with `scripts/build-kernels.ps1` after editing a kernel.

use std::path::{Path, PathBuf};
use std::process::Command;

const KERNELS: &[(&str, &str)] = &[("stacking", "stack"), ("preparation", "prepare")];
/// Oldest virtual architecture we emit: Pascal. The driver JITs it for newer GPUs.
const ARCH: &str = "compute_60";

fn main() {
    let manifest =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let root = manifest.join("../..");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    println!("cargo:rerun-if-env-changed=EPICPHOTON_NVCC");
    println!("cargo:rerun-if-env-changed=CUDA_PATH");
    let nvcc = find_nvcc();
    let mut source = "committed";
    for (dir, name) in KERNELS {
        let cu = root.join("kernels").join(dir).join(format!("{name}.cu"));
        let committed = root
            .join("kernels")
            .join(dir)
            .join("generated")
            .join(format!("{name}.ptx"));
        println!("cargo:rerun-if-changed={}", cu.display());
        println!("cargo:rerun-if-changed={}", committed.display());
        let dst = out.join(format!("{name}.ptx"));
        match &nvcc {
            Some(nvcc) => {
                compile(nvcc, &cu, &dst);
                source = "nvcc";
                let fresh = std::fs::read_to_string(&dst).unwrap_or_default();
                let old = std::fs::read_to_string(&committed).unwrap_or_default();
                if normalize(&fresh) != normalize(&old) {
                    println!(
                        "cargo:warning=kernels/{dir}/generated/{name}.ptx is stale; run scripts/build-kernels.ps1 and commit it"
                    );
                }
            }
            None => {
                std::fs::copy(&committed, &dst).unwrap_or_else(|e| {
                    panic!(
                        "no nvcc found and no committed PTX at {}: {e}",
                        committed.display()
                    )
                });
            }
        }
    }
    println!("cargo:rustc-env=EPICPHOTON_PTX_SOURCE={source}");
}

fn normalize(s: &str) -> String {
    s.lines()
        .filter(|l| !l.starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn find_nvcc() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "nvcc.exe" } else { "nvcc" };
    if let Ok(p) = std::env::var("EPICPHOTON_NVCC") {
        return Some(PathBuf::from(p));
    }
    if let Ok(cuda) = std::env::var("CUDA_PATH") {
        let p = Path::new(&cuda).join("bin").join(exe);
        if p.exists() {
            return Some(p);
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(exe))
        .find(|p| p.exists())
}

fn compile(nvcc: &Path, cu: &Path, dst: &Path) {
    let mut cmd = Command::new(nvcc);
    cmd.args([
        "--ptx",
        &format!("-arch={ARCH}"),
        "-O3",
        "--std=c++17",
        "-Wno-deprecated-gpu-targets",
    ]);
    if std::env::var_os("EPICPHOTON_KERNEL_LINEINFO").is_some() {
        cmd.arg("-lineinfo");
    }
    if cfg!(windows) {
        // nvcc needs MSVC's cl.exe as host compiler; find it the way cc-rs does.
        let target = std::env::var("TARGET").unwrap_or_else(|_| "x86_64-pc-windows-msvc".into());
        match cc::windows_registry::find_tool(&target, "cl.exe") {
            Some(tool) => {
                if let Some(dir) = tool.path().parent() {
                    cmd.arg("-ccbin").arg(dir);
                }
                for (k, v) in tool.get_envs() {
                    cmd.env(k, v);
                }
            }
            None => println!("cargo:warning=cl.exe not found; nvcc will look for it on PATH"),
        }
    }
    cmd.arg(cu).arg("-o").arg(dst);
    let output = cmd
        .output()
        .unwrap_or_else(|e| panic!("failed to run {}: {e}", nvcc.display()));
    if !output.status.success() {
        panic!(
            "nvcc failed on {}:\n{}\n{}",
            cu.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
