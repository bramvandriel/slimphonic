//! The bundled Drum Kit's dedicated editor panel. A 4x4 pad grid of the kit's first 16 pads
//! (MIDI notes 36..=51 in a fresh kit; a kit may hold more, which play but are not shown, said
//! on the Status bar after an import), each pad colored by its choke group via
//! `name_color::choke_group_color`; pressing a pad plays it until the
//! button is released, a click selects it and shows its settings (its
//! Mode, Run / Gate / Envelope, and in Envelope its envelope) in the
//! middle pane; the third pane holds the
//! kit's output bus in its signal order: Glue, Transients, Warmth. A sample loads onto the selected pad
//! through "Browse for sample N", or is dragged from the Browser or the
//! OS file manager straight onto a pad (`RawInput::hovered_files`/
//! `dropped_files`, which reaches a plugin editor's separate viewport
//! unlike the app's own `DragPayload`).

use crate::texts;
#[cfg(test)]
use crate::ui::icons;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use super::effects_ui::AppDrag;
use super::list_click::{rename_click, ListClick};
use super::widgets::db_format;
use super::widgets::{
    adsr_cluster_format, draw_adsr_knob_cluster, split_hold, AdsrLabels, AdsrLayout,
    ADSR_PARAM_NAMES,
};
use super::widgets::{
    button_pill, control_pill_row, flat_field, top_row_gap, widget_state_scope_why, BrowseDialog,
    PillSpec, PILL_SPACING,
};
use super::widgets::{
    knob_column, knob_control_ui, label_and_right_knobs, pan_knob_control_ui, right_aligned_knob,
    titled_pane, warmth_knob, widget_state_scope, InlineRename, KnobFormat, KnobSize, RenameEvent,
    WidgetState, ADSR_KNOB_SPACING,
};
use crate::file_kind::{has_extension, FileKind};
use crate::load_safety::LoadWarnings;
use clap_abi::{
    ClapDrumkitLayer, CLAP_DRUMKIT_LAYER_CC_RANGES, CLAP_DRUMKIT_MAX_LAYERS, CLAP_DRUMKIT_MAX_PADS,
};

mod kit_report;
mod kit_source;
#[cfg(test)]
mod panel_tests;
mod sfz_export;
#[cfg(test)]
mod sfz_export_tests;
mod sfz_import;
use crate::{name_color, truncate_label, InstrumentHandle};
pub(crate) use kit_report::{kit_window, unreadable_sounds, KitOutcome, KitWindow};
pub(crate) use kit_source::KitSource;

/// The pads the panel shows, and the ones with parameters of their own (the plugin's
/// `PAD_COUNT`); a kit's later pads play at the defaults on their layers' own settings (B28).
pub(crate) const PAD_COUNT: usize = clap_abi::CLAP_DRUMKIT_PAD_COUNT as usize;
/// Must match `plugins/slimphonic_drumkit/src/lib.rs`'s own
/// `FIRST_PAD_NOTE` exactly.
pub(crate) const FIRST_PAD_NOTE: u8 = 36;
/// A pad tile's side (56 px + 10 %, room for each pad's envelope in Pad
/// Settings) and the gap between tiles: the preset bar's button grid.
const PAD_SIZE: f32 = super::preset_ui::BAR_CELL;
const PAD_SPACING: f32 = super::preset_ui::BAR_GAP;
/// The rename field's inner margin, inside the pad's own rect.
const PAD_RENAME_MARGIN: f32 = 2.0;
/// Mirrors the plugin's param-id layout; `handle.controls` is indexed
/// by param id directly.
pub(crate) const SLOTS_PER_PAD: usize = 4;
pub(crate) const SLOT_VOLUME_DB: usize = 0;
pub(crate) const SLOT_PAN: usize = 1;
pub(crate) const SLOT_TUNE: usize = 2;
pub(crate) const SLOT_CHOKE_GROUP: usize = 3;
pub(crate) const GLUE_PARAM_ID: usize = PAD_COUNT * SLOTS_PER_PAD;
pub(crate) const WARMTH_PARAM_ID: usize = GLUE_PARAM_ID + 1;
/// Each pad's Mode (stepped, `MODE_NAMES`): what a note-off does.
pub(crate) const MODE_BASE_ID: usize = WARMTH_PARAM_ID + 1;
/// Each pad's eight envelope params, in `widgets::ADSR_PARAM_NAMES`
/// order, from here on; played only in Envelope mode.
const ENVELOPE_BASE_ID: usize = MODE_BASE_ID + PAD_COUNT;
const ENVELOPE_SLOTS_PER_PAD: usize = 8;
/// The bus's Transients knob, 0..100 % with 50 neutral.
pub(crate) const TRANSIENTS_PARAM_ID: usize = ENVELOPE_BASE_ID + PAD_COUNT * ENVELOPE_SLOTS_PER_PAD;
pub(crate) const PARAM_COUNT: usize = TRANSIENTS_PARAM_ID + 1;
/// The Mode's values, in order (the plugin's `PadMode`).
pub(crate) const MODE_NAMES: [&str; 3] = ["Run", "Gate", "Env"];
/// The Mode value that plays the pad's own envelope.
pub(crate) const MODE_ENVELOPE: usize = 2;

/// The ids of `pad`'s envelope params, in `ADSR_PARAM_NAMES` order: what
/// `draw_adsr_knob_cluster` takes.
pub(crate) fn envelope_indices(pad: usize) -> [usize; ENVELOPE_SLOTS_PER_PAD] {
    std::array::from_fn(|slot| ENVELOPE_BASE_ID + pad * ENVELOPE_SLOTS_PER_PAD + slot)
}

/// The knob format the panel draws control `index` with where it isn't
/// linear (the envelopes' time knobs), for
/// `effects_ui::panel_knob_formats`.
pub(crate) fn tapered_knob_format(index: usize) -> Option<KnobFormat> {
    if !(ENVELOPE_BASE_ID..TRANSIENTS_PARAM_ID).contains(&index) {
        return None;
    }
    adsr_cluster_format((index - ENVELOPE_BASE_ID) % ENVELOPE_SLOTS_PER_PAD)
}

/// The plugin's params as the panel sees them, each at its default (the
/// names, ranges and defaults `plugins/slimphonic_drumkit` declares;
/// `probe_controls_match_the_plugin` checks): what the panel's size is
/// measured with.
pub(crate) fn probe_controls() -> Vec<crate::effects::EffectControl> {
    let mut specs: Vec<(String, f32, f32, f32)> = Vec::with_capacity(PARAM_COUNT);
    for pad in 1..=PAD_COUNT {
        specs.push((format!("Pad {pad} Volume"), -30.0, 6.0, 0.0));
        specs.push((format!("Pad {pad} Pan"), -1.0, 1.0, 0.0));
        specs.push((format!("Pad {pad} Tune"), -24.0, 24.0, 0.0));
        specs.push((format!("Pad {pad} Choke Group"), 0.0, 16.0, 0.0));
    }
    specs.push(("Glue".to_string(), 0.0, 100.0, 0.0));
    specs.push(("Warmth".to_string(), 0.0, 100.0, 0.0));
    for pad in 1..=PAD_COUNT {
        specs.push((format!("Pad {pad} Mode"), 0.0, 2.0, 0.0));
    }
    let envelope = [
        (0.0, 32_000.0, 0.0),
        (-1.0, 1.0, 0.0),
        (0.0, 4_000.0, 0.0),
        (0.0, 32_000.0, 0.0),
        (-1.0, 1.0, 0.0),
        (0.0, 1.0, 1.0),
        (0.0, 32_000.0, 3.0),
        (-1.0, 1.0, 0.0),
    ];
    for pad in 1..=PAD_COUNT {
        for (name, (min, max, default)) in ADSR_PARAM_NAMES.iter().zip(envelope) {
            specs.push((format!("Pad {pad} {name}"), min, max, default));
        }
    }
    specs.push(("Transients".to_string(), 0.0, 100.0, 50.0));
    super::panel_probe::probe_controls_from(specs)
}

/// Pad `pad`'s parameter in `slot`: `None` for a pad past the first 16, which has none (B28),
/// so no index by pad ever reaches another pad's or the bus's parameter.
pub(crate) fn pad_control(
    handle: &InstrumentHandle,
    pad: usize,
    slot: usize,
) -> Option<&crate::effects::EffectControl> {
    if pad >= PAD_COUNT {
        return None;
    }
    handle.controls.get(pad * SLOTS_PER_PAD + slot)
}

/// Pad `pad`'s Mode parameter; `None` for a pad past the first 16 or a kit from before pads had a Mode.
pub(crate) fn pad_mode_control(
    handle: &InstrumentHandle,
    pad: usize,
) -> Option<&crate::effects::EffectControl> {
    if pad >= PAD_COUNT {
        return None;
    }
    handle.controls.get(MODE_BASE_ID + pad)
}

/// Sets `pad`'s choke group; nothing for a pad without parameters.
fn set_choke_group(handle: &InstrumentHandle, pad: usize, group: f32) {
    if let Some(control) = pad_control(handle, pad, SLOT_CHOKE_GROUP) {
        crate::parameters::apply_user_edit(control, group);
    }
}

/// `pad`'s choke group, 0 (none) for a pad without parameters.
fn choke_group_of(handle: &Arc<InstrumentHandle>, pad: usize) -> u8 {
    pad_control(handle, pad, SLOT_CHOKE_GROUP)
        .map_or(0, |c| c.value.get().round().clamp(0.0, 255.0) as u8)
}

/// Puts the sound file at `path` on `pad` if its header reads: `None` if not (the pad is
/// left alone), else whether the plugin could also decode it, which only the load can tell.
pub(crate) fn load_pad(
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
    path: &str,
) -> Option<bool> {
    audio_decode::AudioFileDecoder::open(Path::new(path)).ok()?;
    let read = track.with_clap_main_thread(|main| main.load_drum_pad(pad as u32, path));
    Some(read.unwrap_or(false))
}

/// Loads an SFZ key's `layers` onto `pad` (the plugin's
/// `load_pad_layers`).
fn load_pad_layers(
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
    layers: &[(String, ClapDrumkitLayer)],
) -> bool {
    track
        .with_clap_main_thread(|main| main.load_drum_pad_layers(pad as u32, layers))
        .unwrap_or(false)
}

