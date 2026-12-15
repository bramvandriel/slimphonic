//! Test-only: a Sound or the Master another installation holds refuses the effect edits (the
//! chain edits, the Add paths, a Browser drop, a slot moved between chains) and greys its
//! controls with the holder's text; the same on a piece I hold edits. The Lane's gate is
//! `app_edit_gate_tests.rs`.

use std::path::PathBuf;
use std::sync::Arc;

use super::chain_pane::ChainEdits;
use super::effect_drop_tests::{bundled, rig, Rig};
use crate::app_missing::{MissingAction, MissingTarget};
use crate::missing_plugin::{MissingPlugin, MissingReason};
use crate::project::pieces::PieceName;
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
        saved: crate::app_undo::RemovedEffect {
            params: Vec::new(),
            state: None,
        },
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
            "Retry",
            "Install",
            "Locate\u{2026}",
            "Replace\u{2026}",
            "Remove",
        ];
        let offered = entries.map(|text| find_text(&shown.shapes, text).is_some());
        assert_eq!(offered, [true, true, false, false, false]);
    });
}
