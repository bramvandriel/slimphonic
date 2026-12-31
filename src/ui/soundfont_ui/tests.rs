//! Test-only: the SoundFont Player's panel headless: its states, the fold, the switch pills, the
//! loading fill, and a pick with its undo.

use super::*;
use crate::file_kind::preset_path;
use crate::param_undo::{EditScope, GestureInput, ParamUndo, StateAccess};
use crate::soundfont::tests::{app_with_player, settle};
use crate::ui::effects_ui::InstrumentPresetHost;
use crate::ui::panel_probe::{button_event, find_text, walk};
use crate::ui::preset_ui::BarSnapshot;

fn controls(named: usize) -> Vec<effects::EffectControl> {
    let mut controls = probe_controls_from(SHAPE.map(|(name, _)| (name, -1.0, 1.0, 0.0)));
    let names = (0..128).map(|cc| (format!("Knob {cc} (CC {cc})"), 0.0, 1.0, 0.0));
    for (cc, mut control) in probe_controls_from(names).into_iter().enumerate() {
        control.stable_id = Some(CC_IDS.start + cc as u32);
        if cc >= named {
            let mut meta = control.meta();
            meta.flags = meta.flags.with_hidden();
            control.set_meta(meta);
        }
        controls.push(control);
    }
    controls
}

fn info(path: &str) -> SoundfontInfo {
    SoundfontInfo {
        path: path.into(),
        keys: [u64::MAX, u64::MAX],
        ..Default::default()
    }
}

/// One frame of `draw_view`: the held key, the shapes and the size drawn.
fn frame(
    ctx: &egui::Context,
    view: &SoundfontView,
    controls: &[effects::EffectControl],
    events: Vec<egui::Event>,
) -> (Option<u8>, Vec<egui::epaint::ClippedShape>, egui::Vec2) {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 900.0),
        )),
        events,
        ..Default::default()
    };
    let (mut held, mut size) = (None, egui::Vec2::ZERO);
    let out = crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let drawn = ui.scope(|ui| held = draw_view(ui, view, controls, 1));
            size = drawn.response.rect.size();
        });
    });
    (held, out.shapes, size)
}

fn click(
    ctx: &egui::Context,
    view: &SoundfontView,
    controls: &[effects::EffectControl],
    text: &str,
) -> Option<u8> {
    let shapes = frame(ctx, view, controls, Vec::new()).1;
    let at = find_text(&shapes, text).expect(text).center();
    let button = |pressed| button_event(at, egui::PointerButton::Primary, pressed);
    frame(ctx, view, controls, vec![egui::Event::PointerMoved(at)]);
    let held = frame(ctx, view, controls, vec![button(true)]).0;
    frame(ctx, view, controls, vec![button(false)]);
    held
}

#[test]
fn the_panel_shows_what_the_file_names_and_keeps_one_width() {
    let ctx = crate::fonts::context();
    let empty = frame(
        &ctx,
        &soundfont_view(&controls(0), &SoundfontInfo::default()),
        &controls(0),
        Vec::new(),
    );
    assert!(find_text(&empty.1, texts::text("soundfont.empty")).is_some());
    assert!(find_text(&empty.1, "SHAPE").is_none());
    for (named, last, pill) in [
        (0, None, None),
        (6, Some("Knob 5"), None),
        (40, Some("Knob 7"), Some("32 more")),
    ] {
        let controls = controls(named);
        let view = soundfont_view(&controls, &info("/x/Solo Violin.sfz"));
        assert_eq!(view.knobs.len(), named);
        frame(&ctx, &view, &controls, Vec::new());
        let (_, shapes, size) = frame(&ctx, &view, &controls, Vec::new());
        assert!((size.x - BAR_WIDTH).abs() < 1.0, "{named}: {size:?}");
        assert_eq!(
            find_text(&shapes, "SOLO VIOLIN").is_some(),
            named > 0,
            "{named}"
        );
        assert!(find_text(&shapes, "Release").is_some());
        if let Some(label) = last {
            assert!(find_text(&shapes, label).is_some(), "{named}: {label}");
        }
        assert!(find_text(&shapes, "Knob 8").is_none(), "behind the fold");
        assert_eq!(pill.is_some(), find_text(&shapes, "32 more").is_some());
        if let Some(pill) = pill {
            click(&ctx, &view, &controls, pill);
            let shapes = frame(&ctx, &view, &controls, Vec::new()).1;
            assert!(find_text(&shapes, "Knob 39").is_some(), "unfolded");
        }
    }
}

