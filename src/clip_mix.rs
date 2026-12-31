//! What each clip on a Sample or Recording track plays, decided in one pure place.
//!
//! `resolve_clips` takes a track's clips in stacking order (later is on top, `Track::
//! sample_instances`) and returns, for each clip that has anything to play, its audible
//! span, its two fades with the automatic lengths filled in, its clip-edge declick and
//! the clips above it. The Tracks lane draws from the result and the engine will play
//! from it, so the two cannot disagree. No egui, no audio objects: tests drive it with
//! plain numbers.
//!
//! The rules (plan `20261027.ClipPlayerAndMissingPlugins`, A3 as corrected by R):
//! - The *audible span* is the placement cut short by the source: a clip padded past its
//!   sample plays (and covers) only the sample. A clip with no audible length is dropped.
//! - A silent clip (`SampleClipInstance::plays` false) is never resolved: not heard, covers nothing.
//! - Where clips overlap, the clip on top plays; a covered clip stays in the list.
//! - An auto fade is computed against the highest clip below whose audible span contains
//!   the edge (a clip the top clip covers completely is no such clip): the handover is
//!   the overlap of the two, at most `HANDOVER_SHARE` of the shorter clip, always with
//!   equal power (sin over cos at curve 0), also for a clip inside another.
//! - A manual fade keeps its length. Both are clamped here, at resolve time, so a tempo
//!   change never rewrites the stored value: each fade to the clip, the pair to the clip.
//! - Every edge also gets a `DECLICK_SECS` raised-cosine ramp (a project option), which
//!   is part of the clip's envelope `g`; the clip's gain is not.
//! - Position-only on the tempo map: a clip starts at the map's second of its start beat and its
//!   length, trim and fades are seconds at the tempo there (`clip_frames`, `TempoMap::drawn_len_beats`).
//! - Every fade is one `curve::clip_fade_gain` of its edge's curve (the user's, else 0: the
//!   drawn straight line, heard as a sine). A clip below plays `complement(g, r)` of every
//!   active clip above it, whatever the curve (Bram, 2026-12-21: the drawn line is the border
//!   between the two): the cosine to the sine for unrelated audio, equal gain as the two clips'
//!   correlation `r` nears 1 (Bram, 2026-12-22; `ResolvedClip::r_in` and `r_out`, one `r` per
//!   fade with the clip it fades over). Its weight is its own `g` times those.

use crate::tempo_map::{SongClock, TempoMap};
use crate::time::{beat_at_seconds, frame_at_seconds, seconds_at_beat};

/// The most of the shorter clip a handover takes (Bram, 2026-12-14: "One cap: 25 %
/// everywhere").
const HANDOVER_SHARE: f64 = 0.25;
/// The most a frame position or count may reach in the engine: 2^53, so every sum of a few
/// of them stays far inside i64. A project file is bounded to 1e6 beats long before this;
/// the clip player clamps to it again because it must not trust what it is handed.
pub(crate) const MAX_CLIP_FRAMES: i64 = 1 << 53;
/// The raised-cosine ramp every clip edge gets when "Declick clip edges" is on.
pub(crate) const DECLICK_SECS: f64 = 0.003;
/// The rate used when no audio device is open.
pub(crate) const FALLBACK_RATE: u32 = 44_100;
pub(crate) const MIN_GAIN_DB: f32 = -96.0;
pub(crate) const MAX_GAIN_DB: f32 = 24.0;
/// Two edges closer than this are the same edge (float noise from beats to seconds).
const EDGE_EPS_SECS: f64 = 1e-9;

/// One edge's fade: `manual_secs` `None` is an automatic length and `tension` `None` an
/// automatic curve (only `resolve_clips` produces either).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(crate) struct ClipFade {
    pub manual_secs: Option<f32>,
    /// The curve, `-1.0..=1.0` (`curve::clip_fade_shape`); `None` is 0, the straight line.
    pub tension: Option<f32>,
}

impl ClipFade {
    /// The fade with its curve inside `-1.0..=1.0`.
    pub(crate) fn with_valid_tension(mut self) -> Self {
        self.tension = self.tension.map(|k| k.clamp(-1.0, 1.0));
        self
    }
}

/// How a sample clip's playing length relates to its sample's: the ratio is always
/// played length / original length (a 100 BPM loop at song 120 is 100/120).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(crate) enum ClipStretch {
    #[default]
    Off,
    /// Follows the song tempo from the sample's own.
    ToTempo,
    /// A fixed ratio.
    Ratio(f32),
}

/// The settings of a placed clip that its sound is prepared again for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ClipEdits {
    pub swap_stereo: bool,
    pub remove_dc: bool,
    /// Within `TUNE_RANGE`.
    pub tune_cents: i32,
    /// The tune moves the pitch alone; off, the length follows it as on tape. Always on in a
    /// clip stretched to the song tempo.
    pub keep_length: bool,
    /// Each onset's attack stays unstretched.
    pub keep_onsets: bool,
}

impl Default for ClipEdits {
    fn default() -> Self {
        Self::PLAIN
    }
}

/// Tests: a clip only tuned.
#[cfg(test)]
pub(crate) fn tuned(tune_cents: i32, keep_length: bool, keep_onsets: bool) -> ClipEdits {
    ClipEdits {
        tune_cents,
        keep_length,
        keep_onsets,
        ..ClipEdits::PLAIN
    }
}

impl ClipEdits {
    /// The sample as it is.
    pub(crate) const PLAIN: Self = Self {
        swap_stereo: false,
        remove_dc: false,
        tune_cents: 0,
        keep_length: false,
        keep_onsets: true,
    };
    /// In cents: two octaves and a semitone's worth of fine tune either way.
    pub(crate) const TUNE_RANGE: std::ops::RangeInclusive<i32> = -2500..=2500;

    /// What the tune multiplies the played length by: 1 unless it works as on tape.
    pub(crate) fn tape_factor(&self) -> f64 {
        if self.keep_length {
            1.0
        } else {
            (f64::from(-self.tune_cents) / 1200.0).exp2()
        }
    }

    /// The stretch ratios with which the played one stays in `STRETCH_RATIO_RANGE` too.
    pub(crate) fn stretch_limits(&self) -> (f64, f64) {
        let (min, max) = (*STRETCH_RATIO_RANGE.start(), *STRETCH_RATIO_RANGE.end());
        let tape = self.tape_factor();
        (min.max(min / tape), max.min(max / tape))
    }

    /// Whether Keep onsets has an effect at `played_q`, the clip's quantised `played_ratio`: only
    /// where the clip is stretched, or tuned at its length.
    pub(crate) fn onsets_matter(&self, played_q: u32) -> bool {
        let stretched = played_q != ratio_q(self.tape_factor());
        stretched || (self.tune_cents != 0 && self.keep_length)
    }
}

/// The bounds of any stretch ratio: the stretch crate's, the one place they are written.
pub(crate) use stretch::RATIO_RANGE as STRETCH_RATIO_RANGE;
/// A ratio is quantised to this many steps per unit, once, where it is made
/// (`ClipStretch::ratio`): the cache key, the drawn end and the played end all use the
/// same value, and a grid-snapped end stays within a frame of its line. The widest ratio times
/// this fits `u32` with room to spare.
pub(crate) const RATIO_Q_ONE: u32 = 65_536;

impl ClipStretch {
    /// The ratio this stretch means at `song_bpm` for a sample of `sample_bpm`.
    pub(crate) fn ratio(&self, sample_bpm: Option<f32>, song_bpm: f32) -> f64 {
        let raw = match *self {
            Self::Off => 1.0,
            Self::ToTempo => match sample_bpm {
                Some(s) if s > 0.0 && song_bpm > 0.0 => f64::from(s) / f64::from(song_bpm),
                _ => 1.0,
            },
            Self::Ratio(r) => f64::from(r),
        };
        playable_ratio(raw)
    }
}

/// `raw` within `STRETCH_RATIO_RANGE` (1 when it is no number) and quantised.
pub(crate) fn playable_ratio(raw: f64) -> f64 {
    let ratio = if raw.is_finite() {
        raw.clamp(*STRETCH_RATIO_RANGE.start(), *STRETCH_RATIO_RANGE.end())
    } else {
        1.0
    };
    f64::from(ratio_q(ratio)) / f64::from(RATIO_Q_ONE)
}

