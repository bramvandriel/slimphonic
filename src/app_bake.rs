//! Bake audio (`plans/20261027.SmoothPlayback.md` S2d): a track's sound
//! becomes a sample clip for good, replacing the track in place, and one
//! undo step brings everything back. The render is the freeze run
//! (`app_freeze.rs`); this file is the menu entry, the connections a bake
//! would cut, and the swap.
//!
//! A bake that would cut a connection (a MIDI route into another track's
//! effect, a device claim, a controller link, ...) is refused with a
//! Status-bar line naming it; `bake_casualties` is the one list.

use std::path::{Path, PathBuf};

use crate::app_freeze::RunPurpose;
use crate::app_tracks::hidden_sampler_params;
use crate::audio::{self, TapPoint};
use crate::lock::LockIgnorePoison;
use crate::parameters::{ParameterId, ParameterOwner};
use crate::{InstrumentKind, SlimphonicApp, TrackKind};

/// One connection a bake would cut. Holds ids, not names, so the line reads
/// the names as they are when it is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BakeCasualty {
    /// An effect slot (on `track`, `None` for Master) takes its MIDI from
    /// the baked track.
    MidiRoute {
        track: Option<u64>,
        slot_name: String,
    },
    /// The baked track hears this many MIDI devices.
    DeviceClaims { count: usize },
    /// The computer keyboard and the device pool play the baked track.
    KeyboardFocus,
    /// A Group's MIDI clips play through the baked track.
    GroupFanOut { group: u64 },
    /// Active controller links on parameters of the plugins that go.
    ControllerLinks { count: usize },
    /// An Automation track loses some of its targets and keeps others.
    AutomationTargets { track: u64, count: usize },
    /// A Linked Automation Track loses all of its targets.
    AutomationTrackEmptied { track: u64, count: usize },
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

impl BakeCasualty {
    /// The kind in plain words, for the Status bar and (next unit) the
    /// confirm dialog.
    pub(crate) fn line(&self, app: &SlimphonicApp) -> String {
        let name = |id: u64| {
            app.tracks
                .iter()
                .find(|t| t.id == id)
                .map_or_else(|| "a removed track".to_string(), |t| t.name.clone())
        };
        match self {
            BakeCasualty::MidiRoute { track, slot_name } => {
                let on = track.map_or_else(|| "Master".to_string(), name);
                format!("{slot_name} on {on} loses its MIDI input")
            }
            BakeCasualty::DeviceClaims { count } => {
                format!(
                    "It stops hearing {}",
                    plural(*count, "claimed MIDI device", "claimed MIDI devices")
                )
            }
            BakeCasualty::KeyboardFocus => "The keyboard no longer plays it".to_string(),
            BakeCasualty::GroupFanOut { group } => {
                format!("{} no longer plays its MIDI clips through it", name(*group))
            }
            BakeCasualty::ControllerLinks { count } => format!(
                "{} lose their parameter",
                plural(*count, "controller link", "controller links")
            ),
            BakeCasualty::AutomationTargets { track, count } => format!(
                "{} loses {}",
                name(*track),
                plural(*count, "target", "targets")
            ),
            BakeCasualty::AutomationTrackEmptied { track, count } => format!(
                "{} loses {} and is removed",
                name(*track),
                plural(*count, "target", "targets")
            ),
        }
    }
}

/// `<track name> baked <n>.wav` with the characters a path cannot hold made
/// safe: a `/` in a track name must not reach a directory.
fn baked_file_name(track_name: &str, n: u32) -> String {
    let safe: String = track_name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let safe = safe.trim();
    let safe = if safe.is_empty() || safe.chars().all(|c| c == '.') {
        "track"
    } else {
        safe
    };
    format!("{safe} baked {n}.wav")
}

impl SlimphonicApp {
    /// Where a bake's file goes: where takes go (`app_inputs.rs`), the
    /// project's `samples/`, or the temp dir for an unsaved project (a save
    /// copies it in).
    fn bake_dir(&self) -> PathBuf {
        match &self.project_dir {
            Some(p) => p.join("samples"),
            None => std::env::temp_dir(),
        }
    }

    /// The owners of the plugins a bake of track `id` at `tap` unloads.
    fn bake_removed_owners(&self, id: u64, tap: TapPoint) -> Vec<ParameterOwner> {
        let Some(track) = self.tracks.iter().find(|t| t.id == id) else {
            return Vec::new();
        };
        let mut owners = Vec::new();
        if track.kind == TrackKind::Instrument {
            owners.push(ParameterOwner::Instrument(id));
        }
        if tap == TapPoint::Wet {
            owners.extend(
                track
                    .track
                    .effects
                    .snapshot()
                    .iter()
                    .map(|slot| ParameterOwner::TrackEffect(id, slot.id)),
            );
        }
        owners
    }