#[test]
fn a_switch_pill_holds_its_key_and_more_than_eight_scroll() {
    let ctx = crate::fonts::context();
    let controls = controls(0);
    let mut info = info("/x/a.sfz");
    info.switches = (24..36).map(|key| (key, format!("Sw {key}"))).collect();
    info.switches[1].1.clear();
    info.switch = Some(24);
    let view = soundfont_view(&controls, &info);
    frame(&ctx, &view, &controls, Vec::new());
    let shapes = frame(&ctx, &view, &controls, Vec::new()).1;
    let unnamed = crate::midi_clip::note_name_in_key(25, None);
    assert!(
        find_text(&shapes, &unnamed).is_some(),
        "the key's name where the file has none"
    );
    assert!(find_text(&shapes, "Sw 31").is_some());
    assert!(find_text(&shapes, "Sw 32").is_none(), "eight in view");
    // A black key switch is as opaque as a white one.
    let shade = switch_shade(ctx.global_style().visuals.selection.bg_fill);
    let mut keys = 0;
    for shape in &shapes {
        walk(&shape.shape, &mut |shape| {
            keys += usize::from(matches!(shape, egui::Shape::Rect(r) if r.fill == shade));
        });
    }
    assert!(shade.a() == 255 && keys > 8, "{keys}");
    assert_eq!(click(&ctx, &view, &controls, "Sw 26"), Some(26));
}

#[test]
fn an_sf2_opens_like_a_folder_and_the_arrows_step_through_its_presets_in_bank_order() {
    let (mut app, mut driver, dir, idx) = app_with_player();
    let file = dir.file("Two.sf2", sf2::fixture::font().bytes());
    let handle = app.tracks[idx].slot.handle().expect("a player").clone();
    let track = app.tracks[idx].track.clone();
    let host = InstrumentPresetHost::new(&track, None, Some(&handle));
    let ctx = crate::fonts::context();
    let frame = |act: &dyn Fn(&mut egui::Ui, &SoundfontSource)| {
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                act(ui, &source_of(&handle, &track, &host));
            });
        });
    };
    let bar = egui::Id::new("sf2_bar");
    // The `.sf2` itself stands for its first preset.
    frame(&|ui, source| source.load(ui, &file));
    let keys = preset_path(&file, "Keys", 5);
    settle(&mut app, &mut driver, idx, |i| {
        i.path == keys && i.memory > 0
    });
    assert_eq!(host.bar_snapshot().name(), "Keys");
    for (forward, name, number) in [(true, "Drums", 128 << 16), (false, "Keys", 5)] {
        frame(&|ui, source| {
            assert!(crate::ui::preset_picker::step(ui, source, bar, forward));
        });
        let preset = preset_path(&file, name, number);
        settle(&mut app, &mut driver, idx, |i| i.path == preset);
        assert_eq!(host.bar_snapshot().name(), name);
    }
}