/// `stretch` restretched for a song tempo change from `old_bpm` to `new_bpm` so the clip
/// keeps its length in beats (Bram, 2026-10-30): its ratio times `old / new`, quantised and
/// within `limits` (`ClipEdits::stretch_limits`). `None` for a clip that follows the song tempo
/// already (`ToTempo`), whose beats a tempo change never moves.
pub(crate) fn restretched_for_tempo(
    stretch: ClipStretch,
    limits: (f64, f64),
    old_bpm: f32,
    new_bpm: f32,
) -> Option<ClipStretch> {
    if matches!(stretch, ClipStretch::ToTempo) || old_bpm <= 0.0 || new_bpm <= 0.0 {
        return None;
    }
    let ratio = stretch.ratio(None, old_bpm) * f64::from(old_bpm) / f64::from(new_bpm);
    let ratio = ratio.clamp(limits.0, limits.1);
    Some(ClipStretch::Ratio(
        (f64::from(ratio_q(ratio)) / f64::from(RATIO_Q_ONE)) as f32,
    ))
}

/// The one length rule: the seconds of source a clip of a sample covers once stretched by
/// `ratio` (a quantised ratio). With the sample's decoded `(rate, original frames)` known
/// it is `round(frames x ratio_q / RATIO_Q_ONE) / rate`, the frame count the stretch
/// renders give; until a reply carries it, the header's `natural_secs x ratio`.
pub(crate) fn stretched_source_secs(
    natural_secs: f32,
    original: Option<(u32, usize)>,
    ratio: f64,
) -> f64 {
    match original {
        Some((rate, frames)) if rate > 0 && frames > 0 => {
            let q = f64::from(ratio_q(ratio));
            (frames as f64 * q / f64::from(RATIO_Q_ONE)).round() / f64::from(rate)
        }
        _ => f64::from(natural_secs) * ratio,
    }
}

/// A ratio as the render cache keys it.
pub(crate) fn ratio_q(ratio: f64) -> u32 {
    (ratio * f64::from(RATIO_Q_ONE)).round().max(1.0) as u32
}

/// Seconds as beats at `tempo_bpm`, in `f32` like the library's lengths.
pub(crate) fn beats_of_secs(secs: f64, tempo_bpm: f32) -> f32 {
    beat_at_seconds(secs, f64::from(tempo_bpm)) as f32
}

/// Linear factor of a clip gain; the bottom of the range is exact silence.
pub(crate) fn gain_linear(db: f32) -> f32 {
    if db <= MIN_GAIN_DB {
        0.0
    } else {
        decibel::db_to_gain(db.min(MAX_GAIN_DB))
    }
}

/// One clip as the resolver reads it, in beats and seconds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClipInput {
    pub id: u64,
    pub start_beat: f64,
    /// The placement's length (not yet cut by the source).
    pub length_beats: f64,
    pub trim_beats: f64,
    /// The whole source, from its start (decoded length, or the natural one before the
    /// decode lands).
    pub source_secs: f64,
    pub fade_in: ClipFade,
    pub fade_out: ClipFade,
    pub gain_db: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MixSettings<'a> {
    /// The song's tempo map. A clip starts at the map's second of its start beat; its length,
    /// trim and fades are fixed in seconds at the tempo of that beat (REAPER's "Beats
    /// (position only)").
    pub map: &'a TempoMap,
    pub rate: u32,
    /// The project's "Declick clip edges".
    pub declick: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ResolvedClip {
    pub id: u64,
    /// The placement's start beat as given, and the audible length in beats at the tempo of
    /// that beat (the length that tempo fixes in seconds): with a map they give the frames
    /// (`clip_frames`), here and on the audio thread alike.
    pub anchor_beat: f64,
    pub span_beats: f64,
    /// Position in the input slice (stacking order, dropped clips leave gaps).
    pub input_index: usize,
    // Beats, for the UI.
    pub start_beat: f64,
    pub end_beat: f64,
    pub fade_in_beats: f64,
    pub fade_out_beats: f64,
    // Frames, for the engine.
    pub start_frame: i64,
    pub len_frames: i64,
    pub source_offset_frames: i64,
    pub fade_in_frames: i64,
    pub fade_out_frames: i64,
    /// Length of each edge's declick ramp; 0 with the option off.
    pub declick_frames: i64,
    pub fade_in_secs: f32,
    pub fade_out_secs: f32,
    /// Each fade's curve (`curve::clip_fade_shape`): the user's, else 0.
    pub fade_in_tension: f32,
    pub fade_out_tension: f32,
    /// Linear clip gain (kept out of the envelope and of the complements).
    pub gain: f32,
    /// `correlation` (`0..=1`, steps of 1/64) with the clip each fade crosses; 0 until measured.
    pub r_in: f32,
    pub r_out: f32,
    /// Indices into the resolved list of the clips above this one that overlap it.
    pub above: Vec<usize>,
    /// Whether one of those covers it whole (`covers`).
    pub covered: bool,
}

struct Span {
    input: usize,
    s: f64,
    e: f64,
    /// The audible length in beats at `bpm_at(start)`: the placement's own unless the source
    /// ends first.
    span_beats: f64,
}

fn covers(top: &Span, below: &Span) -> bool {
    top.s <= below.s + EDGE_EPS_SECS && top.e >= below.e - EDGE_EPS_SECS
}

/// The auto length of `top`'s left edge, against the highest clip below that contains it.
fn left_edge(spans: &[Span], k: usize) -> Option<f64> {
    let top = &spans[k];
    let below = spans[..k]
        .iter()
        .rev()
        .find(|a| !covers(top, a) && a.s <= top.s + EDGE_EPS_SECS && top.s < a.e - EDGE_EPS_SECS)?;
    let overlap = top.e.min(below.e) - top.s;
    Some(handover(overlap, top, below))
}

/// A handover's length: the overlap, at most `HANDOVER_SHARE` of the shorter clip.
fn handover(overlap: f64, top: &Span, below: &Span) -> f64 {
    let shorter = (top.e - top.s).min(below.e - below.s);
    overlap.min(HANDOVER_SHARE * shorter)
}

fn right_edge(spans: &[Span], k: usize) -> Option<f64> {
    let top = &spans[k];
    let below = spans[..k]
        .iter()
        .rev()
        .find(|a| !covers(top, a) && a.s + EDGE_EPS_SECS < top.e && top.e <= a.e + EDGE_EPS_SECS)?;
    let overlap = top.e - top.s.max(below.s);
    Some(handover(overlap, top, below))
}

/// Clamps a pair of fade lengths (seconds) to a clip `len` long: each to the clip, then the
/// pair to the clip. An auto fade gives way to a manual one; two of a kind shrink together.
fn clamp_pair(fin: f64, fout: f64, in_auto: bool, out_auto: bool, len: f64) -> (f64, f64) {
    let (fin, fout) = (fin.clamp(0.0, len), fout.clamp(0.0, len));
    if fin + fout <= len {
        return (fin, fout);
    }
    match (in_auto, out_auto) {
        (true, false) => (len - fout, fout),
        (false, true) => (fin, len - fin),
        _ => {
            let scale = len / (fin + fout);
            (fin * scale, fout * scale)
        }
    }
}

/// A clip's start frame and length in frames: it starts at the map's frame of `anchor_beat`
/// and lasts `span_beats` beats at the tempo there, in seconds, whatever the tempo does after
/// (position-only). The one rule the Tracks lane resolves with and the audio thread applies to
/// a schedule resolved by another map; both edges are rounded positions and bounded like
/// every frame the engine takes in.
pub(crate) fn clip_frames(clock: &SongClock, anchor_beat: f64, span_beats: f64) -> (i64, i64) {
    let rate = clock.sample_rate();
    let start_secs = clock.seconds_at(anchor_beat);
    let span_secs = seconds_at_beat(span_beats, clock.bpm_at(anchor_beat));
    let edge = |secs: f64| frame_at_seconds(secs, rate).clamp(-MAX_CLIP_FRAMES, MAX_CLIP_FRAMES);
    let start = edge(start_secs);
    (start, edge(start_secs + span_secs) - start)
}

