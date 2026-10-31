use super::*;

#[test]
fn a_click_on_the_power_toggle_turns_the_chain_off_and_back_on() {
    let ctx = crate::fonts::context();
    let chain = effects::EffectChain::new();
    let frame = |ctx: &egui::Context| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Filters & Effects");
                chain_power_toggle(ui, &chain, false, None);
            });
        });
    };
    // The pill sits at the row's right end; find it from a first frame.
    let screen = ctx.screen_rect();
    let _ = ctx.run(Default::default(), |ctx| frame(ctx));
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
            let _ = ctx.run(input, |ctx| frame(ctx));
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
    let output = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Filters & Effects");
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
    let pos = egui::pos2(ctx.screen_rect().right() - 20.0, 12.0);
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
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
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
        let warn = ctx.style().visuals.warn_fg_color;
        let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Sampler);
        let source = crate::plugin_source::PluginSource::clap(
            Path::new("/nowhere/Gone.clap"),
            "gone.plugin",
        );
        let plugin = Arc::new(crate::missing_plugin::MissingPlugin::failed(
            &source,
            "Gone",
            crate::app_undo::RemovedEffect {
                params: Vec::new(),
                state: None,
            },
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
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_effect_chain_ui(
                    ui,
                    &chain,
                    &mut None,
                    egui::Color32::WHITE,
                    None,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &[],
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
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                app.draw_central_panel(ctx);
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
