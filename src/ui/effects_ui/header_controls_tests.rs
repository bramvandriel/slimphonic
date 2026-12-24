//! Test-only: the chain power toggle and the effect slot header knobs.

use super::*;
use crate::ui::panel_probe::{probe_controls_from, probe_effect_slot};

#[test]
fn a_click_on_the_power_toggle_turns_the_chain_off_and_back_on() {
    let ctx = crate::fonts::context();
    let chain = effects::EffectChain::new();
    let frame = |ui: &mut egui::Ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("MIDI and Audio Effects");
                chain_power_toggle(ui, &chain, false, None);
            });
        });
    };
    // The pill sits at the row's right end; find it from a first frame.
    let screen = ctx.content_rect();
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| frame(ui));
    let pos = egui::pos2(screen.right() - 20.0, 12.0);
    let click = |pos: egui::Pos2| {
        for pressed in [true, false] {
            let input = egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| frame(ui));
        }
    };
    assert!(chain.is_enabled());
    click(pos);
    assert!(!chain.is_enabled(), "the first click turns it off");
    click(pos);
    assert!(chain.is_enabled(), "the second turns it on");
}

fn toggle_texts(
    ctx: &egui::Context,
    chain: &effects::EffectChain,
    frozen_wet: bool,
) -> Vec<String> {
    fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().to_string()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }
    let output = crate::headless_frame::run_frame(ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("MIDI and Audio Effects");
                chain_power_toggle(ui, chain, frozen_wet, None);
            });
        });
    });
    let mut out = Vec::new();
    for clipped in &output.shapes {
        collect(&clipped.shape, &mut out);
    }
    out
}

#[test]
fn a_track_frozen_with_effects_shows_a_snowflake_in_the_toggles_place_and_a_dry_freeze_keeps_the_toggle(
) {
    let ctx = crate::fonts::context();
    let chain = effects::EffectChain::new();
    let flake = crate::ui::icons::SNOWFLAKE.to_string();
    let _ = toggle_texts(&ctx, &chain, true);
    assert!(toggle_texts(&ctx, &chain, true).contains(&flake));
    assert!(!toggle_texts(&ctx, &chain, false).contains(&flake));

    // A click where the pill would be does not flip the chain, and the
    // chain's own on/off is not touched by the freeze.
    let pos = egui::pos2(ctx.content_rect().right() - 20.0, 12.0);
    for pressed in [true, false] {
        let input = egui::RawInput {
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.horizontal(|ui| chain_power_toggle(ui, &chain, true, None));
            });
        });
    }
    assert!(chain.is_enabled());
}

/// Every text one frame paints, with the colour it was asked to be drawn in.
fn texts_with_colors(out: &egui::FullOutput) -> Vec<(String, Vec<egui::Color32>)> {
    fn collect(shape: &egui::Shape, out: &mut Vec<(String, Vec<egui::Color32>)>) {
        match shape {
            egui::Shape::Text(t) => {
                let mut colors: Vec<egui::Color32> = t
                    .galley
                    .job
                    .sections
                    .iter()
                    .map(|s| s.format.color)
                    .collect();
                colors.extend(t.override_text_color);
                out.push((t.galley.text().to_string(), colors));
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }
    let mut texts = Vec::new();
    for clipped in &out.shapes {
        collect(&clipped.shape, &mut texts);
    }
    texts
}

#[test]
fn the_missing_slot_and_track_name_show_the_warning_and_reason() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let warn = ctx.global_style().visuals.warn_fg_color;
        let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Sampler);
        let source = crate::plugin_source::PluginSource::clap(
            Path::new("/nowhere/Gone.clap"),
            "gone.plugin",
        );
        let plugin = Arc::new(crate::missing_plugin::MissingPlugin::failed(
            &source,
            "Gone",
            Default::default(),
            String::new(),
        ));
        assert!(plugin
            .reason
            .describe()
            .contains("not found at /nowhere/Gone.clap"));
        app.tracks[idx].name = "Lead".to_string();
        app.tracks[idx].slot = crate::InstrumentSlot::Missing {
            plugin: plugin.clone(),
            sample_path: None,
        };
        let chain = effects::EffectChain::new();
        chain.edit(|slots| slots.push(effects::EffectSlot::new_missing(plugin.clone())));
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_effect_chain_ui(
                    ui,
                    &chain,
                    &mut None,
                    egui::Color32::WHITE,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &RowPlugins::of(&[], &Default::default()),
                    None,
                );
            });
        });
        let texts = texts_with_colors(&out);
        let slot_text = |wanted: &str| texts.iter().find(|(t, _)| t == wanted);
        let (_, colors) = slot_text("⚠ Missing").expect("the slot says Missing");
        assert!(colors.contains(&warn), "in the warning colour: {colors:?}");
        assert!(slot_text("⚠ Gone").is_some(), "the slot's name wears the ⚠");

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let out = crate::headless_frame::run_frame(
            &ctx,
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                app.draw_central_panel(ui);
            },
        );
        let texts = texts_with_colors(&out);
        let name = texts
            .iter()
            .find(|(t, _)| t == "⚠ Lead")
            .expect("the track name wears the ⚠");
        assert!(name.1.contains(&warn));
    });
}

