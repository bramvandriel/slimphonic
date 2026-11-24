use super::edit_ops::tests::note;
use super::performance_pane::{self, CELL_WIDTH, GEOMETRY};
use super::pointer_and_key_tests::{button, key, Harness};
use super::*;
use crate::edit_history::UndoStep;
use crate::midi_performance::{Performance, Strum};

/// A harness at the size the window opens at, measuring with the app's fonts, after two
/// frames so the pane's geometry is known: the pane's area spends its first frame measuring
/// itself, unseen and taking no input, as every egui area does.
fn rig(clip: &mut MidiClip) -> Harness {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    h.frame(clip, Vec::new());
    h.frame(clip, Vec::new());
    h
}

/// What a pane's window frame leaves for its contents.
fn frame_content(h: &Harness, pane: egui::Rect) -> egui::Rect {
    let frame = performance_pane::pane_frame(&h.ctx.global_style());
    pane - frame.total_margin()
}

/// [`rig`] in a window tall enough for every row to show without scrolling.
fn tall_rig(clip: &mut MidiClip) -> Harness {
    let mut h = Harness::with(crate::fonts::context(), egui::vec2(WINDOW_SIZE.x, 760.0));
    h.frame(clip, Vec::new());
    h.frame(clip, Vec::new());
    h
}

fn rect(h: &Harness, key: &str) -> egui::Rect {
    GEOMETRY.get(&h.ctx, key)
}

/// Clicks the centre of the part the pane noted as `part`.
fn click(h: &mut Harness, clip: &mut MidiClip, part: &str) {
    let at = rect(h, part).center();
    h.frame(clip, vec![egui::Event::PointerMoved(at), button(true, at)]);
    h.frame(clip, vec![button(false, at)]);
}

/// Drags up from the centre of `part` over several frames, each moving the pointer a little.
fn drag_up(h: &mut Harness, clip: &mut MidiClip, part: &str) {
    let from = rect(h, part).center();
    h.frame(
        clip,
        vec![egui::Event::PointerMoved(from), button(true, from)],
    );
    let mut at = from;
    for _ in 0..6 {
        at.y -= 8.0;
        h.frame(clip, vec![egui::Event::PointerMoved(at)]);
    }
    h.frame(clip, vec![button(false, at)]);
}

fn undo(clip: &mut MidiClip) {
    clip.step_history(UndoStep::Undo);
}

fn performing(clip: &mut MidiClip) {
    clip.show_performance_pane = true;
    clip.performance.velocity.offset = 10;
}

/// A clip whose performance is on, with the pane drawn.
fn shown(clip: &mut MidiClip) {
    clip.show_performance_pane = true;
}

#[test]
fn the_performance_button_shows_and_hides_the_pane_and_changes_no_note() {
    let mut clip = MidiClip::new(1, "P".to_string());
    *clip.notes = vec![note(1, 60, 0.0, 1.0), note(2, 64, 0.0, 1.0)];
    clip.performance.arp.pattern = Some(arp_patterns::Pattern::Up);
    let key = crate::computer_keyboard::DEFAULT_KEY;
    let played = |clip: &MidiClip| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        clip.expansion_key(key, &mut hasher);
        let notes = crate::performed_curved_notes(clip, 0.0, 4.0, None, 0, 0.0, key);
        (std::hash::Hasher::finish(&hasher), notes)
    };
    let mut h = rig(&mut clip);
    let hidden = played(&clip);
    assert!(clip.performance.enabled && !clip.show_performance_pane);
    assert_eq!(GEOMETRY.try_get(&h.ctx, "pane"), None, "hidden at first");
    click(&mut h, &mut clip, "performance_toggle");
    settle(&mut h, &mut clip);
    assert!(clip.show_performance_pane && GEOMETRY.try_get(&h.ctx, "pane").is_some());
    let shown = played(&clip);
    assert_eq!(hidden.0, shown.0, "the expansion key is the same");
    assert!(hidden.1.len() > 2, "the Arp plays, pane or not");
    assert_eq!(hidden.1.len(), shown.1.len());
    for (a, b) in hidden.1.iter().zip(&shown.1) {
        assert_eq!(a.note, b.note);
    }
    click(&mut h, &mut clip, "performance_toggle");
    settle(&mut h, &mut clip);
    assert!(!clip.show_performance_pane && clip.performance.enabled);
    assert_eq!(GEOMETRY.try_get(&h.ctx, "pane"), None, "hidden again");
    assert!(
        !clip.history.can_undo(),
        "showing and hiding is no undo step"
    );
}

#[test]
fn a_new_clip_has_performance_on_and_the_pane_hidden() {
    let clip = MidiClip::new(1, "P".to_string());
    assert!(clip.performance.enabled);
    assert!(!clip.show_performance_pane);
    assert!(clip.performance.is_neutral(), "on, and every section off");
    let h = rig(&mut MidiClip::new(1, "P".to_string()));
    assert_eq!(GEOMETRY.try_get(&h.ctx, "pane"), None);
}

#[test]
fn a_drag_on_the_range_knob_is_one_undo_step_however_many_frames_it_lasts() {
    let mut clip = MidiClip::new(1, "P".to_string());
    performing(&mut clip);
    let mut h = tall_rig(&mut clip);
    drag_up(&mut h, &mut clip, "velocity_range");
    assert_ne!(
        clip.performance.velocity.range, 1.0,
        "the drag moved the Range"
    );
    undo(&mut clip);
    assert_eq!(clip.performance.velocity.range, 1.0);
    assert!(!clip.history.can_undo(), "the whole drag was one step");
}

#[test]
fn ticking_is_one_undo_step() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "midi_effects");
    assert!(clip.skips_midi_effects);
    undo(&mut clip);
    assert!(!clip.skips_midi_effects);
    assert!(!clip.history.can_undo());
}

#[test]
fn the_checkbox_reads_ignore_other_midi_effects_and_starts_unchecked() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let h = rig(&mut clip);
    let texts = painted_texts(&h);
    assert!(
        texts.iter().any(|t| t == "Ignore other MIDI effects"),
        "{texts:?}"
    );
    assert!(!clip.skips_midi_effects);
}

#[test]
fn a_note_edit_after_a_pane_edit_undoes_in_order() {
    let mut clip = MidiClip::new(1, "P".to_string());
    *clip.notes = vec![note(1, 60, 0.0, 1.0)];
    clip.selected_notes = [1u64].into_iter().collect();
    shown(&mut clip);
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "midi_effects");
    h.frame(&mut clip, vec![key(egui::Key::Delete)]);
    assert!(clip.notes.is_empty() && clip.skips_midi_effects);
    undo(&mut clip);
    assert_eq!(clip.notes.len(), 1, "the note step undoes first");
    assert!(clip.skips_midi_effects, "and keeps the pane's value");
    undo(&mut clip);
    assert_eq!(clip.notes.len(), 1, "the pane step keeps the note");
    assert!(!clip.skips_midi_effects);
}

/// The widest captions the pane's sections will have, a third knob after the Velocity row's
/// two, and a row of them inside the pane's frame: the pane is as wide as that row.
#[test]
fn a_section_row_of_three_knobs_fits_the_pane() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let h = rig(&mut clip);
    let width = |text: &str, style: egui::TextStyle| {
        let font = style.resolve(&h.ctx.global_style());
        h.ctx.fonts_mut(|f| {
            f.layout_no_wrap(text.into(), font, egui::Color32::WHITE)
                .size()
                .x
        })
    };
    for caption in [
        "Range", "Offset", "Timing", "Length", "Velocity", "Release", "Pan", "Tuning", "Speed",
    ] {
        assert!(
            width(caption, egui::TextStyle::Small) <= CELL_WIDTH,
            "{caption}"
        );
    }
    // Strum's dropdown takes two cells.
    assert!(width("Direction", egui::TextStyle::Small) <= rect(&h, "strum_direction").width());
    let gap = crate::ui::widgets::KNOB_SPACING;
    let content = frame_content(&h, rect(&h, "pane"));
    let third_cell_right =
        rect(&h, "velocity_offset").center().x + CELL_WIDTH / 2.0 + gap + CELL_WIDTH;
    assert!(
        third_cell_right <= content.right(),
        "a third knob's cell ends at {third_cell_right}, the pane's content at {}",
        content.right()
    );
    assert_eq!(
        content.width(),
        3.0 * CELL_WIDTH + 2.0 * gap,
        "no wider than that row"
    );
}

/// In a window tall enough every section, the foot and the checkbox show without scrolling,
/// the pane as tall as them; in a smaller window the rows scroll above the foot.
#[test]
fn the_pane_is_as_tall_as_its_contents_and_never_taller_than_the_grid_area() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let h = tall_rig(&mut clip);
    let (viewport, content) = (rect(&h, "rows_viewport"), rect(&h, "rows_content"));
    assert!(
        content.height() <= viewport.height() + 0.5,
        "{content:?} in {viewport:?}"
    );
    let (pane, foot, checkbox) = (rect(&h, "pane"), rect(&h, "foot"), rect(&h, "midi_effects"));
    assert!(
        rect(&h, "row").bottom() <= foot.top() && foot.bottom() <= checkbox.top(),
        "{viewport:?} {foot:?} {checkbox:?}"
    );
    assert!(checkbox.bottom() < pane.bottom() && pane.bottom() - checkbox.bottom() < 12.0);
    assert!(
        pane.bottom() < rect(&h, "grid_area").bottom(),
        "shorter than the area"
    );
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let h = rig(&mut clip);
    assert!(rect(&h, "pane").bottom() <= rect(&h, "grid_area").bottom() + 0.5);
}

#[test]
fn the_grid_keeps_the_whole_width_with_the_pane_on_and_off() {
    let mut widths = Vec::new();
    for on in [false, true] {
        let mut clip = MidiClip::new(1, "P".to_string());
        clip.show_performance_pane = on;
        let h = rig(&mut clip);
        widths.push((clip.last_grid_width_px, rect(&h, "note_grid").width()));
    }
    assert_eq!(widths[0], widths[1]);
    assert_eq!(widths[0].0, whole_width(WINDOW_SIZE.x));
}

