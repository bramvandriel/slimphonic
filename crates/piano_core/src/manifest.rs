//! `manifest.json`: what a Slim Piano sound set holds. The set builder writes it, the plugin
//! reads it, both through this one definition. Versioned by hand; every field is checked on
//! read and a failure names the field and the file.

use serde::{Deserialize, Deserializer, Serialize};
use std::path::Path;

/// The only format version this code reads or writes.
pub const VERSION: u32 = 1;

/// A velocity layer kept from the source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    /// Which of the source's layers this is (0-based).
    pub source_layer: u32,
    /// Its true recorded level, the mean over the roots of the 0-200 ms level in dB: the
    /// source's own equalisation, where it has one, taken back out. Reference only; the
    /// engine sets a note's level by its Touch law.
    pub level_db: f32,
    /// The MIDI velocity (1..=127) this layer stands for: the centre of the velocity range
    /// the source gives it. Layers differ in timbre, so the engine places its morph between
    /// the neighbours' centres; strictly ascending, and a velocity past the last centre
    /// plays the last layer alone.
    pub velocity_centre: u8,
}

/// A loop over `start..end` frames of a sample's file (`end` exclusive; the builder ends the
/// file there). The span is stored divided by the decay's level relative to its start: the
/// engine multiplies it by `decay(t) / decay(t_start)`, `t` seconds after the strike (frame
/// `pre_roll_frames`), so the loop holds no decay of its own. `SoundSet::load` then divides the
/// span by its own smoothed level (`set::level_loop`), so the lap holds no beat either.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoopPoints {
    pub start: u64,
    pub end: u64,
    /// How far the seam is from seamless: the rms of the difference between the signal before
    /// the loop's end and the signal before its start, over the rms of that signal. 0 is
    /// identical, 1.41 uncorrelated. The engine's load-time cross-fade can lengthen with it.
    pub seam_mismatch: f32,
}

/// The note's decay as `a*exp(-t/tau1) + (1-a)*exp(-t/tau2)`, 1 at the strike.
///
/// Two conventions say where the decay lives. `from_strike == false`: fitted on the RMS
/// envelope of the full upstream note; the file carries its own natural decay up to its loop
/// and the loop span is divided by `decay(t) / decay(t_loop_start)`, so the engine applies that
/// ratio from the loop start on. `from_strike == true`: an envelope the file does not hold
/// (its loop is a steady stretch); the engine applies `decay(t)` from the strike.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decay {
    pub a: f32,
    pub tau1_secs: f32,
    pub tau2_secs: f32,
    pub from_strike: bool,
}

/// One file: a root's note at one layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    /// Relative to the manifest's folder.
    pub file: String,
    /// Frames in the file.
    pub frames: u64,
    /// Linear make-up gain applied on top of the file (voicing, level normalisation, and the
    /// layer trim that makes a root's layers equally loud, see `balance`).
    pub gain: f32,
    /// `null` until a loop is searched.
    #[serde(rename = "loop", deserialize_with = "present")]
    pub loop_points: Option<LoopPoints>,
    /// `null` until the decay is fitted.
    #[serde(deserialize_with = "present")]
    pub decay: Option<Decay>,
    /// The shelf in dB (within +-`balance::SEARCH_DB`) that takes this layer to the next one's
    /// brightness, over the first 200 ms after the strike. `null` exactly on a root's top
    /// layer, a number on every other.
    #[serde(deserialize_with = "present")]
    pub tilt_to_next_db: Option<f32>,
    /// The correlation (-1..=1) of this layer's first 200 ms with the next layer's. `null`
    /// exactly on a root's top layer.
    #[serde(deserialize_with = "present")]
    pub coherence_to_next: Option<f32>,
    /// The power terms `[r1, r2]` of the engine's brightness shelf on this layer (`r2` within
    /// 0..=1, `r1` within -1..=1): a shelf of `e = G - 1` adds `1 + 2 e r1 + e^2 r2` to the power.
    pub shelf_power: [f32; 2],
}

