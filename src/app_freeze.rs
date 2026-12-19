//! Freeze (`plans/20261027.SmoothPlayback.md` S2c1): a track plays a file
//! rendered from its own signal instead of its plugins. The engine halves
//! are `audio::track_render` (the render) and `audio::frozen` (the player);
//! this file is the session side: the menu actions, the modal render with
//! its edit generation, the decoded-buffer cache undo reads from, the
//! republish after a tempo or rate change, and the project file's block.
//!
//! The file is `<frozen dir>/<track id>-<render>.wav`, and `FreezeState::dir`
//! says where that is: a per-process scratch folder for an unsaved project,
//! `<project dir>/frozen` once one is opened or saved. A save brings every
//! file a track or an undo step names into the project (moved out of the
//! scratch folder, copied out of another project's), sweeps the ones nothing
//! names, and points `dir` at the project. Freeze and Unfreeze act on the
//! menu's whole selection as one render and one undo step.

use crate::app_state::{Severity, StatusAction};
use crate::project::pieces::PieceName;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use crate::app_clips::SelectedMember;
use crate::app_undo::{
    chain_fingerprint, hash_midi_clip, hash_plugin_state, placement_key, AutomatedCells,
};
use crate::audio::{self, AudioBuffer, FrozenAudio, RenderError, RenderProgress, TapPoint};
use crate::decoded_audio::DecodedAudioCache;
use crate::editor_window::EditorWindow;
use crate::lane_owner::LaneOwner;
use crate::load_safety::LoadWarnings;
use crate::lock::LockIgnorePoison;
use crate::parameters::{ParameterId, ParameterOwner};
use crate::platform::fs::{copy_atomic, Durability};
use crate::{project, Frozen, RouteTarget, SlimphonicApp, TrackKind};

/// What the track menu asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FreezeAction {
    /// The instrument only; the effects stay live.
    Freeze,
    /// The instrument and its effects.
    FreezeWithEffects,
    Unfreeze,
    /// Render again on the same tap: the sources changed since the freeze.
    Refreeze,
    /// Bake the instrument's sound into a sample clip; the effects stay
    /// (`app_bake.rs`).
    Bake,
    /// Bake the sound through the effects, which are removed.
    BakeWithEffects,
}

/// Instrument, Sample and Recording tracks can be frozen; Bus, Group, Reference,
/// Automation and Midi tracks have no signal of their own to render.
pub(crate) fn can_freeze(kind: TrackKind) -> bool {
    kind.can_render_into_a_file()
}

/// The Status bar line for an edit a frozen track refuses.
pub(crate) fn unfreeze_to_edit_message(track_name: &str) -> String {
    format!("Unfreeze {track_name} to edit it")
}

/// Whether `locks` refuses an edit of `piece`; if so `status` names the holder, with "Take over…".
/// Free of the app, so a loop over `self.links` may post it.
pub(crate) fn refuse_held(
    status: &mut crate::app_state::StatusLine,
    locks: &crate::collab::locks::MyLocks,
    piece: PieceName,
) -> bool {
    let held = locks.edit_refusal(piece);
    if let Some(text) = &held {
        let action = Some(StatusAction::TakeOver(piece));
        status.post_with(Severity::Warn, text.clone(), action);
    }
    held.is_some()
}

impl SlimphonicApp {
    /// Whether track `idx` is frozen; if so the Status bar says why an edit
    /// was refused. Only what is not the Lane's (an input connect, a MIDI claim) asks here
    /// directly; a Lane edit asks `refuse_lane_edit`.
    pub(crate) fn refuse_if_frozen(&mut self, idx: usize) -> bool {
        let Some(track) = self.tracks.get(idx).filter(|t| t.is_frozen()) else {
            return false;
        };
        self.status.warn(unfreeze_to_edit_message(&track.name));
        true
    }

    /// The read-only notice that replaces `which` when its plugin is frozen:
    /// a frozen track's instrument and MIDI effects (they play before it),
    /// and the audio effects of a track frozen with them (a dry freeze leaves
    /// those live and editable).
    pub(crate) fn frozen_editor_notice(&self, which: EditorWindow) -> Option<String> {
        let (track, what, locked) = match which {
            EditorWindow::Instrument(id) => {
                let track = self.tracks.iter().find(|t| t.id == id)?;
                (track, "instrument", track.is_frozen())
            }
            EditorWindow::Effect(id) => {
                let (track, role) = self.tracks.iter().find_map(|t| {
                    let chain = t
                        .track
                        .effect_chains()
                        .into_iter()
                        .find(|c| c.find(id).is_some())?;
                    Some((t, chain.role()))
                })?;
                match role {
                    crate::effects::EffectRole::Audio => {
                        (track, "effects", track.is_frozen_with_effects())
                    }
                    crate::effects::EffectRole::Midi => (track, "MIDI effects", track.is_frozen()),
                }
            }
            _ => return None,
        };
        locked.then(|| {
            format!(
                "{} is frozen. Unfreeze it from the track menu to edit its {what}.",
                track.name
            )
        })
    }

    /// Whether the Lane of track `idx` may not be edited here: another installation holds it
    /// (its text goes to the Status bar), or the track is frozen. Every edit of a track's name,
    /// colour or placed clips asks here.
    pub(crate) fn refuse_lane_edit(&mut self, idx: usize) -> bool {
        self.refuse_if_lane_held(idx) || self.refuse_if_frozen(idx)
    }

    /// Whether another installation holds the Lane of track `idx`; if so the Status bar names
    /// it. For the Lane edits a frozen track still allows (its name and colour).
    pub(crate) fn refuse_if_lane_held(&mut self, idx: usize) -> bool {
        match self.tracks.get(idx).map(|t| t.id) {
            Some(id) => self.refuse_if_held(PieceName::Lane(id)),
            None => false,
        }
    }

    /// Whether another installation holds `piece`; if so the Status bar names it.
    pub(crate) fn refuse_if_held(&mut self, piece: PieceName) -> bool {
        refuse_held(&mut self.status, &self.save.locks, piece)
    }

    /// The edit gate of whoever holds a placement: a track's Lane, or the Song for the tempo
    /// row (its clips are Song data).
    pub(crate) fn refuse_owner_edit(&mut self, owner: &LaneOwner) -> bool {
        let held = self
            .owner_piece(owner)
            .is_some_and(|p| self.refuse_if_held(p));
        held || matches!(owner, LaneOwner::Track(i) if self.refuse_if_frozen(*i))
    }

    /// Whether another installation holds library clip `clip`; if so the Status bar names it.
    /// A tempo clip is Song data, not a Clip piece.
    pub(crate) fn refuse_clip_edit(&mut self, clip: crate::ClipRef) -> bool {
        self.refuse_if_held(self.clip_piece(clip))
    }

    /// `refuse_clip_edit` for deleting library clip `clip`, which also removes every placement
    /// of it: the Lane of each track that places it, the Song for the tempo row, a MIDI clip's
    /// piece for its own automation lane. Only a hold counts: a frozen track's placements go.
    pub(crate) fn refuse_clip_delete(&mut self, clip: crate::ClipRef) -> bool {
        if self.refuse_clip_edit(clip) {
            return true;
        }
        let lanes = |placed: &dyn Fn(&crate::Track) -> bool| -> Vec<PieceName> {
            (self.tracks.iter().filter(|t| placed(t)))
                .map(|t| PieceName::Lane(t.id))
                .collect()
        };
        let pieces = match clip {
            crate::ClipRef::Midi(id) => {
                lanes(&|t| t.midi_instances.iter().any(|i| i.midi_id == id))
            }
            crate::ClipRef::Sample(id) => {
                lanes(&|t| t.sample_instances.iter().any(|i| i.sample_id == id))
            }
            crate::ClipRef::Automation(id) => (self.all_automation_instances())
                .filter(|(_, inst)| inst.clip_id == id)
                .filter_map(|(owner, _)| match owner {
                    LaneOwner::MidiLane { midi_clip_id, .. } => Some(PieceName::Clip(midi_clip_id)),
                    owner => self.owner_piece(&owner),
                })
                .collect(),
        };
        pieces.into_iter().any(|piece| self.refuse_if_held(piece))
    }

    /// The piece that owns clip `clip`: its own, or the Song for a tempo clip.
    pub(crate) fn clip_piece(&self, clip: crate::ClipRef) -> PieceName {
        match clip {
            crate::ClipRef::Automation(id)
                if (self.automation_library.iter()).any(|c| c.id == id && c.is_tempo()) =>
            {
                PieceName::Song
            }
            crate::ClipRef::Midi(id)
            | crate::ClipRef::Sample(id)
            | crate::ClipRef::Automation(id) => PieceName::Clip(id),
        }
    }

    /// Whether another installation holds any Clip piece (the first found is named): for a
    /// sort, which rewrites the order of every clip.
    pub(crate) fn refuse_if_any_clip_held(&mut self) -> bool {
        let locks = &self.save.locks;
        let held = (locks.others.keys().chain(&locks.diverged))
            .find(|p| matches!(p, PieceName::Clip(_)))
            .copied();
        held.is_some_and(|piece| self.refuse_if_held(piece))
    }

    /// The items of an action over several lanes that it may act on, `owner` saying whose lane
    /// each sits on: those no other installation holds. A frozen lane among them refuses the
    /// whole action when `frozen_refuses`. Some held: the rest stay and the Status bar says
    /// `Skipped <first> (held by <host>)` or `Skipped <first> and <n> more (held by others)`;
    /// all held: none stay and it says `edit_refusal`'s text.
    pub(crate) fn editable_of<T>(
        &mut self,
        items: Vec<T>,
        owner: impl Fn(&T) -> LaneOwner,
        frozen_refuses: bool,
    ) -> Vec<T> {
        let frozen = |i: &T| matches!(owner(i), LaneOwner::Track(t) if self.refuse_if_frozen(t));
        if frozen_refuses && items.iter().any(frozen) {
            return Vec::new();
        }
        // The owners that another installation holds, each once, with their piece.
        let mut held: Vec<(LaneOwner, PieceName)> = Vec::new();
        let free: Vec<T> = (items.into_iter())
            .filter(|item| {
                let o = owner(item);
                let piece = (self.owner_piece(&o)).filter(|p| self.save.locks.refuses(*p));
                if let Some(piece) = piece.filter(|_| !held.iter().any(|h| h.0 == o)) {
                    held.push((o, piece));
                }
                piece.is_none()
            })
            .collect();
        let Some(&(first, piece)) = held.first() else {
            return free;
        };
        let name = match first {
            LaneOwner::Track(i) => self.tracks[i].name.clone(),
            _ => "the tempo row".to_string(),
        };
        let line = match (free.is_empty(), held.len()) {
            (true, _) => {
                self.refuse_if_held(piece);
                return free;
            }
            // A freed piece that stayed unwritten has no holder to name.
            (false, 1) => match self.save.locks.others.get(&piece) {
                Some(host) => format!("Skipped {name} (held by {host})"),
                None => format!("Skipped {name} (your change to it is not saved)"),
            },
            (false, n) => format!("Skipped {name} and {} more (held by others)", n - 1),
        };
        self.status.warn(line);
        free
    }

    /// The piece that owns the placements of `owner`: a track's Lane, or the Song for the tempo
    /// row (its clips are Song data).
    pub(crate) fn owner_piece(&self, owner: &LaneOwner) -> Option<PieceName> {
        match owner {
            LaneOwner::Track(i) => self.tracks.get(*i).map(|t| PieceName::Lane(t.id)),
            LaneOwner::TempoRow => Some(PieceName::Song),
            LaneOwner::MidiLane { .. } => None,
        }
    }

    /// `editable_of` for the selected placements.
    pub(crate) fn editable(&mut self, members: Vec<SelectedMember>) -> Vec<SelectedMember> {
        self.editable_of(members, |m| m.0, true)
    }

    /// `editable_of` for track indices: a frozen track may still be renamed and coloured.
    pub(crate) fn editable_tracks(&mut self, targets: Vec<usize>) -> Vec<usize> {
        self.editable_of(targets, |&i| LaneOwner::Track(i), false)
    }
}

/// How long the file may run past the song's end when a load checks `frames`:
/// a wet freeze rings out.
const TAIL_ALLOWANCE_SECS: f64 = 30.0;

/// What a render run is for; the stems are rendered the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunPurpose {
    Freeze,
    Refreeze,
    /// `app_bake.rs`: the result replaces the track's sound for good.
    Bake,
}

impl RunPurpose {
    fn noun(self) -> &'static str {
        match self {
            RunPurpose::Bake => "Bake",
            _ => "Freeze",
        }
    }

    fn lower(self) -> &'static str {
        match self {
            RunPurpose::Bake => "bake",
            _ => "freeze",
        }
    }

    fn gerund(self) -> &'static str {
        match self {
            RunPurpose::Bake => "Baking",
            _ => "Freezing",
        }
    }
}

/// A freeze render in progress, behind the modal dialog.
pub(crate) struct FreezeRun {
    pub(crate) purpose: RunPurpose,
    /// The tracks in the order their stems were asked for.
    pub(crate) tracks: Vec<(u64, String)>,
    /// Each track's tap, in the same order.
    pub(crate) taps: Vec<TapPoint>,
    /// A Refreeze or a Bake: the frozen tracks that play their plugins for
    /// the run.
    live: Vec<u64>,
    progress: Arc<RenderProgress>,
    /// `change_key` when the render began: an edit made meanwhile
    /// changes it, and the result is then thrown away.
    generation: u64,
    end_beats: f64,
    /// The song's tempo map when the render began: the crop reads song time through it.
    pub(crate) map: crate::tempo_map::TempoMap,
    pub(crate) meter_denominator: u32,
    /// Whether the plugins were switched to their offline mode.
    offline_plugins: bool,
    cancelling: bool,
}

impl FreezeRun {
    fn names(&self) -> String {
        match self.tracks.as_slice() {
            [(_, name)] => name.clone(),
            many => format!("{} tracks", many.len()),
        }
    }
}

/// What was last published for a track, so a changed input is noticed.
struct Published {
    /// The handle's address: a track brought back by undo has a new one.
    handle: usize,
    render: u32,
    rate: u32,
    start_sample: u64,
}

/// The freeze run, the decoded buffers and what the engine was given.
pub(crate) struct FreezeState {
    run: Option<FreezeRun>,
    /// The read-only notice shown in place of a frozen track's editor.
    pub(crate) notice: Option<String>,
    /// Decoded frozen audio by `(track id, render)`, with the device rate it
    /// was resampled to. Kept while a track or an undo step names it.
    cache: DecodedAudioCache<(u64, u32)>,
    /// Files decoded so far (tests: undo and redo must not add to it).
    decodes: usize,
    published: HashMap<u64, Published>,
    /// Where an unsaved project's frozen files go (its hidden folder's `frozen/`), or where
    /// they were before a Save As moved them.
    scratch: PathBuf,
    /// Where the open project's frozen files are now: `scratch`, or
    /// `<project dir>/frozen`.
    pub(crate) dir: PathBuf,
    /// The `change_key` the stale pass last ran for.
    stale_checked: Option<u64>,
}

impl FreezeState {
    /// `scratch` is the `frozen` folder of the unsaved project's hidden folder.
    pub(crate) fn new(scratch: PathBuf) -> Self {
        Self {
            run: None,
            notice: None,
            cache: DecodedAudioCache::default(),
            decodes: 0,
            published: HashMap::new(),
            dir: scratch.clone(),
            scratch,
            stale_checked: None,
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.run.is_some()
    }

    /// A new unsaved project's hidden folder: its frozen files go there.
    pub(crate) fn set_scratch(&mut self, scratch: PathBuf) {
        self.dir = scratch.clone();
        self.scratch = scratch;
    }

    /// Track `id` no longer has a freeze the engine was given.
    pub(crate) fn forget_published(&mut self, id: u64) {
        self.published.remove(&id);
    }
}

impl Drop for FreezeState {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.scratch);
        // The hidden folder only if nothing else is in it.
        if let Some(parent) = self.scratch.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
}

fn file_name(track_id: u64, render: u32) -> String {
    format!("{track_id}-{render}.wav")
}