/// The running kit's pads that hold layers, in pad order: each with its pad index, its key,
/// its name as the plugin reports it and its layers (the plugin's `get_pad_layers`).
pub(crate) fn running_kit_pads(
    track: &Arc<crate::audio::TrackHandle>,
) -> Vec<(usize, sfz_import::KitPad)> {
    let names = track.note_names_cached();
    track
        .with_clap_main_thread(|main| {
            (0..CLAP_DRUMKIT_MAX_PADS)
                .filter_map(|pad| {
                    let layers = main.drum_pad_layers(pad);
                    let key = main.drum_pad_key(pad).filter(|_| !layers.is_empty())?;
                    let label = names
                        .iter()
                        .find(|e| e.key == i16::from(key))
                        .map(|e| e.name.clone());
                    Some((pad as usize, sfz_import::KitPad { key, label, layers }))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Puts `pad` on MIDI key `key` (`None`: none).
fn set_pad_key(track: &Arc<crate::audio::TrackHandle>, pad: usize, key: Option<u8>) -> bool {
    track
        .with_clap_main_thread(|main| main.set_drum_pad_key(pad as u32, key))
        .unwrap_or(false)
}

/// Sets controller `cc`'s starting value (an SFZ `set_ccN`).
fn set_cc_default(track: &Arc<crate::audio::TrackHandle>, cc: u8, value: u8) -> bool {
    track
        .with_clap_main_thread(|main| main.set_drum_cc_default(cc, value))
        .unwrap_or(false)
}

/// The kit's note names keyed by panel pad (`FIRST_PAD_NOTE + pad`), whatever key each pad
/// plays on (an SFZ kit's own): what the pad grid's labels look up. A plugin that reports no
/// pad keys keeps its names.
pub(crate) fn pad_names(
    track: &Arc<crate::audio::TrackHandle>,
) -> Vec<crate::clap_host::ClapNoteNameEntry> {
    let names = track.note_names_cached();
    let keys = track
        .with_clap_main_thread(|main| main.drum_pad_keys(PAD_COUNT as u32))
        .unwrap_or_default();
    if keys.is_empty() {
        return names;
    }
    keys.iter()
        .enumerate()
        .filter_map(|(pad, key)| {
            let key = (*key)?;
            let entry = names.iter().find(|e| e.key == key as i16)?;
            Some(crate::clap_host::ClapNoteNameEntry {
                name: entry.name.clone(),
                key: FIRST_PAD_NOTE as i16 + pad as i16,
            })
        })
        .collect()
}

/// The MIDI key pad `pad` plays on: the plugin's, else a fresh kit's (36 + pad for the first
/// 16 pads, none beyond them).
pub(crate) fn pad_key(track: &crate::audio::TrackHandle, pad: usize) -> Option<u8> {
    track
        .with_clap_main_thread(|main| main.drum_pad_key(pad as u32))
        .flatten()
        .or_else(|| (pad < PAD_COUNT).then(|| FIRST_PAD_NOTE + pad as u8))
}

/// The key one of the first 16 pads plays on, 36 + pad when it has none.
pub(crate) fn pad_note(track: &crate::audio::TrackHandle, pad: usize) -> u8 {
    pad_key(track, pad).unwrap_or(FIRST_PAD_NOTE + pad as u8)
}

/// Empties `pad`: no sample, no name (the plugin's `clear_pad`).
fn clear_pad(track: &Arc<crate::audio::TrackHandle>, pad: usize) -> bool {
    track
        .with_clap_main_thread(|main| main.clear_drum_pad(pad as u32))
        .unwrap_or(false)
}

/// Overrides `pad`'s own display name — see `crates/clap_abi`'s own
/// `set_pad_name` doc comment.
pub(crate) fn set_pad_name(track: &Arc<crate::audio::TrackHandle>, pad: usize, name: &str) -> bool {
    track
        .with_clap_main_thread(|main| main.set_drum_pad_name(pad as u32, name))
        .unwrap_or(false)
}

/// The user's home folder, else the working directory.
fn home_or_here() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// The kit files directly inside `dir`, sorted.
pub(super) fn kit_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = crate::polled_cache::read_dir_entries(dir)
        .into_iter()
        .filter(|(path, is_dir)| !is_dir && FileKind::Kit.is(path))
        .map(|(path, _)| path)
        .collect();
    files.sort();
    files
}

/// Imports the kit `picked` names: that `.sfz` for samples and an `.idf`
/// beside it for names, or a picked `.idf` and the `.sfz` beside it.
/// Returns a status message. `load_guarded`-wrapped:
/// a genuinely unexpected panic while parsing/loading becomes a clean
/// status message instead of taking the process down.
#[cfg(test)]
fn import_kit_from_dir(track: &Arc<crate::audio::TrackHandle>, picked: &Path) -> String {
    import_kit(track, picked).unwrap_or_else(|e| e)
}

/// `import_kit_from_dir` telling whether the kit was taken: `Err` when it was refused (no
/// `.sfz`, unparseable, every sample missing), so a caller that made a track for it can take it
/// back.
pub(crate) fn import_kit(
    track: &Arc<crate::audio::TrackHandle>,
    picked: &Path,
) -> Result<String, String> {
    match import_kit_outcome(track, picked) {
        Ok(outcome) => Ok(outcome.message()),
        Err(outcome) => Err(outcome.message()),
    }
}

/// `import_kit` with the outcome's two parts kept apart.
pub(crate) fn import_kit_outcome(
    track: &Arc<crate::audio::TrackHandle>,
    picked: &Path,
) -> Result<KitOutcome, KitOutcome> {
    let started = std::time::Instant::now();
    // A panic inside the import becomes one problem; the outcome itself rides in the `Ok`.
    let result = crate::load_safety::load_guarded(|| Ok(import_kit_from_dir_impl(track, picked)))
        .unwrap_or_else(|panic| {
            // Pads may be half written: an undo step all the same.
            let imported = Some(picked.to_path_buf());
            Err(KitOutcome {
                imported,
                ..KitOutcome::problem(panic)
            })
        });
    crate::app_state::log_slow_job("kit import", started.elapsed(), || {
        picked.display().to_string()
    });
    result
}

/// The sentence for `beyond` pads a window with room for `shows` does not show; the one wording
/// both panels and Send to Drum Kit use.
pub(crate) fn not_shown_sentence(shows: usize, beyond: usize) -> String {
    format!("This window shows {shows} pads: the other {beyond} play but are not shown.")
}

/// That sentence for the pads `track`'s kit holds past the first `shows` (they play from their
/// keys), `None` when there are none.
pub(crate) fn hidden_pads_line(
    track: &Arc<crate::audio::TrackHandle>,
    shows: usize,
) -> Option<String> {
    let beyond = track
        .with_clap_main_thread(|main| main.drum_pad_keys(CLAP_DRUMKIT_MAX_PADS))
        .unwrap_or_default()
        .iter()
        .skip(shows)
        .filter(|key| key.is_some())
        .count();
    (beyond > 0).then(|| not_shown_sentence(shows, beyond))
}

/// What a kit window's busy job does (`BusyJob::Kit`); `shows` is how many pads the window
/// shows, for the line naming the ones it does not (`hidden_pads_line`).
pub(crate) enum KitWork {
    /// Import the kit this file names (`import_kit`).
    Import { file: PathBuf, shows: usize },
    /// `drop_files_on_pads`.
    Drop {
        files: Vec<PathBuf>,
        pads: std::ops::Range<usize>,
        shows: usize,
    },
    /// Write the running kit as `<name>/<name>.sfz` under `dir` (`sfz_export`).
    Export {
        dir: PathBuf,
        name: String,
        handle: Arc<InstrumentHandle>,
    },
}

/// A kit import or file drop waiting for its busy cursor; its outcome lands in `window`'s report.
pub(crate) struct KitJob {
    track: Arc<crate::audio::TrackHandle>,
    window: KitWindow,
    work: KitWork,
}

impl KitJob {
    /// `heartbeat`: the callback's, so saving the state takes no audio lock; `None` with no
    /// stream.
    pub(crate) fn run(self, ctx: &egui::Context, heartbeat: Option<&std::sync::atomic::AtomicU64>) {
        // For the undo step of a kit import; sample loads are none.
        let imports = match &self.work {
            KitWork::Import { .. } => true,
            KitWork::Drop { files, .. } => files.iter().any(|f| FileKind::Kit.is(f)),
            KitWork::Export { .. } => false,
        };
        let before = imports
            .then(|| self.track.save_instrument_state(heartbeat))
            .flatten();
        let (mut outcome, shows) = match self.work {
            KitWork::Export { dir, name, handle } => {
                let pads = running_kit_pads(&self.track);
                let result = sfz_export::export_kit(pads, Some(&handle), &dir, &name);
                self.window.post(ctx, sfz_export::outcome(result));
                return;
            }
            KitWork::Import { file, shows } => {
                let outcome = import_kit_outcome(&self.track, &file).unwrap_or_else(|e| e);
                (outcome, shows)
            }
            KitWork::Drop { files, pads, shows } => {
                let kit = &self.window.name;
                (drop_files_on_pads(&self.track, kit, &files, pads), shows)
            }
        };
        // A kit that loaded says which of its pads the window leaves out.
        if let (Some(info), Some(line)) = (&mut outcome.info, hidden_pads_line(&self.track, shows))
        {
            info.push(' ');
            info.push_str(&line);
        }
        if let (Some(file), Some(before)) = (outcome.imported.take(), before) {
            self.window.keep_imported(ctx, file, before.encode());
        }
        self.window.post(ctx, outcome);
    }
}

/// Runs `work` behind the busy cursor (the next frame), or at once when `ctx` has no busy slot
/// (a panel drawn on its own).
pub(crate) fn run_kit_work(
    ctx: &egui::Context,
    track: &Arc<crate::audio::TrackHandle>,
    window: KitWindow,
    work: KitWork,
) {
    let job = KitJob {
        track: track.clone(),
        window,
        work,
    };
    match crate::app_state::Busy::of(ctx) {
        Some(busy) => busy.run_when_shown(crate::app_state::BusyJob::Kit(job)),
        None => job.run(ctx, None),
    }
}

/// What a drop says of the files a kit among them left out.
fn kit_won<'a>(ignored: impl Iterator<Item = &'a PathBuf>) -> String {
    let names: Vec<String> = ignored
        .map(|p| crate::plugin_file_drop::file_name(p))
        .collect();
    format!("The kit won; ignored: {}.", names.join(", "))
}

/// Applies files dropped from the file manager on a Drum Kit or Groovebox window, the one
/// rule for both, and returns what was done and what went wrong. Nothing is opened before its extension
/// has classified it (`FileKind`). A kit file wins: the first one imports (`import_kit`)
/// and every other file is named as ignored. Otherwise the audio files load onto consecutive
/// pads from `pads.start`, up to `pads.end` (the window's last pad or row); those that do not
/// fit are counted, any file that is not audio is refused by name. Pad loads mark the project
/// changed but are no undo steps of their own.
pub(crate) fn drop_files_on_pads(
    track: &Arc<crate::audio::TrackHandle>,
    kit_name: &str,
    files: &[PathBuf],
    pads: std::ops::Range<usize>,
) -> KitOutcome {
    let name = |p: &Path| crate::plugin_file_drop::file_name(p);
    let join = |names: Vec<String>| names.join(", ");
    let of_kind = |kind: FileKind| files.iter().filter(move |p| kind.is(p));
    if let Some(kit) = of_kind(FileKind::Kit).next() {
        let mut outcome = import_kit_outcome(track, kit).unwrap_or_else(|e| e);
        let mut ignored = files.iter().filter(|p| !std::ptr::eq(*p, kit)).peekable();
        if ignored.peek().is_some() {
            outcome.problems.push(kit_won(ignored));
        }
        return outcome;
    }
    let mut outcome = KitOutcome::default();
    let refused: Vec<String> = files
        .iter()
        .filter(|p| !FileKind::Audio.is(p))
        .map(|p| name(p))
        .collect();
    let mut next = pads.start;
    let mut loaded = Vec::new();
    let mut failed = Vec::new();
    let mut left = 0usize;
    let mut unreadable = 0usize;
    let started = std::time::Instant::now();
    for path in of_kind(FileKind::Audio) {
        if next >= pads.end {
            left += 1;
        } else if let Some(read) = load_pad(track, next, &path.display().to_string()) {
            loaded.push(name(path));
            unreadable += usize::from(!read);
            next += 1;
        } else {
            failed.push(name(path));
        }
    }
    crate::app_state::log_slow_job("pad file drop", started.elapsed(), || {
        format!("{} files loaded, {} failed", loaded.len(), failed.len())
    });
    let mut line = match loaded.len() {
        0 => String::new(),
        1 => format!("Loaded {} onto pad {}", loaded[0], pads.start + 1),
        n => format!("{n} files loaded onto pads {}-{}", pads.start + 1, next),
    };
    if left > 0 {
        let sep = if line.is_empty() { "" } else { "; " };
        line.push_str(&format!("{sep}{left} did not fit"));
    }
    if !line.is_empty() {
        line.push('.');
        outcome.info = Some(line);
    }
    match refused.len() {
        0 => {}
        1 => outcome
            .problems
            .push(format!("{} is not an audio file or a kit.", refused[0])),
        _ => outcome
            .problems
            .push(format!("{} are not audio files or kits.", join(refused))),
    }
    if !failed.is_empty() {
        outcome
            .problems
            .push(format!("Could not load {}.", join(failed)));
    }
    outcome
        .problems
        .extend(unreadable_sounds(kit_name, unreadable));
    outcome
}

/// What a kit file says before any sound is decoded.
struct KitPlan {
    sfz: PathBuf,
    /// In key order, a pad's `label` its final name (the `.idf`'s over the kit's own).
    pads: Vec<sfz_import::KitPad>,
    /// Each controller's starting value.
    cc_defaults: [u8; 128],
    idf: bool,
    /// What is missing or left out.
    notes: LoadWarnings,
}

/// Whether `pad` has something to play: a silent layer or a file on disk.
fn has_sound(pad: &sfz_import::KitPad) -> bool {
    (pad.layers.iter()).any(|(path, _)| path.is_empty() || Path::new(path).is_file())
}

/// The plan of the kit `picked` names. `Err` when it cannot be parsed or none of its sounds is
/// on disk.
fn plan_kit(picked: &Path) -> Result<KitPlan, KitOutcome> {
    let Some(dir) = picked.parent() else {
        return Err(KitOutcome::problem(
            "Couldn't resolve that file's own folder.",
        ));
    };
    let files = kit_files(dir);
    // The file beside `picked` with `extension`: the one of its own name, else the first.
    let beside = |extension: &str| {
        let of = || files.iter().filter(|p| has_extension(p, &[extension]));
        let same = of().find(|p| p.file_stem() == picked.file_stem());
        same.or_else(|| of().next()).cloned()
    };
    // A picked `.sfz` is the kit, a picked `.idf` the pads' names; the other is beside it.
    let (sfz_path, idf_path) = if has_extension(picked, &["idf"]) {
        (beside("sfz"), Some(picked.to_path_buf()))
    } else {
        (Some(picked.to_path_buf()), beside("idf"))
    };

    let Some(sfz_path) = sfz_path else {
        return Err(KitOutcome::problem(
            "No .sfz file found in that folder — nothing to import.",
        ));
    };
    let mut warnings = LoadWarnings::default();

    let names = match idf_path.as_deref().map(idf::parse_file) {
        Some(Ok(names)) => names,
        Some(Err(e)) => {
            warnings.push(format!("couldn't read the .idf ({e}), pads left unnamed"));
            Vec::new()
        }
        None => Vec::new(),
    };

    // Resolves `#include`/`#define` and looks for every sound file, decoding none.
    let needs = sfz::needs(&sfz_path, None, audio_decode::AUDIO_EXTENSIONS)
        .map_err(|e| KitOutcome::problem(format!("Couldn't read {}: {e}", sfz_path.display())))?;
    let mut kit = sfz_import::kit_pads(&needs.instrument, dir, &needs.files);
    let instrument = &needs.instrument;
    // A skipped region is never named one by one, only counted, one
    // warning per kind.
    if kit.regions_without_sample > 0 {
        warnings.push("one or more regions had no sample assigned");
    }
    if kit.regions_without_key > 0 {
        warnings.push("one or more regions had no key assigned, so couldn't be placed on a pad");
    }
    if kit.generator_regions > 0 {
        warnings.push("one or more regions use a built-in generator (only *silence plays)");
    }
    if kit.layers_over_limit > 0 {
        warnings.push(format!(
            "a key had more than {CLAP_DRUMKIT_MAX_LAYERS} regions; the rest were left out"
        ));
    }
    if kit.unbuilt_filters > 0 {
        warnings.push(
            "one or more regions use a filter type the Drum Kit can't build; played unfiltered",
        );
    }
    if kit.cc_ranges_over_limit > 0 {
        warnings.push(format!(
            "a region needed more than {CLAP_DRUMKIT_LAYER_CC_RANGES} controller ranges; \
             the first {CLAP_DRUMKIT_LAYER_CC_RANGES} are kept"
        ));
    }
    if kit.pads.len() > CLAP_DRUMKIT_MAX_PADS as usize {
        warnings.push("kit uses more keys than the Drum Kit has pads; extras were not imported");
    }
    let unsupported = instrument.unsupported.iter().map(|(k, n)| (k.as_str(), *n));
    let ignored = kit.ignored.iter().map(|(k, n)| (*k, *n));
    let mut opcodes: Vec<(&str, usize)> = unsupported.chain(ignored).collect();
    if !opcodes.is_empty() {
        opcodes.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        let names: Vec<&str> = opcodes.iter().take(6).map(|(k, _)| *k).collect();
        let more = opcodes.len().saturating_sub(names.len());
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        warnings.push(format!(
            "plays without what the Drum Kit doesn't do yet: {}{more}",
            names.join(", ")
        ));
    }

    kit.pads.truncate(CLAP_DRUMKIT_MAX_PADS as usize);
    // A `.idf` name for a note overrides the kit's own label.
    for pad in &mut kit.pads {
        if let Some(named) = names.iter().find(|e| e.note == i32::from(pad.key)) {
            pad.label = Some(named.name.clone());
        }
    }
    let gone = |path: &str| !path.is_empty() && !Path::new(path).is_file();
    if (kit.pads.iter()).any(|pad| pad.layers.iter().any(|(path, _)| gone(path))) {
        warnings.push("one or more sample files were not found or couldn't be loaded");
    }
    if !kit.pads.iter().any(has_sound) {
        let mut problems = warnings.into_list();
        if problems.is_empty() {
            problems.push("it has no playable sound".to_string());
        }
        return Err(KitOutcome {
            problems,
            ..KitOutcome::default()
        });
    }
    Ok(KitPlan {
        pads: kit.pads,
        cc_defaults: std::array::from_fn(|cc| instrument.cc_default(cc as u16)),
        idf: idf_path.is_some(),
        notes: warnings,
        sfz: sfz_path,
    })
}

/// Puts the kit `picked` names on the pads. `Err` when it is refused (`plan_kit`), the pads
/// left as they were; either way the outcome keeps what was done apart from what went wrong.
fn import_kit_from_dir_impl(
    track: &Arc<crate::audio::TrackHandle>,
    picked: &Path,
) -> Result<KitOutcome, KitOutcome> {
    let plan = plan_kit(picked)?;
    let mut loaded = 0usize;
    let mut loaded_layers = 0usize;
    let mut named = 0;
    let mut used_keys = Vec::new();
    // Sound files on disk that turned out not to decode.
    let mut unreadable = BTreeSet::new();
    for (pad, kit_pad) in plan.pads.iter().enumerate() {
        if !has_sound(kit_pad) {
            clear_pad(track, pad);
            set_pad_key(track, pad, None);
            continue;
        }
        loaded += 1;
        loaded_layers += kit_pad.layers.len();
        if !load_pad_layers(track, pad, &kit_pad.layers) {
            clear_pad(track, pad);
            unreadable.extend(kit_pad.layers.iter().map(|(path, _)| path.clone()));
        }
        set_pad_key(track, pad, Some(kit_pad.key));
        used_keys.push(kit_pad.key);
        if let Some(name) = &kit_pad.label {
            if set_pad_name(track, pad, name) && plan.idf {
                named += 1;
            }
        }
    }
    // The pads the kit leaves over: emptied, the panel's on the lowest keys
    // from 36 the kit doesn't use, the rest on none.
    let mut free_keys = (FIRST_PAD_NOTE..=127).filter(|k| !used_keys.contains(k));
    for pad in plan.pads.len()..CLAP_DRUMKIT_MAX_PADS as usize {
        clear_pad(track, pad);
        let key = if pad < PAD_COUNT {
            free_keys.next()
        } else {
            None
        };
        set_pad_key(track, pad, key);
    }
    for (cc, value) in (0..128u8).zip(plan.cc_defaults) {
        set_cc_default(track, cc, value);
    }
    let half_read = track.with_clap_main_thread(|main| main.unloaded_drum_pads());
    unreadable.extend(half_read.into_iter().flatten().map(|(_, path)| path));
    unreadable.retain(|path| Path::new(path).is_file());

    let idf_note = if plan.idf {
        format!(", {named} named from the .idf")
    } else {
        String::new()
    };
    let hidden = loaded.saturating_sub(PAD_COUNT);
    let hidden_note = if hidden > 0 {
        format!(", {hidden} beyond the panel's {PAD_COUNT} (played from their keys)")
    } else {
        String::new()
    };
    let mut problems = plan.notes.into_list();
    let kit = plan.sfz.file_stem().unwrap_or_default().to_string_lossy();
    problems.extend(unreadable_sounds(&kit, unreadable.len()));
    Ok(KitOutcome {
        info: Some(format!(
            "Loaded {loaded} pad(s), {loaded_layers} layer(s) from {}{hidden_note}{idf_note}.",
            plan.sfz.file_name().unwrap_or_default().to_string_lossy()
        )),
        problems,
        imported: Some(plan.sfz),
    })
}

#[cfg(test)]
mod import_kit_warning_tests {
    use super::*;

    fn temp_kit_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_drumkit_import_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A bare `TrackHandle` (no drum kit plugin actually loaded) makes
    /// `load_pad` fail for every region -- exercising the "sample not
    /// found" category alongside the two purely-parse-level categories
    /// in one pass, without needing a real CLAP instrument or WAV file.
    #[test]
    fn reports_one_category_warning_per_kind_of_skipped_region() {
        let dir = temp_kit_dir("categories");
        std::fs::write(
            dir.join("full_kit.sfz"),
            "<region> sample=kick.wav key=36\n\
             <region> key=38\n\
             <region> sample=snare.wav\n",
        )
        .unwrap();
        let track = crate::audio::TrackHandle::new(1);

        let msg = import_kit_from_dir(&track, &dir.join("full_kit.sfz"));

        assert!(
            msg.contains("no sample assigned"),
            "expected a warning for the region missing sample=, got: {msg:?}"
        );
        assert!(
            msg.contains("no key assigned"),
            "expected a warning for the region missing key=/lokey=, got: {msg:?}"
        );
        assert!(
            msg.contains("not found or couldn't be loaded"),
            "expected a warning for the region that failed to load (no plugin on this bare track), got: {msg:?}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Removes its folder on drop, also when an assert fails.
    struct KitDir(PathBuf);

    impl Drop for KitDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_kit_browser_lists_sfz_and_idf_files_in_any_case_and_nothing_else() {
        let dir = KitDir(temp_kit_dir("browser_case"));
        for name in ["Kit.SFZ", "names.Idf", "kick.wav", "riff.mid", "notes.txt"] {
            std::fs::write(dir.0.join(name), "").unwrap();
        }
        std::fs::create_dir(dir.0.join("folder.sfz")).unwrap();
        let listed: Vec<String> = kit_files(&dir.0)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(listed, ["Kit.SFZ", "names.Idf"]);
    }

    #[test]
    fn an_upper_case_sfz_is_imported_as_the_kit() {
        let dir = KitDir(temp_kit_dir("upper_case"));
        std::fs::write(dir.0.join("Kit.SFZ"), "<region> key=38\n").unwrap();
        let track = crate::audio::TrackHandle::new(1);
        let msg = import_kit_from_dir(&track, &dir.0.join("Kit.SFZ"));
        assert!(!msg.contains("No .sfz file found"), "{msg:?}");
        assert!(msg.contains("no sample assigned"), "{msg:?}");
    }

    /// A kit of 20 keys through the real plugin: every key becomes a pad on
    /// its own key, layers and all, the first 16 in the panel and every one
    /// named for the piano roll; the opcodes it can't play are listed.
    #[test]
    fn every_key_of_a_kit_becomes_a_pad_on_its_own_key() {
        let dir = temp_kit_dir("every_key");
        let tone: Vec<f32> = (0..480).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let mut sfz = String::from("<control> set_cc4=100\n");
        for key in 30..50 {
            for layer in 0..2 {
                let file = format!("k{key}_{layer}.wav");
                wav_writer::write_wav_f32(&dir.join(&file), 1, 48_000, &tone).unwrap();
                sfz.push_str(&format!(
                    "<region> group_label=Drum{key} sample={file} key={key} \
                     seq_length=2 seq_position={} pitcheg_attack=0.1 pitcheg_depth=100\n",
                    layer + 1
                ));
            }
        }
        std::fs::write(dir.join("full_kit.sfz"), sfz).unwrap();
        let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track_with_clap_plugin(
            &crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap"),
            crate::BUNDLED_DRUMKIT_ID,
            "Kit",
        );
        let track = app.tracks[idx].track.clone();

        let msg = import_kit_from_dir(&track, &dir.join("full_kit.sfz"));

        assert!(msg.starts_with("Loaded 20 pad(s), 40 layer(s)"), "{msg}");
        assert!(msg.contains("4 beyond the panel's 16"), "{msg}");
        assert!(msg.contains("pitcheg"), "{msg}");
        let names = track.note_names_cached();
        let keys: Vec<i16> = names.iter().map(|e| e.key).collect();
        assert_eq!(keys, (30..50).collect::<Vec<i16>>());
        assert_eq!(names[19].name, "Drum49");
        assert_eq!(
            pad_note(&track, 0),
            30,
            "the panel's pad 1 plays the kit's first key"
        );
        let panel = pad_names(&track);
        assert_eq!(panel.len(), PAD_COUNT);
        assert_eq!(pad_name(15, &panel), Some("Drum45"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_well_formed_kit_with_no_issues_produces_no_warning_category() {
        // Every region here is missing a sample file and a real
        // instrument (same bare-track limitation as above), so this
        // still can't reach "loaded N pad(s)" > 0 -- it only proves the
        // two purely-parse-level categories (no sample / no key) stay
        // silent when every region is well-formed at the parse level.
        let dir = temp_kit_dir("clean");
        std::fs::write(
            dir.join("full_kit.sfz"),
            "<region> sample=kick.wav key=36\n<region> sample=snare.wav key=38\n",
        )
        .unwrap();
        let track = crate::audio::TrackHandle::new(1);

        let msg = import_kit_from_dir(&track, &dir.join("full_kit.sfz"));

        assert!(!msg.contains("no sample assigned"), "{msg:?}");
        assert!(!msg.contains("no key assigned"), "{msg:?}");
        assert!(!msg.contains("more than 16 pads"), "{msg:?}");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_kit_is_taken_or_refused_from_what_the_parse_says() {
        const MISSING: &str = "one or more sample files were not found";
        let dir = test_tmp::TestDir::new("drumkit_plan");
        wav_writer::write_wav_f32(&dir.join("a.wav"), 1, 48_000, &[0.5; 480]).unwrap();
        // The file's text, how many pads have a sound if it is taken, and what it says.
        for (text, sounding, said) in [
            (
                "<region> sample=a.wav key=36\n<region> sample=gone.wav key=38\n",
                Some(1),
                MISSING,
            ),
            ("<region> sample=gone.wav key=36\n", None, MISSING),
            ("<region> key=36\n", None, "no sample assigned"),
            ("", None, "it has no playable sound"),
        ] {
            let sfz = dir.file("kit.sfz", text);
            let (taken, lines) = match plan_kit(&sfz) {
                Ok(plan) => (
                    Some(plan.pads.iter().filter(|p| has_sound(p)).count()),
                    plan.notes.into_list(),
                ),
                Err(outcome) => (None, outcome.problems),
            };
            assert_eq!(taken, sounding, "{text:?}: {lines:?}");
            assert!(
                lines.iter().any(|l| l.contains(said)),
                "{text:?}: {lines:?}"
            );
        }
        // A folder is no `.sfz` to parse.
        std::fs::create_dir(dir.join("folder.sfz")).unwrap();
        let refused = plan_kit(&dir.join("folder.sfz")).err().expect("refused");
        assert!(
            refused.problems[0].starts_with("Couldn't read"),
            "{refused:?}"
        );
    }
}

/// This frame's drag-and-drop state (OS file drag *or* the app's own
/// Browser-pane sample drag), captured once and handed to every pad.
pub(crate) struct DragState {
    /// Pointer position while dragging or on the drop frame.
    pos: Option<egui::Pos2>,
    /// A file is currently hovering over the window (dragged, not yet
    /// released) — drives the "brighten while hovering" cue.
    hovering: bool,
    /// The dropped file's path, if one was released onto this window
    /// this frame — either an OS file drop, or the app's own drag
    /// resolving here (see `app_drag_resolved`'s own doc comment).
    dropped_path: Option<PathBuf>,
    /// Every file an OS file drop released onto this window this frame, in the file
    /// manager's order (`drop_files_on_pads`): an OS drop names no pad, so the window applies
    /// it as one.
    dropped_files: Vec<PathBuf>,
    /// Whether the app's own Browser-pane drag (not an OS file drop)
    /// ended this frame, over this window, regardless of whether it
    /// landed on a pad — the caller (`SlimphonicApp::draw_instrument_
    /// windows`) needs this to clear its own `dragging` field, since an
    /// OS file drop clears itself (`i.raw.dropped_files` is a one-frame
    /// edge egui manages), but the app-level drag has no such per-
    /// viewport mechanism of its own — it's driven by `AppDrag::
    /// released`, itself the ROOT window's own release state.
    app_drag_resolved: bool,
    /// Whether `pos` is trustworthy for per-pad hit-testing. `true` for
    /// the app's own Browser-pane drag (`pos` is the ROOT-authoritative,
    /// continuously-updated position `AppDrag` hands down). `false` for
    /// an OS-level file drag: confirmed against winit's own X11 XDND
    /// handling (`platform_impl/linux/x11/event_processor.rs`) that
    /// neither `XdndPosition` (delivered on every real move) nor
    /// `XdndDrop` carries any position at all -- `HoveredFile`/
    /// `DroppedFile` are position-less by construction (`egui::
    /// HoveredFile`/`DroppedFile` themselves have no position field
    /// either), and winit doesn't synthesize `CursorMoved` for XDND
    /// motion. So `pos` for an OS drag is just whatever `hover_pos()`
    /// happened to hold from ordinary mouse motion *before* the OS drag
    /// began — real, but meaningless for picking one pad out of sixteen.
    precise: bool,
}

impl DragState {
    pub(crate) fn capture(ctx: &egui::Context, app_drag: Option<AppDrag<'_>>) -> Self {
        let ctx_pos = ctx.input(|i| i.pointer.hover_pos());
        let os = super::widgets::OsFileDrop::capture(ctx);
        let (os_hovering, os_dropped_path) = (os.hovering, os.dropped.first().cloned());
        let app_local_pos = app_drag.as_ref().and_then(|d| d.local_pos);
        // A SoundFont replaces the whole kit: no pad lights under it.
        let app_hovering = app_local_pos.is_some();
        let app_kit = app_drag.as_ref().is_some_and(|d| FileKind::Kit.is(d.path));
        let app_drag_resolved = app_drag.as_ref().is_some_and(|d| d.released);
        let mut app_dropped_path = app_drag_resolved
            .then(|| app_drag.as_ref().map(|d| d.path.to_path_buf()))
            .flatten();
        let mut dropped_files = os.dropped;
        // A SoundFont names no pad: let go inside the window it is a kit, as an OS drop of it.
        if let Some(kit) = app_dropped_path.take_if(|_| app_kit) {
            let content = ctx.input(|i| i.content_rect());
            if app_local_pos.is_some_and(|p| content.contains(p)) {
                dropped_files = vec![kit];
            }
        }
        Self {
            pos: app_local_pos.or(ctx_pos),
            hovering: os_hovering || app_hovering && !app_kit,
            dropped_path: os_dropped_path.or(app_dropped_path),
            dropped_files,
            app_drag_resolved,
            precise: app_hovering,
        }
    }

    pub(crate) fn pos(&self) -> Option<egui::Pos2> {
        self.pos
    }

    pub(crate) fn app_drag_resolved(&self) -> bool {
        self.app_drag_resolved
    }

    /// Whether `pos` is where the pointer really is (the app's own drag), not a guess.
    pub(crate) fn precise(&self) -> bool {
        self.precise
    }

    pub(crate) fn hovering(&self) -> bool {
        self.hovering
    }

    pub(crate) fn dropped_path(&self) -> Option<&std::path::Path> {
        self.dropped_path.as_deref()
    }

    /// The files an OS drop released onto the window this frame.
    pub(crate) fn dropped_files(&self) -> &[PathBuf] {
        &self.dropped_files
    }
}

/// Rebuilt from a bare skeleton after an unresolved egui rendering bug
/// in the previous Pad Settings pane: the preset bar,
/// then the pad grid, the "Pad settings" pane and the "Output" pane.
/// `app_drag`: the app's own in-flight Browser-pane sample drag, if any
/// — see `AppDrag`'s own doc comment for why this needs to be
/// reconstructed and handed down by the caller rather than read
/// locally. Returns whether that drag was resolved (ended, over this
/// window) this frame, regardless of whether it landed on a pad: the
/// caller clears `SlimphonicApp::dragging` when this is `true`, since
/// this window may be the only place that ever observes the drag
/// ending.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    app_drag: Option<AppDrag<'_>>,
    preset_host: Option<&dyn super::preset_ui::PresetHost>,
) -> bool {
    // Which pad the middle pane shows, in `ui.memory()`; defaults to pad
    // 1 so the pane is never empty. Read up front (rather than where it
    // used to be, just above the grid) since `draw_sample_browser_button`
    // names and loads onto it ("Browse for sample N").
    let selected_id = ui.id().with("drumkit_selected_pad");
    let mut selected_pad = ui
        .memory(|m| m.data.get_temp::<usize>(selected_id))
        .unwrap_or(0)
        .min(PAD_COUNT - 1);

    // Kits file under the Drum Kit's id whichever of its two ids plays them, so a kit
    // saved from the Groovebox loads in the Drum Kit and back.
    let target = super::preset_ui::PresetTarget {
        plugin_id: crate::BUNDLED_DRUMKIT_ID,
        controls: &handle.controls,
        host: preset_host,
    };
    let salt = Arc::as_ptr(handle) as usize;
    let export_dialog = browse_dialog(handle, "drumkit_kit_export");
    let sample_dialog = browse_dialog(handle, "drumkit_sample_browser");
    let window = kit_window(handle);
    // Init leaves no unread problem of an earlier kit behind.
    if super::preset_ui::take_init_done(ui, salt) {
        window.clear(ui.ctx());
    }
    let mut kit_button = |ui: &mut egui::Ui| {
        let empty = track.note_names_cached().is_empty();
        widget_state_scope_why(
            ui,
            WidgetState::active_if(!empty),
            texts::text("drumkit.no_pads"),
            |ui| {
                if plain_pill_button(ui, "Export kit…", 0.0).clicked() {
                    export_dialog.toggle(ui);
                    ui.memory_mut(|m| m.data.remove_temp::<ExportState>(export_state_id(handle)));
                    super::file_browser::forget_new_folder_dialog(ui.ctx(), &EXPORT_SCROLL_ID);
                }
            },
        );
        window.problems_mark(ui);
    };
    let source = KitSource {
        target,
        track,
        window: &window,
        shows: PAD_COUNT,
    };
    super::preset_ui::preset_bar(ui, &source, salt, Some(&mut kit_button));
    top_row_gap(ui);
    draw_kit_export_dialog(ui, handle, track, &export_dialog, &window);
    draw_sample_browser_dialog(ui, track, &sample_dialog, &window, selected_pad);

    // The same ghost-label-plus-cursor feedback the main window already
    // shows for any in-flight app-level drag (`ui::draw_drag_ghost`) —
    // this window is a valid cross-window drop target for one, so it
    // needs the same visual confirmation the drag is still alive, not a
    // silent "did that work?" once the pointer leaves the Browser pane.
    // Gated on the translated position actually landing inside this
    // window's own visible bounds, not just being known at all: `app_
    // drag.local_pos` is computed (and non-`None`) from the very first
    // frame of the drag, well before the cursor has physically reached
    // this window, since it only depends on both windows' outer rects
    // being known -- drawing the ghost unconditionally on that showed it
    // here immediately, before the drag had actually arrived.
    let ghost_text = app_drag
        .as_ref()
        .filter(|d| {
            d.local_pos
                .is_some_and(|p| ui.ctx().input(|i| i.content_rect()).contains(p))
        })
        .map(|d| crate::sample_drag_text(d.path));
    let drag = DragState::capture(ui.ctx(), app_drag);
    // Files from the file manager fill the pads from the selected one to pad 16, or
    // import a kit; a drag from the Browser still lands on the pad under it (`draw_pad`).
    if !drag.dropped_files.is_empty() {
        let work = KitWork::Drop {
            files: drag.dropped_files.clone(),
            pads: selected_pad..PAD_COUNT,
            shows: PAD_COUNT,
        };
        run_kit_work(ui.ctx(), track, window.clone(), work);
    }
    if let Some(text) = ghost_text {
        super::widgets::draw_drag_ghost(ui.ctx(), drag.pos, text);
    }
    // Fetched once for the whole grid; every pad's tooltip reads it.
    let names = pad_names(track);
    // F2 / Ctrl+R in this window renames the selected pad.
    if super::widgets::rename_shortcut_pressed(ui.ctx()) {
        start_pad_rename(ui, handle, selected_pad, &names);
    }

    ui.horizontal(|ui| {
        egui::Grid::new(("drumkit_grid", Arc::as_ptr(handle) as usize))
            .spacing([PAD_SPACING, PAD_SPACING])
            .show(ui, |ui| {
                // Pad 1 is bottom-left, like an MPC.
                for row in 0..4 {
                    for col in 0..4 {
                        let pad = (3 - row) * 4 + col;
                        if draw_pad(
                            ui,
                            handle,
                            track,
                            pad,
                            egui::vec2(PAD_SIZE, PAD_SIZE),
                            &drag,
                            &names,
                            selected_pad == pad,
                        ) {
                            selected_pad = pad;
                        }
                    }
                    ui.end_row();
                }
            });
        draw_pad_settings_pane(ui, handle, track, selected_pad);
        draw_output_pane(ui, handle);
    });
    ui.memory_mut(|m| m.data.insert_temp(selected_id, selected_pad));
    drag.app_drag_resolved
}

/// One Choke Group picker option: a small square in the group's color
/// with a centered letter, the same language as the pad grid; `selected`
/// draws a brighter border. Inside an inactive `widget_state_scope` it
/// drops the group's colour for the inactive pill grey, so it reads inert.
const CHOKE_GROUP_BUTTON_SIZE: f32 = 22.0;
/// The outline of a selected pad or choke-group button, and of an
/// unselected one.
const SELECTED_OUTLINE: egui::Stroke = egui::Stroke {
    width: crate::theme::BORDER_WIDTH,
    color: egui::Color32::from_gray(220),
};
const UNSELECTED_OUTLINE: egui::Stroke = egui::Stroke {
    width: crate::theme::BORDER_WIDTH,
    color: egui::Color32::from_gray(20),
};

fn choke_group_button(
    ui: &mut egui::Ui,
    color: egui::Color32,
    letter: char,
    selected: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(CHOKE_GROUP_BUTTON_SIZE, CHOKE_GROUP_BUTTON_SIZE),
        egui::Sense::click(),
    );
    let border = if selected {
        SELECTED_OUTLINE
    } else {
        UNSELECTED_OUTLINE
    };
    let (fill, text) = if WidgetState::current() == WidgetState::Inactive {
        let visuals = ui.visuals();
        (
            super::widgets::inactive_look(visuals).pill,
            visuals.text_color(),
        )
    } else {
        (color, egui::Color32::WHITE)
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, fill);
    painter.rect_stroke(rect, 4.0, border, egui::StrokeKind::Inside);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        letter.to_string(),
        egui::FontId::proportional(12.0),
        text,
    );
    response
}

/// How many choke groups the picker offers (Bram, 2026-11-05): the middle pane keeps one row of
/// squares. The engine plays every group a kit carries (an imported kit may hold more).
pub(crate) const PICKER_CHOKE_GROUPS: u8 = 5;

/// The picker's squares after "None": the groups in use up to `PICKER_CHOKE_GROUPS`, plus the
/// pad's own group when an imported kit put it past them (so its state always shows), then the
/// next unused group to mint while fewer than `PICKER_CHOKE_GROUPS` are in use.
fn choke_picker_groups(used: &[u8], own: u8) -> (Vec<u8>, Option<u8>) {
    let mut shown: Vec<u8> = used
        .iter()
        .copied()
        .filter(|&g| g <= PICKER_CHOKE_GROUPS)
        .collect();
    if own > PICKER_CHOKE_GROUPS {
        shown.push(own);
    }
    let next = (1..=PICKER_CHOKE_GROUPS).find(|g| !used.contains(g));
    (shown, next)
}

/// Whether the Choke Group picker's "next new group" square should be
/// clickable for `pad`: only once the group right before it (`used`'s
/// own last entry) already has a member *besides* `pad`. Without this,
/// clicking "next" when `pad` was the sole member of that last group
/// just moves its membership over: the old group vanishes from `used`
/// (nobody else was in it) and the "new" one takes its place one slot
/// to the right, which reads to the user as the last two groups
/// swapping places rather than a new group actually being created.
/// Always selectable when nothing is in use yet (`used` empty) — there's
/// no prior group to be abandoning then.
fn next_choke_group_selectable(handle: &Arc<InstrumentHandle>, pad: usize, used: &[u8]) -> bool {
    match used.last() {
        None => true,
        Some(&last) => (0..PAD_COUNT).any(|p| p != pad && choke_group_of(handle, p) == last),
    }
}

/// The middle pane: the selected pad's Volume/Pan/Tune (one row of
/// knobs), Choke Group, then its Mode as three pills (Run, Gate,
/// Envelope) with the envelope's knobs below them in Envelope.
fn draw_pad_settings_pane(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
) {
    titled_pane(
        ui,
        &pad_settings_title(pad),
        SIDE_PANE_HEIGHT,
        Some(OPTIONS_PANE_WIDTH),
        |ui| pad_settings_contents(ui, handle, track, pad),
    );
}

fn pad_settings_title(pad: usize) -> String {
    format!("Pad {} settings", pad + 1)
}

/// Split out so the height probe measures this exact content.
fn pad_settings_contents(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
) {
    let sample_dialog = browse_dialog(handle, "drumkit_sample_browser");
    draw_pad_mix_knobs(ui, handle, pad);
    ui.separator();

    let choke_group = choke_group_of(handle, pad);
    ui.label("choke group");
    // None, then the groups in use, then one square for the next unused
    // letter (clicking it mints a new group); not all 16 slots.
    let mut used: Vec<u8> = (0..PAD_COUNT)
        .map(|p| choke_group_of(handle, p))
        .filter(|&g| g > 0)
        .collect();
    used.sort_unstable();
    used.dedup();
    let next_enabled = next_choke_group_selectable(handle, pad, &used);
    let (shown, next) = choke_picker_groups(&used, choke_group);
    ui.horizontal_wrapped(|ui| {
        if choke_group_button(ui, name_color::choke_group_color(0), 'X', choke_group == 0)
            .on_hover_text(texts::text("drumkit.choke.none"))
            .clicked()
        {
            set_choke_group(handle, pad, 0.0);
        }
        for g in &shown {
            if choke_group_button(
                ui,
                name_color::choke_group_color(*g),
                name_color::choke_group_letter(*g),
                choke_group == *g,
            )
            .on_hover_text(name_color::choke_group_label(*g))
            .clicked()
            {
                set_choke_group(handle, pad, *g as f32);
            }
        }
        if let Some(next) = next {
            let hover = if next_enabled {
                texts::fill(
                    "drumkit.choke.new",
                    &[("group", &name_color::choke_group_label(next))],
                )
            } else {
                texts::fill(
                    "drumkit.choke.needs_another",
                    &[(
                        "group",
                        &used
                            .last()
                            .map(|&g| name_color::choke_group_label(g))
                            .unwrap_or_default(),
                    )],
                )
            };
            widget_state_scope(ui, WidgetState::active_if(next_enabled), |ui| {
                if choke_group_button(
                    ui,
                    name_color::choke_group_color(next),
                    name_color::choke_group_letter(next),
                    false,
                )
                .on_hover_text(hover)
                .clicked()
                {
                    set_choke_group(handle, pad, next as f32);
                }
            });
        }
    });
    ui.separator();

    // A build of the kit from before pads had a Mode has none to show.
    if let (true, Some(mode)) = (
        handle.controls.len() >= PARAM_COUNT,
        pad_mode_control(handle, pad),
    ) {
        draw_mode_pills(ui, mode);
        // The knobs only mean something in Envelope. Out of it they are laid
        // out invisibly, so the buttons below never move with the mode.
        let salt = egui::Id::new(("drumkit_pad_envelope", Arc::as_ptr(handle) as usize, pad));
        let envelope = pad_mode(handle, pad) == MODE_ENVELOPE;
        ui.scope(|ui| {
            if !envelope {
                ui.set_invisible();
            }
            let (stages, hold) = split_hold(&envelope_indices(pad));
            draw_adsr_knob_cluster(
                ui,
                &handle.controls,
                &stages,
                AdsrLayout::Row { hold },
                salt.value() as usize,
                AdsrLabels::Short,
                1.0,
            );
        });
    }
    ui.separator();
    ui.horizontal(|ui| {
        if plain_pill_button(ui, "Browse", 0.0)
            .on_hover_text(texts::fill("drumkit.browse_pad", &[("pad", &(pad + 1))]))
            .clicked()
        {
            sample_dialog.toggle(ui);
        }
        if plain_pill_button(ui, "Clear", 0.0)
            .on_hover_text(texts::fill("drumkit.clear_pad", &[("pad", &(pad + 1))]))
            .clicked()
        {
            let outcome = if clear_pad(track, pad) {
                KitOutcome::info(format!("Cleared pad {}.", pad + 1))
            } else {
                KitOutcome::problem(format!("Could not clear pad {}.", pad + 1))
            };
            kit_window(handle).post(ui.ctx(), outcome);
        }
    });
}

/// The text keys of what each Mode pill says on hover, in `MODE_NAMES` order.
pub(crate) const MODE_HELP: [&str; 3] = [
    "drumkit.mode.run",
    "drumkit.mode.gate",
    "drumkit.mode.envelope",
];

/// The selected pad's Mode as three pills filling the pane's width: Run,
/// Gate, Envelope.
fn draw_mode_pills(ui: &mut egui::Ui, mode: &crate::effects::EffectControl) {
    let pills: Vec<PillSpec> = MODE_NAMES
        .iter()
        .zip(MODE_HELP)
        .enumerate()
        .map(|(value, (&label, hover))| PillSpec {
            value,
            label,
            hover: Some(texts::text(hover)),
        })
        .collect();
    let gaps = PILL_SPACING * (MODE_NAMES.len() - 1) as f32;
    let width = ((ui.available_width() - gaps) / MODE_NAMES.len() as f32).floor();
    control_pill_row(ui, mode, &pills, width, PILL_SPACING);
}

/// `pad`'s Mode, as an index into `MODE_NAMES`.
pub(crate) fn pad_mode(handle: &Arc<InstrumentHandle>, pad: usize) -> usize {
    pad_mode_control(handle, pad).map_or(0, |c| c.value.get().round().clamp(0.0, 2.0) as usize)
}

/// Volume, pan and tune side by side, each label over its knob, as the
/// envelope's knobs below them: three stacked rows no longer left room
/// for the envelope beside the grid.
fn draw_pad_mix_knobs(ui: &mut egui::Ui, handle: &Arc<InstrumentHandle>, pad: usize) {
    // "volume", the widest label, measures 42 px; the knob is 28.
    const WIDTH: f32 = KnobSize::L.px() * 1.6;
    let (Some(volume), Some(pan), Some(tune)) = (
        pad_control(handle, pad, SLOT_VOLUME_DB),
        pad_control(handle, pad, SLOT_PAN),
        pad_control(handle, pad, SLOT_TUNE),
    ) else {
        return;
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = ADSR_KNOB_SPACING;
        knob_column(ui, "volume", WIDTH, |ui| {
            let id = egui::Id::new(("drumkit_pad_vol", pad));
            knob_control_ui(ui, id, volume, KnobSize::L, db_format(1));
        });
        knob_column(ui, "pan", WIDTH, |ui| {
            let id = egui::Id::new(("drumkit_pad_pan", pad));
            let format = crate::ui::BIPOLAR_PAN_FORMAT;
            pan_knob_control_ui(ui, id, pan, KnobSize::L, format);
        });
        // The bipolar knob, as for Pan: -24..24 semitones around a 0 = "no
        // tuning" default, so an untouched pad shows an empty ring, not a
        // misleading half-swept arc.
        knob_column(ui, "tune", WIDTH, |ui| {
            let id = egui::Id::new(("drumkit_pad_tune", pad));
            let format = KnobFormat::Raw {
                decimals: 0,
                suffix: " st",
            };
            pan_knob_control_ui(ui, id, tune, KnobSize::L, format);
        });
    });
}

/// `file_browser::draw_sample_picker` with its folder kept in egui memory
/// under `dir_id`; the file picked this frame, if any.
pub(crate) fn pick_sample(
    ui: &mut egui::Ui,
    dir_id: egui::Id,
    scroll_salt: impl std::hash::Hash,
) -> Option<PathBuf> {
    let mut dir = ui
        .memory(|m| m.data.get_temp::<PathBuf>(dir_id))
        .unwrap_or_else(super::file_browser::default_sample_browse_dir);
    let picked = super::file_browser::draw_sample_picker(ui, &mut dir, scroll_salt);
    ui.memory_mut(|m| m.data.insert_temp(dir_id, dir));
    picked
}

/// A handle around `probe_controls`, for measuring and testing the panel.
pub(crate) fn probe_handle() -> Arc<InstrumentHandle> {
    super::panel_probe::probe_instrument_handle(
        crate::BUNDLED_DRUMKIT_ID,
        "Drum Kit",
        probe_controls(),
    )
}

/// The panel's whole size, laid out once headless on `probe_controls`
/// (`StyleGuideAndTips.md` section 5), plus the safety margin. Every pass
/// of the frame draws (not `panel_probe::probe_frame`, which draws only
/// the first): the pad `Grid` sizes its columns on a second pass, and the
/// first one comes out narrower.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: super::panel_probe::PerScale<egui::Vec2> = super::panel_probe::PerScale::new();
    MEASURED.get_or_make(|| {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let mut size = egui::Vec2::ZERO;
        let _ =
            crate::headless_frame::run_frame(&crate::fonts::context(), Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    size = ui
                        .scope(|ui| draw_panel(ui, &handle, &track, None, None))
                        .response
                        .rect
                        .size();
                });
            });
        super::panel_probe::SafetyMargin::with_margin(size)
    })
}

/// A "Browse for..." button: the standard borderless `button_pill`, as
/// wide as its label with a button's padding, never narrower than
/// `min_width`.
pub(crate) fn plain_pill_button(ui: &mut egui::Ui, text: &str, min_width: f32) -> egui::Response {
    let label = super::widgets::text_width(ui, text, egui::TextStyle::Button);
    let width = (label + 2.0 * ui.spacing().button_padding.x).max(min_width);
    button_pill(ui, text, false, width)
}

/// A browse dialog's state, found from the kit rather than from a `Ui`:
/// the panel, the preset bar's button and Pad Settings all reach it.
pub(crate) fn browse_dialog(handle: &Arc<InstrumentHandle>, key: &str) -> BrowseDialog {
    BrowseDialog::at(egui::Id::new((key, Arc::as_ptr(handle) as usize)))
}

/// The export dialog's state: the folder shown and the name. Cleared at each open (the
/// pill), so a dialog closed by its window starts fresh like any other.
type ExportState = (PathBuf, String);

/// The export dialog's folder browser id (its New folder dialog is forgotten by it).
const EXPORT_SCROLL_ID: &str = "drumkit_export_scroll";

fn export_state_id(handle: &Arc<InstrumentHandle>) -> egui::Id {
    egui::Id::new(("drumkit_export_state", Arc::as_ptr(handle) as usize))
}

/// The export dialog, opened by "Export kit…" (`export_dialog_body` in a window).
fn draw_kit_export_dialog(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    dialog: &BrowseDialog,
    window: &KitWindow,
) {
    // Salted with `track`'s pointer: two editors can each have this open.
    let viewport_id =
        egui::ViewportId::from_hash_of(("drumkit_kit_export", Arc::as_ptr(track) as usize));
    let picked = dialog.show(ui, viewport_id, "Export kit", |ui| {
        export_dialog_body(ui, handle)
    });
    start_export(ui.ctx(), handle, track, window, picked);
}

/// What the export dialog holds: a name, the note that samples are copied and the folder
/// browser. `Some(Some((folder, name)))` once Export is pressed, `Some(None)` on Cancel.
fn export_dialog_body(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
) -> Option<Option<(PathBuf, String)>> {
    use super::file_browser::FolderPick;
    let (mut dir, mut name) = ui
        .memory(|m| m.data.get_temp::<ExportState>(export_state_id(handle)))
        .unwrap_or_else(|| (sfz_export::start_folder(), handle.display_name.clone()));
    ui.horizontal(|ui| {
        ui.label("Name:");
        flat_field(ui, |ui| ui.text_edit_singleline(&mut name));
    });
    ui.weak("Exporting copies the samples: sharing a commercial kit redistributes it.");
    ui.separator();
    let pick = super::file_browser::draw_folder_browser(
        ui,
        &dir,
        EXPORT_SCROLL_ID,
        |_, name| name,
        |_| false,
        None,
        "Export",
        !name.trim().is_empty(),
        "Cancel",
    );
    let done = match pick {
        FolderPick::BrowseInto(into) => {
            dir = into;
            None
        }
        FolderPick::Confirmed(folder) => Some(Some((folder, name.clone()))),
        FolderPick::Cancel => Some(None),
        FolderPick::Select(_) | FolderPick::None => None,
    };
    ui.memory_mut(|m| m.data.insert_temp(export_state_id(handle), (dir, name)));
    done
}

/// Remembers the folder an export went into and writes the kit behind the busy cursor.
fn start_export(
    ctx: &egui::Context,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    window: &KitWindow,
    picked: Option<Option<(PathBuf, String)>>,
) {
    if let Some(Some((dir, name))) = picked {
        let _ = crate::settings::save_drumkit_export_folder(&dir);
        let handle = handle.clone();
        run_kit_work(
            ctx,
            track,
            window.clone(),
            KitWork::Export { dir, name, handle },
        );
    }
}

/// The sample browser dialog, opened by Pad Settings' "Browse": a file
/// picker (`file_browser::draw_sample_picker`) that loads onto the selected
/// pad; with drag and drop onto a pad, the way to load one.
fn draw_sample_browser_dialog(
    ui: &mut egui::Ui,
    track: &Arc<crate::audio::TrackHandle>,
    dialog: &BrowseDialog,
    window: &KitWindow,
    selected_pad: usize,
) {
    // Salted with `track`'s pointer: two editors can each have this open.
    let viewport_id =
        egui::ViewportId::from_hash_of(("drumkit_sample_browser", Arc::as_ptr(track) as usize));
    let title = format!("Browse for sample — Pad {}", selected_pad + 1);
    let dir_id = ui.id().with("drumkit_sample_browser_dir");
    let picked = dialog.show(ui, viewport_id, &title, |ui| {
        pick_sample(ui, dir_id, "drumkit_sample_browser_scroll")
    });
    if let Some(path) = picked {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let outcome = match load_pad(track, selected_pad, &path.display().to_string()) {
            Some(read) => {
                let mut loaded =
                    KitOutcome::info(format!("Loaded {name} onto pad {}.", selected_pad + 1));
                loaded
                    .problems
                    .extend(unreadable_sounds(&window.name, usize::from(!read)));
                loaded
            }
            None => KitOutcome::problem(format!("Failed to load {name}.")),
        };
        window.post(ui.ctx(), outcome);
    }
}

/// `pad`'s name from the kit's `clap.note-name` list, looked up by its
/// trigger key: the kit lists only pads with a sample or a name of their
/// own, so an empty, unrenamed pad has none.
fn pad_name(pad: usize, names: &[crate::clap_host::ClapNoteNameEntry]) -> Option<&str> {
    crate::midi_clip::note_name_override(FIRST_PAD_NOTE + pad as u8, names)
}

/// A square pad's label length: a name is truncated hard to this many characters.
const PAD_LABEL_CHARS: usize = 6;

/// The tile's label for `pad`: its name truncated hard to `chars` characters (a wider
/// pad shows more of it), else a plain number. Pure, for a direct test.
fn pad_grid_label(
    pad: usize,
    names: &[crate::clap_host::ClapNoteNameEntry],
    chars: usize,
) -> String {
    match pad_name(pad, names) {
        Some(name) => truncate_label(name, chars),
        None => (pad + 1).to_string(),
    }
}

/// Where the pad rename (an `InlineRename<usize>`, by pad) lives: one
/// slot per kit, `ui.memory()`-backed like every other bit of state in
/// this file (there's no `&mut SlimphonicApp` reachable from a free
/// function here), and deliberately *not* salted by `pad`: only one pad
/// can be renamed at a time. Keyed by the kit, not a `Ui` id, so the
/// panel (F2 / Ctrl+R) and the grid's pads reach the same slot.
fn renaming_pad_id(handle: &Arc<InstrumentHandle>) -> egui::Id {
    egui::Id::new(("drumkit_renaming_pad", Arc::as_ptr(handle) as usize))
}

fn pad_rename(ui: &egui::Ui, handle: &Arc<InstrumentHandle>) -> InlineRename<usize> {
    ui.memory(|m| m.data.get_temp(renaming_pad_id(handle)))
        .unwrap_or_default()
}

fn store_pad_rename(ui: &egui::Ui, handle: &Arc<InstrumentHandle>, rename: InlineRename<usize>) {
    ui.memory_mut(|m| m.data.insert_temp(renaming_pad_id(handle), rename));
}

/// Opens pad `pad`'s rename, seeded with its real current name, not the
/// tooltip's "(empty)" for an unloaded pad, which would leave text to
/// delete first.
pub(crate) fn start_pad_rename(
    ui: &egui::Ui,
    handle: &Arc<InstrumentHandle>,
    pad: usize,
    names: &[crate::clap_host::ClapNoteNameEntry],
) {
    let mut rename = pad_rename(ui, handle);
    rename.start(pad, pad_name(pad, names).unwrap_or_default().to_string());
    store_pad_rename(ui, handle, rename);
}

/// Draws pad `pad` as a `size` cell (color, press-preview, drag target,
/// selection ring, tooltip, rename field); returns `true` the frame it's
/// clicked or a sample is dropped on it, the frame it becomes selected.
/// The Drum Kit's grid draws it square; the Groovebox draws it as one
/// compact row's pad.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_pad(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
    size: egui::Vec2,
    drag: &DragState,
    names: &[crate::clap_host::ClapNoteNameEntry],
    is_selected: bool,
) -> bool {
    let choke_group = choke_group_of(handle, pad);
    let color = name_color::choke_group_color(choke_group);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());

    let note = pad_note(track, pad);
    // Press-and-hold preview, keyed through `ui.memory()` since this
    // panel needs 16 independent held flags.
    let held_id = ui.id().with(("drumkit_pad_held", pad));

    // Long-press, F2 or Ctrl+R renames (`start_pad_rename`): while
    // renaming, this pad draws an in-place, centered `TextEdit` instead
    // of its usual static label (`horizontal_align`/`vertical_align`:
    // without both, the text would jump top-left the moment editing
    // starts, the exact bug the track name button's own rename already
    // fixed once).
    let mut rename = pad_rename(ui, handle);
    if rename.is(&pad) {
        // A long-press's preview note is still held: its release never
        // reaches the press-and-hold code below while renaming.
        if ui.memory_mut(|m| m.data.remove_temp::<bool>(held_id)) == Some(true) {
            track.note_off(note);
        }
        ui.painter().rect_filled(rect, 4.0, color);
        // Drawn in a child `Ui` the grid never sees, sized to fit inside
        // the pad: `ui.put` let the field's own width reach the grid and
        // widen this pad's column, pushing the pads beside it right.
        let mut field_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(
            egui::Layout::centered_and_justified(egui::Direction::TopDown),
        ));
        field_ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        let event = rename.show(&mut field_ui, |ui, edit| {
            ui.add(
                edit.horizontal_align(egui::Align::Center)
                    .vertical_align(egui::Align::Center)
                    .margin(egui::Margin::same(PAD_RENAME_MARGIN as i8))
                    .desired_width(rect.width() - 2.0 * PAD_RENAME_MARGIN)
                    .min_size(rect.size())
                    .font(egui::FontId::proportional(11.0)),
            )
        });
        if let RenameEvent::Confirmed(typed) = event {
            let candidate = typed.trim().to_string();
            if crate::is_reasonable_name(&candidate) {
                set_pad_name(track, pad, &candidate);
            }
            rename.finish();
        }
        store_pad_rename(ui, handle, rename);
        // No note preview, no selection-change signal while renaming.
        return false;
    }

    // `mouse_down` alone drives note_on/note_off: folding
    // `is_note_active` into the trigger condition self-latched (the
    // note-off branch never ran), leaving the pad stuck "pressed".
    let mouse_down = response.is_pointer_button_down_on();

    // Darken while pressed, from either the mouse or `is_note_active` (a
    // MIDI keyboard hit darkens the same way). Cosmetic only; never feeds
    // back into the trigger.
    let is_pressed = mouse_down || track.is_note_active(note);
    let fill = if is_pressed {
        color.gamma_multiply(0.55)
    } else {
        color
    };

    // This pad is the drop target exactly when the pointer is inside it
    // -- for the app's own precisely-tracked Browser-pane drag. An OS
    // file drag can't be pinned to one pad this way at all (`drag.
    // precise`'s own doc comment): X11 never reports where over the
    // window it actually is, at any point during the gesture, so the
    // best honest target is whichever pad is already selected -- the
    // same one "Browse for sample N" loads onto.
    let is_drag_target = if drag.precise {
        drag.pos.is_some_and(|p| rect.contains(p))
    } else {
        is_selected
    };
    let border = if is_drag_target && drag.hovering {
        // A thick bright "drop here" cue, distinct from the other states.
        egui::Stroke::new(crate::theme::BORDER_WIDTH, egui::Color32::WHITE)
    } else if is_selected {
        SELECTED_OUTLINE
    } else {
        UNSELECTED_OUTLINE
    };

    // As many characters as fit: a square pad's six per pad width.
    let chars = ((size.x / PAD_SIZE) * PAD_LABEL_CHARS as f32).floor() as usize;
    let pad_label = pad_grid_label(pad, names, chars.max(PAD_LABEL_CHARS));
    let label_font_size = if pad_label.chars().count() <= 2 {
        15.0
    } else {
        11.0
    };

    // The panes' label colour ("volume", "pan"), not white.
    let label_color = ui.visuals().text_color();
    let painter = ui.painter();
    // not a pill: a sample pad, a square face with its own selection outline
    super::widgets::look::fill_rect(painter, rect, 4.0, fill);
    painter.rect_stroke(rect, 4.0, border, egui::StrokeKind::Inside);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        pad_label,
        egui::FontId::proportional(label_font_size),
        label_color,
    );

    // A pad a sample lands on becomes the selected one, so Pad Settings
    // shows the pad just loaded.
    let dropped_here = drag.precise && is_drag_target && drag.dropped_path.is_some();
    if let Some(path) = drag.dropped_path.as_ref().filter(|_| dropped_here) {
        load_pad(track, pad, &path.display().to_string());
    }
    let sample_hint = pad_name(pad, names).unwrap_or("(empty)");
    let response = response.on_hover_text(texts::fill(
        "drumkit.pad",
        &[
            ("pad", &(pad + 1)),
            ("sample", &sample_hint),
            (
                "rename",
                &crate::controls::current().describe(crate::controls::Intention::Rename),
            ),
        ],
    ));

    if rename_click(ui, ListClick::of(&response), &response) {
        start_pad_rename(ui, handle, pad, names);
    }

    let was_held = ui
        .memory(|m| m.data.get_temp::<bool>(held_id))
        .unwrap_or(false);
    if mouse_down {
        if !was_held {
            track.note_on(note, 100);
        }
        ui.memory_mut(|m| m.data.insert_temp(held_id, true));
    } else if was_held {
        track.note_off(note);
        ui.memory_mut(|m| m.data.insert_temp(held_id, false));
    }

    response.clicked() || response.secondary_clicked() || dropped_here
}

