use super::*;
use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::midi_generator::GeneratorKind;
use crate::name_color;
use crate::InstrumentKind;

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

fn frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Rect)> {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| app.draw_file_browser(ui));
    texts(&output.shapes)
}

/// Right-clicks the Clips-tab row labelled `name`; returns every
/// text the next frame draws (the open menu's entries among them).
fn right_click_row(app: &mut SlimphonicApp, name: &str) -> Vec<String> {
    let ctx = crate::fonts::context();
    let drawn = frame(app, &ctx, Vec::new());
    let (_, rect) = drawn
        .iter()
        .find(|(text, _)| text == name)
        .unwrap_or_else(|| panic!("{name} is listed"))
        .clone();
    let pos = rect.center();
    let press = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, &ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
    frame(app, &ctx, vec![press(false)]);
    frame(app, &ctx, Vec::new())
        .into_iter()
        .map(|(text, _)| text)
        .collect()
}

/// The Samples tab's Project section lists the sample clips; right-clicking a sample clip
/// (Samples tab) offers "Rename" and "Delete", an automation clip (Clips tab) "Delete", a MIDI
/// clip Clone; none offers a colour.
#[test]
fn library_clip_menus_in_the_browser_offer_no_colour() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.left_tab = LeftTab::Clips;
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    let midi_id = app.create_kept_midi_clip(Some(synth));
    app.midi_library[0].name = "Keys".into();
    let samples = app.add_track(InstrumentKind::Sample);
    let path = temp_wav("browser_clip_menu", 44100, 4410);
    app.create_sample_instance(samples, &path, 0.0);
    app.sample_library[0].name = "Kick".into();
    let automation = app.add_automation_track();
    let clip_id = app.create_automation_clip(4.0);
    app.create_automation_instance(automation, clip_id, 0.0);
    app.automation_library[0].name = "Sweep".into();

    app.left_tab = LeftTab::Samples;
    let shown = right_click_row(&mut app, "Kick");
    assert!(shown.iter().any(|t| t == "Rename"), "Kick: {shown:?}");
    app.left_tab = LeftTab::Clips;
    let shown = right_click_row(&mut app, "Sweep");
    assert!(shown.iter().any(|t| t == "Delete"), "{shown:?}");
    let shown = right_click_row(&mut app, "Keys");
    assert!(!shown.iter().any(|t| t == "Change color"), "{shown:?}");
    assert!(shown.iter().any(|t| t == "Clone"), "{shown:?}");
    assert!(app.midi_library.iter().any(|c| c.id == midi_id));
    let _ = std::fs::remove_file(path);
}

/// A click on a Project sample selects it, as a click on a library file
/// does (and previews it, which needs an audio device).
#[test]
fn a_click_on_a_project_sample_selects_it() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.left_tab = LeftTab::Samples;
    let samples = app.add_track(InstrumentKind::Sample);
    let path = temp_wav("browser_project_click", 44100, 4410);
    app.create_sample_instance(samples, &path, 0.0);
    app.sample_library[0].name = "Kick".into();
    let ctx = crate::fonts::context();
    let drawn = frame(&mut app, &ctx, Vec::new());
    let pos = drawn
        .iter()
        .find(|(t, _)| t == "Kick")
        .expect("listed")
        .1
        .center();
    let press = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(pos), press(true)],
    );
    frame(&mut app, &ctx, vec![press(false)]);
    assert_eq!(
        app.browser_selection.sample.as_deref(),
        Some(path.as_path())
    );
    let _ = std::fs::remove_file(path);
}

/// A left click on the row drawn as `label` (tab already chosen); the frames of a press and a
/// release.
fn click_row(app: &mut SlimphonicApp, ctx: &egui::Context, label: &str) {
    let drawn = frame(app, ctx, Vec::new());
    let pos = drawn
        .iter()
        .find(|(t, _)| t.ends_with(label))
        .unwrap_or_else(|| panic!("{label} is listed: {drawn:?}"))
        .1
        .center();
    let press = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
    frame(app, ctx, vec![press(false)]);
}