/// `<u64>-<u32>.wav` exactly as `file_name` writes it.
fn parse_file_name(name: &str) -> Option<(u64, u32)> {
    let (id, render) = name.strip_suffix(".wav")?.split_once('-')?;
    let key = (id.parse().ok()?, render.parse().ok()?);
    (file_name(key.0, key.1) == name).then_some(key)
}

/// Whether two paths are one file (a re-save onto its own folder).
fn same_file(a: &Path, b: &Path) -> bool {
    a == b
        || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// Cached frozen audio past this many bytes earns a Status bar warning.
const DECODED_MEMORY_WARNING_BYTES: u64 = 1 << 30;

/// The warning for `bytes` of decoded frozen and clip audio held in memory, if it is
/// past one GiB.
pub(crate) fn decoded_memory_warning(bytes: u64) -> Option<String> {
    (bytes > DECODED_MEMORY_WARNING_BYTES).then(|| {
        format!(
            "Decoded audio uses {:.1} GB of memory; unfreeze tracks or remove clips you no longer need.",
            bytes as f64 / (1u64 << 30) as f64
        )
    })
}

fn tap_to_str(tap: TapPoint) -> &'static str {
    match tap {
        TapPoint::Wet => "wet",
        _ => "dry",
    }
}

pub(crate) fn frozen_to_data(f: &Frozen) -> project::FrozenData {
    project::FrozenData {
        render: f.render,
        tap: tap_to_str(f.tap).to_string(),
        start_beat: f.start_beat,
        frames: f.frames,
        sample_rate: f.sample_rate,
        meter_denominator: f.meter_denominator,
        song_end_beats: f.song_end_beats,
        song_end_secs: f.song_end_secs,
        stale: Some(f.stale),
    }
}

/// A file's freeze block checked on its own numbers, before any file is
/// touched. The reason it is refused, if it is.
pub(crate) fn frozen_from_data(d: &project::FrozenData) -> Result<Frozen, String> {
    let tap = match d.tap.as_str() {
        "dry" => TapPoint::Dry,
        "wet" => TapPoint::Wet,
        other => return Err(format!("unknown tap '{other}'")),
    };
    if d.sample_rate == 0 {
        return Err("a sample rate of 0".to_string());
    }
    if !d.song_end_secs.is_finite() || d.song_end_secs <= 0.0 {
        return Err("an unusable song length".to_string());
    }
    if !d.start_beat.is_finite() || d.start_beat < 0.0 {
        return Err("an unusable start".to_string());
    }
    if !d.song_end_beats.is_finite() || d.song_end_beats < 0.0 {
        return Err("an unusable song end".to_string());
    }
    let Some(stale) = d.stale else {
        return Err("no stale flag".to_string());
    };
    if d.meter_denominator == 0 || d.frames == 0 {
        return Err("an empty render".to_string());
    }
    if d.frames > max_frames(d) {
        return Err(format!("{} frames, more than the song can hold", d.frames));
    }
    Ok(Frozen {
        render: d.render,
        tap,
        start_beat: d.start_beat,
        frames: d.frames,
        sample_rate: d.sample_rate,
        meter_denominator: d.meter_denominator,
        song_end_beats: d.song_end_beats,
        song_end_secs: d.song_end_secs,
        stale,
        stale_why: String::new(),
        baseline: None,
    })
}

/// The most frames a render of that song can have: its end plus a ring-out
/// allowance, at the file's rate.
fn max_frames(d: &project::FrozenData) -> u64 {
    let secs = d.song_end_secs + TAIL_ALLOWANCE_SECS;
    (secs * d.sample_rate as f64).ceil() as u64
}

/// `(channels, sample rate, frames)` of one of our own float WAV renders,
/// from its header and the file's length, without reading the audio.
fn read_render_header(path: &Path) -> Result<(u16, u32, u64), String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).map_err(|e| format!("cannot be opened: {e}"))?;
    let len = file
        .metadata()
        .map_err(|e| format!("cannot be read: {e}"))?
        .len();
    let found = wav_meta::riff::chunks(&mut file).map_err(|e| e.to_string())?;
    let (Some(fmt), Some(data)) = (found.find(b"fmt "), found.find(b"data")) else {
        return Err("is not a WAV file".to_string());
    };
    let mut f = [0u8; 8];
    file.seek(SeekFrom::Start(fmt.offset + 2))
        .and_then(|_| file.read_exact(&mut f))
        .map_err(|e| format!("cannot be read: {e}"))?;
    let channels = u16::from_le_bytes([f[0], f[1]]);
    let rate = u32::from_le_bytes([f[2], f[3], f[4], f[5]]);
    let frame_bytes = 4 * channels.max(1) as u64;
    // The file's length, not the header's data size: a render cut short
    // keeps the frames it has.
    Ok((
        channels,
        rate,
        len.saturating_sub(data.offset) / frame_bytes,
    ))
}

/// Where the song in `dir` keeps its frozen files on this machine, never in the song folder.
pub(crate) fn frozen_dir_of(dir: &Path, project_id: u64) -> PathBuf {
    project::pieces::machine_folder_or_temp(dir, project_id).join("frozen")
}

impl SlimphonicApp {
    /// Where this project's frozen files live.
    fn frozen_dir(&self) -> PathBuf {
        self.freeze.dir.clone()
    }

    /// Frozen files now live in this machine's folder of the song in `project_dir` (an open).
    pub(crate) fn point_frozen_dir_at(&mut self, project_dir: &Path) {
        self.freeze.dir = frozen_dir_of(project_dir, self.save.project_id);
    }

    pub(crate) fn frozen_path(&self, track_id: u64, render: u32) -> PathBuf {
        self.frozen_dir().join(file_name(track_id, render))
    }