/// Shared by both side panes so they read as one row alongside the grid,
/// whose size never varies.
const SIDE_PANE_HEIGHT: f32 = PAD_SIZE * 4.0 + PAD_SPACING * 3.0;
const OPTIONS_PANE_WIDTH: f32 = 190.0;

const OUTPUT_PANE_WIDTH: f32 = 110.0;

/// Transients is stored 0..100 with 50 neutral, so it reads like a pan
/// knob: -100 % .. +100 %, 0 % at the centre, the arc drawn from there.
/// The kit bus's Transients knob, the Drum Kit panel's and the Groovebox header's: centred on its
/// neutral 50 % like a pan knob, its arc growing toward softer or harder hits.
pub(crate) fn transients_knob(
    ui: &mut egui::Ui,
    id: egui::Id,
    control: &crate::effects::EffectControl,
) -> egui::Response {
    pan_knob_control_ui(ui, id, control, KnobSize::M, TRANSIENTS_FORMAT)
        .on_hover_text(texts::text("drumkit.transients"))
}

pub(crate) const TRANSIENTS_FORMAT: KnobFormat = KnobFormat::Pan {
    centre: 50.0,
    half_range: 50.0,
};

/// The third column, in the bus's signal order, one row each: Glue
/// (`right_aligned_knob`), Transients (a centred knob, `TRANSIENTS_FORMAT`)
/// and the shared `warmth_knob`. A double-click returns Transients to its
/// default, the neutral centre.
fn draw_output_pane(ui: &mut egui::Ui, handle: &Arc<InstrumentHandle>) {
    titled_pane(
        ui,
        "Output",
        SIDE_PANE_HEIGHT,
        Some(OUTPUT_PANE_WIDTH),
        |ui| {
            right_aligned_knob(
                ui,
                "glue",
                "drumkit_glue",
                &handle.controls[GLUE_PARAM_ID],
                KnobSize::M,
                KnobFormat::Percent {
                    hundred_percent_at: 100.0,
                },
            );
            label_and_right_knobs(
                ui,
                "transients",
                Some(texts::text("drumkit.transients")),
                |ui| {
                    transients_knob(
                        ui,
                        egui::Id::new("drumkit_transients"),
                        &handle.controls[TRANSIENTS_PARAM_ID],
                    );
                },
            );
            warmth_knob(
                ui,
                "drumkit_warmth",
                &handle.controls[WARMTH_PARAM_ID],
                KnobSize::M,
            );
        },
    );
}

