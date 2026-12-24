//! Test-only: a Sound or the Master another installation holds refuses the effect edits (the
//! chain edits, the Add paths, a Browser drop, a slot moved between chains), the cables, the
//! instrument swap, the group moves and a Bus's Kind and Signal, and greys its controls with
//! the holder's text; the same on a piece I hold edits. The Lane's gate is
//! `app_edit_gate_tests.rs`.

use std::path::PathBuf;
use std::sync::Arc;

use super::chain_pane::ChainEdits;
use super::effect_drop_tests::{bundled, rig, Rig};
#[cfg(target_os = "linux")]
use crate::app_missing::MissingAction;
use crate::app_missing::MissingTarget;
use crate::missing_plugin::{MissingPlugin, MissingReason};
use crate::project::pieces::{order_keys, PieceName};
use crate::ui::panel_probe::find_text;
use crate::{DragPayload, EffectChainId, InstrumentSlot, Selection, SlimphonicApp};

const HOLDER: &str = "studio-pc";

/// Track 0's id, track 1's id and a Gate on Master (track 0 has a Gate and a Reverb).
struct Ids {
    t0: u64,
    t1: u64,
}

fn ids(r: &mut Rig) -> Ids {
    let master = r.app.audio.as_ref().unwrap().master_effects.clone();
    r.app
        .add_effect_to_chain(&master, &bundled("slimphonic_gate", "gate.clap"));
    Ids {
        t0: r.app.tracks[0].id,
        t1: r.app.tracks[1].id,
    }
}

fn slot_ids(r: &Rig, chain: EffectChainId) -> Vec<u64> {
    let chain = r.app.effect_chain(chain).unwrap();
    chain.snapshot().iter().map(|s| s.id).collect()
}

/// What the edits below change: the chains' slots and the undo steps.
fn shape(r: &Rig, i: &Ids) -> String {
    let chains = [
        EffectChainId::Track(i.t0),
        EffectChainId::Track(i.t1),
        EffectChainId::Master,
    ];
    let slots: Vec<_> = chains.map(|c| slot_ids(r, c)).into();
    format!("{slots:?} {}", r.app.undo.undo_stack.len())
}

fn edits(f: impl FnOnce(&mut ChainEdits)) -> ChainEdits {
    let mut edits = ChainEdits::default();
    f(&mut edits);
    edits
}

