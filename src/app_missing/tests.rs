//! The actions on a missing plugin: Retry, the rescan's automatic retry, Locate,
//! Install, Replace and Remove, each one undo step. A plugin is made missing by
//! saving a project whose libraries then sit at paths that hold nothing, and
//! present again by copying the library there.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;
use test_tmp::TestDir;

use super::{MissingAction, MissingTarget};
use crate::clap_host::test_probe_tests::probe_info;
#[cfg(target_os = "linux")]
use crate::missing_plugin::MissingPlugin;
use crate::missing_plugin::MissingReason;
use crate::parameters::{ParameterId, ParameterOwner};
use crate::plugin_format::PluginFormat;
#[cfg(target_os = "linux")]
use crate::plugin_source::PluginSource;
use crate::project::pieces::PieceName;
use crate::{AnyPluginInfo, EffectChainId, InstrumentKind, InstrumentSlot, SlimphonicApp};

fn probe() -> AnyPluginInfo {
    AnyPluginInfo::from_arc(Arc::new(probe_info()))
}

/// A reopened project whose Sampler track and two Bus effects are placeholders.
struct Rig {
    app: SlimphonicApp,
    /// Each library's real path and the empty path the project now points at.
    libs: Vec<(PathBuf, PathBuf)>,
    scratch: TestDir,
    synth: u64,
    bus: u64,
    first_effect: u64,
}

impl Rig {
    fn new(name: &str) -> Rig {
        let scratch = TestDir::new(&format!("slimphonic_mp2_{name}"));
        let saved = scratch.join("project");
        let gone = scratch.join("gone");
        std::fs::create_dir_all(&gone).unwrap();
        let mut app = SlimphonicApp::for_test();
        let synth = app.add_track(InstrumentKind::Sampler);
        let bus = app.add_track(InstrumentKind::Bus);
        let (synth_id, bus_id) = (app.tracks[synth].id, app.tracks[bus].id);
        let chain = app.tracks[bus].track.clone();
        app.add_effect_to_chain(&chain.effects, &probe());
        app.add_effect_to_chain(&chain.effects, &probe());
        let slots = chain.effects.snapshot();
        slots[0].controls[0].value.set(0.3);
        slots[1].set_bypassed(true);
        let auto = app.add_automation_track();
        for owner in [
            ParameterOwner::Instrument(synth_id),
            ParameterOwner::TrackEffect(bus_id, slots[0].id),
        ] {
            assert!(app.add_automation_target(auto, ParameterId::PluginParam(owner, 0)));
        }
        app.add_link(crate::midi_links::ControllerLink {
            device: crate::midi::DeviceId::new("pad".to_string()),
            channel: 0,
            cc: 7,
            target: ParameterId::PluginParam(ParameterOwner::TrackEffect(bus_id, slots[0].id), 0),
            mode: crate::midi_links::LinkMode::Absolute,
            mode_overridden: false,
            saved: app
                .saved_target(ParameterId::PluginParam(
                    ParameterOwner::TrackEffect(bus_id, slots[0].id),
                    0,
                ))
                .unwrap(),
            redetect_after_ns: None,
            active: true,
        });
        app.save_project_as(saved.clone()).expect("save");
        let mut libs = Vec::new();
        fn walk(v: &mut serde_json::Value, gone: &Path, libs: &mut Vec<(PathBuf, PathBuf)>) {
            match v {
                serde_json::Value::Object(map) => {
                    if let Some(serde_json::Value::String(p)) = map.get("plugin_path").cloned() {
                        let real = PathBuf::from(&p);
                        let moved = gone.join(real.file_name().unwrap());
                        map.insert("plugin_path".into(), moved.display().to_string().into());
                        if !libs.iter().any(|(r, _)| *r == real) {
                            libs.push((real, moved));
                        }
                    }
                    map.values_mut().for_each(|v| walk(v, gone, libs));
                }
                serde_json::Value::Array(items) => {
                    items.iter_mut().for_each(|v| walk(v, gone, libs))
                }
                _ => {}
            }
        }
        crate::project::edit_every_piece(&saved, |json| walk(json, &gone, &mut libs));
        let mut app = SlimphonicApp::for_test();
        // This computer has none of them, or the open would find them by id.
        app.available_plugins.clear();
        app.open_project(saved).expect("open");
        let synth = app
            .tracks
            .iter()
            .find(|t| t.slot.missing().is_some())
            .unwrap()
            .id;
        let bus = app
            .tracks
            .iter()
            .find(|t| !t.track.effects.snapshot().is_empty())
            .unwrap();
        let (bus, first_effect) = (bus.id, bus.track.effects.snapshot()[0].id);
        Rig {
            app,
            libs,
            scratch,
            synth,
            bus,
            first_effect,
        }
    }

