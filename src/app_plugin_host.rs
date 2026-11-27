//! Per-frame host services for hosted plugins beyond their parameters
//! (`app_tracks::poll_plugin_params`): what a plugin asked the main thread
//! for (`service_plugin_callbacks`: `on_main_thread`, ready run-loop fds),
//! what a sandboxed plugin's child lost or whether it died, the `clap.log`
//! drain, and telling each plugin which track it is on.

use std::collections::HashMap;

use crate::audio::DropoutCounters;
use crate::clap_host::AutomationIndication;
use crate::effects::EffectControl;
use crate::parameters::{ParameterId, ParameterOwner};
use crate::plugin_gui::{ChildNews, PluginTrackInfo, RestartReport, TrackRole};
use crate::plugin_readouts::ATTENTION_RESTART;
use crate::{name_color, plugin_log, InstrumentSlot, SlimphonicApp, Track, TrackKind};
use clap_abi::{
    CLAP_PARAM_INDICATION_AUTOMATION_OVERRIDING, CLAP_PARAM_INDICATION_AUTOMATION_PLAYING,
    CLAP_PARAM_INDICATION_AUTOMATION_PRESENT,
};
use eframe::egui;
use std::sync::atomic::{AtomicU64, Ordering};

/// The longest a plugin's `request_callback` or `latency_changed` waits
/// for the GUI to service it while idle (playback repaints every frame).
/// Those callbacks come from `process()` on the audio thread, where
/// `egui::Context::request_repaint` would take a lock and allocate, so they
/// only set an attention bit and the GUI polls at this cadence while any
/// plugin is loaded. A ready fd needs no poll: the fd waker repaints.
pub(crate) const PLUGIN_SERVICE_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(100);

/// Every automated parameter and the color of the first Automation track
/// (in track order) targeting it: that track's own color or `None`.
type AutomatedParams = HashMap<ParameterId, Option<egui::Color32>>;

/// One effect slot's share of `service_plugin_callbacks`; a restart's
/// report is pushed onto `restarts` with the slot's name, and the status line
/// for a sandboxed plugin that died onto `failures`.
fn service_slot(
    slot: &crate::effects::EffectSlot,
    heartbeat: Option<&AtomicU64>,
    dropouts: Option<&DropoutCounters>,
    restarts: &mut Vec<(String, RestartReport, bool)>,
    failures: &mut Vec<String>,
) {
    let news = slot.with_native_gui_mut(|gui| gui.take_child_news());
    let fallback = "it now plays dry. Restart it from its slot";
    count_child_news(news, &slot.display_name, fallback, dropouts, failures);
    report_bad_audio(&slot.audio_guard, &slot.display_name, failures);
    slot.with_native_gui_mut(|gui| gui.raise_owed_restart());
    let bits = slot.readouts.take_attention();
    if bits & !ATTENTION_RESTART != 0 {
        slot.with_native_gui_mut(|gui| gui.service_attention(bits & !ATTENTION_RESTART));
    }
    if bits & ATTENTION_RESTART != 0 {
        if let Some(report) = slot.service_restart(heartbeat) {
            restarts.push((slot.display_name.clone(), report, true));
        }
    }
}

/// A sandboxed plugin's news (`NativeGui::take_child_news`): what its child lost goes into the
/// dropout counters, and its failure, once, onto `failures` as "<name> crashed; <fallback>.",
/// the fallback saying how it sounds now and where Restart is.
fn count_child_news(
    news: Option<ChildNews>,
    name: &str,
    fallback: &str,
    dropouts: Option<&DropoutCounters>,
    failures: &mut Vec<String>,
) {
    let news = news.unwrap_or_default();
    if let Some(dropouts) = dropouts {
        let add = |counter: &AtomicU64, n| counter.fetch_add(n, Ordering::Relaxed);
        add(&dropouts.sandbox_late_frames, news.late_frames);
        add(&dropouts.sandbox_skipped_calls, news.skipped_calls);
    }
    if let Some(failure) = news.failed {
        failures.push(format!("{name} {}; {fallback}.", failure.describe()));
    }
}

