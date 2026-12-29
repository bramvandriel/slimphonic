//! The Tracks pane's view state: scroll, zoom, follow mode and the row layout
//! the Tracks pane and the Mixer both draw from.

use crate::{app_follow, settings, track_layout};
use eframe::egui;

pub(crate) struct TracksView {
    /// The selected placement's screen rect, last frame (`ui/tracks/
    /// row.rs`), for F2 / Ctrl+R's popup.
    pub(crate) selected_clip_rect: Option<egui::Rect>,
    /// The selected section's bar and the loop area's ruler band, last frame, where F2 opens
    /// the section name field.
    pub(crate) selected_section_rect: Option<egui::Rect>,
    pub(crate) loop_band: Option<egui::Rect>,
    /// The Mixer's empty space under its strips, last frame: a SoundFont may be let go there.
    pub(crate) mixer_free: Option<egui::Rect>,
    /// Shared scroll offset of the track list and the mixer.
    pub(crate) tracks_scroll_y: f32,
    /// A track the next Tracks frame scrolls into view (the arrow keys), once.
    pub(crate) scroll_to_track: Option<u64>,
    /// The track rows' sizes, read from the settings at startup.
    pub(crate) track_layout_config: settings::TrackLayoutConfig,
    /// Where every track's row sits this frame: the one layout pass both
    /// the Tracks pane and the Mixer draw from (`refresh_track_layout`).
    pub(crate) track_layout: track_layout::TrackLayout,
    /// Horizontal zoom/pan of the lanes and ruler.
    pub(crate) tracks_visible_bars: f32,
    pub(crate) tracks_scroll_beats: f32,
    /// Whether the Tracks pane follows the playhead, saved with the project
    /// (`app_follow.rs`).
    pub(crate) follow: app_follow::FollowMode,
    pub(crate) follow_animation: Option<app_follow::FollowAnimation>,
    /// The clips the edge trim in progress moves (`SlimphonicApp::trim_clips`).
    pub(crate) clip_trim: Option<crate::app_clips::ClipTrimPlan>,
    /// The active tool of the Tracks header's pills (keys 1 / 2 / 3 / 4). Not saved.
    pub(crate) tool: crate::ui::widgets::EditTool,
    /// The Listen press in progress and what it puts back (`app_listen.rs`). Not saved.
    pub(crate) listening: Option<crate::app_listen::Listening>,
    /// The sample clip a Listen press plays, rendered a chunk per frame while it is held.
    pub(crate) listen_feed: Option<crate::app_listen::ClipFeed>,
    /// The lanes' left edge as of the last drawn frame, where the header's pills start.
    pub(crate) lanes_left: Option<f32>,
    /// The A/B switch: the Reference heard instead of the song. Not saved, no undo step.
    pub(crate) ab: crate::app_ab::AbState,
    /// `ui_time` of the Mixer's last frame with a lit meter: the Master chart scrolls for its
    /// window after it, then the Mixer stops asking for frames.
    pub(crate) meter_lit_at: f64,
    /// A mouse button is down or a clip drag runs: every track's `layer_rows` stay as they are
    /// until the release, so a row never changes under the pointer (`Track::view.layer_rows`).
    pub(crate) layers_held: bool,
    /// Clips dropped on an unfolded track, still on their way to their rows (rule 16).
    pub(crate) in_flight: Option<ClipsInFlight>,
}

/// Dropped sample clips of one track: held at the lane while its rows ease, then eased down.
pub(crate) struct ClipsInFlight {
    pub(crate) track_id: u64,
    pub(crate) ids: Vec<u64>,
    /// The lane part's y range at the drop: the landing preview's place.
    pub(crate) lane_y: egui::Rangef,
    pub(crate) started: f64,
}

impl ClipsInFlight {
    /// The share of the way from the row up to the lane the clips are still at: 1 held at the
    /// lane, 0 on their row. They start down once the track's rows have eased, or at the drop
    /// when it changed no row (a change at or after the drop is this drop's).
    pub(crate) fn remaining(&self, layers_changed_at: f64, now: f64) -> f32 {
        let secs = app_follow::LAYER_ANIMATION_SECS;
        let lands = if layers_changed_at >= self.started {
            layers_changed_at + secs
        } else {
            self.started
        };
        1.0 - app_follow::ease_out(now - lands, secs)
    }
}

impl TracksView {
    /// The opening zoom: the right edge falls on no bar or beat line, so the lanes read as
    /// going on past it, not as a fixed page that fits.
    pub(crate) const HOME_VISIBLE_BARS: f32 = 7.7;

    pub(crate) fn new(track_layout_config: settings::TrackLayoutConfig) -> Self {
        Self {
            selected_clip_rect: None,
            selected_section_rect: None,
            loop_band: None,
            mixer_free: None,
            tracks_scroll_y: 0.0,
            scroll_to_track: None,
            track_layout_config,
            track_layout: Default::default(),
            tracks_visible_bars: Self::HOME_VISIBLE_BARS,
            tracks_scroll_beats: 0.0,
            follow: app_follow::FollowMode::Off,
            follow_animation: None,
            clip_trim: None,
            tool: Default::default(),
            listening: None,
            listen_feed: None,
            lanes_left: None,
            ab: Default::default(),
            meter_lit_at: f64::NEG_INFINITY,
            layers_held: false,
            in_flight: None,
        }
    }
}
