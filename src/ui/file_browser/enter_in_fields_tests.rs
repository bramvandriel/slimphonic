//! Test-only: Enter typed in a text field belongs to that field and never adds the Browser's
//! selected row; the Filter box keeps keyboard-only use (arrows, then Enter); Enter on a
//! Samples or an Instruments row is one undo step.

use super::*;
use crate::app_samples::sample_clip_instance_tests::write_test_wav;

type Texts = Vec<(String, egui::Rect)>;

/// A sample library of `snap.wav`, `snare.wav` and `kick.wav` in a temp folder, removed on drop.
struct Rig {
    root: PathBuf,
    app: SlimphonicApp,
    ctx: egui::Context,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "slimphonic_enter_in_fields_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for name in ["snap.wav", "snare.wav", "kick.wav"] {
            write_test_wav(&root.join(name), 44100, 441);
        }
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Samples;
        app.left_tab_prev = LeftTab::Samples;
        app.sample_libraries = vec![SampleLibrary::new("Lib".into(), root.clone())];
        Self { root, app, ctx }
    }

    /// One frame as `update` runs it: the text field noted first, then the Browser, then `after`
    /// (the panes and windows drawn after it).
    fn frame_with(
        &mut self,
        events: Vec<egui::Event>,
        mut after: impl FnMut(&mut SlimphonicApp, &mut egui::Ui),
    ) -> Texts {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 1000.0),
            )),
            time: Some(self.ctx.input(|i| i.time) + 0.05),
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        let output = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.computer_keys.note_text_field(ctx);
            app.draw_file_browser(ui);
            after(app, ui);
            // What the frame queued behind the busy cursor runs at the start of the next.
            app.run_busy_jobs(ctx);
        });
        let mut texts = Vec::new();
        fn walk(shape: &egui::Shape, out: &mut Texts) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        output
            .shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut texts));
        texts
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> Texts {
        self.frame_with(events, |_, _| {})
    }

    /// A press and release at `pos`, then a quiet frame.
    fn click_at(&mut self, pos: egui::Pos2) {
        self.click_at_with(pos, |_, _| {});
    }

    fn click_at_with(
        &mut self,
        pos: egui::Pos2,
        mut after: impl FnMut(&mut SlimphonicApp, &mut egui::Ui),
    ) {
        self.frame_with(vec![egui::Event::PointerMoved(pos)], &mut after);
        self.frame_with(vec![button(pos, true)], &mut after);
        self.frame_with(vec![button(pos, false)], &mut after);
        self.frame_with(Vec::new(), &mut after);
    }

    /// Clicks the row (or hint) whose text ends with `label`, as drawn now.
    fn click(&mut self, label: &str) {
        let drawn = self.frame(Vec::new());
        self.click_at(center_of(&drawn, label));
    }

    /// Clicks the Browser's empty Filter box.
    fn click_filter_box(&mut self) {
        self.click("Filter…");
    }

    fn type_text(&mut self, text: &str) {
        self.frame(vec![egui::Event::Text(text.into())]);
    }

    /// Frames until the Samples index has landed for the applied query.
    fn settle_search(&mut self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            let texts = self.frame(Vec::new());
            let indexing = texts.iter().any(|(t, _)| t.contains("Indexing"));
            if !indexing && !self.app.sample_dir_cache.search.is_indexing() {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "the index finished");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn filter_box_has_the_keyboard(&self) -> bool {
        self.app.computer_keys.text_field_at_frame_start.is_some()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn key(key: egui::Key) -> Vec<egui::Event> {
    vec![egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]
}

fn center_of(drawn: &Texts, label: &str) -> egui::Pos2 {
    drawn
        .iter()
        .find(|(text, _)| text.ends_with(label))
        .unwrap_or_else(|| panic!("{label} is drawn: {drawn:?}"))
        .1
        .center()
}

fn native(app: &SlimphonicApp, name: &str) -> Option<AnyPluginInfo> {
    app.available_plugins
        .iter()
        .find(|p| p.name() == name)
        .cloned()
}

#[test]
fn with_a_sample_selected_enter_in_the_clicked_filter_box_adds_no_track() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("clicked_box");
        rig.click("snare.wav");
        assert_eq!(
            rig.app.browser_selection.sample,
            Some(rig.root.join("snare.wav"))
        );
        rig.click_filter_box();
        assert!(rig.filter_box_has_the_keyboard());
        let before = rig.app.tracks.len();
        rig.frame(key(egui::Key::Enter));
        rig.frame(Vec::new());
        assert_eq!(rig.app.tracks.len(), before, "Enter belongs to the box");
        assert!(
            rig.filter_box_has_the_keyboard(),
            "the box keeps the keyboard when Enter added nothing"
        );
    });
}