/// A Samples tab with one Project sample "Kick" and a library `Lib` holding `tom.wav`, with
/// `tool` chosen; returns the app, the project sample's file and the library root to remove.
fn paint_rig(tool: crate::ui::widgets::EditTool) -> (SlimphonicApp, PathBuf, PathBuf) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.left_tab = LeftTab::Samples;
    app.tracks_view.tool = tool;
    let samples = app.add_track(InstrumentKind::Sample);
    let path = temp_wav("browser_paint_brush", 44100, 4410);
    app.create_sample_instance(samples, &path, 0.0);
    app.sample_library[0].name = "Kick".into();
    app.loaded_clip = None;
    // One folder per rig: the two paint tests run in parallel, and one removing its folder
    // emptied the other's library.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root =
        std::env::temp_dir().join(format!("slimphonic_paint_brush_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::copy(&path, root.join("tom.wav")).unwrap();
    app.sample_libraries = vec![SampleLibrary::new("Lib".into(), root.clone())];
    (app, path, root)
}

#[test]
fn in_paint_a_click_on_a_project_sample_loads_the_brush_and_still_selects_it() {
    let (mut app, path, root) = paint_rig(crate::ui::widgets::EditTool::Paint);
    let ctx = crate::fonts::context();
    let id = app.sample_library[0].id;
    click_row(&mut app, &ctx, "Kick");
    let brush = app.loaded_clip.as_ref().expect("the brush is loaded");
    assert!(matches!(brush.clip, ClipRef::Sample(s) if s == id));
    assert_eq!(
        app.browser_selection.sample.as_deref(),
        Some(path.as_path()),
        "selected (and previewed) as before"
    );
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(path);
}

#[test]
fn in_paint_a_click_on_a_library_file_or_in_edit_on_a_project_row_leaves_the_brush_empty() {
    let ctx = crate::fonts::context();
    let (mut app, path, root) = paint_rig(crate::ui::widgets::EditTool::Paint);
    // The library's listing fills in on a background thread.
    for _ in 0..50 {
        if frame(&mut app, &ctx, Vec::new())
            .iter()
            .any(|(t, _)| t.ends_with("tom.wav"))
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    click_row(&mut app, &ctx, "tom.wav");
    assert!(app.loaded_clip.is_none(), "a library file is no brush");
    app.tracks_view.tool = crate::ui::widgets::EditTool::Edit;
    app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Sample(1)));
    click_row(&mut app, &ctx, "Kick");
    assert!(
        app.loaded_clip.is_none(),
        "Edit unloads on any Browser click"
    );
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(path);
}

#[test]
fn in_paint_a_click_on_a_clips_tab_midi_clip_loads_the_brush() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.left_tab = LeftTab::Clips;
    app.tracks_view.tool = crate::ui::widgets::EditTool::Paint;
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    let midi_id = app.create_kept_midi_clip(Some(synth));
    app.midi_library[0].name = "Keys".into();
    app.loaded_clip = None;
    click_row(&mut app, &crate::fonts::context(), "Keys");
    let brush = app.loaded_clip.as_ref().expect("the brush is loaded");
    assert!(matches!(brush.clip, ClipRef::Midi(m) if m == midi_id));
}

fn app_with_a_generator_clip() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.left_tab = LeftTab::Clips;
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    assert_eq!(app.midi_library[0].id, id);
    app
}

const SCHRITTMACHER_TEMPLATE: &str = "Schrittmacher (for MIDI)";
const LFO_TEMPLATE: &str = "LFO-macher (for automation)";

#[test]
fn the_clips_tab_draws_project_midi_then_automation_then_generators() {
    let mut app = app_with_a_generator_clip();
    let ctx = crate::fonts::context();
    let drawn = frame(&mut app, &ctx, Vec::new());
    let y_of = |label: &str| {
        drawn
            .iter()
            .find(|(t, _)| t == label)
            .unwrap_or_else(|| panic!("{label} is drawn: {drawn:?}"))
            .1
            .top()
    };
    let (midi, generators, automation) = (
        y_of("Project MIDI"),
        y_of("Generators"),
        y_of("Project automation"),
    );
    assert!(midi < automation && automation < generators);
    assert!(generators < y_of("Browse for more"));
    // Both templates sit under the one heading.
    let (schritt, lfo) = (y_of(SCHRITTMACHER_TEMPLATE), y_of(LFO_TEMPLATE));
    assert!(generators < schritt && schritt < lfo);
    // A configured Schrittmacher is a MIDI clip: it lists under MIDI, once.
    let clip = y_of("Schrittmacher 1");
    assert!(midi < clip && clip < automation);
    assert_eq!(
        drawn.iter().filter(|(t, _)| t == "Schrittmacher 1").count(),
        1
    );
    assert!(!drawn.iter().any(|(t, _)| t == "MIDI generators"));
}