    fn effect(&self, n: usize) -> MissingTarget {
        let id = self
            .app
            .tracks
            .iter()
            .find(|t| t.id == self.bus)
            .unwrap()
            .track
            .effects
            .snapshot()[n]
            .id;
        MissingTarget::Effect(EffectChainId::Track(self.bus), id)
    }

    fn slots(&self) -> Vec<Arc<crate::effects::EffectSlot>> {
        self.app
            .tracks
            .iter()
            .find(|t| t.id == self.bus)
            .unwrap()
            .track
            .effects
            .snapshot()
    }

    /// How many of the Automation track's targets drive a parameter now.
    fn driving(&self) -> usize {
        self.app
            .tracks
            .iter()
            .filter(|t| t.kind == crate::TrackKind::Automation)
            .map(|t| t.live_targets().count())
            .sum()
    }

    /// The libraries appear where the project points.
    fn install_libraries(&self) {
        for (real, moved) in &self.libs {
            std::fs::copy(real, moved).unwrap();
        }
    }
}

#[test]
fn retry_after_the_plugin_reappears_restores_it_with_its_state_in_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("retry");
        let target = rig.effect(0);
        let before = rig.app.missing_at(target).expect("a placeholder");
        let id = rig.slots()[0].id;
        assert!(
            !rig.app.retry_missing(target),
            "still absent: nothing changes"
        );
        assert!(
            rig.app.undo.undo_stack.is_empty(),
            "a failed retry leaves no step"
        );
        rig.install_libraries();
        let steps = rig.app.undo.undo_stack.len();
        assert!(rig.app.retry_missing(target));
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 1);
        let live = rig.slots()[0].clone();
        assert!(
            live.missing.is_none() && live.id == id,
            "live, same slot id"
        );
        assert!(
            (live.controls[0].value.get() - 0.3).abs() < 1e-4,
            "its value came back"
        );
        assert!(
            rig.slots()[1].missing.is_some(),
            "the other slot is untouched"
        );
        assert!(rig.app.retry_missing(MissingTarget::Instrument(rig.synth)));
        assert!(rig
            .app
            .tracks
            .iter()
            .any(|t| t.id == rig.synth && t.slot.handle().is_some()));
        rig.app.undo();
        assert!(rig
            .app
            .tracks
            .iter()
            .any(|t| t.id == rig.synth && t.slot.missing().is_some()));
        rig.app.undo();
        let again = rig
            .app
            .missing_at(target)
            .expect("undo brings the placeholder back");
        assert!(Arc::ptr_eq(&again, &before));
        assert_eq!(rig.slots()[0].id, id);
    });
}

