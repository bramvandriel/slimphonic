use super::channels_pane::{channel_feeds, draw, ChannelFeed, ZONES};
use crate::ui::effects_ui::{SidechainPick, SourcePicks};
use crate::{RouteTarget, TrackKind};
use eframe::egui;

const SILENT: f32 = f32::NEG_INFINITY;
const MASTER: RouteTarget = RouteTarget::Master;

fn feed(id: u64, peaks: [f32; 2]) -> ChannelFeed {
    ChannelFeed {
        id,
        name: format!("Track {id}"),
        colour: egui::Color32::from_rgb(200, 100, 50),
        reference: false,
        peaks,
    }
}

fn pick(id: u64, kind: TrackKind, routes_to: &[RouteTarget]) -> SidechainPick {
    SidechainPick {
        id,
        name: format!("T{id}"),
        color: None,
        kind,
        carries_audio: true,
        routes_to: routes_to.to_vec(),
    }
}

fn picks(tracks: Vec<SidechainPick>) -> SourcePicks {
    SourcePicks {
        levels: vec![[-6.0, -6.0]; tracks.len()],
        master_levels: [-3.0, -3.0],
        tracks,
        ..Default::default()
    }
}

fn ids(feeds: &[ChannelFeed]) -> Vec<u64> {
    feeds.iter().map(|f| f.id).collect()
}

/// One context, so the falls and holds carry from frame to frame.
struct Rig(egui::Context);

/// What a frame painted.
struct Frame {
    /// (left x, summed height) per bar, left to right.
    bars: Vec<(i32, f32)>,
    colours: Vec<egui::Color32>,
    /// y of every hold line.
    holds: Vec<f32>,
    texts: Vec<(String, f32)>,
    /// How many vertical lines (the separator) were drawn.
    separators: usize,
    /// Whether the row asked for another frame.
    repaints: bool,
}

impl Rig {
    fn new() -> Self {
        Self(crate::fonts::context())
    }

    /// The row at `time`, in a window `width` wide.
    fn frame(&self, feeds: &[ChannelFeed], time: f64, width: f32) -> Frame {
        let input = egui::RawInput {
            time: Some(time),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 400.0),
            )),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&self.0, input, |ui| draw(ui, feeds));
        let zone = |c: egui::Color32| ZONES.iter().any(|z| z.1.gamma_multiply(0.7) == c);
        let mut frame = Frame {
            bars: Vec::new(),
            colours: Vec::new(),
            holds: Vec::new(),
            texts: Vec::new(),
            separators: 0,
            // A moving bar asks for a frame at the motion pace; a still one for none.
            repaints: out.viewport_output[&egui::ViewportId::ROOT].repaint_delay
                < std::time::Duration::from_secs(1),
        };
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| match shape {
                egui::Shape::Rect(r) if zone(r.fill) => {
                    let x = r.rect.left() as i32;
                    match frame.bars.iter_mut().find(|b| b.0 == x) {
                        Some(b) => b.1 += r.rect.height(),
                        None => frame.bars.push((x, r.rect.height())),
                    }
                    frame.colours.push(r.fill);
                }
                egui::Shape::LineSegment { points, .. } if points[0].x == points[1].x => {
                    frame.separators += 1
                }
                egui::Shape::LineSegment { points, .. } => frame.holds.push(points[0].y),
                egui::Shape::Text(t) => frame.texts.push((t.galley.text().to_string(), t.pos.x)),
                _ => {}
            });
        }
        frame.bars.sort_by_key(|b| b.0);
        frame
    }
}

/// A bar `db` high on the 88 px, -60..0 bar.
fn height_of(db: f32) -> f32 {
    88.0 * (db + 60.0) / 60.0
}

#[test]
fn a_track_at_minus_6_dbfs_shows_minus_6_on_both_bars() {
    let frame = Rig::new().frame(&[feed(1, [-6.0, -6.0])], 0.0, 640.0);
    let heights: Vec<f32> = frame.bars.iter().map(|b| b.1).collect();
    assert_eq!(heights.len(), 2);
    assert!(heights.iter().all(|h| (h - height_of(-6.0)).abs() < 0.1));
}

