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
//! - Where clips overlap, the clip on top plays; a covered clip stays in the list.
//! - An auto fade is computed against the highest clip below whose audible span contains
//!   the edge (a clip the top clip covers completely is no such clip): a partial overlap
//!   crossfades over the whole overlap with equal power (an automatic curve of
//!   `AUTO_CROSSFADE_CURVE`, sin over cos); a punch-in (the top clip lies inside the one
//!   below) gets `PUNCH_CROSSFADE_SECS` at both edges with equal gain (the straight line).
//! - A manual fade keeps its length. Both are clamped here, at resolve time, so a tempo
//!   change never rewrites the stored value: each fade to the clip, the pair to the clip.
//! - Every edge also gets a `DECLICK_SECS` raised-cosine ramp (a project option), which
//!   is part of the clip's envelope `g`; the clip's gain is not.
//! - Position-only on the tempo map: a clip starts at the map's second of its start beat and its
//!   length, trim and fades are seconds at the tempo there (`clip_frames`, `TempoMap::drawn_len_beats`).
//! - Every fade is one `curve::sine_fade` of its edge's curve (the user's, else the
//!   automatic one). A clip below plays the mirror of every active clip above it
//!   (`curve::sine_fade_mirror` of that clip's `g`: its fade turned round in time, Bram,
//!   2026-10-31); its weight is its own `g` times those mirrors.

use crate::tempo_map::{SongClock, TempoMap};
use crate::time::{beat_at_seconds, frame_at_seconds, seconds_at_beat};

/// Length of the crossfade at the edges of a punch-in.
pub(crate) const PUNCH_CROSSFADE_SECS: f64 = 0.010;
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
/// The most steps an overlapping clip's drawing takes on either side.
const MAX_STACK_STEPS: usize = 2;

/// One edge's fade: `manual_secs` `None` is an automatic length and `tension` `None` an
/// automatic curve (only `resolve_clips` produces either).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(crate) struct ClipFade {
    pub manual_secs: Option<f32>,
    /// The curve, `-1.0..=1.0` (`curve::sine_fade`).
    pub tension: Option<f32>,
}

impl ClipFade {
    /// The fade with its curve inside `-1.0..=1.0`.
    pub(crate) fn with_valid_tension(mut self) -> Self {
        self.tension = self.tension.map(|k| k.clamp(-1.0, 1.0));
        self
    }
}

/// The automatic curve of a crossfade over the clip below: +1, a sine fade-in over the
/// mirrored cosine, the equal-power crossfade.
pub(crate) const AUTO_CROSSFADE_CURVE: f32 = 1.0;
/// The automatic curve of a punch-in's short crossfade and of a fade with no clip below:
/// the straight line (mirrored: equal gain).
pub(crate) const AUTO_PLAIN_CURVE: f32 = 0.0;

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
        let ratio = if raw.is_finite() {
            raw.clamp(*STRETCH_RATIO_RANGE.start(), *STRETCH_RATIO_RANGE.end())
        } else {
            1.0
        };
        f64::from(ratio_q(ratio)) / f64::from(RATIO_Q_ONE)
    }
}

/// `stretch` restretched for a song tempo change from `old_bpm` to `new_bpm` so the clip
/// keeps its length in beats (Bram, 2026-10-30): its ratio times `old / new`, quantised and
/// within `STRETCH_RATIO_RANGE`. `None` for a clip that follows the song tempo already
/// (`ToTempo`), whose beats a tempo change never moves.
pub(crate) fn restretched_for_tempo(
    stretch: ClipStretch,
    old_bpm: f32,
    new_bpm: f32,
) -> Option<ClipStretch> {
    if matches!(stretch, ClipStretch::ToTempo) || old_bpm <= 0.0 || new_bpm <= 0.0 {
        return None;
    }
    let ratio = stretch.ratio(None, old_bpm) * f64::from(old_bpm) / f64::from(new_bpm);
    let ratio = ratio.clamp(*STRETCH_RATIO_RANGE.start(), *STRETCH_RATIO_RANGE.end());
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

/// Where a clip above covers this one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Overlap {
    /// Index into the resolved list.
    pub index: usize,
    pub start_beat: f64,
    pub end_beat: f64,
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
    pub fade_in_auto: bool,
    pub fade_out_auto: bool,
    /// Each fade's curve (`curve::sine_fade`): the user's, else the automatic one.
    pub fade_in_tension: f32,
    pub fade_out_tension: f32,
    /// Whether each edge crossfades over a clip below.
    pub fade_in_crosses: bool,
    pub fade_out_crosses: bool,
    /// Linear clip gain (kept out of the envelope and of the complements).
    pub gain: f32,
    /// The clips above this one that overlap it.
    pub above: Vec<Overlap>,
    /// The stretches (beats) where a clip above plays at full level over this one.
    pub covered_beats: Vec<(f64, f64)>,
    /// A clip above plays at full level over the whole clip: silent, kept.
    pub fully_covered: bool,
    /// Heard only inside the punch crossfades of the clips above: "Remove covered takes".
    pub removable: bool,
}

