//! Files dropped on a plugin's window, from the file manager or the Browser: the one rule
//! for what each is for, and its application. A file dropped there is foreign: its name
//! decides (`FileKind`), and only an audio file on an instrument that takes samples ever
//! reaches the audio decoder. Every other file is offered to the plugin itself
//! (`NativeGui::load_file`, CLAP's `clap.preset-load`) when the plugin's own preset discovery
//! says it is one of its files, the plugin's answer then deciding, as one step of the
//! window's undo (its state encoded, so a VST3 plugin's undoes as a CLAP one's); a file it
//! did not say it opens is not offered (`FileLoad::NotOffered`). One of our own presets for
//! the plugin whose panel has a preset bar (`DropUse::OurPreset`) is kept on the track
//! (`TrackView::pending_preset_drops`) for the window's next frame to load through the bar's
//! reader, and one made for another of our plugins is named as such.
//! Nothing here is particular to an operating system.

use crate::app_state::{Severity, StatusLine};
use crate::file_kind::FileKind;
use crate::lock::LockIgnorePoison;
use crate::plugin_gui::FileLoad;
use crate::{InstrumentSlot, SlimphonicApp};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a file dropped on a plugin's window is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DropUse {
    /// Loaded as the track's sample (`SlimphonicApp::load_wav_as_sampler`).
    Sample,
    /// A MIDI file on an instrument track: a clip on that track at the playhead
    /// (`land_file`, the main window's drop).
    Midi,
    /// One of our own preset files for this plugin (`presets::is_preset_file`): loaded through
    /// the preset bar's reader, as picking it there would.
    OurPreset,
    /// Handed to the window's plugin.
    Plugin,
}

/// The one rule: an audio file on an instrument that takes samples (`takes_dropped_samples`)
/// is its sample; a MIDI file on a track that takes clips (`takes_midi`) is a clip; our own
/// preset for this plugin (`our_preset`) loads as a preset; anything else goes to the plugin.
pub(crate) fn drop_use(
    kind: FileKind,
    takes_samples: bool,
    takes_midi: bool,
    our_preset: bool,
) -> DropUse {
    if kind == FileKind::Audio && takes_samples {
        DropUse::Sample
    } else if kind == FileKind::Midi && takes_midi {
        DropUse::Midi
    } else if our_preset {
        DropUse::OurPreset
    } else {
        DropUse::Plugin
    }
}

/// Whether a sample dropped on this instrument's window loads into it: an empty slot (which
/// becomes the Sampler) or the bundled Sampler. Any other plugin is handed the file instead.
pub(crate) fn takes_dropped_samples(slot: &InstrumentSlot) -> bool {
    match slot {
        InstrumentSlot::Empty => true,
        InstrumentSlot::Plugin(handle) => handle.plugin_id() == crate::BUNDLED_SAMPLER_ID,
        InstrumentSlot::Missing { .. } => false,
    }
}

/// The window a file landed on.
pub(crate) enum DropWindow {
    /// The instrument editor of the track with this id.
    Instrument(u64),
    Effect(Arc<crate::effects::EffectSlot>),
}

/// The Status bar line for a file handed to `plugin`.
pub(crate) fn offer_line(plugin: &str, path: &Path, load: &FileLoad) -> (Severity, String) {
    let file = file_name(path);
    match load {
        FileLoad::Loaded => (Severity::Info, format!("Loaded {file} into {plugin}.")),
        FileLoad::Refused(Some(message)) => (
            Severity::Warn,
            format!("{plugin} did not load {file}: {message}"),
        ),
        FileLoad::Refused(None) => (Severity::Warn, format!("{plugin} did not load {file}.")),
        FileLoad::Unsupported => {
            let what = FileKind::of(path)
                .described()
                .map(|kind| format!(", {kind}"))
                .unwrap_or_default();
            (
                Severity::Warn,
                format!(
                    "{plugin} did not take {file}{what}: it has no way to load a dropped \
                     file; use its own open or import."
                ),
            )
        }
        FileLoad::NotOffered(reason) => (
            Severity::Warn,
            format!("{file} was not offered to {plugin}: {reason}."),
        ),
    }
}

