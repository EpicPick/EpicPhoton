//! Builds the blind-solving quad index of the installed Gaia pack and reports its size and
//! build time. Development measurement tool.
//!
//! `cargo run --release -p photon-app --example blind_index`

#![allow(clippy::unwrap_used)]

fn main() {
    let t = std::time::Instant::now();
    let pack = photon_app::gaia_pack::installed(0.0).expect("no pack installed");
    let stars = pack.all_stars().unwrap();
    let read = t.elapsed().as_secs_f64();
    let n = stars.len();
    let t = std::time::Instant::now();
    let index = photon_astrometry::blind::QuadIndex::build(stars);
    println!(
        "{n} stars read in {read:.2} s; {} quads built in {:.1} s",
        index.len(),
        t.elapsed().as_secs_f64()
    );
}