/// A plugin whose output was invalid (a NaN, an infinity, an absurd level): the audio thread
/// silenced it (`AudioGuard`); said once per episode, never once per block.
fn report_bad_audio(
    guard: &crate::plugin_readouts::AudioGuard,
    name: &str,
    failures: &mut Vec<String>,
) {
    if guard.take_report() {
        failures.push(format!("{name} produced invalid audio; it was silenced."));
    }
}

/// The status line for a restart that didn't simply work, `None` when it
/// did. `effect`: the plugin is an effect (passes dry) rather than an
/// instrument (silent).
fn restart_status(name: &str, report: RestartReport, effect: bool) -> Option<String> {
    match report {
        RestartReport::Restarted { .. } | RestartReport::Reloaded { .. } => None,
        RestartReport::Refused { .. } => Some(format!(
            "{name} refused to restart and is {} until reloaded.",
            if effect { "bypassed" } else { "silent" }
        )),
        RestartReport::GaveUp => Some(format!("{name} keeps asking to restart; ignored.")),
    }
}

/// The shortest gap between two "restarted" status lines: several plugins
/// restarting at once, or one stepping through presets, read as one line
/// instead of a flicker. A problem (`restart_status`) is always shown.
pub(crate) const RESTART_NOTICE_SECS: f64 = 2.0;

/// The shortest gap between two status notices from plugin log messages: a spamming plugin
/// updates the line once a second, a worse message still goes through at once.
const PLUGIN_LOG_SECS: f64 = 1.0;

/// The status line for plugins that restarted fine this frame (`names`,
/// in order, each with its verb: "restarted", or "reloaded" for a VST3
/// `kReloadComponent`), `None` for none.
fn restarted_status(names: &[(String, &str)]) -> Option<String> {
    match names {
        [] => None,
        [(name, verb)] => Some(format!("{name} {verb}.")),
        [(name, _), rest @ ..] => Some(format!(
            "{name} and {} other plugin{} restarted.",
            rest.len(),
            if rest.len() == 1 { "" } else { "s" }
        )),
    }
}

/// The indications for one plugin (`owner`, with `controls` by index):
/// PRESENT while stopped, PLAYING while the transport plays, OVERRIDING
/// while the user holds the parameter this pass
/// (`EffectControl::is_automation_overridden`).
fn wanted_indications(
    automated: &AutomatedParams,
    owner: ParameterOwner,
    controls: &[EffectControl],
    playing: bool,
) -> Vec<(usize, AutomationIndication)> {
    automated
        .iter()
        .filter_map(|(ParameterId::PluginParam(o, index), color)| {
            let control = controls.get(*index).filter(|_| *o == owner)?;
            let state = if !playing {
                CLAP_PARAM_INDICATION_AUTOMATION_PRESENT
            } else if control.is_automation_overridden() {
                CLAP_PARAM_INDICATION_AUTOMATION_OVERRIDING
            } else {
                CLAP_PARAM_INDICATION_AUTOMATION_PLAYING
            };
            Some((
                *index,
                AutomationIndication {
                    state,
                    color: *color,
                },
            ))
        })
        .collect()
}

/// The name every plugin on Master's chain is told.
const MASTER_TRACK_NAME: &str = "Master";

impl SlimphonicApp {
    /// Whether any track or the Master chain hosts a plugin (lock-free).
    pub(crate) fn hosts_any_plugin(&self) -> bool {
        self.tracks
            .iter()
            .any(|t| !matches!(t.slot, InstrumentSlot::Empty) || !t.track.effect_slots().is_empty())
            || self
                .audio
                .as_ref()
                .is_some_and(|audio| !audio.master_effects.snapshot().is_empty())
    }