/// The controls of each line of the pane's sections that has more than one.
const LINES: &[&[&str]] = &[
    &["arp_rate", "arp_range"],
    &["chance", "chance_skew", "chance_protect_root"],
    &["strum_direction", "strum_speed"],
    &["flam_time", "flam_level", "flam_above"],
    &["humanize_timing", "humanize_length", "humanize_release"],
    &["randomize_velocity", "humanize_pan", "humanize_tuning"],
    &["velocity_range", "velocity_offset"],
];

#[test]
fn every_line_shares_one_centre() {
    let mut clip = MidiClip::new(1, "P".to_string());
    performing(&mut clip);
    let h = rig(&mut clip);
    for line in LINES {
        let centre = rect(&h, line[0]).center().y;
        for part in line.iter() {
            let y = rect(&h, part).center().y;
            assert!(
                (y - centre).abs() <= 0.5,
                "{part} at {y}, {} at {centre}",
                line[0]
            );
        }
    }
}

#[test]
fn titles_sit_above_their_rows_left_aligned() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let h = rig(&mut clip);
    let left = frame_content(&h, rect(&h, "pane")).left();
    for (title, first_part) in [
        ("Arp", "arp_pattern"),
        ("Chance", "chance"),
        ("Strum", "strum_direction"),
        ("Flam", "flam_time"),
        ("Humanize", "humanize_timing"),
        ("Randomize", "randomize_velocity"),
        ("Velocity", "velocity_range"),
    ] {
        let t = rect(&h, &format!("{title} title"));
        assert!(
            (t.left() - left).abs() <= 0.5,
            "{title} starts at {}, the content at {left}",
            t.left()
        );
        assert!(
            t.bottom() <= rect(&h, first_part).top(),
            "{title} over {first_part}"
        );
        // No title beside a knob: nothing of the row lies left of its first control's cell.
        assert!(rect(&h, first_part).left() >= left);
    }
}

#[test]
fn humanize_holds_timing_length_release() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let h = rig(&mut clip);
    let (humanize, randomize) = (rect(&h, "Humanize title"), rect(&h, "Randomize title"));
    let parts = ["humanize_timing", "humanize_length", "humanize_release"];
    for part in parts {
        assert!(humanize.bottom() <= rect(&h, part).top(), "{part}");
        assert!(rect(&h, part).bottom() <= randomize.top(), "{part}");
    }
    assert!(rect(&h, "humanize_timing").center().x < rect(&h, "humanize_length").center().x);
    assert!(rect(&h, "humanize_length").center().x < rect(&h, "humanize_release").center().x);
}

#[test]
fn randomize_holds_velocity_pan_tuning_in_that_order() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    clip.performance.humanize.velocity = 0;
    let mut h = tall_rig(&mut clip);
    let randomize = rect(&h, "Randomize title");
    let parts = ["randomize_velocity", "humanize_pan", "humanize_tuning"];
    for part in parts {
        assert!(randomize.bottom() <= rect(&h, part).top(), "{part}");
    }
    assert!(rect(&h, parts[0]).center().x < rect(&h, parts[1]).center().x);
    assert!(rect(&h, parts[1]).center().x < rect(&h, parts[2]).center().x);
    for caption in ["Velocity caption", "Pan caption", "Tuning caption"] {
        assert!(rect(&h, caption).top() > randomize.bottom(), "{caption}");
    }
    // The Velocity knob here edits Humanize's velocity amount in the model.
    drag_up(&mut h, &mut clip, "randomize_velocity");
    assert_ne!(clip.performance.humanize.velocity, 0);
}

#[test]
fn rand_rolls_the_seed_as_one_undo_step() {
    let mut clip = MidiClip::new(1, "P".to_string());
    clip.show_performance_pane = true;
    let seed = clip.performance.seed;
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "rand");
    assert_ne!(clip.performance.seed, seed);
    undo(&mut clip);
    assert_eq!(clip.performance.seed, seed);
    assert!(!clip.history.can_undo(), "the click was one step");
}

#[test]
fn a_drag_on_a_humanize_knob_is_one_undo_step() {
    let mut clip = MidiClip::new(1, "P".to_string());
    clip.show_performance_pane = true;
    let mut h = tall_rig(&mut clip);
    drag_up(&mut h, &mut clip, "humanize_pan");
    assert_ne!(clip.performance.humanize.pan, 0, "the drag moved Pan");
    undo(&mut clip);
    assert_eq!(clip.performance.humanize.pan, 0);
    assert!(!clip.history.can_undo(), "the whole drag was one step");
}

#[test]
fn every_control_and_the_foot_fit_inside_the_pane() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let h = rig(&mut clip);
    let content = frame_content(&h, rect(&h, "pane"));
    let parts = [
        "humanize_timing",
        "humanize_length",
        "randomize_velocity",
        "humanize_release",
        "humanize_pan",
        "humanize_tuning",
        "each_pass",
        "rand",
        "print",
        "init",
        "foot",
        "velocity_offset",
        "strum_direction",
        "strum_speed",
        "arp_pattern",
        "arp_rate",
        "arp_range",
        "midi_effects",
    ];
    for part in parts {
        let r = rect(&h, part);
        assert!(
            content.contains_rect(r),
            "{part} at {r:?}, the pane's content {content:?}"
        );
    }
}

#[test]
fn the_timing_hover_names_milliseconds_at_the_given_tempo() {
    let at_120 = performance_pane::timing_hover(20, 120.0);
    assert!(at_120.contains("= 25 ms at 120 BPM"), "{at_120}");
    let at_60 = performance_pane::timing_hover(20, 60.0);
    assert!(at_60.contains("= 50 ms at 60 BPM"), "{at_60}");
    assert!(!at_120.to_lowercase().contains("tick"));
}

#[test]
fn no_played_view_button() {
    let mut clip = MidiClip::new(1, "P".to_string());
    performing(&mut clip);
    let h = rig(&mut clip);
    assert_eq!(GEOMETRY.try_get(&h.ctx, "played_view"), None);
    assert!(!painted_texts(&h).iter().any(|t| t == "Played view"));
    assert!(clip.show_played_view, "the grid's played view stays on");
}

/// Where content beat `beat` of `pitch`'s row is on screen, in the frame `h` drew last.
fn grid_point(h: &Harness, clip: &MidiClip, beat: f32, pitch: u8) -> egui::Pos2 {
    let grid = rect(h, "note_grid");
    let visible_beats = clip.visible_bars * TimeSignature::COMMON.bar_beats();
    let x = grid.left() + (beat - clip.scroll_beats) / visible_beats * grid.width();
    let y = grid.top() + (HIGH_NOTE as i32 - pitch as i32) as f32 * ROW_H + ROW_H / 2.0;
    egui::pos2(x, y)
}

fn click_at(h: &mut Harness, clip: &mut MidiClip, at: egui::Pos2) {
    h.frame(clip, vec![egui::Event::PointerMoved(at), button(true, at)]);
    h.frame(clip, vec![button(false, at)]);
}

#[test]
fn with_the_played_view_on_a_click_selects_a_moved_note_by_its_outline_only() {
    let mut clip = MidiClip::new(1, "P".to_string());
    *clip.notes = vec![note(1, 60, 1.0, 1.0)];
    clip.show_performance_pane = true;
    clip.performance.humanize.timing = 10;
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    // Played two beats later than written.
    let played = crate::midi_performance::PlayedNote {
        start: 3.0,
        length: 1.0,
        velocity: 100,
        pan: None,
        tuning: None,
    };
    h.played = Some(crate::midi_performance::PlayedNotes {
        written: [(1u64, played)].into_iter().collect(),
        ..Default::default()
    });
    h.frame(&mut clip, Vec::new());
    let on_fill = grid_point(&h, &clip, 3.5, 60);
    click_at(&mut h, &mut clip, on_fill);
    assert!(
        !clip.selected_notes.contains(&1),
        "the fill alone is no note"
    );
    clip.selected_notes.clear();
    clip.notes.retain(|n| n.id == 1);
    let on_outline = grid_point(&h, &clip, 1.5, 60);
    click_at(&mut h, &mut clip, on_outline);
    assert!(clip.selected_notes.contains(&1), "the outline selects it");
}

#[test]
fn a_moved_notes_fill_is_where_it_plays_and_its_outline_where_it_is_written() {
    let outline = egui::Rect::from_min_max(egui::pos2(100.0, 50.0), egui::pos2(140.0, 60.0));
    assert_eq!(played_view::played_fill(outline, None), outline);
    assert_eq!(
        played_view::played_fill(outline, Some((120.0, 150.0))),
        egui::Rect::from_min_max(egui::pos2(120.0, 50.0), egui::pos2(150.0, 60.0))
    );
    let longer = played_view::played_fill(outline, Some((100.0, 160.0)));
    assert_eq!(longer.x_range(), egui::Rangef::new(100.0, 160.0));
}

#[test]
fn a_notes_hover_names_its_played_pan_and_tuning_only_where_they_differ() {
    let written = note(1, 60, 0.0, 1.0);
    let played = crate::midi_performance::PlayedNote {
        start: 0.0,
        length: 1.0,
        velocity: 100,
        pan: None,
        tuning: None,
    };
    assert_eq!(played_view::hover_text(&written, &played), None);
    let moved = crate::midi_performance::PlayedNote {
        pan: Some(-0.12),
        tuning: Some(0.07),
        ..played
    };
    assert_eq!(
        played_view::hover_text(&written, &moved).as_deref(),
        Some("Plays with pan L 12%, tuning +7 ct")
    );
}

use crate::midi_performance::StrumDirection;

fn strumming(clip: &mut MidiClip) {
    clip.show_performance_pane = true;
    clip.performance.strum.direction = Some(StrumDirection::Up);
}

#[test]
fn picking_a_strum_direction_is_one_undo_step() {
    let mut clip = MidiClip::new(1, "P".to_string());
    strumming(&mut clip);
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "strum_direction");
    h.frame(&mut clip, Vec::new());
    click(&mut h, &mut clip, "strum_down");
    assert_eq!(clip.performance.strum.direction, Some(StrumDirection::Down));
    undo(&mut clip);
    assert_eq!(clip.performance.strum.direction, Some(StrumDirection::Up));
    assert!(!clip.history.can_undo(), "the pick was one step");
}

