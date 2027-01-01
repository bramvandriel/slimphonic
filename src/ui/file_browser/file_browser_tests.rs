//! Test-only: the Browser's own frame: per-tab filters, heading and tab strip, truncating labels, the rename shortcut.

use super::*;

/// Regression test for a real, reported bug: a single shared filter
/// string meant switching Browser tabs carried an unrelated query
/// over (e.g. an Instruments search for "synth" landing on the
/// Samples tab). Each tab must keep its own independent text.
#[test]
fn each_tab_keeps_its_own_independent_filter_text() {
    let mut filters = BrowserFilters::default();
    *filters.get_mut(LeftTab::Samples) = "hihat".to_string();
    *filters.get_mut(LeftTab::Instruments) = "synth".to_string();

    assert_eq!(filters.get(LeftTab::Samples), "hihat");
    assert_eq!(filters.get(LeftTab::Instruments), "synth");
    // Untouched tabs stay empty, not sharing either query.
    assert_eq!(filters.get(LeftTab::Effects), "");
    assert_eq!(filters.get(LeftTab::Clips), "");
}

#[test]
fn editing_one_tabs_filter_never_touches_another_tabs() {
    let mut filters = BrowserFilters::default();
    *filters.get_mut(LeftTab::Samples) = "kick".to_string();
    *filters.get_mut(LeftTab::Clips) = "bassline".to_string();

    filters.get_mut(LeftTab::Samples).clear();

    assert_eq!(filters.get(LeftTab::Samples), "");
    assert_eq!(
        filters.get(LeftTab::Clips),
        "bassline",
        "clearing the Samples tab's filter must not clear the Clips tab's"
    );
}

#[test]
fn the_tab_strip_starts_one_separator_below_the_heading() {
    let ctx = crate::fonts::context();
    let mut out = None;
    let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        egui::Panel::left("file_browser").show_inside(ui, |ui| {
            let (heading, strip) = browser_heading_and_tabs(ui, 0);
            out = Some((heading, strip.responses[0].rect, ui.min_rect()));
        });
    });
    let (heading, tab, used) = out.unwrap();
    assert!(
        heading.height() > 0.0 && heading.width() > 0.0,
        "no heading drawn"
    );
    // The strip starts at the Tracks pane's separator line: item spacing plus half the
    // separator below the heading.
    assert_eq!(
        tab.top() - heading.bottom(),
        3.0 + 3.0,
        "tabs start at the separator line"
    );
    assert_eq!(tab.height(), TAB_STRIP_HEIGHT);
    // Only the shared top pad sits between the pane's top and the heading.
    assert_eq!(
        heading.top() - used.top(),
        crate::ui::widgets::MAIN_PANE_HEADER_TOP_PAD
    );
}

#[test]
fn the_strip_top_is_level_with_the_tracks_separator_line() {
    let ctx = crate::fonts::context();
    let (mut line_y, mut strip_top) = (0.0, 0.0);
    let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        let ctx = &ui.ctx().clone();
        let margin = egui::Margin::same(8);
        egui::Panel::left("file_browser")
            .frame(egui::Frame::side_top_panel(&ctx.global_style()).inner_margin(margin))
            .show_inside(ui, |ui| {
                strip_top = browser_heading_and_tabs(ui, 0).1.responses[0].rect.top();
            });
        egui::CentralPanel::default().show_inside(ui, |ui| {
            line_y = super::super::widgets::main_pane_header(ui, "Tracks", None);
        });
    });
    assert!(
        (line_y - strip_top).abs() <= 0.5,
        "line {line_y}, strip {strip_top}"
    );
}

#[test]
fn the_browser_opens_at_its_default_width() {
    let ctx = crate::fonts::context();
    let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
    let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        app.draw_file_browser(ui);
    });
    let panel = egui::PanelState::load(&ctx, egui::Id::new("file_browser")).unwrap();
    assert_eq!(panel.rect.width(), BROWSER_DEFAULT_WIDTH);
}

#[test]
fn the_filter_box_has_equal_padding_above_and_below() {
    let ctx = crate::fonts::context();
    let (mut above, mut below) = (0.0, 0.0);
    let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let (_, strip) = browser_heading_and_tabs(ui, 0);
            let mut text = String::new();
            let filter = browser_filter_box(ui, &mut text).response;
            above = filter.rect.top() - strip.responses[0].rect.bottom();
            below = ui.cursor().top() - filter.rect.bottom();
        });
    });
    assert!((above - below).abs() <= 0.5, "above {above}, below {below}");
}