    /// Every connection baking track `track_id` at `tap` would cut, in the
    /// order the spec lists them. Pure: nothing is changed.
    pub(crate) fn bake_casualties(&self, track_id: u64, tap: TapPoint) -> Vec<BakeCasualty> {
        let Some(track) = self.tracks.iter().find(|t| t.id == track_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // Only an Instrument track takes MIDI; the others keep their kind.
        let becomes_audio_only = track.kind == TrackKind::Instrument;
        if becomes_audio_only {
            let own_chain_stays = tap != TapPoint::Wet;
            let master = self
                .audio
                .as_ref()
                .map(|a| (None, a.master_effects.snapshot()));
            let chains = self
                .tracks
                .iter()
                .filter(|t| t.id != track_id || own_chain_stays)
                .map(|t| (Some(t.id), t.track.effects.snapshot()))
                .chain(master);
            for (owner, slots) in chains {
                for slot in slots.iter().filter(|s| s.midi.get() == Some(track_id)) {
                    out.push(BakeCasualty::MidiRoute {
                        track: owner,
                        slot_name: slot.display_name.clone(),
                    });
                }
            }
            if !track.midi_claims.is_empty() {
                out.push(BakeCasualty::DeviceClaims {
                    count: track.midi_claims.len(),
                });
            }
            if self.selection.focus() == Some(track_id) {
                out.push(BakeCasualty::KeyboardFocus);
            }
            for group in crate::track_hierarchy::ancestors(&self.tracks, track_id) {
                let plays_clips = self.tracks.iter().any(|t| {
                    t.id == group && t.kind == TrackKind::Group && !t.midi_instances.is_empty()
                });
                if plays_clips {
                    out.push(BakeCasualty::GroupFanOut { group });
                }
            }
        }
        let owners = self.bake_removed_owners(track_id, tap);
        let goes = |id: &ParameterId| {
            let ParameterId::PluginParam(owner, _) = id;
            owners.contains(owner)
        };
        let links = self
            .links
            .iter()
            .filter(|l| l.active && goes(&l.target))
            .count();
        if links > 0 {
            out.push(BakeCasualty::ControllerLinks { count: links });
        }
        for t in self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Automation)
        {
            let lost = t.automation_targets.iter().filter(|id| goes(id)).count();
            if lost == 0 {
                continue;
            }
            if t.linked_to == Some(track_id) && lost == t.automation_targets.len() {
                out.push(BakeCasualty::AutomationTrackEmptied {
                    track: t.id,
                    count: lost,
                });
            } else {
                out.push(BakeCasualty::AutomationTargets {
                    track: t.id,
                    count: lost,
                });
            }
        }
        out
    }

    /// The Status-bar line that refuses a bake of `track_id`, or `None` when
    /// nothing would be cut.
    fn bake_refusal(&self, track_id: u64, tap: TapPoint) -> Option<String> {
        let casualties = self.bake_casualties(track_id, tap);
        let first = casualties.first()?;
        let name = self
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .map(|t| t.name.clone())?;
        let more = match casualties.len() - 1 {
            0 => String::new(),
            n => format!(" (and {n} more)"),
        };
        Some(format!("Can't bake {name} yet: {}{more}", first.line(self)))
    }

    /// Starts the render of the one track in `track_ids` (`tap` Dry keeps
    /// the effects, Wet removes them). A bake that cannot go ahead says why
    /// in the Status bar.
    pub(crate) fn begin_bake(&mut self, track_ids: &[u64], tap: TapPoint) {
        if track_ids.len() > 1 {
            self.status_message = Some("Bake one track at a time.".to_string());
            return;
        }
        let Some(track) = track_ids
            .first()
            .and_then(|id| self.tracks.iter().find(|t| t.id == *id))
        else {
            return;
        };
        let may_bake = match track.kind {
            TrackKind::Instrument => true,
            TrackKind::Sample | TrackKind::Recording => tap == TapPoint::Wet,
            _ => false,
        };
        if !may_bake {
            return;
        }
        let (id, name) = (track.id, track.name.clone());
        if let Some(line) = self.bake_refusal(id, tap) {
            self.status_message = Some(line);
            return;
        }
        self.begin_freeze_run(vec![(id, name, tap)], RunPurpose::Bake);
    }