#[test]
fn a_drag_on_the_strum_speed_knob_is_one_undo_step() {
    let mut clip = MidiClip::new(1, "P".to_string());
    strumming(&mut clip);
    let mut h = rig(&mut clip);
    drag_up(&mut h, &mut clip, "strum_speed");
    let default = crate::midi_performance::STRUM_SPEED_DEFAULT;
    assert_ne!(
        clip.performance.strum.speed, default,
        "the drag moved Speed"
    );
    undo(&mut clip);
    assert_eq!(clip.performance.strum.speed, default);
    assert!(!clip.history.can_undo(), "the whole drag was one step");
}

#[test]
fn the_strum_row_fits_the_pane_under_its_title() {
    let mut clip = MidiClip::new(1, "P".to_string());
    strumming(&mut clip);
    let h = rig(&mut clip);
    let pane = rect(&h, "pane");
    let content = frame_content(&h, pane);
    let title = rect(&h, "Strum title");
    for part in ["strum_direction", "strum_speed"] {
        let r = rect(&h, part);
        assert!(
            content.contains_rect(r),
            "{part} at {r:?}, the pane's content {content:?}"
        );
        assert!(title.bottom() <= r.top(), "{part} under the title");
    }
    assert!(
        rect(&h, "strum_speed").bottom() < rect(&h, "humanize_timing").top(),
        "Strum sits above Humanize"
    );
    // Speed under Humanize's third knob.
    assert_eq!(
        rect(&h, "strum_speed").center().x,
        rect(&h, "humanize_release").center().x
    );
}

#[test]
fn the_strum_speed_hover_names_milliseconds_at_the_given_tempo() {
    let at_120 = performance_pane::strum_speed_hover(10, 120.0);
    assert!(at_120.contains("= 12 ms at 120 BPM"), "{at_120}");
    let at_60 = performance_pane::strum_speed_hover(40, 60.0);
    assert!(at_60.contains("= 100 ms at 60 BPM"), "{at_60}");
}

fn flamming(clip: &mut MidiClip) {
    clip.show_performance_pane = true;
    clip.performance.flam.time = 12;
}

#[test]
fn a_drag_on_a_flam_knob_is_one_undo_step() {
    use crate::midi_performance::FLAM_LEVEL_DEFAULT;
    let mut clip = MidiClip::new(1, "P".to_string());
    flamming(&mut clip);
    let mut h = rig(&mut clip);
    drag_up(&mut h, &mut clip, "flam_level");
    assert_ne!(
        clip.performance.flam.level, FLAM_LEVEL_DEFAULT,
        "the drag moved Level"
    );
    undo(&mut clip);
    assert_eq!(clip.performance.flam.level, FLAM_LEVEL_DEFAULT);
    assert!(!clip.history.can_undo(), "the whole drag was one step");
}

#[test]
fn the_flam_row_fits_the_pane_between_strum_and_humanize_under_its_title() {
    let mut clip = MidiClip::new(1, "P".to_string());
    flamming(&mut clip);
    let h = rig(&mut clip);
    let pane = rect(&h, "pane");
    let content = frame_content(&h, pane);
    let title = rect(&h, "Flam title");
    for part in ["flam_time", "flam_level", "flam_above"] {
        let r = rect(&h, part);
        assert!(
            content.contains_rect(r),
            "{part} at {r:?}, the pane's content {content:?}"
        );
        assert!(title.bottom() <= r.top(), "{part} under the title");
    }
    assert!(rect(&h, "strum_speed").bottom() < rect(&h, "flam_time").top());
    assert!(rect(&h, "flam_time").bottom() < rect(&h, "humanize_timing").top());
    // One knob per Humanize column.
    for (flam, humanize) in [
        ("flam_time", "humanize_timing"),
        ("flam_level", "humanize_length"),
        ("flam_above", "humanize_release"),
    ] {
        assert_eq!(rect(&h, flam).center().x, rect(&h, humanize).center().x);
    }
}

#[test]
fn the_flam_time_hover_names_milliseconds_at_the_given_tempo() {
    let at_120 = performance_pane::flam_time_hover(12, 120.0);
    assert!(at_120.contains("= 15 ms at 120 BPM"), "{at_120}");
    let at_60 = performance_pane::flam_time_hover(32, 60.0);
    assert!(at_60.contains("= 80 ms at 60 BPM"), "{at_60}");
}

/// A played view with one note written at beat 1 and a grace note added before it at 0.5.
fn with_an_added_note(clip: &mut MidiClip) -> Harness {
    use crate::midi_performance::{AddedNote, PlayedNote, PlayedNotes};
    *clip.notes = vec![note(1, 60, 1.0, 1.0)];
    flamming(clip);
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    let written = PlayedNote {
        start: 1.0,
        length: 1.0,
        velocity: 100,
        pan: None,
        tuning: None,
    };
    h.played = Some(PlayedNotes {
        written: [(1u64, written)].into_iter().collect(),
        skipped: Default::default(),
        added: vec![AddedNote {
            start: 0.5,
            length: 0.5,
            pitch: 60,
            velocity: 100,
        }],
    });
    h.frame(clip, Vec::new());
    h
}

/// Every rectangle the last frame painted whose centre is at `at`.
fn rects_at(h: &Harness, at: egui::Pos2) -> Vec<egui::epaint::RectShape> {
    h.shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Rect(r) if (r.rect.center() - at).length() < 1.0 => Some(r.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn an_added_note_is_drawn_as_a_fill_at_half_opacity_with_no_outline() {
    let mut clip = MidiClip::new(1, "P".to_string());
    let h = with_an_added_note(&mut clip);
    let (left, right) = (
        grid_point(&h, &clip, 0.5, 60),
        grid_point(&h, &clip, 1.0, 60),
    );
    let added = rects_at(&h, left.lerp(right, 0.5));
    assert_eq!(added.len(), 1, "{added:?}");
    assert_eq!(added[0].stroke.width, 0.0, "no outline");
    // The written note at the same velocity: its fill, opaque.
    let (left, right) = (
        grid_point(&h, &clip, 1.0, 60),
        grid_point(&h, &clip, 2.0, 60),
    );
    let written = rects_at(&h, left.lerp(right, 0.5));
    let fill = written
        .iter()
        .find(|r| r.fill != egui::Color32::TRANSPARENT)
        .unwrap()
        .fill;
    assert_eq!(
        added[0].fill,
        fill.gamma_multiply(played_view::ADDED_OPACITY)
    );
    assert_eq!(played_view::ADDED_OPACITY, 0.5);
}

#[test]
fn a_click_on_an_added_notes_fill_selects_nothing_and_acts_as_on_the_empty_grid() {
    let click_on_the_fill = |keep_added: bool| {
        let mut clip = MidiClip::new(1, "P".to_string());
        let mut h = with_an_added_note(&mut clip);
        if !keep_added {
            h.played.as_mut().unwrap().added.clear();
        }
        let on_fill = grid_point(&h, &clip, 0.75, 60);
        click_at(&mut h, &mut clip, on_fill);
        assert!(!clip.selected_notes.contains(&1), "the fill is no note");
        clip.notes.to_vec()
    };
    assert_eq!(click_on_the_fill(true), click_on_the_fill(false));
}

fn chancing(clip: &mut MidiClip) {
    clip.show_performance_pane = true;
    clip.performance.chance.chance = 50;
}

#[test]
fn a_drag_on_the_chance_or_the_skew_knob_is_one_undo_step() {
    for part in ["chance", "chance_skew"] {
        let mut clip = MidiClip::new(1, "P".to_string());
        chancing(&mut clip);
        // Below its top, so a drag up moves Chance too.
        clip.performance.chance.chance = 50;
        let mut h = rig(&mut clip);
        let before = clip.performance.chance;
        drag_up(&mut h, &mut clip, part);
        assert_ne!(
            clip.performance.chance, before,
            "the drag on {part} moved it"
        );
        undo(&mut clip);
        assert_eq!(clip.performance.chance, before, "{part}");
        assert!(
            !clip.history.can_undo(),
            "the whole drag on {part} was one step"
        );
    }
}

#[test]
fn the_protect_root_checkbox_is_one_undo_step() {
    let mut clip = MidiClip::new(1, "P".to_string());
    chancing(&mut clip);
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "chance_protect_root");
    assert!(clip.performance.chance.protect_root);
    undo(&mut clip);
    assert!(!clip.performance.chance.protect_root);
    assert!(!clip.history.can_undo(), "the click was one step");
}

#[test]
fn the_chance_row_sits_under_arp_above_strum_and_fits_the_pane_under_its_title() {
    let mut clip = MidiClip::new(1, "P".to_string());
    chancing(&mut clip);
    let h = rig(&mut clip);
    let pane = rect(&h, "pane");
    let content = frame_content(&h, pane);
    let title = rect(&h, "Chance title");
    for part in ["chance", "chance_skew", "chance_protect_root"] {
        let r = rect(&h, part);
        assert!(
            content.contains_rect(r),
            "{part} at {r:?}, the pane's content {content:?}"
        );
        assert!(title.bottom() <= r.top(), "{part} under the title");
    }
    // The checkbox's caption stays inside its cell, so clear of Skew's and inside the pane.
    let caption = rect(&h, "Root caption");
    let cell = rect(&h, "chance_protect_root").center().x;
    assert!(caption.width() <= CELL_WIDTH, "{caption:?}");
    assert!(
        (caption.center().x - cell).abs() <= 0.5,
        "{caption:?} under {cell}"
    );
    assert!(
        caption.right() <= content.right(),
        "{caption:?} past {content:?}"
    );
    assert!(rect(&h, "Skew caption").right() < caption.left());
    assert!(rect(&h, "chance").bottom() < rect(&h, "strum_speed").top());
    // One knob per Humanize column.
    for (chance, humanize) in [
        ("chance", "humanize_timing"),
        ("chance_skew", "humanize_length"),
        ("chance_protect_root", "humanize_release"),
    ] {
        assert_eq!(rect(&h, chance).center().x, rect(&h, humanize).center().x);
    }
}

/// Two notes, a beat apart: the played view lists the first as skipped and says nothing of
/// the second (outside the window).
fn with_a_skipped_note(clip: &mut MidiClip) -> Harness {
    use crate::midi_performance::PlayedNotes;
    *clip.notes = vec![note(1, 60, 1.0, 1.0), note(2, 60, 3.0, 1.0)];
    chancing(clip);
    // Below 100 %, so the panel changes notes and the played view is drawn.
    clip.performance.chance.chance = 50;
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    h.played = Some(PlayedNotes {
        skipped: [1u64].into_iter().collect(),
        ..Default::default()
    });
    h.frame(clip, Vec::new());
    h
}

#[test]
fn a_skipped_note_is_drawn_as_its_outline_alone_and_a_note_outside_the_window_as_written() {
    let mut clip = MidiClip::new(1, "P".to_string());
    let h = with_a_skipped_note(&mut clip);
    let centre = |start: f32| {
        grid_point(&h, &clip, start, 60).lerp(grid_point(&h, &clip, start + 1.0, 60), 0.5)
    };
    let skipped = rects_at(&h, centre(1.0));
    assert!(!skipped.is_empty(), "the outline is drawn");
    assert!(
        skipped
            .iter()
            .all(|r| r.fill == egui::Color32::TRANSPARENT && r.stroke.width > 0.0),
        "{skipped:?}"
    );
    let outside = rects_at(&h, centre(3.0));
    assert!(
        outside.iter().any(|r| r.fill != egui::Color32::TRANSPARENT),
        "{outside:?}"
    );
}

fn arping(clip: &mut MidiClip) {
    clip.show_performance_pane = true;
    clip.performance.arp.pattern = Some(arp_patterns::Pattern::Up);
}

#[test]
fn choosing_an_arp_pattern_leaves_the_flag_alone() {
    for skips in [true, false] {
        let mut clip = MidiClip::new(1, "P".to_string());
        clip.show_performance_pane = true;
        clip.skips_midi_effects = skips;
        let mut h = rig(&mut clip);
        click(&mut h, &mut clip, "arp_pattern");
        h.frame(&mut clip, Vec::new());
        click(&mut h, &mut clip, "arp_up");
        assert!(!clip.performance.arp.is_neutral());
        assert_eq!(clip.skips_midi_effects, skips);
        undo(&mut clip);
        assert!(clip.performance.arp.is_neutral());
        assert_eq!(clip.skips_midi_effects, skips);
        assert!(!clip.history.can_undo(), "the pick was one step");
    }
}

#[test]
fn off_is_the_first_arp_and_strum_entry() {
    let mut clip = MidiClip::new(1, "P".to_string());
    clip.show_performance_pane = true;
    let mut h = rig(&mut clip);
    // A new clip shows Off on both closed dropdowns.
    for dropdown in ["arp_pattern", "strum_direction"] {
        let area = rect(&h, dropdown);
        let shown = h.shapes.iter().any(|c| match &c.shape {
            egui::Shape::Text(t) => {
                t.galley.text() == "Off" && area.contains(t.visual_bounding_rect().center())
            }
            _ => false,
        });
        assert!(shown, "{dropdown} reads Off");
    }
    for (dropdown, off, next) in [
        ("arp_pattern", "arp_off", "arp_up"),
        ("strum_direction", "strum_off", "strum_up"),
    ] {
        click(&mut h, &mut clip, dropdown);
        h.frame(&mut clip, Vec::new());
        assert!(
            rect(&h, off).top() < rect(&h, next).top(),
            "{dropdown}: Off is above the first choice"
        );
        click(&mut h, &mut clip, next);
        h.frame(&mut clip, Vec::new());
    }
    assert!(clip.performance.arp.pattern.is_some());
    assert!(clip.performance.strum.direction.is_some());
    for (dropdown, off) in [("arp_pattern", "arp_off"), ("strum_direction", "strum_off")] {
        click(&mut h, &mut clip, dropdown);
        h.frame(&mut clip, Vec::new());
        click(&mut h, &mut clip, off);
        h.frame(&mut clip, Vec::new());
    }
    assert_eq!(clip.performance.arp.pattern, None);
    assert_eq!(clip.performance.strum.direction, None);
}

#[test]
fn picking_an_arp_pattern_is_one_undo_step() {
    use arp_patterns::Pattern;
    let mut clip = MidiClip::new(1, "P".to_string());
    arping(&mut clip);
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "arp_pattern");
    h.frame(&mut clip, Vec::new());
    click(&mut h, &mut clip, "arp_octave_bass");
    assert_eq!(clip.performance.arp.pattern, Some(Pattern::OctaveBass));
    undo(&mut clip);
    assert_eq!(clip.performance.arp.pattern, Some(Pattern::Up));
    assert!(!clip.history.can_undo(), "one pick, one step");
}