/// How many clips an overlapping stack steps a clip in the drawing, per clip of `resolved`:
/// `(below, above)`, the overlapping clips under it and over it, each capped at
/// [`MAX_STACK_STEPS`].
pub(crate) fn stack_depths(resolved: &[ResolvedClip]) -> Vec<(usize, usize)> {
    let mut depths = vec![(0, 0); resolved.len()];
    for (i, clip) in resolved.iter().enumerate() {
        depths[i].1 = clip.above.len().min(MAX_STACK_STEPS);
        for overlap in &clip.above {
            if let Some(below) = depths.get_mut(overlap.index) {
                below.0 = (below.0 + 1).min(MAX_STACK_STEPS);
            }
        }
    }
    depths
}

/// Two takes of one recording whose file frame 0 lands this close (song frames) share a row.
/// Each piece's start and trim are f32 beats rounded to a frame on their own, so late in a
/// song pieces of one take can differ by about five; the smallest deliberate offset (the fine
/// nudge, 1/48 beat: 184 frames at 300 bpm and 44.1 kHz) stays well above.
const SAME_ORIGIN_FRAMES: i64 = 64;

/// The take rows of one sample lane: what the track shows when a stack has two or more rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TakeRows {
    /// Per track row, the clips it holds as `(index into the lane's slice, index into
    /// `spans`)`, in lane order. Empty when no stack has two rows: no take rows.
    pub rows: Vec<Vec<(usize, usize)>>,
    /// The beat span of each shown stack; its rows are drawn over this only. Shown stacks
    /// overlap by at most half a clip, so two spans may touch or share a sliver; each keeps
    /// its own clips, nothing is merged.
    pub spans: Vec<(f64, f64)>,
    /// Per row entry like `rows`: whether it is an in-use span, a pick copied up to the lane
    /// (`take_rows` says which).
    pub in_use: Vec<Vec<bool>>,
}