/// Resolves a track's clips (stacking order, top last). See the module doc.
pub(crate) fn resolve_clips(inputs: &[ClipInput], mix: &MixSettings) -> Vec<ResolvedClip> {
    if !mix.map.start_bpm.is_finite() || mix.map.start_bpm <= 0.0 || mix.rate == 0 {
        return Vec::new();
    }
    let map = mix.map;
    let rate = f64::from(mix.rate);
    let clock = SongClock::new(map, rate);

    let mut spans = Vec::new();
    for (i, c) in inputs.iter().enumerate() {
        // Length and trim are beats at the tempo of the clip's start, fixed in seconds.
        let local_bpm = clock.bpm_at(c.start_beat);
        let s = clock.seconds_at(c.start_beat);
        let trim = seconds_at_beat(c.trim_beats, local_bpm);
        let placed_secs = seconds_at_beat(c.length_beats, local_bpm);
        let audible = placed_secs.min(c.source_secs - trim);
        let span_beats = if audible < placed_secs {
            beat_at_seconds(audible, local_bpm)
        } else {
            c.length_beats
        };
        // Not finite, or under one frame: nothing to play.
        if !s.is_finite() || !trim.is_finite() || !audible.is_finite() {
            continue;
        }
        if frame_at_seconds(s + audible, rate) - frame_at_seconds(s, rate) < 1 {
            continue;
        }
        spans.push(Span {
            input: i,
            s,
            e: s + audible,
            span_beats,
        });
    }

    let mut out: Vec<ResolvedClip> = Vec::with_capacity(spans.len());
    for k in 0..spans.len() {
        let c = &inputs[spans[k].input];
        let (s, e) = (spans[k].s, spans[k].e);
        let len_secs = e - s;
        let (start_frame, len_frames) = clip_frames(&clock, c.start_beat, spans[k].span_beats);

        let auto_in = left_edge(&spans, k);
        let auto_out = right_edge(&spans, k);
        let in_auto = c.fade_in.manual_secs.is_none();
        let out_auto = c.fade_out.manual_secs.is_none();
        let want_in = c
            .fade_in
            .manual_secs
            .map_or(auto_in.unwrap_or(0.0), f64::from);
        let want_out = c
            .fade_out
            .manual_secs
            .map_or(auto_out.unwrap_or(0.0), f64::from);
        let (fin, fout) = clamp_pair(want_in, want_out, in_auto, out_auto, len_secs);

        let fin_frames = frame_at_seconds(fin, rate).min(len_frames);
        let fout_frames = frame_at_seconds(fout, rate).min(len_frames - fin_frames);
        let declick_frames = if mix.declick {
            frame_at_seconds(DECLICK_SECS, rate).min(len_frames / 2)
        } else {
            0
        };
        out.push(ResolvedClip {
            id: c.id,
            anchor_beat: c.start_beat,
            span_beats: spans[k].span_beats,
            input_index: spans[k].input,
            start_beat: map.beat_at(s),
            end_beat: map.beat_at(e),
            fade_in_beats: map.beats_spanned(s, fin),
            fade_out_beats: map.beats_spanned(e - fout, fout),
            start_frame,
            len_frames,
            source_offset_frames: frame_at_seconds(
                seconds_at_beat(c.trim_beats, clock.bpm_at(c.start_beat)),
                rate,
            )
            .max(0),
            fade_in_frames: fin_frames,
            fade_out_frames: fout_frames,
            declick_frames,
            fade_in_secs: fin as f32,
            fade_out_secs: fout as f32,
            fade_in_tension: c.fade_in.tension.unwrap_or(0.0),
            fade_out_tension: c.fade_out.tension.unwrap_or(0.0),
            gain: gain_linear(c.gain_db),
            r_in: 0.0,
            r_out: 0.0,
            above: Vec::new(),
            covered: spans[k + 1..].iter().any(|top| covers(top, &spans[k])),
        });
    }

    // What lies above each clip: every later span that overlaps it.
    for (i, me) in spans.iter().enumerate() {
        for (j, other) in spans.iter().enumerate().skip(i + 1) {
            if other.s < me.e - EDGE_EPS_SECS && other.e > me.s + EDGE_EPS_SECS {
                out[i].above.push(j);
            }
        }
    }
    out
}

/// Two placement boxes overlap only by more than this (`SlimphonicApp::split_at`'s tolerance).
pub(crate) const ROW_EPS: f64 = 1e-4;
/// Two clips sharing this much of the longer one are takes of one spot.
const STACKED_SHARE: f64 = 0.9;

/// What a track shows of its layers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Layers {
    /// No two clips overlap: nothing to show.
    None,
    /// Clips overlap in an ordinary way: the rows can be unfolded, folded there is nothing.
    Offered,
    /// Something would be out of sight: folded, a thin line per layer row.
    Shown,
}

/// The layer view of a track with placement boxes `(start, end, ..)`, in stacking order. Shown
/// only where something would otherwise be out of sight: a clip is `silent`, one lies wholly
/// under later ones (one, or several end to end), three are at one point (touching does not
/// count), two start together, or two share `STACKED_SHARE` of the longer one (the longer, so
/// that a short clip on a long one stays an ordinary crossfade). Offered for any other overlap.
pub(crate) fn layers(clips: &[(f64, f64, u64, usize)], silent: bool) -> Layers {
    let stacked = |at: f64| {
        let here = |c: &&(f64, f64, u64, usize)| c.0 - ROW_EPS < at && at < c.1 - ROW_EPS;
        clips.iter().filter(here).count()
    };
    // Walks from the start of clip `i` over the later clips that carry on from there.
    let hidden = |i: usize| {
        let (start, end, ..) = clips[i];
        let mut at = start;
        while let Some(over) = clips[i + 1..]
            .iter()
            .find(|o| o.0 <= at + ROW_EPS && o.1 > at + ROW_EPS)
        {
            at = over.1;
        }
        at > start && end <= at + ROW_EPS
    };
    let alike = |i: usize| {
        let (start, end, ..) = clips[i];
        clips[i + 1..].iter().any(|o| {
            let shared = end.min(o.1) - start.max(o.0);
            let longer = (end - start).max(o.1 - o.0);
            (o.0 - start).abs() <= ROW_EPS || shared >= STACKED_SHARE * longer - ROW_EPS
        })
    };
    let overlaps = |i: usize| {
        let (start, end, ..) = clips[i];
        clips[i + 1..]
            .iter()
            .any(|o| end.min(o.1) - start.max(o.0) > ROW_EPS)
    };
    let out_of_sight = |i: usize| stacked(clips[i].0) >= 3 || hidden(i) || alike(i);
    if silent || (0..clips.len()).any(out_of_sight) {
        Layers::Shown
    } else if (0..clips.len()).any(overlaps) {
        Layers::Offered
    } else {
        Layers::None
    }
}