#[cfg(test)]
mod pad_rename_tests {
    use super::*;

    fn no_drag() -> DragState {
        DragState {
            pos: None,
            hovering: false,
            dropped_path: None,
            dropped_files: Vec::new(),
            app_drag_resolved: false,
            precise: false,
        }
    }

    fn kick() -> Vec<crate::clap_host::ClapNoteNameEntry> {
        vec![crate::clap_host::ClapNoteNameEntry {
            name: "Kick".to_string(),
            key: FIRST_PAD_NOTE as i16,
        }]
    }

    /// Runs pad 0 through `frames` (a hover frame first, so egui knows
    /// where the pad is), each `(seconds, modifiers, primary pressed or
    /// released)`; returns the pad rename afterwards.
    fn pad_frames(frames: &[(f64, egui::Modifiers, Option<bool>)]) -> InlineRename<usize> {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let names = kick();
        let drag = no_drag();
        let ctx = crate::fonts::context();
        let mut pad_origin = egui::Pos2::ZERO;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                pad_origin = ui.cursor().min;
                draw_pad(
                    ui,
                    &handle,
                    &track,
                    0,
                    egui::vec2(PAD_SIZE, PAD_SIZE),
                    &drag,
                    &names,
                    false,
                );
            });
        });
        let center = egui::Rect::from_min_size(pad_origin, egui::vec2(PAD_SIZE, PAD_SIZE)).center();
        for &(time, modifiers, button) in frames {
            let mut events = vec![egui::Event::PointerMoved(center)];
            if let Some(pressed) = button {
                events.push(egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers,
                });
            }
            let raw = egui::RawInput {
                time: Some(time),
                modifiers,
                events,
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    draw_pad(
                        ui,
                        &handle,
                        &track,
                        0,
                        egui::vec2(PAD_SIZE, PAD_SIZE),
                        &drag,
                        &names,
                        false,
                    );
                });
            });
        }
        ctx.memory(|m| {
            m.data
                .get_temp::<InlineRename<usize>>(renaming_pad_id(&handle))
        })
        .unwrap_or_default()
    }

    /// The rename click (Shift+click by default) renames a pad, seeded with
    /// its real current name; a plain or Ctrl click only selects.
    #[test]
    fn a_shift_click_renames_the_pad_and_other_clicks_do_not() {
        for modifiers in [egui::Modifiers::NONE, egui::Modifiers::COMMAND] {
            let rename = pad_frames(&[(0.1, modifiers, Some(true)), (0.2, modifiers, Some(false))]);
            assert!(rename.target().is_none(), "{modifiers:?}");
        }
        let shift = egui::Modifiers::SHIFT;
        let rename = pad_frames(&[(0.1, shift, Some(true)), (0.2, shift, Some(false))]);
        assert_eq!(rename.target(), Some(&0));
        assert_eq!(rename.buffer(), "Kick");
    }

    /// F2 and Ctrl+R in the Drum Kit's window rename the selected pad.
    #[test]
    fn the_rename_shortcut_renames_the_selected_pad() {
        for (key, modifiers) in [
            (egui::Key::F2, egui::Modifiers::NONE),
            (egui::Key::R, egui::Modifiers::COMMAND),
        ] {
            let handle = probe_handle();
            let track = crate::audio::TrackHandle::new(1);
            let ctx = crate::fonts::context();
            let raw = egui::RawInput {
                modifiers,
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    draw_panel(ui, &handle, &track, None, None);
                });
            });
            let rename = ctx
                .memory(|m| {
                    m.data
                        .get_temp::<InlineRename<usize>>(renaming_pad_id(&handle))
                })
                .unwrap_or_default();
            assert_eq!(
                rename.target(),
                Some(&0),
                "{key:?}: pad 1 is selected by default"
            );
        }
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            draw_panel(ui, &handle, &track, None, None);
        });
        assert_eq!(rules, 2);
    }

    /// The shared preset bar (Init / Load / arrows / Save) heads the panel.
    #[test]
    fn panel_shows_the_preset_bar() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let texts = crate::ui::preset_ui::painted_texts(|ui| {
            draw_panel(ui, &handle, &track, None, None);
        });
        assert!(crate::ui::preset_ui::shows_preset_bar(&texts), "{texts:?}");
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use crate::ui::widgets::PILL_HEIGHT;

    /// The Mode pills and both Browse buttons are standard borderless
    /// pills.
    #[test]
    fn every_pill_is_borderless() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        // The Mode pills, Browse and Clear.
        crate::ui::panel_probe::assert_pills_are_borderless(5, |ui| {
            draw_panel(ui, &handle, &track, None, None);
        });
    }

    /// `probe_handle` with four choke groups in use, so the picker shows
    /// its most squares on one row (None, A-D, and the next new group).
    fn handle_with_groups() -> Arc<InstrumentHandle> {
        let handle = probe_handle();
        let group = |pad: usize, g: f32| {
            handle.controls[pad * SLOTS_PER_PAD + SLOT_CHOKE_GROUP]
                .value
                .set(g)
        };
        for (pad, g) in [(0, 1.0), (1, 1.0), (2, 2.0), (3, 3.0), (4, 4.0), (5, 4.0)] {
            group(pad, g);
        }
        handle
    }

    /// Pad Settings, with everything in it (the Mode pills and, in
    /// Envelope, the pad's envelope), fits beside the grid: no taller than
    /// the pads, no wider than the pane; the three pills sit on one row,
    /// none cut short, above the envelope's knobs.
    #[test]
    fn pad_settings_content_fits_its_pane() {
        let handle = handle_with_groups();
        handle.controls[MODE_BASE_ID]
            .value
            .set(MODE_ENVELOPE as f32);
        let (mut pane, mut content) = (egui::Rect::NOTHING, egui::Rect::NOTHING);
        let ctx = crate::fonts::context();
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                (pane, content) = titled_pane(
                    ui,
                    &pad_settings_title(0),
                    0.0,
                    Some(OPTIONS_PANE_WIDTH),
                    |ui| {
                        pad_settings_contents(ui, &handle, &crate::audio::TrackHandle::new(1), 0);
                        ui.min_rect()
                    },
                );
            });
        });
        // Every text painted: what it says, where, and whether it was cut.
        let mut texts: Vec<(String, egui::Rect, bool)> = Vec::new();
        fn walk(shape: &egui::Shape, texts: &mut Vec<(String, egui::Rect, bool)>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, texts)),
                egui::Shape::Text(t) => texts.push((
                    t.galley.text().to_string(),
                    t.visual_bounding_rect(),
                    t.galley.elided,
                )),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
        for square in ["X", "A", "D", "E"] {
            assert!(
                texts.iter().any(|(t, ..)| t == square),
                "{square}: {texts:?}"
            );
        }
        assert!(
            pane.height() <= SIDE_PANE_HEIGHT,
            "Pad Settings is {} tall, past the grid's {SIDE_PANE_HEIGHT}",
            pane.height()
        );
        assert!(
            content.max.x <= pane.max.x - super::super::widgets::PANE_RIGHT_MARGIN + 0.5,
            "Pad Settings content runs to x={}, past its pane ({pane:?})",
            content.max.x
        );
        let inner_right = pane.max.x - super::super::widgets::PANE_RIGHT_MARGIN + 0.5;
        let rect_of = |text: &str| {
            texts
                .iter()
                .find(|(t, ..)| t == text)
                .unwrap_or_else(|| panic!("{text:?} is drawn: {texts:?}"))
                .1
        };
        let pills = MODE_NAMES.map(rect_of);
        for (name, pill) in MODE_NAMES.iter().zip(pills) {
            assert!(
                pill.max.x <= inner_right,
                "{name} runs to {pill:?}, past {inner_right}"
            );
            assert!(
                pill.min.y < pills[0].max.y && pill.max.y > pills[0].min.y,
                "one row: {pills:?}"
            );
            assert!(pill.max.y <= rect_of("atk").min.y, "above the knobs");
        }
        assert!(
            texts
                .iter()
                .filter(|(t, ..)| MODE_NAMES.contains(&t.as_str()))
                .all(|(.., elided)| !elided),
            "no pill cut short"
        );
    }

    /// The pad tiles are 10 % larger than the 56 px they were, both panes
    /// beside the grid are exactly as tall as it, and the panel's measured
    /// size holds everything it paints.
    #[test]
    fn pads_are_ten_percent_larger_and_the_panes_match_the_grid() {
        assert!((PAD_SIZE - 61.6).abs() < 1e-4);
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let ctx = crate::fonts::context();
        let mut panel = egui::Rect::NOTHING;
        let mut screen = egui::Rect::NOTHING;
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            let ctx = &ui.ctx().clone();
            screen = ctx.content_rect();
            egui::CentralPanel::default().show_inside(ui, |ui| {
                panel = ui
                    .scope(|ui| draw_panel(ui, &handle, &track, None, None))
                    .response
                    .rect;
            });
        });
        let accent = ctx.global_style().visuals.selection.bg_fill;
        let mut pads: Vec<egui::Rect> = Vec::new();
        let mut panes: Vec<egui::Rect> = Vec::new();
        for clipped in &out.shapes {
            walk_rects(&clipped.shape, &mut |rect, fill| {
                let square = (rect.width() - PAD_SIZE).abs() < 0.01
                    && (rect.height() - PAD_SIZE).abs() < 0.01;
                if square && fill != egui::Color32::TRANSPARENT && !pads.contains(&rect) {
                    pads.push(rect);
                }
                // A selected pill shares the accent; a pane is far taller.
                if fill == accent && rect.height() > 2.0 * PILL_HEIGHT {
                    panes.push(rect);
                }
            });
            let bounds = clipped.shape.visual_bounding_rect();
            if bounds.is_positive() && bounds != screen {
                assert!(
                    panel.expand(1.0).contains_rect(bounds),
                    "painted {bounds:?} outside the panel's {panel:?}"
                );
            }
        }
        assert_eq!(pads.len(), PAD_COUNT, "one {PAD_SIZE} px tile per pad");
        let grid = pads.iter().fold(egui::Rect::NOTHING, |a, b| a.union(*b));
        assert!((grid.height() - SIDE_PANE_HEIGHT).abs() < 0.05);
        let beside: Vec<_> = panes.iter().filter(|p| p.min.x >= grid.max.x).collect();
        assert_eq!(beside.len(), 2, "Pad Settings and Output: {panes:?}");
        for pane in beside {
            assert!(
                (pane.height() - grid.height()).abs() < 0.05
                    && (pane.min.y - grid.min.y).abs() < 0.05,
                "pane {pane:?} against the grid {grid:?}"
            );
        }
        let margin = super::super::panel_probe::MEASURED_SIZE_SAFETY_MARGIN;
        assert_eq!(
            measure_panel_size(),
            panel.size() + egui::Vec2::splat(margin)
        );
    }

    /// The Output pane lists the bus in its signal order, Glue, Transients,
    /// Warmth, top to bottom, and each label clears the knob beside it
    /// inside the pane.
    #[test]
    fn the_output_pane_lists_glue_transients_warmth_and_fits() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let ctx = crate::fonts::context();
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_panel(ui, &handle, &track, None, None);
            });
        });
        let accent = ctx.global_style().visuals.selection.bg_fill;
        let mut output_pane = egui::Rect::NOTHING;
        let mut texts: Vec<(String, egui::Rect)> = Vec::new();
        fn walk_texts(shape: &egui::Shape, texts: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk_texts(s, texts)),
                egui::Shape::Text(t) => {
                    texts.push((t.galley.text().to_string(), t.visual_bounding_rect()))
                }
                _ => {}
            }
        }
        for clipped in &out.shapes {
            walk_rects(&clipped.shape, &mut |rect, fill| {
                // The rightmost accent pane.
                if fill == accent
                    && (output_pane == egui::Rect::NOTHING || rect.min.x > output_pane.min.x)
                {
                    output_pane = rect;
                }
            });
            walk_texts(&clipped.shape, &mut texts);
        }
        assert!(
            (output_pane.width() - OUTPUT_PANE_WIDTH).abs() < 1.0,
            "{output_pane:?}"
        );
        let label = |name: &str| {
            texts
                .iter()
                .find(|(t, r)| t == name && output_pane.contains_rect(*r))
                .unwrap_or_else(|| panic!("{name:?} in the Output pane: {texts:?}"))
                .1
        };
        let (glue, transients, warmth) = (label("glue"), label("transients"), label("warmth"));
        assert!(glue.max.y <= transients.min.y && transients.max.y <= warmth.min.y);
        let knob_left =
            output_pane.max.x - super::super::widgets::PANE_RIGHT_MARGIN - KnobSize::M.px();
        for rect in [glue, transients, warmth] {
            assert!(
                rect.max.x < knob_left,
                "{rect:?} runs into the knob at {knob_left}"
            );
        }
    }

    /// Transients reads like a pan knob: its neutral default shows 0 %,
    /// the ends -100 % and +100 %.
    #[test]
    fn transients_reads_minus_100_to_plus_100_with_zero_at_neutral() {
        let neutral = probe_controls()[TRANSIENTS_PARAM_ID].default();
        assert_eq!(TRANSIENTS_FORMAT.display(neutral), "0 %");
        assert_eq!(TRANSIENTS_FORMAT.display(0.0), "-100 %");
        assert_eq!(TRANSIENTS_FORMAT.display(100.0), "+100 %");
    }

    fn walk_rects(shape: &egui::Shape, found: &mut impl FnMut(egui::Rect, egui::Color32)) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk_rects(s, found)),
            egui::Shape::Rect(r) => found(r.rect, r.fill),
            _ => {}
        }
    }
}