/// The Status bar line for files handed to `plugin`'s own window as an OS drop, once it ended:
/// when the plugin did not take them, what `offer_line` says of each unsupported file.
pub(crate) fn handed_line(plugin: &str, paths: &[PathBuf], accepted: bool) -> (Severity, String) {
    if accepted {
        let names: Vec<String> = paths.iter().map(|p| file_name(p)).collect();
        return (
            Severity::Info,
            format!("Handed {} to {plugin}.", names.join(", ")),
        );
    }
    let lines: Vec<(Severity, String)> = paths
        .iter()
        .map(|p| offer_line(plugin, p, &FileLoad::Unsupported))
        .collect();
    (
        Severity::Warn,
        lines
            .into_iter()
            .map(|(_, t)| t)
            .collect::<Vec<_>>()
            .join(" "),
    )
}

pub(crate) fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// The lines one drop gives, posted as one notice at its most severe.
#[derive(Default)]
struct DropReport(Vec<(Severity, String)>);

impl DropReport {
    fn push(&mut self, (severity, text): (Severity, String)) {
        self.0.push((severity, text));
    }

    fn post(self, status: &mut StatusLine) {
        let Some(severity) = self.0.iter().map(|(s, _)| *s).max() else {
            return;
        };
        let text: Vec<String> = self.0.into_iter().map(|(_, t)| t).collect();
        status.post(severity, text.join(" "));
    }
}

impl SlimphonicApp {
    /// Applies `paths`, dropped together on `window`, each in order by `drop_use`. Only the
    /// first sample loads (one Sampler holds one); the rest are named on the Status bar. A
    /// window whose track or slot is gone takes nothing.
    pub(crate) fn drop_files_on_plugin_window(&mut self, window: DropWindow, paths: Vec<PathBuf>) {
        let (plugin, takes_samples, track_index, preset_plugin, takes_midi) = match &window {
            DropWindow::Instrument(id) => {
                let Some(idx) = self.tracks.iter().position(|t| t.id == *id) else {
                    return;
                };
                let track = &self.tracks[idx];
                let name = match &track.slot {
                    InstrumentSlot::Plugin(handle) => handle.display_name.clone(),
                    InstrumentSlot::Empty => "The empty slot".to_string(),
                    InstrumentSlot::Missing { .. } => track.name.clone(),
                };
                // Only a panel with a preset bar has a reader for our preset files.
                let preset_plugin = track
                    .slot
                    .handle()
                    .filter(|h| {
                        crate::ui::BundledInstrumentKind::from_plugin_id(h.plugin_id())
                            .is_some_and(|kind| kind.has_preset_bar())
                    })
                    .map(|h| h.plugin_id().to_string());
                (
                    name,
                    takes_dropped_samples(&track.slot),
                    Some(idx),
                    preset_plugin,
                    // A frozen track takes no new clip, as on the main window.
                    !track.is_frozen()
                        && crate::track_hierarchy::accepts_midi_clips(&self.tracks, track.id),
                )
            }
            DropWindow::Effect(slot) => (slot.display_name.clone(), false, None, None, false),
        };
        let mark = self.undo_mark();
        let playhead = self.playhead_beats;
        // Where the next MIDI file goes: the files of one drop follow each other end to end.
        let mut midi_at = track_index.map(|idx| (idx, playhead));
        let mut report = DropReport::default();
        let mut sample = None;
        let mut left_out = Vec::new();
        for path in paths {
            let our_preset = preset_plugin
                .as_deref()
                .is_some_and(|id| crate::presets::is_preset_file(id, &path));
            match drop_use(FileKind::of(&path), takes_samples, takes_midi, our_preset) {
                DropUse::Sample if sample.is_none() => sample = Some(path),
                DropUse::Sample => left_out.push(file_name(&path)),
                DropUse::Midi => self.land_in_one_step(mark, |app| {
                    let mid = crate::DragPayload::MidiFile(path.clone());
                    let new = crate::ui::tracks::NewTrackDrop::EmptyInstrumentWithClip;
                    midi_at = app.land_file(mid, midi_at, playhead, new)
                }),
                DropUse::OurPreset => {
                    if let Some(idx) = track_index {
                        self.tracks[idx].view.pending_preset_drops.push(path);
                    }
                }
                DropUse::Plugin => {
                    // One of our other plugins' presets is no file for this plugin to try.
                    if let Some(owner) = crate::presets::owner_of_preset_file(&path) {
                        let reason = FileLoad::NotOffered(format!("it is a preset for {owner}"));
                        report.push(offer_line(&plugin, &path, &reason));
                        continue;
                    }
                    let load = self.offer_file(&window, &path);
                    // A docked plugin GUI may take it as an OS drop (the window's next frame).
                    if let (FileLoad::Unsupported, DropWindow::Instrument(id)) = (&load, &window) {
                        if let Some(t) = self.tracks.iter_mut().find(|t| t.id == *id) {
                            if t.view.embedded_gui.is_some() {
                                t.view.pending_native_offers.push(path);
                                continue;
                            }
                        }
                    }
                    report.push(offer_line(&plugin, &path, &load));
                }
            }
        }
        if let (Some(path), Some(idx)) = (sample, track_index) {
            self.load_wav_as_sampler(idx, &path);
        }
        if !left_out.is_empty() {
            report.push((
                Severity::Warn,
                format!(
                    "Only the first sample loads; left out: {}.",
                    left_out.join(", ")
                ),
            ));
        }
        report.post(&mut self.status);
    }