type Edit = fn(&mut Rig, &Ids);
/// The piece held, the edit.
type Row = (&'static str, fn(&Ids) -> PieceName, Edit);

fn sound0(i: &Ids) -> PieceName {
    PieceName::Sound(i.t0)
}
fn sound1(i: &Ids) -> PieceName {
    PieceName::Sound(i.t1)
}
fn master(_: &Ids) -> PieceName {
    PieceName::Master
}

fn delay() -> crate::AnyPluginInfo {
    bundled("slimphonic_delay", "delay.clap")
}

#[test]
fn a_sound_or_the_master_another_holds_refuses_its_edits() {
    crate::settings::with_temp_config_home(|| {
        // A track's MIDI chain is the same piece as its audio chain (`EffectChainId::piece`),
        // so one row per edit family on the audio chain stands for both.
        assert_eq!(EffectChainId::TrackMidi(5).piece(), PieceName::Sound(5));
        // The Master's chain takes the same refusal line with its own piece.
        assert_eq!(EffectChainId::Master.piece(), PieceName::Master);
        // No edit on a held chain posts nothing: this runs every frame for every chain.
        let mut r = rig();
        let i = ids(&mut r);
        for held in [sound0(&i), master(&i)] {
            r.app.save.locks.others.insert(held, HOLDER.into());
        }
        let said = r.app.status.text().map(str::to_owned);
        for chain in [EffectChainId::Track(i.t0), EffectChainId::Master] {
            r.app.apply_chain_edits(chain, ChainEdits::default());
        }
        assert_eq!(r.app.status.text().map(str::to_owned), said);
        let rows: [Row; 9] = [
            ("an effect added to a track", sound0, |r, i| {
                let picked = Some((delay(), None));
                let e = edits(|e| e.picked = picked);
                r.app.apply_chain_edits(EffectChainId::Track(i.t0), e);
                r.app.run_busy_jobs(&r.ctx);
            }),
            ("an effect removed from a track", sound0, |r, i| {
                let first = slot_ids(r, EffectChainId::Track(i.t0))[0];
                let e = edits(|e| e.removed = Some(first));
                r.app.apply_chain_edits(EffectChainId::Track(i.t0), e);
            }),
            ("a track's chain reordered", sound0, |r, i| {
                let before = slot_ids(r, EffectChainId::Track(i.t0));
                let e = edits(|e| e.reordered_from = Some(before));
                r.app.apply_chain_edits(EffectChainId::Track(i.t0), e);
            }),
            (
                "an effect added to the current track chain",
                sound0,
                |r, _| {
                    r.app.select_track(0);
                    r.app.add_effect_to_current_chain(&delay());
                },
            ),
            (
                "an effect added to the current Master chain",
                master,
                |r, _| {
                    r.app.selection = Selection::Master;
                    r.app.add_effect_to_current_chain(&delay());
                },
            ),
            (
                "a Browser effect dropped on the track row",
                sound0,
                |r, _| {
                    r.app
                        .drop_on_track(0, DragPayload::Plugin(delay()), 0.0, false);
                    r.app.run_busy_jobs(&r.ctx);
                },
            ),
            ("a slot moved out of a track's chain", sound0, |r, i| {
                let first = slot_ids(r, EffectChainId::Track(i.t0))[0];
                r.app.move_effect_to(
                    EffectChainId::Track(i.t0),
                    first,
                    EffectChainId::Track(i.t1),
                );
            }),
            ("a slot moved into a track's chain", sound1, |r, i| {
                let first = slot_ids(r, EffectChainId::Track(i.t0))[0];
                r.app.move_effect_to(
                    EffectChainId::Track(i.t0),
                    first,
                    EffectChainId::Track(i.t1),
                );
            }),
            ("a slot moved into Master", master, |r, i| {
                let first = slot_ids(r, EffectChainId::Track(i.t0))[0];
                r.app
                    .move_effect_to(EffectChainId::Track(i.t0), first, EffectChainId::Master);
            }),
        ];
        for (what, held, edit) in rows {
            let mut r = rig();
            let i = ids(&mut r);
            r.app.save.locks.others.insert(held(&i), HOLDER.into());
            let before = shape(&r, &i);
            edit(&mut r, &i);
            assert_eq!(shape(&r, &i), before, "{what}: a held piece is left alone");
            let text = r.app.status.text().unwrap_or_default();
            let holds = [
                format!("{HOLDER} holds this track's Sound"),
                format!("{HOLDER} holds the Master"),
            ];
            assert!(
                holds.iter().any(|h| text == h),
                "{what}: names the holder, not {text:?}"
            );

            let mut r = rig();
            let i = ids(&mut r);
            let before = shape(&r, &i);
            edit(&mut r, &i);
            assert_ne!(shape(&r, &i), before, "{what}: my piece is edited");
        }
    });
}

fn button(at: egui::Pos2, which: egui::PointerButton, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos: at,
        button: which,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

const LEFT: egui::PointerButton = egui::PointerButton::Primary;

/// A press at `at`; a drag a short way up and back down when `drag`; the release.
fn gesture(r: &mut Rig, at: egui::Pos2, drag: bool) {
    let none = egui::Modifiers::NONE;
    r.frame(
        vec![egui::Event::PointerMoved(at), button(at, LEFT, true)],
        none,
    );
    let mut end = at;
    if drag {
        end.y -= 20.0;
        r.frame(vec![egui::Event::PointerMoved(end)], none);
    }
    r.frame(vec![button(end, LEFT, false)], none);
    r.frame(Vec::new(), none);
}

fn probed(r: &Rig, id: egui::Id) -> egui::Rect {
    r.ctx
        .data(|d| d.get_temp::<egui::Rect>(id))
        .expect("the control was drawn")
}

/// What a control's gesture changes, and where to aim it.
struct Control {
    name: &'static str,
    held: fn(&Ids) -> PieceName,
    at: fn(&Rig, &Ids) -> egui::Pos2,
    drag: bool,
    state: fn(&Rig) -> String,
}

#[test]
fn the_held_controls_are_greyed_with_the_reason() {
    crate::settings::with_temp_config_home(|| {
        use super::{CHAIN_POWER_PROBE_ID, EFFECT_SLOT_BYPASS_PROBE_ID};
        let controls: [Control; 6] = [
            Control {
                name: "the header's input gain",
                held: sound0,
                at: |r, i| {
                    let rects = r.ctx.data(|d| {
                        d.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new((
                            "input_knob_rects",
                            i.t0,
                        )))
                    });
                    rects.expect("the knobs were drawn").1.center()
                },
                drag: true,
                state: |r| {
                    format!(
                        "{}",
                        crate::parameters::track_input_gain(&r.app.tracks[0]).get()
                    )
                },
            },
            Control {
                name: "Mute",
                held: sound0,
                at: |r, _| {
                    let probe = crate::ui::tracks::TracksLayoutProbe::last(&r.ctx);
                    egui::pos2(probe.split_x - 16.0, probe.rows[0].0.center().y - 5.0)
                },
                drag: false,
                state: |r| format!("{}", r.app.tracks[0].muted),
            },
            Control {
                name: "the strip's gain",
                held: sound0,
                at: |r, _| probed(r, egui::Id::new(("mixer_vol", 0)).with("test_rect")).center(),
                drag: true,
                state: |r| {
                    format!(
                        "{}",
                        crate::parameters::track_volume(&r.app.tracks[0]).get()
                    )
                },
            },
            Control {
                name: "Master's volume",
                held: master,
                at: |r, _| probed(r, egui::Id::new("master_vol").with("test_rect")).center(),
                drag: true,
                state: |r| format!("{}", r.app.master_volume),
            },
            Control {
                name: "a slot's bypass",
                held: sound0,
                at: |r, _| probed(r, egui::Id::new(EFFECT_SLOT_BYPASS_PROBE_ID)).center(),
                drag: false,
                state: |r| {
                    format!(
                        "{}",
                        r.app.tracks[0].track.effects.snapshot()[1].is_bypassed()
                    )
                },
            },
            Control {
                name: "the chain's power",
                held: sound0,
                at: |r, _| probed(r, egui::Id::new(CHAIN_POWER_PROBE_ID)).center(),
                drag: false,
                state: |r| format!("{}", r.app.tracks[0].track.effects.is_enabled()),
            },
        ];
        for c in controls {
            let mut r = rig();
            let i = ids(&mut r);
            let before = (c.state)(&r);
            let at = (c.at)(&r, &i);
            gesture(&mut r, at, c.drag);
            assert_ne!((c.state)(&r), before, "{}: a free control answers", c.name);

            let mut r = rig();
            let i = ids(&mut r);
            r.ctx
                .global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
            r.app.save.locks.others.insert((c.held)(&i), HOLDER.into());
            let reason = r.app.edit_refusal((c.held)(&i)).unwrap();
            // The cover is the hit-test of the frame after it is drawn.
            r.frame(Vec::new(), egui::Modifiers::NONE);
            let before = (c.state)(&r);
            let at = (c.at)(&r, &i);
            let none = egui::Modifiers::NONE;
            r.frame(vec![egui::Event::PointerMoved(at)], none);
            let shown = r.frame(Vec::new(), none);
            let said = crate::ui::panel_probe::find_text(&shown.shapes, &reason);
            assert!(said.is_some(), "{}: the hover says {reason:?}", c.name);
            gesture(&mut r, at, c.drag);
            let after = (c.state)(&r);
            assert_eq!(after, before, "{}: a held control is greyed", c.name);
        }

        // A free slot's box opens its menu on a right-click; a greyed one opens none.
        let menu = egui::Id::new(super::EFFECT_SLOT_MENU_PROBE_ID);
        let right = egui::PointerButton::Secondary;
        let none = egui::Modifiers::NONE;
        let mut r = rig();
        let i = ids(&mut r);
        for held in [false, true] {
            if held {
                let sound = PieceName::Sound(i.t0);
                r.app.save.locks.others.insert(sound, HOLDER.into());
                r.frame(Vec::new(), none);
            }
            let at = probed(&r, egui::Id::new(EFFECT_SLOT_BYPASS_PROBE_ID)).left_bottom()
                + egui::vec2(2.0, 12.0);
            r.frame(
                vec![egui::Event::PointerMoved(at), button(at, right, true)],
                none,
            );
            r.frame(vec![button(at, right, false)], none);
            r.ctx.data_mut(|d| d.remove::<u64>(menu));
            r.frame(Vec::new(), none);
            let opened = r.ctx.data(|d| d.get_temp::<u64>(menu)).is_some();
            assert_eq!(opened, !held, "the slot's menu, held: {held}");
            // Escape closes an open menu before the next pass.
            let escape = egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: none,
            };
            r.frame(vec![escape], none);
        }

        // Around the greyed controls: Solo and the Mixer's connector answer.
        let mut r = rig();
        let i = ids(&mut r);
        r.app
            .save
            .locks
            .others
            .insert(PieceName::Sound(i.t0), HOLDER.into());
        let probe = crate::ui::tracks::TracksLayoutProbe::last(&r.ctx);
        gesture(
            &mut r,
            egui::pos2(probe.split_x - 16.0, probe.rows[0].0.center().y + 5.0),
            false,
        );
        assert!(r.app.tracks[0].solo, "Solo answers");
        r.app.select_track(1);
        r.frame(Vec::new(), egui::Modifiers::NONE);
        let pos = r.ctx.data(|d| {
            d.get_temp::<std::collections::HashMap<u64, crate::ui::mixer::ConnectorPos>>(
                egui::Id::new(crate::ui::mixer::ENDPOINT_PROBE_ID),
            )
        });
        gesture(&mut r, pos.unwrap()[&i.t0].input, false);
        assert_eq!(r.app.focus_track_idx(), Some(0), "the connector answers");
    });
}

