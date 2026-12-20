//! Name tags on the Tracks lanes through real frames: which pieces paint which tags.

use super::central_panel_smoke_tests::{clips_on_three_tracks, layout_at};
use super::cut_tool_tests::frame;
use crate::collab::locks::Holding;
use crate::project::pieces::PieceName;
use crate::InstrumentKind;

/// The texts of the tags a frame painted, in paint order.
fn tags_painted(out: &egui::FullOutput) -> Vec<String> {
    let text = |c: &egui::epaint::ClippedShape| match &c.shape {
        egui::Shape::Text(t) => Some(t.galley.text().to_string()),
        _ => None,
    };
    let is_tag = |t: &String| ["studio-pc", "laptop"].iter().any(|n| t.starts_with(n));
    out.shapes.iter().filter_map(text).filter(is_tag).collect()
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
    // (row, what is held and by whom, the tags painted in order)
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
        (0, vec![(clip, pc)], vec!["studio-pc"]),
        // Where a clip reaches the lane's left edge, the lane's tag is painted last.
        (
            0,
            vec![(clip, pc), (lane, laptop)],
            vec!["studio-pc", "laptop L"],
        ),
        // A Bus has no lane: its Sound's tag stands at the left of the empty area.
        (3, vec![(sound, pc)], vec!["studio-pc S"]),
    ];
    for (row, held, painted) in cases {
        let (mut app, ctx, _) = clips_on_three_tracks(&[(0, 0.0)]);
        app.add_track(InstrumentKind::Bus);
        let (track, clip_id) = (app.tracks[row].id, app.tracks[0].midi_instances[0].midi_id);
        for (piece, (id, label)) in &held {
            let holding = Holding {
                id: *id,
                label: (*label).into(),
            };
            app.save.locks.others.insert(piece(track, clip_id), holding);
        }
        layout_at(&mut app, &ctx, 1200.0);
        let out = frame(&mut app, &ctx, 1.0, egui::Modifiers::NONE, vec![]);
        assert_eq!(
            tags_painted(&out),
            painted,
            "row {row}, held {} pieces",
            held.len()
        );
    }
}