mod truncating_label {
    use super::*;

    /// Every `Order::Tooltip` layer currently open, after letting real
    /// tooltip timing (`Style::interaction.tooltip_delay`, 0.5s by
    /// default) actually elapse -- driven with an explicit, advancing
    /// `RawInput::time` rather than a real sleep, so this stays fast and
    /// deterministic. A first frame lays the widget out (rect not yet
    /// known before that); a second frame moves the pointer onto it
    /// (`time_since_last_movement` resets to 0, too soon to show
    /// anything yet); a third, one second later with no further pointer
    /// event, is where a real tooltip actually appears.
    /// A fixed-size, narrow child `Ui` (`ui.set_max_width` alone doesn't
    /// actually constrain a fresh `CentralPanel`'s own wrap width here —
    /// confirmed empirically, not assumed: it kept laying the label out
    /// at ~300px) so `.truncate()` is guaranteed to actually elide the
    /// long test string.
    fn add_in_30px_child(
        ui: &mut egui::Ui,
        add_widget: &impl Fn(&mut egui::Ui) -> egui::Response,
    ) -> egui::Response {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(30.0, 20.0),
        )));
        add_widget(&mut child)
    }

    fn open_tooltip_layer_count(add_widget: impl Fn(&mut egui::Ui) -> egui::Response) -> usize {
        let ctx = crate::fonts::context();
        let mut rect = egui::Rect::NOTHING;
        let _ = crate::headless_frame::run_frame(
            &ctx,
            egui::RawInput {
                time: Some(0.0),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    rect = add_in_30px_child(ui, &add_widget).rect;
                });
            },
        );
        let _ = crate::headless_frame::run_frame(
            &ctx,
            egui::RawInput {
                time: Some(0.0),
                events: vec![egui::Event::PointerMoved(rect.center())],
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    add_in_30px_child(ui, &add_widget);
                });
            },
        );
        let _ = crate::headless_frame::run_frame(
            &ctx,
            egui::RawInput {
                time: Some(1.0),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    add_in_30px_child(ui, &add_widget);
                });
            },
        );
        ctx.memory(|m| {
            m.layer_ids()
                .filter(|l| l.order == egui::Order::Tooltip)
                .count()
        })
    }

    /// Regression test for a real, reported bug: hovering a Browser-pane
    /// sample name showed two stacked tooltip boxes instead of one.
    /// Root cause (confirmed by reading the vendored `egui::Label::ui`
    /// source, not guessed): `egui::Label`'s own `Widget::ui` silently
    /// adds its own `on_hover_text` whenever the layout actually elides
    /// text, so a caller's *own* `.on_hover_text(...)` on a truncated
    /// label stacks a second, separate tooltip `Area` under the first
    /// rather than replacing it. This counts real egui tooltip layers:
    /// `truncating_label` (used at every Samples/Instruments/Effects/
    /// Clips row) opens exactly one when its text elides at a 30px width.
    #[test]
    fn truncating_label_shows_one_tooltip_when_its_text_elides() {
        let long_text = "a_genuinely_long_name_that_must_elide_at_30px.wav";

        let fixed_count = open_tooltip_layer_count(|ui| {
            truncating_label(ui, long_text, egui::Sense::click_and_drag())
                .on_hover_text("richer hover text")
        });
        assert_eq!(
            fixed_count, 1,
            "truncating_label must show exactly one tooltip, even when its \
         text actually elides"
        );
    }

    /// The control for the test above: a widget of our own that hangs two
    /// tooltips on one response does count 2, so a count of 1 above means
    /// something.
    #[test]
    fn the_tooltip_counter_sees_two_stacked_tooltips() {
        let stacked = open_tooltip_layer_count(|ui| {
            ui.label("short")
                .on_hover_text("first")
                .on_hover_text("second")
        });
        assert_eq!(stacked, 2, "two on_hover_text calls stack two tooltips");
    }
}

mod rename {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;
    use crate::InstrumentKind;

    /// A library `Lib` at a fresh temp dir holding `Drums/Sub/kick.wav`
    /// (a real WAV) and `Drums/snare.wav`, placed on a Samples track.
    struct Fixture {
        root: PathBuf,
        drums: PathBuf,
        kick: PathBuf,
    }

