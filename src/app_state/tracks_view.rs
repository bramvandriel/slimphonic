//! The Tracks pane's view state: scroll, zoom, follow mode and the row layout
//! the Tracks pane and the Mixer both draw from.

use crate::{app_follow, audio, settings, track_layout};
use eframe::egui;

pub(crate) struct TracksView {
    /// The selected placement's screen rect, last frame (`ui/tracks/
    /// row.rs`), for F2 / Ctrl+R's popup.
    pub(crate) selected_clip_rect: Option<egui::Rect>,
    /// The selected section's bar and the loop area's ruler band, last frame, where F2 opens
    /// the section name field.
    pub(crate) selected_section_rect: Option<egui::Rect>,
    pub(crate) loop_band: Option<egui::Rect>,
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
    /// The lanes' left edge as of the last drawn frame, where the header's pills start.
    pub(crate) lanes_left: Option<f32>,
    /// The A/B switch: the Reference heard instead of the song. Not saved, no undo step.
    pub(crate) ab: crate::app_ab::AbState,
    /// The range selected on a take row's clip: (instance id, lo, hi) in song beats, at most
    /// one for the whole app. Not saved, no undo step; Escape, a plain click or another range
    /// ends it.
    pub(crate) take_range: Option<(u64, f32, f32)>,
    /// The take row switched on with its speaker: its clips play on top of the lane's others
    /// (`publish_clip_schedules`). At most one for the whole app. Not saved, no undo step.
    pub(crate) heard_take: Option<HeardTake>,
    /// `ui_time` of the Mixer's last frame with a lit meter: the Master chart scrolls for its
    /// window after it, then the Mixer stops asking for frames.
    pub(crate) meter_lit_at: f64,
}

/// A track's clips (by instance id, so a trim or a copy keeps them) heard on top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeardTake {
    pub track_id: u64,
    pub instance_ids: Vec<u64>,
}

impl HeardTake {
    /// `instances` with the heard clips moved to the end (a stable partition): the stacking
    /// order puts the last on top.
    pub(crate) fn on_top<'a>(
        &self,
        instances: &'a [crate::SampleClipInstance],
    ) -> std::borrow::Cow<'a, [crate::SampleClipInstance]> {
        let (heard, rest): (Vec<_>, Vec<_>) = instances
            .iter()
            .cloned()
            .partition(|inst| self.instance_ids.contains(&inst.id));
        std::borrow::Cow::Owned([rest, heard].concat())
    }
}

impl TracksView {
    pub(crate) fn new(track_layout_config: settings::TrackLayoutConfig) -> Self {
        Self {
            selected_clip_rect: None,
            selected_section_rect: None,
            loop_band: None,
            tracks_scroll_y: 0.0,
            scroll_to_track: None,
            track_layout_config,
            track_layout: Default::default(),
            tracks_visible_bars: audio::TIMELINE_BARS as f32,
            tracks_scroll_beats: 0.0,
            follow: app_follow::FollowMode::Off,
            follow_animation: None,
            clip_trim: None,
            tool: Default::default(),
            listening: None,
            lanes_left: None,
            ab: Default::default(),
            take_range: None,
            heard_take: None,
            meter_lit_at: f64::NEG_INFINITY,
        }
    }
}
