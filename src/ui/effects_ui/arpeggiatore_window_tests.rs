//! Test-only: Slim Arpeggiatore's panel in its wrapper window, the real committed `.clap` on
//! a track's MIDI effects chain: the panel instead of the generic list, its dropdowns and
//! knobs as one undo step each, one line, the window's fit, automation read back.

use super::*;
use crate::ui::panel_probe::walk;

const PATTERN: usize = 0;
const RATE: usize = 1;
const RANGE: usize = 2;
const GATE: usize = 3;

/// One Arpeggiatore on a Bass track's MIDI effects chain with its editor open, drawn as the
/// app draws it, filling a screen of its default window size.
struct Rig {
    ctx: egui::Context,
    // Owns the track the slot sits on.
    _app: SlimphonicApp,
    slot: Arc<effects::EffectSlot>,
    placements: WindowPlacements,
    time: f64,
    screen: egui::Rect,
    texts: Vec<(String, egui::Rect)>,
    shapes: Vec<egui::epaint::ClippedShape>,
}

impl Rig {
    fn new() -> Self {
        let path =
            crate::plugin_library::bundled_clap("slimphonic_arpeggiatore", "arpeggiatore.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("the committed Arpeggiatore");
        let ctx = crate::fonts::context();
        crate::headless_frame::draw_viewports_in_the_frame(&ctx);
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let bass = app.add_track_with_name("Bass".into());
        let handle = app.tracks[bass].track.clone();
        app.add_effect_to_chain(
            &handle.midi_effects,
            &crate::AnyPluginInfo::from_arc(Arc::new(info)),
        );
        let slot = handle.midi_effects.snapshot()[0].clone();
        slot.show_editor.store(true, Ordering::Relaxed);
        let size = dedicated_effect_window_size(
            effects::BundledEffectKind::Arpeggiatore,
            bar_floor(false, true, 0),
        )
        .size;
        let mut rig = Self {
            ctx,
            _app: app,
            slot,
            placements: WindowPlacements::default(),
            time: 1.0,
            screen: egui::Rect::from_min_size(egui::Pos2::ZERO, size.into()),
            texts: Vec::new(),
            shapes: Vec::new(),
        };
        rig.frames(vec![vec![], vec![]]);
        rig
    }

    fn frames(&mut self, script: Vec<Vec<egui::Event>>) {
        for events in script {
            self.time += 0.05;
            let input = egui::RawInput {
                time: Some(self.time),
                screen_rect: Some(self.screen),
                // egui reads the held modifiers from the frame's input, not the key event.
                modifiers: if events.iter().any(|e| matches!(e, egui::Event::Key { .. })) {
                    egui::Modifiers::COMMAND
                } else {
                    Default::default()
                },
                events,
                ..Default::default()
            };
            let slot = &self.slot;
            let placements = &mut self.placements;
            let out = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
                let ctx = &ui.ctx().clone();
                let _ = draw_effect_editor_window(
                    ctx,
                    slot,
                    48_000,
                    120.0,
                    0,
                    crate::span_edit::SnapGrid::new(
                        4,
                        crate::time_signature::TimeSignature::COMMON,
                    ),
                    None,
                    // A MIDI-chain slot: no owner, so no source pickers and no sleep row.
                    None,
                    effect_owner_accent(None, &ctx.global_style().visuals),
                    &SourcePicks::default(),
                    placements,
                    &PluginFacts::default(),
                    None,
                    EffectWindowKeys::default(),
                    false,
                );
            });
            let mut texts = Vec::new();
            for s in &out.shapes {
                walk(&s.shape, &mut |shape| {
                    if let egui::Shape::Text(t) = shape {
                        texts.push((
                            t.galley.text().to_string(),
                            t.galley.rect.translate(t.pos.to_vec2()),
                        ));
                    }
                });
            }
            self.texts = texts;
            self.shapes = out.shapes;
        }
    }

    fn idle(&mut self) {
        self.frames(vec![vec![], vec![]]);
    }

    fn rects_of(&self, text: &str) -> Vec<egui::Rect> {
        self.texts
            .iter()
            .filter(|(t, _)| t == text)
            .map(|(_, r)| *r)
            .collect()
    }

    fn rect_of(&self, text: &str) -> egui::Rect {
        let rects = self.rects_of(text);
        *rects
            .first()
            .unwrap_or_else(|| panic!("no {text:?} painted: {:?}", self.texts))
    }

    fn has(&self, text: &str) -> bool {
        !self.rects_of(text).is_empty()
    }

    fn click(&mut self, at: egui::Pos2) {
        self.frames(vec![
            pointer(at, None),
            pointer(at, Some(true)),
            pointer(at, Some(false)),
        ]);
        self.idle();
    }

    /// Opens the dropdown under `column`'s label (its closed box shows `current`) and returns
    /// the entries the open list paints, top to bottom.
    fn open(&mut self, current: &str, entries: &[&str]) -> Vec<String> {
        let closed = self.closed_box(current);
        self.click(closed.center());
        // The open list's entries lie below the closed box, within the screen.
        let mut listed: Vec<(f32, String)> = entries
            .iter()
            .filter_map(|e| {
                let row = self
                    .rects_of(e)
                    .into_iter()
                    .find(|r| r.top() > closed.bottom() && self.screen.contains_rect(*r))?;
                Some((row.center().y, e.to_string()))
            })
            .collect();
        listed.sort_by(|a, b| a.0.total_cmp(&b.0));
        listed.into_iter().map(|(_, e)| e).collect()
    }

    /// The closed box's label: the highest painted `text` (an open list lies below it).
    fn closed_box(&self, text: &str) -> egui::Rect {
        self.rects_of(text)
            .into_iter()
            .min_by(|a, b| a.top().total_cmp(&b.top()))
            .unwrap_or_else(|| panic!("no {text:?} painted"))
    }

    /// Picks `entry` from the open list: its lowest painting.
    fn pick(&mut self, entry: &str) {
        let at = self
            .rects_of(entry)
            .into_iter()
            .max_by(|a, b| a.top().total_cmp(&b.top()))
            .unwrap_or_else(|| panic!("no entry {entry:?}"))
            .center();
        self.click(at);
    }

    /// The knob face (the black disc) under the column label `label`.
    fn knob_under(&self, label: &str) -> egui::Rect {
        let label = self.rect_of(label);
        let mut best: Option<egui::Rect> = None;
        for s in &self.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Circle(c) = shape {
                    let near = |at: egui::Pos2| (at.x - label.center().x).abs();
                    if c.fill == egui::Color32::BLACK
                        && c.center.y > label.bottom()
                        && best.is_none_or(|b| near(c.center) < near(b.center()))
                    {
                        best = Some(egui::Rect::from_center_size(
                            c.center,
                            egui::Vec2::splat(2.0 * c.radius),
                        ));
                    }
                }
            });
        }
        best.expect("a knob under the label")
    }

    /// Drags the knob under `label` by `dy` points in steps, then lets two frames pass.
    fn drag_knob(&mut self, label: &str, dy: f32) {
        let knob = self.knob_under(label).center();
        let mut script = vec![pointer(knob, None), pointer(knob, Some(true))];
        for step in 1..=4 {
            script.push(pointer(
                knob + egui::vec2(0.0, dy * step as f32 / 4.0),
                None,
            ));
        }
        script.push(pointer(knob + egui::vec2(0.0, dy), Some(false)));
        self.frames(script);
        self.idle();
    }

    fn value(&self, index: usize) -> f32 {
        self.slot.controls[index].value.get()
    }

    fn pushed(&self) -> u64 {
        self.slot.param_undo.lock_ignore_poison().pushed()
    }

    fn undo(&mut self) {
        self.frames(vec![ctrl_z(), vec![], vec![]]);
    }
}