    fn fixture(app: &mut SlimphonicApp, name: &str) -> Fixture {
        let root =
            std::env::temp_dir().join(format!("slimphonic_rename_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let drums = root.join("Drums");
        std::fs::create_dir_all(drums.join("Sub")).unwrap();
        let kick = drums.join("Sub").join("kick.wav");
        let wav = temp_wav(&format!("rename_{name}"), 44100, 441);
        std::fs::copy(&wav, &kick).unwrap();
        std::fs::copy(&wav, drums.join("snare.wav")).unwrap();
        let _ = std::fs::remove_file(wav);
        app.sample_libraries = vec![SampleLibrary::new("Lib".into(), root.clone())];
        let idx = app.add_track(InstrumentKind::Sample);
        app.create_sample_instance(idx, &kick, 0.0).unwrap();
        assert_eq!(app.sample_library[0].path, kick);
        Fixture { root, drums, kick }
    }

    /// Every piece of text drawn this frame, with where it was drawn.
    fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    /// One Browser frame `dt` seconds after the last, through the main
    /// window's rename shortcut as `update` runs it.
    fn frame(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        dt: f64,
        modifiers: egui::Modifiers,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Rect)> {
        let input = egui::RawInput {
            // Tall enough that the fixture's library rows sit in the Samples list's visible
            // part below the Project and Online libraries sections.
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 1000.0),
            )),
            time: Some(ctx.input(|i| i.time) + dt),
            modifiers,
            events,
            ..Default::default()
        };
        texts(&frame_shapes(app, ctx, input))
    }

    fn frame_shapes(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        input: egui::RawInput,
    ) -> Vec<egui::epaint::ClippedShape> {
        crate::headless_frame::run_frame(ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            // As `update` does: a key typed into a field belongs to it.
            app.computer_keys.note_text_field(ctx);
            app.handle_rename_shortcut(ctx);
            app.draw_file_browser(ui);
            // What the frame queued behind the busy cursor runs at the start of the next.
            app.run_busy_jobs(ctx);
        })
        .shapes
    }

    /// Where the row whose text ends with `label` was drawn last frame.
    fn row_center(drawn: &[(String, egui::Rect)], label: &str) -> egui::Pos2 {
        drawn
            .iter()
            .find(|(text, _)| text.ends_with(label))
            .unwrap_or_else(|| panic!("{label} is listed: {drawn:?}"))
            .1
            .center()
    }

    fn button(pos: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        }
    }

    /// Presses the row labelled `label`, holds it `hold` seconds and
    /// releases it, with `modifiers` held.
    fn press_row(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        label: &str,
        hold: f64,
        modifiers: egui::Modifiers,
    ) {
        let drawn = frame(app, ctx, 0.0, modifiers, Vec::new());
        let pos = row_center(&drawn, label);
        frame(
            app,
            ctx,
            1.0,
            modifiers,
            vec![egui::Event::PointerMoved(pos)],
        );
        frame(
            app,
            ctx,
            0.05,
            modifiers,
            vec![button(pos, true, modifiers)],
        );
        let steps = (hold / 0.1).ceil() as usize;
        for _ in 0..steps {
            frame(app, ctx, 0.1, modifiers, Vec::new());
        }
        frame(
            app,
            ctx,
            0.05,
            modifiers,
            vec![button(pos, false, modifiers)],
        );
        frame(app, ctx, 0.05, modifiers, Vec::new());
    }

    fn key_events(key: egui::Key, modifiers: egui::Modifiers) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }]
    }

    const RENAME_KEYS: [(egui::Key, egui::Modifiers); 2] = [
        (egui::Key::F2, egui::Modifiers::NONE),
        (egui::Key::R, egui::Modifiers::COMMAND),
    ];

    fn none() -> egui::Modifiers {
        egui::Modifiers::NONE
    }

    fn shift() -> egui::Modifiers {
        egui::Modifiers::SHIFT
    }

    #[test]
    fn renaming_a_sample_folder_moves_every_reference_under_it() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
            let f = fixture(&mut app, "folder_refs");
            let sub = f.drums.join("Sub");
            app.sample_libraries[0].expanded.insert(f.drums.clone());
            app.sample_libraries[0].expanded.insert(sub.clone());
            app.browser_selection.sample = Some(f.kick.clone());

            let perc = app.rename_sample_folder(&f.drums, " Perc ").unwrap();
            assert_eq!(perc, f.root.join("Perc"));
            assert!(perc.is_dir() && !f.drums.exists());
            let moved_kick = perc.join("Sub").join("kick.wav");
            assert!(moved_kick.is_file());
            assert_eq!(app.sample_library[0].path, moved_kick, "the clip follows");
            assert_eq!(app.browser_selection.sample, Some(moved_kick));
            let expanded = &app.sample_libraries[0].expanded;
            assert!(expanded.contains(&perc) && expanded.contains(&perc.join("Sub")));

            // Refused, nothing touched: a taken name, an unusable one, a
            // library root.
            std::fs::create_dir(f.root.join("Taken")).unwrap();
            let err = app.rename_sample_folder(&perc, "Taken").unwrap_err();
            assert!(err.contains("already exists"), "{err}");
            for bad in ["", "a/b", ".."] {
                assert!(app.rename_sample_folder(&perc, bad).is_err(), "{bad:?}");
            }
            assert!(app.rename_sample_folder(&f.root, "Other").is_err());
            assert!(perc.is_dir() && f.root.is_dir());
            let _ = std::fs::remove_dir_all(&f.root);
        });
    }

    /// A renamed file stays the selected row, also after undo, and the arrows go on from it; the
    /// Enter that confirms the name adds no track.
    #[test]
    fn a_renamed_sample_stays_selected() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let f = fixture(&mut app, "stays");
            std::fs::copy(f.drums.join("snare.wav"), f.drums.join("tom.wav")).unwrap();
            app.left_tab = LeftTab::Samples;
            app.browser_active = true;
            app.sample_libraries[0].expanded.insert(f.drums.clone());
            let key = |app: &mut SlimphonicApp, key| {
                frame(app, &ctx, 0.1, none(), key_events(key, none()));
                frame(app, &ctx, 0.1, none(), Vec::new());
            };
            app.browser_selection.sample = Some(f.drums.join("snare.wav"));
            key(&mut app, egui::Key::F2);
            *app.renames.sample_rename.buffer_mut() = "zap.wav".into();
            let tracks = app.tracks.len();
            key(&mut app, egui::Key::Enter);
            let selected = |app: &SlimphonicApp| app.browser_selection.sample.clone().unwrap();
            assert_eq!(selected(&app), f.drums.join("zap.wav"));
            assert_eq!(app.tracks.len(), tracks);
            key(&mut app, egui::Key::ArrowUp);
            assert_eq!(selected(&app), f.drums.join("tom.wav"));
            key(&mut app, egui::Key::ArrowDown);
            app.undo();
            assert_eq!(selected(&app), f.drums.join("snare.wav"));
            let _ = std::fs::remove_dir_all(&f.root);
        });
    }

    /// F2 and Ctrl+R rename the active Browser's selected row: a sample
    /// file and a folder (on disk, references updated), a MIDI clip and
    /// an automation clip. A plugin tab has nothing to rename.
    #[test]
    fn the_rename_shortcut_renames_the_browsers_selected_row() {
        crate::settings::with_temp_config_home(|| {
            for (n, (key, mods)) in RENAME_KEYS.into_iter().enumerate() {
                let ctx = crate::fonts::context();
                let mut app = SlimphonicApp::new(ctx.clone(), None, None);
                let f = fixture(&mut app, &format!("shortcut_{n}"));
                app.left_tab = LeftTab::Samples;
                app.browser_active = true;
                frame(&mut app, &ctx, 0.1, none(), Vec::new());

                // A sample file, on disk.
                let snare = f.drums.join("snare.wav");
                app.browser_selection.sample = Some(snare.clone());
                frame(&mut app, &ctx, 0.1, mods, key_events(key, mods));
                assert!(app.renames.sample_rename.is(&snare), "{key:?}: the file");
                app.renames.sample_rename.finish();
                frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field

                // A folder, on disk, with what's under it.
                app.browser_selection.sample = Some(f.drums.clone());
                frame(&mut app, &ctx, 0.1, mods, key_events(key, mods));
                assert!(
                    app.renames.sample_rename.is(&f.drums),
                    "{key:?}: the folder"
                );
                *app.renames.sample_rename.buffer_mut() = "Perc".into();
                frame(
                    &mut app,
                    &ctx,
                    0.1,
                    none(),
                    key_events(egui::Key::Enter, none()),
                );
                assert!(
                    app.renames.sample_rename.target().is_none(),
                    "{key:?}: committed"
                );
                let moved_kick = f.root.join("Perc").join("Sub").join("kick.wav");
                assert!(moved_kick.is_file(), "{key:?}: renamed on disk");
                assert_eq!(app.sample_library[0].path, moved_kick);

                // A MIDI clip, then an automation clip.
                app.left_tab = LeftTab::Clips;
                let midi = app.create_kept_midi_clip(None);
                app.browser_selection.select_clip(Some(ClipRef::Midi(midi)));
                frame(&mut app, &ctx, 0.1, mods, key_events(key, mods));
                assert!(app.renames.midi_rename.is(&midi), "{key:?}: the MIDI clip");
                app.renames.midi_rename.finish();
                frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
                let automation = app.create_automation_clip(4.0);
                let picked = ClipRef::Automation(automation);
                app.browser_selection.select_clip(Some(picked));
                frame(&mut app, &ctx, 0.1, mods, key_events(key, mods));
                assert!(app.renames.automation_rename.is(&automation), "{key:?}");
                app.renames.automation_rename.finish();
                frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field

                app.left_tab = LeftTab::Instruments;
                assert!(!app.rename_browser_selection());
                let _ = std::fs::remove_dir_all(&f.root);
            }
        });
    }

    /// Ctrl is the selection modifier; on a Browser row it's a plain click:
    /// it selects and never renames.
    #[test]
    fn a_ctrl_click_on_a_browser_row_selects_without_renaming() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let f = fixture(&mut app, "ctrl");
            app.left_tab = LeftTab::Samples;
            let shift = egui::Modifiers::COMMAND;
            app.sample_libraries[0].expanded.insert(f.drums.clone());
            press_row(&mut app, &ctx, "snare.wav", 0.0, shift);
            let snare = f.drums.join("snare.wav");
            assert_eq!(app.browser_selection.sample, Some(snare));
            assert!(app.renames.sample_rename.target().is_none());

            app.left_tab = LeftTab::Clips;
            let midi = app.create_kept_midi_clip(None);
            // Not the default "MIDI", which the group heading also reads.
            let name = "Keys".to_string();
            app.midi_library
                .iter_mut()
                .find(|c| c.id == midi)
                .unwrap()
                .name = name.clone();
            press_row(&mut app, &ctx, &name, 0.0, shift);
            assert_eq!(app.browser_selection.clip(), Some(ClipRef::Midi(midi)));
            assert!(app.renames.midi_rename.target().is_none());

            let automation = app.create_automation_clip(4.0);
            app.automation_library
                .iter_mut()
                .find(|c| c.id == automation)
                .unwrap()
                .name = "Sweep".into();
            press_row(&mut app, &ctx, "Sweep", 0.0, shift);
            let picked = Some(ClipRef::Automation(automation));
            assert_eq!(app.browser_selection.clip(), picked);
            assert!(app.renames.automation_rename.target().is_none());
            let _ = std::fs::remove_dir_all(&f.root);
        });
    }

    /// Two quick presses of the row labelled `label`, one frame apart.
    fn double_click_row(app: &mut SlimphonicApp, ctx: &egui::Context, label: &str) {
        let drawn = frame(app, ctx, 0.0, none(), Vec::new());
        let pos = row_center(&drawn, label);
        frame(app, ctx, 1.0, none(), vec![egui::Event::PointerMoved(pos)]);
        for _ in 0..2 {
            frame(app, ctx, 0.05, none(), vec![button(pos, true, none())]);
            frame(app, ctx, 0.05, none(), vec![button(pos, false, none())]);
        }
        frame(app, ctx, 0.05, none(), Vec::new());
    }

    #[test]
    fn a_double_click_on_a_sample_row_selects_it_and_adds_no_track() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let f = fixture(&mut app, "dbl_no_add");
            app.left_tab = LeftTab::Samples;
            app.sample_libraries[0].expanded.insert(f.drums.clone());
            let before = app.tracks.len();
            double_click_row(&mut app, &ctx, "snare.wav");
            assert_eq!(app.tracks.len(), before);
            assert_eq!(
                app.browser_selection.sample,
                Some(f.drums.join("snare.wav"))
            );
            let _ = std::fs::remove_dir_all(&f.root);
        });
    }

    #[test]
    fn enter_on_a_selected_sample_adds_a_track_with_that_sample() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let f = fixture(&mut app, "enter_adds");
            app.left_tab = LeftTab::Samples;
            app.sample_libraries[0].expanded.insert(f.drums.clone());
            press_row(&mut app, &ctx, "snare.wav", 0.0, none());
            let before = app.tracks.len();
            frame(
                &mut app,
                &ctx,
                0.05,
                none(),
                key_events(egui::Key::Enter, none()),
            );
            assert_eq!(app.tracks.len(), before + 1);
            let _ = std::fs::remove_dir_all(&f.root);
        });
    }

    /// A Browser folder row is its drawn folder, then its name, and a click on it still selects
    /// it and opens it.
    #[test]
    fn a_folder_row_draws_its_icon_before_its_name_and_still_selects_on_click() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let f = fixture(&mut app, "folder_icon");
            app.left_tab = LeftTab::Samples;
            app.sample_libraries[0].expanded.insert(f.drums.clone());

            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 1000.0),
                )),
                ..Default::default()
            };
            let shapes = frame_shapes(&mut app, &ctx, input);
            let drawn = texts(&shapes);
            let name = drawn
                .iter()
                .find(|(text, _)| text.ends_with("Drums"))
                .expect("the folder row is listed")
                .1;
            let mut paths = Vec::new();
            fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
                match shape {
                    egui::Shape::Path(p) => out.push(p.visual_bounding_rect()),
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                    _ => {}
                }
            }
            shapes.iter().for_each(|c| walk(&c.shape, &mut paths));
            let mut icon = egui::Rect::NOTHING;
            for r in paths {
                if r.left() >= name.left()
                    && r.center().x < name.center().x
                    && r.center().y > name.top()
                    && r.center().y < name.bottom()
                    && r.width() > 4.0
                {
                    icon = icon.union(r);
                }
            }
            assert!(
                icon.is_positive(),
                "a folder is drawn at the start of {name:?}"
            );

            press_row(&mut app, &ctx, "Drums", 0.0, none());
            assert_eq!(app.browser_selection.sample, Some(f.drums.clone()));
            assert!(
                !app.sample_libraries[0].expanded.contains(&f.drums),
                "toggled"
            );
        });
    }

    /// The rename click (Shift+click by default) renames every kind of
    /// Browser row: a sample file, a folder, a library's heading (its
    /// display name), a MIDI and an automation clip, and a project sample
    /// clip (the clip popup, above its row).
    #[test]
    fn a_shift_click_renames_every_kind_of_browser_row() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let f = fixture(&mut app, "shift_click");
            app.left_tab = LeftTab::Samples;
            app.sample_libraries[0].expanded.insert(f.drums.clone());

            press_row(&mut app, &ctx, "snare.wav", 0.0, shift());
            assert!(
                app.renames.sample_rename.is(&f.drums.join("snare.wav")),
                "file"
            );
            app.renames.sample_rename.finish();
            frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
            press_row(&mut app, &ctx, "Drums", 0.0, shift());
            assert!(app.renames.sample_rename.is(&f.drums), "folder");
            app.renames.sample_rename.finish();
            frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
            press_row(&mut app, &ctx, "Lib", 0.0, shift());
            assert!(
                app.renames.sample_library_rename.is(&f.root),
                "library heading"
            );
            *app.renames.sample_library_rename.buffer_mut() = "Kits".into();
            frame(&mut app, &ctx, 0.1, none(), Vec::new());
            frame(
                &mut app,
                &ctx,
                0.1,
                none(),
                key_events(egui::Key::Enter, none()),
            );
            assert_eq!(app.sample_libraries[0].name, "Kits", "display name only");
            assert_eq!(
                app.sample_libraries[0].root, f.root,
                "the folder keeps its name"
            );

            app.left_tab = LeftTab::Clips;
            let midi = app.create_kept_midi_clip(None);
            // Not the default "MIDI", which the group heading also reads.
            let name = "Keys".to_string();
            app.midi_library
                .iter_mut()
                .find(|c| c.id == midi)
                .unwrap()
                .name = name.clone();
            press_row(&mut app, &ctx, &name, 0.0, shift());
            assert!(app.renames.midi_rename.is(&midi), "MIDI clip");
            app.renames.midi_rename.finish();
            frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
            let automation = app.create_automation_clip(4.0);
            app.automation_library
                .iter_mut()
                .find(|c| c.id == automation)
                .unwrap()
                .name = "Sweep".into();
            press_row(&mut app, &ctx, "Sweep", 0.0, shift());
            assert!(
                app.renames.automation_rename.is(&automation),
                "automation clip"
            );
            app.renames.automation_rename.finish();
            frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
            app.left_tab = LeftTab::Samples;
            let sample_clip = app.sample_library[0].name.clone();
            press_row(&mut app, &ctx, &sample_clip, 0.0, shift());
            assert_eq!(
                app.renames.clip_rename.target(),
                Some(&ClipRef::Sample(app.sample_library[0].id)),
                "sample clip"
            );
            assert!(app.renames.clip_rename_anchor.is_some(), "above its row");
            let _ = std::fs::remove_dir_all(&f.root);
        });
    }
}