fn controls(names: &[&str]) -> Vec<effects::EffectControl> {
    probe_controls_from(names.iter().map(|n| (*n, 0.0, 100.0, 50.0)))
}

#[test]
fn mix_beats_output_and_case_does_not_matter() {
    assert_eq!(
        header_knob_index(&controls(&["Drive", "Output", "Mix"])),
        Some(2)
    );
    assert_eq!(header_knob_index(&controls(&["Drive", "output"])), Some(1));
    assert_eq!(header_knob_index(&controls(&["mIX", "Output"])), Some(0));
}

#[test]
fn a_name_ending_in_mix_and_dry_wet_qualify_but_output_gain_does_not() {
    // Surge XT Effects: "Output Mix" is its wet control.
    assert_eq!(
        header_knob_index(&controls(&["Drive", "Output Gain", "Output Mix"])),
        Some(2)
    );
    assert_eq!(
        header_knob_index(&controls(&["Output Mix", "Mix"])),
        Some(1),
        "a plain Mix beats Output Mix"
    );
    assert_eq!(
        header_knob_index(&controls(&["Drive", "Output Gain", "Dry/Wet"])),
        Some(2)
    );
    assert_eq!(
        header_knob_index(&controls(&["Dry/Wet", "Output"])),
        Some(0),
        "Dry/Wet beats Output"
    );
    assert_eq!(
        header_knob_index(&controls(&["Drive", "Output Gain"])),
        None
    );
    assert_eq!(
        header_knob_index(&controls(&["Remix"])),
        None,
        "no space before Mix"
    );
    assert_eq!(header_knob_index(&[]), None);
}

#[test]
fn a_read_only_or_hidden_control_is_ignored() {
    let list = controls(&["Mix", "Output", "Mix"]);
    let flagged = |clap_flags| effects::ControlMeta {
        module: Arc::from(""),
        flags: effects::ControlFlags::from_clap(clap_flags),
        step_count: 0,
    };
    list[0].set_meta(flagged(clap_abi::CLAP_PARAM_IS_READONLY));
    assert_eq!(header_knob_index(&list), Some(2), "the next Mix");
    list[2].set_meta(flagged(clap_abi::CLAP_PARAM_IS_HIDDEN));
    assert_eq!(header_knob_index(&list), Some(1), "falls back to Output");
}

/// One header row as the pane draws it, `width` wide: the right-aligned controls, the
/// row's height and the container's right edge.
fn header(slot: &effects::EffectSlot, width: f32) -> (HeaderRects, f32, f32) {
    let ctx = crate::fonts::context();
    let mut out = None;
    for frame in 0..2 {
        let input = egui::RawInput {
            time: Some(frame as f64 * 0.05),
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.set_width(width);
                let right = ui.max_rect().right();
                let row = ui.horizontal(|ui| {
                    ui.label("Name");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        draw_header_controls(ui, slot, None)
                    })
                    .inner
                });
                out = Some((row.inner, row.response.rect.height(), right));
            });
        });
    }
    out.unwrap()
}