fn pointer(pos: egui::Pos2, pressed: Option<bool>) -> Vec<egui::Event> {
    let mut events = vec![egui::Event::PointerMoved(pos)];
    if let Some(pressed) = pressed {
        events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
    }
    events
}

fn ctrl_z() -> Vec<egui::Event> {
    vec![egui::Event::Key {
        key: egui::Key::Z,
        physical_key: Some(egui::Key::Z),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    }]
}

fn pattern_names() -> Vec<&'static str> {
    arp_patterns::Pattern::ALL
        .iter()
        .map(|p| p.name())
        .collect()
}

fn rate_labels() -> Vec<String> {
    crate::GRID_OPTIONS
        .into_iter()
        .map(crate::grid_option_label)
        .collect()
}

#[test]
fn the_controls_are_the_plugins_four_params_in_its_order() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new();
        let names: Vec<String> = rig
            .slot
            .controls
            .iter()
            .map(|c| c.name().to_string())
            .collect();
        assert_eq!(names, ["Pattern", "Rate", "Range", "Gate"]);
    });
}

#[test]
fn an_arpeggiatore_slots_wrapper_shows_its_own_panel_and_not_the_generic_one() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new();
        assert_eq!(
            rig.slot.source.bundled_kind(),
            Some(effects::BundledEffectKind::Arpeggiatore)
        );
        assert!(rig.has("ARP"), "the Arp pane: {:?}", rig.texts);
        for label in ["Pattern", "Rate", "Range", "Gate", "Up", "1/4", "80%"] {
            assert!(rig.has(label), "{label}: {:?}", rig.texts);
        }
        assert!(!rig.has("Reload plugin"), "the generic list's foot");
        assert!(rig.has("Generic"), "the Generic tab stays offered");
    });
}