    /// The finished render of a bake: crops it into the takes folder and
    /// swaps the track's sound for it, in one undo step. The Status-bar line.
    /// Stem 1 is the one track (`begin_track_render` numbers them in order).
    pub(crate) fn finish_bake(
        &mut self,
        run: &crate::app_freeze::FreezeRun,
        stems: &[audio::RenderedStem],
    ) -> String {
        let (Some((id, name)), Some(tap)) = (run.tracks.first(), run.taps.first().copied()) else {
            return String::new();
        };
        let id = *id;
        if !self.tracks.iter().any(|t| t.id == id) {
            return format!("Bake of {name} failed: the track is gone.");
        }
        // The list can have grown while the render ran.
        if let Some(line) = self.bake_refusal(id, tap) {
            return line;
        }
        let Some(stem) = stems.iter().find(|s| s.number == 1) else {
            return format!("Bake of {name} failed: the render made no file.");
        };
        let dir = self.bake_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return format!(
                "Bake of {name} failed: could not create {}: {e}",
                dir.display()
            );
        }
        let dest = (1..)
            .map(|n| dir.join(baked_file_name(name, n)))
            .find(|p| !p.exists())
            .expect("an unbounded range");
        let out = match audio::crop_track_render(
            &stem.path,
            &dest,
            run.tempo,
            run.meter_denominator,
            0.0,
        ) {
            Ok(Some(out)) => out,
            Ok(None) => return format!("Nothing to bake: {name} is silent."),
            Err(e) => return format!("Bake of {name} failed: {e}"),
        };
        match self.apply_bake(id, tap, &dest, out.start_beat as f32) {
            Ok(()) => format!("Baked {name}."),
            Err(e) => {
                let _ = std::fs::remove_file(&dest);
                format!("Bake of {name} failed: {e}")
            }
        }
    }

    /// Swaps track `id`'s sound for the sample clip `file`, placed at
    /// `start_beat`: one undo step, taken after the outgoing plugins' states
    /// are stashed on it.
    fn apply_bake(
        &mut self,
        id: u64,
        tap: TapPoint,
        file: &Path,
        start_beat: f32,
    ) -> Result<(), String> {
        let idx = self
            .tracks
            .iter()
            .position(|t| t.id == id)
            .ok_or("the track is gone")?;
        let kind = self.tracks[idx].kind;
        let wet = tap == TapPoint::Wet;
        let slots = self.tracks[idx].track.effects.snapshot();
        self.push_app_undo();
        if kind == TrackKind::Instrument {
            self.stash_outgoing_instrument_state(idx);
        }
        if wet {
            for slot in &slots {
                self.stash_outgoing_effect(crate::EffectChainId::Track(id), slot);
            }
        }
        // Before any change, so a file that cannot be opened leaves the
        // project as it was.
        let sample_id = match self.find_or_create_sample_clip(file) {
            Ok(sample_id) => sample_id,
            Err(e) => {
                self.cancel_pending_undo();
                return Err(e);
            }
        };

        if kind == TrackKind::Instrument {
            self.tracks[idx].kind = TrackKind::Sample;
            self.tracks[idx].midi_instances.clear();
            self.tracks[idx].loaded_sample_id = None;
            let source = InstrumentKind::Sampler.bundled_source();
            // The hidden Sampler every Sample track has; it replaces the
            // instrument wholesale (its editor closed with it).
            self.load_instrument_onto_track(
                idx,
                &source,
                InstrumentKind::Sampler.label(),
                &hidden_sampler_params(),
                None,
                None,
                false,
            );
            self.tracks[idx].show_editor = false;
        } else {
            // They would play twice beside the baked clip.
            self.tracks[idx].sample_instances.clear();
        }
        if wet {
            for slot in &slots {
                if slot.embedded_gui.lock_ignore_poison().is_some() {
                    self.any_gui_destroyed_at = Some(self.ui_time);
                }
                slot.close_editor();
            }
            // The old list drops here, outside the chain's locks.
            drop(self.tracks[idx].track.effects.edit(std::mem::take));
        }
        self.place_sample_instance(idx, sample_id, start_beat);
        if self.tracks[idx].frozen.take().is_some() {
            self.freeze.forget_published(id);
        }
        self.refresh_frozen_audio();
        self.prune_frozen_cache(None);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_backend::fake::{FakeBackend, FakeDriver};
    use crate::instrument::Instrument;
    use crate::midi::DeviceId;
    use crate::{MidiClipInstance, RouteTarget, Selection};
    use eframe::egui;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    /// Silent for the first beat at 120 bpm, then a constant: a sound that
    /// starts late, so the crop has a start beat to keep.
    struct LateDc {
        level: f32,
    }

    impl Instrument for LateDc {
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, _note: u8) {}
        fn reset(&mut self) {}
        fn render(
            &mut self,
            output: &mut [f32],
            out_channels: usize,
            sample_rate: u32,
            _gain_l: f32,
            _gain_r: f32,
            transport: &crate::instrument::TransportInfo,
        ) {
            for (i, frame) in output.chunks_mut(out_channels).enumerate() {
                if transport.playhead_samples + i as u64 >= sample_rate as u64 / 2 {
                    frame.iter_mut().for_each(|s| *s += self.level);
                }
            }
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    struct Halve;

    impl crate::effects::Effect for Halve {
        fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
            buffer.iter_mut().for_each(|s| *s *= 0.5);
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// A slot whose plugin cannot be loaded again: its source points nowhere.
    fn unloadable_slot() -> Arc<crate::effects::EffectSlot> {
        crate::effects::EffectSlot::new(
            "Halve".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(Halve),
            None,
        )
    }

    struct Rig {
        app: SlimphonicApp,
        /// Kept alive: the fake device ends with it.
        _driver: FakeDriver,
        idx: usize,
        id: u64,
        dir: PathBuf,
    }

    impl Rig {
        fn samples(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(self.dir.join("samples"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }

        fn bake(&mut self, tap: TapPoint) {
            // What the per-frame pass does.
            self.app.publish_midi_notes(4.0);
            self.app.begin_bake(&[self.id], tap);
            assert!(
                self.app.freeze.is_running(),
                "{:?}",
                self.app.status_message
            );
            finish(&mut self.app);
        }

        fn track(&self) -> &crate::Track {
            &self.app.tracks[self.idx]
        }
    }

    fn finish(app: &mut SlimphonicApp) {
        let started = std::time::Instant::now();
        while app.freeze.is_running() {
            app.poll_freeze();
            assert!(started.elapsed().as_secs() < 60, "the render never ended");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic-bake-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A saved-looking project on the fake backend with one Instrument track
    /// named `name` that plays a late constant through a halving effect, and
    /// a one-bar MIDI clip so the song has a length. Nothing is selected.
    fn rig(name: &str) -> Rig {
        let (backend, driver) = FakeBackend::new((48_000, 48_000), 0);
        let engine = audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let dir = temp_dir();
        app.project_dir = Some(dir.clone());
        let idx = app.add_empty_instrument_track();
        app.tracks[idx].name = name.to_string();
        let id = app.tracks[idx].id;
        let handle = app.tracks[idx].track.clone();
        handle.set_instrument(Some(Box::new(LateDc { level: 0.5 })));
        handle.set_input_gain(100.0);
        handle.set_output_gain(80.0);
        handle.set_pan(30.0);
        handle.set_routes_to_master(true);
        let slot = crate::effects::EffectSlot::new(
            "Halve".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(Halve),
            None,
        );
        handle.effects.edit(|slots| slots.push(slot));
        app.audio.as_ref().unwrap().commit_routes();
        app.add_midi_clip_at(idx, 0.0);
        for clip in &mut app.midi_library {
            clip.discard_if_closed_empty = false;
        }
        assert!(app.song_length_beats() > 0.0);
        app.selection = Selection::Master;
        app.app_undo_stack.clear();
        Rig {
            app,
            _driver: driver,
            idx,
            id,
            dir,
        }
    }

    fn samples_of(path: &Path) -> Vec<f32> {
        audio::load_audio_file_resampled(path, 48_000)
            .unwrap()
            .samples
            .clone()
    }

    /// The one file a bake left in the samples folder.
    fn only_file(r: &Rig) -> PathBuf {
        let names = r.samples();
        assert_eq!(names.len(), 1, "{names:?}");
        r.dir.join("samples").join(&names[0])
    }

    #[test]
    fn a_dry_bake_turns_an_instrument_track_into_a_sample_track_with_its_clip_at_the_crop_beat_and_keeps_its_effects(
    ) {
        let mut r = rig("Lead dry");
        r.bake(TapPoint::Dry);
        assert_eq!(r.track().kind, TrackKind::Sample);
        assert!(r.track().midi_instances.is_empty(), "the lane has no MIDI");
        assert_eq!(r.app.midi_library.len(), 1, "the library keeps the clip");
        assert_eq!(
            r.track().track.effects.snapshot().len(),
            1,
            "the effect stays"
        );
        assert!(r.track().slot.handle().is_some(), "the hidden Sampler");
        assert_eq!(r.track().sample_instances.len(), 1);
        let tempo = r.app.tempo_bpm as f64;
        let expected = (0.5 * tempo / 60.0).floor() as f32;
        assert_eq!(r.track().sample_instances[0].start_beat, expected);
        assert_eq!(r.samples(), vec!["Lead dry baked 1.wav".to_string()]);
        assert_eq!(r.app.app_undo_stack.len(), 1, "one undo step");
        assert_eq!(r.app.status_message.as_deref(), Some("Baked Lead dry."));
    }

    #[test]
    fn a_wet_bake_removes_the_effects_and_keeps_the_routes_and_fader() {
        let mut r = rig("Lead wet");
        let other = r.app.add_empty_instrument_track();
        r.app.tracks[r.idx].route_targets = vec![crate::RouteEdge {
            target: RouteTarget::Track(r.app.tracks[other].id),
            gain: 0.4,
        }];
        r.app.tracks[r.idx].color_override = Some(egui::Color32::RED);
        r.app.selection = Selection::Master;
        r.bake(TapPoint::Wet);
        let track = r.track();
        assert_eq!(track.kind, TrackKind::Sample);
        assert!(track.track.effects.snapshot().is_empty());
        assert_eq!(track.id, r.id);
        assert_eq!(track.name, "Lead wet");
        assert_eq!(track.color_override, Some(egui::Color32::RED));
        assert_eq!(track.track.output_gain(), 80.0);
        assert_eq!(track.track.pan(), 30.0);
        assert_eq!(track.route_targets.len(), 1);
        assert_eq!(track.route_targets[0].gain, 0.4);
        assert_eq!(r.app.tracks.iter().position(|t| t.id == r.id), Some(r.idx));
    }

    /// Makes track `idx` a Sample-like track of `kind` that has one old
    /// sample clip on its lane.
    fn with_old_clip(r: &mut Rig, kind: TrackKind) -> u64 {
        r.app.tracks[r.idx].kind = kind;
        r.app.tracks[r.idx].midi_instances.clear();
        let old = r.dir.join("old.wav");
        std::fs::write(&old, b"").unwrap();
        let sample_id = r.app.next_sample_clip_id;
        r.app.next_sample_clip_id += 1;
        r.app.sample_library.push(crate::SampleLibraryClip {
            id: sample_id,
            name: "old".to_string(),
            path: old,
            natural_length_secs: 1.0,
            overview: None,
            color_override: None,
        });
        r.app.place_sample_instance(r.idx, sample_id, 0.0);
        sample_id
    }

    #[test]
    fn a_wet_bake_on_a_sample_track_takes_its_old_clips_off_the_lane_so_nothing_plays_twice() {
        let mut r = rig("Samples wet");
        let old = with_old_clip(&mut r, TrackKind::Sample);
        r.bake(TapPoint::Wet);
        let track = r.track();
        assert_eq!(track.kind, TrackKind::Sample);
        assert_eq!(track.sample_instances.len(), 1, "only the baked clip plays");
        assert_ne!(track.sample_instances[0].sample_id, old);
        assert!(
            r.app.sample_library.iter().any(|c| c.id == old),
            "the library keeps it"
        );
        assert!(track.track.effects.snapshot().is_empty());
        r.app.undo();
        assert_eq!(r.track().sample_instances.len(), 1);
        assert_eq!(r.track().sample_instances[0].sample_id, old);
    }

    #[test]
    fn a_wet_bake_on_a_recording_track_keeps_its_kind() {
        let mut r = rig("Take wet");
        with_old_clip(&mut r, TrackKind::Recording);
        r.bake(TapPoint::Wet);
        assert_eq!(r.track().kind, TrackKind::Recording);
        assert_eq!(r.track().sample_instances.len(), 1);
        assert!(r.track().track.effects.snapshot().is_empty());
    }

    /// A real Triadic Synth playing one note through a real Gate, on the fake
    /// backend, with the Gate turned to a recognisable value.
    fn real_plugin_rig(name: &str) -> (Rig, u64) {
        let mut r = rig(name);
        let idx = r.app.add_track(InstrumentKind::TriadicSynth);
        r.app.tracks[idx].name = name.to_string();
        r.app.tracks.remove(r.idx);
        r.idx = 0;
        let id = r.app.tracks[0].id;
        r.id = id;
        let gate = crate::clap_host::plugins_in_file(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugins/slimphonic_gate/gate.clap"),
        )
        .expect("the bundled Gate scans")
        .remove(0);
        let chain = r.app.tracks[0].track.clone();
        r.app.add_effect_to_chain(
            &chain.effects,
            &crate::AnyPluginInfo::from_arc(Arc::new(gate)),
        );
        let slot = chain.effects.snapshot()[0].clone();
        // Open for the synth's note, and a value to recognise.
        slot.controls[0].value.set(-70.0);
        let synth = r.app.tracks[0].slot.handle().expect("the synth").clone();
        let knob = &synth.controls[0];
        knob.value.set(knob.min() + (knob.max() - knob.min()) * 0.3);
        let clip = r.app.add_midi_clip_at(0, 0.0);
        let clip = r
            .app
            .midi_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap();
        clip.discard_if_closed_empty = false;
        clip.notes.push(crate::midi_clip::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 3.0,
            velocity: 110,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
        r.app.selection = Selection::Master;
        r.app.app_undo_stack.clear();
        (r, slot.id)
    }

    /// The synth's parameter values.
    fn instrument_params(r: &Rig) -> Vec<f32> {
        let handle = r.track().slot.handle().expect("the synth");
        handle.controls.iter().map(|c| c.value.get()).collect()
    }

    #[test]
    fn undo_restores_kind_instrument_chain_and_clips_with_plugin_state_exactly() {
        crate::settings::with_temp_config_home(|| {
            let (mut r, gate_id) = real_plugin_rig("Real lead");
            let synth_before = instrument_params(&r);
            let gate_before = r.track().track.effects.snapshot()[0]
                .save_state(None)
                .expect("the Gate saves a state")
                .encode();
            r.bake(TapPoint::Wet);
            assert_eq!(
                r.track().kind,
                TrackKind::Sample,
                "{:?}",
                r.app.status_message
            );
            let file = only_file(&r);
            let stamp = std::fs::metadata(&file).unwrap().modified().unwrap();

            r.app.undo();
            assert_eq!(r.track().kind, TrackKind::Instrument);
            assert_eq!(r.track().midi_instances.len(), 1);
            assert!(r.track().sample_instances.is_empty());
            assert!(r.app.sample_library.is_empty());
            let slots = r.track().track.effects.snapshot();
            assert_eq!(slots.len(), 1);
            assert_eq!(slots[0].id, gate_id, "the same slot id");
            assert_eq!(slots[0].controls[0].value.get(), -70.0);
            assert_eq!(slots[0].save_state(None).unwrap().encode(), gate_before);
            assert_eq!(instrument_params(&r), synth_before);

            r.app.redo();
            assert!(!r.app.freeze.is_running(), "redo renders nothing");
            assert_eq!(r.track().kind, TrackKind::Sample);
            assert!(r.track().track.effects.snapshot().is_empty());
            assert_eq!(r.track().sample_instances.len(), 1);
            assert_eq!(only_file(&r), file, "the same file");
            assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), stamp);
        });
    }

    /// `restore_snapshot` has no missing-plugin slot: a plugin that cannot
    /// load again is dropped with a Status-bar line, and the rest comes back.
    #[test]
    fn a_plugin_that_fails_to_load_on_undo_leaves_the_rest_restored() {
        crate::settings::with_temp_config_home(|| {
            let (mut r, gate_id) = real_plugin_rig("Real lead broken");
            let broken = unloadable_slot();
            r.track().track.effects.edit(|slots| slots.push(broken));
            r.bake(TapPoint::Wet);
            assert_eq!(r.track().kind, TrackKind::Sample);
            r.app.undo();
            assert_eq!(r.track().kind, TrackKind::Instrument);
            assert_eq!(r.track().midi_instances.len(), 1);
            assert!(r.track().slot.handle().is_some(), "the synth is back");
            let ids: Vec<u64> = r
                .track()
                .track
                .effects
                .snapshot()
                .iter()
                .map(|s| s.id)
                .collect();
            assert_eq!(
                ids,
                vec![gate_id],
                "the loadable plugin is back, the other is gone"
            );
        });
    }

    #[test]
    fn the_baked_track_plays_what_the_unbaked_one_did() {
        let mut r = rig("Same sound");
        r.app.begin_freeze(&[r.id], TapPoint::Wet);
        finish(&mut r.app);
        let before = samples_of(&r.app.frozen_path(r.id, 1));
        assert!(before.iter().any(|s| *s != 0.0));
        r.app.unfreeze_tracks(&[r.id]);
        r.bake(TapPoint::Wet);
        // The Sampler loads the clip at the playhead on the next frame.
        r.app.publish_sample_notes();
        r.app.begin_freeze(&[r.id], TapPoint::Wet);
        assert!(r.app.freeze.is_running(), "{:?}", r.app.status_message);
        finish(&mut r.app);
        let after = samples_of(&r.app.frozen_path(r.id, 2));
        let baked = samples_of(&only_file(&r));
        assert_eq!(
            before, baked,
            "the file is what the track played, bit for bit"
        );
        assert_eq!(after.len(), baked.len());
        // The Sampler fades a note in over its first 48 frames (a click
        // guard); after that it plays the file bit for bit at unity gain.
        const FADE: usize = 64 * 2;
        assert!(
            after[..FADE]
                .iter()
                .zip(&baked[..FADE])
                .all(|(a, b)| a.abs() <= b.abs()),
            "the fade only lowers the start"
        );
        assert_eq!(after[FADE..], baked[FADE..]);
    }

    type Scenario = (&'static str, Box<dyn Fn(&mut Rig)>, TapPoint);

    /// Sets up one casualty of each kind on a rig whose track is `r.id`.
    fn casualty_scenarios() -> Vec<Scenario> {
        let on_a_second_track = |r: &mut Rig| {
            let other = r.app.add_empty_instrument_track();
            r.app.selection = Selection::Master;
            other
        };
        vec![
            (
                "midi route",
                Box::new(move |r: &mut Rig| {
                    let other = on_a_second_track(r);
                    let slot = unloadable_slot();
                    slot.set_midi_source(Some(r.id));
                    r.app.tracks[other].track.effects.edit(|s| s.push(slot));
                }),
                TapPoint::Dry,
            ),
            (
                "device claims",
                Box::new(|r: &mut Rig| {
                    r.app.tracks[r.idx].midi_claims = vec![crate::midi::routing::MidiClaim {
                        device: DeviceId::new("test:device"),
                    }];
                }),
                TapPoint::Dry,
            ),
            (
                "keyboard focus",
                Box::new(|r: &mut Rig| r.app.selection = Selection::single(r.id)),
                TapPoint::Dry,
            ),
            (
                "group fan-out",
                Box::new(|r: &mut Rig| {
                    let group = r.app.add_empty_instrument_track();
                    r.app.tracks[group].kind = TrackKind::Group;
                    let gid = r.app.tracks[group].id;
                    r.app.tracks[group].midi_instances.push(MidiClipInstance {
                        id: 99,
                        midi_id: r.app.midi_library[0].id,
                        placement: crate::clip_placement::Placement {
                            start_beat: 0.0,
                            trim_start: 0.0,
                            length: crate::clip_placement::PlacementLength::FollowsClip,
                        },
                    });
                    r.app.tracks[r.idx].parent_id = Some(gid);
                    r.app.selection = Selection::Master;
                }),
                TapPoint::Dry,
            ),
            (
                "controller link",
                Box::new(|r: &mut Rig| {
                    r.app.links.push(crate::midi_links::ControllerLink {
                        device: DeviceId::new("test:device"),
                        channel: 0,
                        cc: 1,
                        target: ParameterId::PluginParam(ParameterOwner::Instrument(r.id), 0),
                        mode: crate::midi_links::LinkMode::Absolute,
                        mode_overridden: false,
                        redetect_after_ns: None,
                        active: true,
                    });
                }),
                TapPoint::Dry,
            ),
            (
                "automation targets",
                Box::new(|r: &mut Rig| {
                    let auto = r.app.add_automation_track();
                    r.app.tracks[auto].automation_targets = vec![
                        ParameterId::PluginParam(ParameterOwner::Instrument(r.id), 0),
                        ParameterId::PluginParam(ParameterOwner::TrackStrip(r.id), 0),
                    ];
                    r.app.selection = Selection::Master;
                }),
                TapPoint::Dry,
            ),
            (
                "linked automation track left empty",
                Box::new(|r: &mut Rig| {
                    let auto = r.app.add_automation_track();
                    r.app.tracks[auto].linked_to = Some(r.id);
                    r.app.tracks[auto].automation_targets = vec![ParameterId::PluginParam(
                        ParameterOwner::Instrument(r.id),
                        0,
                    )];
                    r.app.selection = Selection::Master;
                }),
                TapPoint::Dry,
            ),
            (
                "effect target on a wet bake",
                Box::new(|r: &mut Rig| {
                    let slot_id = r.track().track.effects.snapshot()[0].id;
                    let auto = r.app.add_automation_track();
                    r.app.tracks[auto].automation_targets = vec![ParameterId::PluginParam(
                        ParameterOwner::TrackEffect(r.id, slot_id),
                        0,
                    )];
                    r.app.selection = Selection::Master;
                }),
                TapPoint::Wet,
            ),
        ]
    }

    #[test]
    fn a_bake_with_a_casualty_is_refused_and_changes_nothing() {
        for (what, build, tap) in casualty_scenarios() {
            let mut r = rig(&format!("Casualty {what}"));
            build(&mut r);
            r.app.app_undo_stack.clear();
            let casualties = r.app.bake_casualties(r.id, tap);
            assert!(!casualties.is_empty(), "{what}: no casualty found");
            let lines: Vec<String> = casualties.iter().map(|c| c.line(&r.app)).collect();
            assert!(lines.iter().all(|l| !l.is_empty()), "{what}");
            let kind = r.track().kind;
            let effects = r.track().track.effects.snapshot().len();
            r.app.begin_bake(&[r.id], tap);
            assert!(!r.app.freeze.is_running(), "{what}: it rendered");
            let message = r.app.status_message.clone().unwrap_or_default();
            assert!(
                message.starts_with(&format!("Can't bake Casualty {what} yet: {}", lines[0])),
                "{what}: {message}"
            );
            if lines.len() > 1 {
                assert!(message.ends_with(&format!("(and {} more)", lines.len() - 1)));
            }
            assert_eq!(r.track().kind, kind);
            assert_eq!(r.track().track.effects.snapshot().len(), effects);
            assert!(r.app.app_undo_stack.is_empty(), "{what}");
            assert!(r.samples().is_empty(), "{what}");
        }
    }

    #[test]
    fn each_casualty_reads_in_plain_words() {
        let mut r = rig("Lead");
        let other = r.app.add_empty_instrument_track();
        r.app.tracks[other].name = "Vocoder host".to_string();
        let host = r.app.tracks[other].id;
        let line = BakeCasualty::MidiRoute {
            track: Some(host),
            slot_name: "Vocoder".to_string(),
        }
        .line(&r.app);
        assert_eq!(line, "Vocoder on Vocoder host loses its MIDI input");
        assert_eq!(
            BakeCasualty::AutomationTrackEmptied {
                track: host,
                count: 3
            }
            .line(&r.app),
            "Vocoder host loses 3 targets and is removed"
        );
        r.app.selection = Selection::Master;
    }

    #[test]
    fn baking_several_tracks_says_one_at_a_time() {
        let mut r = rig("Many");
        let other = r.app.add_empty_instrument_track();
        let other = r.app.tracks[other].id;
        r.app.apply_freeze_action(
            &[r.id, other],
            crate::app_freeze::FreezeAction::BakeWithEffects,
        );
        assert!(!r.app.freeze.is_running());
        assert_eq!(
            r.app.status_message.as_deref(),
            Some("Bake one track at a time.")
        );
    }

    #[test]
    fn a_frozen_track_bakes_from_its_plugins_and_ends_unfrozen() {
        let mut r = rig("Frozen lead");
        r.app.begin_freeze(&[r.id], TapPoint::Wet);
        finish(&mut r.app);
        assert!(r.track().is_frozen());
        r.app.app_undo_stack.clear();
        r.bake(TapPoint::Wet);
        assert!(!r.track().is_frozen(), "{:?}", r.app.status_message);
        assert_eq!(r.track().kind, TrackKind::Sample);
        assert!(
            peak(&only_file(&r)) > 0.0,
            "baked from the plugins, not silence"
        );
        r.app.undo();
        assert!(r.track().is_frozen(), "undo brings the freeze back");
        assert_eq!(r.track().kind, TrackKind::Instrument);
    }

    fn peak(path: &Path) -> f32 {
        samples_of(path).iter().fold(0.0, |m, s| m.max(s.abs()))
    }

    #[test]
    fn a_silent_track_bakes_nothing() {
        let mut r = rig("Silent");
        r.app.tracks[r.idx].track.set_instrument(None);
        r.bake(TapPoint::Wet);
        assert_eq!(
            r.app.status_message.as_deref(),
            Some("Nothing to bake: Silent is silent.")
        );
        assert_eq!(r.track().kind, TrackKind::Instrument);
        assert_eq!(r.track().track.effects.snapshot().len(), 1);
        assert!(r.app.app_undo_stack.is_empty());
        assert!(r.samples().is_empty());
        assert!(r.app.sample_library.is_empty());
    }

    #[test]
    fn a_track_name_with_a_slash_bakes_to_a_safe_file_name() {
        let mut r = rig("AC/DC");
        r.bake(TapPoint::Dry);
        assert_eq!(r.samples(), vec!["AC_DC baked 1.wav".to_string()]);
        assert_eq!(baked_file_name("..", 2), "track baked 2.wav");
        assert_eq!(baked_file_name("a\\b", 1), "a_b baked 1.wav");
    }

    #[test]
    fn a_second_bake_takes_the_next_free_number() {
        crate::settings::with_temp_config_home(|| {
            let (mut r, _) = real_plugin_rig("Twice");
            r.bake(TapPoint::Dry);
            r.app.undo();
            r.bake(TapPoint::Dry);
            assert_eq!(
                r.samples(),
                vec![
                    "Twice baked 1.wav".to_string(),
                    "Twice baked 2.wav".to_string()
                ]
            );
        });
    }
}
