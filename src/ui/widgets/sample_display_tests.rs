//! Test-only: the bare sample display: one frame of it, and which picture source a zoom reads.

use super::*;
use crate::ui::panel_probe::{painted_shapes, probe_frame};

/// A 600 px display over ten seconds, loud in the one frame at 5 s: its plot, and the reads of
/// the original and of the edited trace.
fn frame_of(display: &mut SampleDisplay, ui: &mut egui::Ui) -> (egui::Rect, [usize; 2]) {
    frame_with(display, ui, &NoteStrip::default())
}

fn frame_with(
    display: &mut SampleDisplay,
    ui: &mut egui::Ui,
    strip: &NoteStrip,
) -> (egui::Rect, [usize; 2]) {
    let reads = [0, 0].map(std::cell::Cell::new);
    let read = |trace: usize, frame: i64| {
        reads[trace].set(reads[trace].get() + 1);
        [0.1, 0.9][usize::from(frame == 240_000)]
    };
    let sound = DisplaySound {
        frames: 480_000,
        rate: 48_000.0,
        channels: 2,
        read: [&|_, frame| read(0, frame), &|_, frame| read(1, frame)],
        picture: None,
        strip,
    };
    let grid = (&crate::tempo_map::TempoMap::flat(120.0), Default::default());
    let view = display.draw(ui, [600.0, 100.0].into(), Some(&sound), grid, "", "bar");
    (view.rect, reads.map(|r| r.get()))
}

#[test]
fn a_bare_display_draws_its_traces_in_the_view_it_gives_back() {
    let mut plot = egui::Rect::NOTHING;
    let shapes = painted_shapes(|ui| plot = frame_of(&mut SampleDisplay::zoomed_out(10.0), ui).0);
    assert_eq!(plot.size(), egui::vec2(600.0, 100.0));
    let bar = |s: &&egui::Shape| matches!(s, egui::Shape::Rect(r) if r.rect.width() < 1.5);
    let bars = shapes.iter().filter(bar).count();
    assert!(bars >= 3 * 600, "two traces and the RMS core: {bars}");
}

#[test]
fn a_scroll_reads_no_frames_zoomed_out_and_the_visible_ones_zoomed_in() {
    let mut display = SampleDisplay::zoomed_out(10.0);
    probe_frame(|ui| frame_of(&mut display, ui));
    // At 2 s a column has less than one overview bucket.
    for (visible, scroll, expected) in [(4.0, 3.0, 0), (2.0, 4.0, 192_000), (0.1, 4.95, 9_600)] {
        (display.visible_secs, display.scroll_secs) = (visible, scroll);
        let (_, reads) = probe_frame(|ui| frame_of(&mut display, ui));
        assert_eq!(reads, [expected; 2], "{visible} s in view");
        let loud = display.edited_peaks.iter().position(|p| p.1 > 0.5).unwrap() as f32;
        assert!((loud - (5.0 - scroll) / visible * 600.0).abs() <= 1.0);
    }
    (display.visible_secs, display.scroll_secs) = (10.0, 0.0);
    display.sound_changed();
    let (_, reads) = probe_frame(|ui| frame_of(&mut display, ui));
    assert_eq!(reads, [0, 960_000], "an edit reads the edited trace alone");
}

#[test]
fn a_note_strip_writes_each_name_where_its_area_starts_and_only_where_it_fits() {
    let tone = egui::Color32::from_rgb(1, 2, 3);
    let named = |(from, to, name): (f64, f64, &str)| crate::sample_analysis::NamedArea {
        from,
        to,
        name: name.to_string(),
    };
    let areas = [
        (8.0, f64::INFINITY, "…"),
        (1.0, 3.0, "Am/C"),
        (3.02, 3.4, "F#m/C#"),
        (3.42, 3.6, "C#7"),
        (4.0, 4.05, "A3"),
    ];
    type Marks<'a> = (&'a [(&'a str, f32)], &'a [f32]);
    // The names and the separators, in seconds: whole, then with the first start scrolled off and
    // the gaps wide enough for a separator at each end.
    let whole: Marks = (
        &[("Am/C", 1.0), ("F#m", 3.02), ("…", 8.0)],
        &[1.0, 3.02, 3.42, 3.6, 8.0],
    );
    let zoomed: Marks = (
        &[("Am/C", 1.5), ("F#m/C#", 3.02), ("C#7", 3.42)],
        &[3.0, 3.02, 3.4, 3.42],
    );
    for (visible, scroll, areas, (names, lines)) in [
        (10.0, 0.0, &areas[..], whole),
        (2.0, 1.5, &areas[..], zoomed),
        (10.0, 0.0, &[][..], (&[][..], &[][..])),
    ] {
        let names_in: Vec<_> = areas.iter().copied().map(named).collect();
        let strip = NoteStrip {
            names: names_in,
            tone,
            ..Default::default()
        };
        let mut display = SampleDisplay::zoomed_out(10.0);
        (display.visible_secs, display.scroll_secs) = (visible, scroll);
        let (mut plot, mut below) = (egui::Rect::NOTHING, 0.0);
        let shapes = painted_shapes(|ui| {
            plot = frame_with(&mut display, ui, &strip).0;
            below = ui.cursor().top() - plot.bottom() - 2.0 * ui.spacing().item_spacing.y;
        });
        assert_eq!(below, NOTE_STRIP_HEIGHT + WAVEFORM_SCROLLBAR_HEIGHT);
        let (mut texts, mut separators, mut frames) = (Vec::new(), Vec::new(), 0);
        for shape in &shapes {
            match shape {
                egui::Shape::Text(t) if t.pos.y > plot.bottom() => {
                    let color = t.galley.job.sections[0].format.color;
                    assert_eq!(color, theme::palette().clip_text);
                    texts.push((t.galley.text(), t.pos.x - 3.0))
                }
                egui::Shape::LineSegment { points, stroke } if stroke.color == tone => {
                    separators.push(points[0].x)
                }
                egui::Shape::Rect(r) if r.stroke.color == tone => frames += 1,
                _ => {}
            }
        }
        assert_eq!(frames, usize::from(!names.is_empty()));
        let x = |secs: f32| plot.left() + (secs - scroll) / visible * 600.0;
        let written: Vec<_> = texts.iter().map(|t| t.0).collect();
        assert_eq!(written, names.iter().map(|n| n.0).collect::<Vec<_>>());
        let drawn = texts.iter().map(|t| t.1).chain(separators.iter().copied());
        let drawn: Vec<f32> = drawn.collect();
        let expected = names.iter().map(|n| n.1).chain(lines.iter().copied());
        let expected: Vec<f32> = expected.map(x).collect();
        assert_eq!(drawn.len(), expected.len(), "{drawn:?} {expected:?}");
        let near = |(a, b): (&f32, &f32)| (a - b).abs() < 0.1;
        assert!(drawn.iter().zip(&expected).all(near), "{drawn:?}");
    }
}