#[test]
fn the_filter_finds_a_generator_clip_and_keeps_the_templates() {
    let mut app = app_with_a_generator_clip();
    let ctx = crate::fonts::context();
    app.browser_filters.get_mut(LeftTab::Clips).push_str("zzz");
    let drawn = frame(&mut app, &ctx, Vec::new());
    for template in [SCHRITTMACHER_TEMPLATE, LFO_TEMPLATE] {
        assert!(drawn.iter().any(|(t, _)| t == template), "{drawn:?}");
    }
    assert!(
        !drawn.iter().any(|(t, _)| t.ends_with("Schrittmacher 1")),
        "{drawn:?}"
    );
    app.browser_filters.get_mut(LeftTab::Clips).clear();
    app.browser_filters
        .get_mut(LeftTab::Clips)
        .push_str("schritt");
    let drawn = frame(&mut app, &ctx, Vec::new());
    assert!(
        drawn.iter().any(|(t, _)| t.ends_with("Schrittmacher 1")),
        "{drawn:?}"
    );
    assert!(
        drawn.iter().any(|(t, _)| t == SCHRITTMACHER_TEMPLATE),
        "{drawn:?}"
    );
}

#[test]
fn a_template_row_has_no_rename_or_delete_and_a_generator_clip_has_both() {
    let mut app = app_with_a_generator_clip();
    let shown = right_click_row(&mut app, SCHRITTMACHER_TEMPLATE);
    for entry in ["Rename", "Delete", "Clone"] {
        assert!(!shown.iter().any(|t| t == entry), "{entry}: {shown:?}");
    }
    let shown = right_click_row(&mut app, "Schrittmacher 1");
    for entry in ["Rename", "Delete", "Clone"] {
        assert!(shown.iter().any(|t| t == entry), "{entry}: {shown:?}");
    }
}

#[test]
fn dragging_a_template_starts_a_new_generator_drag() {
    let mut app = app_with_a_generator_clip();
    let ctx = crate::fonts::context();
    let drawn = frame(&mut app, &ctx, Vec::new());
    let rect = drawn
        .iter()
        .find(|(t, _)| t == SCHRITTMACHER_TEMPLATE)
        .unwrap()
        .1;
    let start = rect.center();
    let press = |pressed| egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(start), press(true)],
    );
    for step in 1..=4 {
        let pos = start + egui::vec2(20.0 * step as f32, 0.0);
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
    }
    assert!(matches!(
        app.dragging,
        Some(DragPayload::NewGenerator(GeneratorKind::Schrittmacher))
    ));
}

#[test]
fn a_right_button_drag_over_a_template_picks_nothing_up() {
    let mut app = app_with_a_generator_clip();
    let ctx = crate::fonts::context();
    let drawn = frame(&mut app, &ctx, Vec::new());
    let start = drawn
        .iter()
        .find(|(t, _)| t == SCHRITTMACHER_TEMPLATE)
        .unwrap()
        .1
        .center();
    let press = |pressed| egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(start), press(true)],
    );
    for step in 1..=4 {
        let pos = start + egui::vec2(20.0 * step as f32, 0.0);
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
    }
    assert!(app.dragging.is_none());
}

#[test]
fn dragging_the_lfo_template_starts_a_new_lfo_macher_drag() {
    let mut app = app_with_a_generator_clip();
    let ctx = crate::fonts::context();
    let drawn = frame(&mut app, &ctx, Vec::new());
    let start = drawn
        .iter()
        .find(|(t, _)| t == LFO_TEMPLATE)
        .unwrap()
        .1
        .center();
    let press = |pressed| egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(start), press(true)],
    );
    for step in 1..=4 {
        let pos = start + egui::vec2(20.0 * step as f32, 0.0);
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
    }
    assert!(matches!(app.dragging, Some(DragPayload::NewLfoMacher)));
}

#[test]
fn a_generated_automation_clip_lists_under_automation_with_the_glyph() {
    let mut app = app_with_a_generator_clip();
    let id = app.create_generated_automation_clip(Default::default());
    let name = app
        .automation_library
        .iter()
        .find(|c| c.id == id)
        .unwrap()
        .name
        .clone();
    let ctx = crate::fonts::context();
    let drawn = frame(&mut app, &ctx, Vec::new());
    let y_of = |label: &str| drawn.iter().find(|(t, _)| t == label).unwrap().1.top();
    assert!(
        y_of("Project automation") < y_of(&name),
        "listed under Project automation"
    );
    // The drop and double-click texts are the plain automation row's.
    let shown = right_click_row(&mut app, &name);
    assert!(shown.iter().any(|t| t == "Delete"), "{shown:?}");
}