impl Sample {
    /// A sample with its balance not yet measured (`balance::write_balanced` fills it in).
    pub fn new(
        file: String,
        frames: u64,
        gain: f32,
        loop_points: Option<LoopPoints>,
        decay: Option<Decay>,
    ) -> Self {
        Self {
            file,
            frames,
            gain,
            loop_points,
            decay,
            tilt_to_next_db: None,
            coherence_to_next: None,
            shelf_power: [0.0; 2],
        }
    }
}

/// A recorded key and its samples, one per layer in layer order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Root {
    pub midi: u8,
    /// Tuning offset of the recording from equal temperament, in cents.
    pub cents: f32,
    /// A wind set's settling frame: from here the note is the steadied one, the same frame in
    /// every layer (the recorded attack lies before it). Written and required for that kind only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled: Option<u64>,
    pub samples: Vec<Sample>,
}

/// One mechanical noise: a mono file with no loop, played as it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoiseSample {
    /// Relative to the manifest's folder.
    pub file: String,
    /// Frames in the file.
    pub frames: u64,
    /// Linear gain on top of the file: restores the source's level and carries the level the
    /// source plays the noise at, so the engine's Mechanics 1 is that level.
    pub gain: f32,
}

/// The hammer-release noise of one key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseNoise {
    pub midi: u8,
    pub sample: NoiseSample,
}

/// The mechanical noises a set carries (Mechanics): a release noise per recorded key (a key
/// between them plays the nearest, not re-pitched) and the pedal's down and up noises, each
/// with one or more takes the engine alternates. All files are mono at `sample_rate`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Noises {
    pub sample_rate: u32,
    pub release: Vec<ReleaseNoise>,
    pub pedal_down: Vec<NoiseSample>,
    pub pedal_up: Vec<NoiseSample>,
}

/// What the set is, stated by the set itself: the engine never guesses it from a name. The
/// electric piano's engine runs its effects chain (`ep_fx.rs`); a grand never does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SetKind {
    Grand,
    Electric,
    /// A plucked sound: a light velocity law (`touch::plucked_level`), no soft pedal, no
    /// unison, full release sounds, quick dampers (`damper.rs`).
    Harpsichord,
    /// A blown, sustained sound (`wind`): notes held by a loop of whole periods that is never
    /// levelled at load, no decay, and a settling frame per root.
    Wind,
}

/// The word the manifest writes.
impl std::fmt::Display for SetKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Grand => "grand",
            Self::Electric => "electric",
            Self::Harpsichord => "harpsichord",
            Self::Wind => "wind",
        })
    }
}

impl SetKind {
    pub(crate) fn plucked(self) -> bool {
        self == Self::Harpsichord
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    pub name: String,
    pub kind: SetKind,
    pub sample_rate: u32,
    pub channels: u16,
    /// `vorbis`, `flac` or `wav`.
    pub codec: String,
    /// Frames of silence before the strike in every file.
    pub pre_roll_frames: u32,
    pub layers: Vec<Layer>,
    pub roots: Vec<Root>,
    /// `null` for a set without mechanical noises (the engine then plays none).
    #[serde(deserialize_with = "present")]
    pub noises: Option<Noises>,
}

/// An `Option` field that must be written out, even as `null`: a missing one is an error,
/// not a default.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}

fn finite_positive(v: f32) -> bool {
    v.is_finite() && v > 0.0
}

impl Manifest {
    /// Reads and validates the manifest at `path`.
    pub fn read(path: &Path) -> Result<Manifest, String> {
        let origin = path.display().to_string();
        let text = std::fs::read_to_string(path).map_err(|e| format!("{origin}: {e}"))?;
        Self::parse(&text, &origin)
    }