/// The layer row of each placement box `(start, end, id, sample)` as `(id, row)`, in the order
/// given. `sample` is the rank of the box's sample in name order (one rank per sample). Chops of
/// one sample are packed by start beat (ties by id) into sub-rows; then, in sample order, each
/// sub-row takes the first row holding no box it overlaps. So a box's row follows its sample,
/// not its start: samples that never overlap share a row, and a sample takes a second row only
/// while its own chops overlap.
pub(crate) fn layer_rows(clips: &[(f64, f64, u64, usize)]) -> Vec<(u64, usize)> {
    let mut order: Vec<usize> = (0..clips.len()).collect();
    order.sort_by(|&a, &b| {
        (clips[a].3.cmp(&clips[b].3))
            .then(clips[a].0.total_cmp(&clips[b].0))
            .then(clips[a].2.cmp(&clips[b].2))
    });
    let mut units: Vec<Vec<usize>> = Vec::new();
    // Accepted (Bram, 2026-12-19): a sample's own overlapping chops are packed by start, so
    // while they overlap a drag past another chop's start or a cut can move them, and samples
    // that overlap them, between rows.
    // The latest end of each sub-row of the current sample: boxes come in start order.
    let (mut ends, mut first, mut sample) = (Vec::<f64>::new(), 0, None);
    for i in order {
        let (start, end, _, rank) = clips[i];
        if sample != Some(rank) {
            (ends, first, sample) = (Vec::new(), units.len(), Some(rank));
        }
        let sub = ends.iter().position(|&e| e.min(end) - start <= ROW_EPS);
        let sub = sub.unwrap_or_else(|| {
            ends.push(f64::MIN);
            units.push(Vec::new());
            ends.len() - 1
        });
        ends[sub] = ends[sub].max(end);
        units[first + sub].push(i);
    }
    let overlap =
        |a: usize, b: usize| clips[a].1.min(clips[b].1) - clips[a].0.max(clips[b].0) > ROW_EPS;
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut out: Vec<(u64, usize)> = clips.iter().map(|c| (c.2, 0)).collect();
    for unit in units {
        let free = |row: &Vec<usize>| row.iter().all(|&a| unit.iter().all(|&b| !overlap(a, b)));
        let row = rows.iter().position(free).unwrap_or_else(|| {
            rows.push(Vec::new());
            rows.len() - 1
        });
        for &i in &unit {
            out[i].1 = row;
        }
        rows[row].extend(unit);
    }
    out
}

impl ResolvedClip {
    /// The clip's own envelope `g` (fades times declick, no gain) `frame` frames into a
    /// clip `len_frames` long; 0 outside it. The engine passes the length at the block's
    /// tempo, which a tempo change moves away from `self.len_frames` until the republish.
    pub(crate) fn envelope_in(&self, frame: i64, len_frames: i64) -> f32 {
        if frame < 0 || frame >= len_frames {
            return 0.0;
        }
        let from_end = len_frames - frame;
        let mut g = 1.0;
        if frame < self.fade_in_frames {
            g *= curve::clip_fade_gain(
                frame as f32 / self.fade_in_frames as f32,
                self.fade_in_tension,
            );
        }
        if from_end < self.fade_out_frames {
            g *= curve::clip_fade_gain(
                from_end as f32 / self.fade_out_frames as f32,
                self.fade_out_tension,
            );
        }
        let ramp = |n: i64| {
            0.5 - 0.5 * (std::f32::consts::PI * n as f32 / self.declick_frames as f32).cos()
        };
        if frame < self.declick_frames {
            g *= ramp(frame);
        }
        if from_end < self.declick_frames {
            g *= ramp(from_end);
        }
        g
    }

    /// `complement(g, r)` with the `r` of the fade `frame` is in.
    pub(crate) fn complement_in(&self, g: f32, frame: i64) -> f32 {
        complement(
            g,
            [self.r_out, self.r_in][usize::from(frame < self.fade_in_frames)],
        )
    }

    #[cfg(test)]
    pub(crate) fn envelope_at(&self, frame: i64) -> f32 {
        self.envelope_in(frame, self.len_frames)
    }
}

/// How much of the clip below a clip whose envelope is `g` leaves, for audio of correlation
/// `r`: the sum keeps its power, `g^2 + b^2 + 2 r g b = 1`. At 0 the cosine to the sine, so two
/// unrelated sounds keep a steady level; at 1 `1 - g`, so two copies of one sound do not bump.
pub(crate) fn complement(g: f32, r: f32) -> f32 {
    (-r * g + (1.0 - g * g * (1.0 - r * r)).max(0.0).sqrt()).max(0.0)
}

/// The zero-lag correlation of two signals (as many samples as the shorter), clamped to
/// `0..=1` (opposite polarity counts as unrelated); `None` when either is silent.
pub(crate) fn correlation(
    a: impl IntoIterator<Item = f32>,
    b: impl IntoIterator<Item = f32>,
) -> Option<f32> {
    let (mut ab, mut aa, mut bb) = (0.0f64, 0.0f64, 0.0f64);
    for (x, y) in a.into_iter().zip(b) {
        let (x, y) = (f64::from(x), f64::from(y));
        (ab, aa, bb) = (ab + x * y, aa + x * x, bb + y * y);
    }
    let norm = (aa * bb).sqrt();
    (norm > 0.0).then(|| (ab / norm).clamp(0.0, 1.0) as f32)
}

/// What each clip contributes (envelope times the complements above, gain excluded) at
/// song frame `frame`: the reference the engine's run-splitting walk is tested against.
/// Aligned with `clips`.
#[cfg(test)]
pub(crate) fn weights_at(clips: &[ResolvedClip], frame: i64) -> Vec<f32> {
    let mut weights = vec![0.0; clips.len()];
    let mut remaining = 1.0f32;
    for (i, clip) in clips.iter().enumerate().rev() {
        if remaining <= 0.0 {
            break;
        }
        let at = frame - clip.start_frame;
        if at < 0 || at >= clip.len_frames {
            continue;
        }
        let g = clip.envelope_at(at);
        weights[i] = g * remaining;
        remaining *= clip.complement_in(g, at);
    }
    weights
}

/// Resolves a Sample or Recording track's instances against the library, every source as
/// long as the library says (the UI's view).
pub(crate) fn resolve_track(
    instances: &[crate::SampleClipInstance],
    library: &[crate::SampleLibraryClip],
    map: &TempoMap,
    rate: u32,
    declick: bool,
) -> Vec<ResolvedClip> {
    resolve_track_with(instances, library, map, rate, declick, |clip, ratio| {
        Some(clip.source_secs(ratio))
    })
}