#[test]
fn arrow_down_from_the_last_project_midi_clip_lands_on_the_first_automation_clip() {
    let mut app = app_with_a_generator_clip();
    let ctx = crate::fonts::context();
    let auto = app.create_automation_clip(4.0);
    app.browser_active = true;
    let midi = ClipRef::Midi(app.midi_library[0].id);
    app.browser_selection.select_clip(Some(midi));
    frame(&mut app, &ctx, Vec::new());
    let down = egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&mut app, &ctx, vec![down]);
    let auto = ClipRef::Automation(auto);
    assert_eq!(app.browser_selection.clip(), Some(auto));
}

/// The whole tab scrolls, so rows below a long MIDI list are reached by the keys and shown.
#[test]
fn a_long_midi_list_scrolls_with_the_whole_tab() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.left_tab = LeftTab::Clips;
    app.browser_active = true;
    for _ in 0..60 {
        app.create_kept_midi_clip(None);
    }
    let auto = app.create_automation_clip(4.0);
    app.automation_library[0].name = "Sweep".into();
    let ctx = crate::fonts::context();
    let last = ClipRef::Midi(app.midi_library[59].id);
    app.browser_selection.select_clip(Some(last));
    frame(&mut app, &ctx, Vec::new());
    let down = egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&mut app, &ctx, vec![down]);
    assert_eq!(
        app.browser_selection.clip(),
        Some(ClipRef::Automation(auto))
    );
    // The scroll eases in over some frames.
    let shown = (0..60).map(|_| frame(&mut app, &ctx, Vec::new())).last();
    let sweep = shown
        .into_iter()
        .flatten()
        .find(|(text, _)| text == "Sweep");
    let (_, rect) = sweep.expect("the automation row is drawn");
    assert!(rect.bottom() <= 700.0, "scrolled into view: {rect:?}");
}

/// Enter, Right and Left on a folder, below a long MIDI list, show what they select.
#[test]
fn going_into_or_out_of_a_folder_scrolls_to_the_new_selection() {
    let dir = test_tmp::TestDir::new("clips-folder-scroll");
    let sub = dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("inner.mid"), b"").unwrap();
    for (pressed, start, shown) in [
        (egui::Key::Enter, dir.path(), "inner.mid"),
        (egui::Key::ArrowRight, dir.path(), "inner.mid"),
        (egui::Key::ArrowLeft, sub.as_path(), "sub"),
    ] {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.left_tab = LeftTab::Clips;
        app.browser_active = true;
        for _ in 0..60 {
            app.create_kept_midi_clip(None);
        }
        app.midi_browser.current_dir = start.to_path_buf();
        let folder = (pressed != egui::Key::ArrowLeft).then(|| ClipsNavItem::Dir(sub.clone()));
        app.browser_selection.clips.selected = folder;
        let ctx = crate::fonts::context();
        frame(&mut app, &ctx, Vec::new());
        let key = egui::Event::Key {
            key: pressed,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, &ctx, vec![key]);
        let last = (0..60).map(|_| frame(&mut app, &ctx, Vec::new())).last();
        let row = last.into_iter().flatten().find(|(t, _)| t.ends_with(shown));
        let bottom = row.map(|(_, rect)| rect.bottom());
        assert!(
            bottom.is_some_and(|b| b <= 700.0),
            "{pressed:?}: {bottom:?}"
        );
    }
}

/// Tempo and adjustment clips list apart under "Tempo clips", an adjustment as "<name> (adj)".
#[test]
fn tempo_and_adjustment_clips_list_under_tempo_clips() {
    use crate::automation::{ADJUSTMENT_CLIP, TEMPO_CLIP};
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.left_tab = LeftTab::Clips;
    let knob = app.push_library_automation_clip(Vec::new(), 4.0);
    let tempo = app.push_library_automation_clip(Vec::new(), 4.0);
    let adj = app.push_library_automation_clip(Vec::new(), 4.0);
    for (id, kind, name) in [
        (tempo, TEMPO_CLIP, "Ritardando"),
        (adj, ADJUSTMENT_CLIP, "Fermata"),
    ] {
        let clip = app
            .automation_library
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap();
        (clip.domain, clip.mode) = kind;
        clip.name = name.to_string();
    }
    let ctx = crate::fonts::context();
    frame(&mut app, &ctx, Vec::new());
    let drawn = frame(&mut app, &ctx, Vec::new());
    let y = |text: &str| {
        drawn
            .iter()
            .find(|(t, _)| t == text)
            .unwrap_or_else(|| panic!("{text} is drawn"))
            .1
            .top()
    };
    let knob_name = app
        .automation_library
        .iter()
        .find(|c| c.id == knob)
        .unwrap()
        .name
        .clone();
    assert!(y(&knob_name) < y("Tempo clips"));
    assert!(y("Tempo clips") < y("Ritardando"));
    assert!(y("Ritardando") < y("Fermata (adj)"), "creation order");
}