#[test]
fn a_drag_on_the_arp_range_knob_is_one_undo_step() {
    let mut clip = MidiClip::new(1, "P".to_string());
    arping(&mut clip);
    let mut h = rig(&mut clip);
    drag_up(&mut h, &mut clip, "arp_range");
    assert_ne!(clip.performance.arp.range, 1, "the drag moved Range");
    undo(&mut clip);
    assert_eq!(clip.performance.arp.range, 1);
    assert!(!clip.history.can_undo(), "the whole drag was one step");
}

/// Every text the last frame painted.
fn painted_texts(h: &Harness) -> Vec<String> {
    h.shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_string()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_arp_rate_shows_its_value_at_rest() {
    for (rate, text) in [(4, "1/4"), (2, "1/2"), (12, "1/12")] {
        let mut clip = MidiClip::new(1, "P".to_string());
        arping(&mut clip);
        clip.performance.arp.rate = rate;
        let h = rig(&mut clip);
        let texts = painted_texts(&h);
        assert!(texts.iter().any(|t| t == text), "{text}: {texts:?}");
        assert!(
            !texts.iter().any(|t| t == "Rate"),
            "the name is in the hover"
        );
        let caption = rect(&h, "Rate caption");
        assert!(caption.width() <= CELL_WIDTH, "{caption:?} fits the cell");
    }
}

#[test]
fn the_rate_knob_steps_the_grid_divisions_one_undo_step() {
    let mut clip = MidiClip::new(1, "P".to_string());
    arping(&mut clip);
    assert_eq!(clip.performance.arp.rate, 4, "the default rate is 1/4");
    let mut h = rig(&mut clip);
    let from = rect(&h, "arp_rate").center();
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(from), button(true, from)],
    );
    // Up through every division, then back down through every one.
    let mut seen = std::collections::BTreeSet::new();
    let mut labels = std::collections::BTreeSet::new();
    let mut at = from;
    for step in 0..160 {
        at.y += if step < 80 { -3.0 } else { 3.0 };
        h.frame(&mut clip, vec![egui::Event::PointerMoved(at)]);
        seen.insert(clip.performance.arp.rate);
        labels.extend(
            painted_texts(&h)
                .into_iter()
                .filter(|t| t.starts_with("1/")),
        );
    }
    h.frame(&mut clip, vec![button(false, at)]);
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        crate::GRID_OPTIONS.to_vec(),
        "the drag went through all seven"
    );
    for r in crate::GRID_OPTIONS {
        let label = crate::grid_option_label(r);
        assert!(labels.contains(&label), "{label} shown in {labels:?}");
    }
    let end = clip.performance.arp.rate;
    undo(&mut clip);
    assert_eq!(
        clip.performance.arp.rate, 4,
        "one undo step for the gesture"
    );
    assert!(!clip.history.can_undo(), "the whole drag was one step");
    assert_ne!(end, 4, "the drag ended elsewhere");
}

#[test]
fn the_grid_labels_are_the_grid_options_labels() {
    let labels: Vec<String> = crate::GRID_OPTIONS
        .iter()
        .map(|&r| crate::grid_option_label(r))
        .collect();
    assert_eq!(labels, crate::GRID_LABELS);
}

#[test]
fn the_arp_row_sits_above_chance_fits_the_pane_and_has_no_pattern_caption() {
    let mut clip = MidiClip::new(1, "P".to_string());
    arping(&mut clip);
    let h = rig(&mut clip);
    let content = frame_content(&h, rect(&h, "pane"));
    for part in ["arp_pattern", "arp_rate", "arp_range"] {
        let r = rect(&h, part);
        assert!(content.contains_rect(r), "{part} at {r:?}, {content:?}");
        assert!(rect(&h, "Arp title").bottom() <= r.top(), "{part}");
    }
    for part in ["arp_rate", "arp_range"] {
        assert!(
            rect(&h, part).top() > rect(&h, "arp_pattern").bottom(),
            "{part}"
        );
    }
    assert!(rect(&h, "arp_range").bottom() < rect(&h, "chance").top());
    assert_eq!(GEOMETRY.try_get(&h.ctx, "Pattern caption"), None);
    assert!(!painted_texts(&h).iter().any(|t| t == "Pattern"));
    // Rate and Range under Humanize's first and second knobs, the Pattern as wide as its
    // longest name needs.
    assert_eq!(
        rect(&h, "arp_range").center().x,
        rect(&h, "humanize_length").center().x
    );
    let font = egui::TextStyle::Button.resolve(&h.ctx.global_style());
    let widest = arp_patterns::Pattern::ALL
        .iter()
        .map(|p| {
            h.ctx.fonts_mut(|f| {
                f.layout_no_wrap(p.name().into(), font.clone(), egui::Color32::WHITE)
                    .size()
                    .x
            })
        })
        .fold(0.0, f32::max);
    let spacing = h.ctx.global_style().spacing.clone();
    let room = widest + 2.0 * spacing.button_padding.x + spacing.icon_width + spacing.icon_spacing;
    assert!(room <= rect(&h, "arp_pattern").width(), "{room}");
}

#[test]
fn in_a_420_px_high_window_the_rows_scroll_above_a_foot_and_a_checkbox_that_stay_inside_it() {
    let size = egui::vec2(700.0, 420.0);
    let mut clip = MidiClip::new(1, "P".to_string());
    arping(&mut clip);
    let mut h = Harness::with(crate::fonts::context(), size);
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    let (viewport, content) = (rect(&h, "rows_viewport"), rect(&h, "rows_content"));
    assert!(
        content.height() > viewport.height(),
        "{content:?} fits {viewport:?}"
    );
    assert!(rect(&h, "pane").contains_rect(viewport), "{viewport:?}");
    for part in ["foot", "midi_effects"] {
        let r = rect(&h, part);
        assert!(
            r.bottom() <= size.y && r.top() >= viewport.bottom(),
            "{part} at {r:?}"
        );
    }
    // The wheel over the rows brings the last row into view.
    // Over a title's row, not a knob, which would take the wheel itself.
    let at = viewport.left_top() + egui::vec2(4.0, 4.0);
    h.frame(&mut clip, vec![egui::Event::PointerMoved(at)]);
    for _ in 0..10 {
        h.frame(
            &mut clip,
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -200.0),
                modifiers: egui::Modifiers::NONE,
                phase: egui::TouchPhase::Move,
            }],
        );
    }
    let last = rect(&h, "velocity_offset");
    let viewport = rect(&h, "rows_viewport");
    assert!(
        last.bottom() <= viewport.bottom() + 0.5 && last.top() >= viewport.top(),
        "{last:?} in {viewport:?}"
    );
}