/// A placeholder whose plugin the catalogue lists (Install is offered) and no file holds.
fn lost_plugin() -> Arc<MissingPlugin> {
    let path = PathBuf::from("/nowhere/Dexed.clap");
    Arc::new(MissingPlugin {
        source: crate::plugin_source::PluginSource::clap(&path, "com.digital-suburban.dexed"),
        display_name: "Dexed".to_string(),
        saved: Default::default(),
        reason: MissingReason::NotFound { path },
    })
}

/// Track 0's chain gets a placeholder slot and its instrument becomes one: the two targets.
fn lose_plugins(r: &mut Rig, i: &Ids) -> [MissingTarget; 2] {
    let slot = SlimphonicApp::missing_effect_slot(lost_plugin());
    let id = slot.id;
    r.app.tracks[0].track.effects.edit(|slots| slots.push(slot));
    r.app.tracks[0].slot = InstrumentSlot::Missing {
        plugin: lost_plugin(),
        sample_path: None,
    };
    [
        MissingTarget::Effect(EffectChainId::Track(i.t0), id),
        MissingTarget::Instrument(i.t0),
    ]
}

/// Only what concerns this machine passes on a held Sound, from a wrapper window
/// (`apply_missing_action`) and from the pane (`ChainEdits::missing`).
#[cfg(target_os = "linux")]
// Needs the plugin catalogue: Linux only (docs/windows-port.md, decision 5).
#[test]
fn a_held_sound_allows_restart_retry_and_install_and_refuses_the_rest() {
    use MissingAction::*;
    crate::settings::with_temp_config_home(|| {
        type Apply = fn(&mut Rig, MissingTarget, MissingAction);
        let direct: Apply = |r, target, action| r.app.apply_missing_action(target, action);
        let pane: Apply = |r, target, action| {
            let MissingTarget::Effect(chain, slot) = target else {
                unreachable!()
            };
            let e = edits(|e| e.missing = Some((slot, action)));
            r.app.apply_chain_edits(chain, e);
        };
        let holds = format!("{HOLDER} holds this track's Sound");
        for (via, target_at) in [(direct, 0), (pane, 0), (direct, 1)] {
            for action in [Restart, Retry, Locate, Install, Replace, Remove] {
                for held in [true, false] {
                    let mut r = rig();
                    let i = ids(&mut r);
                    let target = lose_plugins(&mut r, &i)[target_at];
                    if held {
                        r.app.save.locks.others.insert(sound0(&i), HOLDER.into());
                    }
                    r.app.status.clear();
                    via(&mut r, target, action);
                    r.app.run_busy_jobs(&r.ctx);
                    let said = r.app.status.text().unwrap_or_default().to_owned();
                    let what = format!("{action:?} on {target:?}, held {held}");
                    assert_eq!(
                        said == holds,
                        held && !action.machine_local(),
                        "{what}: {said}"
                    );
                    // What the action does when it passes (Restart has no placeholder to show).
                    let done = match action {
                        Restart => true,
                        Retry => said.contains("still missing"),
                        Locate => r.app.missing_dialogs.locate.is_some(),
                        Install => r.app.web_tab.manager.is_some(),
                        Replace => r.app.missing_dialogs.replace.is_some(),
                        Remove => r.app.missing_at(target).is_none(),
                    };
                    assert_eq!(done, !held || action.machine_local(), "{what}: done");
                }
            }
        }
    });
}