/// The colour the Clips tab gives `clip`'s dot.
fn dot_of(app: &SlimphonicApp, clip: ClipRef) -> egui::Color32 {
    let mut out = egui::Color32::TRANSPARENT;
    let _ = crate::headless_frame::run_frame(
        &crate::fonts::context(),
        egui::RawInput::default(),
        |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                out = placed_clip_color(ui, &app.tracks, &app.tempo_row.instances, clip);
            });
        },
    );
    out
}

/// A clip of every kind placed on two tracks takes the first track's colour, follows its
/// changes, and is grey while unplaced.
#[test]
fn a_clip_of_any_kind_takes_its_first_tracks_colour_and_is_grey_unplaced() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let wav = temp_wav("dot_colours", 44100, 4410);
    let pairs = [
        [
            app.add_track(InstrumentKind::Sample),
            app.add_track(InstrumentKind::Sample),
        ],
        [
            app.add_empty_instrument_track(),
            app.add_empty_instrument_track(),
        ],
        [app.add_automation_track(), app.add_automation_track()],
    ];
    let midi = app.create_kept_midi_clip(None);
    let auto = app.create_automation_clip(4.0);
    let mut sample = None;
    // Placed on the second track first: the list's order decides, not the placement's.
    for track in [pairs[0][1], pairs[0][0]] {
        sample = sample.or(app.create_sample_instance(track, &wav, 0.0));
    }
    for track in [pairs[1][1], pairs[1][0]] {
        app.create_midi_instance(track, midi, 0.0);
    }
    for track in [pairs[2][1], pairs[2][0]] {
        app.create_automation_instance(track, auto, 0.0);
    }
    let _ = std::fs::remove_file(wav);
    let clips = [
        ClipRef::Sample(sample.expect("a sample clip")),
        ClipRef::Midi(midi),
        ClipRef::Automation(auto),
    ];
    let (a, b) = (
        name_color::swatch_color(1, 2),
        name_color::swatch_color(4, 3),
    );
    for clip in clips {
        let first = app
            .tracks
            .iter()
            .position(|t| t.places(clip))
            .expect("placed");
        app.set_track_color(first, Some(a));
        assert_eq!(
            dot_of(&app, clip),
            a,
            "{clip:?}: the first track in the list"
        );
        app.set_track_color(first, Some(b));
        assert_eq!(
            dot_of(&app, clip),
            b,
            "{clip:?}: follows the track's colour"
        );
    }
    let grey = egui::Visuals::dark().widgets.inactive.bg_fill;
    let unplaced = app.create_automation_clip(4.0);
    assert_eq!(dot_of(&app, ClipRef::Automation(unplaced)), grey);
}

#[test]
fn a_tempo_clip_is_the_daw_accent_in_the_clips_tab() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let id = app.push_library_automation_clip(Vec::new(), 4.0);
    app.automation_library[0].domain = crate::automation::ClipDomain::Tempo;
    assert!(app.place_automation_instance(&crate::lane_owner::LaneOwner::TempoRow, id, 0.0));
    assert_eq!(
        dot_of(&app, ClipRef::Automation(id)),
        crate::theme::palette().daw_accent
    );
}

/// A temp project folder, removed on drop.
struct SortRig(PathBuf);

