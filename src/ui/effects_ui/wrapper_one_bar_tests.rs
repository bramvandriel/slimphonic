use super::*;
use crate::clap_host::fake_plugin::{fake_effect, fake_instrument, FakeState};
use crate::live_events::LiveEvent::{NoteOff, NoteOn};
use crate::ui::panel_probe::probe_controls_from;

const FAKE_ID: &str = "com.slimphonic.fake";

fn fake_source() -> crate::plugin_source::PluginSource {
    crate::plugin_source::PluginSource::Clap {
        path: "/nowhere/fake.clap".into(),
        plugin_id: FAKE_ID.to_string(),
    }
}

fn state_with_gui(gui: bool) -> Arc<FakeState> {
    let state = Arc::new(FakeState::default());
    if gui {
        state.answers.lock_ignore_poison().push(c"clap.gui");
        state.gui_embeddable.store(true, Ordering::Relaxed);
    }
    state
}

/// An app with one effect wrapper open (on a Bus) on `tab`.
fn effect_app(gui: bool, tab: crate::WrapperTab) -> SlimphonicApp {
    let (processor, controls) = fake_effect(state_with_gui(gui), "Fake");
    let slot =
        effects::EffectSlot::new("Fake".to_string(), fake_source(), controls, processor, None);
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let bus = app.add_track(crate::InstrumentKind::Bus);
    app.tracks[bus]
        .track
        .effects
        .edit(|chain| chain.push(slot.clone()));
    slot.show_editor.store(true, Ordering::Relaxed);
    *slot.wrapper_tab.lock_ignore_poison() = Some(tab);
    app
}

/// An app whose first track holds the fake instrument, its editor open on `tab`.
fn instrument_app(gui: bool, tab: crate::WrapperTab) -> SlimphonicApp {
    let (instrument, controls) = fake_instrument(state_with_gui(gui), "Fake", 64);
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = app.add_empty_instrument_track();
    let track = &mut app.tracks[idx];
    track.track.set_instrument(Some(instrument));
    track.slot = InstrumentSlot::Plugin(Arc::new(InstrumentHandle {
        source: fake_source(),
        display_name: "Fake".to_string(),
        controls,
        sample_path: std::sync::Mutex::new(None),
    }));
    track.view.show_editor = true;
    track.view.wrapper_tab = Some(tab);
    app
}

fn run_frames(
    ctx: &egui::Context,
    app: &mut SlimphonicApp,
    events: &[Vec<egui::Event>],
    draw: fn(&mut SlimphonicApp, &egui::Context),
) -> egui::FullOutput {
    let mut out = None;
    for (frame, events) in events.iter().enumerate() {
        let input = egui::RawInput {
            // Past the recreate cooldown never: no X11 window is made.
            time: Some(1.0 + frame as f64 * 0.01),
            events: events.clone(),
            ..Default::default()
        };
        out = Some(ctx.run(input, |ctx| draw(app, ctx)));
    }
    out.unwrap()
}

fn draw_effects(app: &mut SlimphonicApp, ctx: &egui::Context) {
    app.any_gui_destroyed_at = Some(1.0);
    let _ = app.draw_effect_windows(ctx);
}

fn draw_instruments(app: &mut SlimphonicApp, ctx: &egui::Context) {
    app.any_gui_destroyed_at = Some(1.0);
    app.draw_instrument_windows(ctx);
}

/// The texts drawn, left to right, within the bar's height.
fn bar_labels(out: &egui::FullOutput) -> Vec<String> {
    let mut found = Vec::new();
    for s in &out.shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.pos.y < WRAPPER_BAR_HEIGHT {
                    found.push((t.pos.x, t.galley.text().to_string()));
                }
            }
        });
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().map(|(_, t)| t).collect()
}

fn text_rect(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
    let mut found = None;
    for s in &out.shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == text {
                    found = Some(egui::Rect::from_min_size(t.pos, t.galley.size()));
                }
            }
        });
    }
    found
}

#[test]
fn an_effect_wrapper_s_bar_reads_the_same_on_the_native_and_generic_tabs() {
    // The size pill reads the remembered GUI scale; another test may set one.
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let frames = [vec![], vec![]];
        let mut bars = Vec::new();
        for tab in [crate::WrapperTab::Native, crate::WrapperTab::Generic] {
            let mut app = effect_app(true, tab);
            let out = run_frames(&ctx, &mut app, &frames, draw_effects);
            bars.push(bar_labels(&out));
        }
        assert_eq!(bars[0], bars[1], "the bar changed with the tab");
        assert!(bars[0].contains(&"Size: auto".to_string()), "{:?}", bars[0]);
        assert!(
            bars[0].contains(&icons::KEYBOARD.to_string()),
            "{:?}",
            bars[0]
        );
    });
}