#[cfg(test)]
mod next_choke_group_selectable_tests {
    use super::*;

    /// `assignments`: `(pad, choke_group)` pairs; every other pad stays
    /// unassigned (group 0, "None").
    fn handle_with_choke_groups(assignments: &[(usize, u8)]) -> Arc<InstrumentHandle> {
        let handle = probe_handle();
        for &(pad, group) in assignments {
            handle.controls[pad * SLOTS_PER_PAD + SLOT_CHOKE_GROUP]
                .value
                .set(group as f32);
        }
        handle
    }

    /// Regression test for a real, reported bug: with pad 0 the *sole*
    /// member of the highest used group (C, 3), the "next" square (D)
    /// used to be clickable, and clicking it just moved pad 0's own
    /// membership from C to D -- C then vanished from the used-groups
    /// row and D took its place, reading to the user as C and D swapping
    /// rather than a new group being created.
    #[test]
    fn next_group_is_not_selectable_while_the_last_used_group_has_only_this_pad() {
        let handle = handle_with_choke_groups(&[(0, 1), (1, 2), (2, 3)]); // A, B, C
        let used = [1u8, 2, 3];
        // Pad 2 is C's only member: minting D from pad 2 would swap C/D.
        assert!(!next_choke_group_selectable(&handle, 2, &used));
    }

