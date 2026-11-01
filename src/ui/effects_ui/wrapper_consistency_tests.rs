use super::*;
use crate::ui::panel_probe::{probe_controls_from, probe_effect_slot};

fn texts(out: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::epaint::Shape::Text(t) => Some((
                t.galley.text().to_string(),
                egui::Rect::from_min_size(t.pos, t.galley.size()),
            )),
            _ => None,
        })
        .collect()
}

fn bypass_toggles_drawn() -> usize {
    BYPASS_TOGGLES_DRAWN.with(|n| n.get())
}

#[test]
fn the_first_tab_is_native_for_a_gui_and_slimphonic_for_our_own_panel() {
    assert_eq!(wrapper_first_tab(true, false), Some("Native"));
    assert_eq!(wrapper_first_tab(false, true), Some("Slimphonic"));
    assert_eq!(wrapper_first_tab(true, true), Some("Native"));
    assert_eq!(wrapper_first_tab(false, false), None, "Generic alone");
    assert_eq!(
        default_wrapper_tab(Some("Slimphonic")),
        crate::WrapperTab::Native
    );
    assert_eq!(default_wrapper_tab(None), crate::WrapperTab::Generic);
}

/// A bundled effect on a track with its editor open, drawn like the app does.
fn bundled_effect_slot() -> Arc<effects::EffectSlot> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins/slimphonic_wummsgeber/wummsgeber.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the bundled Wummsgeber");
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let track = app.add_track_with_name("Bass".into());
    let handle = app.tracks[track].track.clone();
    app.add_effect_to_chain(
        &handle.effects,
        &crate::AnyPluginInfo::from_arc(Arc::new(info)),
    );
    let slot = handle.effects.snapshot()[0].clone();
    assert!(slot.source.bundled_kind().is_some());
    slot.show_editor.store(true, Ordering::Relaxed);
    slot
}

fn editor_frame(slot: &Arc<effects::EffectSlot>, facts: &PluginFacts) -> Vec<String> {
    let ctx = crate::fonts::context();
    let mut placements = WindowPlacements::default();
    let mut out = None;
    for _ in 0..2 {
        out = Some(ctx.run(Default::default(), |ctx| {
            let _ = draw_effect_editor_window(
                ctx,
                slot,
                48_000,
                None,
                120.0,
                crate::span_edit::SnapGrid::new(4, crate::time_signature::TimeSignature::COMMON),
                0.0,
                false,
                None,
                crate::RouteTarget::Master,
                effect_owner_accent(None, &ctx.style().visuals),
                &[],
                &mut placements,
                facts,
                None,
                EffectWindowKeys::default(),
            );
        }));
    }
    texts(&out.unwrap()).into_iter().map(|(t, _)| t).collect()
}

#[test]
fn a_bundled_effect_gets_slimphonic_and_generic_tabs_and_no_bypass() {
    let slot = bundled_effect_slot();
    let facts = PluginFacts {
        format: "CLAP",
        version: Some("9.9".into()),
        ..PluginFacts::default()
    };
    let before = bypass_toggles_drawn();
    let shown = editor_frame(&slot, &facts);
    assert!(shown.iter().any(|t| t == "Slimphonic"), "{shown:?}");
    assert!(shown.iter().any(|t| t == "Generic"), "{shown:?}");
    assert!(!shown.iter().any(|t| t == "Native"), "{shown:?}");
    assert!(
        !shown.iter().any(|t| t.starts_with("CLAP · 9.9")),
        "our own panel first: {shown:?}"
    );
    assert_eq!(
        bypass_toggles_drawn(),
        before,
        "no Bypass in the effect wrapper"
    );

    // The Generic tab is the plain list, facts line first; still no Bypass of the slot's.
    *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
    let bypass_params = slot
        .controls
        .iter()
        .filter(|c| row_kind(c.flags()) == RowKind::Bypass && !c.flags().hidden())
        .count();
    let before = bypass_toggles_drawn();
    let shown = editor_frame(&slot, &facts);
    assert!(
        shown.iter().any(|t| t.starts_with("CLAP · 9.9")),
        "{shown:?}"
    );
    assert_eq!(
        bypass_toggles_drawn() - before,
        2 * bypass_params,
        "two frames"
    );
}