    /// Once per frame: what each hosted plugin asked the main thread for,
    /// read lock-free from its `PluginReadouts::attention` bits (CLAP's
    /// `request_callback`, a ready run-loop fd from the fd waker) and
    /// served through its main-thread half (`NativeGui::service_attention`),
    /// never its audio lock. An instance with nothing owed costs one
    /// atomic swap. A restart (`ATTENTION_RESTART`) runs right away, also
    /// while playing: that one plugin is silent (or dry) for the few
    /// blocks of its cycle (`clap_host::restart`), counted in the dropout
    /// counters' `plugin_restarts`. The status bar says "<plugin>
    /// restarted." (at most once per `RESTART_NOTICE_SECS`), and always
    /// says when one was refused or is asking in a loop. A sandboxed plugin's
    /// losses go into the dropout counters, and its death into the status bar.
    pub(crate) fn service_plugin_callbacks(&mut self) {
        let heartbeat = self
            .audio
            .as_ref()
            .filter(|audio| audio.has_stream())
            .map(|audio| audio.heartbeat_counter());
        let dropouts = self.audio.as_ref().map(|audio| audio.dropouts());
        let mut restarts = Vec::new();
        let mut failures = Vec::new();
        for track in &self.tracks {
            let name = match track.slot.handle() {
                Some(handle) => handle.display_name.as_str(),
                None => track.name.as_str(),
            };
            let news = track.track.with_native_gui_mut(|gui| gui.take_child_news());
            let fallback = "it is now silent. Restart it from its editor window";
            count_child_news(news, name, fallback, dropouts, &mut failures);
            report_bad_audio(&track.track.audio_guard, name, &mut failures);
            track
                .track
                .with_native_gui_mut(|gui| gui.raise_owed_restart());
            let bits = track.track.instrument_readouts().take_attention();
            if bits & !ATTENTION_RESTART != 0 {
                track
                    .track
                    .with_native_gui_mut(|gui| gui.service_attention(bits & !ATTENTION_RESTART));
            }
            if bits & ATTENTION_RESTART != 0 {
                if let Some(report) = track.track.service_instrument_restart(heartbeat) {
                    restarts.push((name.to_string(), report, false));
                }
            }
            for slot in track.track.effect_slots() {
                service_slot(&slot, heartbeat, dropouts, &mut restarts, &mut failures);
            }
        }
        if let Some(audio) = &self.audio {
            for slot in audio.master_effects.snapshot() {
                service_slot(&slot, heartbeat, dropouts, &mut restarts, &mut failures);
            }
        }
        if let Some(failure) = failures.pop() {
            self.status.warn(failure);
        }
        if restarts.is_empty() {
            return;
        }
        let mut restarted = Vec::new();
        let mut problem = None;
        for (name, report, effect) in restarts {
            if report != RestartReport::GaveUp {
                if let Some(audio) = &self.audio {
                    audio
                        .dropouts()
                        .plugin_restarts
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
            let verb = match report {
                RestartReport::Reloaded { .. } => "reloaded",
                _ => "restarted",
            };
            match restart_status(&name, report, effect) {
                Some(status) => problem = Some(status),
                None => restarted.push((name, verb)),
            }
        }
        match (problem, restarted_status(&restarted)) {
            (Some(problem), _) => self.status.warn(problem),
            (None, Some(restarted)) => self.status.post_limited(
                "plugin restarted",
                RESTART_NOTICE_SECS,
                crate::app_state::Severity::Warn,
                restarted,
            ),
            (None, None) => {}
        }
    }

    /// Once per frame, before drawing: every effect slot's mini curve
    /// (`clap.mini-curve-display`) that no strip drew in the previous pass
    /// is no longer observed (a slot scrolled away, another track's chain
    /// shown, the pane gone); `pass` is this frame's
    /// `egui::Context::cumulative_pass_nr`.
    pub(crate) fn retire_unseen_mini_curves(&self, pass: u64) {
        let retire = |slot: &crate::effects::EffectSlot| {
            slot.with_clap_main_thread(|main| main.retire_unseen_mini_curve(pass));
        };
        for track in &self.tracks {
            for slot in track.track.effect_slots() {
                retire(&slot);
            }
        }
        if let Some(audio) = &self.audio {
            for slot in audio.master_effects.snapshot() {
                retire(&slot);
            }
        }
    }

    /// Stores each track's parent's resolved colour, once per frame.
    pub(crate) fn refresh_inherited_colors(&mut self) {
        let (pick, name) = (
            |t: &Track| t.color_override,
            |t: &Track| {
                t.has_own_color()
                    .then(|| name_color::color_for_name(&t.name))
            },
        );
        let resolved: Vec<_> = self
            .tracks
            .iter()
            .map(|t| crate::track_hierarchy::resolved_color(&self.tracks, t.id, &pick, &name))
            .collect();
        let inherited: Vec<_> = self
            .tracks
            .iter()
            .map(|t| {
                let parent = t.parent_id.or(t.linked_to)?;
                let idx = self.tracks.iter().position(|p| p.id == parent)?;
                resolved[idx]
            })
            .collect();
        for (t, color) in self.tracks.iter_mut().zip(inherited) {
            t.inherited_color = color;
        }
    }

    /// Tells every hosted plugin (instrument and effect slots, Master's
    /// chain too) the name, color and kind of its track. Each plugin's
    /// main-thread half notifies it only on a change, so a rename, a
    /// recolor, a newly loaded plugin or a moved effect reaches the plugin
    /// within a frame; an unchanged frame costs one comparison per plugin.
    pub(crate) fn sync_plugin_track_info(&self) {
        for track in &self.tracks {
            let info = PluginTrackInfo {
                name: &track.name,
                // The colour `refresh_inherited_colors` resolved this frame.
                color: track.display_color(),
                role: if track.kind.is_bus_like() {
                    TrackRole::Bus
                } else {
                    TrackRole::Track
                },
            };
            track
                .track
                .with_native_gui_mut(|gui| gui.set_track_info(&info));
            for slot in track.track.effect_slots() {
                slot.with_native_gui_mut(|gui| gui.set_track_info(&info));
            }
        }
        if let Some(audio) = &self.audio {
            let info = PluginTrackInfo {
                name: MASTER_TRACK_NAME,
                color: None,
                role: TrackRole::Master,
            };
            for slot in audio.master_effects.snapshot() {
                slot.with_native_gui_mut(|gui| gui.set_track_info(&info));
            }
        }
    }

    /// Every plugin parameter an Automation track targets; see
    /// `AutomatedParams`.
    fn automated_params(&self) -> AutomatedParams {
        let mut automated = AutomatedParams::new();
        for track in self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Automation)
        {
            for target in &track.automation_targets {
                automated.entry(*target).or_insert(track.display_color());
            }
        }
        automated
    }

    /// Marks, in each hosted CLAP plugin's own GUI (`clap.param-
    /// indication`), which of its parameters an Automation track drives
    /// and whether that automation is playing or overridden by the user;
    /// a parameter no longer targeted is cleared. Each plugin's main-
    /// thread half sends only changes, so the first frame after a load
    /// sends everything and a steady frame sends nothing. After
    /// `self.playing` is refreshed, once per frame.
    pub(crate) fn sync_automation_indications(&self) {
        let automated = self.automated_params();
        let sync = |owner, controls: &[EffectControl]| {
            wanted_indications(&automated, owner, controls, self.playing)
        };
        for track in &self.tracks {
            if let InstrumentSlot::Plugin(handle) = &track.slot {
                let wanted = sync(ParameterOwner::Instrument(track.id), &handle.controls);
                track
                    .track
                    .with_clap_main_thread(|main| main.sync_automation_indications(&wanted));
            }
            for slot in track.track.effect_slots() {
                let wanted = sync(
                    ParameterOwner::TrackEffect(track.id, slot.id),
                    &slot.controls,
                );
                slot.with_clap_main_thread(|main| main.sync_automation_indications(&wanted));
            }
        }
        if let Some(audio) = &self.audio {
            for slot in audio.master_effects.snapshot() {
                let wanted = sync(ParameterOwner::MasterEffect(slot.id), &slot.controls);
                slot.with_clap_main_thread(|main| main.sync_automation_indications(&wanted));
            }
        }
    }

    /// Empties the process-wide `clap.log` queue: INFO and worse to stderr
    /// (DEBUG too with `SLIMPHONIC_PLUGIN_DEBUG=1`; consecutive repeats
    /// collapsed), WARNING and worse to the status bar through
    /// the Status line's rule, at most once a second. Once per frame.
    pub(crate) fn drain_plugin_log(&mut self) {
        let dropped = plugin_log::GLOBAL_LOG.take_dropped();
        if dropped > 0 {
            eprintln!("[plugin log] {dropped} message(s) dropped: the queue was full");
        }
        if let Some(warning) = crate::audio::take_latency_clamp_warning() {
            self.status.warn(warning);
        }
        while let Some(message) = plugin_log::GLOBAL_LOG.pop() {
            let shown = plugin_log::shows_on_stderr(message.severity, plugin_log::plugin_debug());
            if let Some(line) = shown
                .then(|| self.plugin_log.stderr_line(&message))
                .flatten()
            {
                eprintln!("{line}");
            }
            plugin_log::remember_error(&message);
            if let Some((severity, text)) = plugin_log::status_notice(&message) {
                self.status
                    .post_limited("plugin log", PLUGIN_LOG_SECS, severity, text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{clap_host, effects, AnyPluginInfo, InstrumentKind};
    use std::sync::Arc;

    #[test]
    fn the_status_line_reports_it_once_per_episode() {
        let guard = crate::plugin_readouts::AudioGuard::default();
        let bad_blocks = AtomicU64::new(0);
        let mut failures = Vec::new();
        for _ in 0..5 {
            guard.screen(&mut [f32::NAN, 1.0], 2, &bad_blocks);
            report_bad_audio(&guard, "Echo", &mut failures);
        }
        assert_eq!(bad_blocks.load(Ordering::Relaxed), 5);
        assert_eq!(failures, ["Echo produced invalid audio; it was silenced."]);
        // A clean run long enough ends the episode; the next bad block is a new report.
        let frames = crate::plugin_readouts::CLEAN_RUN_FRAMES as usize;
        guard.screen(&mut vec![0.5; frames * 2], 2, &bad_blocks);
        guard.screen(&mut [0.5, 1.0], 2, &bad_blocks);
        guard.screen(&mut [f32::INFINITY, 0.0], 2, &bad_blocks);
        report_bad_audio(&guard, "Echo", &mut failures);
        assert_eq!(failures.len(), 2);
    }

    /// A synth parameter an Automation track targets is PRESENT while
    /// stopped, PLAYING while playing, OVERRIDING once the user takes it
    /// over, in the first targeting track's color; untargeted, it's gone.
    #[test]
    fn automated_plugin_params_get_the_matching_indication() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let synth_id = app.tracks[synth].id;
        let InstrumentSlot::Plugin(handle) = &app.tracks[synth].slot else {
            panic!("the synth is a CLAP instrument");
        };
        let controls = handle.controls.clone();
        let owner = ParameterOwner::Instrument(synth_id);
        let target = ParameterId::PluginParam(owner, 3);
        let first = app.add_automation_track();
        let second = app.add_automation_track();
        let blue = egui::Color32::from_rgb(0, 0, 255);
        app.set_track_color(first, Some(blue));
        app.set_track_color(second, Some(egui::Color32::RED));
        app.tracks[first].automation_targets.push(target);
        app.tracks[second].automation_targets.push(target);
        let wanted = |app: &SlimphonicApp, playing| {
            wanted_indications(&app.automated_params(), owner, &controls, playing)
        };

        let at = |state| {
            vec![(
                3,
                AutomationIndication {
                    state,
                    color: Some(blue),
                },
            )]
        };
        assert_eq!(
            wanted(&app, false),
            at(CLAP_PARAM_INDICATION_AUTOMATION_PRESENT)
        );
        assert_eq!(
            wanted(&app, true),
            at(CLAP_PARAM_INDICATION_AUTOMATION_PLAYING)
        );
        controls[3].latch_automation_override();
        assert_eq!(
            wanted(&app, true),
            at(CLAP_PARAM_INDICATION_AUTOMATION_OVERRIDING)
        );
        assert_eq!(
            wanted_indications(
                &app.automated_params(),
                ParameterOwner::Instrument(synth_id + 1000),
                &controls,
                true
            ),
            vec![],
            "another plugin's params are not marked"
        );

        app.tracks[first].automation_targets.clear();
        assert_eq!(
            wanted(&app, false)[0].1.color,
            Some(egui::Color32::RED),
            "the next targeting track's color"
        );
        app.tracks[second].automation_targets.clear();
        assert_eq!(wanted(&app, false), vec![]);
        // The per-frame pass runs clean with or without targets.
        app.sync_automation_indications();
    }

    /// A second of idle frames on a 240 Hz display, with a synth loaded:
    /// the per-frame host services tell the plugin nothing new and read
    /// its parameters only on the round-robin clock, never once per frame.
    #[test]
    fn idle_frames_ask_a_plugin_only_for_its_round_robin_share() {
        use crate::app_tracks::{PARAM_POLL_BUDGET_IDLE, PARAM_POLL_ROUND_ROBIN_INTERVAL_SECS};
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        app.tracks[idx]
            .track
            .instrument_readouts()
            .take_params_dirty();
        let frame = |app: &mut SlimphonicApp| {
            app.refresh_latency_caches();
            app.service_plugin_callbacks();
            app.poll_plugin_params();
            app.sync_plugin_track_info();
            app.sync_automation_indications();
        };
        app.ui_time = 1.0;
        // The first frame tells the new plugin its track.
        frame(&mut app);
        let (reads_before, infos_before) = clap_host::plugin_calls::counts();
        for _ in 0..240 {
            app.ui_time += 1.0 / 240.0;
            frame(&mut app);
        }
        let (reads, infos) = clap_host::plugin_calls::counts();
        assert_eq!(infos - infos_before, 0, "nothing about the track changed");
        let shares = (1.0 / PARAM_POLL_ROUND_ROBIN_INTERVAL_SECS).round() as usize;
        let reads = reads - reads_before;
        assert!(
            reads > 0 && reads <= shares * PARAM_POLL_BUDGET_IDLE,
            "{reads} param reads in 240 idle frames"
        );
    }

    /// The instrument and an effect on the same track are told its name
    /// and color after the per-frame sync, and again after a rename or a
    /// recolor.
    #[test]
    fn every_plugin_on_a_track_learns_its_name_and_color() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let handle = app.tracks[idx].track.clone();
        let gate = clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Gate");
        if let Some(gate) = gate {
            app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(gate)));
        }
        let slot: Option<Arc<effects::EffectSlot>> = handle.effects.snapshot().first().cloned();
        let seen = |app: &SlimphonicApp| {
            let instrument = app.tracks[idx]
                .track
                .with_clap_main_thread(|main| main.track_info_for_test())
                .flatten()
                .expect("the synth was told");
            if let Some(slot) = &slot {
                let effect = slot
                    .with_clap_main_thread(|main| main.track_info_for_test())
                    .flatten()
                    .expect("the effect was told");
                assert_eq!(effect, instrument, "same track, same info");
            }
            instrument
        };

        app.sync_plugin_track_info();
        let first = seen(&app);
        assert_eq!(first.name, app.tracks[idx].name);
        assert_eq!(first.color, app.tracks[idx].color());
        assert!(
            first.color.is_some(),
            "a loaded instrument track has a color"
        );
        assert_eq!(first.role, TrackRole::Track);

        app.tracks[idx].name = "Renamed".to_string();
        app.set_track_color(idx, Some(egui::Color32::from_rgb(1, 2, 3)));
        app.sync_plugin_track_info();
        let second = seen(&app);
        assert_eq!(second.name, "Renamed");
        assert_eq!(second.color, Some(egui::Color32::from_rgb(1, 2, 3)));
    }

    /// A Group member is told its Group's colour, not its own name colour,
    /// until the user gives it a pick.
    #[test]
    fn a_group_member_is_told_its_groups_colour() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let id = app.tracks[idx].id;
        let group = app.group_tracks(&[id]).expect("grouped");
        let told = |app: &SlimphonicApp| {
            app.tracks
                .iter()
                .find(|t| t.id == id)
                .and_then(|t| {
                    t.track
                        .with_clap_main_thread(|main| main.track_info_for_test())
                        .flatten()
                })
                .expect("the synth was told")
                .color
        };
        app.refresh_inherited_colors();
        app.sync_plugin_track_info();
        let group_color = app.tracks.iter().find(|t| t.id == group).unwrap().color();
        assert!(group_color.is_some());
        assert_eq!(told(&app), group_color);
        let pick = egui::Color32::from_rgb(9, 8, 7);
        let idx = app.tracks.iter().position(|t| t.id == id).unwrap();
        app.set_track_color(idx, Some(pick));
        app.sync_plugin_track_info();
        assert_eq!(told(&app), Some(pick));
    }
}
