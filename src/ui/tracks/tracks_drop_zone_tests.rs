use super::row_drop_target_tests::kind_of_drag;
use super::*;
use crate::lane_owner::LaneOwner;

const ROW_HEIGHT: f32 = crate::settings::TrackLayoutConfig::DEFAULT.standard_height;
const ROW_GAP: f32 = crate::settings::TrackLayoutConfig::DEFAULT.track_spacing;

const SPLIT: f32 = 200.0;

/// Where the empty lanes end in these tests: well below the add slot.
const LANES_BOTTOM: f32 = 600.0;

/// Three stacked rows (with a gap) and the add slot below them.
fn rows() -> (Vec<egui::Rect>, egui::Rect) {
    let row =
        |top: f32| egui::Rect::from_min_size(egui::pos2(10.0, top), egui::vec2(900.0, ROW_HEIGHT));
    let rows: Vec<_> = (0..3)
        .map(|i| row(30.0 + i as f32 * (ROW_HEIGHT + ROW_GAP)))
        .collect();
    let add = row(30.0 + 3.0 * (ROW_HEIGHT + ROW_GAP));
    (rows, add)
}

fn lane_of(row: egui::Rect) -> egui::Rect {
    egui::Rect::from_x_y_ranges(SPLIT..=row.right(), row.y_range())
}

fn view() -> TimelineView {
    TimelineView::new(4.0, 0.0, 4.0)
}

/// Which zone, if any, `pos` lands in over every row plus the add slot.
fn classify(pos: egui::Pos2) -> Vec<TracksDropZone> {
    let (rows, add) = rows();
    let mut zones: Vec<_> = rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            tracks_drop_zone(pos, TracksRow::Track(i), *r, SPLIT, view(), lane_of(*r))
        })
        .collect();
    zones.extend(tracks_drop_zone(
        pos,
        TracksRow::BelowTracks {
            lanes_bottom: LANES_BOTTOM,
        },
        add,
        SPLIT,
        view(),
        lane_of(add),
    ));
    zones
}

#[test]
fn each_row_splits_into_header_and_lane_at_the_separator() {
    let (rows, _) = rows();
    for (i, r) in rows.iter().enumerate() {
        let y = r.center().y;
        assert_eq!(
            classify(egui::pos2(SPLIT - 0.5, y)),
            [TracksDropZone::Header { track_idx: i }]
        );
        assert_eq!(
            classify(egui::pos2(20.0, y)),
            [TracksDropZone::Header { track_idx: i }]
        );
        // The split itself is the lane's first pixel: beat 0.
        assert_eq!(
            classify(egui::pos2(SPLIT, y)),
            [TracksDropZone::Lane {
                track_idx: i,
                beat: 0.0
            }]
        );
        let lane = lane_of(*r);
        let x = view().beat_to_x(lane, 6.0);
        assert_eq!(
            classify(egui::pos2(x, y)),
            [TracksDropZone::Lane {
                track_idx: i,
                beat: view().x_to_beat(lane, x)
            }]
        );
    }
}

#[test]
fn below_the_last_track_the_empty_headers_and_lanes_split_at_the_separator() {
    let (_, add) = rows();
    let y = add.center().y;
    assert_eq!(
        classify(egui::pos2(50.0, y)),
        [TracksDropZone::EmptyHeaders]
    );
    assert_eq!(
        classify(egui::pos2(SPLIT - 0.5, y)),
        [TracksDropZone::EmptyHeaders]
    );
    assert_eq!(
        classify(egui::pos2(SPLIT, y)),
        [TracksDropZone::EmptyLanes { beat: 0.0 }]
    );
    // Both sides reach on down to the footer.
    let below = add.bottom() + 20.0;
    let x = view().beat_to_x(lane_of(add), 6.0);
    let beat = view().x_to_beat(lane_of(add), x);
    assert_eq!(
        classify(egui::pos2(x, below)),
        [TracksDropZone::EmptyLanes { beat }]
    );
    assert_eq!(
        classify(egui::pos2(x, LANES_BOTTOM)),
        [TracksDropZone::EmptyLanes { beat }]
    );
    assert!(classify(egui::pos2(x, LANES_BOTTOM + 1.0)).is_empty());
    for pos in [
        egui::pos2(50.0, below),
        egui::pos2(add.left(), LANES_BOTTOM),
        egui::pos2(SPLIT - 0.5, LANES_BOTTOM),
    ] {
        assert_eq!(classify(pos), [TracksDropZone::EmptyHeaders], "{pos:?}");
    }
    assert!(classify(egui::pos2(50.0, LANES_BOTTOM + 1.0)).is_empty());
    assert!(classify(egui::pos2(add.left() - 1.0, below)).is_empty());
    // Past the pane's right edge, and in the gap between two rows:
    // nothing.
    assert!(classify(egui::pos2(add.right() + 1.0, below)).is_empty());
    let (rows, _) = rows();
    let gap_y = (rows[0].bottom() + rows[1].top()) / 2.0;
    assert!(classify(egui::pos2(500.0, gap_y)).is_empty());
    // Outside the pane horizontally.
    assert!(classify(egui::pos2(5.0, rows[0].center().y)).is_empty());
}