#[test]
fn retry_reads_a_state_file_that_arrived_after_the_open() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("retry_unread");
        let (target, old) = (rig.effect(0), rig.slots()[0].clone());
        // The open could not read the state: only its path is kept, and no saved values.
        let path = rig.app.save.autosave.state_paths[&crate::app_state::StateOwner::Effect(old.id)]
            .1
            .clone();
        let mut unread = (*rig.app.missing_at(target).unwrap()).clone();
        unread.saved = crate::app_undo::RemovedEffect {
            state_path: Some(path),
            ..Default::default()
        };
        let mut slot = SlimphonicApp::missing_effect_slot(Arc::new(unread));
        crate::effects::EffectSlot::reuse_id(&mut slot, old.id);
        rig.app
            .swap_effect_slot(EffectChainId::Track(rig.bus), &old, slot);
        rig.install_libraries();
        assert!(rig.app.retry_missing(target));
        let value = rig.slots()[0].controls[0].value.get();
        assert!((value - 0.3).abs() < 1e-4, "the state file's value loaded");
    });
}

#[test]
fn the_retry_button_loads_the_plugin_one_frame_later_behind_the_busy_cursor() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("retry_busy");
        let target = rig.effect(0);
        rig.install_libraries();
        rig.app.apply_missing_action(target, MissingAction::Retry);
        assert!(
            rig.app.missing_at(target).is_some(),
            "not in the click's frame"
        );
        rig.app.run_busy_jobs(&egui::Context::default());
        assert!(rig.app.missing_at(target).is_none(), "the job restored it");
    });
}

#[test]
fn a_lane_and_a_link_on_a_missing_plugin_drive_again_when_retry_brings_it_back() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("retry_drives");
        assert_eq!(
            rig.driving(),
            0,
            "both targets wait while their plugins are gone"
        );
        assert!(!rig.app.links[0].active);
        rig.install_libraries();
        assert!(rig.app.retry_missing(rig.effect(0)));
        assert_eq!(rig.driving(), 1, "the effect's target drives");
        assert!(rig.app.links[0].active, "and so does the link");
        assert!(rig.app.retry_missing(MissingTarget::Instrument(rig.synth)));
        assert_eq!(rig.driving(), 2, "the instrument's target drives");
    });
}

#[test]
fn a_lane_and_a_link_on_a_missing_plugin_drive_again_when_locate_finds_it() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("locate_drives");
        let (real, _) = rig
            .libs
            .iter()
            .find(|(r, _)| r.ends_with("test_probe.clap"))
            .unwrap()
            .clone();
        let moved = rig.scratch.join("elsewhere").join("test_probe.clap");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::copy(real, &moved).unwrap();
        rig.app
            .locate_missing(rig.effect(0), &moved)
            .expect("the file holds the plugin");
        assert_eq!(rig.driving(), 1);
        assert!(rig.app.links[0].active);
    });
}

#[test]
fn only_the_rescan_pill_forgets_the_saved_scan() {
    use crate::plugin_library::Rescan;
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        // A skipped library keeps this scan out of the cache the parallel tests share.
        app.web_catalog.quarantined.push("/nowhere.clap".into());
        app.rescan_plugins(Rescan::Changed);
        let state = crate::settings::state_dir().unwrap();
        let saved = state.join("plugin-scan-clap.json");
        let text = std::fs::read_to_string(&saved).unwrap();
        std::fs::write(&saved, text.replace("com.slimphonic.delay", "saved")).unwrap();
        for (rescan, from_the_file) in [(Rescan::Changed, true), (Rescan::Everything, false)] {
            app.rescan_plugins(rescan);
            let answered = app.available_plugins.iter().any(|p| p.key_id() == "saved");
            assert_eq!(answered, from_the_file);
        }
    });
}