#[test]
fn typing_a_query_then_enter_adds_no_track_and_applies_the_query_at_once() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("query_enter");
        rig.click("snare.wav");
        rig.click_filter_box();
        rig.type_text("sn");
        assert_eq!(rig.app.browser_filters.applied(LeftTab::Samples), "");
        let before = rig.app.tracks.len();
        rig.frame(key(egui::Key::Enter));
        assert_eq!(rig.app.browser_filters.applied(LeftTab::Samples), "sn");
        assert_eq!(rig.app.tracks.len(), before);
    });
}

#[test]
fn typing_in_the_filter_box_clears_the_tabs_selection() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("typing_clears");
        rig.click("snare.wav");
        rig.click_filter_box();
        assert!(rig.app.browser_selection.sample.is_some());
        rig.type_text("k");
        assert_eq!(rig.app.browser_selection.sample, None);
    });
}

#[test]
fn typing_then_down_then_enter_adds_the_hit_stepped_to() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("down_enter");
        rig.click_filter_box();
        rig.type_text("sn");
        rig.frame(key(egui::Key::Enter)); // applies the query
        rig.settle_search();
        rig.frame(key(egui::Key::ArrowDown));
        let snap = rig.root.join("snap.wav");
        assert_eq!(rig.app.browser_selection.sample, Some(snap.clone()));
        assert!(rig.filter_box_has_the_keyboard());
        let before = rig.app.tracks.len();
        rig.frame(key(egui::Key::Enter));
        assert_eq!(rig.app.tracks.len(), before + 1, "the hit stepped to");
        let added = &rig.app.tracks[rig.app.tracks.len() - 1].name;
        assert!(
            added.starts_with("snap"),
            "a Sampler with snap.wav: {added}"
        );
    });
}

#[test]
fn down_then_more_typing_then_enter_adds_nothing() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("down_typing");
        rig.click_filter_box();
        rig.type_text("s");
        rig.frame(key(egui::Key::ArrowDown));
        assert!(rig.app.browser_selection.sample.is_some());
        rig.type_text("n");
        let before = rig.app.tracks.len();
        rig.frame(key(egui::Key::Enter));
        rig.frame(Vec::new());
        assert_eq!(rig.app.tracks.len(), before);
    });
}

#[test]
fn with_no_field_focused_enter_on_a_clicked_row_still_adds_it() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("row_after_box");
        // The box had the keyboard; the click on the row takes it away.
        rig.click_filter_box();
        rig.click("snare.wav");
        assert!(!rig.filter_box_has_the_keyboard());
        let before = rig.app.tracks.len();
        rig.frame(key(egui::Key::Enter));
        assert_eq!(rig.app.tracks.len(), before + 1);
    });
}

#[test]
fn enter_in_the_instruments_filter_box_never_adds_the_stale_selection() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("instrument");
        let Some(synth) = native(&rig.app, "Slim Triadic Synth") else {
            eprintln!("skipping: Slim Triadic Synth not scanned");
            return;
        };
        rig.app.left_tab = LeftTab::Instruments;
        rig.frame(Vec::new());
        rig.click_filter_box();
        rig.app.browser_selection.instrument.selected = Some(NavItem::Item(synth));
        let before = rig.app.tracks.len();
        rig.frame(key(egui::Key::Enter));
        rig.frame(Vec::new());
        assert_eq!(rig.app.tracks.len(), before);
        rig.type_text("x");
        assert!(
            rig.app.browser_selection.instrument.selected.is_none(),
            "typing clears"
        );
    });
}

#[test]
fn enter_in_the_clips_filter_box_never_opens_the_stale_selection() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("clip");
        rig.app.left_tab = LeftTab::Clips;
        let midi = rig.app.create_kept_midi_clip(None);
        rig.app.close_piano_roll(midi); // a new clip opens its piano roll
        rig.frame(Vec::new());
        rig.click_filter_box();
        let picked = crate::ClipRef::Midi(midi);
        rig.app.browser_selection.select_clip(Some(picked));
        rig.frame(key(egui::Key::Enter));
        rig.frame(Vec::new());
        let clip = rig.app.midi_library.iter().find(|c| c.id == midi).unwrap();
        assert!(!clip.show_piano_roll, "no piano roll opened");
        rig.type_text("x");
        assert_eq!(rig.app.browser_selection.clip(), None, "typing clears");
    });
}

#[test]
fn enter_in_the_manage_plugins_filter_adds_no_instrument_selected_in_the_browser() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("manager");
        let Some(synth) = native(&rig.app, "Slim Triadic Synth") else {
            eprintln!("skipping: Slim Triadic Synth not scanned");
            return;
        };
        rig.app.left_tab = LeftTab::Instruments;
        let browser_box = center_of(&rig.frame(Vec::new()), "Filter…");
        rig.app.open_plugin_manager();
        let manager = |app: &mut SlimphonicApp, ui: &mut egui::Ui| {
            app.draw_plugin_manager(&ui.ctx().clone());
        };
        // An embedded window draws nothing on its first (sizing) frame.
        rig.frame_with(Vec::new(), manager);
        let drawn = rig.frame_with(Vec::new(), manager);
        let field = drawn
            .iter()
            .find(|(t, r)| t == "Filter…" && r.center() != browser_box)
            .expect("the dialog's filter is drawn")
            .1
            .center();
        rig.click_at_with(field, manager);
        assert!(rig.app.computer_keys.text_field_at_frame_start.is_some());
        // The field may be reached without a click outside the Browser: only the field rule
        // keeps the Enter.
        rig.app.browser_active = true;
        rig.app.browser_selection.instrument.selected = Some(NavItem::Item(synth));
        let before = rig.app.tracks.len();
        rig.frame_with(key(egui::Key::Enter), manager);
        assert_eq!(rig.app.tracks.len(), before);
    });
}