/// The stacks of takes on a lane and the rows they need. A stack is the transitive closure of
/// "overlaps by more than half the shorter clip"; its rows group clips by `origins`, ordered
/// by each group's lowest clip id; only a stack with two or more rows is shown, and shown
/// stacks share track rows (row k holds row k of every stack that has one).
/// `samples[i]` is lane instance `i`'s sample id, indexed like the slice `resolved` was made
/// from. The file's frame 0 is found in song frames (`start_frame - source_offset_frames`), the
/// playback rule itself, so a tempo change between pieces of one take does not split them; a
/// stretched take's trim counts in its stretched time, so its pieces under one ratio agree too.
pub(crate) fn take_rows(resolved: &[ResolvedClip], samples: &[u64]) -> TakeRows {
    let mut parent: Vec<usize> = (0..resolved.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let len = |c: &ResolvedClip| c.end_beat - c.start_beat;
    for (i, clip) in resolved.iter().enumerate() {
        for o in &clip.above {
            let shorter = len(clip).min(len(&resolved[o.index]));
            if (o.end_beat - o.start_beat) * 2.0 > shorter {
                let (a, b) = (root(&mut parent, i), root(&mut parent, o.index));
                parent[a] = b;
            }
        }
    }
    let mut stacks: Vec<Vec<usize>> = Vec::new();
    let mut slot = vec![usize::MAX; resolved.len()];
    for i in 0..resolved.len() {
        let r = root(&mut parent, i);
        if slot[r] == usize::MAX {
            slot[r] = stacks.len();
            stacks.push(Vec::new());
        }
        stacks[slot[r]].push(i);
    }

    // Per shown stack: its span and its rows (member lists, oldest group first).
    let mut shown: Vec<(f64, f64, Vec<Vec<usize>>)> = Vec::new();
    for members in stacks {
        // (sample, frame 0, lowest id, members)
        let mut groups: Vec<(u64, i64, u64, Vec<usize>)> = Vec::new();
        for &m in &members {
            let sample = samples[resolved[m].input_index];
            let origin = resolved[m].start_frame - resolved[m].source_offset_frames;
            let id = resolved[m].id;
            match groups
                .iter_mut()
                .find(|g| g.0 == sample && (g.1 - origin).abs() < SAME_ORIGIN_FRAMES)
            {
                Some(g) => {
                    g.2 = g.2.min(id);
                    g.3.push(m);
                }
                None => groups.push((sample, origin, id, vec![m])),
            }
        }
        if groups.len() < 2 {
            continue;
        }
        groups.sort_by_key(|g| g.2);
        let (lo, hi) = members.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &m| {
            (lo.min(resolved[m].start_beat), hi.max(resolved[m].end_beat))
        });
        shown.push((lo, hi, groups.into_iter().map(|g| g.3).collect()));
    }
    shown.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut out = TakeRows::default();
    for (stack, (lo, hi, rows)) in shown.into_iter().enumerate() {
        out.spans.push((lo, hi));
        for (k, row) in rows.into_iter().enumerate() {
            if out.rows.len() <= k {
                out.rows.push(Vec::new());
            }
            out.rows[k].extend(row.into_iter().map(|m| (resolved[m].input_index, stack)));
        }
    }
    for row in &mut out.rows {
        row.sort_unstable();
    }
    // A clip of a row is an in-use span when a clip below it in the lane, of the same take,
    // covers it: the copy `copy_take_span` stacks over its take. Without the take it is an
    // ordinary clip, as are two pieces side by side.
    let span = |at: usize| {
        let r = resolved.iter().find(|r| r.input_index == at)?;
        Some((r.start_beat, r.end_beat))
    };
    const EPS: f64 = 1e-4;
    out.in_use = out
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|&(at, _)| {
                    let (s, e) = span(at).unwrap_or_default();
                    row.iter().any(|&(below, _)| {
                        below < at
                            && span(below).is_some_and(|(bs, be)| bs <= s + EPS && be >= e - EPS)
                    })
                })
                .collect()
        })
        .collect();
    out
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

/// The auto length and curve of `top`'s left edge, against the highest clip below that
/// contains it.
fn left_edge(spans: &[Span], k: usize) -> Option<(f64, f32)> {
    let top = &spans[k];
    let below = spans[..k]
        .iter()
        .rev()
        .find(|a| !covers(top, a) && a.s <= top.s + EDGE_EPS_SECS && top.s < a.e - EDGE_EPS_SECS)?;
    Some(if top.e <= below.e + EDGE_EPS_SECS {
        (PUNCH_CROSSFADE_SECS, AUTO_PLAIN_CURVE)
    } else {
        (below.e - top.s, AUTO_CROSSFADE_CURVE)
    })
}