#[test]
fn a_hard_left_track_shows_only_on_the_left() {
    let rig = Rig::new();
    let both = rig.frame(&[feed(1, [-6.0, -6.0])], 0.0, 640.0);
    let left = Rig::new().frame(&[feed(1, [-6.0, SILENT])], 0.0, 640.0);
    assert_eq!(left.bars.len(), 1);
    assert_eq!(left.bars[0].0, both.bars[0].0);
}

#[test]
fn the_three_colours_at_their_thresholds() {
    let shown = |db: f32| {
        Rig::new()
            .frame(&[feed(1, [db, SILENT])], 0.0, 640.0)
            .colours
    };
    let tint = |i: usize| ZONES[i].1.gamma_multiply(0.7);
    assert_eq!(shown(-12.1), [tint(0)]);
    assert_eq!(shown(-11.9), [tint(0), tint(1)]);
    assert_eq!(shown(-3.1), [tint(0), tint(1)]);
    assert_eq!(shown(-2.9), [tint(0), tint(1), tint(2)]);
}

#[test]
fn a_muted_track_falls_to_the_floor_at_20_db_per_second() {
    let rig = Rig::new();
    rig.frame(&[feed(1, [-6.0, -6.0])], 0.0, 640.0);
    let half = rig.frame(&[feed(1, [SILENT, SILENT])], 0.5, 640.0);
    assert!(
        (half.bars[0].1 - height_of(-16.0)).abs() < 0.1,
        "{:?}",
        half.bars
    );
    let floor = rig.frame(&[feed(1, [SILENT, SILENT])], 3.0, 640.0);
    assert!(floor.bars.is_empty(), "{:?}", floor.bars);
}

#[test]
fn the_row_asks_for_frames_only_while_a_bar_or_a_hold_line_moves() {
    let rig = Rig::new();
    let silent = [feed(1, [SILENT, SILENT])];
    assert!(
        !rig.frame(&silent, 0.0, 640.0).repaints,
        "silence from the start"
    );
    assert!(rig.frame(&[feed(1, [-6.0, -6.0])], 0.1, 640.0).repaints);
    assert!(rig.frame(&silent, 0.6, 640.0).repaints, "falling");
    // egui reports a request in the pass after it, so one frame at the floor settles first.
    rig.frame(&silent, 3.0, 640.0);
    assert!(
        !rig.frame(&silent, 3.1, 640.0).repaints,
        "fallen, hold expired"
    );
}

#[test]
fn the_peak_hold_line_stays_1_5_s() {
    let rig = Rig::new();
    let at = |t: f64, peak: f32| rig.frame(&[feed(1, [peak, SILENT])], t, 640.0).holds;
    let start = at(0.0, -6.0);
    assert_eq!(start.len(), 1);
    assert_eq!(at(0.7, SILENT), start);
    assert_eq!(at(1.4, SILENT), start);
    let gone = at(1.6, SILENT);
    assert!(gone.is_empty() || gone[0] > start[0], "{gone:?} {start:?}");
}

#[test]
fn a_track_added_deleted_or_re_cabled_appears_or_goes_without_reopening_the_window() {
    let rig = Rig::new();
    let shows = |p: &SourcePicks, name: &str, rig: &Rig, t: f64| {
        let feeds = channel_feeds(p, MASTER, egui::Color32::WHITE);
        rig.frame(&feeds, t, 640.0)
            .texts
            .iter()
            .any(|x| x.0 == name)
    };
    let mut p = picks(vec![
        pick(1, TrackKind::Instrument, &[MASTER]),
        pick(2, TrackKind::Instrument, &[MASTER]),
    ]);
    assert!(shows(&p, "T1", &rig, 0.0) && shows(&p, "T2", &rig, 0.1));
    p.tracks.push(pick(3, TrackKind::Instrument, &[MASTER]));
    p.levels.push([-9.0, -9.0]);
    assert!(shows(&p, "T3", &rig, 0.2), "added");
    p.tracks.remove(0);
    assert!(!shows(&p, "T1", &rig, 0.3), "deleted");
    p.tracks[0].routes_to = vec![RouteTarget::Track(3)];
    assert!(!shows(&p, "T2", &rig, 0.4), "re-cabled");
}