#[test]
fn the_dropdowns_list_the_patterns_and_the_grids_labels_in_the_plugins_order() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        let patterns = pattern_names();
        assert_eq!(patterns.len(), 11);
        assert_eq!(rig.open("Up", &patterns), patterns);
        rig.frames(vec![vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]]);
        rig.idle();
        let rates = rate_labels();
        assert_eq!(rates.first().map(String::as_str), Some("1/1"));
        assert_eq!(rates.last().map(String::as_str), Some("1/12"));
        let entries: Vec<&str> = rates.iter().map(String::as_str).collect();
        assert_eq!(rig.open("1/4", &entries), rates);
        // The plugin names each index as the panel does.
        for (i, name) in patterns.iter().enumerate() {
            let text = rig
                .slot
                .with_native_gui_mut(|g| g.param_text(PATTERN, i as f32));
            assert_eq!(text.flatten().as_deref(), Some(*name));
        }
        for (i, label) in rates.iter().enumerate() {
            let text = rig
                .slot
                .with_native_gui_mut(|g| g.param_text(RATE, i as f32));
            assert_eq!(text.flatten().as_ref(), Some(label));
        }
    });
}

#[test]
fn picking_a_pattern_or_a_rate_sets_the_param_as_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        let patterns = pattern_names();
        rig.open("Up", &patterns);
        rig.pick(patterns[3]);
        assert_eq!(rig.value(PATTERN), 3.0);
        assert!(rig.has(patterns[3]), "the closed box names the pick");
        assert_eq!(rig.pushed(), 1);

        let rates = rate_labels();
        let entries: Vec<&str> = rates.iter().map(String::as_str).collect();
        rig.open("1/4", &entries);
        rig.pick("1/12");
        assert_eq!(rig.value(RATE), 6.0);
        assert_eq!(rig.pushed(), 2);

        rig.undo();
        assert_eq!(rig.value(RATE), 3.0, "the rate pick undone alone");
        assert_eq!(rig.value(PATTERN), 3.0);
        rig.undo();
        assert_eq!(rig.value(PATTERN), 0.0);
    });
}

#[test]
fn turning_range_or_gate_sets_the_param_as_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.drag_knob("Range", -80.0);
        let range = rig.value(RANGE);
        assert!(
            range > 1.0 && range == range.round(),
            "whole octaves: {range}"
        );
        assert_eq!(rig.pushed(), 1);

        rig.drag_knob("Gate", 40.0);
        assert!(rig.value(GATE) < 80.0, "{}", rig.value(GATE));
        assert_eq!(rig.pushed(), 2);

        rig.undo();
        assert_eq!(rig.value(GATE), 80.0);
        assert_eq!(rig.value(RANGE), range);
        rig.undo();
        assert_eq!(rig.value(RANGE), 1.0);
    });
}