#[test]
fn enter_in_the_new_folder_name_field_adds_no_sample() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("new_folder");
        rig.click("snare.wav");
        rig.app.folder_picker = Some(crate::ui::FolderPicker::choosing_export_folder(&rig.root));
        let picker = |app: &mut SlimphonicApp, ui: &mut egui::Ui| {
            app.draw_folder_picker_window(&ui.ctx().clone());
        };
        rig.frame_with(Vec::new(), picker);
        let drawn = rig.frame_with(Vec::new(), picker);
        let plus = drawn
            .iter()
            .find(|(t, _)| t == "+")
            .expect("the picker's New folder button is drawn")
            .1;
        // The dialog it opens focuses its name field.
        rig.click_at_with(plus.center(), picker);
        rig.frame_with(Vec::new(), picker);
        assert!(rig.app.computer_keys.text_field_at_frame_start.is_some());
        // As above: the field rule alone keeps the Enter.
        rig.app.browser_active = true;
        assert!(rig.app.browser_selection.sample.is_some());
        let before = rig.app.tracks.len();
        rig.frame_with(key(egui::Key::Enter), picker);
        assert_eq!(rig.app.tracks.len(), before);
    });
}

#[test]
fn enter_confirming_a_track_rename_adds_no_sample_selected_in_the_browser() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("track_rename");
        rig.click("snare.wav");
        assert!(rig.app.browser_active);
        let idx = rig.app.add_track(crate::InstrumentKind::Sample);
        let id = rig.app.tracks[idx].id;
        // F2 on a selected track, say: no click leaves the Browser.
        rig.app.renames.track_rename.start(id, "Beat");
        let tracks = |app: &mut SlimphonicApp, ui: &mut egui::Ui| {
            app.refresh_track_layout();
            app.draw_central_panel(ui);
        };
        rig.frame_with(Vec::new(), tracks);
        rig.frame_with(Vec::new(), tracks);
        assert!(rig.app.computer_keys.text_field_at_frame_start.is_some());
        let before = rig.app.tracks.len();
        rig.frame_with(key(egui::Key::Enter), tracks);
        assert!(rig.app.renames.track_rename.target().is_none(), "confirmed");
        assert_eq!(rig.app.tracks.len(), before);
    });
}

#[test]
fn enter_on_a_sample_row_is_one_undo_step() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("row_one_step");
        rig.click("snare.wav");
        let (tracks, steps) = (rig.app.tracks.len(), rig.app.undo.undo_stack.len());
        rig.frame(key(egui::Key::Enter));
        assert_eq!(rig.app.tracks.len(), tracks + 1);
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 1, "one undo step");
        rig.app.undo();
        assert_eq!(
            rig.app.tracks.len(),
            tracks,
            "one Ctrl+Z takes the track away"
        );
    });
}

#[test]
fn enter_on_a_sample_that_does_not_decode_leaves_no_track_and_no_step() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("row_undecodable");
        std::fs::write(rig.root.join("broken.wav"), b"not a wav at all").unwrap();
        rig.frame(Vec::new());
        rig.click("broken.wav");
        let (tracks, steps) = (rig.app.tracks.len(), rig.app.undo.undo_stack.len());
        rig.frame(key(egui::Key::Enter));
        assert_eq!(rig.app.tracks.len(), tracks, "no empty Sampler track");
        assert_eq!(rig.app.undo.undo_stack.len(), steps, "no step");
        assert!(rig.app.undo.redo_stack.is_empty());
        let reason = rig.app.status.text().unwrap_or_default().to_string();
        assert!(reason.contains("broken.wav"), "{reason}");
    });
}

#[test]
fn enter_on_an_instrument_row_is_one_undo_step() {
    settings::with_temp_config_home(|| {
        let mut rig = Rig::new("instrument_one_step");
        if native(&rig.app, "Slim Triadic Synth").is_none() {
            eprintln!("skipping: Slim Triadic Synth not scanned");
            return;
        }
        rig.app.left_tab = LeftTab::Instruments;
        rig.click("Triadic Synth");
        assert!(rig.app.browser_selection.instrument.selected.is_some());
        let (tracks, steps) = (rig.app.tracks.len(), rig.app.undo.undo_stack.len());
        rig.frame(key(egui::Key::Enter));
        assert_eq!(rig.app.tracks.len(), tracks + 1);
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 1, "one undo step");
        rig.app.undo();
        assert_eq!(rig.app.tracks.len(), tracks);
    });
}