/// A folder holding one file of each kind and a subfolder, removed on drop.
struct MixedFolder(PathBuf);

impl MixedFolder {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_kinds_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for file in ["kick.WAV", "loop.aif", "riff.MID", "Kit.sfz", "notes.txt"] {
            std::fs::write(dir.join(file), "").unwrap();
        }
        Self(dir)
    }

    fn names(paths: &[PathBuf]) -> Vec<String> {
        paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }
}

impl Drop for MixedFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_samples_tab_lists_sounds_and_soundfonts_and_the_clips_tab_midi_files_only() {
    let folder = MixedFolder::new("browser");
    let (dirs, samples) = sample_libraries::read_dir_listing(&folder.0);
    assert_eq!(MixedFolder::names(&dirs), ["sub"]);
    assert_eq!(
        MixedFolder::names(&samples),
        ["kick.WAV", "Kit.sfz", "loop.aif"]
    );

    let browser = FileBrowser {
        current_dir: folder.0.clone(),
    };
    let (dirs, midis) = midi_listing(&browser);
    assert_eq!(MixedFolder::names(&dirs), ["sub"]);
    assert_eq!(MixedFolder::names(&midis), ["riff.MID"]);
}

fn midi_listing(browser: &FileBrowser) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut listed = Default::default();
    let ctx = egui::Context::default();
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        listed = browser.midi_entries(ui);
    });
    listed
}

