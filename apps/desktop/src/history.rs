//! Develop edit history: every change of the develop settings, with undo and redo. The
//! entries are complete settings (small), so going back is setting them again; a curve drag
//! is recorded once, when it ends.

use photon_processing::develop::DevelopParams;

/// Most entries kept; the oldest go first.
const MAX_ENTRIES: usize = 200;

#[derive(Default)]
pub struct History {
    entries: Vec<(String, DevelopParams)>,
    pos: usize,
}

impl History {
    /// Starts over from `p` (new stack, automatic settings, reset).
    pub fn reset(&mut self, label: &str, p: &DevelopParams) {
        self.entries = vec![(label.to_string(), p.clone())];
        self.pos = 0;
    }

    /// Records `p` when it differs from the current entry; later entries (undone) are dropped.
    pub fn record(&mut self, p: &DevelopParams) {
        let Some((_, cur)) = self.entries.get(self.pos) else {
            self.reset("Settings", p);
            return;
        };
        if cur == p {
            return;
        }
        let label = describe(cur, p);
        self.entries.truncate(self.pos + 1);
        self.entries.push((label, p.clone()));
        if self.entries.len() > MAX_ENTRIES {
            self.entries.remove(0);
        }
        self.pos = self.entries.len() - 1;
    }

    pub fn can_undo(&self) -> bool {
        self.pos > 0
    }

    pub fn can_redo(&self) -> bool {
        self.pos + 1 < self.entries.len()
    }

    pub fn undo(&mut self) -> Option<DevelopParams> {
        self.go(self.pos.checked_sub(1)?)
    }

    pub fn redo(&mut self) -> Option<DevelopParams> {
        self.go(self.pos + 1)
    }

    /// Goes to entry `i`; its settings.
    pub fn go(&mut self, i: usize) -> Option<DevelopParams> {
        let p = self.entries.get(i)?.1.clone();
        self.pos = i;
        Some(p)
    }

    /// `(label, is current)` of every entry, oldest first.
    pub fn entries(&self) -> impl Iterator<Item = (&str, bool)> {
        self.entries
            .iter()
            .enumerate()
            .map(move |(i, (l, _))| (l.as_str(), i == self.pos))
    }

    pub fn position(&self) -> usize {
        self.pos
    }
}

/// Readable name of a develop setting (its serialized field name).
fn name(field: &str) -> &str {
    match field {
        "noise_reduction" => "Noise reduction",
        "adaptive_noise" => "Adaptive colour noise",
        "detail" => "Detail",
        "star_reduction" => "Star reduction",
        "deconvolution" => "Deconvolution",
        "psf" => "PSF",
        "saturation" => "Saturation",
        "stretch" => "Stretch",
        "background" => "Background model",
        "neutralize_background" => "Sky neutralisation",
        "white_balance" => "White balance",
        "scnr" => "Green noise (SCNR)",
        "remove_banding" => "Banding removal",
        "color_calibration" => "Star colour calibration",
        "align_channels" => "Colour-plane alignment",
        "color_matrix" => "Camera colour",
        "curves" => "Curves",
        "crop" => "Crop",
        "sky" => "Gaia star colours",
        other => other,
    }
}

/// A short value for the label: numbers and booleans as they are, the rest not shown.
fn short(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Number(n) => n.as_f64().map(|f| {
            let s = format!("{f:.2}");
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        }),
        serde_json::Value::Bool(b) => Some(if *b { "on" } else { "off" }.into()),
        _ => None,
    }
}

