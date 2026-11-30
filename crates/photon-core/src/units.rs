//! Byte units. Decimal (kB, MB, GB) for disk and data volumes, binary (KiB, MiB, GiB) for
//! memory, each labelled so a figure is never ambiguous (ADR-001 §7.3 uses decimal).

pub const KIB: u64 = 1024;
pub const MIB: u64 = 1024 * KIB;
pub const GIB: u64 = 1024 * MIB;

/// `1.23 GiB` style, for memory.
pub fn binary(bytes: u64) -> String {
    let b = bytes as f64;
    if bytes >= GIB {
        format!("{:.2} GiB", b / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", b / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", b / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// `1.23 GB` style, for data volumes and disk.
pub fn decimal(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e12 {
        format!("{:.2} TB", b / 1e12)
    } else if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.1} kB", b / 1e3)
    } else {
        format!("{bytes} B")
    }
}

/// `"—"` for a value the platform does not report (ADR-001 §7.5).
pub fn opt_binary(bytes: Option<u64>) -> String {
    bytes.map(binary).unwrap_or_else(|| "—".into())
}

/// Seconds as `1 h 02 min`, `3 min 05 s` or `4.2 s`.
pub fn duration(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "—".into();
    }
    if secs >= 3600.0 {
        let m = (secs / 60.0).round() as u64;
        format!("{} h {:02} min", m / 60, m % 60)
    } else if secs >= 60.0 {
        let s = secs.round() as u64;
        format!("{} min {:02} s", s / 60, s % 60)
    } else {
        format!("{secs:.1} s")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn formats() {
        assert_eq!(super::binary(512), "512 B");
        assert_eq!(super::binary(3 * super::GIB / 2), "1.50 GiB");
        assert_eq!(super::decimal(288_000_000_000), "288.00 GB");
        assert_eq!(super::opt_binary(None), "—");
        assert_eq!(super::duration(125.0), "2 min 05 s");
    }
}