    /// The next free render number for a track: past every file in the
    /// folder and every buffer the cache still holds.
    fn next_render_number(&self, dir: &Path, track_id: u64) -> u32 {
        let prefix = format!("{track_id}-");
        let on_disk = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                name.strip_prefix(&prefix)?
                    .strip_suffix(".wav")?
                    .parse::<u32>()
                    .ok()
            });
        let cached = self
            .freeze
            .cache
            .keys()
            .filter(|(id, _)| *id == track_id)
            .map(|(_, render)| *render);
        on_disk.chain(cached).max().map_or(1, |n| n + 1)
    }

    /// A track menu entry on the menu's targets, applied after the row loop.
    pub(crate) fn apply_freeze_action(&mut self, track_ids: &[u64], action: FreezeAction) {
        match action {
            FreezeAction::Freeze => self.begin_freeze(track_ids, TapPoint::Dry),
            FreezeAction::FreezeWithEffects => self.begin_freeze(track_ids, TapPoint::Wet),
            FreezeAction::Unfreeze => self.unfreeze_tracks(track_ids),
            FreezeAction::Refreeze => self.begin_refreeze(track_ids),
            FreezeAction::Bake => self.begin_bake(track_ids, TapPoint::Dry),
            FreezeAction::BakeWithEffects => self.begin_bake(track_ids, TapPoint::Wet),
        }
    }

    /// Stops playback and starts rendering the dry or wet signal of every
    /// freezable, not yet frozen track in `track_ids` over the whole song,
    /// in one pass behind the modal dialog. A render that cannot start says
    /// why in the Status bar.
    pub(crate) fn begin_freeze(&mut self, track_ids: &[u64], tap: TapPoint) {
        let tracks = self
            .tracks
            .iter()
            .filter(|t| track_ids.contains(&t.id) && can_freeze(t.kind) && !t.is_frozen())
            .map(|t| (t.id, t.name.clone(), tap))
            .collect();
        self.begin_freeze_run(tracks, RunPurpose::Freeze);
    }

    /// Freeze again, on each one's own tap, for every stale frozen track in
    /// `track_ids`. The run hears the plugins, not the files.
    pub(crate) fn begin_refreeze(&mut self, track_ids: &[u64]) {
        let tracks = self
            .tracks
            .iter()
            .filter(|t| track_ids.contains(&t.id) && t.is_frozen_stale())
            .filter_map(|t| Some((t.id, t.name.clone(), t.frozen.as_ref()?.tap)))
            .collect();
        self.begin_freeze_run(tracks, RunPurpose::Refreeze);
    }

    /// Says "<plugin> is missing" (or "<plugin> crashed", a sandboxed one
    /// whose process died) and returns true if a track in `track_ids` has a
    /// plugin that is not running (instrument or effect): a render would bake
    /// the silence or the dry signal into the file. A frozen track still
    /// plays the file it has.
    pub(crate) fn refuse_for_missing_plugin(&mut self, track_ids: &[u64]) -> bool {
        let not_running = |slot: &crate::effects::EffectSlot| match &slot.missing {
            Some(m) => Some(format!("{} is missing", m.display_name)),
            None => slot
                .failure()
                .map(|f| format!("{} {}", slot.display_name, f.describe())),
        };
        let refusal = self
            .tracks
            .iter()
            .filter(|t| track_ids.contains(&t.id))
            .find_map(|t| {
                t.slot
                    .missing()
                    .map(|m| format!("{} is missing", m.display_name))
                    .or_else(|| {
                        let name = &t.slot.handle()?.display_name;
                        let failure = t.track.instrument_failure()?;
                        Some(format!("{name} {}", failure.describe()))
                    })
                    .or_else(|| t.track.effect_slots().iter().find_map(|s| not_running(s)))
            });
        match refusal {
            Some(refusal) => {
                self.status.warn(refusal);
                true
            }
            None => false,
        }
    }

    pub(crate) fn begin_freeze_run(
        &mut self,
        tracks: Vec<(u64, String, TapPoint)>,
        purpose: RunPurpose,
    ) {
        if self.freeze.run.is_some() {
            return;
        }
        if let Some(reason) = self.export_blocked_reason() {
            self.status
                .warn(reason.replace("exporting", purpose.gerund().to_lowercase().as_str()));
            return;
        }
        if tracks.is_empty() {
            return;
        }
        let ids: Vec<u64> = tracks.iter().map(|(id, _, _)| *id).collect();
        if self.refuse_for_missing_plugin(&ids) {
            return;
        }
        let end_beats = self.song_length_beats() as f64;
        if end_beats <= 0.0 {
            self.status.warn(format!(
                "Nothing to {}: the song is empty.",
                purpose.lower()
            ));
            return;
        }
        if self.audio.is_none() {
            self.status.warn("There is no audio engine to render with.");
            return;
        }
        self.stop_all();
        // Pinned windows hide too and come back, pinned, when the run ends.
        self.close_editors_for_render();
        let live = if purpose == RunPurpose::Freeze {
            Vec::new()
        } else {
            self.make_tracks_live(&tracks)
        };
        let render_note = self.finish_pending_clip_renders();
        let prep = self.prepare_render();
        let dir = self.frozen_dir();
        let taps: Vec<(u64, TapPoint)> = tracks.iter().map(|(id, _, tap)| (*id, *tap)).collect();
        let started = std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Could not create {}: {e}", dir.display()))
            .and_then(|()| {
                self.begin_render_on_project_map(|audio| {
                    audio.begin_track_render(
                        taps.clone(),
                        end_beats,
                        audio::render_temp_dir(&dir),
                        prep.paced_by,
                    )
                })
                .expect("checked above")
            });
        match started {
            Ok(progress) => {
                self.freeze.run = Some(FreezeRun {
                    purpose,
                    tracks: tracks
                        .iter()
                        .map(|(id, name, _)| (*id, name.clone()))
                        .collect(),
                    taps: taps.iter().map(|(_, tap)| *tap).collect(),
                    live,
                    progress,
                    // After the plugins went offline: that switch is not an edit.
                    generation: self.change_key(),
                    end_beats,
                    map: self.project_map(),
                    meter_denominator: self.time_sig_den,
                    offline_plugins: true,
                    cancelling: false,
                });
                if render_note.is_some() {
                    self.status
                        .set(crate::app_state::Severity::Warn, render_note);
                }
            }
            Err(e) => {
                self.restore_after_render();
                self.refresh_frozen_audio();
                self.status.error(e);
            }
        }
    }

    /// A Refreeze's or a Bake's start: each frozen track plays its plugins
    /// instead of its file, its chain switch as it is (a wet freeze never
    /// changes it). The ids.
    fn make_tracks_live(&mut self, tracks: &[(u64, String, TapPoint)]) -> Vec<u64> {
        let mut live = Vec::new();
        for (id, _, _) in tracks {
            let Some(track) = self.tracks.iter().find(|t| t.id == *id) else {
                continue;
            };
            if !track.is_frozen() {
                continue;
            }
            track.track.set_frozen(None);
            self.freeze.published.remove(id);
            live.push(*id);
        }
        live
    }

    /// Tests: counts the edits made so far as part of the render's input,
    /// standing for a change the change key cannot see.
    #[cfg(test)]
    pub(crate) fn accept_edits_in_render(&mut self) {
        let now = self.change_key();
        if let Some(run) = &mut self.freeze.run {
            run.generation = now;
        }
    }

    /// Once a frame: finishes the render when the engine reports its end.
    pub(crate) fn poll_freeze(&mut self) {
        let Some(run) = self.freeze.run.take() else {
            return;
        };
        let Some(ended) = self.audio.as_mut().and_then(|audio| audio.end_render()) else {
            self.freeze.run = Some(run);
            return;
        };
        // Judged before the plugins leave their offline mode.
        let edited = self.change_key() != run.generation;
        let Some(end) = self.reopen_after_render(ended, run.offline_plugins) else {
            return;
        };
        if let Some(e) = &end.stream_error {
            self.status
                .error(format!("The audio device could not be reopened: {e}"));
        }
        let lost = end.lost_blocks();
        let bad_audio = end.bad_audio_blocks();
        let message = match end.result {
            Err(RenderError::Cancelled) => format!("{} cancelled.", run.purpose.noun()),
            Err(RenderError::Failed(why)) => format!("{} failed: {why}", run.purpose.noun()),
            Ok(rendered) => {
                let message = if edited {
                    format!(
                        "{} of {} discarded: the project changed while it rendered.",
                        run.purpose.noun(),
                        run.names()
                    )
                } else if run.purpose == RunPurpose::Bake {
                    self.finish_bake(&run, &rendered.stems)
                } else {
                    self.finish_freeze(&run, &rendered.stems)
                };
                rendered.remove_files();
                let mut message = message;
                if lost > 0 && !edited {
                    message = format!(
                        "{message} ({lost} blocks were lost while rendering; {} again.)",
                        run.purpose.lower()
                    );
                }
                if bad_audio > 0 && !edited {
                    message = format!(
                        "{message} (A plugin produced invalid audio while rendering; it was silenced.)"
                    );
                }
                message
            }
        };
        self.status.error(message);
        if !run.live.is_empty() {
            // A Refreeze or Bake that made nothing new plays the old file again.
            self.refresh_frozen_audio();
        }
    }

    /// Crops each finished stem into its frozen file and freezes the tracks
    /// on them, all in one undo step. The Status-bar line. A stem belongs to
    /// the track at `number - 1` of the run (`begin_track_render` numbers
    /// the stems in the order it was given).
    fn finish_freeze(&mut self, run: &FreezeRun, stems: &[audio::RenderedStem]) -> String {
        let mut ready: Vec<(u64, String, Frozen)> = Vec::new();
        let mut silent: Vec<String> = Vec::new();
        let mut failed: Vec<String> = Vec::new();
        for (index, (id, name)) in run.tracks.iter().enumerate() {
            let Some(stem) = stems.iter().find(|s| s.number == index + 1) else {
                failed.push(format!("Freeze of {name} failed: the render made no file."));
                continue;
            };
            match self.crop_and_cache(run, index, *id, &stem.path) {
                Ok(Some(frozen)) => ready.push((*id, name.clone(), frozen)),
                Ok(None) => silent.push(name.clone()),
                Err(e) => failed.push(format!("Freeze of {name} failed: {e}")),
            }
        }
        if !ready.is_empty() {
            self.push_app_undo();
            for (id, _, frozen) in &ready {
                if let Some(track) = self.tracks.iter_mut().find(|t| t.id == *id) {
                    track.frozen = Some(frozen.clone());
                }
            }
            let ids: Vec<u64> = ready.iter().map(|(id, ..)| *id).collect();
            self.take_baselines(&ids);
            self.refresh_frozen_audio();
            self.prune_decoded_caches(None);
        }
        let froze = match ready.as_slice() {
            [] => None,
            [(_, name, _)] => Some(format!("Froze {name}")),
            many => Some(format!("Froze {} tracks", many.len())),
        };
        let silent_line = match (silent.as_slice(), &froze) {
            ([], _) => None,
            (names, None) => Some(format!(
                "Nothing to freeze: {} {} silent",
                names.join(", "),
                if names.len() == 1 { "is" } else { "are" }
            )),
            (names, Some(_)) => Some(format!(
                "{} {} silent",
                names.join(", "),
                if names.len() == 1 { "is" } else { "are" }
            )),
        };
        let mut message = match (froze, silent_line) {
            (Some(f), Some(s)) => format!("{f}; {s}."),
            (Some(f), None) => format!("{f}."),
            (None, Some(s)) => format!("{s}."),
            (None, None) => String::new(),
        };
        for line in failed {
            if !message.is_empty() {
                message.push(' ');
            }
            message.push_str(&line);
        }
        if let Some(warning) = self.decoded_memory_line() {
            message.push(' ');
            message.push_str(&warning);
        }
        message
    }

    /// One stem cropped into the next frozen file of track `id`, decoded
    /// into the cache. `None` when the track was silent.
    fn crop_and_cache(
        &mut self,
        run: &FreezeRun,
        index: usize,
        id: u64,
        stem: &Path,
    ) -> Result<Option<Frozen>, String> {
        let dir = self.frozen_dir();
        let render = self.next_render_number(&dir, id);
        let dest = dir.join(file_name(id, render));
        let Some(out) =
            audio::crop_track_render(stem, &dest, &run.map, run.meter_denominator, 0.0)?
        else {
            return Ok(None);
        };
        let Some(rate) = self.audio.as_ref().map(|a| a.sample_rate) else {
            let _ = std::fs::remove_file(&dest);
            return Err("there is no audio engine".to_string());
        };
        let buffer = match self.read_frozen_file(&dest, rate) {
            Ok(buffer) => buffer,
            Err(e) => {
                let _ = std::fs::remove_file(&dest);
                return Err(format!("the file could not be read back: {e}"));
            }
        };
        if !self.tracks.iter().any(|t| t.id == id) {
            let _ = std::fs::remove_file(&dest);
            return Err("the track is gone".to_string());
        }
        self.freeze.decodes += 1;
        self.freeze.cache.insert((id, render), rate, buffer);
        Ok(Some(Frozen {
            render,
            tap: run.taps[index],
            start_beat: out.start_beat,
            frames: out.frames,
            sample_rate: out.sample_rate,
            meter_denominator: out.meter_denominator,
            song_end_beats: run.end_beats,
            song_end_secs: run.map.seconds_at(run.end_beats),
            stale: false,
            stale_why: String::new(),
            baseline: None,
        }))
    }

    /// Back to the plugins for every frozen track in `track_ids`, one undo
    /// step. The files stay for undo.
    pub(crate) fn unfreeze_tracks(&mut self, track_ids: &[u64]) {
        let names: Vec<String> = self
            .tracks
            .iter()
            .filter(|t| track_ids.contains(&t.id) && t.is_frozen())
            .map(|t| t.name.clone())
            .collect();
        if names.is_empty() {
            return;
        }
        self.push_app_undo();
        for track in &mut self.tracks {
            if track_ids.contains(&track.id) {
                track.frozen = None;
            }
        }
        self.status.info(match names.as_slice() {
            [name] => format!("Unfroze {name}."),
            many => format!("Unfroze {} tracks.", many.len()),
        });
        self.refresh_frozen_audio();
    }

    /// The decoded buffer for a freeze at `rate`: from the cache, else
    /// decoded from its file (and cached).
    fn frozen_buffer(
        &mut self,
        track_id: u64,
        render: u32,
        rate: u32,
    ) -> Result<Arc<AudioBuffer>, String> {
        if let Some(buffer) = self.freeze.cache.get(&(track_id, render), rate) {
            return Ok(buffer.clone());
        }
        let path = self.frozen_path(track_id, render);
        let buffer = self
            .read_frozen_file(&path, rate)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        self.freeze.decodes += 1;
        self.freeze
            .cache
            .insert((track_id, render), rate, buffer.clone());
        Ok(buffer)
    }

    /// A frozen file decoded at `rate`. Invalid samples in it (a swapped-in file; the freeze
    /// itself writes none) were replaced with silence at decode: the Status bar names the file.
    fn read_frozen_file(&mut self, path: &Path, rate: u32) -> Result<Arc<AudioBuffer>, String> {
        let (buffer, invalid) = audio::load_resampled(path, rate, None)?;
        if invalid > 0 {
            self.status
                .warn(audio::invalid_samples_warning(path, invalid));
        }
        Ok(buffer)
    }

    /// Once a frame and after every restore: makes the engine's frozen
    /// players match the tracks' `frozen` fields at the device rate and
    /// tempo, re-resampling after a rate change and recomputing the start
    /// sample after a tempo change. Nothing happens while nothing changed.
    pub(crate) fn refresh_frozen_audio(&mut self) {
        let Some(rate) = self.audio.as_ref().map(|a| a.sample_rate) else {
            return;
        };
        let map = self.played_map();
        let song = crate::tempo_map::SongClock::new(&map, rate as f64);
        for idx in 0..self.tracks.len() {
            let (id, handle) = (self.tracks[idx].id, self.tracks[idx].track.clone());
            // A Refreeze is rendering this track's plugins; its old file stays out.
            if self
                .freeze
                .run
                .as_ref()
                .is_some_and(|run| run.live.contains(&id))
            {
                continue;
            }
            let handle_key = Arc::as_ptr(&handle) as usize;
            let Some(frozen) = self.tracks[idx].frozen.clone() else {
                if self.freeze.published.remove(&id).is_some() {
                    handle.set_frozen(None);
                }
                continue;
            };
            let start_sample = song.frame_at_beat(frozen.start_beat).max(0) as u64;
            let current = self.freeze.published.get(&id).is_some_and(|p| {
                p.handle == handle_key
                    && p.render == frozen.render
                    && p.rate == rate
                    && p.start_sample == start_sample
            });
            if current {
                continue;
            }
            match self.frozen_buffer(id, frozen.render, rate) {
                Ok(buffer) => {
                    handle.set_frozen(Some(FrozenAudio::new(buffer, start_sample, frozen.tap)));
                    self.freeze.published.insert(
                        id,
                        Published {
                            handle: handle_key,
                            render: frozen.render,
                            rate,
                            start_sample,
                        },
                    );
                }
                Err(e) => {
                    // The file is gone since the project opened: the plugins
                    // play again rather than a silent track.
                    self.tracks[idx].frozen = None;
                    handle.set_frozen(None);
                    self.freeze.published.remove(&id);
                    self.status.error(format!(
                        "{} is unfrozen: its frozen audio could not be read ({e}).",
                        self.tracks[idx].name
                    ));
                }
            }
        }
        let ids: HashSet<u64> = self.tracks.iter().map(|t| t.id).collect();
        self.freeze.published.retain(|id, _| ids.contains(id));
    }

    /// Every `(track id, render)` a track, an undo or redo step, or `extra`
    /// (a checkpoint about to join them) names.
    fn named_renders(&self, extra: Option<&crate::app_undo::AppSnapshot>) -> HashSet<(u64, u32)> {
        let mut named: HashSet<(u64, u32)> = self
            .tracks
            .iter()
            .filter_map(|t| t.frozen.as_ref().map(|f| (t.id, f.render)))
            .collect();
        for snapshot in self
            .undo
            .undo_stack
            .iter()
            .chain(self.undo.redo_stack.iter())
            .chain(extra)
        {
            named.extend(snapshot.frozen_renders());
        }
        named
    }

    /// Drops the cached buffers (frozen files and clip samples) no track and no undo or
    /// redo step (nor `extra`) names.
    pub(crate) fn prune_decoded_caches(&mut self, extra: Option<&crate::app_undo::AppSnapshot>) {
        let named = self.named_renders(extra);
        self.freeze.cache.retain(|key| named.contains(key));
        self.prune_clip_cache(extra);
    }

    /// A project load or File > New: forgets the old project's freezes and
    /// the unsaved project's files.
    pub(crate) fn clear_frozen_state(&mut self) {
        self.freeze.cache.clear();
        self.freeze.published.clear();
        self.freeze.stale_checked = None;
        self.freeze.dir = self.freeze.scratch.clone();
        let _ = std::fs::remove_dir_all(&self.freeze.scratch);
    }

    /// A save into `save_dir`: copies every file a track or an undo step names into this
    /// machine's `frozen` folder of that song, deletes the render files there nothing names, and points the freezes at it. Always a copy: the folder it comes
    /// from goes only when the whole Save As has succeeded. A file that is gone is a save
    /// warning; a file that exists and cannot be copied fails the save only when it lies in a
    /// folder `gather` says the save removes.
    pub(crate) fn save_frozen_files(
        &mut self,
        save_dir: &Path,
        gather: &crate::plugin_files::Gather,
    ) -> Result<(), String> {
        // Exists before the key is made, so the key is the one a later open computes.
        let _ = std::fs::create_dir_all(save_dir);
        let target = frozen_dir_of(save_dir, self.save.project_id);
        let named = self.named_renders(None);
        if !named.is_empty() {
            if let Err(e) = std::fs::create_dir_all(&target) {
                crate::plugin_files::warn(format!(
                    "Could not create {}: {e}; frozen audio was not saved",
                    target.display()
                ));
            }
        }
        let mut sorted: Vec<(u64, u32)> = named.iter().copied().collect();
        sorted.sort_unstable();
        for (id, render) in sorted {
            let name = file_name(id, render);
            let source = self.freeze.dir.join(&name);
            let dest = target.join(&name);
            if same_file(&source, &dest) {
                continue;
            }
            if !source.is_file() {
                if !dest.is_file() {
                    let track = self
                        .tracks
                        .iter()
                        .find(|t| t.id == id)
                        .map_or_else(|| format!("track {id}"), |t| format!("\"{}\"", t.name));
                    crate::plugin_files::warn(format!(
                        "{track}: frozen audio {name} not found, so it will load unfrozen"
                    ));
                }
                continue;
            }
            if let Err(e) = copy_atomic(&source, &dest, Durability::Unsynced) {
                let what = format!("frozen audio {name} could not be saved ({e})");
                if gather.owns(&source) {
                    return Err(what);
                }
                crate::plugin_files::warn(format!("{what}; it will load unfrozen"));
            }
        }
        for entry in std::fs::read_dir(&target).into_iter().flatten().flatten() {
            let file_name_os = entry.file_name();
            let Some(name) = file_name_os.to_str() else {
                continue;
            };
            let is_ours = parse_file_name(name).is_some_and(|key| !named.contains(&key));
            if is_ours && entry.path().is_file() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        self.freeze.dir = target;
        Ok(())
    }

    /// The Status bar line when the cached audio the tracks play (frozen files and
    /// clip samples) is past `DECODED_MEMORY_WARNING_BYTES`.
    pub(crate) fn decoded_memory_line(&self) -> Option<String> {
        let frozen = self.freeze.cache.bytes_of(
            self.tracks
                .iter()
                .filter_map(|t| t.frozen.as_ref().map(|f| (t.id, f.render))),
        );
        let clips = self.clip_audio.cache.bytes_of(self.wanted_clip_keys());
        decoded_memory_warning((frozen + clips) as u64)
    }

    /// Project load, inside `load_guarded`: validates a track's freeze
    /// block and decodes its file here, synchronously. Any problem loads
    /// the track unfrozen with one warning naming it.
    pub(crate) fn load_frozen(
        &mut self,
        idx: usize,
        file_track_id: u64,
        data: &project::FrozenData,
        warnings: &mut LoadWarnings,
    ) {
        if let Err(why) = self.try_load_frozen(idx, file_track_id, data) {
            warnings.push(format!(
                "track \"{}\": frozen audio not used ({why}); loaded unfrozen",
                self.tracks[idx].name
            ));
        }
    }

    fn try_load_frozen(
        &mut self,
        idx: usize,
        file_track_id: u64,
        data: &project::FrozenData,
    ) -> Result<(), String> {
        let (id, kind) = (self.tracks[idx].id, self.tracks[idx].kind);
        if id != file_track_id {
            return Err("the track's id changed on load".to_string());
        }
        if !can_freeze(kind) {
            return Err("this kind of track cannot be frozen".to_string());
        }
        let frozen = frozen_from_data(data)?;
        let path = self.frozen_path(id, frozen.render);
        let (channels, rate, real_frames) =
            read_render_header(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if channels != 2 {
            return Err(format!("{} has {channels} channels", path.display()));
        }
        if rate != frozen.sample_rate {
            return Err(format!(
                "{} is at {rate} Hz, not {}",
                path.display(),
                frozen.sample_rate
            ));
        }
        if real_frames < frozen.frames {
            return Err(format!(
                "{} has {real_frames} frames, {} were recorded",
                path.display(),
                frozen.frames
            ));
        }
        // A swapped-in file must not make the decode allocate without limit.
        if real_frames > max_frames(data) {
            return Err(format!("{} is far longer than the song", path.display()));
        }
        if let Some(device_rate) = self.audio.as_ref().map(|a| a.sample_rate) {
            let buffer = self
                .read_frozen_file(&path, device_rate)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            self.freeze.decodes += 1;
            self.freeze
                .cache
                .insert((id, frozen.render), device_rate, buffer);
        }
        self.tracks[idx].frozen = Some(frozen);
        Ok(())
    }

    /// Once a frame: the modal progress dialog while a freeze renders.
    pub(crate) fn draw_freeze_dialog(&mut self, ctx: &egui::Context) {
        self.poll_freeze();
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if let Some(notice) = &self.freeze.notice {
            let mut close = escape && !ctx.egui_wants_keyboard_input();
            egui::Window::new("Frozen")
                .order(crate::ui::widgets::DIALOG_ORDER)
                .id(egui::Id::new("frozen_editor_notice"))
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(notice);
                    close |= crate::ui::pill_button(ui, "Close").clicked();
                });
            if close {
                self.freeze.notice = None;
            }
        }
        let Some(run) = &mut self.freeze.run else {
            return;
        };
        let mut cancel = escape;
        crate::ui::widgets::modal_window(ctx, egui::Id::new("freeze_dialog"), run.purpose.noun())
            .show(ctx, |ui| {
                let what = if run.taps.iter().all(|t| *t == TapPoint::Wet) {
                    "with effects"
                } else if run.taps.iter().all(|t| *t != TapPoint::Wet) {
                    "instrument only"
                } else {
                    "instrument or with effects"
                };
                ui.label(format!(
                    "{} {} ({what})…",
                    run.purpose.gerund(),
                    run.names()
                ));
                let fraction = run.progress.fraction();
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .desired_width(280.0)
                        .text(format!("{} %", (fraction * 100.0).round() as u32)),
                );
                if let Some(plugin) = run.progress.paced_by() {
                    ui.weak(format!(
                        "rendering at 1x: {plugin} can only run in real time"
                    ));
                }
                if crate::ui::pill_button_enabled(ui, "Cancel", !run.cancelling).clicked() {
                    cancel = true;
                }
            });
        if cancel && !run.cancelling {
            run.progress.cancel();
            run.cancelling = true;
        }
        crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Live);
    }
}

/// How an upstream track reaches a frozen one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
enum UpstreamKind {
    /// Its audio is routed into the track (inside a wet tap only).
    Routed,
    Sidechain,
    Midi,
}

impl UpstreamKind {
    fn label(self) -> &'static str {
        match self {
            UpstreamKind::Routed => "routed in",
            UpstreamKind::Sidechain => "sidechain",
            UpstreamKind::Midi => "MIDI",
        }
    }
}