#[test]
fn twenty_tracks_scroll_sideways() {
    let rig = Rig::new();
    let many: Vec<_> = (1..=20).map(|i| feed(i, [-20.0, -20.0])).collect();
    let shows = |f: &Frame, name: &str| f.texts.iter().any(|t| t.0 == name);
    let first = rig.frame(&many, 0.0, 640.0);
    assert!(shows(&first, "Track 1") && !shows(&first, "Track 20"));
    // A sideways wheel turn over the row, then a few frames of the smooth scroll.
    let wheel = |t: f64, events| {
        let input = egui::RawInput {
            time: Some(t),
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 400.0),
            )),
            ..Default::default()
        };
        crate::headless_frame::run_frame(&rig.0, input, |ui| draw(ui, &many))
    };
    wheel(
        0.1,
        vec![egui::Event::PointerMoved(egui::pos2(100.0, 50.0))],
    );
    let turn = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(-3000.0, 0.0),
        phase: egui::TouchPhase::Move,
        modifiers: Default::default(),
    };
    wheel(0.2, vec![turn]);
    let last = rig.frame(&many, 1.0, 640.0);
    assert!(shows(&last, "Track 20") && !shows(&last, "Track 1"));
}

#[test]
fn on_master_every_track_cabled_to_master_is_shown_in_mixer_order_then_master() {
    let p = picks(vec![
        pick(1, TrackKind::Instrument, &[MASTER]),
        pick(2, TrackKind::Bus, &[MASTER]),
        pick(3, TrackKind::Group, &[MASTER]),
        // A reference stores no cable; its computed edge arrives as a route all the same.
        pick(4, TrackKind::Sample, &[MASTER]),
        pick(5, TrackKind::Instrument, &[RouteTarget::Track(2)]),
    ]);
    let feeds = channel_feeds(&p, MASTER, egui::Color32::WHITE);
    assert_eq!(ids(&feeds), [1, 2, 3, 4, u64::MAX]);
    assert_eq!(feeds[4].name, "Master");
    assert_eq!(feeds[4].peaks, [-3.0, -3.0]);
}

#[test]
fn the_references_come_first_then_a_separator_then_the_other_tracks_then_the_owner() {
    let p = picks(vec![
        pick(1, TrackKind::Instrument, &[MASTER]),
        pick(2, TrackKind::Reference, &[MASTER]),
        pick(3, TrackKind::Bus, &[MASTER]),
        pick(4, TrackKind::Reference, &[MASTER]),
    ]);
    let feeds = channel_feeds(&p, MASTER, egui::Color32::WHITE);
    assert_eq!(ids(&feeds), [2, 4, 1, 3, u64::MAX]);
    let rig = Rig::new();
    assert_eq!(rig.frame(&feeds, 0.0, 640.0).separators, 1);
    let song_only = picks(vec![pick(1, TrackKind::Instrument, &[MASTER])]);
    let without = channel_feeds(&song_only, MASTER, egui::Color32::WHITE);
    assert_eq!(rig.frame(&without, 0.1, 640.0).separators, 0);
}

#[test]
fn on_a_bus_only_the_tracks_cabled_to_it_are_shown_then_the_bus() {
    let p = picks(vec![
        pick(1, TrackKind::Instrument, &[MASTER]),
        pick(2, TrackKind::Bus, &[MASTER]),
        pick(5, TrackKind::Instrument, &[RouteTarget::Track(2)]),
    ]);
    let feeds = channel_feeds(&p, RouteTarget::Track(2), egui::Color32::WHITE);
    assert_eq!(ids(&feeds), [5, 2]);
}