    /// The rule only cares about the *last* used group (C, right before
    /// the new one, D): a pad that isn't even in C at all is unaffected
    /// by C's own membership count, and stays free to pick D.
    #[test]
    fn a_pad_outside_the_last_used_group_entirely_is_unaffected_by_it() {
        let handle = handle_with_choke_groups(&[(0, 1), (1, 2), (2, 3)]); // A, B, C
        let used = [1u8, 2, 3];
        assert!(next_choke_group_selectable(&handle, 0, &used));
    }

    #[test]
    fn next_group_is_selectable_once_another_pad_shares_the_last_used_group() {
        // Pads 2 and 3 both in C: pad 2 minting D leaves pad 3 still
        // holding C, so C doesn't disappear -- no swap illusion.
        let handle = handle_with_choke_groups(&[(0, 1), (1, 2), (2, 3), (3, 3)]);
        let used = [1u8, 2, 3];
        assert!(next_choke_group_selectable(&handle, 2, &used));
    }

    #[test]
    fn the_picker_offers_at_most_five_groups() {
        // Nothing used: mint A.
        assert_eq!(choke_picker_groups(&[], 0), (vec![], Some(1)));
        // Four used: E is the last group on offer.
        assert_eq!(
            choke_picker_groups(&[1, 2, 3, 4], 1),
            (vec![1, 2, 3, 4], Some(5))
        );
        // Five used: no sixth square.
        assert_eq!(
            choke_picker_groups(&[1, 2, 3, 4, 5], 2),
            (vec![1, 2, 3, 4, 5], None)
        );
        // An imported kit with groups past five: only the pad's own one of them shows.
        assert_eq!(
            choke_picker_groups(&[1, 2, 3, 4, 5, 6, 9], 9),
            (vec![1, 2, 3, 4, 5, 9], None)
        );
        assert_eq!(
            choke_picker_groups(&[1, 7, 9], 1),
            (vec![1], Some(2)),
            "a gap below five is still offered"
        );
    }