#[test]
fn an_instrument_wrapper_s_bar_reads_the_same_on_the_native_and_generic_tabs() {
    // The size pill reads the remembered GUI scale; another test may set one.
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let frames = [vec![], vec![]];
        let mut bars = Vec::new();
        for tab in [crate::WrapperTab::Native, crate::WrapperTab::Generic] {
            let mut app = instrument_app(true, tab);
            let out = run_frames(&ctx, &mut app, &frames, draw_instruments);
            bars.push(bar_labels(&out));
        }
        assert_eq!(bars[0], bars[1], "the bar changed with the tab");
        assert!(bars[0].contains(&"Size: auto".to_string()), "{:?}", bars[0]);
        assert!(
            !bars[0].iter().any(|t| t.starts_with("Claim MIDI")),
            "Claim MIDI left the bar: {:?}",
            bars[0]
        );
    });
}

#[test]
fn a_plugin_without_a_native_gui_has_no_size_or_keys_pill() {
    // The size pill reads the remembered GUI scale; another test may set one.
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = effect_app(false, crate::WrapperTab::Generic);
        let out = run_frames(&ctx, &mut app, &[vec![], vec![]], draw_effects);
        let bar = bar_labels(&out);
        assert!(!bar.contains(&"Size: auto".to_string()), "{bar:?}");
        assert!(!bar.contains(&icons::KEYBOARD.to_string()), "{bar:?}");
        let mut app = instrument_app(false, crate::WrapperTab::Generic);
        let out = run_frames(&ctx, &mut app, &[vec![], vec![]], draw_instruments);
        let bar = bar_labels(&out);
        assert!(!bar.contains(&"Size: auto".to_string()), "{bar:?}");
        assert!(!bar.contains(&icons::KEYBOARD.to_string()), "{bar:?}");
    });
}

#[test]
fn claim_midi_sits_under_reload_plugin_on_an_instrument_s_generic_tab_only() {
    let ctx = crate::fonts::context();
    let mut app = instrument_app(true, crate::WrapperTab::Generic);
    let out = run_frames(&ctx, &mut app, &[vec![], vec![]], draw_instruments);
    let reload = text_rect(&out, "Reload plugin").expect("Reload plugin");
    let claim = text_rect(&out, "Claim MIDI:").expect("Claim MIDI on the Generic tab");
    assert!(claim.top() >= reload.bottom(), "{claim:?} under {reload:?}");
    let mut app = instrument_app(true, crate::WrapperTab::Native);
    let out = run_frames(&ctx, &mut app, &[vec![], vec![]], draw_instruments);
    assert_eq!(
        text_rect(&out, "Claim MIDI:"),
        None,
        "not on the Native tab"
    );
    let mut app = effect_app(true, crate::WrapperTab::Generic);
    let out = run_frames(&ctx, &mut app, &[vec![], vec![]], draw_effects);
    assert_eq!(text_rect(&out, "Claim MIDI:"), None, "never on an effect");
}

fn press(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        },
    ]
}

/// A pick in the Claim MIDI dropdown of the Generic tab's own row still makes the claim action.
#[test]
fn a_pick_in_the_generic_tab_s_claim_row_returns_the_claim_action() {
    let ctx = crate::fonts::context();
    let devices = [ClaimDevice {
        id: crate::midi::DeviceId::new("test-device"),
        label: "Keys".to_string(),
        present: true,
    }];
    let mut action = None;
    let mut run = |events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut claim = |ui: &mut egui::Ui| {
                        action = draw_claim_picker(ui, 7, &[], &devices, BarLayer::Plain)
                            .or(action.take());
                    };
                    draw_generic_panel(
                        ui,
                        &[],
                        None,
                        &PluginFacts::default(),
                        None,
                        true,
                        None,
                        false,
                        Some(&mut claim),
                    );
                });
            },
        )
    };
    let out = run(vec![]);
    let combo = text_rect(&out, "Claim MIDI:").expect("the row").center() + egui::vec2(120.0, 0.0);
    run(press(combo, true));
    run(press(combo, false));
    let out = run(vec![]);
    let item = text_rect(&out, "Keys")
        .expect("the dropdown is open")
        .center();
    run(press(item, true));
    run(press(item, false));
    let action = action.expect("a claim action");
    assert!(action.on && action.track_id == 7);
}