#[test]
fn a_pick_that_fails_leaves_the_old_name_and_path_and_says_so_above_the_old_facts() {
    let (mut app, mut driver, dir, idx) = app_with_player();
    let good = dir.file("first.sfz", "<region> sample=a.wav key=60");
    dir.file("junk.wav", "no sound");
    let bad = dir.file("bad.sfz", "<region> sample=junk.wav");
    let handle = app.tracks[idx].slot.handle().expect("a player").clone();
    let track = app.tracks[idx].track.clone();
    let host = InstrumentPresetHost::new(&track, None, Some(&handle));
    let ctx = crate::fonts::context();
    let frame = |pick: Option<&Path>| {
        let mut mark = None;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let source = source_of(&handle, &track, &host);
                preset_bar(ui, &source, 3, None);
                if let Some(path) = pick {
                    source.load(ui, path);
                }
                mark = source.mark(ui);
            });
        });
        mark
    };
    frame(Some(&good));
    // Its keys say the sounds are taken; only then is it the file a failed pick goes back to.
    settle(&mut app, &mut driver, idx, |i| {
        i.path == good && i.keys[0] == 1 << 60
    });
    frame(None);
    frame(Some(&bad));
    let failed = settle(&mut app, &mut driver, idx, |i| i.error.is_some());
    let (kind, text) = frame(None).expect("a mark");
    assert_eq!(host.bar_snapshot().name(), "first");
    assert_eq!(failed.path, good);
    assert!(kind == CalloutKind::Warning);
    assert!(text.starts_with("bad could not be loaded: "), "{text}");
    assert!(text.contains("\nfirst\n"), "{text}");
}

/// The bar over a source built on `info`, `time` seconds in.
fn bar(ctx: &egui::Context, info: &SoundfontInfo, time: f64) -> Vec<egui::epaint::ClippedShape> {
    let track = crate::audio::TrackHandle::new(1);
    let source = SoundfontSource {
        target: PresetTarget {
            plugin_id: crate::BUNDLED_SOUNDFONT_ID,
            controls: &[],
            host: None,
        },
        track: &track,
        info: Arc::new(SoundfontInfo {
            path: info.path.clone(),
            loading: info.loading,
            missing: info.missing.clone(),
            ..Default::default()
        }),
    };
    let input = egui::RawInput {
        time: Some(time),
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            preset_bar(ui, &source, 3, None);
        });
    })
    .shapes
}

/// How wide the fill of the name box is.
fn filled(ctx: &egui::Context, shapes: &[egui::epaint::ClippedShape]) -> Option<f32> {
    let shade = crate::ui::tracks::dark(ctx.global_style().visuals.selection.bg_fill);
    let mut width = None;
    for shape in shapes {
        walk(&shape.shape, &mut |shape| {
            if let egui::Shape::Rect(r) = shape {
                if r.fill == shade {
                    width = Some(r.rect.width());
                }
            }
        });
    }
    width
}

#[test]
fn the_name_box_fills_while_a_load_takes_long_and_says_what_is_missing() {
    let ctx = crate::fonts::context();
    let mut loading = info("/x/Big Piano.sfz");
    loading.loading = Some(0.5);
    let track = crate::audio::TrackHandle::new(1);
    let source = SoundfontSource {
        target: PresetTarget {
            plugin_id: crate::BUNDLED_SOUNDFONT_ID,
            controls: &[],
            host: None,
        },
        track: &track,
        info: Arc::new(SoundfontInfo {
            path: loading.path.clone(),
            loading: loading.loading,
            ..Default::default()
        }),
    };
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        assert!(source.mark(ui).is_none(), "nothing to say of it yet");
    });
    let first = bar(&ctx, &loading, 1.0);
    assert!(
        find_text(&first, "Big Piano").is_some(),
        "the name is there at once"
    );
    assert_eq!(filled(&ctx, &first), None);
    assert_eq!(filled(&ctx, &bar(&ctx, &loading, 1.1)), None);
    let later = bar(&ctx, &loading, 1.3);
    assert!((filled(&ctx, &later).unwrap() - 110.0).abs() < 1.0);

    let mut short = info("/x/Old.sfz");
    short.missing = vec!["a.wav".into(), "b.wav".into(), "c.wav".into()];
    assert!(find_text(&bar(&ctx, &short, 2.0), "3 sounds missing").is_some());
    assert!(about(&short).starts_with("Old\n"));
    assert!(about(&short).contains("3 sounds missing\na.wav"));
    short.missing = (0..12).map(|n| format!("{n}.wav")).collect();
    assert!(about(&short).contains("9.wav\nand 2 more"));
    let none = SoundfontInfo::default();
    assert!(find_text(&bar(&ctx, &none, 3.0), "No SoundFont").is_some());
}