    #[test]
    fn the_very_first_group_is_always_selectable() {
        let handle = handle_with_choke_groups(&[]);
        assert!(next_choke_group_selectable(&handle, 0, &[]));
    }

    /// Pad 2 alone in C: the next group's square (D) is inactive, painted
    /// without its colour, and a click leaves pad 2 in C; once pad 3
    /// shares C, D shows its colour and a click moves pad 2 into it.
    #[test]
    fn the_next_group_square_is_inactive_until_it_can_start_a_group() {
        use crate::ui::panel_probe::{accent_frame, find_text, hover_and_click, shape_colours};
        for shared in [false, true] {
            let mut groups = vec![(0, 1), (1, 2), (2, 3)];
            if shared {
                groups.push((3, 3));
            }
            let handle = handle_with_choke_groups(&groups);
            let ctx = crate::fonts::context();
            let mut draw = |ui: &mut egui::Ui| {
                pad_settings_contents(ui, &handle, &crate::audio::TrackHandle::new(1), 2)
            };
            let out = accent_frame(&ctx, Vec::new(), &mut draw);
            let letter = name_color::choke_group_letter(4).to_string();
            let square = find_text(&out.shapes, &letter).expect("the next group's square");
            let shapes = hover_and_click(&ctx, square.center(), &mut draw);
            let colour = name_color::choke_group_color(4);
            let coloured = shapes.iter().any(|shape| {
                shape.visual_bounding_rect().intersects(square)
                    && shape_colours(shape).contains(&colour)
            });
            assert_eq!(coloured, shared, "shared: {shared}");
            let expected = if shared { 4 } else { 3 };
            assert_eq!(choke_group_of(&handle, 2), expected, "shared: {shared}");
        }
    }
}

#[cfg(test)]
mod pad_grid_label_tests {
    use super::*;
    use crate::clap_host::ClapNoteNameEntry;

    fn entry(pad: usize, name: &str) -> ClapNoteNameEntry {
        ClapNoteNameEntry {
            name: name.to_string(),
            key: FIRST_PAD_NOTE as i16 + pad as i16,
        }
    }

    #[test]
    fn unconfigured_pad_shows_a_plain_number() {
        // The kit leaves empty, unrenamed pads out of its list.
        let names = [entry(2, "Snare")];
        assert_eq!(pad_grid_label(0, &names, PAD_LABEL_CHARS), "1");
        assert_eq!(pad_grid_label(1, &names, PAD_LABEL_CHARS), "2");
    }

    #[test]
    fn names_are_found_by_key_not_list_position() {
        // A sparse list: only pads 3 and 6 are named.
        let names = [entry(2, "Snare"), entry(5, "Hat")];
        assert_eq!(pad_grid_label(2, &names, PAD_LABEL_CHARS), "Snare");
        assert_eq!(pad_grid_label(5, &names, PAD_LABEL_CHARS), "Hat");
        assert_eq!(pad_grid_label(0, &names, PAD_LABEL_CHARS), "1");
        assert_eq!(pad_name(1, &names), None);
    }

    #[test]
    fn a_pad_renamed_to_a_number_shows_that_number_as_given() {
        let names = [entry(1, "2"), entry(4, "Pad 5")];
        assert_eq!(pad_grid_label(1, &names, PAD_LABEL_CHARS), "2");
        assert_eq!(pad_grid_label(4, &names, PAD_LABEL_CHARS), "Pad 5");
    }

    #[test]
    fn missing_entry_also_falls_back_to_a_plain_number() {
        // Fewer entries than pads must degrade gracefully.
        let names: [ClapNoteNameEntry; 0] = [];
        assert_eq!(pad_grid_label(5, &names, PAD_LABEL_CHARS), "6");
    }

    #[test]
    fn a_real_pad_name_replaces_the_number() {
        let names = [entry(0, "Kick")];
        assert_eq!(pad_grid_label(0, &names, PAD_LABEL_CHARS), "Kick");
    }

    #[test]
    fn a_wider_pad_shows_more_of_a_long_name() {
        let names = [entry(0, "Deep808KickDrum")];
        let label = pad_grid_label(0, &names, 12);
        assert_eq!(label.chars().count(), 12, "{label:?}");
        assert!(label.starts_with("Deep808Kick"), "{label:?}");
    }

    #[test]
    fn a_long_pad_name_gets_truncated_to_fit_the_tile() {
        let names = [entry(0, "Deep808KickDrum")];
        let label = pad_grid_label(0, &names, PAD_LABEL_CHARS);
        assert!(
            label.chars().count() <= 6,
            "expected a hard-truncated label, got {label:?}"
        );
        assert!(
            label.ends_with('…'),
            "expected the truncated label to end with an ellipsis, got {label:?}"
        );
    }
}

#[cfg(test)]
mod drag_state_tests {
    use super::*;

    /// While the ROOT window says the drag is still held (`released:
    /// false`), it must not be treated as resolved -- only its arrival
    /// (`hovering`) matters. Deliberately captured against a context
    /// that never saw a press at all (`crate::headless_frame::run_frame(&ctx, Default::default(), ..)`)
    /// to prove resolution doesn't come from this window's own pointer
    /// state, which is exactly what a real cross-window drag looks like
    /// from here (see `AppDrag`'s doc comment).
    #[test]
    fn app_drag_stays_unresolved_while_root_has_not_released() {
        let ctx = crate::fonts::context();
        let path = PathBuf::from("/tmp/kick.wav");
        let mut captured: Option<DragState> = None;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            let ctx = &ui.ctx().clone();
            captured = Some(DragState::capture(
                ctx,
                Some(AppDrag {
                    path: &path,
                    local_pos: Some(egui::pos2(10.0, 10.0)),
                    released: false,
                }),
            ));
        });
        let drag = captured.unwrap();
        assert!(
            drag.hovering,
            "an in-flight app drag should brighten a pad the same way an OS file drag does"
        );
        assert!(
            !drag.app_drag_resolved,
            "root hasn't released yet: not resolved"
        );
        assert_eq!(drag.dropped_path, None);
    }

    /// This is the cross-window case this whole feature exists for: a
    /// Drum Kit window that never saw the original press (it happened in
    /// the Browser pane's own, different OS window, and X11's implicit
    /// pointer grab keeps every subsequent event routed there for the
    /// whole gesture) must still resolve the drop correctly -- driven
    /// entirely by the ROOT-supplied `released` flag, never by anything
    /// read from this window's own (blind) `ctx.input()`. The context
    /// here never observes a press either, exactly mirroring the real
    /// window, and resolution still fires because `released: true` was
    /// handed down.
    #[test]
    fn app_drag_resolves_only_from_the_root_supplied_released_flag() {
        let ctx = crate::fonts::context();
        let path = PathBuf::from("/tmp/snare.wav");
        let mut captured: Option<DragState> = None;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            let ctx = &ui.ctx().clone();
            captured = Some(DragState::capture(
                ctx,
                Some(AppDrag {
                    path: &path,
                    local_pos: Some(egui::pos2(5.0, 5.0)),
                    released: true,
                }),
            ));
        });
        let drag = captured.unwrap();
        assert!(drag.app_drag_resolved);
        assert_eq!(drag.dropped_path, Some(path));
    }

    /// A SoundFont names no pad: inside the window it is a kit dropped on it, as from the
    /// file manager, and let go elsewhere it is nothing.
    #[test]
    fn a_soundfont_let_go_in_the_window_is_a_kit_dropped_on_it() {
        let path = PathBuf::from("/tmp/Kit.sfz");
        for (at, taken) in [(egui::pos2(5.0, 5.0), true), (egui::pos2(-5.0, 5.0), false)] {
            let ctx = crate::fonts::context();
            let mut captured: Option<DragState> = None;
            let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                let drag = AppDrag {
                    path: &path,
                    local_pos: Some(at),
                    released: true,
                };
                captured = Some(DragState::capture(ui.ctx(), Some(drag)));
            });
            let drag = captured.unwrap();
            assert_eq!(
                drag.dropped_files,
                Vec::from_iter(taken.then(|| path.clone()))
            );
            assert_eq!(drag.dropped_path, None, "no pad takes it");
            assert!(!drag.hovering, "no pad lights");
        }
    }

    /// The actual regression this design fixes: the old code resolved a
    /// drag the instant *this window's own* `ctx.input()` read the
    /// primary button as not down -- which, for a context that never
    /// observed the original press at all (exactly what every Drum Kit
    /// window sees for a drag that started in the Browser pane's
    /// separate OS window), is `false` from the very first frame. A
    /// still-in-flight drag (`released: false`) must not resolve just
    /// because this window's own blind pointer state says nothing is
    /// down.
    #[test]
    fn a_blind_context_that_never_saw_the_press_does_not_fabricate_a_resolved_drop() {
        let ctx = crate::fonts::context();
        let path = PathBuf::from("/tmp/hat.wav");
        let mut captured: Option<DragState> = None;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            let ctx = &ui.ctx().clone();
            assert!(!ctx.input(|i| i.pointer.primary_down()));
            captured = Some(DragState::capture(
                ctx,
                Some(AppDrag {
                    path: &path,
                    local_pos: Some(egui::pos2(1.0, 1.0)),
                    released: false,
                }),
            ));
        });
        let drag = captured.unwrap();
        assert!(
            !drag.app_drag_resolved,
            "the ROOT window says the drag is still held; this window's own blind state must not override that"
        );
    }

    /// No app-level drag in flight at all: must never fabricate a drop.
    #[test]
    fn no_app_drag_never_resolves_or_drops_anything() {
        let ctx = crate::fonts::context();
        let mut captured: Option<DragState> = None;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            let ctx = &ui.ctx().clone();
            captured = Some(DragState::capture(ctx, None));
        });
        let drag = captured.unwrap();
        assert!(!drag.hovering);
        assert!(!drag.app_drag_resolved);
        assert_eq!(drag.dropped_path, None);
    }

    /// The app's own Browser-pane drag carries a ROOT-authoritative,
    /// continuously-updated position, so it's precise enough to target
    /// one specific pad out of sixteen.
    #[test]
    fn app_drag_is_precise() {
        let ctx = crate::fonts::context();
        let path = PathBuf::from("/tmp/crash.wav");
        let mut captured: Option<DragState> = None;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            let ctx = &ui.ctx().clone();
            captured = Some(DragState::capture(
                ctx,
                Some(AppDrag {
                    path: &path,
                    local_pos: Some(egui::pos2(20.0, 20.0)),
                    released: false,
                }),
            ));
        });
        assert!(captured.unwrap().precise);
    }

    /// An OS-level file drag is never precise -- X11's XDND protocol
    /// (confirmed via winit's own X11 event processor) never reports a
    /// position, at any point in the gesture, so per-pad hit-testing
    /// would be meaningless.
    #[test]
    fn os_drag_is_not_precise() {
        let ctx = crate::fonts::context();
        let mut captured: Option<DragState> = None;
        let _ = crate::headless_frame::run_frame(
            &ctx,
            egui::RawInput {
                hovered_files: vec![egui::HoveredFile {
                    path: Some(PathBuf::from("/tmp/ride.wav")),
                    mime: String::new(),
                }],
                ..Default::default()
            },
            |ui| {
                let ctx = &ui.ctx().clone();
                captured = Some(DragState::capture(ctx, None));
            },
        );
        let drag = captured.unwrap();
        assert!(
            drag.hovering,
            "an OS file hovering should still brighten the panel"
        );
        assert!(
            !drag.precise,
            "an OS drag's position can't be trusted to pick one pad"
        );
    }
}

#[cfg(test)]
mod pad_settings_tests {
    use super::*;

    /// The probe the panel is measured with mirrors the real plugin.
    #[test]
    fn probe_controls_match_the_plugin() {
        let probe = probe_controls();
        assert_eq!(probe.len(), PARAM_COUNT);
        super::super::panel_probe::assert_probe_matches_bundled_plugin("Slim Drum Kit", &probe);
    }

    /// The panel drawn with pad `pad` selected; what it paints as text.
    fn texts_with_pad_selected(handle: &Arc<InstrumentHandle>, pad: usize) -> Vec<String> {
        let track = crate::audio::TrackHandle::new(1);
        crate::ui::preset_ui::painted_texts(|ui| {
            let selected_id = ui.id().with("drumkit_selected_pad");
            ui.memory_mut(|m| m.data.insert_temp(selected_id, pad));
            draw_panel(ui, handle, &track, None, None);
        })
    }

    /// The sample button names the selected pad; Pad Settings shows the
    /// three Mode pills (no sample file name), and the envelope's knobs
    /// only once the pad is in Envelope.
    #[test]
    fn the_panel_names_the_selected_pad_and_shows_its_mode() {
        let handle = probe_handle();
        let texts = texts_with_pad_selected(&handle, 9);
        // Pane headings paint in capitals.
        for want in ["Browse", "Clear", "PAD 10 SETTINGS", "volume"]
            .into_iter()
            .chain(MODE_NAMES)
        {
            assert!(texts.iter().any(|t| t == want), "{want:?} in {texts:?}");
        }
        for gone in [
            "Load Sample",
            "No sample",
            "atk",
            "rel",
            "Note-off stops sample",
        ] {
            assert!(!texts.iter().any(|t| t.contains(gone)), "{gone}: {texts:?}");
        }
        handle.controls[MODE_BASE_ID + 9]
            .value
            .set(MODE_ENVELOPE as f32);
        let texts = texts_with_pad_selected(&handle, 9);
        for want in ["atk", "rel"] {
            assert!(texts.iter().any(|t| t == want), "{want:?} in {texts:?}");
        }
    }