    /// Parses and validates `text`; `origin` names the file in every error.
    pub fn parse(text: &str, origin: &str) -> Result<Manifest, String> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| format!("{origin}: not JSON: {e}"))?;
        match value.get("version").and_then(|v| v.as_u64()) {
            Some(v) if v == u64::from(VERSION) => {}
            other => {
                return Err(format!(
                    "{origin}: field `version` is {other:?}, only {VERSION} is read"
                ))
            }
        }
        let manifest: Manifest = serde_path_to_error::deserialize(value)
            .map_err(|e| format!("{origin}: field `{}`: {}", e.path(), e.inner()))?;
        manifest.validate(origin)?;
        Ok(manifest)
    }

    /// Validates, then writes the manifest as pretty JSON.
    pub fn write(&self, path: &Path) -> Result<(), String> {
        let origin = path.display().to_string();
        self.validate(&origin)?;
        let text = serde_json::to_string_pretty(self).map_err(|e| format!("{origin}: {e}"))?;
        std::fs::write(path, text).map_err(|e| format!("{origin}: {e}"))
    }

    /// Checks every field's range and the cross-field rules.
    pub fn validate(&self, origin: &str) -> Result<(), String> {
        let bad = |field: &str, why: &str| Err(format!("{origin}: field `{field}`: {why}"));
        if self.version != VERSION {
            return bad("version", &format!("{} is not {VERSION}", self.version));
        }
        if self.name.is_empty() {
            return bad("name", "is empty");
        }
        if self.sample_rate == 0 {
            return bad("sample_rate", "is zero");
        }
        if !(1..=2).contains(&self.channels) {
            return bad("channels", "must be 1 or 2");
        }
        if !["vorbis", "flac", "wav"].contains(&self.codec.as_str()) {
            return bad("codec", "must be vorbis, flac or wav");
        }
        if self.layers.is_empty() {
            return bad("layers", "is empty");
        }
        // `wind_core::Engine::new` asserts it.
        if self.kind == SetKind::Wind && self.layers.len() != 2 {
            return bad("layers", "a wind set holds two takes");
        }
        let mut last_velocity = 0;
        for (i, l) in self.layers.iter().enumerate() {
            if !l.level_db.is_finite() {
                return bad(&format!("layers[{i}].level_db"), "is not finite");
            }
            if l.velocity_centre <= last_velocity || l.velocity_centre > 127 {
                return bad(
                    &format!("layers[{i}].velocity_centre"),
                    "must ascend within 1..=127",
                );
            }
            last_velocity = l.velocity_centre;
        }
        if self.roots.is_empty() {
            return bad("roots", "is empty");
        }
        let mut last_midi: Option<u8> = None;
        for (r, root) in self.roots.iter().enumerate() {
            if root.midi > 127 || last_midi.is_some_and(|m| root.midi <= m) {
                return bad(&format!("roots[{r}].midi"), "must ascend within 0..=127");
            }
            last_midi = Some(root.midi);
            if !root.cents.is_finite() || root.cents.abs() > 100.0 {
                return bad(
                    &format!("roots[{r}].cents"),
                    "must be finite, within 100 cents",
                );
            }
            if root.samples.len() != self.layers.len() {
                return bad(&format!("roots[{r}].samples"), "needs one sample per layer");
            }
            let wind = self.kind == SetKind::Wind;
            if root.settled.is_some() != wind {
                return bad(
                    &format!("roots[{r}].settled"),
                    "is written for a wind set only",
                );
            }
            // A wind root's takes are mixed, so they loop over the same frames.
            let span = |s: &Sample| s.loop_points.map(|l| (l.start, l.end));
            let first_loop = root.samples.first().and_then(|s| s.loop_points);
            if wind
                && root
                    .samples
                    .iter()
                    .any(|s| span(s) != span(&root.samples[0]))
            {
                return bad(&format!("roots[{r}].samples"), "must share one loop");
            }
            if root
                .settled
                .is_some_and(|f| first_loop.is_none_or(|l| f > l.start))
            {
                return bad(
                    &format!("roots[{r}].settled"),
                    "must lie at or before the loop",
                );
            }
            for (s, sample) in root.samples.iter().enumerate() {
                let top = s + 1 == root.samples.len();
                sample.validate(&format!("roots[{r}].samples[{s}]"), origin, top)?;
            }
        }
        if let Some(n) = &self.noises {
            n.validate(origin)?;
        }
        Ok(())
    }
}