/// Clicks the Print pill and returns whether the two frames asked for a Print.
fn click_for_print(h: &mut Harness, clip: &mut MidiClip) -> bool {
    let at = rect(h, "print").center();
    let pressed = h.frame(clip, vec![egui::Event::PointerMoved(at), button(true, at)]);
    let released = h.frame(clip, vec![button(false, at)]);
    pressed.print || released.print
}

#[test]
fn a_neutral_panel_asks_for_no_print() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let mut h = rig(&mut clip);
    assert!(!click_for_print(&mut h, &mut clip));
}

#[test]
fn a_print_click_returns_the_request_and_changes_nothing_in_the_pane() {
    let mut clip = MidiClip::new(1, "P".to_string());
    arping(&mut clip);
    let (performance, effects) = (clip.performance.clone(), clip.skips_midi_effects);
    let mut h = rig(&mut clip);
    assert!(click_for_print(&mut h, &mut clip));
    assert_eq!(
        (clip.performance.clone(), clip.skips_midi_effects),
        (performance, effects)
    );
    assert!(!clip.history.can_undo(), "no clip-history step");
}

#[test]
fn there_is_no_print_without_arp() {
    let mut clip = MidiClip::new(1, "P".to_string());
    arping(&mut clip);
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "print");
    h.frame(&mut clip, Vec::new());
    assert_eq!(GEOMETRY.try_get(&h.ctx, "print_without_arp"), None);
    assert_eq!(GEOMETRY.try_get(&h.ctx, "print_flat"), None);
}

#[test]
fn rand_then_each_pass_share_one_line() {
    let mut clip = MidiClip::new(1, "P".to_string());
    performing(&mut clip);
    let h = rig(&mut clip);
    let (rand, each) = (rect(&h, "rand"), rect(&h, "each_pass"));
    assert!(rand.right() <= each.left(), "{rand:?} then {each:?}");
    assert!((rand.center().y - each.center().y).abs() <= 0.5);
    let content = frame_content(&h, rect(&h, "pane"));
    assert!(content.contains_rect(rand) && content.contains_rect(each));
    let texts = painted_texts(&h);
    for old in ["Dice", "Vary per pass"] {
        assert!(!texts.iter().any(|t| t == old), "{old}");
    }
}

#[test]
fn print_and_init_are_as_wide_as_the_arp_dropdown() {
    let mut clip = MidiClip::new(1, "P".to_string());
    performing(&mut clip);
    let h = rig(&mut clip);
    let (print, init, arp) = (rect(&h, "print"), rect(&h, "init"), rect(&h, "arp_pattern"));
    for (name, r) in [("print", print), ("init", init)] {
        assert!(
            (r.width() - arp.width()).abs() <= 0.5,
            "{name} {r:?} vs {arp:?}"
        );
        assert!((r.left() - arp.left()).abs() <= 0.5, "{name}");
    }
    assert!(print.bottom() <= init.top(), "Init under Print");
    assert!(
        rect(&h, "rand").bottom() <= print.top(),
        "Print under the Rand line"
    );
    let (foot, content) = (rect(&h, "foot"), frame_content(&h, rect(&h, "pane")));
    assert!(foot.contains_rect(print) && foot.contains_rect(init));
    assert!(content.contains_rect(print) && content.contains_rect(init));
    assert!(rect(&h, "midi_effects").top() >= foot.bottom());
}

/// A clip with every section on, its seed rolled and each pass and the checkbox set.
fn everything_on(clip: &mut MidiClip) {
    shown(clip);
    let p = &mut clip.performance;
    p.arp.pattern = Some(arp_patterns::Pattern::Up);
    p.arp.rate = 12;
    p.arp.range = 3;
    p.strum.direction = Some(StrumDirection::Down);
    p.strum.speed = 30;
    p.chance = crate::midi_performance::Chance {
        chance: 40,
        skew: 20,
        protect_root: true,
    };
    p.flam.time = 20;
    p.flam.level = 80;
    p.flam.above = 50;
    p.humanize.timing = 10;
    p.humanize.velocity = 10;
    p.humanize.pan = 10;
    p.velocity.range = 1.5;
    p.velocity.offset = 12;
    p.vary_per_pass = true;
    clip.skips_midi_effects = true;
}

#[test]
fn init_sets_every_section_to_neutral_in_one_undo_step() {
    let mut clip = MidiClip::new(1, "P".to_string());
    everything_on(&mut clip);
    let before = clip.performance.clone();
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "init");
    assert!(clip.performance.is_neutral());
    let mut defaults = before.clone();
    defaults.reset_sections();
    assert_eq!(clip.performance, defaults);
    assert_eq!(clip.performance.seed, before.seed);
    assert!(clip.performance.vary_per_pass && clip.skips_midi_effects);
    undo(&mut clip);
    assert_eq!(clip.performance, before);
    assert!(!clip.history.can_undo(), "Init was one step");
}

#[test]
fn init_is_inactive_on_a_neutral_performance() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "init");
    assert!(
        !clip.history.can_undo(),
        "no undo step on a neutral performance"
    );
    // Its look is the inactive pill's: not the face it has with a section on.
    let face = |h: &Harness| {
        h.shapes.iter().find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text() == "Init" => Some((
                t.override_text_color,
                t.galley.job.sections[0].format.color,
                t.opacity_factor,
            )),
            _ => None,
        })
    };
    let neutral = face(&h);
    let mut on = MidiClip::new(1, "P".to_string());
    everything_on(&mut on);
    let active = rig(&mut on);
    assert!(neutral.is_some() && face(&active).is_some());
    assert_ne!(neutral, face(&active));
}

#[test]
fn the_pane_casts_a_shadow_left_and_below() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let h = rig(&mut clip);
    let pane = rect(&h, "pane");
    fn flatten(shape: &egui::Shape, out: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| flatten(s, out)),
            other => out.push(other.clone()),
        }
    }
    let mut flat = Vec::new();
    for c in &h.shapes {
        flatten(&c.shape, &mut flat);
    }
    let shadow = flat
        .iter()
        .find_map(|shape| match shape {
            egui::Shape::Rect(r) if r.blur_width > 0.0 && r.fill.a() > 0 => Some(r.rect),
            _ => None,
        })
        .expect("a blurred rectangle: the frame's shadow");
    assert!(shadow.left() < pane.left(), "{shadow:?} left of {pane:?}");
    assert!(shadow.bottom() > pane.bottom(), "{shadow:?} below {pane:?}");
    // Not to the right: the pane sits against the window's edge.
    assert!(
        shadow.right() <= pane.right() + 0.5,
        "{shadow:?} past {pane:?}"
    );
    // The pane's frame is the window frame: its fill and its stroke.
    let frame = performance_pane::pane_frame(&h.ctx.global_style());
    assert!(flat.iter().any(|shape| matches!(shape,
        egui::Shape::Rect(r) if r.rect == pane && r.fill == frame.fill)));
}

#[test]
fn the_knobs_are_mid_sized_arcs() {
    let mut clip = MidiClip::new(1, "P".to_string());
    performing(&mut clip);
    clip.performance.humanize.timing = 37;
    let h = rig(&mut clip);
    let knob = rect(&h, "humanize_timing");
    assert_eq!(knob.width(), crate::ui::KnobSize::M.px());
    assert_eq!(knob.height(), crate::ui::KnobSize::M.px());
    // The accent arc is a path inside the knob; the value is not written in its centre.
    assert!(
        h.shapes.iter().any(|c| matches!(&c.shape,
            egui::Shape::Path(p) if knob.expand(1.0).contains_rect(p.visual_bounding_rect()))),
        "an arc inside {knob:?}"
    );
    assert!(
        !painted_texts(&h).iter().any(|t| t == "37%" || t == "37"),
        "no number in the centre"
    );
}

#[test]
fn the_checkbox_fits_inside_the_frame() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let h = rig(&mut clip);
    let content = frame_content(&h, rect(&h, "pane"));
    let checkbox = rect(&h, "midi_effects");
    assert!(
        content.contains_rect(checkbox),
        "{checkbox:?} in {content:?}"
    );
    let label = h
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text().contains("MIDI effects") => {
                Some(t.visual_bounding_rect())
            }
            _ => None,
        })
        .expect("the label is painted");
    assert!(content.contains_rect(label), "{label:?} in {content:?}");
}

#[test]
fn no_reset_centre_pill() {
    let mut clip = MidiClip::new(1, "P".to_string());
    performing(&mut clip);
    clip.performance.velocity.range = 0.5;
    let h = rig(&mut clip);
    assert_eq!(GEOMETRY.try_get(&h.ctx, "reset_centre"), None);
}

// ------------------------------------------------------------ the Performance toggle

#[test]
fn performance_sits_right_of_ghost_notes_at_the_windows_right_edge_at_two_window_widths() {
    for width in [WINDOW_SIZE.x, 1200.0] {
        let mut clip = MidiClip::new(1, "P".to_string());
        let mut h = Harness::with(crate::fonts::context(), egui::vec2(width, 560.0));
        h.frame(&mut clip, Vec::new());
        let (ghost, toggle) = (rect(&h, "ghost_notes"), rect(&h, "performance_toggle"));
        assert!(toggle.left() > ghost.right(), "{toggle:?} after {ghost:?}");
        assert!((toggle.center().y - ghost.center().y).abs() <= 0.5);
        // The CentralPanel's own margin is all that is right of it.
        assert!(
            toggle.right() <= width && width - toggle.right() <= 10.0,
            "{toggle:?} in a window {width} wide"
        );
    }
}

/// How wide the grid is in a CentralPanel `width` wide with no pane.
fn whole_width(width: f32) -> f32 {
    let ctx = crate::fonts::context();
    let mut available = 0.0;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, WINDOW_SIZE.y),
        )),
        ..Default::default()
    };
    let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| available = ui.available_width());
    });
    available
}