/// `resolve_track` with the source lengths from `source_secs(sample, ratio)`: normally
/// `SampleLibraryClip::source_secs`, `None` for a file that cannot be read, whose clips
/// then play and cover nothing. Trim and placement stay in the stretched timeline. A
/// placement whose sample is not in the library (a waiting stub) is left out: it neither plays
/// nor covers, and so is a silent clip (`plays` false); `input_index` still counts `instances`.
pub(crate) fn resolve_track_with(
    instances: &[crate::SampleClipInstance],
    library: &[crate::SampleLibraryClip],
    map: &TempoMap,
    rate: u32,
    declick: bool,
    source_secs: impl Fn(&crate::SampleLibraryClip, f64) -> Option<f64>,
) -> Vec<ResolvedClip> {
    let there = |inst: &crate::SampleClipInstance| {
        inst.plays && library.iter().any(|c| c.id == inst.sample_id)
    };
    let kept: Vec<usize> = (0..instances.len())
        .filter(|&k| there(&instances[k]))
        .collect();
    let inputs: Vec<ClipInput> = kept
        .iter()
        .map(|&k| {
            let inst = &instances[k];
            let lib = library.iter().find(|c| c.id == inst.sample_id);
            // A `ToTempo` clip stretches by the tempo at its start, and its lengths are beats
            // at that tempo (`TempoMap::drawn_len_beats`).
            let local_bpm = map.bpm_at(f64::from(inst.placement.start_beat)) as f32;
            let ratio = lib.map_or(1.0, |c| inst.played_ratio(c.tempo_bpm, map));
            let secs = lib.and_then(|c| source_secs(c, ratio));
            // As `SampleLibraryClip::natural_length_beats` does, in `f32`.
            let natural_beats = secs.map_or(0.0, |s| beats_of_secs(s, local_bpm));
            ClipInput {
                id: inst.id,
                start_beat: f64::from(inst.placement.start_beat),
                length_beats: f64::from(inst.placement.effective_length(natural_beats)),
                trim_beats: f64::from(inst.placement.trim_start),
                source_secs: secs.unwrap_or(0.0),
                fade_in: inst.fade_in,
                fade_out: inst.fade_out,
                gain_db: inst.gain_db,
            }
        })
        .collect();
    let mut resolved = resolve_clips(&inputs, &MixSettings { map, rate, declick });
    for clip in &mut resolved {
        clip.input_index = kept[clip.input_index];
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// 60 bpm: a beat is a second.
    fn mix(declick: bool) -> MixSettings<'static> {
        static MAP_60: TempoMap = TempoMap::flat(60.0);
        MixSettings {
            map: &MAP_60,
            rate: RATE,
            declick,
        }
    }

    fn clip(id: u64, start: f64, len: f64) -> ClipInput {
        ClipInput {
            id,
            start_beat: start,
            length_beats: len,
            trim_beats: 0.0,
            source_secs: 100.0,
            fade_in: ClipFade::default(),
            fade_out: ClipFade::default(),
            gain_db: 0.0,
        }
    }

    fn manual(secs: f32) -> ClipFade {
        ClipFade {
            manual_secs: Some(secs),
            ..ClipFade::default()
        }
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn frame(secs: f64) -> i64 {
        (secs * f64::from(RATE)).round() as i64
    }

    #[test]
    fn a_handover_is_the_overlap_or_a_quarter_of_the_shorter_clip() {
        // (lower (start, len), top (start, len), the top's fade-in and fade-out seconds; 0 =
        // no clip below at that edge)
        let rows = [
            ((0.0, 4.0), (3.5, 4.0), 0.5, 0.0), // partial overlap at the start
            ((3.0, 4.0), (0.0, 3.5), 0.0, 0.5), // partial overlap at the end
            ((0.0, 10.0), (4.0, 2.0), 0.5, 0.5), // inside another: a quarter at each edge
            ((0.0, 80.0), (10.0, 1.0), 0.25, 0.25), // a short clip over a long one
            ((0.0, 8.0), (2.0, 10.0), 2.0, 0.0), // a long overlap, capped at a quarter
        ];
        for (lower, top, fade_in, fade_out) in rows {
            let r = resolve_clips(
                &[clip(1, lower.0, lower.1), clip(2, top.0, top.1)],
                &mix(false),
            );
            let (end, mid) = (top.0 + top.1, top.0 + top.1 / 2.0);
            for (secs, from, to) in [
                (r[1].fade_in_secs, top.0, top.0 + fade_in),
                (r[1].fade_out_secs, end - fade_out, end),
            ] {
                for i in 0..4 * u8::from(secs > 0.0) {
                    let w = weights_at(&r, frame(from + (to - from) * f64::from(i) / 4.0 + 0.001));
                    assert!(
                        near(w[0] * w[0] + w[1] * w[1], 1.0),
                        "power {lower:?} {top:?}"
                    );
                }
            }
            assert!(near(r[1].fade_in_secs, fade_in as f32), "{lower:?} {top:?}");
            assert!(
                near(r[1].fade_out_secs, fade_out as f32),
                "{lower:?} {top:?}"
            );
            assert_eq!((r[1].fade_in_tension, r[1].fade_out_tension), (0.0, 0.0));
            assert!(near(weights_at(&r, frame(mid))[1], 1.0));
            if lower.0 + lower.1 > end + 0.5 {
                assert!(near(weights_at(&r, frame(end + 0.5))[0], 1.0));
            }
        }
    }

    /// Whatever the top clip's curve, the clip below keeps the complement of its level: the
    /// two weights' squares sum to 1 across the handover, and the top plays the curve's gain.
    #[test]
    fn the_clip_below_keeps_the_complement_of_the_top_clips_level_at_every_curve() {
        for k in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            let mut top = clip(2, 3.0, 4.0);
            top.fade_in = ClipFade {
                manual_secs: None,
                tension: Some(k),
            };
            let r = resolve_clips(&[clip(1, 0.0, 4.0), top], &mix(false));
            assert_eq!(r[1].fade_in_tension, k);
            for secs in [3.1, 3.25, 3.5, 3.75, 3.9] {
                let w = weights_at(&r, frame(secs));
                let want = curve::clip_fade_gain((secs - 3.0) as f32, k);
                assert!((w[1] - want).abs() < 1e-3, "top at {secs}, curve {k}");
                assert!(
                    near(w[0] * w[0] + w[1] * w[1], 1.0),
                    "power at {secs}, curve {k}"
                );
            }
        }
    }

    #[test]
    fn the_complement_runs_from_equal_power_to_equal_gain_as_the_correlation_rises() {
        for g in [0.0f32, 0.1, 0.3, 0.5, 0.7, 0.9, 1.0] {
            assert_eq!(complement(g, 0.0), (1.0 - g * g).max(0.0).sqrt());
            assert!(near(complement(g, 1.0), 1.0 - g));
            let b = complement(g, 0.5);
            assert!(near(g * g + b * b + 2.0 * 0.5 * g * b, 1.0), "g {g}");
        }
    }

    #[test]
    fn the_correlation_is_one_for_copies_and_zero_for_strangers_and_opposites() {
        let sine = |w: f32| (0..9000).map(move |i| (i as f32 * w).sin());
        assert!(near(correlation(sine(0.1), sine(0.1)).unwrap(), 1.0));
        assert!(correlation(sine(0.1), sine(0.37)).unwrap() < 0.05);
        assert_eq!(correlation(sine(0.1), sine(0.1).map(|x| -x)), Some(0.0));
        assert_eq!(correlation(sine(0.1), [0.0; 9]), None, "silent");
    }

    #[test]
    fn a_crossfade_of_correlated_clips_is_flat_and_of_unrelated_ones_keeps_its_power() {
        let mut r = resolve_clips(&[clip(1, 0.0, 4.0), clip(2, 3.0, 4.0)], &mix(false));
        for (corr, flat) in [(1.0, true), (0.0, false)] {
            r[1].r_in = corr;
            for secs in [3.1, 3.5, 3.9] {
                let w = weights_at(&r, frame(secs));
                let (sum, power) = (w[0] + w[1], w[0] * w[0] + w[1] * w[1]);
                assert!(flat && near(sum, 1.0) || !flat && near(power, 1.0));
            }
        }
    }

    #[test]
    fn a_fully_covered_clip_is_silent_and_still_listed() {
        let r = resolve_clips(&[clip(1, 2.0, 2.0), clip(2, 0.0, 8.0)], &mix(false));
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].above.len(), 1);
        for secs in [2.0, 3.0, 3.99] {
            assert_eq!(weights_at(&r, frame(secs))[0], 0.0);
        }
    }

    #[test]
    fn identical_placements_put_the_later_clip_on_top() {
        let r = resolve_clips(&[clip(1, 1.0, 3.0), clip(2, 1.0, 3.0)], &mix(false));
        assert_eq!((r[1].fade_in_secs, r[1].fade_out_secs), (0.0, 0.0));
        let w = weights_at(&r, frame(2.0));
        assert_eq!((w[0], w[1]), (0.0, 1.0));
    }

    #[test]
    fn a_three_deep_stack_multiplies_the_complements() {
        // C (top) runs past B and B lies inside A; the manual lengths only make the numbers easy.
        let mut c = clip(3, 2.0, 7.0);
        c.fade_in = manual(1.0);
        let mut b = clip(2, 1.0, 6.0);
        b.fade_in = manual(2.0);
        let r = resolve_clips(&[clip(1, 0.0, 12.0), b, c], &mix(false));
        let w = weights_at(&r, frame(2.5));
        let gb = r[1].envelope_at(frame(2.5) - r[1].start_frame);
        let gc = r[2].envelope_at(frame(2.5) - r[2].start_frame);
        // Both automatic curves are the sine: C half way (sin 45 degrees), B three quarters.
        assert!(
            near(gc, std::f32::consts::FRAC_1_SQRT_2)
                && near(gb, (0.75 * std::f32::consts::FRAC_PI_2).sin())
        );
        assert!(near(w[2], gc));
        assert!(near(w[1], gb * (1.0 - gc * gc).sqrt()));
        assert!(near(w[0], (1.0 - gb * gb).sqrt() * (1.0 - gc * gc).sqrt()));
    }

    #[test]
    fn a_manual_fade_keeps_its_length_and_auto_recomputes() {
        let mut top = clip(2, 3.0, 4.0);
        top.fade_in = manual(0.25);
        let r = resolve_clips(&[clip(1, 0.0, 4.0), top], &mix(false));
        assert!(near(r[1].fade_in_secs, 0.25));
        // Reset to auto: the overlap length again; and none once nothing lies below.
        top.fade_in = ClipFade::default();
        let r = resolve_clips(&[clip(1, 0.0, 4.0), top], &mix(false));
        assert!(near(r[1].fade_in_secs, 1.0));
        top.start_beat = 9.0;
        let r = resolve_clips(&[clip(1, 0.0, 4.0), top], &mix(false));
        assert_eq!(r[1].fade_in_secs, 0.0);
    }

    #[test]
    fn fades_are_clamped_to_the_clip_at_resolve_time_even_after_a_tempo_change() {
        let mut c = clip(1, 0.0, 1.0);
        c.fade_in = manual(0.4);
        c.fade_out = manual(0.4);
        let at = |tempo_bpm: f64| {
            let map = TempoMap::flat(tempo_bpm);
            resolve_clips(
                &[c],
                &MixSettings {
                    map: &map,
                    ..mix(false)
                },
            )
        };
        let slow = at(60.0);
        assert!(near(slow[0].fade_in_secs, 0.4) && near(slow[0].fade_out_secs, 0.4));
        // 240 bpm: the clip is 0.25 s; the pair shrinks together, the stored fades stay.
        let fast = at(240.0);
        assert!(near(fast[0].fade_in_secs, 0.125) && near(fast[0].fade_out_secs, 0.125));
        assert_eq!(c.fade_in.manual_secs, Some(0.4));
        // One fade alone is clamped to the clip.
        let mut d = clip(1, 0.0, 1.0);
        d.fade_in = manual(5.0);
        let r = resolve_clips(&[d], &mix(false));
        assert!(near(r[0].fade_in_secs, 1.0) && near(r[0].fade_out_secs, 0.0));
        // A manual fade outranks an auto one in the same clip.
        let mut top = clip(2, 3.0, 4.0);
        top.fade_out = manual(3.5);
        let r = resolve_clips(&[clip(1, 0.0, 4.0), top], &mix(false));
        assert!(near(r[1].fade_out_secs, 3.5) && near(r[1].fade_in_secs, 0.5));
    }

    #[test]
    fn a_clip_padded_past_its_sample_does_not_mute_the_clip_below() {
        let mut top = clip(2, 2.0, 6.0);
        top.source_secs = 2.0;
        let r = resolve_clips(&[clip(1, 0.0, 8.0), top], &mix(false));
        assert!(near(r[1].end_beat as f32, 4.0));
        assert_eq!(weights_at(&r, frame(5.0))[0], 1.0);
        assert_eq!(weights_at(&r, frame(3.0))[0], 0.0);
        // The trim eats into the source: 3 s of source, 1 s trimmed, 2 s audible.
        let mut trimmed = clip(3, 0.0, 6.0);
        trimmed.source_secs = 3.0;
        trimmed.trim_beats = 1.0;
        let r = resolve_clips(&[trimmed], &mix(false));
        assert!(near(r[0].end_beat as f32, 2.0));
        assert_eq!(r[0].source_offset_frames, frame(1.0));
    }

    #[test]
    fn a_clip_with_no_audible_length_is_dropped() {
        let mut empty = clip(2, 0.0, 4.0);
        empty.source_secs = 0.0;
        let mut trimmed_out = clip(3, 0.0, 4.0);
        trimmed_out.trim_beats = 5.0;
        trimmed_out.source_secs = 5.0;
        let mut nan = clip(4, 0.0, f64::NAN);
        nan.start_beat = f64::NAN;
        let r = resolve_clips(&[empty, trimmed_out, nan, clip(1, 0.0, 1.0)], &mix(true));
        assert_eq!(r.iter().map(|c| c.id).collect::<Vec<_>>(), vec![1]);
        assert_eq!(r[0].input_index, 3);
        let silent = TempoMap::flat(0.0);
        assert!(resolve_clips(
            &[clip(1, 0.0, 1.0)],
            &MixSettings {
                map: &silent,
                ..mix(true)
            }
        )
        .is_empty());
    }

    #[test]
    fn declick_ramps_three_milliseconds_at_each_edge_and_off_means_none() {
        let on = resolve_clips(&[clip(1, 0.0, 1.0)], &mix(true));
        let off = resolve_clips(&[clip(1, 0.0, 1.0)], &mix(false));
        assert_eq!(on[0].declick_frames, 144);
        assert_eq!(off[0].declick_frames, 0);
        assert_eq!(on[0].envelope_at(0), 0.0);
        assert!(on[0].envelope_at(72) > 0.4 && on[0].envelope_at(72) < 0.6);
        assert_eq!(on[0].envelope_at(144), 1.0);
        assert!(on[0].envelope_at(on[0].len_frames - 1) < 0.01);
        assert_eq!(off[0].envelope_at(0), 1.0);
        assert_eq!(off[0].envelope_at(off[0].len_frames - 1), 1.0);
        assert_eq!(off[0].envelope_at(off[0].len_frames), 0.0);
        // A tiny clip: the ramps meet in the middle rather than overlap.
        let tiny = resolve_clips(&[clip(1, 0.0, 0.004)], &mix(true));
        assert_eq!(tiny[0].declick_frames, tiny[0].len_frames / 2);
    }

    #[test]
    fn the_clip_below_has_no_step_at_a_zero_length_top_edge() {
        let top = clip(2, 4.0, 2.0);
        // Nothing to crossfade against below: the edge is a bare declick on the top clip.
        let both = [clip(1, 0.0, 10.0), top];
        let r = resolve_clips(&both, &mix(true));
        // Cover the lower clip's side: a top clip without its handover fades (manual 0).
        let mut sharp = top;
        sharp.fade_in = manual(0.0);
        sharp.fade_out = manual(0.0);
        let r0 = resolve_clips(&[both[0], sharp], &mix(true));
        assert_eq!(r0[1].fade_in_frames, 0);
        let start = frame(4.0);
        let mut worst = 0.0f32;
        let mut last = weights_at(&r0, start - 5)[0];
        for f in start - 4..start + 300 {
            let w = weights_at(&r0, f)[0];
            worst = worst.max((w - last).abs());
            last = w;
        }
        assert!(worst < 0.05, "step of {worst}");
        // With the declick off the same edge is a hard cut.
        let hard = resolve_clips(&[both[0], sharp], &mix(false));
        assert_eq!(weights_at(&hard, start - 1)[0], 1.0);
        assert_eq!(weights_at(&hard, start)[0], 0.0);
        // And the resolve of the same clips hands over over a quarter of the top clip.
        assert_eq!(r[1].fade_in_frames, frame(0.5));
    }

    #[test]
    fn the_weight_walk_skips_clips_outside_their_span() {
        let r = resolve_clips(&[clip(1, 0.0, 2.0), clip(2, 5.0, 2.0)], &mix(false));
        assert_eq!(weights_at(&r, frame(1.0)), vec![1.0, 0.0]);
        assert_eq!(weights_at(&r, frame(3.0)), vec![0.0, 0.0]);
        assert_eq!(weights_at(&r, frame(6.0)), vec![0.0, 1.0]);
    }

    #[test]
    fn gain_is_exact_silence_at_the_floor_and_the_curve_is_in_the_envelope_only() {
        assert_eq!(gain_linear(-96.0), 0.0);
        assert!(near(gain_linear(0.0), 1.0));
        assert!(near(gain_linear(20.0 * 2f32.log10()), 2.0));
        let mut loud = clip(1, 0.0, 1.0);
        loud.gain_db = 6.0;
        let r = resolve_clips(&[loud], &mix(false));
        assert!(near(r[0].gain, gain_linear(6.0)));
        assert_eq!(weights_at(&r, frame(0.5))[0], 1.0);
    }

    fn lib(secs: f32, tempo: Option<f32>) -> crate::SampleLibraryClip {
        crate::SampleLibraryClip {
            id: 1,
            name: "loop".to_string(),
            path: std::path::PathBuf::new(),
            natural_length_secs: secs,
            tempo_bpm: tempo,
            overview: None,
            original_frames: None,
        }
    }

    fn placed(
        id: u64,
        start: f32,
        stretch: ClipStretch,
        length: crate::clip_placement::PlacementLength,
    ) -> crate::SampleClipInstance {
        let placement = crate::clip_placement::Placement::at(start);
        let mut clip = crate::SampleClipInstance::new(id, 1, placement);
        (clip.placement.length, clip.stretch) = (length, stretch);
        clip
    }

    fn follows() -> crate::clip_placement::PlacementLength {
        crate::clip_placement::PlacementLength::FollowsClip
    }

    #[test]
    fn a_stretched_clip_resolves_to_the_stretched_length() {
        let library = [lib(2.0, Some(100.0))];
        let clips = [placed(1, 0.0, ClipStretch::ToTempo, follows())];
        let resolved = resolve_track(&clips, &library, &TempoMap::flat(120.0), RATE, false);
        assert_eq!(
            resolved[0].len_frames,
            (2.0 * 100.0 / 120.0 * 48_000.0) as i64
        );
        assert!((resolved[0].end_beat - 2.0 * 100.0 / 120.0 * 2.0).abs() < 1e-4);
    }

    #[test]
    fn a_silent_clip_is_not_heard_and_covers_nothing() {
        let library = [lib(8.0, None)];
        let on = |id, start| placed(id, start, ClipStretch::Off, follows());
        let mut clips = [on(1, 0.0), on(2, 2.0), on(3, 9.0)];
        clips[1].plays = false;
        let r = resolve_track(&clips, &library, &TempoMap::flat(60.0), RATE, false);
        assert_eq!(r.iter().map(|c| c.id).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(r[1].input_index, 2);
        assert_eq!(weights_at(&r, frame(3.0))[0], 1.0);
    }

    #[test]
    fn trim_is_in_the_stretched_timeline() {
        let library = [lib(2.0, None)];
        let mut clip = placed(1, 0.0, ClipStretch::Ratio(2.0), follows());
        clip.placement.trim_start = 1.0;
        // 60 bpm: a beat is a second; the stretched sample is 4 s, one second trimmed.
        let resolved = resolve_track(&[clip], &library, &TempoMap::flat(60.0), RATE, false);
        assert_eq!(resolved[0].source_offset_frames, 48_000);
        assert_eq!(resolved[0].len_frames, 3 * 48_000);
    }

    #[test]
    fn to_tempo_keeps_its_length_in_beats_across_tempo_changes() {
        let library = [lib(2.0, Some(100.0))];
        let clip = placed(1, 0.0, ClipStretch::ToTempo, follows());
        let at = |tempo: f32| {
            let c = [clip.clone()];
            let r = resolve_track(&c, &library, &TempoMap::flat(f64::from(tempo)), RATE, false);
            (
                r[0].end_beat,
                c[0].length_beats(&library, &TempoMap::flat(f64::from(tempo))),
            )
        };
        let (a, la) = at(120.0);
        let (b, lb) = at(90.0);
        assert!((a - b).abs() < 1e-3, "{a} vs {b}");
        assert!((la - lb).abs() < 1e-3);
        assert!(
            (la - 100.0 * 2.0 / 60.0).abs() < 1e-3,
            "the sample's own beats"
        );
    }

    /// 120 up to 180 over the first eight beats, 180 down to 90 over the next eight, 90 after.
    fn ramp_map() -> TempoMap {
        let segment = |start_beat, end_beat, from_bpm, to_bpm| crate::tempo_map::Segment {
            start_beat,
            end_beat,
            from_bpm,
            to_bpm,
            start_secs: 0.0,
        };
        TempoMap::new(
            120.0,
            vec![
                segment(0.0, 8.0, 120.0, 180.0),
                segment(8.0, 16.0, 180.0, 90.0),
            ],
        )
    }

    fn resolve_on(map: &TempoMap, inputs: &[ClipInput]) -> Vec<ResolvedClip> {
        resolve_clips(
            inputs,
            &MixSettings {
                map,
                rate: RATE,
                declick: false,
            },
        )
    }

    #[test]
    fn a_sample_clip_keeps_its_seconds_length_on_a_ramp() {
        let map = ramp_map();
        // Eight beats from beat 2, where the tempo is 135: 8 * 60 / 135 seconds, however the
        // tempo runs after the start.
        let r = resolve_on(&map, &[clip(1, 2.0, 8.0)]);
        let secs = 8.0 * 60.0 / 135.0;
        assert!((r[0].len_frames as f64 - secs * f64::from(RATE)).abs() <= 1.0);
        // The same beats on a flat map at that tempo are the same frames.
        let flat = TempoMap::flat(135.0);
        let f = resolve_on(&flat, &[clip(1, 2.0, 8.0)]);
        assert!((f[0].len_frames - r[0].len_frames).abs() <= 1);
        // At beat 10 the tempo is 157.5: the same beats last fewer seconds.
        let late = resolve_on(&map, &[clip(1, 10.0, 8.0)]);
        assert!(late[0].len_frames < r[0].len_frames);
    }

    #[test]
    fn a_clip_starts_on_the_map_frame_of_its_start_beat() {
        let map = ramp_map();
        for start in [0.0, 1.5, 7.9, 8.0, 12.25, 20.0] {
            let r = resolve_on(&map, &[clip(1, start, 1.0)]);
            assert_eq!(
                r[0].start_frame,
                frame_at_seconds(map.seconds_at(start), f64::from(RATE)),
                "start {start}"
            );
        }
    }

    #[test]
    fn a_fade_keeps_its_seconds_on_a_ramp() {
        let map = ramp_map();
        let mut c = clip(1, 3.0, 8.0);
        c.fade_in = manual(0.5);
        c.fade_out = manual(0.25);
        let r = resolve_on(&map, &[c]);
        assert_eq!((r[0].fade_in_secs, r[0].fade_out_secs), (0.5, 0.25));
        assert_eq!(r[0].fade_in_frames, 24_000);
        assert_eq!(r[0].fade_out_frames, 12_000);
        // Drawn, a fade spans the beats those seconds cover where it lies.
        let s = map.seconds_at(3.0);
        assert!((r[0].fade_in_beats - (map.beat_at(s + 0.5) - 3.0)).abs() < 1e-9);
        let end_secs = s + 8.0 * 60.0 / map.bpm_at(3.0);
        assert!((r[0].end_beat - r[0].fade_out_beats - map.beat_at(end_secs - 0.25)).abs() < 1e-9);
    }

    #[test]
    fn a_to_tempo_clip_stretches_by_the_tempo_at_its_start() {
        let map = ramp_map();
        let library = [lib(2.0, Some(100.0))];
        // At beat 4 the map runs 150 BPM: the 100 BPM loop plays at 100 / 150 of its length.
        let at4 = [placed(1, 4.0, ClipStretch::ToTempo, follows())];
        let r = resolve_track(&at4, &library, &map, RATE, false);
        let secs = 2.0 * 100.0 / 150.0;
        assert!((r[0].len_frames as f64 - secs * f64::from(RATE)).abs() <= 2.0);
        // Not by the song's start tempo.
        assert!((r[0].len_frames as f64 - 2.0 * 100.0 / 120.0 * f64::from(RATE)).abs() > 100.0);
        let ratio = at4[0].played_ratio(Some(100.0), &map);
        assert!((ratio - 100.0 / 150.0).abs() < 1e-4);
    }

    #[test]
    fn the_drawn_end_beat_is_beat_at_of_its_seconds_end() {
        let map = ramp_map();
        for start in [0.0, 3.0, 7.5, 9.0, 15.0, 18.0] {
            let r = resolve_on(&map, &[clip(1, start, 4.0)]);
            let end_secs = map.seconds_at(start) + 4.0 * 60.0 / map.bpm_at(start);
            assert!(
                (r[0].end_beat - map.beat_at(end_secs)).abs() < 1e-9,
                "{start}"
            );
            assert!(
                (r[0].end_beat - start - map.drawn_len_beats(start, 4.0)).abs() < 1e-9,
                "{start}"
            );
        }
    }

    #[test]
    fn the_song_end_on_a_ramp_is_the_last_clip_end_beat() {
        let map = ramp_map();
        let library = [lib(2.0, Some(100.0))];
        let clips = [
            placed(1, 0.0, ClipStretch::ToTempo, follows()),
            placed(2, 5.0, ClipStretch::Off, follows()),
            placed(3, 12.0, ClipStretch::Ratio(2.0), follows()),
        ];
        // The song's length is the furthest `start + length_beats` (`song_length_beats`).
        let song_end = clips
            .iter()
            .map(|c| c.start_beat + c.length_beats(&library, &map))
            .fold(0.0_f32, f32::max);
        let resolved = resolve_track(&clips, &library, &map, RATE, false);
        let last = resolved.iter().map(|r| r.end_beat).fold(0.0, f64::max);
        assert!(
            (f64::from(song_end) - last).abs() < 1e-4,
            "{song_end} vs {last}"
        );
        // The flat map keeps the stored length untouched.
        let flat = TempoMap::flat(120.0);
        assert_eq!(
            clips[1].length_beats(&library, &flat),
            clips[1]
                .placement
                .effective_length(library[0].natural_length_beats(1.0, 120.0))
        );
    }

    #[test]
    fn a_clip_covered_by_a_stretched_clip_crossfades_as_before() {
        let library = [lib(4.0, None)];
        let under = placed(1, 0.0, ClipStretch::Off, follows());
        // Half the length, so it lies inside the clip below from one second on: a quarter of
        // its two seconds is the handover.
        let over = placed(2, 1.0, ClipStretch::Ratio(0.5), follows());
        let resolved = resolve_track(&[under, over], &library, &TempoMap::flat(60.0), RATE, false);
        assert_eq!(resolved.len(), 2);
        assert!((resolved[1].fade_in_secs - 0.5).abs() < 1e-6);
        assert_eq!(resolved[1].len_frames, 2 * 48_000);
    }

    #[test]
    fn clip_stretch_ratio_rules() {
        assert_eq!(ClipStretch::Off.ratio(Some(100.0), 120.0), 1.0);
        assert!((ClipStretch::ToTempo.ratio(Some(100.0), 120.0) - 100.0 / 120.0).abs() < 1e-5);
        assert_eq!(
            ClipStretch::ToTempo.ratio(None, 120.0),
            1.0,
            "no tempo, no stretch"
        );
        assert_eq!(ClipStretch::Ratio(1.25).ratio(None, 120.0), 1.25);
        assert_eq!(ClipStretch::Ratio(100.0).ratio(None, 120.0), 8.0);
        assert_eq!(ClipStretch::Ratio(0.01).ratio(None, 120.0), 0.125);
        assert_eq!(ClipStretch::Ratio(f32::NAN).ratio(None, 120.0), 1.0);
        assert_eq!(ClipStretch::Ratio(f32::INFINITY).ratio(None, 120.0), 1.0);
        assert_eq!(ClipStretch::ToTempo.ratio(Some(100.0), 0.0), 1.0);
    }

    #[test]
    fn layers_show_where_something_is_out_of_sight_and_any_other_overlap_offers_them() {
        use Layers::{None, Offered, Shown};
        // The boxes in stacking order, whether a clip is silent, and what the track shows.
        let cases: [(&[_], bool, Layers); 16] = [
            // A second take stopped early on the first.
            (&[(0.0, 10.0), (5e-5, 4.0)], false, Shown),
            // 90 % of the longer one shared, and just under.
            (&[(0.0, 10.0), (1.0, 11.0)], false, Shown),
            (&[(0.0, 10.0), (1.01, 11.0)], false, Offered),
            (&[(0.0, 10.0), (4.0, 14.0)], false, Offered),
            (&[(0.0, 10.0), (8.5, 10.5)], false, Offered),
            (&[(0.0, 10.0), (9.9, 19.9)], false, Offered),
            (&[(0.0, 10.0), (2.0, 4.0)], false, Offered),
            (&[(2.0, 4.0), (0.0, 10.0)], false, Shown),
            // Two passes of one loop recording.
            (&[(0.0, 8.0), (5e-5, 8.0 - 5e-5)], false, Shown),
            // Covered by two that touch, in either order: a pass under a cut one.
            (&[(1.0, 10.0), (0.0, 5.0), (5.0, 10.0)], false, Shown),
            (&[(1.0, 10.0), (5.0, 10.0), (0.0, 5.0)], false, Shown),
            (&[(0.0, 10.0), (6.0, 16.0), (12.0, 22.0)], false, Offered),
            (&[(0.0, 10.0), (6.0, 16.0), (8.0, 22.0)], false, Shown),
            (&[(0.0, 4.0), (4.0, 8.0), (8.0, 12.0)], false, None),
            (&[(0.0, 10.0)], false, None),
            (&[(0.0, 10.0)], true, Shown),
        ];
        for (spans, silent, want) in cases {
            let clips: Vec<_> = (spans.iter().zip(1..))
                .map(|(s, id)| (s.0, s.1, id, 0))
                .collect();
            assert_eq!(layers(&clips, silent), want, "{spans:?} {silent}");
        }
    }

    #[test]
    fn rows_are_packed_per_sample() {
        // (start, end, id, the sample's rank in name order) per clip, and each clip's row.
        let cases = [
            // Three samples all overlapping: a row each in name order, whatever the start order.
            (
                vec![(0.0, 4.0, 1, 2), (1.0, 4.0, 2, 0), (0.5, 4.0, 3, 1)],
                vec![2, 0, 1],
            ),
            // Ten samples of which two overlap: two rows.
            (
                (0..10)
                    .map(|k| {
                        (
                            k as f64 * 4.0 - if k == 6 { 1.0 } else { 0.0 },
                            k as f64 * 4.0 + 4.0,
                            k + 1,
                            k as usize,
                        )
                    })
                    .collect(),
                vec![0, 0, 0, 0, 0, 0, 1, 0, 0, 0],
            ),
            // Chops of one sample that never overlap: one row.
            (
                vec![(0.0, 2.0, 1, 0), (3.0, 5.0, 2, 0), (6.0, 8.0, 3, 0)],
                vec![0, 0, 0],
            ),
            // A sample that overlaps only the first of two stacked chops shares the second row.
            (
                vec![(0.0, 4.0, 1, 0), (2.0, 6.0, 2, 0), (0.0, 1.0, 3, 1)],
                vec![0, 1, 1],
            ),
            // A sample whose chops overlap takes two rows; the sample beside it a third.
            (
                vec![(0.0, 4.0, 1, 0), (2.0, 6.0, 2, 0), (1.0, 5.0, 3, 1)],
                vec![0, 1, 2],
            ),
            // A staircase of one sample's chops: the third fits back under the first.
            (
                vec![(0.0, 4.0, 1, 0), (2.0, 6.0, 2, 0), (5.0, 8.0, 3, 0)],
                vec![0, 1, 0],
            ),
            // A-B overlap early and C-D late: rows by sample, A and C share one.
            (
                vec![
                    (0.0, 2.0, 1, 0),
                    (1.0, 3.0, 2, 1),
                    (8.0, 10.0, 3, 2),
                    (9.0, 11.0, 4, 3),
                ],
                vec![0, 1, 0, 1],
            ),
            (vec![(1.0, 2.0, 1, 0)], vec![0]),
            // A cut's halves overlap by less than `ROW_EPS`; clips that touch, not at all.
            (vec![(0.0, 4.0, 1, 0), (4.0 - 5e-5, 8.0, 2, 0)], vec![0, 0]),
            (vec![(0.0, 4.0, 1, 0), (4.0, 8.0, 2, 1)], vec![0, 0]),
        ];
        for (clips, want) in cases {
            let got: Vec<usize> = layer_rows(&clips).iter().map(|r| r.1).collect();
            assert_eq!(got, want, "{clips:?}");
            // The same clips in any order get the same rows.
            let mut shuffled = clips.clone();
            shuffled.reverse();
            shuffled.rotate_left(1);
            let mut rows = layer_rows(&shuffled);
            rows.sort();
            let mut want_rows = layer_rows(&clips);
            want_rows.sort();
            assert_eq!(rows, want_rows, "shuffled {clips:?}");
        }
        // A clip moved in free space, past the other sample's end, changes no row.
        let rows = |start: f64| {
            layer_rows(&[
                (0.0, 2.0, 1, 0),
                (1.0, 3.0, 2, 1),
                (start, start + 1.0, 3, 0),
            ])
        };
        assert_eq!(rows(6.0), rows(9.0));
    }
}