fn assert_knob_at_the_right_edge(names: &[&str]) {
    let with = probe_effect_slot("Fx", controls(names));
    let (rects, height, right) = header(&with, 150.0);
    let knob = rects.knob.expect("promoted");
    assert!((knob.right() - right).abs() <= 1.0, "{knob:?} vs {right}");
    assert!(
        rects.bypass.right() <= knob.left(),
        "{:?} {knob:?}",
        rects.bypass
    );
    assert!(knob.left() - rects.bypass.right() <= 8.0, "directly left");
    assert_eq!(knob.height(), KnobSize::S.px());
    let without = probe_effect_slot("Fx", controls(&["Drive"]));
    let (plain, plain_height, _) = header(&without, 150.0);
    assert!(plain.knob.is_none());
    assert_eq!(height, plain_height, "the header's height is unchanged");
    assert!(
        (plain.bypass.right() - right).abs() <= 1.0,
        "bypass alone sits flush right"
    );
}

#[test]
fn mix_sits_at_the_right_edge_with_bypass_left_of_it() {
    assert_knob_at_the_right_edge(&["Drive", "Mix"]);
}

#[test]
fn output_alone_is_promoted_too() {
    assert_knob_at_the_right_edge(&["Drive", "Output"]);
}

#[test]
fn the_generic_list_drops_the_promoted_control() {
    let list = controls(&["Drive", "Mix", "Output"]);
    let promoted = header_knob_index(&list);
    let ctx = crate::fonts::context();
    let mut drawn = DrawnRows::default();
    let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            drawn = generic_control_list(ui, &list, &|i| promoted == Some(i), None, false);
        });
    });
    let indices: Vec<usize> = drawn.rows.iter().map(|(i, _)| *i).collect();
    assert_eq!(indices, [0, 2], "Mix is in the header, Output stays");
}

#[test]
fn a_bundled_panel_still_finds_the_promoted_control_by_name() {
    // Compressor, Delay, Reverb, Saturation and Wummsgeber draw their own Mix through
    // `find_control`; the header takes no control away from them.
    let slot = probe_effect_slot("Compressor", controls(&["Mix"]));
    assert_eq!(header_knob_index(&slot.controls), Some(0));
    assert!(effects::find_control(&slot.controls, "Mix").is_some());
}

/// Every text of the bottom pane's frame, with its row's y.
fn pane_texts(app: &mut crate::SlimphonicApp, ctx: &egui::Context) -> Vec<(String, f32)> {
    let mut found = Vec::new();
    for time in [1.0, 1.05] {
        let input = egui::RawInput {
            time: Some(time),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(ctx, input, |ui| {
            app.with_main_window_edits(&ui.ctx().clone(), |app| app.draw_bottom_panel(ui));
        });
        found.clear();
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    found.push((t.galley.text().to_string(), t.pos.y));
                }
            });
        }
    }
    found
}

fn latency_slot(frames: u32) -> Arc<effects::EffectSlot> {
    let slot = probe_effect_slot("Probe", Vec::new());
    slot.latency.store(frames, Ordering::Relaxed);
    slot
}

fn latency_header(app: &mut crate::SlimphonicApp, ctx: &egui::Context) -> String {
    let texts = pane_texts(app, ctx);
    let (text, _) = texts
        .iter()
        .find(|(t, _)| t.starts_with("Latency: "))
        .expect("the header reads a latency");
    text.clone()
}