/// One header row of the Filters & Effects pane over a few frames, clicking at `click`
/// (press and release on frames of their own); returns the bypass radio's rect.
fn header_frames(slot: &effects::EffectSlot, click: Option<egui::Pos2>) -> egui::Rect {
    let ctx = crate::fonts::context();
    let mut bypass = egui::Rect::NOTHING;
    let presses: Vec<Option<bool>> = match click {
        Some(_) => vec![None, Some(true), Some(false), None],
        None => vec![None, None],
    };
    for (frame, pressed) in presses.into_iter().enumerate() {
        let mut events = Vec::new();
        if let (Some(pos), Some(pressed)) = (click, pressed) {
            events.push(egui::Event::PointerMoved(pos));
            events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        let input = egui::RawInput {
            time: Some(frame as f64 * 0.05),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(150.0);
                ui.horizontal(|ui| {
                    ui.label("Name");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        bypass = draw_header_controls(ui, slot, None).bypass;
                    });
                });
            });
        });
    }
    bypass
}

#[test]
fn the_slot_headers_radio_toggles_bypass() {
    let slot = probe_effect_slot("Fx", probe_controls_from([("Drive", 0.0, 1.0, 0.5)]));
    let before = bypass_toggles_drawn();
    let rect = header_frames(&slot, None);
    assert!(
        bypass_toggles_drawn() > before,
        "the pane's header draws the radio"
    );
    assert!(!slot.is_bypassed());
    header_frames(&slot, Some(rect.center()));
    assert!(slot.is_bypassed(), "a click bypasses");
    header_frames(&slot, Some(rect.center()));
    assert!(!slot.is_bypassed(), "a second click enables");
}

struct GenericFrame {
    drawn: DrawnRows,
    panel: egui::Rect,
    texts: Vec<(String, egui::Rect)>,
    shapes: Vec<egui::epaint::ClippedShape>,
}

const ACCENT: egui::Color32 = egui::Color32::from_rgb(200, 60, 60);

/// The Generic tab of an instrument in a 460 pt window, inside the plugin visuals.
fn generic_frame(controls: &[effects::EffectControl]) -> GenericFrame {
    let track = crate::audio::TrackHandle::new(1);
    let facts = PluginFacts {
        format: "CLAP",
        version: Some("1.0".into()),
        ..PluginFacts::default()
    };
    let ctx = crate::fonts::context();
    let mut held = false;
    let mut drawn = DrawnRows::default();
    let mut panel = egui::Rect::NOTHING;
    let mut out = None;
    for frame in 0..2 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(460.0, 400.0),
            )),
            time: Some(frame as f64 * 0.05),
            ..Default::default()
        };
        out = Some(ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.scope(|ui| {
                    *ui.visuals_mut() = theme::plugin_visuals(ACCENT);
                    panel = ui.max_rect();
                    drawn = draw_generic_panel(
                        ui,
                        controls,
                        None,
                        &facts,
                        Some((&track, &mut held)),
                        true,
                        None,
                        false,
                        None,
                    );
                });
            });
        }));
    }
    let out = out.unwrap();
    GenericFrame {
        drawn,
        panel,
        texts: texts(&out),
        shapes: out.shapes,
    }
}

fn named(names: &[&str]) -> Vec<effects::EffectControl> {
    probe_controls_from(names.iter().map(|n| (*n, 0.0, 1.0, 0.5)))
}

#[test]
fn a_separator_sits_between_the_facts_line_and_the_parameters() {
    let frame = generic_frame(&named(&["Alpha", "Beta"]));
    let facts = frame
        .texts
        .iter()
        .find(|(t, _)| t.starts_with("CLAP · 1.0"))
        .expect("facts line")
        .1;
    let first_row = frame.drawn.rects[0].name;
    let between = |y: f32| y > facts.bottom() && y < first_row.top();
    let separators: Vec<_> = frame
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.width > 0.0 && points[0].y == points[1].y && between(points[0].y) =>
            {
                Some((points[0].x, points[1].x))
            }
            _ => None,
        })
        .collect();
    assert_eq!(separators.len(), 1, "{separators:?}");
    let (a, b) = separators[0];
    assert!(
        (b - a).abs() >= frame.panel.width() - 1.0,
        "spans the panel: {separators:?} {:?}",
        frame.panel
    );
}