/// With the pane full of tracks the footer sits right under the add
/// row: the empty lanes are just its lane side, never shorter.
#[test]
fn the_empty_zones_are_never_shorter_than_the_add_row() {
    let (_, add) = rows();
    let lanes = below_tracks_lanes_rect(add, SPLIT, add.right(), add.top() + 2.0);
    assert_eq!(lanes, lane_of(add));
    let headers = below_tracks_headers_rect(add, SPLIT, add.top() + 2.0);
    assert_eq!(
        headers,
        egui::Rect::from_x_y_ranges(add.left()..=SPLIT, add.y_range())
    );
}

/// The two zones mirror each other across the split.
#[test]
fn the_empty_headers_mirror_the_empty_lanes() {
    let (_, add) = rows();
    let lanes = below_tracks_lanes_rect(add, SPLIT, add.right(), LANES_BOTTOM);
    let headers = below_tracks_headers_rect(add, SPLIT, LANES_BOTTOM);
    assert_eq!(headers.y_range(), lanes.y_range());
    assert_eq!((headers.left(), headers.right()), (add.left(), SPLIT));
    assert_eq!(lanes.left(), SPLIT);
}

#[test]
fn the_hint_shows_centred_only_where_it_fits() {
    let zone = egui::Rect::from_min_size(egui::pos2(200.0, 100.0), egui::vec2(400.0, 200.0));
    let text = egui::vec2(250.0, 14.0);
    let rect = drop_hint_rect(zone, text).expect("room enough");
    assert_eq!(rect.center(), zone.center());
    assert_eq!(rect.size(), text);
    // Too narrow, or too short: no hint.
    let narrow = egui::Rect::from_min_size(zone.min, egui::vec2(255.0, 200.0));
    assert_eq!(drop_hint_rect(narrow, text), None);
    let short = egui::Rect::from_min_size(zone.min, egui::vec2(400.0, 15.0));
    assert_eq!(drop_hint_rect(short, text), None);
}

/// The empty headers' hint sits centred under the "+ Add"
/// button, never on it, and only where it fits.
#[test]
fn the_headers_hint_sits_centred_below_the_add_button() {
    let (_, add) = rows();
    let zone = below_tracks_headers_rect(add, SPLIT, LANES_BOTTOM);
    let text = egui::vec2(150.0, 34.0);
    let rect = empty_headers_hint_rect(zone, add, text).expect("room enough");
    assert!(rect.top() >= add.bottom(), "clear of the button");
    assert_eq!(rect.center().x, zone.center().x);
    assert_eq!(rect.center().y, (add.bottom() + zone.bottom()) / 2.0);
    assert_eq!(rect.size(), text);
    // Only the add row's height below it: no room.
    let full = below_tracks_headers_rect(add, SPLIT, add.bottom() + 20.0);
    assert_eq!(empty_headers_hint_rect(full, add, text), None);
    // Wider than the column less its margins: no hint.
    let wide = egui::vec2(zone.width() - 2.0 * DROP_HINT_MARGIN + 1.0, 14.0);
    assert_eq!(empty_headers_hint_rect(zone, add, wide), None);
    // The add row scrolled out above the zone: centred in all of it.
    let scrolled = egui::Rect::from_x_y_ranges(zone.x_range(), 300.0..=LANES_BOTTOM);
    let rect = empty_headers_hint_rect(scrolled, add, text).expect("room enough");
    assert_eq!(rect.center(), scrolled.center());
}

/// The real text wraps to fit the real header column (no word wider
/// than it), and its lines are centred.
#[test]
fn the_headers_hint_wraps_to_the_header_column() {
    let ctx = crate::fonts::context();
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |_| {});
    let font = egui::TextStyle::Body.resolve(&ctx.global_style());
    let wrap = SPLIT - 10.0 - 2.0 * DROP_HINT_MARGIN;
    let job = drop_hint_job(
        crate::texts::text("tracks.empty_headers_hint"),
        font,
        egui::Color32::GRAY,
        wrap,
    );
    let galley = ctx.fonts_mut(|f| f.layout_job(job));
    assert!(galley.size().x <= wrap, "{:?}", galley.size());
    let zone = below_tracks_headers_rect(rows().1, SPLIT, LANES_BOTTOM);
    assert!(drop_hint_rect(zone, galley.size()).is_some());
}