#[test]
fn with_performance_off_the_pane_is_not_drawn_and_the_grid_is_as_wide_as_the_window() {
    let mut clip = MidiClip::new(1, "P".to_string());
    let h = rig(&mut clip);
    assert_eq!(GEOMETRY.try_get(&h.ctx, "pane"), None);
    assert_eq!(h.screen(), WINDOW_SIZE);
    assert_eq!(clip.last_grid_width_px, whole_width(WINDOW_SIZE.x));
}

#[test]
fn the_pane_has_no_master_switch() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let h = rig(&mut clip);
    let pane = rect(&h, "pane");
    assert_eq!(GEOMETRY.try_get(&h.ctx, "master"), None);
    let texts_in_pane: Vec<String> = h
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Text(t) if pane.contains(t.pos) => Some(t.galley.text().to_string()),
            _ => None,
        })
        .collect();
    assert!(
        !texts_in_pane.iter().any(|t| t == "Performance"),
        "{texts_in_pane:?}"
    );
    // The first section's row starts at the pane's top, under no heading.
    assert!(rect(&h, "arp_pattern").top() - pane.top() < 30.0);
}

#[test]
fn the_window_keeps_its_size_when_the_pane_slides_in_and_out() {
    let mut clip = MidiClip::new(1, "P".to_string());
    let mut h = rig(&mut clip);
    let grid = clip.last_grid_width_px;
    click(&mut h, &mut clip, "performance_toggle");
    settle(&mut h, &mut clip);
    assert!(clip.show_performance_pane);
    assert_eq!(clip.last_grid_width_px, grid, "the grid kept its pixels");
    click(&mut h, &mut clip, "performance_toggle");
    settle(&mut h, &mut clip);
    assert_eq!(clip.last_grid_width_px, grid);
    assert!(h.size_requests.is_empty(), "{:?}", h.size_requests);
    assert_eq!(h.screen(), WINDOW_SIZE);
}

#[test]
fn a_window_opens_at_one_size_whether_its_clips_performance_is_on_or_off() {
    assert_eq!(WINDOW_SIZE, egui::vec2(760.0, 664.0));
    for on in [false, true] {
        let mut clip = MidiClip::new(1, "P".to_string());
        clip.show_performance_pane = on;
        let mut h = rig(&mut clip);
        h.frame(&mut clip, Vec::new());
        assert!(h.size_requests.is_empty(), "performance {on}");
    }
}

#[test]
fn at_the_default_window_size_the_pane_does_not_scroll() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let h = rig(&mut clip);
    let (viewport, content) = (rect(&h, "rows_viewport"), rect(&h, "rows_content"));
    assert!(
        content.height() <= viewport.height() + 0.5,
        "{content:?} scrolls in {viewport:?}"
    );
    // A 1366 x 768 screen keeps 100 px beside the window.
    const { assert!(WINDOW_SIZE.y <= 768.0 - 100.0) };
}

/// Frames enough for the slide to finish.
fn settle(h: &mut Harness, clip: &mut MidiClip) {
    let frames = (performance_pane::SLIDE_SECONDS / 0.05).ceil() as usize + 2;
    for _ in 0..frames {
        h.frame(clip, Vec::new());
    }
}

/// The pane's place once slid in, as far as the area fixes it: the right `PANE_WIDTH` of the
/// area below the toolbar (its height is its contents').
fn pane_at_rest(h: &Harness) -> egui::Rect {
    let area = rect(h, "grid_area");
    area.with_min_x(area.right() - performance_pane::PANE_WIDTH)
}

#[test]
fn once_slid_in_the_pane_is_the_right_166_px_of_the_grid_area_inside_the_window() {
    let mut clip = MidiClip::new(1, "P".to_string());
    let mut h = rig(&mut clip);
    click(&mut h, &mut clip, "performance_toggle");
    settle(&mut h, &mut clip);
    let pane = rect(&h, "pane");
    let at_rest = pane_at_rest(&h);
    assert_eq!(
        (pane.left(), pane.right()),
        (at_rest.left(), at_rest.right())
    );
    assert!((pane.top() - at_rest.top()).abs() < 0.5);
    assert!(pane.height() <= at_rest.height(), "{pane:?} in {at_rest:?}");
    assert_eq!(pane.width(), 166.0);
    assert!(
        egui::Rect::from_min_size(egui::Pos2::ZERO, WINDOW_SIZE).contains_rect(pane),
        "{pane:?}"
    );
}

#[test]
fn halfway_through_the_slide_the_panes_left_edge_is_between_the_windows_edge_and_its_place() {
    let mut clip = MidiClip::new(1, "P".to_string());
    let mut h = rig(&mut clip);
    let between = |h: &Harness| {
        GEOMETRY.try_get(&h.ctx, "pane").is_some_and(|pane| {
            pane.left() > pane_at_rest(h).left() + 1.0 && pane.left() < WINDOW_SIZE.x - 1.0
        })
    };
    click(&mut h, &mut clip, "performance_toggle");
    let mut seen_in = false;
    for _ in 0..6 {
        h.frame(&mut clip, Vec::new());
        seen_in |= between(&h);
    }
    assert!(seen_in, "a frame drew the pane on its way in");
    click(&mut h, &mut clip, "performance_toggle");
    assert!(!clip.show_performance_pane);
    let mut seen_out = between(&h);
    for _ in 0..6 {
        h.frame(&mut clip, Vec::new());
        seen_out |= between(&h);
    }
    assert!(seen_out, "a frame drew the pane on its way out");
}

#[test]
fn after_the_slide_out_nothing_of_the_pane_is_drawn_or_takes_a_click() {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let mut h = rig(&mut clip);
    let range_knob = rect(&h, "velocity_range").center();
    let midi_effects = rect(&h, "midi_effects").center();
    click(&mut h, &mut clip, "performance_toggle");
    settle(&mut h, &mut clip);
    assert_eq!(GEOMETRY.try_get(&h.ctx, "pane"), None);
    let texts = painted_texts(&h);
    assert!(
        !texts.iter().any(|t| t == "Ignore other MIDI effects"),
        "{texts:?}"
    );
    for at in [range_knob, midi_effects] {
        click_at(&mut h, &mut clip, at);
    }
    assert!(
        !clip.skips_midi_effects,
        "the click on the checkbox did nothing"
    );
    assert!(!clip.show_performance_pane);
}

/// A clip whose performance is on, with one note left of the pane (id 1, beat 1) and one
/// under it (id 2), both on pitch 60, drawn until the pane is in place.
fn a_note_each_side_of_the_pane() -> (Harness, MidiClip, egui::Pos2, egui::Pos2) {
    let mut clip = MidiClip::new(1, "P".to_string());
    shown(&mut clip);
    let mut h = rig(&mut clip);
    let grid = rect(&h, "note_grid");
    let visible_beats = clip.visible_bars * TimeSignature::COMMON.bar_beats();
    let beat_at = |x: f32| clip.scroll_beats + (x - grid.left()) / grid.width() * visible_beats;
    let under = beat_at(rect(&h, "pane").left() + 10.0).ceil();
    *clip.notes = vec![note(1, 60, 1.0, 1.0), note(2, 60, under, 1.0)];
    clip.next_note_id = 10;
    settle(&mut h, &mut clip);
    let (left, hidden) = (
        grid_point(&h, &clip, 1.5, 60),
        grid_point(&h, &clip, under + 0.5, 60),
    );
    assert!(rect(&h, "pane").contains(hidden), "{hidden:?}");
    assert!(!rect(&h, "pane").contains(left), "{left:?}");
    (h, clip, left, hidden)
}

#[test]
fn a_click_on_a_note_under_the_pane_does_not_select_it_and_one_left_of_it_does() {
    let (mut h, mut clip, left, hidden) = a_note_each_side_of_the_pane();
    click_at(&mut h, &mut clip, hidden);
    assert!(clip.selected_notes.is_empty(), "{:?}", clip.selected_notes);
    click_at(&mut h, &mut clip, left);
    assert!(clip.selected_notes.contains(&1));
    assert!(!clip.selected_notes.contains(&2));
}