fn right_edge(spans: &[Span], k: usize) -> Option<(f64, f32)> {
    let top = &spans[k];
    let below = spans[..k]
        .iter()
        .rev()
        .find(|a| !covers(top, a) && a.s + EDGE_EPS_SECS < top.e && top.e <= a.e + EDGE_EPS_SECS)?;
    Some(if top.s >= below.s - EDGE_EPS_SECS {
        (PUNCH_CROSSFADE_SECS, AUTO_PLAIN_CURVE)
    } else {
        (top.e - below.s, AUTO_CROSSFADE_CURVE)
    })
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

        let (auto_in, curve_in) = left_edge(&spans, k).unzip();
        let (auto_out, curve_out) = right_edge(&spans, k).unzip();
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
            fade_in_auto: in_auto,
            fade_out_auto: out_auto,
            fade_in_tension: c
                .fade_in
                .tension
                .unwrap_or(curve_in.unwrap_or(AUTO_PLAIN_CURVE)),
            fade_out_tension: c
                .fade_out
                .tension
                .unwrap_or(curve_out.unwrap_or(AUTO_PLAIN_CURVE)),
            fade_in_crosses: curve_in.is_some(),
            fade_out_crosses: curve_out.is_some(),
            gain: gain_linear(c.gain_db),
            above: Vec::new(),
            covered_beats: Vec::new(),
            fully_covered: false,
            removable: false,
        });
    }

    // What lies above each clip: every later span that overlaps it, and the part of that
    // span where the clip above has settled to full level.
    for i in 0..out.len() {
        let (si, ei) = (spans[i].s, spans[i].e);
        let mut covered: Vec<(f64, f64)> = Vec::new();
        for j in i + 1..out.len() {
            let (sj, ej) = (spans[j].s, spans[j].e);
            if sj >= ei - EDGE_EPS_SECS || ej <= si + EDGE_EPS_SECS {
                continue;
            }
            let (lo, hi) = (sj.max(si), ej.min(ei));
            out[i].above.push(Overlap {
                index: j,
                start_beat: map.beat_at(lo),
                end_beat: map.beat_at(hi),
            });
            let body = (
                (sj + f64::from(out[j].fade_in_secs)).max(si),
                (ej - f64::from(out[j].fade_out_secs)).min(ei),
            );
            if body.1 > body.0 {
                covered.push(body);
            }
        }
        covered.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (lo, hi) in covered {
            match merged.last_mut() {
                Some(last) if lo <= last.1 + EDGE_EPS_SECS => last.1 = last.1.max(hi),
                _ => merged.push((lo, hi)),
            }
        }
        out[i].fully_covered = merged
            .first()
            .is_some_and(|&(lo, hi)| lo <= si + EDGE_EPS_SECS && hi >= ei - EDGE_EPS_SECS);
        // The longest stretch no clip above has settled over.
        let mut reached = si;
        let mut heard = 0.0f64;
        for &(lo, hi) in &merged {
            heard = heard.max(lo - reached);
            reached = reached.max(hi);
        }
        out[i].removable =
            !merged.is_empty() && heard.max(ei - reached) <= PUNCH_CROSSFADE_SECS + 1e-6;
        out[i].covered_beats = merged
            .into_iter()
            .map(|(a, b)| (map.beat_at(a), map.beat_at(b)))
            .collect();
    }
    out
}

/// The ids of the clips heard only inside the punch crossfades of the clips above.
pub(crate) fn removable_ids(resolved: &[ResolvedClip]) -> Vec<u64> {
    resolved
        .iter()
        .filter(|r| r.removable)
        .map(|r| r.id)
        .collect()
}