fn plugin(features: &[&str]) -> DragPayload {
    DragPayload::Plugin(crate::AnyPluginInfo::from_arc(std::sync::Arc::new(
        crate::clap_host::ClapPluginInfo {
            path: "x.clap".into(),
            plugin_id: "x".into(),
            name: "X".into(),
            vendor: String::new(),
            features: features.iter().map(|f| f.to_string()).collect(),
            ..Default::default()
        },
    )))
}

/// Every payload on each side below the last track: a Browser payload
/// makes its track, a placed clip none.
#[test]
fn each_payload_creates_its_track_on_each_side_below_the_tracks() {
    use NewTrackDrop as N;
    let header = TracksDropZone::EmptyHeaders;
    let lanes = TracksDropZone::EmptyLanes { beat: 3.0 };
    let wav = DragPayload::Wav("a.wav".into());
    let midi = DragPayload::MidiFromLibrary(1);
    let automation = DragPayload::AutomationFromLibrary(1);
    let placed = |kind| DragPayload::Instance {
        kind,
        source: LaneOwner::Track(0),
        instance_id: 1,
        grab_offset_beats: 0.0,
    };
    let cases: [(&DragPayload, Option<N>, Option<N>); 9] = [
        (
            &plugin(&["instrument"]),
            Some(N::Instrument),
            Some(N::Instrument),
        ),
        (&plugin(&[]), None, None),
        // A MIDI effect is never a new track's instrument.
        (&plugin(&["instrument", "note-effect"]), None, None),
        (
            &wav,
            Some(N::SamplerWithSample),
            Some(N::SamplesTrackWithClip),
        ),
        (&midi, None, Some(N::EmptyInstrumentWithClip)),
        (&automation, None, Some(N::AutomationWithClip)),
        // A clip already placed on a track never makes one, of any kind.
        (&placed(ClipKind::Midi), None, None),
        (&placed(ClipKind::Sample), None, None),
        (&placed(ClipKind::Automation), None, None),
    ];
    for (i, (payload, on_header, on_lanes)) in cases.into_iter().enumerate() {
        assert_eq!(
            below_tracks_drop(header, payload, kind_of_drag(payload)),
            on_header,
            "case {i}"
        );
        assert_eq!(
            below_tracks_drop(lanes, payload, kind_of_drag(payload)),
            on_lanes,
            "case {i}"
        );
    }
    // A reorder never creates a track.
    let reorder = DragPayload::TrackReorder { track_id: 0 };
    assert_eq!(below_tracks_drop(header, &reorder, None), None);
    assert_eq!(below_tracks_drop(lanes, &reorder, None), None);
    // A track row's own zones are never "below the tracks".
    let row = TracksDropZone::Lane {
        track_idx: 0,
        beat: 0.0,
    };
    let instrument = plugin(&["instrument"]);
    assert_eq!(
        below_tracks_drop(row, &instrument, kind_of_drag(&instrument)),
        None
    );
}

/// The one label of every drag, which the ghost and the Status bar both read.
#[test]
fn every_drag_payload_has_one_glyph_and_name() {
    use crate::ui::icons;
    let app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let slot = || DragPayload::EffectSlot {
        from: crate::EffectChainId::Track(1),
        slot_id: 2,
        name: "Gate".into(),
    };
    let gone = DragPayload::Instance {
        kind: ClipKind::Sample,
        source: LaneOwner::Track(0),
        instance_id: 9,
        grab_offset_beats: 0.0,
    };
    let cases = [
        (
            DragPayload::Wav("a/kick.wav".into()),
            false,
            icons::SAMPLE,
            "kick.wav",
        ),
        (gone, false, icons::SAMPLE, "sample clip"),
        (slot(), false, icons::EFFECT, "Move Gate"),
        (slot(), true, icons::EFFECT, "Copy Gate"),
        (
            DragPayload::RouteConnection { source_track_id: 1 },
            false,
            icons::LINK,
            "Route",
        ),
        (
            DragPayload::TrackReorder { track_id: 1 },
            false,
            icons::REORDER,
            "Reorder",
        ),
    ];
    for (payload, copy, glyph, name) in cases {
        assert_eq!(app.drag_label(&payload, copy), (glyph, name.to_string()));
    }
}

#[test]
fn the_separator_rect_is_pixel_aligned_and_ends_at_the_split() {
    let y = egui::Rangef::new(0.0, 100.0);
    let r = tracks_separator_rect(200.0, y, 2.0, 1.0);
    assert_eq!((r.left(), r.right()), (198.0, 200.0));
    assert_eq!(r.y_range(), y);
    // A fractional split rounds to the nearest physical pixel.
    let r = tracks_separator_rect(200.3, y, 2.0, 1.0);
    assert_eq!(r.right(), 200.0);
    let r = tracks_separator_rect(200.3, y, 2.0, 2.0);
    assert_eq!(r.right(), 200.5);
}