/// A shift-right-click at `at` as the knob menu reads it.
fn shift_right_click(r: &mut Rig, at: egui::Pos2) -> egui::FullOutput {
    let shift = egui::Modifiers::SHIFT;
    let event = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: shift,
    };
    r.frame(vec![egui::Event::PointerMoved(at)], shift);
    r.frame(vec![event(true)], shift);
    r.frame(vec![event(false)], shift);
    r.frame(Vec::new(), shift)
}

/// On a held Sound a strip knob's menu offers the controller link and nothing else.
#[test]
fn a_held_strip_knob_offers_the_controller_link_alone() {
    crate::settings::with_temp_config_home(|| {
        const LINK: &str = "Link to the last moved hardware knob";
        for held in [false, true] {
            let mut r = rig();
            let i = ids(&mut r);
            if held {
                r.app.save.locks.others.insert(sound0(&i), HOLDER.into());
            }
            r.frame(Vec::new(), egui::Modifiers::NONE);
            let at = probed(&r, egui::Id::new(("mixer_vol", 0)).with("test_rect")).center();
            let menu = shift_right_click(&mut r, at);
            let type_value = find_text(&menu.shapes, "Type value\u{2026}");
            let reset = find_text(&menu.shapes, "Reset to default");
            assert_eq!(
                type_value.is_some() && reset.is_some(),
                !held,
                "held {held}"
            );
            let link = find_text(&menu.shapes, LINK).expect("the link entry");
            gesture(&mut r, link.center(), false);
            assert!(
                crate::ui::widgets::take_knob_link_request(&r.ctx),
                "held {held}"
            );
        }
    });
}