#[test]
fn a_paint_drag_started_on_the_pane_paints_nothing_and_a_right_click_there_deletes_nothing() {
    let (mut h, mut clip, _, hidden) = a_note_each_side_of_the_pane();
    h.mode = PianoRollMode::Paint;
    let from = hidden + egui::vec2(0.0, 3.0 * ROW_H);
    super::pointer_and_key_tests::press_move_release(
        &mut h,
        &mut clip,
        from,
        from + egui::vec2(40.0, 0.0),
    );
    assert_eq!(clip.notes.len(), 2, "nothing painted");
    h.mode = PianoRollMode::Edit;
    h.frame(
        &mut clip,
        vec![
            egui::Event::PointerMoved(hidden),
            egui::Event::PointerButton {
                pos: hidden,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    h.frame(
        &mut clip,
        vec![egui::Event::PointerButton {
            pos: hidden,
            button: egui::PointerButton::Secondary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    settle(&mut h, &mut clip);
    assert_eq!(clip.notes.len(), 2, "no note erased or menu acted on");
    assert!(!clip.history.can_undo());
}

#[test]
fn the_wheel_over_the_pane_leaves_the_grid_where_it_is_and_left_of_it_scrolls_it() {
    let (mut h, mut clip, left, hidden) = a_note_each_side_of_the_pane();
    let wheel_at = |h: &mut Harness, clip: &mut MidiClip, at: egui::Pos2| {
        h.frame(clip, vec![egui::Event::PointerMoved(at)]);
        for _ in 0..6 {
            h.frame(
                clip,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -120.0),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                }],
            );
        }
        settle(h, clip);
        rect(h, "note_grid").top()
    };
    let top = rect(&h, "note_grid").top();
    assert_eq!(wheel_at(&mut h, &mut clip, hidden), top);
    assert_ne!(wheel_at(&mut h, &mut clip, left), top);
}

/// The real window loop, headless: a generator clip's window is its generator's editor, with
/// no Performance toggle.
#[test]
fn a_generator_clip_has_no_performance_toggle() {
    let mut app = crate::SlimphonicApp::new(egui::Context::default(), None, None);
    let id = app.create_generator_clip(
        crate::midi_generator::GeneratorKind::Schrittmacher,
        app.generator_init(),
    );
    let clip = app.midi_library.iter_mut().find(|c| c.id == id).unwrap();
    clip.show_piano_roll = true;
    let ctx = egui::Context::default();
    let mut texts = Vec::new();
    for _ in 0..3 {
        let output = crate::headless_frame::run_frame(
            &ctx,
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| app.draw_piano_roll_windows(&ui.ctx().clone()),
        );
        texts = output
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
    }
    assert!(texts.iter().any(|t| t == "Randomize all"), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "Performance"), "{texts:?}");
}

// ------------------------------------------------------------ the flash and the row tint

/// The fill of the note drawn at content beats `start..start + 1` on `pitch`'s row.
fn fill_at(h: &Harness, clip: &MidiClip, start: f32, pitch: u8) -> egui::Color32 {
    let centre =
        grid_point(h, clip, start, pitch).lerp(grid_point(h, clip, start + 1.0, pitch), 0.5);
    let rects = rects_at(h, centre);
    rects
        .iter()
        .find(|r| r.fill != egui::Color32::TRANSPARENT)
        .unwrap_or_else(|| panic!("no fill at {centre:?}: {rects:?}"))
        .fill
}

/// One note at beat 1 on C4, drawn with the playhead at `playhead` and C4 sounding or not.
fn one_note_at(playhead: Option<f32>, sounding: bool) -> (Harness, MidiClip) {
    let mut clip = MidiClip::new(1, "P".to_string());
    *clip.notes = vec![note(1, 60, 1.0, 1.0)];
    let mut h = rig(&mut clip);
    h.playhead = playhead;
    h.sounding = if sounding { vec![60] } else { Vec::new() };
    h.frame(&mut clip, Vec::new());
    (h, clip)
}

#[test]
fn a_note_flashes_white_at_its_start_and_returns_to_its_colour_over_a_sixteenth_of_a_bar() {
    let (h, clip) = one_note_at(None, false);
    let own = fill_at(&h, &clip, 1.0, 60);
    // A sixteenth of a 4/4 bar is a quarter beat.
    let (h, clip) = one_note_at(Some(1.0), true);
    assert_eq!(fill_at(&h, &clip, 1.0, 60), egui::Color32::WHITE);
    let (h, clip) = one_note_at(Some(1.125), true);
    assert_eq!(
        fill_at(&h, &clip, 1.0, 60),
        crate::blend_color(own, egui::Color32::WHITE, 0.5)
    );
    let (h, clip) = one_note_at(Some(1.25), true);
    assert_eq!(fill_at(&h, &clip, 1.0, 60), own);
}

#[test]
fn a_note_whose_pitch_sounds_but_whose_start_the_playhead_has_not_just_passed_keeps_its_own_colour()
{
    let (h, clip) = one_note_at(None, false);
    let own = fill_at(&h, &clip, 1.0, 60);
    for playhead in [Some(0.5), Some(1.6), None] {
        let (h, clip) = one_note_at(playhead, true);
        assert_eq!(fill_at(&h, &clip, 1.0, 60), own, "playhead {playhead:?}");
    }
}

#[test]
fn with_the_played_view_on_the_flash_follows_the_played_start() {
    let mut clip = MidiClip::new(1, "P".to_string());
    *clip.notes = vec![note(1, 60, 1.0, 1.0)];
    clip.show_performance_pane = true;
    clip.performance.humanize.timing = 10;
    let mut h = rig(&mut clip);
    h.played = Some(crate::midi_performance::PlayedNotes {
        written: [(
            1u64,
            crate::midi_performance::PlayedNote {
                start: 3.0,
                length: 1.0,
                velocity: 100,
                pan: None,
                tuning: None,
            },
        )]
        .into_iter()
        .collect(),
        ..Default::default()
    });
    h.playhead = Some(1.0);
    h.frame(&mut clip, Vec::new());
    assert_ne!(
        fill_at(&h, &clip, 3.0, 60),
        egui::Color32::WHITE,
        "not at the written start"
    );
    h.playhead = Some(3.0);
    h.frame(&mut clip, Vec::new());
    assert_eq!(fill_at(&h, &clip, 3.0, 60), egui::Color32::WHITE);
}

#[test]
fn an_added_note_flashes_at_its_own_start_at_half_opacity() {
    let mut clip = MidiClip::new(1, "P".to_string());
    let mut h = with_an_added_note(&mut clip);
    h.playhead = Some(0.5);
    h.frame(&mut clip, Vec::new());
    let (left, right) = (
        grid_point(&h, &clip, 0.5, 60),
        grid_point(&h, &clip, 1.0, 60),
    );
    let added = rects_at(&h, left.lerp(right, 0.5));
    assert_eq!(added.len(), 1, "{added:?}");
    assert_eq!(
        added[0].fill,
        egui::Color32::WHITE.gamma_multiply(played_view::ADDED_OPACITY)
    );
}

#[test]
fn a_skipped_note_does_not_flash() {
    let mut clip = MidiClip::new(1, "P".to_string());
    let mut h = with_a_skipped_note(&mut clip);
    h.playhead = Some(1.0);
    h.frame(&mut clip, Vec::new());
    let centre = grid_point(&h, &clip, 1.0, 60).lerp(grid_point(&h, &clip, 2.0, 60), 0.5);
    let skipped = rects_at(&h, centre);
    assert!(!skipped.is_empty());
    assert!(
        skipped.iter().all(|r| r.fill == egui::Color32::TRANSPARENT),
        "{skipped:?}"
    );
}

#[test]
fn a_sounding_pitch_tints_its_row_and_key_with_the_muted_note_colour_and_not_the_selection_stroke()
{
    let note_color = crate::theme::palette().clip_fill;
    let muted = crate::theme::muted_accent(note_color);
    let (h, clip) = one_note_at(None, true);
    let row = grid_point(&h, &clip, 0.0, 60).y;
    let fills: Vec<egui::Color32> = h
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Rect(r) if (r.rect.center().y - row).abs() < 1.0 => Some(r.fill),
            _ => None,
        })
        .collect();
    assert!(fills.contains(&muted), "the grid row: {fills:?}");
    // C4 is a white key: a little more of the note colour than the row.
    assert!(
        fills.contains(&crate::blend_color(muted, note_color, 0.2)),
        "the key: {fills:?}"
    );
    let stroke = crate::theme::palette().selection_stroke;
    assert!(
        !fills.iter().any(|f| [
            stroke,
            stroke.gamma_multiply(0.4),
            stroke.gamma_multiply(0.45)
        ]
        .contains(f)),
        "{fills:?}"
    );
}

#[test]
fn a_key_held_in_the_key_column_is_painted_in_the_note_colour_and_not_the_selection_stroke() {
    let note_color = crate::theme::palette().clip_fill;
    let muted = crate::theme::muted_accent(note_color);
    let pressed = crate::blend_color(muted, note_color, 0.35);
    let mut clip = MidiClip::new(1, "P".to_string());
    *clip.notes = vec![note(1, 60, 1.0, 1.0)];
    let mut h = rig(&mut clip);
    let grid = rect(&h, "note_grid");
    let y = grid_point(&h, &clip, 0.0, 60).y;
    let at = egui::pos2(grid.left() - KEY_COL_WIDTH / 2.0, y);
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(at), button(true, at)],
    );
    h.frame(&mut clip, Vec::new());
    let key_fills: Vec<egui::Color32> = h
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Rect(r) if r.rect.contains(at) && r.rect.width() <= KEY_COL_WIDTH => {
                Some(r.fill)
            }
            _ => None,
        })
        .collect();
    assert!(key_fills.contains(&pressed), "{key_fills:?}");
    let stroke = crate::theme::palette().selection_stroke;
    assert!(
        !key_fills.contains(&stroke.gamma_multiply(0.8)),
        "{key_fills:?}"
    );
    h.frame(&mut clip, vec![button(false, at)]);
}

// ------------------------------------------------------------ notes out of the project's key

/// Notes `(pitch, velocity)`, one a beat from beat 0, ids from 1, drawn in `key`.
fn notes_in(key: crate::midi_clip::NoteKey, notes: &[(u8, u8)]) -> (Harness, MidiClip) {
    let mut clip = MidiClip::new(1, "P".to_string());
    *clip.notes = notes
        .iter()
        .zip(0u64..)
        .map(|(&(pitch, velocity), i)| MidiNote {
            velocity,
            ..note(i + 1, pitch, i as f32, 1.0)
        })
        .collect();
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    h.project_key = key;
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    (h, clip)
}

const D_MINOR: crate::midi_clip::NoteKey =
    (2, crate::computer_keyboard::KeyboardScale::NaturalMinor);

#[test]
fn in_d_minor_a_d_an_f_and_an_a_are_drawn_in_the_key_blue_and_a_d_sharp_in_the_off_key_blue() {
    let palette = crate::theme::palette();
    let (h, clip) = notes_in(D_MINOR, &[(62, 100), (65, 100), (69, 100), (63, 100)]);
    assert_eq!(fill_at(&h, &clip, 0.0, 62), palette.clip_fill);
    assert_eq!(fill_at(&h, &clip, 1.0, 65), palette.clip_fill);
    assert_eq!(fill_at(&h, &clip, 2.0, 69), palette.clip_fill);
    assert_eq!(fill_at(&h, &clip, 3.0, 63), palette.clip_fill_off_key);
}

#[test]
fn under_plain_note_names_the_default_an_off_key_note_is_still_drawn_in_the_off_key_blue() {
    let layout = crate::computer_keyboard::KeyboardLayout {
        root: D_MINOR.0,
        scale: D_MINOR.1,
        ..Default::default()
    };
    assert_eq!(
        layout.spelling,
        crate::computer_keyboard::NoteSpelling::Plain
    );
    assert_eq!(layout.note_key(), None, "no spelling key under Plain");
    let (h, clip) = notes_in((layout.root, layout.scale), &[(63, 100)]);
    assert_eq!(
        fill_at(&h, &clip, 0.0, 63),
        crate::theme::palette().clip_fill_off_key
    );
}