#[test]
fn names_sit_left_and_the_sliders_line_up_at_the_right_edge() {
    let controls = named(&["A", "A much longer parameter name", "Mid name"]);
    let frame = generic_frame(&controls);
    let rects = &frame.drawn.rects;
    assert_eq!(rects.len(), 3);
    let right = frame.panel.right();
    for r in rects {
        assert!(
            (r.name.left() - frame.panel.left()).abs() <= 0.5,
            "name left-aligned: {r:?}"
        );
        assert!(
            (r.column.right() - right).abs() <= 0.5,
            "column flush right: {r:?} vs {right}"
        );
        assert!(r.name.right() <= r.column.left(), "{r:?}");
    }
    let lefts: Vec<f32> = rects.iter().map(|r| r.widget.left()).collect();
    let rights: Vec<f32> = rects.iter().map(|r| r.widget.right()).collect();
    assert!(
        lefts.iter().all(|&x| (x - lefts[0]).abs() <= 0.5),
        "{lefts:?}"
    );
    assert!(
        rights.iter().all(|&x| (x - rights[0]).abs() <= 0.5),
        "{rights:?}"
    );
    assert!((rights[0] - right).abs() <= 1.0, "{rights:?} vs {right}");
}

#[test]
fn a_module_rows_slider_lines_up_with_the_flat_rows() {
    let controls = named(&["Flat", "In module"]);
    controls[1].set_meta(effects::ControlMeta {
        module: Arc::from("Stage"),
        flags: effects::ControlFlags::DEFAULT,
        step_count: 0,
    });
    let frame = generic_frame(&controls);
    let [flat, module] = [frame.drawn.rects[0], frame.drawn.rects[1]];
    assert!(
        module.name.left() > flat.name.left(),
        "indented under its header"
    );
    assert!((module.widget.left() - flat.widget.left()).abs() <= 0.5);
    assert!((module.widget.right() - flat.widget.right()).abs() <= 0.5);
}

/// Every text drawn (facts line, Test Note, module header, names, values) in the plain
/// light grey; the slider handles keep the accent.
#[test]
fn every_text_is_plain_grey_and_only_the_handles_keep_the_accent() {
    let controls = named(&["Flat", "In module"]);
    controls[1].set_meta(effects::ControlMeta {
        module: Arc::from("Stage"),
        flags: effects::ControlFlags::DEFAULT,
        step_count: 0,
    });
    let frame = generic_frame(&controls);
    let grey = theme::plain_text_color();
    let mut seen = Vec::new();
    for shape in &frame.shapes {
        if let egui::Shape::Text(t) = &shape.shape {
            // The keyboard pane's octave labels are the strip's own.
            let text = t.galley.text();
            if text.len() == 2
                && text.starts_with('C')
                && text.ends_with(|c: char| c.is_ascii_digit())
            {
                continue;
            }
            for section in &t.galley.job.sections {
                let color = t.override_text_color.unwrap_or(
                    if section.format.color == egui::Color32::PLACEHOLDER {
                        t.fallback_color
                    } else {
                        section.format.color
                    },
                );
                assert_eq!(color, grey, "{:?} is {color:?}", t.galley.text());
            }
            seen.push(t.galley.text().to_string());
        }
    }
    for wanted in [
        "CLAP · 1.0",
        "Test Note (hold)",
        "Stage",
        "Flat",
        "In module",
        "0.5",
    ] {
        assert!(
            seen.iter().any(|t| t.starts_with(wanted)),
            "{wanted:?} not drawn: {seen:?}"
        );
    }
    let accent_handles = frame
        .shapes
        .iter()
        .filter(|s| matches!(&s.shape, egui::Shape::Circle(c) if c.stroke.color == ACCENT))
        .count();
    assert_eq!(accent_handles, 2, "one accent handle per slider");
}