/// On a held Sound a missing slot's right-click menu offers Retry and Install only.
#[cfg(target_os = "linux")]
// Needs the plugin catalogue: Linux only (docs/windows-port.md, decision 5).
#[test]
fn a_held_missing_slot_menu_offers_retry_and_install_only() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let i = ids(&mut r);
        lose_plugins(&mut r, &i);
        r.app.save.locks.others.insert(sound0(&i), HOLDER.into());
        r.frame(Vec::new(), egui::Modifiers::NONE);
        let none = egui::Modifiers::NONE;
        let rects = r.ctx.data(|d| {
            d.get_temp::<Vec<egui::Rect>>(egui::Id::new(super::EFFECT_SLOT_RECTS_PROBE_ID))
        });
        let at = rects.unwrap().last().unwrap().center();
        let right = egui::PointerButton::Secondary;
        r.frame(
            vec![egui::Event::PointerMoved(at), button(at, right, true)],
            none,
        );
        r.frame(vec![button(at, right, false)], none);
        let shown = r.frame(Vec::new(), none);
        let entries = [
            "Rescan and reload",
            "Install",
            "Locate\u{2026}",
            "Replace\u{2026}",
            "Remove",
        ];
        let offered = entries.map(|text| find_text(&shown.shapes, text).is_some());
        assert_eq!(offered, [true, true, false, false, false]);
    });
}

/// The tracks the cable, instrument, group and Bus rows edit.
struct World {
    t0: u64,
    t1: u64,
    src: u64,
    bus: u64,
    rec: u64,
    rec2: u64,
    out: u64,
    inp: u64,
    out2: u64,
    inp2: u64,
    group: u64,
}

/// `t0` routes to `bus` and to `group`, which holds `t1`; `rec2` records from `t0`; the
/// Output Bus `out` is roped into the Input Bus `inp`, `out2` and `inp2` are not;
/// `rec` and `src` are free.
fn world() -> (Rig, World) {
    use crate::app_bus_hardware::HardwareKind;
    use crate::audio_input::InputChannels;
    use crate::ui::bus_window::BusAction;
    use crate::{InstrumentKind, RouteTarget};
    let mut r = rig();
    let (t0, t1) = (r.app.tracks[0].id, r.app.tracks[1].id);
    let mut add = |kind| {
        let idx = r.app.add_track(kind);
        r.app.tracks[idx].id
    };
    let bus = add(InstrumentKind::Bus);
    let (rec, rec2) = (
        add(InstrumentKind::Recording),
        add(InstrumentKind::Recording),
    );
    let buses = [(); 4].map(|_| add(InstrumentKind::Bus));
    let [out, inp, out2, inp2] = buses;
    let src = r.app.add_empty_instrument_track();
    let src = r.app.tracks[src].id;
    for (bus, kind) in [(out, HardwareKind::Output), (inp, HardwareKind::Input)]
        .into_iter()
        .chain([(out2, HardwareKind::Output), (inp2, HardwareKind::Input)])
    {
        r.app.apply_bus_action(bus, BusAction::SetKind(Some(kind)));
    }
    r.app.connect_hardware_rope(out, inp).unwrap();
    let group = r.app.group_tracks(&[t1]).unwrap();
    assert!(r.app.connect_route(t0, RouteTarget::Track(bus), 100.0));
    assert!(r.app.connect_route(t0, RouteTarget::Track(group), 100.0));
    let idx = r.app.tracks.iter().position(|t| t.id == rec2).unwrap();
    r.app
        .connect_track_source(idx, t0, InputChannels::Stereo(0, 1));
    r.app.selection = Selection::single(src);
    // As a saved song: the order keys its files hold.
    let ids: Vec<u64> = r.app.tracks.iter().map(|t| t.id).collect();
    r.app.save.autosave.order_keys = order_keys(&ids, &Default::default());
    let w = World {
        t0,
        t1,
        src,
        bus,
        rec,
        rec2,
        out,
        inp,
        out2,
        inp2,
        group,
    };
    (r, w)
}

/// What the edits below change: every track's routes, order, group, name, input, rope and
/// hardware, and (apart) the undo depth.
fn model(r: &Rig) -> String {
    let tracks = (r.app.tracks.iter()).map(|t| {
        let input = t.audio_input.is_some();
        let (route, parent, name) = (&t.route_targets, t.parent_id, &t.name);
        format!(
            "{name} {route:?} {parent:?} {input} {:?} {:?}",
            t.returns_from,
            t.hardware()
        )
    });
    tracks.collect::<Vec<_>>().join("\n")
}

fn bus_to_output(r: &mut Rig, w: &World) {
    use crate::app_bus_hardware::HardwareKind;
    let action = crate::ui::bus_window::BusAction::SetKind(Some(HardwareKind::Output));
    r.app.apply_bus_action(w.bus, action);
}

fn swap(r: &mut Rig, w: &World) {
    let sampler = bundled("slimphonic_sampler", "sampler.clap");
    let source = sampler.source();
    r.app.change_instrument_busy(w.t1, source, "Sampler".into());
    r.app.run_busy_jobs(&r.ctx);
}