impl SortRig {
    fn new(name: &str) -> SortRig {
        let dir = std::env::temp_dir().join(format!("slim_sort_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        SortRig(dir)
    }
}

impl Drop for SortRig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An app on the Clips tab whose MIDI and Automation libraries were created out of name order.
fn app_with_unsorted_clips() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.left_tab = LeftTab::Clips;
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    for name in ["Beta", "Alpha", "Clip 10", "Clip 9"] {
        app.create_kept_midi_clip(Some(synth));
        app.midi_library.last_mut().unwrap().name = name.into();
    }
    for name in ["Zed", "Aye"] {
        app.create_automation_clip(4.0);
        app.automation_library.last_mut().unwrap().name = name.into();
    }
    app
}

fn midi_names(app: &SlimphonicApp) -> Vec<&str> {
    app.midi_library.iter().map(|c| c.name.as_str()).collect()
}

fn automation_names(app: &SlimphonicApp) -> Vec<&str> {
    app.automation_library
        .iter()
        .map(|c| c.name.as_str())
        .collect()
}

/// The names in the order the rows are drawn, top to bottom.
fn drawn_order(app: &mut SlimphonicApp, names: &[&str]) -> Vec<String> {
    let ctx = crate::fonts::context();
    let mut found: Vec<(String, f32)> = frame(app, &ctx, Vec::new())
        .into_iter()
        .filter(|(t, _)| names.contains(&t.as_str()))
        .map(|(t, rect)| (t, rect.min.y))
        .collect();
    found.sort_by(|a, b| a.1.total_cmp(&b.1));
    found.into_iter().map(|(t, _)| t).collect()
}

fn press_sort(app: &mut SlimphonicApp) {
    let ctx = crate::fonts::context();
    let pos = frame(app, &ctx, Vec::new())
        .iter()
        .find(|(t, _)| t == "Sort")
        .expect("the Sort pill is drawn")
        .1
        .center();
    let press = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, &ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
    frame(app, &ctx, vec![press(false)]);
}

#[test]
fn clips_show_in_creation_order_without_sorting() {
    let mut app = app_with_unsorted_clips();
    assert_eq!(
        drawn_order(&mut app, &["Beta", "Alpha", "Clip 10", "Clip 9"]),
        ["Beta", "Alpha", "Clip 10", "Clip 9"]
    );
    assert_eq!(midi_names(&app), ["Beta", "Alpha", "Clip 10", "Clip 9"]);
}

#[test]
fn nothing_is_sorted_per_frame() {
    let mut app = app_with_unsorted_clips();
    let synth = 0;
    drawn_order(&mut app, &["Beta"]);
    app.create_kept_midi_clip(Some(synth));
    app.midi_library.last_mut().unwrap().name = "Aaa".into();
    for _ in 0..3 {
        drawn_order(&mut app, &["Aaa"]);
    }
    assert_eq!(
        midi_names(&app),
        ["Beta", "Alpha", "Clip 10", "Clip 9", "Aaa"]
    );
    assert_eq!(
        drawn_order(&mut app, &["Beta", "Aaa"]),
        ["Beta", "Aaa"],
        "the new clip stays last on screen"
    );
}

#[test]
fn the_sort_button_sorts_once_and_the_order_saves() {
    crate::settings::with_temp_config_home(|| {
        let rig = SortRig::new("saves");
        let mut app = app_with_unsorted_clips();
        press_sort(&mut app);
        assert_eq!(midi_names(&app), ["Alpha", "Beta", "Clip 9", "Clip 10"]);
        assert_eq!(automation_names(&app), ["Aye", "Zed"]);
        assert_eq!(
            drawn_order(&mut app, &["Alpha", "Beta", "Clip 9", "Clip 10"]),
            ["Alpha", "Beta", "Clip 9", "Clip 10"]
        );
        // Sorted once: a clip made afterwards goes last, unsorted.
        app.create_kept_midi_clip(Some(0));
        app.midi_library.last_mut().unwrap().name = "Aaa".into();
        drawn_order(&mut app, &["Aaa"]);
        assert_eq!(midi_names(&app).last(), Some(&"Aaa"));

        app.midi_library.pop();
        app.save_project_as(rig.0.clone()).expect("saves");
        let mut reopened = SlimphonicApp::new(crate::fonts::context(), None, None);
        reopened.open_project(rig.0.clone()).expect("reopens");
        assert_eq!(
            midi_names(&reopened),
            ["Alpha", "Beta", "Clip 9", "Clip 10"]
        );
        assert_eq!(automation_names(&reopened), ["Aye", "Zed"]);
    });
}

#[test]
fn sort_is_one_undo_step() {
    let mut app = app_with_unsorted_clips();
    press_sort(&mut app);
    assert_eq!(automation_names(&app), ["Aye", "Zed"]);
    app.undo();
    assert_eq!(midi_names(&app), ["Beta", "Alpha", "Clip 10", "Clip 9"]);
    assert_eq!(automation_names(&app), ["Zed", "Aye"]);
}