/// Everything a frozen track's render heard, one hash per input, so the
/// hover can name what changed. In memory only: `DefaultHasher` is not
/// stable across toolchains, so a saved digest would not survive an upgrade.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FreezeDigest {
    /// The song's tempo map: the start tempo and every segment the tempo row compiles to.
    tempo: u64,
    meter: u64,
    /// The project swing, for a track that plays MIDI (0 for one that plays none).
    swing: u64,
    song_end: u64,
    /// The track's own clips, Groovebox pattern and input stage.
    content: u64,
    instrument: u64,
    /// Automation clips aimed at the instrument (and, wet, its effects).
    automation: u64,
    /// The effect chain without its switch; wet only.
    chain: u64,
    /// `(source track, how it reaches this one, its digest)`, sorted.
    upstream: Vec<(u64, UpstreamKind, u64)>,
}

fn hashed(f: impl FnOnce(&mut DefaultHasher)) -> u64 {
    let mut hasher = DefaultHasher::new();
    f(&mut hasher);
    hasher.finish()
}

impl FreezeDigest {
    /// All inputs in one hash: what a downstream track hears of this one.
    fn total(&self) -> u64 {
        hashed(|h| {
            [
                self.tempo,
                self.meter,
                self.swing,
                self.song_end,
                self.content,
                self.instrument,
                self.automation,
                self.chain,
            ]
            .hash(h);
            self.upstream.hash(h);
        })
    }

    /// What differs in `now`, in words for the hover; `name_of` names a track.
    fn changes(&self, now: &FreezeDigest, name_of: impl Fn(u64) -> String) -> Vec<String> {
        let mut out = Vec::new();
        let mut note = |differs: bool, what: &str| {
            if differs {
                out.push(what.to_string());
            }
        };
        note(self.tempo != now.tempo, "the tempo changed");
        note(self.meter != now.meter, "the meter changed");
        note(self.swing != now.swing, "the swing changed");
        note(self.song_end != now.song_end, "the song's length changed");
        note(self.content != now.content, "its clips changed");
        note(self.instrument != now.instrument, "its instrument changed");
        note(self.automation != now.automation, "its automation changed");
        note(self.chain != now.chain, "its effects changed");
        let hash_of = |digest: &FreezeDigest, id, kind| {
            digest
                .upstream
                .iter()
                .find(|(i, k, _)| (*i, *k) == (id, kind))
                .map(|e| e.2)
        };
        let mut keys: Vec<(u64, UpstreamKind)> = self
            .upstream
            .iter()
            .chain(&now.upstream)
            .map(|(id, kind, _)| (*id, *kind))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        for (id, kind) in keys {
            if hash_of(self, id, kind) != hash_of(now, id, kind) {
                out.push(format!("{} ({}) changed", name_of(id), kind.label()));
            }
        }
        out
    }
}

/// The ❄'s hover on a stale freeze.
pub(crate) fn stale_hover(why: &str) -> String {
    if why.is_empty() {
        crate::texts::text("tracks.freeze_stale").to_string()
    } else {
        crate::texts::fill("tracks.freeze_stale_why", &[("why", &why)])
    }
}

impl SlimphonicApp {
    /// What track `track_id`'s render at `tap` would hear, as hashes. Pure:
    /// it reads the session and changes nothing.
    pub(crate) fn freeze_digest(&self, track_id: u64, tap: TapPoint) -> FreezeDigest {
        self.freeze_digest_on(&self.project_map(), track_id, tap)
    }

    /// [`Self::freeze_digest`] on `map`, which a stale check compares by its whole shape.
    pub(crate) fn freeze_digest_on(
        &self,
        map: &crate::tempo_map::TempoMap,
        track_id: u64,
        tap: TapPoint,
    ) -> FreezeDigest {
        // Brought up to date once here; the walk below only reads it.
        drop(self.routing_view());
        self.digest_walk(map, track_id, tap, &mut Vec::new())
    }

    /// `path` holds the tracks being walked, so a routing loop ends.
    fn digest_walk(
        &self,
        map: &crate::tempo_map::TempoMap,
        id: u64,
        tap: TapPoint,
        path: &mut Vec<u64>,
    ) -> FreezeDigest {
        let Some(track) = self.tracks.iter().find(|t| t.id == id) else {
            return FreezeDigest::default();
        };
        let wet = tap == TapPoint::Wet;
        // The digest hashes the automation itself, so the cells it writes stay out.
        let automated = self.automated_cells();
        path.push(id);
        let mut digest = FreezeDigest {
            tempo: hashed(|h| map.hash_shape(h)),
            meter: ((self.time_sig_num as u64) << 32) | self.time_sig_den as u64,
            swing: if track.midi_instances.is_empty() && track.groovebox.is_none() {
                0
            } else {
                u64::from(self.swing.amount.to_bits())
                    | u64::from(self.swing.feel_ms.to_bits()) << 32
            },
            song_end: self.song_length_beats().to_bits() as u64,
            content: hashed(|h| self.hash_track_content(track, h)),
            // The MIDI effects play before the instrument, so they shape the dry tap too.
            instrument: hashed(|h| {
                Self::hash_instrument(track, h, &automated);
                chain_fingerprint(h, &track.track.midi_effects, true, &automated);
            }),
            automation: hashed(|h| self.hash_aimed_automation(id, wet, h)),
            chain: if wet {
                hashed(|h| chain_fingerprint(h, &track.track.effects, false, &automated))
            } else {
                0
            },
            upstream: Vec::new(),
        };
        // The dry tap is taken before routed-in audio joins; the wet one is
        // after it and after the chain, whose slots hear sidechain and MIDI.
        let mut sources: Vec<(u64, UpstreamKind)> = Vec::new();
        if wet {
            let view = self.routing.borrow();
            for source in &self.tracks {
                if view
                    .routes_of(source.id)
                    .iter()
                    .any(|e| e.target == RouteTarget::Track(id))
                {
                    sources.push((source.id, UpstreamKind::Routed));
                }
            }
            track.track.effects.with_slots(|slots| {
                for slot in slots {
                    if let Some(source) = slot.sidechain.get() {
                        sources.push((source, UpstreamKind::Sidechain));
                    }
                    if let Some(source) = slot.midi.get() {
                        sources.push((source, UpstreamKind::Midi));
                    }
                }
            });
        }
        sources.sort_unstable();
        sources.dedup();
        for (source, kind) in sources {
            let hash = if path.contains(&source) {
                0
            } else {
                self.upstream_hash(map, source, path)
            };
            // A routed source is heard at its cable's gain.
            let hash = match kind {
                UpstreamKind::Routed => {
                    hashed(|h| (hash, self.route_gain_bits(source, id)).hash(h))
                }
                _ => hash,
            };
            digest.upstream.push((source, kind, hash));
        }
        path.pop();
        digest
    }

    /// The gain of `source`'s cable into track `target`, as bits.
    fn route_gain_bits(&self, source: u64, target: u64) -> u32 {
        self.routing
            .borrow()
            .routes_of(source)
            .iter()
            .find(|e| e.target == RouteTarget::Track(target))
            .map_or(0, |e| e.gain.to_bits())
    }

    /// What a downstream track hears of `source`. A track frozen with its
    /// effects is its file: its baseline and whether that went stale. Any
    /// other track (a dry freeze keeps live effects) is walked at its wet tap.
    fn upstream_hash(
        &self,
        map: &crate::tempo_map::TempoMap,
        source: u64,
        path: &mut Vec<u64>,
    ) -> u64 {
        match self
            .tracks
            .iter()
            .find(|t| t.id == source)
            .and_then(|t| t.frozen.as_ref())
        {
            Some(f) if f.tap == TapPoint::Wet => {
                hashed(|h| (f.baseline.as_ref().map(FreezeDigest::total), f.stale).hash(h))
            }
            _ => self.digest_walk(map, source, TapPoint::Wet, path).total(),
        }
    }

    fn hash_track_content(&self, track: &crate::Track, h: &mut DefaultHasher) {
        for inst in &track.midi_instances {
            format!("{:?}", placement_key(inst.midi_id, inst)).hash(h);
            let Some(clip) = self.midi_library.iter().find(|c| c.id == inst.midi_id) else {
                continue;
            };
            hash_midi_clip(h, clip);
            // Changing the key makes stale only a track whose clip reads it.
            clip.performance.hash_key_into(self.key, h);
            for lane in &clip.automation_lanes {
                for lane_inst in &lane.instances {
                    self.hash_automation_instance(lane_inst.clip_id, h);
                }
            }
        }
        for inst in &track.sample_instances {
            format!("{:?}", placement_key(inst.sample_id, &inst.placement)).hash(h);
            if let Some(clip) = self.sample_library.iter().find(|c| c.id == inst.sample_id) {
                clip.path.hash(h);
                clip.natural_length_secs.to_bits().hash(h);
                clip.tempo_bpm.map(f32::to_bits).hash(h);
            }
            // The variant, not the ratio: ToTempo follows the song tempo on its own.
            format!("{:?}", inst.stretch).hash(h);
            format!("{:?} {:?}", inst.fade_in, inst.fade_out).hash(h);
            (inst.gain_db.to_bits(), inst.plays).hash(h);
        }
        if !track.sample_instances.is_empty() {
            self.declick_clip_edges.hash(h);
        }
        if let Some(groovebox) = &track.groovebox {
            let mut data = project::groovebox_to_data(groovebox);
            // The clip's name never reaches the sound.
            data.name.clear();
            serde_json::to_vec(&data).unwrap_or_default().hash(h);
            // Whether the pattern plays through the song depends on clips outside the track.
            self.plays_song_pattern(track).hash(h);
        }
        // A dry freeze has the input stage in it.
        track.track.input_gain().to_bits().hash(h);
        track.track.input_pan().to_bits().hash(h);
    }

    /// Only an Instrument track has an instrument; a Sample or Recording
    /// track's clips are not the instrument's state.
    fn hash_instrument(track: &crate::Track, h: &mut DefaultHasher, automated: &AutomatedCells) {
        if track.kind != TrackKind::Instrument {
            return;
        }
        if let Some(missing) = track.slot.missing() {
            2u8.hash(h);
            missing.source.hash(h);
            return;
        }
        let Some(handle) = track.slot.handle() else {
            0u8.hash(h);
            return;
        };
        handle.source.hash(h);
        handle
            .sample_path
            .lock_ignore_poison()
            .as_ref()
            .map(|p| p.display().to_string())
            .hash(h);
        hash_plugin_state(
            h,
            &handle.controls,
            track.track.instrument_state_dirty_epoch(),
            automated,
        );
    }