/// A rope with gain 0 (a sidechain) makes no input: the held target's Sound is not asked.
#[test]
fn a_sidechain_rope_into_a_held_recording_track_passes() {
    crate::settings::with_temp_config_home(|| {
        let (mut r, w) = world();
        let sound = PieceName::Sound(w.rec);
        r.app.save.locks.others.insert(sound, HOLDER.into());
        let before = model(&r);
        r.app
            .draw_rope(w.src, crate::RouteTarget::Track(w.rec), 0.0);
        assert_ne!(model(&r), before);
    });
}

#[test]
fn the_rest_of_a_held_sound_refuses_its_edits() {
    use crate::app_bus_hardware::{HardwareKind, Signal};
    use crate::audio_input::InputChannels;
    use crate::track_hierarchy::DropSlot;
    use crate::ui::bus_window::BusAction;
    use crate::RouteTarget::Track as To;
    crate::settings::with_temp_config_home(|| {
        type WorldRow = (&'static str, fn(&World) -> PieceName, fn(&mut Rig, &World));
        let rows: [WorldRow; 20] = [
            (
                "a new route",
                |w| PieceName::Sound(w.src),
                |r, w| r.app.draw_rope(w.src, To(w.bus), 100.0),
            ),
            (
                "an erased route",
                |w| PieceName::Sound(w.t0),
                |r, w| r.app.erase_route(w.t0, To(w.bus)),
            ),
            (
                "a rope adopted as input",
                |w| PieceName::Sound(w.rec),
                |r, w| r.app.draw_rope(w.src, To(w.rec), 100.0),
            ),
            (
                "a hardware rope disconnected",
                |w| PieceName::Sound(w.inp),
                |r, w| r.app.disconnect_hardware_rope(w.inp),
            ),
            (
                "a hardware rope connected",
                |w| PieceName::Sound(w.inp2),
                |r, w| {
                    let _ = r.app.connect_hardware_rope(w.out2, w.inp2);
                },
            ),
            (
                "incoming connections cleared",
                |w| PieceName::Sound(w.t0),
                |r, w| r.app.clear_incoming_connections(&[w.bus]),
            ),
            (
                "a track input from a rope",
                |w| PieceName::Sound(w.rec),
                |r, w| {
                    let idx = r.app.tracks.iter().position(|t| t.id == w.rec).unwrap();
                    r.app
                        .connect_track_source(idx, w.src, InputChannels::Stereo(0, 1));
                },
            ),
            (
                "a track input from a rope let go",
                |w| PieceName::Sound(w.rec2),
                |r, w| {
                    let idx = r.app.tracks.iter().position(|t| t.id == w.rec2).unwrap();
                    r.app.disconnect_track_input(idx);
                },
            ),
            ("the instrument swapped", |w| PieceName::Sound(w.t1), swap),
            (
                "the instrument swap renaming a held Lane",
                |w| PieceName::Lane(w.t1),
                swap,
            ),
            (
                "a hardware input bound over a rope",
                |w| PieceName::Sound(w.rec2),
                |r, w| {
                    let idx = r.app.tracks.iter().position(|t| t.id == w.rec2).unwrap();
                    let source = crate::audio_input::InputSource {
                        id: "s".to_string(),
                        display_name: "Test Interface".to_string(),
                        product_name: None,
                        mic_port: None,
                        card: None,
                        port_description: None,
                        channels: 2,
                        kind: crate::audio_input::InputSourceKind::Interface,
                        monitors_default_output: false,
                    };
                    r.app
                        .connect_track_input(idx, &source, "1+2", InputChannels::Stereo(0, 1));
                },
            ),
            (
                "a free track moved up past a held Lane",
                |w| PieceName::Lane(w.rec),
                |r, w| {
                    let at = DropSlot::At {
                        parent: None,
                        before: Some(w.rec),
                    };
                    r.app.drop_tracks(w.rec2, at);
                },
            ),
            (
                "a Bus made an Input Bus under a held feeder",
                |w| PieceName::Sound(w.t0),
                |r, w| {
                    r.app
                        .apply_bus_action(w.bus, BusAction::SetKind(Some(HardwareKind::Input)))
                },
            ),
            (
                "a Bus's Kind renaming a held Lane",
                |w| PieceName::Lane(w.bus),
                bus_to_output,
            ),
            (
                "a drop that reroutes a held track",
                |w| PieceName::Sound(w.src),
                |r, w| {
                    r.app.drop_tracks(w.src, DropSlot::Into(w.group));
                },
            ),
            (
                "a reorder over a held Lane",
                |w| PieceName::Lane(w.src),
                |r, w| {
                    let at = DropSlot::At {
                        parent: None,
                        before: Some(w.t0),
                    };
                    r.app.drop_tracks(w.src, at);
                },
            ),
            (
                "a track grouped",
                |w| PieceName::Sound(w.src),
                |r, w| {
                    r.app.group_tracks(&[w.src]);
                },
            ),
            (
                "a Group dissolved",
                |w| PieceName::Sound(w.t0),
                |r, w| {
                    use crate::routing_graph::LeaveMode;
                    r.app.ungroup_tracks(&[w.group], LeaveMode::Reroute);
                },
            ),
            ("a Bus's Kind", |w| PieceName::Sound(w.bus), bus_to_output),
            (
                "a Bus's Signal",
                |w| PieceName::Sound(w.out),
                |r, w| {
                    r.app
                        .apply_bus_action(w.out, BusAction::SetSignal(Signal::Midi))
                },
            ),
        ];
        for (what, held, edit) in rows {
            let (mut r, w) = world();
            r.app.save.locks.others.insert(held(&w), HOLDER.into());
            let reason = r.app.edit_refusal(held(&w)).unwrap();
            r.app.status.clear();
            let (before, depth) = (model(&r), r.app.undo.undo_stack.len());
            edit(&mut r, &w);
            assert_eq!(model(&r), before, "{what}: a held piece is left alone");
            assert_eq!(r.app.undo.undo_stack.len(), depth, "{what}: no undo step");
            assert_eq!(
                r.app.status.text(),
                Some(reason.as_str()),
                "{what}: the text"
            );

            let (mut r, w) = world();
            let before = model(&r);
            edit(&mut r, &w);
            assert_ne!(model(&r), before, "{what}: my piece is edited");
        }
    });
}

/// The endpoint knob that sets a route's gain turns only while the source's Sound is mine.
#[test]
fn the_endpoint_gain_knob_is_inert_while_the_selected_sources_sound_is_held() {
    crate::settings::with_temp_config_home(|| {
        let gain = |r: &Rig, w: &World| {
            let t0 = r.app.tracks.iter().find(|t| t.id == w.t0).unwrap();
            t0.route_targets
                .iter()
                .find(|e| e.target == To(w.bus))
                .unwrap()
                .gain
        };
        use crate::RouteTarget::Track as To;
        for held in [false, true] {
            let (mut r, w) = world();
            r.app.select_track(0);
            if held {
                r.app
                    .save
                    .locks
                    .others
                    .insert(PieceName::Sound(w.t0), HOLDER.into());
            }
            r.frame(Vec::new(), egui::Modifiers::NONE);
            let before = gain(&r, &w);
            let pos = r.ctx.data(|d| {
                d.get_temp::<std::collections::HashMap<u64, crate::ui::mixer::ConnectorPos>>(
                    egui::Id::new(crate::ui::mixer::ENDPOINT_PROBE_ID),
                )
            });
            let pos = pos.unwrap();
            let at = pos[&w.bus].input;
            r.ctx
                .global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
            let none = egui::Modifiers::NONE;
            r.frame(vec![egui::Event::PointerMoved(at)], none);
            let shown = r.frame(Vec::new(), none);
            let reason = format!("{HOLDER} holds this track's Sound");
            let said = find_text(&shown.shapes, &reason).is_some();
            assert_eq!(said, held, "held {held}: the hover says why");
            gesture(&mut r, at, true);
            assert_eq!(gain(&r, &w) != before, !held, "held {held}");

            // A press on the needle never pulls a cable, held or not; one from OUT does.
            let out = pos[&w.t0].output.unwrap();
            for (from, pulls) in [(at, false), (out, true)] {
                r.frame(
                    vec![egui::Event::PointerMoved(from), button(from, LEFT, true)],
                    none,
                );
                let to = from - egui::vec2(0.0, 20.0);
                r.frame(vec![egui::Event::PointerMoved(to)], none);
                let started = matches!(
                    r.app.dragging,
                    Some(crate::DragPayload::RouteConnection { .. })
                );
                assert_eq!(started, pulls, "held {held}: a press at {from:?}");
                r.frame(vec![button(to, LEFT, false)], none);
                r.frame(Vec::new(), none);
            }
        }
    });
}

#[test]
fn a_window_on_a_held_sound_or_the_master_does_not_open_and_an_open_one_closes() {
    use crate::editor_window::EditorWindow as W;
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let i = ids(&mut r);
        let (track_fx, master_fx) = (slot_ids(&r, EffectChainId::Track(i.t0))[0], {
            slot_ids(&r, EffectChainId::Master)[0]
        });
        let rows = [
            (W::Instrument(i.t0), PieceName::Sound(i.t0)),
            (W::Effect(track_fx), PieceName::Sound(i.t0)),
            (W::Effect(master_fx), PieceName::Master),
        ];
        for (window, piece) in rows {
            r.app.open_editor(window);
            assert_eq!(r.app.open_editor_window(), Some(window), "{window:?}: free");
            r.app.save.locks.others.insert(piece, HOLDER.into());
            r.app.close_held_editors();
            assert_eq!(r.app.open_editor_window(), None, "{window:?}: held, closes");
            assert_eq!(
                r.app.status.text().map(str::to_owned),
                r.app.edit_refusal(piece)
            );
            r.app.status.clear();
            r.app.open_editor(window);
            assert_eq!(r.app.open_editor_window(), None, "{window:?}: stays shut");
            assert_eq!(
                r.app.status.text().map(str::to_owned),
                r.app.edit_refusal(piece)
            );
            r.app.save.locks.others.remove(&piece);
        }
        // A Bus window carries no plugin: a hold leaves it open.
        r.app.open_editor(W::Bus(i.t0));
        r.app
            .save
            .locks
            .others
            .insert(PieceName::Sound(i.t0), HOLDER.into());
        r.app.close_held_editors();
        assert_eq!(r.app.open_editor_window(), Some(W::Bus(i.t0)));
    });
}