#[test]
fn the_header_reads_the_effect_chains_latency_and_keeps_it_through_a_bypass_and_a_removal() {
    let ctx = crate::fonts::context();
    let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
    let idx = app.add_track(crate::InstrumentKind::TriadicSynth);
    app.select_track(idx);
    assert_eq!(latency_header(&mut app, &ctx), "Latency: 0 ms");
    let chain = app.tracks[idx].track.clone();
    let slot = latency_slot(480);
    chain.effects.edit(|slots| slots.push(slot.clone()));
    assert_eq!(latency_header(&mut app, &ctx), "Latency: 10.0 ms");
    slot.set_bypassed(true);
    assert_eq!(latency_header(&mut app, &ctx), "Latency: 10.0 ms", "bypass");
    chain.effects.set_enabled(false);
    assert_eq!(latency_header(&mut app, &ctx), "Latency: 10.0 ms", "off");
    chain.effects.edit(|slots| slots.clear());
    assert_eq!(latency_header(&mut app, &ctx), "Latency: 0 ms");
}

#[test]
fn a_midi_effects_latency_counts_and_only_the_two_effect_chains_are_summed() {
    let ctx = crate::fonts::context();
    let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
    let idx = app.add_track(crate::InstrumentKind::TriadicSynth);
    app.select_track(idx);
    let chain = app.tracks[idx].track.clone();
    chain.midi_effects.edit(|s| s.push(latency_slot(240)));
    chain.effects.edit(|s| s.push(latency_slot(480)));
    assert_eq!(latency_header(&mut app, &ctx), "Latency: 15.0 ms");
}

#[test]
fn the_header_keeps_one_row_at_the_panes_narrowest() {
    let ctx = crate::fonts::context();
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.set_max_width(520.0);
            let chain = effects::EffectChain::new();
            chain_header(
                ui,
                "Master",
                12.3,
                ("(none)", "Speakers"),
                &chain,
                (false, None),
                egui::Color32::GRAY,
            );
        });
    });
    let mut ys = Vec::new();
    for s in &out.shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                ys.push(t.pos.y.round());
            }
        });
    }
    assert!(ys.len() == 5 && ys.iter().all(|y| *y == ys[0]), "{ys:?}");
}

#[test]
fn a_masters_header_reads_its_latency_without_a_hover_and_its_name_as_bright_as_the_title() {
    let ctx = crate::fonts::context();
    let mut texts = Vec::new();
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let chain = effects::EffectChain::new();
            chain_header(
                ui,
                "Master",
                12.34,
                ("(none)", "Speakers"),
                &chain,
                (false, None),
                egui::Color32::GRAY,
            );
        });
    });
    for s in &out.shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                texts.push(t.galley.text().to_string());
            }
        });
    }
    assert!(texts.contains(&"Latency: 12.3 ms".to_string()), "{texts:?}");
    let colours = texts_with_colors(&out);
    let of = |wanted: &str| &colours.iter().find(|(t, _)| t == wanted).unwrap().1;
    assert_eq!(of("Master"), of("MIDI and Audio Effects"));
    assert_ne!(of("Master"), of("Latency: 12.3 ms"));
}

/// The colour the header's power glyph is painted in.
fn power_glyph_color(chain: &effects::EffectChain, accent: egui::Color32) -> egui::Color32 {
    let ctx = crate::fonts::context();
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            chain_header(ui, "T", 0.0, ("", ""), chain, (false, None), accent);
        });
    });
    let mut color = None;
    for s in &out.shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Path(path) = shape {
                if let egui::epaint::ColorMode::Solid(c) = path.stroke.color {
                    color = Some(c);
                }
            }
        });
    }
    color.expect("the power glyph is drawn")
}

#[test]
fn the_chain_toggle_is_on_in_the_slots_accent_and_the_daw_accent_on_master() {
    let ctx = crate::fonts::context();
    let visuals = ctx.global_style().visuals.clone();
    let red = egui::Color32::from_rgb(200, 30, 30);
    let chain = effects::EffectChain::new();
    let slots_on = crate::ui::effects_ui::chain_pane::slot_look(false, red, &visuals).knob_accent;
    assert_eq!(power_glyph_color(&chain, red), slots_on);
    let master = effect_owner_accent(None, &visuals);
    assert_eq!(master, visuals.selection.bg_fill);
    assert_eq!(power_glyph_color(&chain, master), visuals.selection.bg_fill);
    chain.set_enabled(false);
    assert_eq!(power_glyph_color(&chain, red), visuals.weak_text_color());
}