impl ResolvedClip {
    /// The clip as a take row shows it: nothing above it covers any of it.
    pub(crate) fn uncovered(&self) -> Self {
        Self {
            above: Vec::new(),
            covered_beats: Vec::new(),
            fully_covered: false,
            removable: false,
            ..self.clone()
        }
    }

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
            g *= curve::sine_fade(
                frame as f32 / self.fade_in_frames as f32,
                self.fade_in_tension,
            );
        }
        if from_end < self.fade_out_frames {
            g *= curve::sine_fade(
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

    /// How much of the clips below this clip's `g` leaves, `frame` frames into a clip
    /// `len_frames` long: the nearer fade's mirror (`curve::sine_fade_mirror`).
    pub(crate) fn complement_in(&self, frame: i64, len_frames: i64, g: f32) -> f32 {
        let tension = if frame < len_frames / 2 {
            self.fade_in_tension
        } else {
            self.fade_out_tension
        };
        curve::sine_fade_mirror(g, tension)
    }

    #[cfg(test)]
    pub(crate) fn envelope_at(&self, frame: i64) -> f32 {
        self.envelope_in(frame, self.len_frames)
    }

    #[cfg(test)]
    pub(crate) fn complement_at(&self, frame: i64, g: f32) -> f32 {
        self.complement_in(frame, self.len_frames, g)
    }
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
        remaining *= clip.complement_at(at, g);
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
/// nor covers; `input_index` still counts `instances`.
pub(crate) fn resolve_track_with(
    instances: &[crate::SampleClipInstance],
    library: &[crate::SampleLibraryClip],
    map: &TempoMap,
    rate: u32,
    declick: bool,
    source_secs: impl Fn(&crate::SampleLibraryClip, f64) -> Option<f64>,
) -> Vec<ResolvedClip> {
    let there = |inst: &crate::SampleClipInstance| library.iter().any(|c| c.id == inst.sample_id);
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
            let ratio = lib.map_or(1.0, |c| inst.stretch.ratio(c.tempo_bpm, local_bpm));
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

    /// The take rows of a lane given as `(id, sample, start, trim, length)`, bottom first.
    fn rows_of(clips: &[(u64, u64, f64, f64, f64)]) -> TakeRows {
        rows_on(&TempoMap::flat(60.0), clips)
    }

    fn rows_on(map: &TempoMap, clips: &[(u64, u64, f64, f64, f64)]) -> TakeRows {
        let inputs: Vec<ClipInput> = clips
            .iter()
            .map(|&(id, _, start, trim, len)| ClipInput {
                trim_beats: trim,
                ..clip(id, start, len)
            })
            .collect();
        let samples: Vec<u64> = clips.iter().map(|c| c.1).collect();
        take_rows(&resolve_on(map, &inputs), &samples)
    }

    #[test]
    fn a_stack_needs_an_overlap_over_half_the_shorter_clip_and_chains_through_its_members() {
        // (clips as (start, length), the shown stacks' spans); every clip a sample of its own.
        let cases = [
            (vec![(0.0, 4.0), (2.0, 4.0)], vec![]),
            (vec![(0.0, 4.0), (1.9, 4.0)], vec![(0.0, 5.9)]),
            // The outer two overlap by exactly half, the middle one joins them.
            (vec![(0.0, 4.0), (1.0, 4.0), (2.0, 4.0)], vec![(0.0, 6.0)]),
            // A chain of crossfaded loops.
            (vec![(0.0, 4.0), (3.5, 4.0), (7.0, 4.0)], vec![]),
        ];
        for (clips, spans) in cases {
            let lane: Vec<_> = clips
                .iter()
                .zip(1..)
                .map(|(&(start, len), id)| (id, id, start, 0.0, len))
                .collect();
            assert_eq!(rows_of(&lane).spans, spans, "{clips:?}");
        }
    }

    #[test]
    fn rows_group_by_sample_and_frame_zero_in_the_order_of_the_oldest_id() {
        // (clips as (id, sample, start, trim, length), the rows as lane indices)
        let cases = [
            // Three passes stacked in another order than their ids.
            (
                vec![
                    (3, 30, 0.0, 0.0, 4.0),
                    (1, 10, 0.0, 0.0, 4.0),
                    (2, 20, 0.0, 0.0, 4.0),
                ],
                vec![vec![1], vec![2], vec![0]],
            ),
            // One take cut in two pieces shares a row.
            (
                vec![
                    (1, 1, 0.0, 0.0, 2.0),
                    (2, 1, 2.0, 2.0, 2.0),
                    (3, 2, 0.0, 0.0, 4.0),
                ],
                vec![vec![0, 1], vec![2]],
            ),
            // The same sample at another offset is its own row.
            (
                vec![(1, 1, 0.0, 0.0, 4.0), (2, 1, 0.0, 1.0, 4.0)],
                vec![vec![0], vec![1]],
            ),
            // A dropped (zero-length) clip first leaves the lane indices as they are.
            (
                vec![
                    (9, 9, 0.0, 0.0, 0.0),
                    (1, 1, 0.0, 0.0, 4.0),
                    (2, 2, 0.0, 0.0, 4.0),
                ],
                vec![vec![1], vec![2]],
            ),
            // One row is no stack to show.
            (vec![(1, 1, 0.0, 0.0, 4.0), (2, 1, 0.0, 0.0, 4.0)], vec![]),
        ];
        for (clips, rows) in cases {
            let got: Vec<Vec<usize>> = rows_of(&clips)
                .rows
                .iter()
                .map(|r| r.iter().map(|&(i, _)| i).collect())
                .collect();
            assert_eq!(got, rows, "{clips:?}");
        }
    }

    #[test]
    fn pieces_of_one_take_share_a_row_across_a_tempo_change() {
        // 120 bpm to beat 8, then 60: the piece at beat 12 has a trim of 6 beats, yet both
        // pieces start the file at second 2.
        let seg = |start_beat, end_beat, bpm| crate::tempo_map::Segment {
            start_beat,
            end_beat,
            from_bpm: bpm,
            to_bpm: bpm,
            start_secs: 0.0,
        };
        let map = TempoMap::new(120.0, vec![seg(0.0, 8.0, 120.0), seg(8.0, 16.0, 60.0)]);
        let lane = [
            (1, 1, 4.0, 0.0, 4.0),
            (2, 1, 12.0, 6.0, 4.0),
            (3, 2, 4.0, 0.0, 20.0),
        ];
        let rows: Vec<Vec<usize>> = rows_on(&map, &lane)
            .rows
            .iter()
            .map(|r| r.iter().map(|&(i, _)| i).collect())
            .collect();
        assert_eq!(rows, vec![vec![0, 1], vec![2]]);
    }

    #[test]
    fn separate_stacks_share_take_rows_up_to_the_deepest() {
        let lane = [
            (1, 1, 0.0, 0.0, 4.0),
            (2, 2, 0.0, 0.0, 4.0),
            (3, 3, 0.0, 0.0, 4.0),
            (4, 1, 10.0, 0.0, 4.0),
            (5, 2, 10.0, 0.0, 4.0),
        ];
        assert_eq!(
            rows_of(&lane).rows,
            vec![vec![(0, 0), (3, 1)], vec![(1, 0), (4, 1)], vec![(2, 0)]]
        );
    }

    #[test]
    fn a_clip_over_its_own_take_is_an_in_use_span_and_nothing_else_is() {
        // (clips as (id, sample, start, trim, length) bottom first, the flags per row entry);
        // sample 10 is the take, 20 another take that makes the stack.
        let other = (5, 20, 0.0, 0.0, 4.0);
        let cases = [
            (
                vec![(1, 10, 0.0, 0.0, 4.0), other, (3, 10, 1.0, 1.0, 2.0)],
                vec![vec![false, true], vec![false]],
            ),
            (
                vec![other, (3, 10, 1.0, 1.0, 2.0)],
                vec![vec![false], vec![false]],
            ),
            (
                vec![(1, 10, 0.0, 0.0, 2.0), other, (3, 10, 2.0, 2.0, 2.0)],
                vec![vec![false, false], vec![false]],
            ),
            (
                vec![(3, 10, 1.0, 1.0, 2.0), (1, 10, 0.0, 0.0, 4.0), other],
                vec![vec![false, false], vec![false]],
            ),
        ];
        for (lane, flags) in cases {
            assert_eq!(rows_of(&lane).in_use, flags, "{lane:?}");
        }
    }

    #[test]
    fn the_stack_depths_count_overlapping_clips_below_and_above_up_to_two_each() {
        // (clips as (start, length) bottom first, depths as (below, above) each)
        let cases = [
            (vec![(0.0, 4.0), (4.0, 4.0)], vec![(0, 0), (0, 0)]),
            (vec![(0.0, 4.0), (0.0, 4.0)], vec![(0, 1), (1, 0)]),
            (
                vec![(0.0, 4.0), (1.0, 4.0), (2.0, 4.0)],
                vec![(0, 2), (1, 1), (2, 0)],
            ),
            (
                vec![(0.0, 8.0), (0.0, 8.0), (0.0, 8.0), (0.0, 8.0)],
                vec![(0, 2), (1, 2), (2, 1), (2, 0)],
            ),
            // A partial overlap counts, and a clip over two disjoint ones is two deep.
            (
                vec![(0.0, 2.0), (3.0, 2.0), (1.0, 3.0)],
                vec![(0, 1), (0, 1), (2, 0)],
            ),
        ];
        for (clips, depths) in cases {
            let inputs: Vec<ClipInput> = clips
                .iter()
                .zip(1..)
                .map(|(&(start, len), id)| clip(id, start, len))
                .collect();
            let resolved = resolve_clips(&inputs, &mix(false));
            assert_eq!(stack_depths(&resolved), depths, "{clips:?}");
        }
    }

    #[test]
    fn a_partial_overlap_at_the_start_crossfades_over_the_whole_overlap_with_equal_power() {
        // B (top) starts inside A and ends after it.
        let r = resolve_clips(&[clip(1, 0.0, 4.0), clip(2, 3.0, 4.0)], &mix(false));
        assert!(near(r[1].fade_in_secs, 1.0));
        assert_eq!(
            (r[1].fade_in_tension, r[1].fade_in_crosses),
            (AUTO_CROSSFADE_CURVE, true)
        );
        assert!(r[1].fade_in_auto);
        for secs in [3.0, 3.25, 3.5, 3.9] {
            let w = weights_at(&r, frame(secs));
            assert!(near(w[0] * w[0] + w[1] * w[1], 1.0), "power at {secs}");
        }
        assert!(near(weights_at(&r, frame(3.0))[0], 1.0));
        assert!(near(weights_at(&r, frame(3.0))[1], 0.0));
    }

    #[test]
    fn a_partial_overlap_at_the_end_crossfades_over_the_whole_overlap_with_equal_power() {
        // B (top) starts before A and ends inside it.
        let r = resolve_clips(&[clip(1, 3.0, 4.0), clip(2, 0.0, 4.0)], &mix(false));
        assert!(near(r[1].fade_out_secs, 1.0));
        assert_eq!(
            (r[1].fade_out_tension, r[1].fade_out_crosses),
            (AUTO_CROSSFADE_CURVE, true)
        );
        for secs in [3.0, 3.25, 3.5, 3.9] {
            let w = weights_at(&r, frame(secs));
            assert!(near(w[0] * w[0] + w[1] * w[1], 1.0), "power at {secs}");
        }
        assert!(near(weights_at(&r, frame(4.5))[0], 1.0));
    }

    #[test]
    fn a_punch_in_crossfades_ten_milliseconds_with_equal_gain_and_the_lower_clip_returns() {
        let r = resolve_clips(&[clip(1, 0.0, 10.0), clip(2, 4.0, 2.0)], &mix(false));
        assert!(near(r[1].fade_in_secs, 0.010) && near(r[1].fade_out_secs, 0.010));
        assert_eq!(
            (r[1].fade_in_tension, r[1].fade_in_crosses),
            (AUTO_PLAIN_CURVE, true)
        );
        assert_eq!(
            (r[1].fade_out_tension, r[1].fade_out_crosses),
            (AUTO_PLAIN_CURVE, true)
        );
        for secs in [4.0, 4.003, 4.005, 4.009] {
            let w = weights_at(&r, frame(secs));
            assert!(near(w[0] + w[1], 1.0), "gain at {secs}");
        }
        assert!(near(weights_at(&r, frame(5.0))[0], 0.0));
        assert!(near(weights_at(&r, frame(5.0))[1], 1.0));
        assert!(near(weights_at(&r, frame(6.5))[0], 1.0));
        assert!(near(weights_at(&r, frame(6.5))[1], 0.0));
    }

    /// The clip below follows the mirror of the top clip's own curve: a user's S-curve
    /// fades the lower clip out along the same S turned round (Bram, 2026-10-31).
    #[test]
    fn the_clip_below_follows_the_mirror_of_the_top_clips_curve() {
        let mut top = clip(2, 3.0, 4.0);
        top.fade_in = ClipFade {
            manual_secs: None,
            tension: Some(-0.5),
        };
        let r = resolve_clips(&[clip(1, 0.0, 4.0), top], &mix(false));
        assert_eq!(r[1].fade_in_tension, -0.5);
        for secs in [3.1, 3.25, 3.5, 3.75, 3.9] {
            let t = (secs - 3.0) as f32;
            let w = weights_at(&r, frame(secs));
            assert!(
                (w[1] - curve::sine_fade(t, -0.5)).abs() < 1e-3,
                "top at {secs}"
            );
            assert!(
                (w[0] - curve::sine_fade(1.0 - t, -0.5)).abs() < 2e-3,
                "below at {secs}"
            );
        }
    }

    #[test]
    fn a_fully_covered_clip_is_silent_and_still_listed() {
        let r = resolve_clips(&[clip(1, 2.0, 2.0), clip(2, 0.0, 8.0)], &mix(false));
        assert_eq!(r.len(), 2);
        assert!(r[0].fully_covered && !r[1].fully_covered);
        assert_eq!(r[0].above.len(), 1);
        // The top clip takes nothing from the covered one: no crossfade against it.
        assert!(!r[1].fade_in_crosses);
        for secs in [2.0, 3.0, 3.99] {
            assert_eq!(weights_at(&r, frame(secs))[0], 0.0);
        }
    }

    #[test]
    fn only_clips_heard_inside_the_punch_crossfades_above_are_removable() {
        // (clips bottom first as (start, length), the ids removable)
        type Case = (&'static [(f64, f64)], &'static [u64]);
        let table: [Case; 5] = [
            // Picks butting without the lead leave 20 ms heard.
            (&[(0.0, 10.0), (0.0, 5.0), (5.0, 5.0)], &[]),
            // Passes of one span stacked on each other.
            (&[(1.0, 3.0), (1.0, 3.0), (1.0, 3.0)], &[1, 2]),
            // Two picks meeting at a join (a 10 ms lead) hide the take under them.
            (&[(0.0, 10.0), (0.0, 5.0), (4.99, 5.01)], &[1]),
            (&[(0.0, 4.0), (2.0, 6.0)], &[]),
            (&[(0.0, 8.0), (2.0, 2.0)], &[]),
        ];
        for (clips, covered) in table {
            let inputs: Vec<ClipInput> = (1..)
                .zip(clips)
                .map(|(id, &(start, len))| clip(id, start, len))
                .collect();
            let r = resolve_clips(&inputs, &mix(false));
            assert_eq!(removable_ids(&r), covered, "{clips:?}");
        }
    }

    #[test]
    fn identical_placements_put_the_later_clip_on_top() {
        let r = resolve_clips(&[clip(1, 1.0, 3.0), clip(2, 1.0, 3.0)], &mix(false));
        assert!(r[0].fully_covered && !r[1].fully_covered);
        assert_eq!((r[1].fade_in_secs, r[1].fade_out_secs), (0.0, 0.0));
        let w = weights_at(&r, frame(2.0));
        assert_eq!((w[0], w[1]), (0.0, 1.0));
    }

    #[test]
    fn a_three_deep_stack_multiplies_the_complements() {
        // C (top) runs past B, so it crossfades with equal power; B lies inside A, so it
        // punches in with equal gain; the manual lengths only make the numbers easy.
        let mut c = clip(3, 2.0, 7.0);
        c.fade_in = manual(1.0);
        let mut b = clip(2, 1.0, 6.0);
        b.fade_in = manual(2.0);
        let r = resolve_clips(&[clip(1, 0.0, 12.0), b, c], &mix(false));
        assert_eq!(
            (r[2].fade_in_tension, r[2].fade_in_crosses),
            (AUTO_CROSSFADE_CURVE, true)
        );
        assert_eq!(
            (r[1].fade_in_tension, r[1].fade_in_crosses),
            (AUTO_PLAIN_CURVE, true)
        );
        let w = weights_at(&r, frame(2.5));
        let gb = r[1].envelope_at(frame(2.5) - r[1].start_frame);
        let gc = r[2].envelope_at(frame(2.5) - r[2].start_frame);
        // C's automatic curve is the sine (half way: sin 45 degrees), B's the line.
        assert!(near(gc, std::f32::consts::FRAC_1_SQRT_2) && near(gb, 0.75));
        assert!(near(w[2], gc));
        assert!(near(w[1], gb * (1.0 - gc * gc).sqrt()));
        assert!(near(w[0], (1.0 - gb) * (1.0 - gc * gc).sqrt()));
    }

    #[test]
    fn a_manual_fade_keeps_its_length_and_auto_recomputes() {
        let mut top = clip(2, 3.0, 4.0);
        top.fade_in = manual(0.25);
        let r = resolve_clips(&[clip(1, 0.0, 4.0), top], &mix(false));
        assert!(near(r[1].fade_in_secs, 0.25) && !r[1].fade_in_auto);
        // Reset to auto: the overlap length again; and none once nothing lies below.
        top.fade_in = ClipFade::default();
        let r = resolve_clips(&[clip(1, 0.0, 4.0), top], &mix(false));
        assert!(near(r[1].fade_in_secs, 1.0) && r[1].fade_in_auto);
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
        assert!(!r[0].fully_covered);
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
        // Cover the lower clip's side: a top clip without its punch-in fades (manual 0).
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
        // And the punch-in resolve of the same clips has the equal-gain fades.
        assert_eq!(r[1].fade_in_frames, 480);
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
            color_override: None,
            original_frames: None,
        }
    }

    fn placed(
        id: u64,
        start: f32,
        stretch: ClipStretch,
        length: crate::clip_placement::PlacementLength,
    ) -> crate::SampleClipInstance {
        crate::SampleClipInstance {
            id,
            sample_id: 1,
            placement: crate::clip_placement::Placement {
                start_beat: start,
                trim_start: 0.0,
                length,
            },
            fade_in: ClipFade::default(),
            fade_out: ClipFade::default(),
            gain_db: 0.0,
            stretch,
        }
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
        let ratio = at4[0].stretch_ratio(Some(100.0), &map);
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
        // Half the length, so a punch-in one second from the start.
        let over = placed(2, 1.0, ClipStretch::Ratio(0.5), follows());
        let resolved = resolve_track(&[under, over], &library, &TempoMap::flat(60.0), RATE, false);
        assert_eq!(resolved.len(), 2);
        assert_eq!(
            (resolved[1].fade_in_tension, resolved[1].fade_in_crosses),
            (AUTO_PLAIN_CURVE, true)
        );
        assert!((resolved[1].fade_in_secs - PUNCH_CROSSFADE_SECS as f32).abs() < 1e-6);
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
}