/// The rig with a Sample track whose clip is the file `wav`, which `t1`'s Sampler plays too.
struct Fx {
    _dir: test_tmp::TestDir,
    wav: PathBuf,
    clip: u64,
}

fn fx(r: &mut Rig) -> Fx {
    let dir = test_tmp::TestDir::new("held_sound_writers");
    std::fs::create_dir(dir.join("set")).unwrap();
    let wav = dir.join("set/clip.wav");
    crate::app_samples::sample_clip_instance_tests::write_test_wav(&wav, 44100, 4410);
    let idx = r.app.add_track(crate::InstrumentKind::Sample);
    r.app.create_sample_instance(idx, &wav, 1.0);
    assert!(r.app.load_wav_as_sampler(1, &wav));
    Fx {
        clip: r.app.sample_library[0].id,
        wav,
        _dir: dir,
    }
}

/// What the writers below change: names, routes, library paths, undo depth.
fn writers_state(r: &Rig) -> String {
    let tracks = r
        .app
        .tracks
        .iter()
        .map(|t| format!("{} {:?}", t.name, t.route_targets));
    let paths: Vec<_> = r.app.sample_library.iter().map(|c| &c.path).collect();
    let depth = r.app.undo.undo_stack.len();
    format!("{:?} {paths:?} {depth}", tracks.collect::<Vec<_>>())
}