#[test]
fn the_key_blue_and_the_off_key_blue_differ_clearly_at_velocity_40_and_at_127() {
    for velocity in [40, 127] {
        let (h, clip) = notes_in(D_MINOR, &[(62, velocity), (63, velocity)]);
        let (in_key, off_key) = (fill_at(&h, &clip, 0.0, 62), fill_at(&h, &clip, 1.0, 63));
        let distance: i32 = [
            (in_key.r(), off_key.r()),
            (in_key.g(), off_key.g()),
            (in_key.b(), off_key.b()),
        ]
        .iter()
        .map(|&(a, b)| (i32::from(a) - i32::from(b)).abs())
        .sum();
        assert!(
            distance >= 20,
            "velocity {velocity}: {in_key:?} vs {off_key:?} ({distance})"
        );
    }
}

#[test]
fn changing_the_key_from_d_minor_to_c_major_recolours_a_b_on_the_next_frame() {
    let palette = crate::theme::palette();
    let (mut h, mut clip) = notes_in(D_MINOR, &[(71, 100)]);
    assert_eq!(fill_at(&h, &clip, 0.0, 71), palette.clip_fill_off_key);
    h.project_key = (0, crate::computer_keyboard::KeyboardScale::Major);
    h.frame(&mut clip, Vec::new());
    assert_eq!(fill_at(&h, &clip, 0.0, 71), palette.clip_fill);
}

#[test]
fn an_added_arp_step_is_coloured_by_its_own_pitch() {
    use crate::midi_performance::{AddedNote, PlayedNote, PlayedNotes};
    let palette = crate::theme::palette();
    let mut clip = MidiClip::new(1, "P".to_string());
    *clip.notes = vec![note(1, 62, 2.0, 1.0)];
    flamming(&mut clip);
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    let step = |start: f32, pitch: u8| AddedNote {
        start,
        length: 1.0,
        pitch,
        velocity: 100,
    };
    h.played = Some(PlayedNotes {
        written: [(
            1u64,
            PlayedNote {
                start: 2.0,
                length: 1.0,
                velocity: 100,
                pan: None,
                tuning: None,
            },
        )]
        .into_iter()
        .collect(),
        skipped: Default::default(),
        // An octave up from the D, in key; a D sharp an octave up, out of it.
        added: vec![step(0.0, 74), step(1.0, 75)],
    });
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    let half = |c: egui::Color32| c.gamma_multiply(played_view::ADDED_OPACITY);
    assert_eq!(fill_at(&h, &clip, 0.0, 74), half(palette.clip_fill));
    assert_eq!(fill_at(&h, &clip, 1.0, 75), half(palette.clip_fill_off_key));
}

#[test]
fn an_off_key_note_flashes_white_and_returns_to_the_off_key_blue() {
    let (mut h, mut clip) = notes_in(D_MINOR, &[(63, 100)]);
    h.playhead = Some(0.0);
    h.frame(&mut clip, Vec::new());
    assert_eq!(fill_at(&h, &clip, 0.0, 63), egui::Color32::WHITE);
    h.playhead = Some(0.25);
    h.frame(&mut clip, Vec::new());
    assert_eq!(
        fill_at(&h, &clip, 0.0, 63),
        crate::theme::palette().clip_fill_off_key
    );
}

#[test]
fn a_selected_off_key_note_has_the_off_key_fill_and_the_selection_outline() {
    let palette = crate::theme::palette();
    let (mut h, mut clip) = notes_in(D_MINOR, &[(63, 100)]);
    clip.selected_notes.insert(1);
    h.frame(&mut clip, Vec::new());
    assert_eq!(fill_at(&h, &clip, 0.0, 63), palette.clip_fill_off_key);
    let centre = grid_point(&h, &clip, 0.0, 63).lerp(grid_point(&h, &clip, 1.0, 63), 0.5);
    let strokes: Vec<egui::Color32> = rects_at(&h, centre)
        .iter()
        .filter(|r| r.stroke.width > 0.0)
        .map(|r| r.stroke.color)
        .collect();
    assert_eq!(strokes, vec![palette.selection_stroke]);
}

#[test]
fn clicking_ghost_notes_steps_on_expand_off_on_and_paints_the_octave_copies_dimmer() {
    let mut clip = MidiClip::new(1, "P".to_string());
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    h.ghosts = vec![GhostClip {
        notes: vec![note(10, 60, 0.0, 1.0)],
        transpose_beats: 0.0,
    }];
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    let full = crate::theme::palette().ghost_note.gamma_multiply(0.35);
    let strokes = |h: &Harness, clip: &MidiClip, pitch| {
        let centre = grid_point(h, clip, 0.0, pitch).lerp(grid_point(h, clip, 1.0, pitch), 0.5);
        rects_at(h, centre)
            .iter()
            .map(|r| r.stroke.color)
            .collect::<Vec<_>>()
    };
    assert_eq!(clip.ghost_notes, GhostNotes::On);
    assert_eq!(strokes(&h, &clip, 60), vec![full]);
    assert!(strokes(&h, &clip, 72).is_empty());
    click(&mut h, &mut clip, "ghost_notes");
    assert_eq!(clip.ghost_notes, GhostNotes::Expand);
    h.frame(&mut clip, Vec::new());
    assert_eq!(strokes(&h, &clip, 60), vec![full]);
    for pitch in [48, 72] {
        assert_eq!(strokes(&h, &clip, pitch), vec![full.gamma_multiply(0.5)]);
    }
    click(&mut h, &mut clip, "ghost_notes");
    assert_eq!(clip.ghost_notes, GhostNotes::Off);
    h.frame(&mut clip, Vec::new());
    assert!(strokes(&h, &clip, 60).is_empty());
    click(&mut h, &mut clip, "ghost_notes");
    assert_eq!(clip.ghost_notes, GhostNotes::On);
}

#[test]
fn ghost_notes_keep_their_outline_whether_in_key_or_not() {
    let mut clip = MidiClip::new(1, "P".to_string());
    *clip.notes = vec![note(1, 62, 3.0, 1.0)];
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    h.project_key = D_MINOR;
    h.ghosts = vec![GhostClip {
        notes: vec![note(10, 62, 0.0, 1.0), note(11, 63, 1.0, 1.0)],
        transpose_beats: 0.0,
    }];
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    let ghost = crate::theme::palette().ghost_note.gamma_multiply(0.35);
    for (start, pitch) in [(0.0, 62), (1.0, 63)] {
        let centre = grid_point(&h, &clip, start, pitch)
            .lerp(grid_point(&h, &clip, start + 1.0, pitch), 0.5);
        let rects = rects_at(&h, centre);
        assert!(!rects.is_empty(), "no ghost on {pitch}");
        for r in rects {
            assert_eq!(
                (r.fill, r.stroke.color),
                (egui::Color32::TRANSPARENT, ghost),
                "{pitch}"
            );
        }
    }
}

/// Every knob of the pane: its geometry key, a way to turn it off its default and a check
/// that it reads its section's default again.
type KnobCase = (&'static str, fn(&mut Performance), fn(&Performance) -> bool);

const KNOBS: &[KnobCase] = &[
    (
        "chance",
        |p| p.chance.chance = 40,
        |p| p.chance.chance == 100,
    ),
    (
        "chance_skew",
        |p| p.chance.skew = 30,
        |p| p.chance.skew == 0,
    ),
    ("arp_rate", |p| p.arp.rate = 12, |p| p.arp.rate == 4),
    ("arp_range", |p| p.arp.range = 3, |p| p.arp.range == 1),
    (
        "strum_speed",
        |p| p.strum.speed = 30,
        |p| p.strum.speed == Strum::default().speed,
    ),
    ("flam_time", |p| p.flam.time = 20, |p| p.flam.time == 0),
    ("flam_level", |p| p.flam.level = 80, |p| p.flam.level == 50),
    ("flam_above", |p| p.flam.above = 60, |p| p.flam.above == 0),
    (
        "humanize_timing",
        |p| p.humanize.timing = 10,
        |p| p.humanize.timing == 0,
    ),
    (
        "humanize_length",
        |p| p.humanize.length = 10,
        |p| p.humanize.length == 0,
    ),
    (
        "humanize_release",
        |p| p.humanize.release_velocity = 10,
        |p| p.humanize.release_velocity == 0,
    ),
    (
        "randomize_velocity",
        |p| p.humanize.velocity = 10,
        |p| p.humanize.velocity == 0,
    ),
    (
        "humanize_pan",
        |p| p.humanize.pan = 10,
        |p| p.humanize.pan == 0,
    ),
    (
        "humanize_tuning",
        |p| p.humanize.tuning = 10,
        |p| p.humanize.tuning == 0,
    ),
    (
        "velocity_range",
        |p| p.velocity.range = 1.6,
        |p| p.velocity.range == 1.0,
    ),
    (
        "velocity_offset",
        |p| p.velocity.offset = 20,
        |p| p.velocity.offset == 0,
    ),
];

#[test]
fn a_double_click_resets_every_knob_to_its_neutral_value() {
    for (part, turn, is_default) in KNOBS {
        let mut clip = MidiClip::new(1, "P".to_string());
        shown(&mut clip);
        turn(&mut clip.performance);
        let mut h = tall_rig(&mut clip);
        assert!(
            !is_default(&clip.performance),
            "{part} starts off its default"
        );
        let at = rect(&h, part).center();
        h.frame(&mut clip, vec![egui::Event::PointerMoved(at)]);
        for _ in 0..2 {
            h.frame(&mut clip, vec![button(true, at)]);
            h.frame(&mut clip, vec![button(false, at)]);
        }
        assert!(is_default(&clip.performance), "{part} after a double-click");
        undo(&mut clip);
        assert!(
            !is_default(&clip.performance),
            "{part}: undo brings the value back"
        );
        assert!(!clip.history.can_undo(), "{part}: the reset was one step");
    }
}

/// The house knob types a value on a right-click (and offers Reset in the Shift menu), so a
/// right-click here changes nothing and makes no undo step.
#[test]
fn a_right_click_on_a_knob_resets_nothing_and_makes_no_undo_step() {
    for (part, turn, is_default) in KNOBS {
        let mut clip = MidiClip::new(1, "P".to_string());
        shown(&mut clip);
        turn(&mut clip.performance);
        let mut h = tall_rig(&mut clip);
        let at = rect(&h, part).center();
        let secondary = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.frame(&mut clip, vec![egui::Event::PointerMoved(at)]);
        h.frame(&mut clip, vec![secondary(true)]);
        h.frame(&mut clip, vec![secondary(false)]);
        assert!(!is_default(&clip.performance), "{part}");
        assert!(!clip.history.can_undo(), "{part}");
    }
}