/// One frame of an instrument's Generic tab with `events`, the key the strip reported.
fn strip_frame(
    ctx: &egui::Context,
    track: &crate::audio::TrackHandle,
    events: Vec<egui::Event>,
) -> (Option<u8>, egui::Rect, egui::Rect) {
    let mut held_note = false;
    let mut out = (None, egui::Rect::NOTHING, egui::Rect::NOTHING);
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(500.0, 500.0),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let controls = probe_controls_from((0..60).map(|i| (["P"; 60][i], 0.0, 1.0, 0.5)));
                let drawn = draw_generic_panel(
                    ui,
                    &controls,
                    None,
                    &PluginFacts::default(),
                    Some((track, &mut held_note)),
                    true,
                    None,
                    false,
                    None,
                );
                out = (drawn.head.held_key, drawn.list.unwrap(), ui.min_rect());
            });
        },
    );
    out
}

#[test]
fn an_instrument_s_generic_tab_ends_in_a_keyboard_pane_that_plays_the_track() {
    let ctx = crate::fonts::context();
    let track = Arc::new(crate::audio::TrackHandle::new(1));
    let (none, list, used) = strip_frame(&ctx, &track, vec![]);
    assert_eq!(none, None);
    assert!(
        used.bottom() > list.bottom(),
        "the strip sits under the list"
    );
    // The strip's rect: the band under the list. Press two white keys in turn.
    let y = used.bottom() - 4.0;
    let left = egui::pos2(used.left() + 30.0, y);
    let right = egui::pos2(used.left() + 200.0, y);
    let mut held = None;
    let mut step = |events| {
        let (key, ..) = strip_frame(&ctx, &track, events);
        crate::app_clip_preview::step_strip_key(&mut held, &track, key);
        key
    };
    step(press(left, false));
    let first = step(press(left, true)).expect("a key under the pointer");
    let second = step(vec![egui::Event::PointerMoved(right)]).expect("the dragged-to key");
    assert_ne!(first, second);
    let after_release = step(press(right, false));
    assert_eq!(after_release, None);
    let events: Vec<_> = std::iter::from_fn(|| track.pop_live_event()).collect();
    let note = |n| (n, 100u8);
    let (a, b) = (note(first), note(second));
    assert_eq!(
        events,
        [
            NoteOn {
                note: a.0,
                velocity: a.1,
                channel: 0
            },
            NoteOff {
                note: a.0,
                channel: 0
            },
            NoteOn {
                note: b.0,
                velocity: b.1,
                channel: 0
            },
            NoteOff {
                note: b.0,
                channel: 0
            },
        ]
    );
}

#[test]
fn an_effect_s_generic_tab_has_no_keyboard_pane() {
    let ctx = crate::fonts::context();
    let mut drawn = DrawnRows::default();
    let mut used = egui::Rect::NOTHING;
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            drawn = draw_generic_panel(
                ui,
                &probe_controls_from([("A", 0.0, 1.0, 0.5)]),
                None,
                &PluginFacts::default(),
                None,
                true,
                None,
                false,
                None,
            );
            used = ui.min_rect();
        });
    });
    assert_eq!(drawn.head.held_key, None);
    let list = drawn.list.unwrap();
    assert!(used.bottom() <= list.bottom() + 1.0, "{used:?} {list:?}");
}

/// The claim row sits inside the narrowest wrapper's width, whatever the claim summary says.
#[test]
fn the_claim_row_fits_the_narrowest_wrapper_s_generic_tab() {
    use crate::midi::routing::MidiClaim;
    let ctx = crate::fonts::context();
    let long = vec![
        MidiClaim {
            device: crate::midi::DeviceId::new("A very long controller name:Port 1"),
        },
        MidiClaim {
            device: crate::midi::DeviceId::new("Pad"),
        },
    ];
    let mut right = 0.0;
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(MIN_WRAPPER_WIDTH, 300.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    draw_claim_picker(ui, 1, &long, &[], BarLayer::Plain);
                    right = ui.min_rect().right();
                });
            });
        },
    );
    assert!(
        right <= MIN_WRAPPER_WIDTH - CENTRAL_PANEL_MARGIN,
        "ends at {right}"
    );
}