#[test]
fn a_pick_is_one_undo_step_that_brings_the_name_and_the_knobs_back() {
    let (mut app, mut driver, dir, idx) = app_with_player();
    let file = |name: &str, label: &str| {
        let text =
            format!("<control> label_cc21={label} <region> sample=a.wav key=60 volume_oncc21=3");
        dir.file(format!("{name}.sfz"), &text)
    };
    let (first, second) = (file("first", "Bow"), file("second", "Breath"));
    let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
        panic!("a plugin");
    };
    let (handle, track) = (handle.clone(), app.tracks[idx].track.clone());
    let host = InstrumentPresetHost::new(&track, None, Some(&handle));
    let controls = &handle.controls;
    let mut undo = ParamUndo::default();
    undo.bind(controls);
    let ctx = crate::fonts::context();
    let knob = |named: &str| {
        let view = soundfont_view(controls, &self::info("/x/a.sfz"));
        view.knobs.iter().any(|(_, label, _)| label == named)
    };
    for (now, path, label) in [(1.0, &first, "Bow"), (3.0, &second, "Breath")] {
        let scope = EditScope::enter();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let source = SoundfontSource {
                    target: PresetTarget {
                        plugin_id: crate::BUNDLED_SOUNDFONT_ID,
                        controls,
                        host: Some(&host),
                    },
                    track: &track,
                    info: Arc::default(),
                };
                source.load(ui, path);
            });
        });
        undo.record_state_before(host.replaced.take().expect("a state"), now);
        undo.record_bar_before(host.bar_replaced.take().expect("a name"), now);
        let input = |now| GestureInput {
            now,
            ..Default::default()
        };
        undo.absorb(scope.finish(), controls, input(now));
        undo.absorb(EditScope::enter().finish(), controls, input(now + 1.0));
        // The path is the pick's at once; the knob is named once the sounds are taken.
        settle(&mut app, &mut driver, idx, |i| {
            i.path == *path && knob(label)
        });
        assert_eq!(
            host.bar_snapshot().name(),
            path.file_stem().unwrap().to_string_lossy()
        );
    }

    assert!(undo.undo(controls, Some(&host)));
    // The knob's name is back.
    settle(&mut app, &mut driver, idx, |i| {
        i.path == first && knob("Bow")
    });
    assert_eq!(host.bar_snapshot().name(), "first");
    assert!(undo.undo(controls, Some(&host)));
    assert_eq!(host.bar_snapshot(), BarSnapshot::default());

    // Init puts the knobs back to the file's own values and keeps the file.
    soundfont::load(&track, &second).expect("asked");
    settle(&mut app, &mut driver, idx, |i| i.path == second);
    let level = find_control(controls, "Level").expect("Level");
    crate::parameters::apply_user_edit(level, -6.0);
    let source = SoundfontSource {
        target: PresetTarget {
            plugin_id: crate::BUNDLED_SOUNDFONT_ID,
            controls,
            host: Some(&host),
        },
        track: &track,
        info: Arc::default(),
    };
    let draw = |events| {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                preset_bar(ui, &source, 3, None);
            });
        });
        out.shapes
    };
    let at = find_text(&draw(Vec::new()), "Init").expect("Init").center();
    let button = |pressed| button_event(at, egui::PointerButton::Primary, pressed);
    draw(vec![egui::Event::PointerMoved(at)]);
    draw(vec![button(true)]);
    draw(vec![button(false)]);
    assert_eq!(level.value.get(), 0.0);
    assert_eq!(host.bar_snapshot().name(), "Init");
    let kept = settle(&mut app, &mut driver, idx, |_| true);
    assert_eq!(kept.path, second);
}

#[test]
fn the_window_opens_as_wide_as_the_bar() {
    let size = measure_panel_size();
    assert!(size.x >= BAR_WIDTH && size.x < BAR_WIDTH + 8.0, "{size:?}");
    assert!(size.y > 200.0 && size.y < 500.0, "{size:?}");
}