/// "Noise reduction 0.8 → 0.6", or the changed settings' names when several changed.
pub fn describe(old: &DevelopParams, new: &DevelopParams) -> String {
    let (Ok(serde_json::Value::Object(a)), Ok(serde_json::Value::Object(b))) =
        (serde_json::to_value(old), serde_json::to_value(new))
    else {
        return "Settings".into();
    };
    let changed: Vec<&String> = b.keys().filter(|k| a.get(*k) != b.get(*k)).collect();
    match changed.as_slice() {
        [] => "Settings".into(),
        [k] if k.as_str() == "curves" => describe_curves(&old.curves, &new.curves),
        [k] if k.as_str() == "sky" => match new.sky {
            Some(_) => "Gaia star colours on".into(),
            None => "Gaia star colours off".into(),
        },
        [k] => match (a.get(*k).and_then(short), b.get(*k).and_then(short)) {
            (Some(x), Some(y)) => format!("{} {x} → {y}", name(k)),
            _ => name(k).to_string(),
        },
        many => many.iter().map(|k| name(k)).collect::<Vec<_>>().join(", "),
    }
}

/// "RGB curve: point added", "Red curve: point moved", "RGB curve reset"; the curve names
/// are the editor's tabs.
fn describe_curves(
    old: &photon_processing::curves::Curves,
    new: &photon_processing::curves::Curves,
) -> String {
    let pairs = [
        ("RGB", &old.master, &new.master),
        ("Red", &old.red, &new.red),
        ("Green", &old.green, &new.green),
        ("Blue", &old.blue, &new.blue),
    ];
    let changed: Vec<_> = pairs.iter().filter(|(_, a, b)| a != b).collect();
    match changed.as_slice() {
        [(n, a, b)] => {
            // Emptied with more than one point: the "Reset curve" button (a double-click removes one).
            let what = if b.is_empty() && a.len() > 1 {
                return format!("{n} curve reset");
            } else if b.len() > a.len() {
                "point added"
            } else if b.len() < a.len() {
                "point removed"
            } else {
                "point moved"
            };
            format!("{n} curve: {what}")
        }
        _ if changed.iter().all(|(_, _, b)| b.is_empty()) => "Curves reset".into(),
        _ => "Curves".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_edits_say_which_curve_and_what_changed() {
        let a = DevelopParams::default();
        let mut b = a.clone();
        b.curves.master = vec![[0.3, 0.4]];
        assert_eq!(describe(&a, &b), "RGB curve: point added");
        let mut c = b.clone();
        c.curves.master = vec![[0.35, 0.4]];
        assert_eq!(describe(&b, &c), "RGB curve: point moved");
        let mut d = c.clone();
        d.curves.red = vec![[0.5, 0.6]];
        assert_eq!(describe(&c, &d), "Red curve: point added");
        let mut e = d.clone();
        e.curves.red.clear();
        assert_eq!(describe(&d, &e), "Red curve: point removed");
        let mut f = d.clone();
        f.curves.red = vec![[0.5, 0.6], [0.7, 0.8]];
        assert_eq!(describe(&f, &e), "Red curve reset");
    }

    #[test]
    fn records_undoes_redoes_and_forgets_the_undone_branch() {
        let mut h = History::default();
        let a = DevelopParams::default();
        h.reset("Automatic settings", &a);
        let b = DevelopParams {
            noise_reduction: 0.6,
            ..a.clone()
        };
        h.record(&b);
        h.record(&b); // unchanged: nothing new
        let c = DevelopParams {
            saturation: 1.2,
            ..b.clone()
        };
        h.record(&c);
        let labels: Vec<_> = h.entries().map(|(l, _)| l.to_string()).collect();
        assert_eq!(
            labels,
            [
                "Automatic settings",
                "Noise reduction 0 → 0.6",
                "Saturation 1 → 1.2"
            ]
        );
        assert_eq!(h.undo(), Some(b.clone()));
        assert_eq!(h.undo(), Some(a.clone()));
        assert!(!h.can_undo() && h.undo().is_none());
        assert_eq!(h.redo(), Some(b.clone()));
        // A new edit after undoing drops the undone entry.
        let d = DevelopParams {
            detail: 1.0,
            ..b.clone()
        };
        h.record(&d);
        assert!(!h.can_redo());
        assert_eq!(h.entries().count(), 3);
        assert_eq!(h.position(), 2);
    }
}