#[test]
fn the_other_writers_of_a_held_sound_or_clip_refuse_and_a_free_one_goes_through() {
    use crate::{effects::SlotInput, RouteTarget};
    crate::settings::with_temp_config_home(|| {
        type Held = fn(&Ids, &Fx) -> PieceName;
        type Edit = fn(&mut Rig, &Ids, &Fx);
        let rows: [(&str, Held, Edit); 4] = [
            (
                "a sample loaded into a Sampler",
                |i, _| PieceName::Lane(i.t1),
                |r, i, f| {
                    let idx = r.app.tracks.iter().position(|t| t.id == i.t1).unwrap();
                    r.app.load_wav_as_sampler(idx, &f.wav);
                },
            ),
            (
                "a new sidechain pick",
                |i, _| PieceName::Sound(i.t1),
                |r, i, _| {
                    let slot = r.app.tracks[0].track.effect_slots()[0].clone();
                    let owner = RouteTarget::Track(i.t0);
                    r.app
                        .add_slot_route(SlotInput::Sidechain, &slot, owner, i.t1);
                },
            ),
            (
                "a sample file renamed",
                |_, f| PieceName::Clip(f.clip),
                |r, _, f| {
                    if let Err(text) = r.app.rename_sample_file(&f.wav, "renamed.wav") {
                        r.app.status.warn(text);
                    }
                },
            ),
            (
                "a sample folder renamed",
                |i, _| PieceName::Sound(i.t1),
                |r, _, f| {
                    let folder = f.wav.parent().unwrap();
                    if let Err(text) = r.app.rename_sample_folder(folder, "renamed") {
                        r.app.status.warn(text);
                    }
                },
            ),
        ];
        for (what, held, edit) in rows {
            let mut r = rig();
            let i = ids(&mut r);
            let f = fx(&mut r);
            let piece = held(&i, &f);
            r.app.save.locks.others.insert(piece, HOLDER.into());
            let before = writers_state(&r);
            edit(&mut r, &i, &f);
            assert_eq!(
                writers_state(&r),
                before,
                "{what}: a held piece is left alone"
            );
            assert_eq!(
                r.app.status.text().map(str::to_owned),
                r.app.edit_refusal(piece)
            );
            assert!(f.wav.exists(), "{what}: the file keeps its name");

            let mut r = rig();
            let i = ids(&mut r);
            let f = fx(&mut r);
            let before = writers_state(&r);
            edit(&mut r, &i, &f);
            assert_ne!(writers_state(&r), before, "{what}: my piece is edited");
        }
    });
}
