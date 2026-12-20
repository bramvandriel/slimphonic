//! Name tags on the Tracks lanes through real frames: which pieces paint which tags.

use super::central_panel_smoke_tests::{clips_on_three_tracks, layout_at};
use super::cut_tool_tests::frame;
use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::clip_placement::PlacementLength;
use crate::collab::locks::Holding;
use crate::project::pieces::PieceName;
use crate::InstrumentKind;

/// The texts of the tags a frame painted where they are seen, in paint order.
fn tags_painted(out: &egui::FullOutput) -> Vec<String> {
    let text = |c: &egui::epaint::ClippedShape| match &c.shape {
        egui::Shape::Text(t) if c.clip_rect.intersects(t.visual_bounding_rect()) => {
            Some(t.galley.text().to_string())
        }
        _ => None,
    };
    let is_tag = |t: &String| ["studio-pc", "laptop"].iter().any(|n| t.starts_with(n));
    out.shapes.iter().filter_map(text).filter(is_tag).collect()
}

fn hold(app: &mut crate::SlimphonicApp, piece: PieceName, (id, label): (u64, &str)) {
    let holding = Holding {
        id,
        label: label.into(),
    };
    app.save.locks.others.insert(piece, holding);
}

/// A piece of a track (first argument) or of its clip (second).
type PieceOf = fn(u64, u64) -> PieceName;

/// A row, what is held on it by whom, and the tags painted in order.
type Case = (
    usize,
    Vec<(PieceOf, (u64, &'static str))>,
    Vec<&'static str>,
);

#[test]
fn a_lane_wears_the_tags_of_what_others_hold_on_it_the_lanes_tag_over_the_clips() {
    let sound: PieceOf = |track, _| PieceName::Sound(track);
    let lane: PieceOf = |track, _| PieceName::Lane(track);
    let clip: PieceOf = |_, clip| PieceName::Clip(clip);
    let (pc, laptop) = ((1, "studio-pc"), (2, "laptop"));
    let cases: Vec<Case> = vec![
        (0, vec![], vec![]),
        (0, vec![(sound, pc)], vec!["studio-pc S"]),
        (0, vec![(lane, pc)], vec!["studio-pc L"]),
        (0, vec![(sound, pc), (lane, pc)], vec!["studio-pc"]),
        (
            0,
            vec![(sound, pc), (lane, laptop)],
            vec!["studio-pc S", "laptop L"],
        ),
        // One clip on both lanes: a tag on each, row 1's clip running far past the view.
        (0, vec![(clip, pc)], vec!["studio-pc", "studio-pc"]),
        (
            0,
            vec![(clip, pc), (lane, laptop)],
            vec!["studio-pc", "laptop L", "studio-pc"],
        ),
        // A Bus has no lane: its Sound's tag stands at the left of the empty area.
        (3, vec![(sound, pc)], vec!["studio-pc S"]),
    ];
    for (row, held, painted) in cases {
        let (mut app, ctx, _) = clips_on_three_tracks(&[(0, 0.0), (1, 0.0)]);
        app.tracks[1].midi_instances[0].placement.length = PlacementLength::Pinned(1000.0);
        app.add_track(InstrumentKind::Bus);
        let (track, clip_id) = (
            app.tracks[row].id,
            app.tracks[row.min(1)].midi_instances[0].midi_id,
        );
        for (piece, holder) in &held {
            hold(&mut app, piece(track, clip_id), *holder);
        }
        layout_at(&mut app, &ctx, 1200.0);
        let out = frame(&mut app, &ctx, 1.0, egui::Modifiers::NONE, vec![]);
        assert_eq!(
            tags_painted(&out),
            painted,
            "row {row}, held {held:?}",
            held = held.len()
        );
    }
}

#[test]
fn a_sample_clip_another_covers_wears_its_tag_only_where_it_is_seen() {
    let ctx = crate::fonts::context();
    // The second placement lies over the end of the first (8 beats, about 250 px): cutting
    // its corner off, a sliver of the first left, or crossfaded. The first wears its tag at the
    // end of the part seen along its bottom edge when that is 60 px or more.
    let cases = [
        (1.0, None, [0, 1]),
        (5.0, None, [1, 1]),
        (5.0, Some(0.5), [1, 1]),
    ];
    for (over, fade_in, want) in cases {
        let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        let track = app.add_track(InstrumentKind::Sample);
        let paths = [(0.0, "name_tag_under"), (over, "name_tag_over")].map(|(beat, name)| {
            let path = temp_wav(name, 44100, 4 * 44100);
            (
                app.create_sample_instance(track, &path, beat).unwrap(),
                path,
            )
        });
        app.tracks[track].sample_instances[1].fade_in.manual_secs = fade_in;
        let mut seen = Vec::new();
        for (id, _) in &paths {
            app.save.locks.others.clear();
            hold(&mut app, PieceName::Clip(*id), (1, "studio-pc"));
            layout_at(&mut app, &ctx, 1200.0);
            let out = frame(&mut app, &ctx, 1.0, egui::Modifiers::NONE, vec![]);
            seen.push(tags_painted(&out).len());
        }
        paths
            .iter()
            .for_each(|(_, path)| drop(std::fs::remove_file(path)));
        assert_eq!(seen, want, "fade in {fade_in:?}");
    }
}