    /// Pad Settings for `pad` drawn over a frame per entry of `frames`,
    /// each frame's events fed in: each Mode pill's rect, and the hold
    /// knob's response (if it was drawn) and whether its typed-value editor
    /// is open, after the last.
    fn pad_settings_frames(
        handle: &Arc<InstrumentHandle>,
        pad: usize,
        frames: impl IntoIterator<Item = Vec<egui::Event>>,
    ) -> ([egui::Rect; 3], Option<egui::Response>, bool) {
        let ctx = crate::fonts::context();
        let mut pills = [egui::Rect::NOTHING; 3];
        let salt = egui::Id::new(("drumkit_pad_envelope", Arc::as_ptr(handle) as usize, pad));
        let hold_id = egui::Id::new((salt.value() as usize, "hold"));
        let mut hold = None;
        for events in std::iter::once(vec![]).chain(frames) {
            let input = egui::RawInput {
                // The held modifiers are the ones the test's click carries.
                modifiers: events
                    .iter()
                    .find_map(|e| match e {
                        egui::Event::PointerButton { modifiers, .. } => Some(*modifiers),
                        _ => None,
                    })
                    .unwrap_or_default(),
                events,
                ..Default::default()
            };
            let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    pad_settings_contents(ui, handle, &crate::audio::TrackHandle::new(1), pad);
                });
            });
            fn find(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
                match shape {
                    egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, text)),
                    egui::Shape::Text(t) if t.galley.text() == text => {
                        Some(t.visual_bounding_rect())
                    }
                    _ => None,
                }
            }
            for (pill, name) in pills.iter_mut().zip(MODE_NAMES) {
                *pill = out
                    .shapes
                    .iter()
                    .find_map(|c| find(&c.shape, name))
                    .expect("the pill is drawn");
            }
            // Only a response drawn this frame counts.
            hold = ctx.read_response(hold_id);
        }
        let menu = ctx.memory(|m| m.data.get_temp::<bool>(hold_id.with("menu")));
        (pills, hold, menu.unwrap_or(false))
    }

    fn click_at(pos: egui::Pos2) -> Vec<Vec<egui::Event>> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![
            vec![egui::Event::PointerMoved(pos)],
            vec![button(true)],
            vec![button(false)],
            vec![],
        ]
    }

    /// The pills set the selected pad's own Mode, and only that pad's;
    /// the envelope's knobs come with Envelope and go with Run or Gate.
    #[test]
    fn the_mode_pills_follow_the_selected_pad() {
        let handle = probe_handle();
        let mode_of = |pad: usize| handle.controls[MODE_BASE_ID + pad].value.get();
        let (pills, hold, _) = pad_settings_frames(&handle, 9, []);
        assert!(hold.is_none_or(|h| !h.enabled()), "no live knobs in Run");
        for (index, pill) in pills.iter().enumerate().rev() {
            let (_, hold, _) = pad_settings_frames(&handle, 9, click_at(pill.center()));
            assert_eq!(mode_of(9), index as f32, "{}", MODE_NAMES[index]);
            assert!(
                (0..PAD_COUNT)
                    .filter(|&p| p != 9)
                    .all(|p| mode_of(p) == 0.0),
                "no other pad's"
            );
            assert_eq!(
                hold.is_some_and(|h| h.enabled()),
                index == MODE_ENVELOPE,
                "{}",
                MODE_NAMES[index]
            );
        }
        let (_, hold, _) = pad_settings_frames(&handle, 2, []);
        assert!(
            hold.is_none_or(|h| !h.enabled()),
            "pad 3's knobs aren't shown"
        );
    }

    /// In Envelope the knobs are live: a wheel over Hold moves it and a
    /// Shift+right-click opens its menu (type a value, reset, link).
    #[test]
    fn envelope_knobs_work_in_envelope_mode() {
        let handle = probe_handle();
        handle.controls[MODE_BASE_ID + 4]
            .value
            .set(MODE_ENVELOPE as f32);
        let hold = &handle.controls[envelope_indices(4)[2]];
        let (_, knob, _) = pad_settings_frames(&handle, 4, []);
        let at = knob.expect("drawn in Envelope").rect.center();
        let right_click = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::SHIFT,
        };
        let events = vec![
            vec![egui::Event::PointerMoved(at)],
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                phase: egui::TouchPhase::Move,
                delta: egui::vec2(0.0, 5.0),
                modifiers: egui::Modifiers::NONE,
            }],
            vec![right_click(true)],
            vec![right_click(false)],
            vec![],
        ];
        let (_, knob, menu) = pad_settings_frames(&handle, 4, events);
        assert!(knob.unwrap().enabled());
        assert!(hold.value.get() > 0.0, "the wheel moved it");
        assert!(menu, "Shift+right-click opens the knob's menu");
    }
    /// The envelope knobs are the selected pad's own, and their time knobs
    /// keep the taper `panel_knob_formats` seeds at load.
    #[test]
    fn the_envelope_knobs_are_the_selected_pads() {
        let handle = probe_handle();
        for pad in [0, 3] {
            handle.controls[MODE_BASE_ID + pad]
                .value
                .set(MODE_ENVELOPE as f32);
        }
        let _ = texts_with_pad_selected(&handle, 3);
        let attack = |pad: usize| {
            handle.controls[envelope_indices(pad)[0]]
                .range
                .declared_taper()
        };
        assert_eq!(attack(3), Some(crate::taper::Taper::AdsrTime));
        assert_eq!(attack(0), None, "pad 1's envelope isn't drawn");
        let track = crate::audio::TrackHandle::new(1);
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_DRUMKIT_ID,
            true,
            &handle.controls,
            |ui| {
                draw_panel(ui, &handle, &track, None, None);
            },
        );
    }

    /// The pad numbers are drawn in the panes' label colour, the plugin
    /// panels' plain grey, not white.
    #[test]
    fn pad_labels_use_the_label_colour() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let ctx = crate::fonts::context();
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                *ui.visuals_mut() = crate::theme::plugin_visuals(egui::Color32::GOLD);
                draw_panel(ui, &handle, &track, None, None);
            });
        });
        fn find(shape: &egui::Shape, text: &str) -> Option<egui::Color32> {
            match shape {
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, text)),
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.override_text_color.unwrap_or(t.fallback_color))
                }
                _ => None,
            }
        }
        for pad in ["1", "16"] {
            let color = out.shapes.iter().find_map(|c| find(&c.shape, pad));
            assert_eq!(color, Some(crate::theme::plain_text_color()), "pad {pad}");
        }
    }
}

#[cfg(test)]
mod pad_grid_tests {
    use super::*;
    use crate::live_events::LiveEvent;

    /// The panel's pad tiles, in pad order: every painted rect a pad's
    /// size, deduplicated (a pad's fill and outline share one), in pad order.
    fn pad_rects(out: &egui::FullOutput) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, found: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, found)),
                egui::Shape::Rect(r)
                    if (r.rect.width() - PAD_SIZE).abs() < 0.01
                        && (r.rect.height() - PAD_SIZE).abs() < 0.01
                        // A hovered rename field paints its corner square at the pad's size too.
                        && !found.iter().any(|f| {
                            (f.min - r.rect.min).abs().max_elem() < 0.01
                        }) =>
                {
                    found.push(r.rect);
                }
                _ => {}
            }
        }
        let mut found = Vec::new();
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut found));
        found.sort_by(|a, b| (a.min.y, a.min.x).partial_cmp(&(b.min.y, b.min.x)).unwrap());
        // Pad 1 is bottom-left: reorder the visual rows into pad order.
        if found.len() != PAD_COUNT {
            return found;
        }
        (0..PAD_COUNT)
            .map(|pad| found[(3 - pad / 4) * 4 + pad % 4])
            .collect()
    }

    /// One frame of the whole panel with `raw`, and the panel `Ui`'s id
    /// (where the selected pad lives).
    fn panel_frame(
        ctx: &egui::Context,
        handle: &Arc<InstrumentHandle>,
        track: &Arc<crate::audio::TrackHandle>,
        raw: egui::RawInput,
        app_drag: Option<AppDrag<'_>>,
    ) -> (egui::FullOutput, egui::Id) {
        let mut id = egui::Id::NULL;
        let mut app_drag = app_drag;
        let out = crate::headless_frame::run_frame(ctx, raw, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                id = ui.id();
                draw_panel(ui, handle, track, app_drag.take(), None);
            });
        });
        (out, id)
    }

    fn selected_pad(ctx: &egui::Context, panel: egui::Id) -> Option<usize> {
        ctx.memory(|m| m.data.get_temp::<usize>(panel.with("drumkit_selected_pad")))
    }

    /// Renaming a pad, even to a name far wider than the tile, leaves every
    /// pad exactly where it was: the field fits inside its own pad.
    #[test]
    fn a_pad_rename_keeps_every_pad_in_place() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let ctx = crate::fonts::context();
        let (out, _) = panel_frame(&ctx, &handle, &track, Default::default(), None);
        let before = pad_rects(&out);
        assert_eq!(before.len(), PAD_COUNT);

        for pad in [0, 5] {
            let mut rename = InlineRename::default();
            rename.start(pad, "A far longer name than any pad tile holds".to_string());
            ctx.memory_mut(|m| m.data.insert_temp(renaming_pad_id(&handle), rename));
            let mut renaming = Vec::new();
            for _ in 0..3 {
                let (out, _) = panel_frame(&ctx, &handle, &track, Default::default(), None);
                renaming = pad_rects(&out);
            }
            let still = ctx.memory(|m| {
                m.data
                    .get_temp::<InlineRename<usize>>(renaming_pad_id(&handle))
            });
            assert!(
                still.is_some_and(|r| r.is(&pad)),
                "still renaming pad {pad}"
            );
            assert_eq!(renaming, before, "renaming pad {}", pad + 1);
        }
    }

    /// Pressing a pad with the left button plays its note and releasing it
    /// ends the note, so a Gate or Envelope pad stops with the mouse too.
    #[test]
    fn a_pad_plays_while_the_mouse_holds_it() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let ctx = crate::fonts::context();
        let (out, _) = panel_frame(&ctx, &handle, &track, Default::default(), None);
        let at = pad_rects(&out)[2].center();
        let note = FIRST_PAD_NOTE + 2;
        let frame = |time: f64, pressed: Option<bool>| {
            let mut events = vec![egui::Event::PointerMoved(at)];
            if let Some(pressed) = pressed {
                events.push(egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let raw = egui::RawInput {
                time: Some(time),
                events,
                ..Default::default()
            };
            panel_frame(&ctx, &handle, &track, raw, None);
            let mut live = Vec::new();
            while let Some(event) = track.pop_live_event() {
                live.push(event);
            }
            live
        };
        assert_eq!(frame(0.0, None), vec![], "hovering plays nothing");
        let on = LiveEvent::NoteOn {
            note,
            velocity: 100,
            channel: 0,
        };
        assert_eq!(frame(0.1, Some(true)), vec![on], "the press");
        assert_eq!(frame(0.2, None), vec![], "held: nothing more");
        let off = LiveEvent::NoteOff { note, channel: 0 };
        assert_eq!(frame(0.3, Some(false)), vec![off], "the release");
        assert_eq!(frame(0.4, None), vec![], "and nothing after");
    }

    /// A sample dropped on a pad selects that pad, so Pad Settings shows
    /// the pad just loaded: the app's own drag lands on the pad under the
    /// pointer, an OS file drop on the selected pad, which stays selected.
    #[test]
    fn a_dropped_sample_selects_its_pad() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let ctx = crate::fonts::context();
        let (out, panel) = panel_frame(&ctx, &handle, &track, Default::default(), None);
        assert_eq!(selected_pad(&ctx, panel), Some(0), "pad 1 by default");
        let pads = pad_rects(&out);
        let path = PathBuf::from("/nonexistent/snare.wav");
        let drag = |released| {
            Some(AppDrag {
                path: &path,
                local_pos: Some(pads[6].center()),
                released,
            })
        };
        panel_frame(&ctx, &handle, &track, Default::default(), drag(false));
        assert_eq!(
            selected_pad(&ctx, panel),
            Some(0),
            "hovering selects nothing"
        );
        panel_frame(&ctx, &handle, &track, Default::default(), drag(true));
        assert_eq!(selected_pad(&ctx, panel), Some(6), "the app's drag: pad 7");

        let selected = panel.with("drumkit_selected_pad");
        ctx.memory_mut(|m| m.data.insert_temp(selected, 3usize));
        let raw = egui::RawInput {
            dropped_files: vec![egui::DroppedFile {
                path: Some(path.clone()),
                ..Default::default()
            }],
            ..Default::default()
        };
        panel_frame(&ctx, &handle, &track, raw, None);
        assert_eq!(selected_pad(&ctx, panel), Some(3), "an OS drop: pad 4");
    }
}

#[cfg(test)]
mod wilco_w15_tests {
    use super::*;
    use crate::ui::panel_probe::{accent_frame, find_text, hover_and_click};

    fn texts_at(out: &egui::FullOutput, text: &str) -> Vec<egui::Rect> {
        let mut found = Vec::new();
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == text {
                        found.push(egui::Rect::from_min_size(t.pos, t.galley.size()));
                    }
                }
            });
        }
        found
    }

    /// Pad 1 is the bottom-left tile and pad 13 the top-left; the labels
    /// (a plain number on an empty pad) sit in those tiles.
    #[test]
    fn pad_one_is_bottom_left_and_pad_thirteen_top_left() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let mut draw = |ui: &mut egui::Ui| {
            draw_panel(ui, &handle, &track, None, None);
        };
        let ctx = crate::fonts::context();
        let out = accent_frame(&ctx, Vec::new(), &mut draw);
        let mut tiles = Vec::new();
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    if (r.rect.width() - PAD_SIZE).abs() < 0.01
                        && (r.rect.height() - PAD_SIZE).abs() < 0.01
                        && !tiles.contains(&r.rect)
                    {
                        tiles.push(r.rect);
                    }
                }
            });
        }
        tiles.sort_by(|a, b| (a.min.y, a.min.x).partial_cmp(&(b.min.y, b.min.x)).unwrap());
        assert_eq!(tiles.len(), PAD_COUNT);
        let top_left = tiles[0];
        let bottom_left = tiles[PAD_COUNT - 4];
        assert!(texts_at(&out, "13")
            .iter()
            .any(|r| top_left.contains_rect(*r)));
        assert!(texts_at(&out, "1")
            .iter()
            .any(|r| bottom_left.contains_rect(*r)));
    }

    /// Init drops the problem a kit import left unread, and the line still waiting for the Status bar.
    #[test]
    fn init_clears_the_unread_problem_and_the_pending_status() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let ctx = crate::fonts::context();
        let window = kit_window(&handle);
        let mut first = true;
        let mut draw = |ui: &mut egui::Ui| {
            if std::mem::take(&mut first) {
                window.post(ui.ctx(), KitOutcome::problem("Imported 3 pads."));
            }
            draw_panel(ui, &handle, &track, None, None);
        };
        let out = accent_frame(&ctx, Vec::new(), &mut draw);
        assert!(
            find_text(&out.shapes, icons::WARNING).is_some(),
            "the mark shows"
        );
        assert!(find_text(&out.shapes, "Imported 3 pads.").is_none());
        let init = find_text(&out.shapes, "Init").expect("Init");
        hover_and_click(&ctx, init.center(), &mut draw);
        let out = accent_frame(&ctx, Vec::new(), &mut draw);
        assert!(
            find_text(&out.shapes, icons::WARNING).is_none(),
            "Init dropped the problem"
        );
        assert_eq!(window.take_status(&ctx), None);
    }

    /// Clear empties the pad in the real plugin: no sample, no name in the
    /// note-name list; Browse stays put when the Mode changes.
    #[test]
    fn clear_empties_the_pad_and_browse_does_not_move_with_the_mode() {
        let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track_with_clap_plugin(
            &crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap"),
            crate::BUNDLED_DRUMKIT_ID,
            "Kit",
        );
        let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let track = app.tracks[idx].track.clone();
        let wav = std::env::temp_dir().join(format!("slimphonic_w15_{}.wav", std::process::id()));
        let tone: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        wav_writer::write_wav_f32(&wav, 1, 48_000, &tone).unwrap();
        assert_eq!(load_pad(&track, 0, &wav.display().to_string()), Some(true));
        assert!(set_pad_name(&track, 0, "Boom"));
        assert!(pad_name(0, &track.note_names_cached()).is_some());

        let ctx = crate::fonts::context();
        let mut draw = |ui: &mut egui::Ui| pad_settings_contents(ui, &handle, &track, 0);
        let run = accent_frame(&ctx, Vec::new(), &mut draw);
        let browse_run = find_text(&run.shapes, "Browse").expect("Browse");
        handle.controls[MODE_BASE_ID]
            .value
            .set(MODE_ENVELOPE as f32);
        let env = accent_frame(&ctx, Vec::new(), &mut draw);
        assert_eq!(find_text(&env.shapes, "Browse"), Some(browse_run));
        handle.controls[MODE_BASE_ID].value.set(0.0);

        let clear = find_text(&run.shapes, "Clear").expect("Clear");
        hover_and_click(&ctx, clear.center(), &mut draw);
        assert_eq!(pad_name(0, &track.note_names_cached()), None);
        std::fs::remove_file(&wav).ok();
    }
}