#[test]
fn a_rescan_that_finds_the_plugin_retries_every_missing_slot() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("rescan");
        let mut found = Vec::new();
        for (real, _) in &rig.libs {
            found.extend((PluginFormat::Clap.spec().plugins_in_file)(real).unwrap());
        }
        rig.app.available_plugins = Vec::new();
        rig.app.retry_missing_found_by_scan();
        assert_eq!(
            rig.app.undo.undo_stack.len(),
            0,
            "an empty scan finds nothing"
        );
        rig.app.available_plugins = found;
        rig.app.retry_missing_found_by_scan();
        assert_eq!(
            rig.app.undo.undo_stack.len(),
            1,
            "one undo step for the whole rescan"
        );
        assert!(rig.slots().iter().all(|s| s.missing.is_none()));
        assert!(rig.app.tracks.iter().all(|t| t.slot.missing().is_none()));
        assert!(rig.app.tracks.iter().any(|t| t.slot.handle().is_some()));
        rig.app.undo();
        assert!(rig.slots().iter().all(|s| s.missing.is_some()));
        assert!(rig.app.tracks.iter().any(|t| t.slot.missing().is_some()));
    });
}

#[test]
fn a_rescan_leaves_a_moved_plugin_missing_on_a_sound_another_holds() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("rescan_held");
        let mut found = Vec::new();
        for (real, _) in &rig.libs {
            found.extend((PluginFormat::Clap.spec().plugins_in_file)(real).unwrap());
        }
        let held = crate::project::pieces::PieceName::Sound(rig.bus);
        rig.app.save.locks.others.insert(held, "studio-pc".into());
        rig.app.available_plugins = found;
        rig.app.retry_missing_found_by_scan();
        // The found file is elsewhere: rebinding would write the held Sound's path.
        assert!(rig.slots().iter().all(|s| s.missing.is_some()));
        assert!(rig.app.tracks.iter().all(|t| t.slot.missing().is_none()));
    });
}

#[test]
fn locate_rebinds_the_path_and_keeps_the_state() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("locate");
        let target = rig.effect(0);
        let id = rig.slots()[0].id;
        let (real, _) = rig
            .libs
            .iter()
            .find(|(r, _)| r.ends_with("test_probe.clap"))
            .unwrap()
            .clone();
        let moved = rig.scratch.join("elsewhere").join("test_probe.clap");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::copy(real, &moved).unwrap();
        let steps = rig.app.undo.undo_stack.len();
        rig.app
            .locate_missing(target, &moved)
            .expect("the file holds the plugin");
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 1);
        let live = rig.slots()[0].clone();
        assert!(live.missing.is_none() && live.id == id);
        assert_eq!(live.source.path(), moved);
        assert!((live.controls[0].value.get() - 0.3).abs() < 1e-4);
        rig.app.undo();
        let back = rig.app.missing_at(target).unwrap();
        assert!(matches!(back.reason, MissingReason::NotFound { .. }));
    });
}

#[test]
fn locate_refuses_a_file_without_that_plugin_id() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("refuse");
        let target = MissingTarget::Instrument(rig.synth);
        let (probe_lib, _) = rig
            .libs
            .iter()
            .find(|(r, _)| r.ends_with("test_probe.clap"))
            .unwrap()
            .clone();
        let other = rig.scratch.join("other.clap");
        std::fs::copy(probe_lib, &other).unwrap();
        let text = rig.scratch.join("text.clap");
        std::fs::write(&text, b"not a plugin").unwrap();
        for file in [&other, &text] {
            assert!(rig.app.locate_missing(target, file).is_err());
        }
        let why = rig.app.locate_missing(target, &other).unwrap_err();
        assert!(why.contains("holds no plugin"), "{why}");
        assert!(rig.app.missing_at(target).is_some(), "still a placeholder");
        assert!(rig.app.undo.undo_stack.is_empty(), "no step for a refusal");
    });
}

#[test]
// Linux only: the catalogue exists on Linux only (docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn install_shows_only_when_the_catalogue_knows_the_plugin() {
    let app = SlimphonicApp::for_test();
    let missing = |id: &str| MissingPlugin {
        source: PluginSource::clap(Path::new("/nowhere/X.clap"), id),
        display_name: "X".to_string(),
        saved: Default::default(),
        reason: MissingReason::NotFound {
            path: PathBuf::from("/nowhere/X.clap"),
        },
    };
    assert!(app
        .install_entry_for(&missing("com.digital-suburban.dexed"))
        .is_some());
    assert!(app
        .install_entry_for(&missing("unknown.plugin.id"))
        .is_none());
}