/// The labels share one line, and the dropdowns and knobs share the line under it.
#[test]
fn the_panels_elements_share_one_vertical_centre() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new();
        let labels: Vec<egui::Rect> = ["Pattern", "Rate", "Range", "Gate"]
            .iter()
            .map(|l| rig.rect_of(l))
            .collect();
        assert!(labels.windows(2).all(|w| w[0].right() < w[1].left()));
        for l in &labels {
            assert!(
                (l.center().y - labels[0].center().y).abs() < 0.5,
                "{labels:?}"
            );
        }
        let line = rig.knob_under("Range").center().y;
        let controls = [
            rig.closed_box("Up"),
            rig.closed_box("1/4"),
            rig.knob_under("Range"),
            rig.knob_under("Gate"),
        ];
        for c in controls {
            assert!((c.center().y - line).abs() < 0.5, "{c:?} vs {line}");
            assert!(c.top() > labels[0].bottom(), "under its label: {c:?}");
        }
    });
}

/// The window opens at the measured size, the pane spans it, and the Pattern list opens in
/// full inside it (a list never leaves its window).
#[test]
fn the_panel_fits_its_window_at_the_measured_size() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        let measured = super::super::arpeggiatore_ui::measure_panel_size();
        assert_eq!(
            rig.screen.size(),
            wrapper_window_size(measured, bar_floor(false, true, 0))
        );
        let gate = rig.knob_under("Gate");
        for r in [
            gate,
            rig.closed_box("Up"),
            rig.rect_of("ARP"),
            rig.rect_of("Gate"),
        ] {
            assert!(
                rig.screen.contains_rect(r),
                "{r:?} outside {:?}",
                rig.screen
            );
        }
        let right_gap = rig.screen.right() - gate.right();
        assert!(
            right_gap < 0.15 * rig.screen.width(),
            "the line reaches across the window: {gate:?} in {:?}",
            rig.screen
        );
        let patterns = pattern_names();
        assert_eq!(
            rig.open("Up", &patterns),
            patterns,
            "every pattern in the window"
        );
    });
}

#[test]
fn the_panel_follows_a_param_automation_moves() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        let patterns = pattern_names();
        // As an automation pass writes it: the value alone, no gesture.
        rig.slot.controls[PATTERN].value.set(4.0);
        rig.slot.controls[RATE].value.set(6.0);
        rig.slot.controls[GATE].value.set(30.0);
        rig.idle();
        assert!(rig.has(patterns[4]), "{:?}", rig.texts);
        assert!(rig.has("1/12"));
        assert!(rig.has("30%"));
        assert_eq!(rig.pushed(), 0, "a moved param is no edit");
    });
}

/// The Arpeggiatore is a bundled kind like every audio one, and no audio-only machinery
/// (the analyser tap, the sidechain tap) is attached to its slot.
#[test]
fn the_arpeggiatore_maps_from_its_plugin_id_and_gets_no_audio_tap() {
    crate::settings::with_temp_config_home(|| {
        for kind in effects::BundledEffectKind::ALL {
            assert_eq!(
                effects::BundledEffectKind::from_plugin_id(kind.plugin_id()),
                Some(kind)
            );
        }
        let arp = effects::BundledEffectKind::Arpeggiatore;
        assert_eq!(
            effects::BundledEffectKind::from_plugin_id("com.slimphonic.arpeggiatore"),
            Some(arp)
        );
        assert!(arp.spectrum_tap_layout().is_none());
        let rig = Rig::new();
        assert!(rig.slot.spectrum_tap.is_none());
    });
}

/// The probe the window is measured with mirrors the real plugin's params.
#[test]
fn the_probe_matches_the_bundled_plugin() {
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin(
        "Slim Arpeggiatore",
        &super::super::arpeggiatore_ui::probe_controls(),
    );
}