    /// The Automation tracks' clips whose targets name `id`'s instrument or
    /// MIDI effects (and, wet, its audio effects), with the clips' points.
    fn hash_aimed_automation(&self, id: u64, wet: bool, h: &mut DefaultHasher) {
        let midi_chain = self
            .tracks
            .iter()
            .find(|t| t.id == id)
            .map(|t| &t.track.midi_effects);
        let on_midi_chain = |slot: u64| midi_chain.is_some_and(|c| c.find(slot).is_some());
        for lane in self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Automation)
        {
            let aimed: Vec<ParameterId> = lane
                .live_targets()
                .filter(|t| {
                    let ParameterId::PluginParam(owner, _) = t;
                    match owner {
                        ParameterOwner::Instrument(t) => *t == id,
                        ParameterOwner::TrackEffect(t, slot) => {
                            *t == id && (wet || on_midi_chain(*slot))
                        }
                        _ => false,
                    }
                })
                .collect();
            if aimed.is_empty() {
                continue;
            }
            lane.id.hash(h);
            format!("{aimed:?}").hash(h);
            for inst in &lane.automation_instances {
                format!("{:?}", placement_key(inst.clip_id, inst)).hash(h);
                self.hash_automation_instance(inst.clip_id, h);
            }
        }
    }

    fn hash_automation_instance(&self, clip_id: u64, h: &mut DefaultHasher) {
        let Some(clip) = self.automation_library.iter().find(|c| c.id == clip_id) else {
            return;
        };
        clip.id.hash(h);
        clip.length_beats.to_bits().hash(h);
        for p in &clip.points {
            (
                p.time_beats.to_bits(),
                p.value.to_bits(),
                p.tension.to_bits(),
            )
                .hash(h);
        }
        clip.generator().map(|g| g.hash_key()).hash(h);
    }

    /// Takes (or retakes) the baseline of each frozen track in `ids`. A frozen
    /// upstream track's baseline is part of its downstream's digest, so the
    /// pass repeats until nothing moves.
    pub(crate) fn take_baselines(&mut self, ids: &[u64]) {
        for _ in 0..=ids.len() {
            let mut changed = false;
            for id in ids {
                let Some(tap) = self
                    .tracks
                    .iter()
                    .find(|t| t.id == *id)
                    .and_then(|t| t.frozen.as_ref())
                    .map(|f| f.tap)
                else {
                    continue;
                };
                let digest = self.freeze_digest(*id, tap);
                if let Some(f) = self
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == *id)
                    .and_then(|t| t.frozen.as_mut())
                {
                    if f.baseline.as_ref() != Some(&digest) {
                        f.baseline = Some(digest);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// A project load, where `mark_saved` settles the dirty flag: the baseline
    /// of every frozen track, and the key the stale pass starts from.
    pub(crate) fn settle_freezes(&mut self) {
        let ids: Vec<u64> = self
            .tracks
            .iter()
            .filter(|t| t.is_frozen())
            .map(|t| t.id)
            .collect();
        self.take_baselines(&ids);
        self.freeze.stale_checked = Some(self.change_key());
    }

    /// A load that dropped or clamped clips on `changed` tracks (ids): every frozen
    /// track that plays one, or hears one through its wet tap, is out of date. The
    /// baseline `settle_freezes` took after the load would not notice by itself.
    pub(crate) fn mark_freezes_stale_for(&mut self, changed: &[u64]) {
        if changed.is_empty() {
            return;
        }
        let mut stale: Vec<u64> = Vec::new();
        for track in &self.tracks {
            let Some(f) = track.frozen.as_ref().filter(|f| !f.stale) else {
                continue;
            };
            let mut reach = Vec::new();
            self.freeze_reach(track.id, f.tap, &mut reach);
            if reach.iter().any(|id| changed.contains(id)) {
                stale.push(track.id);
            }
        }
        for track in self.tracks.iter_mut().filter(|t| stale.contains(&t.id)) {
            if let Some(f) = track.frozen.as_mut() {
                f.stale = true;
                f.stale_why = "clips with impossible placements were dropped on load".to_string();
            }
        }
    }

    /// `id` and, at the wet tap, every track whose signal reaches it.
    fn freeze_reach(&self, id: u64, tap: TapPoint, out: &mut Vec<u64>) {
        if out.contains(&id) {
            return;
        }
        out.push(id);
        if tap == TapPoint::Wet {
            for (source, _, _) in self.freeze_digest(id, tap).upstream {
                self.freeze_reach(source, TapPoint::Wet, out);
            }
        }
    }

    /// The dirty-check pass, for a changed `key` (`change_key`): marks every frozen
    /// track whose inputs differ from its baseline as stale (sticky).
    pub(crate) fn check_frozen_stale(&mut self, key: u64) {
        if self.freeze.run.is_some() || self.freeze.stale_checked == Some(key) {
            return;
        }
        self.freeze.stale_checked = Some(key);
        let mut found: Vec<(u64, String)> = Vec::new();
        let mut missing: Vec<u64> = Vec::new();
        for track in &self.tracks {
            let Some(f) = track.frozen.as_ref().filter(|f| !f.stale) else {
                continue;
            };
            let Some(baseline) = &f.baseline else {
                missing.push(track.id);
                continue;
            };
            let now = self.freeze_digest(track.id, f.tap);
            if &now != baseline {
                let name_of = |id: u64| {
                    self.tracks
                        .iter()
                        .find(|t| t.id == id)
                        .map_or_else(|| "a deleted track".to_string(), |t| t.name.clone())
                };
                found.push((track.id, baseline.changes(&now, name_of).join("; ")));
            }
        }
        self.take_baselines(&missing);
        for (id, why) in found {
            if let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) {
                eprintln!("[freeze] {} is out of date: {why}", track.name);
                if let Some(f) = track.frozen.as_mut() {
                    f.stale = true;
                    f.stale_why = why;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_backend::fake::{FakeBackend, FakeDriver};
    use crate::instrument::Instrument;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    /// Adds a constant to every sample, ignoring notes: a deterministic,
    /// always-sounding instrument.
    struct Dc(f32);

    impl Instrument for Dc {
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, _note: u8) {}
        fn reset(&mut self) {}
        fn render(
            &mut self,
            output: &mut [f32],
            _out_channels: usize,
            _sample_rate: u32,
            _gain_l: f32,
            _gain_r: f32,
            transport: &crate::instrument::TransportInfo,
        ) {
            // Silent past the first bar, so a render's tail ends after
            // half a second instead of running to the 30 s cap.
            if transport.song_pos_beats >= 4.0 {
                return;
            }
            output.iter_mut().for_each(|s| *s += self.0);
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// Halves its input and counts the blocks it processed.
    struct Halve(Arc<AtomicUsize>);

    impl crate::effects::Effect for Halve {
        fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
            self.0.fetch_add(1, Ordering::Relaxed);
            buffer.iter_mut().for_each(|s| *s *= 0.5);
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    struct Rig {
        app: SlimphonicApp,
        driver: FakeDriver,
        idx: usize,
        id: u64,
        processed: Arc<AtomicUsize>,
    }

    impl Rig {
        fn handle(&self) -> Arc<audio::TrackHandle> {
            self.app.tracks[self.idx].track.clone()
        }

        fn processed(&self) -> usize {
            self.processed.load(Ordering::Relaxed)
        }

        fn played(&self) -> u64 {
            self.handle().frozen_blocks_played.load(Ordering::Relaxed)
        }

        /// Plays `blocks` blocks of 256 frames from the start.
        fn play(&mut self, blocks: usize) {
            self.app.toggle_playback();
            self.driver.pump_blocks(blocks, 256);
            self.app.stop_all();
            self.driver.pump_blocks(2, 256);
        }

        /// Freezes the track and runs the render to its end.
        fn freeze(&mut self, tap: TapPoint) {
            self.app.begin_freeze(&[self.id], tap);
            assert!(self.app.freeze.is_running(), "{:?}", self.app.status.text());
            finish(&mut self.app);
        }

        fn frozen_files(&self) -> Vec<PathBuf> {
            let mut files: Vec<PathBuf> = std::fs::read_dir(self.app.frozen_dir())
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .collect();
            files.sort();
            files
        }
    }

    /// A new empty clip is dropped when its editor closes, which a freeze does;
    /// the tests that freeze twice need the clips to stay.
    fn keep_new_clips(app: &mut SlimphonicApp) {
        for clip in &mut app.midi_library {
            clip.discard_if_closed_empty = false;
        }
    }

    /// An app on the fake backend with one Instrument track holding a DC
    /// instrument and a halving effect, and a one-bar MIDI clip so the song
    /// has a length.
    fn rig() -> Rig {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let idx = app.add_empty_instrument_track();
        let id = app.tracks[idx].id;
        let handle = app.tracks[idx].track.clone();
        handle.set_instrument(Some(Box::new(Dc(0.25))));
        handle.set_input_gain(100.0);
        handle.set_output_gain(100.0);
        handle.set_routes_to_master(true);
        let processed = Arc::new(AtomicUsize::new(0));
        let slot = crate::effects::EffectSlot::new(
            "Halve".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(Halve(processed.clone())),
            None,
        );
        handle.effects.edit(|slots| slots.push(slot));
        app.audio.as_ref().unwrap().commit_routes();
        app.add_midi_clip_at(idx, 0.0);
        keep_new_clips(&mut app);
        assert!(app.song_length_beats() > 0.0);
        app.undo.undo_stack.clear();
        Rig {
            app,
            driver,
            idx,
            id,
            processed,
        }
    }

    /// Runs the render to its end, as the per-frame pass does.
    fn finish(app: &mut SlimphonicApp) {
        let started = std::time::Instant::now();
        while app.freeze.is_running() {
            app.poll_freeze();
            assert!(started.elapsed().as_secs() < 60, "the freeze never ended");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    static NEXT_SCRATCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic-freeze-{name}-{}-{}",
            std::process::id(),
            NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn peak(path: &Path) -> f32 {
        audio::load_audio_file_resampled(path, 48_000)
            .unwrap()
            .samples
            .iter()
            .fold(0.0, |m, s| m.max(s.abs()))
    }

    #[test]
    fn a_frozen_file_with_nan_reads_back_silenced_and_the_status_names_it() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::for_test();
            app.freeze.dir = temp_dir("frozen-nan");
            let path = app.frozen_path(7, 1);
            let samples = [0.5, f32::NAN, f32::INFINITY, -0.5, 1.0e30, 0.25];
            wav_writer::write_wav_f32(&path, 2, 48_000, &samples).unwrap();
            let buffer = app.frozen_buffer(7, 1, 48_000).unwrap();
            assert_eq!(buffer.samples, [0.5, 0.0, 0.0, -0.5, 0.0, 0.25]);
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            let said = app.status.text().unwrap_or_default();
            assert!(
                said.contains(&format!(
                    "{name}: 3 invalid samples were replaced by silence."
                )),
                "{said}"
            );
            std::fs::remove_dir_all(&app.freeze.dir).ok();
        });
    }

    #[test]
    fn a_freeze_made_of_bad_numbers_is_refused() {
        let good = project::FrozenData {
            render: 1,
            tap: "dry".to_string(),
            start_beat: 0.0,
            frames: 48_000,
            sample_rate: 48_000,
            song_end_secs: 4.0,
            meter_denominator: 4,
            song_end_beats: 8.0,
            stale: Some(false),
        };
        assert!(frozen_from_data(&good).is_ok());
        let bad = |edit: fn(&mut project::FrozenData)| {
            let mut d = good.clone();
            edit(&mut d);
            frozen_from_data(&d).is_err()
        };
        assert!(bad(|d| d.song_end_secs = f64::NAN));
        assert!(bad(|d| d.song_end_secs = f64::INFINITY));
        assert!(bad(|d| d.song_end_secs = 0.0));
        assert!(bad(|d| d.start_beat = -1.0));
        assert!(bad(|d| d.start_beat = f64::NAN));
        assert!(bad(|d| d.sample_rate = 0));
        assert!(bad(|d| d.frames = u64::MAX));
        assert!(bad(|d| d.tap = "post".to_string()));
    }

    #[test]
    fn a_freeze_waits_for_pending_renders() {
        let mut r = rig();
        let wav = std::env::temp_dir().join(format!(
            "slimphonic_freeze_waits_{}.wav",
            std::process::id()
        ));
        let samples = crate::audio::test_signal::stereo(2 * 48_000);
        wav_writer::write_wav_f32(&wav, 2, 48_000, &samples).unwrap();
        let idx = r.app.add_track(crate::InstrumentKind::Sample);
        let id = r.app.tracks[idx].id;
        r.app.create_sample_instance(idx, &wav, 0.0);
        r.app.settle_clip_audio();
        r.app.tracks[idx].sample_instances[0].stretch = crate::clip_mix::ClipStretch::Ratio(2.0);
        r.app.publish_clip_schedules();
        assert!(
            !r.app.clip_audio.provisional.is_empty(),
            "the stretch is still to render"
        );
        r.app.begin_freeze(&[id], TapPoint::Wet);
        assert!(r.app.freeze.is_running(), "{:?}", r.app.status.text());
        assert!(
            r.app.clip_audio.provisional.is_empty(),
            "the render started on the full stretch"
        );
        finish(&mut r.app);
        std::fs::remove_file(wav).ok();
    }

    #[test]
    fn render_numbers_count_up_past_the_files_and_the_cache() {
        let mut r = rig();
        let dir = r.app.frozen_dir();
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(r.app.next_render_number(&dir, r.id), 1);
        std::fs::write(dir.join(file_name(r.id, 3)), b"x").unwrap();
        std::fs::write(dir.join(file_name(r.id + 1, 9)), b"x").unwrap();
        assert_eq!(r.app.next_render_number(&dir, r.id), 4);
        r.app.freeze.cache.insert(
            (r.id, 7),
            48_000,
            Arc::new(AudioBuffer {
                samples: Vec::new(),
                frames: 0,
            }),
        );
        assert_eq!(r.app.next_render_number(&dir, r.id), 8);
    }

    #[test]
    fn a_dry_freeze_plays_its_file_and_the_effects_stay_live() {
        let mut r = rig();
        let enabled = r.handle().effects.is_enabled();
        r.freeze(TapPoint::Dry);
        assert!(r.app.tracks[r.idx].is_frozen());
        assert_eq!(
            r.app.tracks[r.idx].frozen.as_ref().unwrap().tap,
            TapPoint::Dry
        );
        let path = r.app.frozen_path(r.id, 1);
        assert!(path.is_file(), "{}", path.display());
        let before = r.processed();
        r.play(20);
        assert!(r.played() > 0, "the file played");
        assert!(r.processed() > before, "the chain still processed");
        assert_eq!(r.handle().effects.is_enabled(), enabled);
    }

    #[test]
    fn a_wet_freeze_plays_its_file_and_skips_the_effects() {
        let mut r = rig();
        let enabled = r.handle().effects.is_enabled();
        r.freeze(TapPoint::Wet);
        assert_eq!(
            r.app.tracks[r.idx].frozen.as_ref().unwrap().tap,
            TapPoint::Wet
        );
        let before = r.processed();
        r.play(20);
        assert!(r.played() > 0);
        assert_eq!(r.processed(), before, "the chain was skipped");
        assert_eq!(
            r.handle().effects.is_enabled(),
            enabled,
            "the chain's switch is not written"
        );
    }

    #[test]
    fn a_muted_track_freezes_to_its_real_audio() {
        let mut r = rig();
        r.handle().set_muted(true);
        r.freeze(TapPoint::Dry);
        assert!(r.app.tracks[r.idx].is_frozen(), "{:?}", r.app.status.text());
        assert!(peak(&r.app.frozen_path(r.id, 1)) > 0.05);
    }

    #[test]
    fn unfreeze_plays_the_plugins_again() {
        let mut r = rig();
        r.freeze(TapPoint::Wet);
        r.play(10);
        let played = r.played();
        assert!(played > 0);
        r.app.unfreeze_tracks(&[r.id]);
        assert!(!r.app.tracks[r.idx].is_frozen());
        let before = r.processed();
        r.play(10);
        assert_eq!(r.played(), played, "no frozen block after Unfreeze");
        assert!(r.processed() > before, "the chain runs again");
    }

    #[test]
    fn undo_and_redo_of_freeze_and_unfreeze_never_decode_again() {
        let mut r = rig();
        r.freeze(TapPoint::Dry);
        assert_eq!(r.app.freeze.decodes, 1);
        assert_eq!(r.app.undo.undo_stack.len(), 1, "one undo step");
        r.app.unfreeze_tracks(&[r.id]);
        assert_eq!(r.app.undo.undo_stack.len(), 2, "one more");
        r.app.undo();
        assert!(r.app.tracks[r.idx].is_frozen(), "undo of Unfreeze");
        r.app.undo();
        assert!(!r.app.tracks[r.idx].is_frozen(), "undo of Freeze");
        r.app.redo();
        assert!(r.app.tracks[r.idx].is_frozen(), "redo of Freeze");
        r.app.redo();
        assert!(!r.app.tracks[r.idx].is_frozen(), "redo of Unfreeze");
        r.app.undo();
        assert!(r.app.tracks[r.idx].is_frozen());
        assert_eq!(r.app.freeze.decodes, 1, "the cache served every step");
        r.play(10);
        assert!(r.played() > 0, "the restored freeze plays");
    }

    #[test]
    fn a_tempo_change_recomputes_the_start_sample() {
        let mut r = rig();
        let buffer = Arc::new(AudioBuffer {
            samples: vec![0.1; 2 * 4800],
            frames: 4800,
        });
        r.app.freeze.cache.insert((r.id, 1), 48_000, buffer);
        r.app.tracks[r.idx].frozen = Some(Frozen {
            start_beat: 4.0,
            frames: 4800,
            song_end_secs: 4.0,
            song_end_beats: 8.0,
            ..Frozen::stub()
        });
        r.app.tempo_bpm = 120.0;
        r.app.refresh_frozen_audio();
        assert_eq!(r.app.freeze.published[&r.id].start_sample, 96_000);
        r.app.tempo_bpm = 60.0;
        r.app.refresh_frozen_audio();
        assert_eq!(r.app.freeze.published[&r.id].start_sample, 192_000);
        assert_eq!(r.app.freeze.decodes, 0, "the cached buffer was reused");
    }

    #[test]
    fn a_click_outside_the_freeze_dialog_changes_nothing_and_its_buttons_still_answer() {
        use crate::ui::widgets::modal_tests::{Screen, OUTSIDE};
        fn freeze_frame(app: &mut SlimphonicApp) -> impl FnMut(&mut egui::Ui) + '_ {
            move |ui| {
                let ctx = ui.ctx().clone();
                app.draw_freeze_dialog(&ctx)
            }
        }
        let mut r = rig();
        r.app.begin_freeze(&[r.id], TapPoint::Dry);
        // The engine stays out of the app while the dialog is drawn, so the per-frame poll
        // cannot end the run under the clicks.
        let engine = r.app.audio.take();
        let screen = Screen::new();
        screen.settle(&mut freeze_frame(&mut r.app));
        screen.click(OUTSIDE, &mut freeze_frame(&mut r.app));
        assert!(
            !r.app.freeze.run.as_ref().unwrap().cancelling,
            "a click beside it cancelled"
        );
        screen.click_text("Cancel", &mut freeze_frame(&mut r.app));
        assert!(
            r.app.freeze.run.as_ref().unwrap().cancelling,
            "its Cancel button answers"
        );
        r.app.audio = engine;
        finish(&mut r.app);
    }

    #[test]
    fn a_cancelled_freeze_leaves_the_track_unfrozen_and_no_file() {
        let mut r = rig();
        r.app.begin_freeze(&[r.id], TapPoint::Dry);
        r.app.freeze.run.as_ref().unwrap().progress.cancel();
        finish(&mut r.app);
        assert!(!r.app.tracks[r.idx].is_frozen());
        assert!(r.frozen_files().is_empty());
        assert!(r.app.undo.undo_stack.is_empty());
        assert!(r.app.status.text().unwrap().contains("cancelled"));
    }

    #[test]
    fn a_failing_freeze_leaves_the_track_unfrozen_and_no_file() {
        let mut r = rig();
        audio::FAIL_AFTER_FRAMES.with(|f| f.set(Some(1000)));
        r.app.begin_freeze(&[r.id], TapPoint::Dry);
        finish(&mut r.app);
        audio::FAIL_AFTER_FRAMES.with(|f| f.set(None));
        assert!(!r.app.tracks[r.idx].is_frozen());
        assert!(r.frozen_files().is_empty(), "{:?}", r.frozen_files());
        assert!(r.app.status.text().unwrap().contains("failed"));
        assert!(r.app.undo.undo_stack.is_empty());
    }

    #[test]
    fn an_edit_during_the_render_discards_the_result() {
        let mut r = rig();
        r.app.begin_freeze(&[r.id], TapPoint::Dry);
        r.app.tempo_bpm += 7.0;
        finish(&mut r.app);
        assert!(!r.app.tracks[r.idx].is_frozen());
        assert!(r.frozen_files().is_empty());
        assert!(r.app.status.text().unwrap().contains("discarded"));
    }

    #[test]
    fn a_saved_view_change_during_the_render_marks_the_project_changed_and_keeps_the_freeze() {
        let mut r = rig();
        r.app.mark_saved();
        r.app.begin_freeze(&[r.id], TapPoint::Dry);
        // A piano roll's tab switch.
        crate::edit_history::note_view_change();
        finish(&mut r.app);
        assert!(r.app.tracks[r.idx].is_frozen());
        assert!(!r.app.status.text().unwrap().contains("discarded"));
        assert!(r.app.differs_from_saved(), "the choice is still saved");
    }

    #[test]
    fn a_silent_track_says_there_is_nothing_to_freeze() {
        let mut r = rig();
        r.handle().set_instrument(None);
        r.freeze(TapPoint::Dry);
        assert!(!r.app.tracks[r.idx].is_frozen());
        assert!(r.frozen_files().is_empty());
        assert!(r.app.status.text().unwrap().contains("silent"));
    }

    /// A project saved with a frozen track, in a folder the freeze wrote to.
    fn saved_frozen(name: &str) -> (PathBuf, u64, PathBuf) {
        let dir = temp_dir(name);
        let mut r = rig();
        r.app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        r.freeze(TapPoint::Wet);
        assert!(r.app.tracks[r.idx].is_frozen());
        r.app.save_project_as(dir.clone()).unwrap();
        let frozen = r.app.frozen_dir();
        (dir, r.id, frozen)
    }

    fn reopen(dir: &Path) -> (SlimphonicApp, FakeDriver) {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        app.open_project(dir.to_path_buf()).unwrap();
        (app, driver)
    }

    /// The rig's effect is a stand-in no plugin file backs, so a reload keeps it as a
    /// placeholder; that is the load's only issue.
    fn assert_loaded_but_for_the_test_effect(app: &SlimphonicApp) {
        let message = app.status.text().unwrap_or_default();
        assert!(
            message.starts_with("Project loaded with issues: effect Halve is missing"),
            "{message}"
        );
        assert_eq!(message.matches("; ").count(), 1, "{message}");
    }

    #[test]
    fn a_frozen_track_is_still_frozen_after_a_reopen() {
        let (dir, id, _) = saved_frozen("keeps");
        let (app, driver) = reopen(&dir);
        let track = app.tracks.iter().find(|t| t.frozen.is_some());
        let track = track.unwrap_or_else(|| panic!("{:?}", app.status.text()));
        assert_eq!(track.frozen.as_ref().unwrap().tap, TapPoint::Wet);
        assert_loaded_but_for_the_test_effect(&app);
        assert_eq!(app.freeze.decodes, 1);
        assert!(app.frozen_path(id, 1).is_file());
        assert!(
            !dir.join("frozen").exists(),
            "nothing frozen in the song folder"
        );
        drop(driver);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn freezing_a_track_writes_nothing_into_the_song_folder() {
        let dir = test_tmp::TestDir::new("freeze-nothing-shared");
        let mut r = rig();
        r.app.save_project_as(dir.to_path_buf()).unwrap();
        let before = test_tmp::snapshot(&dir);
        assert!(!before.is_empty());
        r.freeze(TapPoint::Wet);
        assert!(r.app.tracks[r.idx].is_frozen());
        assert!(r.app.frozen_path(r.id, 1).is_file());
        assert!(!r.app.frozen_dir().starts_with(&*dir));
        assert_eq!(test_tmp::snapshot(&dir), before, "bytes and modified times");
    }

    #[test]
    fn two_folders_of_one_song_keep_separate_frozen_audio() {
        let (first, id, first_frozen) = saved_frozen("two-folders-a");
        let second = test_tmp::TestDir::new("freeze-two-folders-b");
        for file in project::pieces::song_files(&first, &mut LoadWarnings::default()) {
            let to = second.join(&file);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(first.join(&file), to).unwrap();
        }
        let (app, driver) = reopen(&second);
        assert!(app.tracks.iter().all(|t| !t.is_frozen()), "not frozen here");
        assert_ne!(app.frozen_dir(), first_frozen);
        assert!(
            first_frozen.join(file_name(id, 1)).is_file(),
            "the first keeps its own"
        );
        drop(driver);
        let (app, driver) = reopen(&first);
        assert!(app.tracks.iter().any(|t| t.is_frozen()));
        assert_eq!(app.frozen_dir(), first_frozen);
        drop(driver);
        let _ = std::fs::remove_dir_all(&first);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_save_as_leaves_the_frozen_audio_where_it_was() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_tmp::TestDir::new("freeze-save-as-fails-dir");
        let mut r = rig();
        // In the folder the Save As leaves: a copy that fails there fails the save.
        let hidden = r.app.save.home.dir().to_path_buf();
        std::fs::create_dir_all(&hidden).unwrap();
        let bad = hidden.join("bad.wav");
        crate::app_samples::sample_clip_instance_tests::write_test_wav(&bad, 44100, 4410);
        r.freeze(TapPoint::Wet);
        let (before, file) = (r.app.frozen_dir(), r.app.frozen_path(r.id, 1));
        let recording = r.app.add_track(crate::InstrumentKind::Recording);
        r.app.create_sample_instance(recording, &bad, 0.0);
        r.app.save.samples = crate::project::SamplesChoice::Collect;
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&bad).is_ok() {
            return; // running as root: nothing stops a read
        }
        assert!(r.app.save_project_as(dir.to_path_buf()).is_err());
        assert_eq!(r.app.frozen_dir(), before);
        assert!(file.is_file(), "the render is where it was");
        assert!(r.app.tracks[r.idx].is_frozen());
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o644)).unwrap();
        r.app.save_project_as(dir.to_path_buf()).unwrap();
        let (app, driver) = reopen(&dir);
        assert!(
            app.tracks.iter().any(|t| t.is_frozen()),
            "frozen after the reopen"
        );
        drop(driver);
    }

    #[test]
    fn a_frozen_folder_in_the_song_folder_is_ignored() {
        let (dir, id, frozen) = saved_frozen("stray-folder");
        let stray = dir.join("frozen");
        std::fs::create_dir_all(&stray).unwrap();
        std::fs::copy(frozen.join(file_name(id, 1)), stray.join(file_name(id, 1))).unwrap();
        std::fs::remove_file(frozen.join(file_name(id, 1))).unwrap();
        let (mut app, driver) = reopen(&dir);
        assert!(app.tracks.iter().all(|t| !t.is_frozen()));
        let status = app.status.text().unwrap().to_string();
        assert!(status.contains("frozen audio not used"), "{status}");
        app.save_project(crate::app_state::SaveTier::Manual)
            .unwrap();
        assert!(
            stray.join(file_name(id, 1)).is_file(),
            "neither read nor deleted"
        );
        drop(driver);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Reopens `dir` after `damage` and expects the freeze dropped with one
    /// warning that names the track.
    fn assert_loads_unfrozen(name: &str, damage: impl FnOnce(&Path, &Path, u64)) {
        let (dir, id, frozen) = saved_frozen(name);
        damage(&dir, &frozen, id);
        let (app, driver) = reopen(&dir);
        assert!(app.tracks.iter().all(|t| !t.is_frozen()), "{name}");
        let status = app.status.text().unwrap().to_string();
        assert!(
            status.contains("frozen audio not used") && status.contains(&app.tracks[0].name),
            "{name}: {status}"
        );
        drop(driver);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn edit_project(dir: &Path, edit: impl FnOnce(&mut serde_json::Value)) {
        crate::project::edit_machine(dir, |json: &mut serde_json::Value| {
            edit(&mut json["tracks"][0]["frozen"]);
        });
    }

    #[test]
    fn a_missing_frozen_file_loads_the_track_unfrozen_with_a_warning() {
        assert_loads_unfrozen("missing", |_, frozen, id| {
            std::fs::remove_file(frozen.join(file_name(id, 1))).unwrap();
        });
    }

    #[test]
    fn a_short_frozen_file_loads_the_track_unfrozen_with_a_warning() {
        assert_loads_unfrozen("short", |_, frozen, id| {
            let path = frozen.join(file_name(id, 1));
            let bytes = std::fs::read(&path).unwrap();
            std::fs::write(&path, &bytes[..wav_writer::WAV_HEADER_LEN as usize + 800]).unwrap();
        });
    }

    #[test]
    fn a_frozen_file_with_another_channel_count_loads_the_track_unfrozen() {
        assert_loads_unfrozen("channels", |_, frozen, id| {
            let path = frozen.join(file_name(id, 1));
            let mut file = wav_writer::WavFile::create(&path, 1, 48_000).unwrap();
            let mut bytes = Vec::new();
            file.append_samples(&vec![0.1; 96_000], &mut bytes).unwrap();
            file.flush_header().unwrap();
        });
    }

    #[test]
    fn a_huge_frame_count_loads_the_track_unfrozen() {
        assert_loads_unfrozen("huge", |dir, _, _| {
            edit_project(dir, |f| f["frames"] = serde_json::json!(4_000_000_000u64));
        });
    }

    #[test]
    fn a_negative_start_beat_loads_the_track_unfrozen() {
        assert_loads_unfrozen("negative", |dir, _, _| {
            edit_project(dir, |f| f["start_beat"] = serde_json::json!(-2.0));
        });
    }

    #[test]
    fn a_hand_edited_tap_loads_the_track_unfrozen() {
        assert_loads_unfrozen("tap", |dir, _, _| {
            edit_project(dir, |f| f["tap"] = serde_json::json!("sideways"));
        });
    }

    fn frozen_at(tap: TapPoint) -> Frozen {
        Frozen {
            tap,
            ..Frozen::stub()
        }
    }

    /// An app with one Instrument track holding one effect, and that effect's id.
    fn track_with_an_effect() -> (SlimphonicApp, u64, u64) {
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_empty_instrument_track();
        app.tracks[idx].name = "Lead".to_string();
        let slot = crate::effects::EffectSlot::new(
            "Halve".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(Halve(Arc::new(AtomicUsize::new(0)))),
            None,
        );
        let slot_id = slot.id;
        app.tracks[idx].track.effects.edit(|slots| slots.push(slot));
        let track_id = app.tracks[idx].id;
        (app, track_id, slot_id)
    }

    #[test]
    fn opening_a_frozen_tracks_instrument_shows_a_notice_instead_of_the_plugin() {
        let (mut app, id, _) = track_with_an_effect();
        app.tracks[0].frozen = Some(frozen_at(TapPoint::Dry));
        app.open_editor(EditorWindow::Instrument(id));
        assert!(!app.tracks[0].view.show_editor);
        assert_eq!(
            app.freeze.notice.as_deref(),
            Some("Lead is frozen. Unfreeze it from the track menu to edit its instrument.")
        );
        app.close_editor();
        assert_eq!(
            app.freeze.notice, None,
            "any other editor or Escape clears it"
        );
        app.tracks[0].frozen = None;
        app.open_editor(EditorWindow::Instrument(id));
        assert!(app.tracks[0].view.show_editor, "unfreezing lifts the lock");
        assert_eq!(app.freeze.notice, None);
    }

    #[test]
    fn a_wet_freeze_locks_the_effect_editor_and_a_dry_freeze_leaves_it_open() {
        let (mut app, _, slot_id) = track_with_an_effect();
        app.tracks[0].frozen = Some(frozen_at(TapPoint::Dry));
        app.open_editor(EditorWindow::Effect(slot_id));
        assert_eq!(app.freeze.notice, None, "the effects run live");
        let slot = app.tracks[0].track.effects.snapshot()[0].clone();
        assert!(slot.show_editor.load(Ordering::Relaxed));

        app.tracks[0].frozen = Some(frozen_at(TapPoint::Wet));
        app.open_editor(EditorWindow::Effect(slot_id));
        assert_eq!(
            app.freeze.notice.as_deref(),
            Some("Lead is frozen. Unfreeze it from the track menu to edit its effects.")
        );
        assert!(
            !slot.show_editor.load(Ordering::Relaxed),
            "the plugin stays shut"
        );
    }

    #[test]
    fn a_device_claim_is_refused_for_a_frozen_track_and_works_again_after_unfreezing() {
        let (mut app, id, _) = track_with_an_effect();
        let claim = |on| crate::midi::routing::ClaimAction {
            track_id: id,
            device: crate::midi::DeviceId::new("keys"),
            on,
        };
        app.tracks[0].frozen = Some(frozen_at(TapPoint::Dry));
        app.apply_claim_action(claim(true));
        assert!(app.tracks[0].midi_claims.is_empty());
        assert_eq!(app.status.text(), Some("Unfreeze Lead to edit it"));
        assert!(
            !app.midi_lane_is_target(id),
            "a frozen lane records no MIDI"
        );
        app.tracks[0].frozen = None;
        app.apply_claim_action(claim(true));
        assert_eq!(app.tracks[0].midi_claims.len(), 1);
    }

    /// Adds a second DC track with its own clip, returning its id.
    fn add_second_track(r: &mut Rig) -> u64 {
        let idx = r.app.add_empty_instrument_track();
        let handle = r.app.tracks[idx].track.clone();
        handle.set_instrument(Some(Box::new(Dc(0.5))));
        handle.set_input_gain(100.0);
        handle.set_output_gain(100.0);
        handle.set_routes_to_master(true);
        r.app.audio.as_ref().unwrap().commit_routes();
        r.app.add_midi_clip_at(idx, 0.0);
        keep_new_clips(&mut r.app);
        r.app.undo.undo_stack.clear();
        r.app.tracks[idx].id
    }

    fn frozen_names(frozen: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(frozen)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn saving_an_unsaved_project_copies_its_frozen_files_to_its_machine_folder() {
        let dir = temp_dir("moves-in");
        let mut r = rig();
        r.freeze(TapPoint::Wet);
        let scratch_file = r.app.frozen_path(r.id, 1);
        assert!(scratch_file.starts_with(&r.app.freeze.scratch));
        assert!(scratch_file.is_file());
        r.app.save_project_as(dir.clone()).unwrap();
        // The hidden song's machine folder is left to the 30-day cleanup: the copy is the song's.
        assert_eq!(
            r.app.frozen_dir(),
            frozen_dir_of(&dir, r.app.save.project_id)
        );
        assert!(r.app.frozen_path(r.id, 1).is_file());
        assert!(!dir.join("frozen").exists());
        let (app, driver) = reopen(&dir);
        assert!(app.tracks.iter().any(|t| t.is_frozen()));
        assert_loaded_but_for_the_test_effect(&app);
        drop(driver);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_as_carries_the_frozen_audio_to_the_new_machine_folder() {
        let (old, id, old_frozen) = saved_frozen("save-as-old");
        let new = temp_dir("save-as-new");
        let (mut app, driver) = reopen(&old);
        assert!(app.tracks.iter().any(|t| t.is_frozen()));
        app.save_project_as(new.clone()).unwrap();
        drop(driver);
        let new_frozen = app.frozen_dir();
        assert_ne!(new_frozen, old_frozen, "a new song id and a new key");
        assert!(old_frozen.join(file_name(id, 1)).is_file());
        assert!(new_frozen.join(file_name(id, 1)).is_file());
        assert!(!old.join("frozen").exists() && !new.join("frozen").exists());
        for dir in [&old, &new] {
            let (app, driver) = reopen(dir);
            assert!(app.tracks.iter().any(|t| t.is_frozen()), "{dir:?}");
            assert_loaded_but_for_the_test_effect(&app);
            drop(driver);
        }
        let _ = std::fs::remove_dir_all(&old);
        let _ = std::fs::remove_dir_all(&new);
    }

    #[test]
    fn a_save_sweeps_files_nothing_names_but_keeps_undo_steps_and_strangers() {
        let dir = temp_dir("sweep");
        let mut r = rig();
        r.freeze(TapPoint::Dry);
        r.app.unfreeze_tracks(&[r.id]);
        r.app.save_project_as(dir.clone()).unwrap();
        let frozen = r.app.frozen_dir();
        let render = file_name(r.id, 1);
        assert!(frozen.join(&render).is_file(), "undo names it");
        std::fs::write(frozen.join("notes.txt"), b"keep").unwrap();
        std::fs::create_dir(frozen.join("99-1.wav.d")).unwrap();
        r.app.undo.undo_stack.clear();
        r.app.undo.redo_stack.clear();
        r.app
            .save_project(crate::app_state::SaveTier::Manual)
            .unwrap();
        assert!(!frozen.join(&render).exists(), "nothing names it");
        assert!(frozen.join("notes.txt").is_file());
        assert!(frozen.join("99-1.wav.d").is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_frozen_file_warns_at_save_instead_of_failing() {
        let dir = temp_dir("missing-at-save");
        let mut r = rig();
        r.freeze(TapPoint::Dry);
        std::fs::remove_file(r.app.frozen_path(r.id, 1)).unwrap();
        let name = r.app.tracks[r.idx].name.clone();
        let saved = r.app.save_project_as(dir.clone()).unwrap().unwrap();
        assert!(
            saved.contains(&name) && saved.contains("not found"),
            "{saved}"
        );
        assert!(dir.join("song.json").is_file());
        assert!(frozen_names(&r.app.frozen_dir()).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_new_points_freezes_back_at_the_scratch_folder() {
        let dir = temp_dir("file-new");
        let mut r = rig();
        r.app.save_project_as(dir.clone()).unwrap();
        assert_eq!(
            r.app.frozen_dir(),
            frozen_dir_of(&dir, r.app.save.project_id)
        );
        r.app.reset_to_blank_project();
        assert_eq!(r.app.frozen_dir(), r.app.freeze.scratch);
        let _ = std::fs::remove_dir_all(&dir);
        // The unsaved project's files go with it.
        let mut r = rig();
        r.freeze(TapPoint::Dry);
        let file = r.app.frozen_path(r.id, 1);
        assert!(file.is_file());
        r.app.reset_to_blank_project();
        assert!(!file.exists());
        assert_eq!(r.app.frozen_dir(), r.app.freeze.scratch);
    }

    #[test]
    fn freeze_on_a_selection_renders_every_track_in_one_undo_step() {
        let mut r = rig();
        let other = add_second_track(&mut r);
        r.app
            .apply_freeze_action(&[r.id, other], FreezeAction::Freeze);
        assert!(r.app.freeze.is_running(), "{:?}", r.app.status.text());
        finish(&mut r.app);
        assert!(r.app.tracks.iter().all(|t| t.is_frozen()));
        assert_eq!(r.app.status.text(), Some("Froze 2 tracks."));
        assert_eq!(r.app.undo.undo_stack.len(), 1, "one undo step");
        let first = peak(&r.app.frozen_path(r.id, 1));
        let second = peak(&r.app.frozen_path(other, 1));
        assert!(second > first * 1.5, "each stem went to its own track");
        r.app.undo();
        assert!(r.app.tracks.iter().all(|t| !t.is_frozen()));
        r.app.redo();
        assert!(r.app.tracks.iter().all(|t| t.is_frozen()));
    }

    #[test]
    fn unfreeze_on_a_selection_is_one_undo_step() {
        let mut r = rig();
        let other = add_second_track(&mut r);
        r.app
            .apply_freeze_action(&[r.id, other], FreezeAction::Freeze);
        finish(&mut r.app);
        r.app.status.tick(10.0);
        r.app
            .apply_freeze_action(&[r.id, other], FreezeAction::Unfreeze);
        assert!(r.app.tracks.iter().all(|t| !t.is_frozen()));
        assert_eq!(r.app.status.text(), Some("Unfroze 2 tracks."));
        assert_eq!(r.app.undo.undo_stack.len(), 2);
        r.app.undo();
        assert!(r.app.tracks.iter().all(|t| t.is_frozen()));
    }

    #[test]
    fn a_dropped_clip_on_a_frozen_track_marks_it_stale() {
        crate::settings::with_temp_config_home(|| {
            let dir = temp_dir("dropped-clip");
            let mut r = rig();
            r.freeze(TapPoint::Dry);
            r.app.save_project_as(dir.clone()).unwrap();
            for lane in crate::project::saved_lanes(&dir) {
                let path = dir.join(crate::project::pieces::lane_file(lane.id));
                crate::project::edit_piece(&path, |json: &mut serde_json::Value| {
                    for instance in json["midi_instances"].as_array_mut().unwrap() {
                        instance["placement"]["start_beat"] = serde_json::json!(-1.0);
                    }
                });
            }
            let mut app = SlimphonicApp::for_test();
            app.open_project(dir.clone()).unwrap();
            let track = app
                .tracks
                .iter()
                .find(|t| t.is_frozen())
                .expect("still frozen");
            assert!(track.is_frozen_stale());
            assert!(track.freeze_hover().unwrap().contains("dropped"));
            assert!(!app.differs_from_saved());
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn decoded_memory_warning_starts_above_one_gib() {
        assert!(decoded_memory_warning(1 << 30).is_none());
        assert!(decoded_memory_warning((1 << 30) + 1).is_some());
        assert!(decoded_memory_warning(0).is_none());
    }
    /// Runs the stale pass as the dirty-check pass would, and says whether
    /// track `id` is stale after it.
    fn goes_stale(app: &mut SlimphonicApp, id: u64) -> bool {
        app.freeze.stale_checked = None;
        let key = app.change_key();
        app.check_frozen_stale(key);
        app.tracks
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .is_frozen_stale()
    }

    fn why(app: &SlimphonicApp, id: u64) -> String {
        app.tracks
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .freeze_hover()
            .unwrap()
    }

    /// A frozen rig that is not stale yet.
    fn frozen_rig(tap: TapPoint) -> Rig {
        let mut r = rig();
        r.freeze(tap);
        let id = r.id;
        assert!(!goes_stale(&mut r.app, id), "stale right after the freeze");
        r
    }

    #[test]
    fn a_tempo_change_makes_a_frozen_track_stale_and_the_hover_says_so() {
        let mut r = frozen_rig(TapPoint::Dry);
        r.app.tempo_bpm = 90.0;
        assert!(goes_stale(&mut r.app, r.id));
        assert_eq!(why(&r.app, r.id), stale_hover("the tempo changed"));
    }

    #[test]
    fn a_tempo_row_edit_makes_a_frozen_track_stale_and_names_the_tempo() {
        let mut r = frozen_rig(TapPoint::Dry);
        let clip = r.app.push_library_automation_clip(Vec::new(), 4.0);
        let library = r.app.automation_library.iter_mut().find(|c| c.id == clip);
        let library = library.unwrap();
        library.domain = crate::automation::ClipDomain::Tempo;
        library.mode = crate::automation::ClipMode::Multiply;
        for p in &mut library.points {
            p.value = 20.0;
        }
        assert!(r.app.place_automation_instance(
            &crate::lane_owner::LaneOwner::TempoRow,
            clip,
            0.0
        ));
        assert!(goes_stale(&mut r.app, r.id));
        assert_eq!(why(&r.app, r.id), stale_hover("the tempo changed"));
    }

    #[test]
    fn a_swing_change_makes_a_frozen_midi_track_stale() {
        let mut r = frozen_rig(TapPoint::Dry);
        r.app.swing = crate::swing::Swing::STRAIGHT.with_amount(66.0).unwrap();
        assert!(goes_stale(&mut r.app, r.id));
        assert_eq!(why(&r.app, r.id), stale_hover("the swing changed"));
    }

    #[test]
    fn a_performance_change_on_a_frozen_tracks_clip_marks_it_stale() {
        let mut r = frozen_rig(TapPoint::Dry);
        r.app.midi_library[0].performance.velocity.offset = 10;
        assert!(goes_stale(&mut r.app, r.id));
    }

    #[test]
    fn a_key_change_marks_a_frozen_track_stale_only_when_its_clip_protects_roots() {
        for protects in [true, false] {
            let mut r = rig();
            let chance = &mut r.app.midi_library[0].performance;
            chance.enabled = true;
            chance.chance.chance = 50;
            chance.chance.protect_root = protects;
            r.freeze(TapPoint::Dry);
            let id = r.id;
            assert!(!goes_stale(&mut r.app, id), "stale right after the freeze");
            r.app.key = (0, crate::computer_keyboard::KeyboardScale::Major);
            assert_eq!(
                goes_stale(&mut r.app, id),
                protects,
                "protects roots: {protects}"
            );
        }
    }

    #[test]
    fn a_midi_effects_change_on_a_frozen_tracks_clip_marks_it_stale() {
        let mut r = frozen_rig(TapPoint::Dry);
        r.app.midi_library[0].skips_midi_effects = true;
        assert!(goes_stale(&mut r.app, r.id));
    }

    #[test]
    fn a_meter_change_makes_a_frozen_track_stale() {
        let mut r = frozen_rig(TapPoint::Dry);
        r.app.time_sig_num = 3;
        assert!(goes_stale(&mut r.app, r.id));
        assert!(why(&r.app, r.id).contains("meter"));
    }

    #[test]
    fn a_song_end_change_makes_a_frozen_track_stale() {
        let mut r = rig();
        let other = add_second_track(&mut r);
        r.freeze(TapPoint::Dry);
        assert!(!goes_stale(&mut r.app, r.id));
        let other_idx = r.app.tracks.iter().position(|t| t.id == other).unwrap();
        r.app.add_midi_clip_at(other_idx, 64.0);
        keep_new_clips(&mut r.app);
        assert!(goes_stale(&mut r.app, r.id));
        assert!(why(&r.app, r.id).contains("length"));
    }

    #[test]
    fn an_edit_to_a_clip_the_track_plays_makes_it_stale() {
        let mut r = frozen_rig(TapPoint::Dry);
        r.app.midi_library[0].loop_end = 2.0;
        assert!(goes_stale(&mut r.app, r.id));
        assert!(why(&r.app, r.id).contains("its clips changed"));
    }

    /// Track 0 (frozen at `tap`) listens to a second track through its
    /// effect's sidechain or MIDI input; the second track's input gain then
    /// changes. Whether track 0 went stale.
    fn source_edit_goes_stale(tap: TapPoint, input: crate::effects::SlotInput) -> (bool, String) {
        let mut r = rig();
        let source = add_second_track(&mut r);
        let slot = r.handle().effects.snapshot()[0].clone();
        if input == crate::effects::SlotInput::Midi {
            // The rope is the route for MIDI: the pick is in effect only with it.
            assert!(r.app.connect_route(source, RouteTarget::Track(r.id), 0.0));
        }
        slot.set_source(input, Some(source));
        r.app.stage_routes();
        r.freeze(tap);
        assert!(!goes_stale(&mut r.app, r.id));
        let idx = r.app.tracks.iter().position(|t| t.id == source).unwrap();
        r.app.tracks[idx].track.set_input_gain(40.0);
        let stale = goes_stale(&mut r.app, r.id);
        (stale, why(&r.app, r.id))
    }

    #[test]
    fn an_edit_to_a_sidechain_source_stales_a_wet_freeze_and_not_a_dry_one() {
        use crate::effects::SlotInput;
        let (stale, hover) = source_edit_goes_stale(TapPoint::Wet, SlotInput::Sidechain);
        assert!(stale);
        assert!(hover.contains("(sidechain) changed"), "{hover}");
        assert!(!source_edit_goes_stale(TapPoint::Dry, SlotInput::Sidechain).0);
    }

    #[test]
    fn an_edit_to_a_midi_route_source_stales_a_wet_freeze() {
        use crate::effects::SlotInput;
        let (stale, hover) = source_edit_goes_stale(TapPoint::Wet, SlotInput::Midi);
        assert!(stale);
        assert!(hover.contains("(MIDI) changed"), "{hover}");
    }

    #[test]
    fn a_release_velocity_or_expression_edit_makes_a_frozen_track_stale() {
        for edit in 0..2 {
            let mut r = rig();
            r.app.midi_library[0]
                .notes
                .push(crate::midi_clip::MidiNote {
                    id: 1,
                    note: 60,
                    start_beat: 0.0,
                    length_beats: 1.0,
                    velocity: 100,
                    release_velocity: 64,
                    expressions: Vec::new(),
                });
            r.freeze(TapPoint::Dry);
            assert!(!goes_stale(&mut r.app, r.id));
            let note = &mut r.app.midi_library[0].notes[0];
            if edit == 0 {
                note.release_velocity = 10;
            } else {
                note.set_expression(crate::midi_clip::NoteExpressionKind::Pan, 0.5);
            }
            assert!(goes_stale(&mut r.app, r.id), "edit {edit}");
        }
    }

    #[test]
    fn a_fade_or_gain_edit_on_a_sample_clip_makes_a_frozen_track_stale() {
        for edit in 0..4 {
            let mut r = rig();
            r.app.tracks[r.idx]
                .sample_instances
                .push(crate::SampleClipInstance {
                    id: 77,
                    sample_id: 78,
                    placement: crate::clip_placement::Placement::at(0.0),
                    fade_in: crate::clip_mix::ClipFade::default(),
                    fade_out: crate::clip_mix::ClipFade::default(),
                    gain_db: 0.0,
                    stretch: crate::clip_mix::ClipStretch::Off,
                    plays: true,
                });
            r.freeze(TapPoint::Dry);
            assert!(!goes_stale(&mut r.app, r.id));
            let inst = &mut r.app.tracks[r.idx].sample_instances[0];
            match edit {
                0 => inst.fade_in.manual_secs = Some(0.5),
                1 => inst.gain_db = -6.0,
                2 => r.app.declick_clip_edges = !r.app.declick_clip_edges,
                _ => inst.plays = false,
            }
            assert!(goes_stale(&mut r.app, r.id), "edit {edit}");
        }
    }

    /// The tracks whose stored cables reach `id`, the way the digest read them before the view.
    fn stored_feeders(app: &SlimphonicApp, id: u64) -> Vec<u64> {
        let mut feeders: Vec<u64> = app
            .tracks
            .iter()
            .filter(|t| {
                t.route_targets
                    .iter()
                    .any(|e| e.target == RouteTarget::Track(id))
            })
            .map(|t| t.id)
            .collect();
        feeders.sort_unstable();
        feeders
    }

    fn routed_in(app: &SlimphonicApp, id: u64) -> Vec<u64> {
        let mut seen: Vec<u64> = app
            .freeze_digest(id, TapPoint::Wet)
            .upstream
            .iter()
            .filter(|(_, kind, _)| *kind == UpstreamKind::Routed)
            .map(|(source, ..)| *source)
            .collect();
        seen.sort_unstable();
        seen
    }

    #[test]
    fn freeze_digests_are_unchanged_in_a_healthy_song() {
        let mut r = rig();
        let a = add_second_track(&mut r);
        let b = add_second_track(&mut r);
        assert!(r.app.connect_route(a, RouteTarget::Track(r.id), 80.0));
        assert!(r.app.connect_route(b, RouteTarget::Track(r.id), 60.0));
        assert!(r.app.connect_route(a, RouteTarget::Track(b), 50.0));
        let ids: Vec<u64> = r.app.tracks.iter().map(|t| t.id).collect();
        for &id in &ids {
            assert_eq!(
                routed_in(&r.app, id),
                stored_feeders(&r.app, id),
                "into {id}"
            );
            for &source in &ids {
                let stored = r.app.tracks.iter().find(|t| t.id == source).and_then(|t| {
                    t.route_targets
                        .iter()
                        .find(|e| e.target == RouteTarget::Track(id))
                });
                assert_eq!(
                    r.app.route_gain_bits(source, id),
                    stored.map_or(0, |e| e.gain.to_bits()),
                    "{source} into {id}"
                );
            }
        }
        assert_eq!(routed_in(&r.app, r.id), vec![a.min(b), a.max(b)]);
    }

    #[test]
    fn a_freeze_digest_ignores_a_cable_that_is_not_in_effect() {
        let mut r = rig();
        let a = add_second_track(&mut r);
        let b = add_second_track(&mut r);
        // A ring r -> a -> b -> r: the cable leaving the highest id (b's) is cut.
        let cable = |to| {
            vec![crate::RouteEdge {
                target: RouteTarget::Track(to),
                gain: 100.0,
            }]
        };
        let (first, last) = (r.idx, r.app.tracks.len() - 1);
        r.app.tracks[first].route_targets = cable(a);
        r.app.tracks[last - 1].route_targets = cable(b);
        r.app.tracks[last].route_targets = cable(r.id);
        assert_eq!(stored_feeders(&r.app, r.id), vec![b], "stored");
        assert!(
            routed_in(&r.app, r.id).is_empty(),
            "not in effect, not in the digest"
        );
        assert_eq!(
            routed_in(&r.app, a),
            vec![r.id],
            "the cables in effect still are"
        );
    }

    #[test]
    fn a_route_gain_change_makes_a_wet_freeze_stale() {
        let mut r = rig();
        let source = add_second_track(&mut r);
        assert!(r.app.connect_route(source, RouteTarget::Track(r.id), 80.0));
        r.freeze(TapPoint::Wet);
        assert!(!goes_stale(&mut r.app, r.id));
        let idx = r.app.tracks.iter().position(|t| t.id == source).unwrap();
        let target = RouteTarget::Track(r.id);
        let edge = r.app.tracks[idx]
            .route_targets
            .iter_mut()
            .find(|e| e.target == target);
        edge.unwrap().gain = 40.0;
        assert!(goes_stale(&mut r.app, r.id));
        assert!(
            why(&r.app, r.id).contains("(routed in) changed"),
            "{}",
            why(&r.app, r.id)
        );
    }

    #[test]
    fn a_mute_or_an_output_gain_change_does_not_make_a_frozen_track_stale() {
        let mut r = frozen_rig(TapPoint::Wet);
        r.handle().set_muted(true);
        r.handle().set_output_gain(30.0);
        r.handle().set_pan(0.3);
        r.app.tracks[r.idx].muted = true;
        r.app.tracks[r.idx].name = "Renamed".to_string();
        r.handle().effects.set_enabled(false);
        assert!(!goes_stale(&mut r.app, r.id));
    }

    #[test]
    fn a_stale_freeze_stays_stale_after_the_edit_is_undone_by_hand() {
        let mut r = frozen_rig(TapPoint::Dry);
        r.app.tempo_bpm = 90.0;
        assert!(goes_stale(&mut r.app, r.id));
        r.app.tempo_bpm = 120.0;
        assert!(goes_stale(&mut r.app, r.id), "sticky until Refreeze");
    }

    #[test]
    fn a_stale_freeze_reopens_stale_and_a_clean_one_reopens_clean() {
        let dir = temp_dir("stale-save");
        let mut r = frozen_rig(TapPoint::Wet);
        r.app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        r.app.save_project_as(dir.clone()).unwrap();
        let (mut clean, driver) = reopen(&dir);
        let id = clean.tracks[0].id;
        assert!(clean.tracks[0].is_frozen());
        assert!(
            !goes_stale(&mut clean, id),
            "the baseline is retaken on load"
        );
        drop(driver);

        r.app.tempo_bpm = 90.0;
        assert!(goes_stale(&mut r.app, r.id));
        r.app.save_project_as(dir.clone()).unwrap();
        let (mut stale, driver) = reopen(&dir);
        let id = stale.tracks[0].id;
        assert!(stale.tracks[0].is_frozen_stale());
        assert!(goes_stale(&mut stale, id));
        assert!(why(&stale, id).starts_with("Out of date"));
        drop(driver);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reopened_project_with_a_clap_effect_is_not_stale() {
        let dir = temp_dir("stale-clap");
        let mut r = rig();
        let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled gate scans")
            .remove(0);
        let handle = r.handle();
        r.app.add_effect_to_chain(
            &handle.effects,
            &crate::AnyPluginInfo::from_arc(Arc::new(info)),
        );
        r.freeze(TapPoint::Wet);
        r.app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        r.app.save_project_as(dir.clone()).unwrap();
        let (mut app, driver) = reopen(&dir);
        let id = app.tracks[0].id;
        assert!(app.tracks[0].is_frozen());
        assert!(!goes_stale(&mut app, id));
        // The plugin's state settles over the next frames; none of that counts.
        for _ in 0..20 {
            driver.pump_blocks(1, 256);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!goes_stale(&mut app, id));
        drop(driver);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_file_without_the_stale_flag_loads_the_track_unfrozen() {
        assert_loads_unfrozen("no-stale-flag", |dir, _, _| {
            edit_project(dir, |f| {
                f.as_object_mut().unwrap().remove("stale");
            });
        });
    }

    #[test]
    fn refreeze_clears_stale_in_one_undo_step_and_undo_brings_it_back() {
        let mut r = frozen_rig(TapPoint::Dry);
        r.app.tempo_bpm = 90.0;
        assert!(goes_stale(&mut r.app, r.id));
        let steps = r.app.undo.undo_stack.len();
        r.app.apply_freeze_action(&[r.id], FreezeAction::Refreeze);
        assert!(r.app.freeze.is_running(), "{:?}", r.app.status.text());
        finish(&mut r.app);
        let frozen = r.app.tracks[r.idx].frozen.clone().unwrap();
        assert!(!frozen.stale);
        assert_eq!(frozen.render, 2);
        assert_eq!(
            frozen.song_end_secs,
            crate::time::seconds_at_beat(frozen.song_end_beats, 90.0)
        );
        assert!(peak(&r.app.frozen_path(r.id, 2)) > 0.1);
        assert_eq!(r.app.undo.undo_stack.len(), steps + 1);
        assert!(!goes_stale(&mut r.app, r.id), "a new baseline");
        r.app.undo();
        let back = r.app.tracks[r.idx].frozen.clone().unwrap();
        assert!(back.stale);
        assert_eq!(back.render, 1);
    }

    #[test]
    fn a_cancelled_refreeze_keeps_the_old_file_playing_and_the_chain_switch_alone() {
        let mut r = frozen_rig(TapPoint::Wet);
        r.handle().effects.set_enabled(false);
        r.app.tempo_bpm = 90.0;
        assert!(goes_stale(&mut r.app, r.id));
        r.app.apply_freeze_action(&[r.id], FreezeAction::Refreeze);
        assert!(r.app.freeze.is_running());
        assert!(
            !r.handle().effects.is_enabled(),
            "the switch is not touched"
        );
        assert!(!r.app.freeze.published.contains_key(&r.id));
        r.app.freeze.run.as_ref().unwrap().progress.cancel();
        finish(&mut r.app);
        assert!(!r.handle().effects.is_enabled(), "still off");
        let frozen = r.app.tracks[r.idx].frozen.clone().unwrap();
        assert_eq!(frozen.render, 1);
        assert!(frozen.stale, "still out of date");
        assert!(
            r.app.freeze.published.contains_key(&r.id),
            "the file plays again"
        );
        let before = r.processed();
        r.play(20);
        assert!(r.played() > 0);
        assert_eq!(r.processed(), before);
    }

    #[test]
    fn a_digest_of_tracks_that_sidechain_each_other_terminates() {
        let mut r = rig();
        let other = add_second_track(&mut r);
        let slot = |name: &str| {
            crate::effects::EffectSlot::new(
                name.to_string(),
                crate::plugin_source::PluginSource::Ladspa {
                    path: PathBuf::new(),
                    index: 0,
                },
                Vec::new(),
                Box::new(Halve(Arc::new(AtomicUsize::new(0)))),
                None,
            )
        };
        let other_idx = r.app.tracks.iter().position(|t| t.id == other).unwrap();
        let loop_back = slot("Loop");
        // A loop the resolver would cut, set live: the digest walk must end on one anyway.
        loop_back.set_live(crate::effects::SlotInput::Sidechain, Some(r.id));
        r.app.tracks[other_idx]
            .track
            .effects
            .edit(|slots| slots.push(loop_back));
        r.handle().effects.snapshot()[0]
            .set_live(crate::effects::SlotInput::Sidechain, Some(other));
        let first = r.app.freeze_digest(r.id, TapPoint::Wet);
        assert_eq!(first.upstream.len(), 1);
        assert_eq!(first, r.app.freeze_digest(r.id, TapPoint::Wet));
    }

    #[test]
    fn a_changed_tempo_map_changes_the_digest_and_names_the_tempo() {
        let r = rig();
        let flat = r.app.project_map();
        let ramp = crate::tempo_map::test_ramp_map();
        let on_flat = r.app.freeze_digest_on(&flat, r.id, TapPoint::Dry);
        assert_eq!(on_flat, r.app.freeze_digest(r.id, TapPoint::Dry));
        let on_ramp = r.app.freeze_digest_on(&ramp, r.id, TapPoint::Dry);
        assert_eq!(on_ramp, r.app.freeze_digest_on(&ramp, r.id, TapPoint::Dry));
        assert_eq!(
            on_flat.changes(&on_ramp, |_| String::new()),
            ["the tempo changed"]
        );
        let mut later = ramp.clone();
        later.segments[1].to_bpm = 100.0;
        let on_later = r.app.freeze_digest_on(&later, r.id, TapPoint::Dry);
        assert_ne!(
            on_ramp.total(),
            on_later.total(),
            "a segment's end tempo counts"
        );
    }

    /// A placeholder for a plugin that is not installed.
    fn missing_plugin(name: &str) -> Arc<crate::missing_plugin::MissingPlugin> {
        let path = PathBuf::from("/nonexistent").join(format!("{name}.clap"));
        Arc::new(crate::missing_plugin::MissingPlugin {
            source: crate::plugin_source::PluginSource::clap(&path, name),
            display_name: name.to_string(),
            saved: crate::app_undo::RemovedEffect {
                params: Vec::new(),
                state: None,
            },
            reason: crate::missing_plugin::MissingReason::NotFound { path },
        })
    }

    /// The rig's effect is replaced by a placeholder.
    fn lose_the_effect(r: &Rig) {
        r.handle().effects.edit(|slots| {
            slots[0] = crate::effects::EffectSlot::new_missing(missing_plugin("Halver"));
        });
    }

    /// The rig's instrument is replaced by a placeholder.
    fn lose_the_instrument(r: &mut Rig) {
        r.handle().set_instrument(None);
        r.app.tracks[r.idx].slot = crate::InstrumentSlot::Missing {
            plugin: missing_plugin("Dcee"),
            sample_path: None,
        };
    }

    #[test]
    fn refreeze_and_bake_are_refused_while_a_plugin_is_missing() {
        for lose_instrument in [false, true] {
            let mut r = rig();
            r.freeze(TapPoint::Dry);
            r.app.tracks[r.idx].frozen.as_mut().unwrap().stale = true;
            let name = if lose_instrument {
                lose_the_instrument(&mut r);
                "Dcee"
            } else {
                lose_the_effect(&r);
                "Halver"
            };

            r.app.status.clear();
            r.app.begin_refreeze(&[r.id]);
            assert!(!r.app.freeze.is_running());
            assert_eq!(
                r.app.status.text().map(str::to_string),
                Some(format!("{name} is missing"))
            );

            r.app.status.clear();
            r.app.begin_bake(&[r.id], TapPoint::Dry);
            assert!(!r.app.freeze.is_running());
            assert_eq!(
                r.app.status.text().map(str::to_string),
                Some(format!("{name} is missing"))
            );

            r.app.unfreeze_tracks(&[r.id]);
            r.app.status.clear();
            r.app.begin_freeze(&[r.id], TapPoint::Wet);
            assert!(!r.app.freeze.is_running());
            assert_eq!(
                r.app.status.text().map(str::to_string),
                Some(format!("{name} is missing"))
            );
            assert!(!r.app.tracks[r.idx].is_frozen());
        }
    }

    #[test]
    fn a_frozen_track_with_a_missing_plugin_keeps_playing_its_file() {
        let mut r = rig();
        r.freeze(TapPoint::Wet);
        lose_the_effect(&r);
        lose_the_instrument(&mut r);
        assert!(r.app.tracks[r.idx].is_frozen());
        r.play(10);
        assert!(r.played() > 0, "the file plays");
    }

    /// The app follows a 100 BPM clock: the tempo played is the clock's, the project's stays.
    fn follow_a_100_bpm_clock(app: &mut SlimphonicApp) {
        app.tempo_row.from_outside = true;
        app.tempo_row.external_bpm = Some(100.0);
    }

    #[test]
    fn following_a_clock_and_its_trim_steps_leave_a_frozen_tracks_digest_alone() {
        let mut r = frozen_rig(TapPoint::Dry);
        let before = r.app.freeze_digest(r.id, TapPoint::Dry);
        follow_a_100_bpm_clock(&mut r.app);
        for trim in [0.0, 0.0021, 0.004, -0.003, 0.005] {
            r.app.tempo_row.follow_trim = trim;
            assert_eq!(r.app.freeze_digest(r.id, TapPoint::Dry), before, "{trim}");
            assert!(!goes_stale(&mut r.app, r.id), "stale at trim {trim}");
        }
        r.app.tempo_row.from_outside = false;
        r.app.tempo_row.external_bpm = None;
        assert_eq!(r.app.freeze_digest(r.id, TapPoint::Dry), before);
    }

    #[test]
    fn a_freeze_while_following_renders_the_project_and_the_engine_returns_to_the_played_map() {
        let mut r = rig();
        follow_a_100_bpm_clock(&mut r.app);
        let audio = r.app.audio.as_ref().unwrap();
        audio.publish_map(r.app.played_map());
        assert_eq!(audio.published_start_bpm(), 100.0);
        let end_beats = f64::from(r.app.song_length_beats());
        r.app.begin_freeze(&[r.id], TapPoint::Dry);
        assert!(r.app.freeze.is_running(), "{:?}", r.app.status.text());
        let audio = r.app.audio.as_ref().unwrap();
        assert_eq!(audio.published_start_bpm(), 120.0, "the render's tempo");
        assert_eq!(r.app.played_map().start_bpm, 120.0, "held for the render");
        finish(&mut r.app);
        let frozen = r.app.tracks[r.idx].frozen.as_ref().expect("frozen");
        // 120 BPM: two beats a second.
        assert!((frozen.song_end_secs - end_beats / 2.0).abs() < 1e-9);
        assert!(
            !goes_stale(&mut r.app, r.id),
            "stale after a follower's freeze"
        );
        assert!((r.app.played_map().start_bpm - 100.0).abs() < 0.5);
    }

    #[test]
    fn in_internal_mode_the_project_map_is_the_played_map_and_a_freeze_is_bit_identical() {
        let mut r = rig();
        assert_eq!(r.app.project_map(), r.app.played_map());
        r.freeze(TapPoint::Dry);
        let files = r.frozen_files();
        assert_eq!(files.len(), 1);
        let bytes = std::fs::read(&files[0]).unwrap();
        // Taken on the code before the two maps were told apart.
        assert_eq!(
            (bytes.len(), crate::names::fnv1a(&bytes)),
            (960_044, 2_279_684_120_802_790_349)
        );
        assert_eq!(r.app.project_map(), r.app.played_map());
    }

    /// The test probe as an effect, which logs the host's `clap.render` calls.
    fn probe_slot() -> Arc<crate::effects::EffectSlot> {
        let info = crate::clap_host::test_probe_tests::probe_info();
        let (effect, controls) = crate::clap_host::instantiate(&info, 48_000, 512).expect("loads");
        crate::effects::EffectSlot::new(
            "Probe".to_string(),
            crate::plugin_source::PluginSource::Clap {
                path: info.path.clone(),
                plugin_id: info.plugin_id.clone(),
            },
            controls,
            effect,
            None,
        )
    }

    /// A freeze's render ends (or is cancelled): at the stream's reopening the probe's last
    /// call is REALTIME (`CALL_RENDER_REALTIME`, the probe's code 5).
    fn freeze_opens_stream_in_real_time(cancel: bool) {
        const CALL_RENDER_REALTIME: u8 = 5;
        let mut r = rig();
        let slot = probe_slot();
        r.handle().effects.edit(|slots| slots.push(slot.clone()));
        let seen: Arc<std::sync::Mutex<Vec<Vec<u8>>>> = Arc::default();
        let (watched, log) = (slot.clone(), seen.clone());
        r.driver.on_open(move || {
            let state = watched
                .save_state(None)
                .and_then(crate::plugin_source::SavedPluginState::into_clap)
                .expect("clap.state");
            log.lock()
                .unwrap()
                .push(crate::clap_host::test_probe_tests::decode_probe_calls(
                    &state,
                ));
        });
        r.app.begin_freeze(&[r.id], TapPoint::Dry);
        assert!(r.app.freeze.is_running(), "{:?}", r.app.status.text());
        if cancel {
            r.app.freeze.run.as_ref().unwrap().progress.cancel();
        }
        finish(&mut r.app);
        let opens = seen.lock().unwrap();
        assert_eq!(opens.len(), 1, "the stream reopened once");
        assert_eq!(
            opens[0].last(),
            Some(&CALL_RENDER_REALTIME),
            "the probe was still offline when the stream reopened: {:?}",
            opens[0]
        );
    }

    #[test]
    fn the_plugins_are_back_in_real_time_before_the_stream_reopens_for_a_finished_freeze() {
        freeze_opens_stream_in_real_time(false);
    }

    #[test]
    fn the_plugins_are_back_in_real_time_before_the_stream_reopens_for_a_cancelled_freeze() {
        freeze_opens_stream_in_real_time(true);
    }
}