#[test]
fn every_lister_leaves_a_hidden_file_out() {
    let folder = MixedFolder::new("hidden_listers");
    let preset_id = crate::BUNDLED_DRUMKIT_ID;
    let ext = crate::presets::preset_extension(preset_id);
    for name in [".x.wav", ".x.mid", ".x.sfz", &format!(".x.{ext}")] {
        std::fs::write(folder.0.join(name), "x").unwrap();
    }
    std::fs::create_dir(folder.0.join(".x_dir")).unwrap();
    let browser = FileBrowser {
        current_dir: folder.0.clone(),
    };
    let (sample_dirs, samples) = sample_libraries::read_dir_listing(&folder.0);
    let (midi_dirs, midis) = midi_listing(&browser);
    for (lister, listed) in [
        ("sample folders", sample_dirs),
        ("samples", samples),
        ("midi folders", midi_dirs),
        ("midi", midis),
        (
            "presets",
            crate::presets::listed_presets(preset_id, &folder.0),
        ),
        ("kits", crate::ui::drumkit_ui::kit_files(&folder.0)),
    ] {
        let hidden: Vec<_> = listed
            .iter()
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(".x"))
            .collect();
        assert!(hidden.is_empty(), "{lister} listed {hidden:?}");
    }
}

#[test]
fn the_sample_picker_offers_audio_files_only() {
    let folder = MixedFolder::new("picker");
    let ctx = crate::fonts::context();
    let mut shown = Vec::new();
    crate::settings::with_temp_config_home(|| {
        for frame in 0..2 {
            let input = egui::RawInput {
                time: Some(f64::from(frame) * 0.05),
                ..Default::default()
            };
            let output = crate::headless_frame::run_frame(&ctx, input, |ui| {
                let mut dir = folder.0.clone();
                draw_sample_picker(ui, &mut dir, "kind_test");
            });
            shown.clear();
            for clipped in &output.shapes {
                crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
                    if let egui::Shape::Text(t) = shape {
                        shown.push(t.galley.text().to_string());
                    }
                });
            }
        }
    });
    let lists = |name: &str| shown.iter().any(|t| t.contains(name));
    assert!(lists("kick.WAV") && lists("loop.aif"), "{shown:?}");
    for other in ["riff.MID", "Kit.sfz", "notes.txt"] {
        assert!(!lists(other), "{other} offered: {shown:?}");
    }
}