    /// Hands `path` to `window`'s plugin. A load is one step of the window's undo holding the
    /// plugin's state from before it (as a preset bar's load is), and a user edit: every
    /// control is latched against automation, as `param_undo::load_state_as_user_edit` does.
    fn offer_file(&mut self, window: &DropWindow, path: &Path) -> FileLoad {
        let heartbeat = self.audio.as_ref().map(|a| a.heartbeat_counter());
        let now = self.ui_time;
        // The plugin's state as the undo entry keeps it: encoded, whatever the format.
        let encoded = |state: Option<crate::plugin_source::SavedPluginState>| {
            state.map(|state| state.encode())
        };
        match window {
            DropWindow::Instrument(id) => {
                let Some(track) = self.tracks.iter_mut().find(|t| t.id == *id) else {
                    return FileLoad::Unsupported;
                };
                let InstrumentSlot::Plugin(handle) = &track.slot else {
                    return FileLoad::Unsupported;
                };
                if track.track.with_native_gui_mut(|g| g.loads_files()) != Some(true) {
                    return FileLoad::Unsupported;
                }
                let before = encoded(track.track.save_instrument_state(heartbeat));
                let load = track
                    .track
                    .with_native_gui_mut(|g| g.load_file(path))
                    .unwrap_or(FileLoad::Unsupported);
                if load == FileLoad::Loaded {
                    for control in &handle.controls {
                        control.latch_automation_override();
                    }
                    if let Some(before) = before {
                        track.view.param_undo.record_state_before(before, now);
                    }
                }
                load
            }
            DropWindow::Effect(slot) => {
                if slot.with_native_gui_mut(|g| g.loads_files()) != Some(true) {
                    return FileLoad::Unsupported;
                }
                let before = encoded(slot.save_state(heartbeat));
                let load = slot
                    .with_native_gui_mut(|g| g.load_file(path))
                    .unwrap_or(FileLoad::Unsupported);
                if load == FileLoad::Loaded {
                    for control in &slot.controls {
                        control.latch_automation_override();
                    }
                    if let Some(before) = before {
                        slot.param_undo
                            .lock_ignore_poison()
                            .record_state_before(before, now);
                    }
                }
                load
            }
        }
    }
}

#[cfg(test)]
mod tests;