impl Noises {
    fn validate(&self, origin: &str) -> Result<(), String> {
        let bad = |field: &str, why: &str| Err(format!("{origin}: field `noises.{field}`: {why}"));
        if self.sample_rate == 0 {
            return bad("sample_rate", "is zero");
        }
        if self.release.is_empty() && self.pedal_down.is_empty() && self.pedal_up.is_empty() {
            return bad("release", "a set with no noise at all writes `null`");
        }
        let mut last_midi: Option<u8> = None;
        for (i, r) in self.release.iter().enumerate() {
            if r.midi > 127 || last_midi.is_some_and(|m| r.midi <= m) {
                return bad(&format!("release[{i}].midi"), "must ascend within 0..=127");
            }
            last_midi = Some(r.midi);
            r.sample.validate(&format!("release[{i}].sample"), origin)?;
        }
        for (name, takes) in [
            ("pedal_down", &self.pedal_down),
            ("pedal_up", &self.pedal_up),
        ] {
            for (i, s) in takes.iter().enumerate() {
                s.validate(&format!("{name}[{i}]"), origin)?;
            }
        }
        Ok(())
    }
}

impl NoiseSample {
    fn validate(&self, at: &str, origin: &str) -> Result<(), String> {
        let bad =
            |field: &str, why: &str| Err(format!("{origin}: field `noises.{at}.{field}`: {why}"));
        if !is_plain_file_name(&self.file) {
            return bad("file", "must be a plain file name inside the set's folder");
        }
        if self.frames == 0 {
            return bad("frames", "is zero");
        }
        if !finite_positive(self.gain) {
            return bad("gain", "must be finite and positive");
        }
        Ok(())
    }
}

fn is_plain_file_name(file: &str) -> bool {
    let name = Path::new(file);
    name.components().count() == 1
        && name
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

impl Sample {
    fn validate(&self, at: &str, origin: &str, top: bool) -> Result<(), String> {
        let bad = |field: &str, why: &str| Err(format!("{origin}: field `{at}.{field}`: {why}"));
        if !is_plain_file_name(&self.file) {
            return bad("file", "must be a plain file name inside the set's folder");
        }
        if self.frames == 0 {
            return bad("frames", "is zero");
        }
        if !finite_positive(self.gain) {
            return bad("gain", "must be finite and positive");
        }
        if let Some(l) = self.loop_points {
            if l.start >= l.end || l.end > self.frames {
                return bad("loop", "must satisfy start < end <= frames");
            }
            if !(l.seam_mismatch.is_finite() && l.seam_mismatch >= 0.0) {
                return bad("loop.seam_mismatch", "must be finite and not negative");
            }
        }
        for (name, value, limit) in [
            (
                "tilt_to_next_db",
                self.tilt_to_next_db,
                crate::balance::SEARCH_DB as f32,
            ),
            ("coherence_to_next", self.coherence_to_next, 1.0),
        ] {
            match value {
                None if !top => return bad(name, "is null below the top layer"),
                Some(_) if top => return bad(name, "must be null on the top layer"),
                Some(v) if !(v.is_finite() && v.abs() <= limit) => {
                    return bad(name, &format!("must be finite, within +-{limit}"))
                }
                _ => {}
            }
        }
        let [r1, r2] = self.shelf_power;
        if !(r1.is_finite() && r1.abs() <= 1.0) {
            return bad("shelf_power", "r1 must be finite, within +-1");
        }
        if !(r2.is_finite() && (0.0..=1.0).contains(&r2)) {
            return bad("shelf_power", "r2 must be finite, within 0..=1");
        }
        if let Some(d) = self.decay {
            if !(d.a.is_finite() && (0.0..=1.0).contains(&d.a)) {
                return bad("decay.a", "must be within 0..=1");
            }
            if !finite_positive(d.tau1_secs) {
                return bad("decay.tau1_secs", "must be finite and positive");
            }
            if !finite_positive(d.tau2_secs) {
                return bad("decay.tau2_secs", "must be finite and positive");
            }
        }
        Ok(())
    }
}