#[test]
fn replace_lists_and_removes_the_automation_and_links_after_continue() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("replace");
        let target = MissingTarget::Effect(EffectChainId::Track(rig.bus), rig.first_effect);
        let lines: Vec<String> = rig
            .app
            .replace_casualties(target)
            .iter()
            .map(|c| c.line(&rig.app))
            .collect();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("target")));
        assert!(lines.iter().any(|l| l.contains("controller link")));
        // The placeholder's link waits for its plugin: not live, but not dropped either.
        assert!(
            rig.app.links.iter().all(|l| !l.active),
            "listing cuts nothing"
        );
        assert_eq!(rig.app.links.len(), 1);
        let steps = rig.app.undo.undo_stack.len();
        assert!(rig.app.replace_missing(target, &probe()));
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 1);
        assert!(rig.app.replace_casualties(target).is_empty());
        assert!(rig.app.links.is_empty());
        let slots = rig.slots();
        assert!(slots[0].missing.is_none() && slots[0].id != rig.first_effect);
        assert!(slots[1].missing.is_some(), "the neighbour keeps its place");
        rig.app.undo();
        assert_eq!(rig.app.links.len(), 1);
        assert_eq!(rig.app.replace_casualties(target).len(), 2);
        assert!(rig.app.missing_at(target).is_some());
        // The Lane that holds a target Replace would cut is held by another installation.
        let lane = (rig.app.tracks.iter()).find(|t| !t.automation_targets.is_empty());
        let held = PieceName::Lane(lane.unwrap().id);
        rig.app.save.locks.others.insert(held, "x".into());
        assert!(!rig.app.replace_missing(target, &probe()));
    });
}

#[test]
fn a_click_outside_the_replace_prompt_changes_nothing_and_its_buttons_still_answer() {
    use crate::ui::widgets::modal_tests::{Screen, OUTSIDE};
    fn replace_frame(app: &mut SlimphonicApp) -> impl FnMut(&mut egui::Ui) + '_ {
        move |ui| {
            let ctx = ui.ctx().clone();
            app.draw_missing_plugin_dialogs(&ctx)
        }
    }
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("replace_prompt");
        let target = rig.effect(1);
        rig.app.missing_dialogs.replace = Some(super::ReplaceDialog {
            target,
            chosen: Some(probe()),
        });
        let screen = Screen::new();
        screen.settle(&mut replace_frame(&mut rig.app));
        screen.click(OUTSIDE, &mut replace_frame(&mut rig.app));
        assert!(
            rig.app.missing_dialogs.replace.is_some(),
            "a click beside it closed it"
        );
        screen.click_text("Cancel", &mut replace_frame(&mut rig.app));
        assert!(
            rig.app.missing_dialogs.replace.is_none(),
            "its Cancel button answers"
        );
        assert!(rig.app.missing_at(target).is_some(), "nothing was replaced");
    });
}

#[test]
fn remove_takes_the_placeholder_away_in_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("remove");
        let target = rig.effect(1);
        let steps = rig.app.undo.undo_stack.len();
        rig.app.apply_missing_action(target, MissingAction::Remove);
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 1);
        assert_eq!(rig.slots().len(), 1);
        rig.app.undo();
        assert_eq!(rig.slots().len(), 2);
        assert!(rig.app.missing_at(target).is_some());
        let synth = MissingTarget::Instrument(rig.synth);
        rig.app.apply_missing_action(synth, MissingAction::Remove);
        assert!(rig
            .app
            .tracks
            .iter()
            .any(|t| t.id == rig.synth && matches!(t.slot, InstrumentSlot::Empty)));
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 1);
        rig.app.undo();
        assert!(rig.app.missing_at(synth).is_some());
    });
}
