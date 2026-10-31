//! Follow playhead: while the transport plays, the Tracks pane's view keeps
//! the playhead in sight (Off, Page jump or Smooth scroll), and the project's
//! count-in choices. Both are per-project plain state, set from the Play
//! button's right-click menu (`ui/top_bar.rs`), never undoable.

use crate::SlimphonicApp;

/// How the Tracks pane's view follows the playhead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FollowMode {
    #[default]
    Off,
    /// The view jumps (a short ease) when the playhead leaves it.
    Page,
    /// The playhead stays one third from the left edge.
    Smooth,
}

impl FollowMode {
    pub(crate) fn to_key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Page => "page",
            Self::Smooth => "smooth",
        }
    }

    /// Anything unknown reads as Off: the setting is only a view preference.
    pub(crate) fn from_key(key: &str) -> Self {
        match key {
            "page" => Self::Page,
            "smooth" => Self::Smooth,
            _ => Self::Off,
        }
    }
}

/// When the metronome counts in before the transport starts, and for how
/// many bars. Only with the metronome on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CountIn {
    pub(crate) on_record: bool,
    pub(crate) on_play: bool,
    /// 1 or 2.
    pub(crate) bars: u32,
}

impl Default for CountIn {
    fn default() -> Self {
        Self {
            on_record: true,
            on_play: false,
            bars: 1,
        }
    }
}

impl CountIn {
    /// Whether Play counts in, `recording` being the Record button's state.
    pub(crate) fn on_play_press(&self, metronome_on: bool, recording: bool) -> bool {
        metronome_on && (self.on_play || (self.on_record && recording))
    }

    /// Whether starting the transport for a take counts in.
    pub(crate) fn on_record_start(&self, metronome_on: bool) -> bool {
        metronome_on && self.on_record
    }
}

/// How long a page jump eases, in seconds of `ui_time`.
pub(crate) const PAGE_SECONDS: f64 = 0.15;

/// A running page-jump ease of the scroll.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FollowAnimation {
    from: f32,
    to: f32,
    started: f64,
    /// The scroll this animation itself wrote last frame, to notice a user scroll.
    last_written: f32,
}

impl SlimphonicApp {
    /// Once per frame while playing: moves `tracks_scroll_beats` per `follow`.
    /// `update()` keeps repainting while `follow_animation` runs.
    pub(crate) fn follow_playhead_view(&mut self) {
        if !self.playing || self.tracks_view.follow == FollowMode::Off {
            self.tracks_view.follow_animation = None;
            return;
        }
        let bar = self.bar_beats();
        let total = crate::ui::tracks::tracks_timeline_bars(
            self.timeline_reach_bars(),
            self.song_length_bars(),
        ) * bar;
        let visible = (self.tracks_view.tracks_visible_bars * bar).max(0.01);
        let playhead = self.playhead_beats;
        let max_scroll = (total - visible).max(0.0);
        let target = (playhead - visible / 3.0).clamp(0.0, max_scroll);
        match self.tracks_view.follow {
            FollowMode::Off => {}
            FollowMode::Smooth => {
                self.tracks_view.follow_animation = None;
                self.tracks_view.tracks_scroll_beats = target;
            }
            FollowMode::Page => {
                if let Some(anim) = self.tracks_view.follow_animation {
                    if self.tracks_view.tracks_scroll_beats != anim.last_written {
                        // The user scrolled under the animation.
                        self.tracks_view.follow_animation = None;
                    }
                }
                let scroll = self.tracks_view.tracks_scroll_beats;
                if self.tracks_view.follow_animation.is_none()
                    && (playhead < scroll || playhead >= scroll + visible)
                    && (target - scroll).abs() > f32::EPSILON
                {
                    self.tracks_view.follow_animation = Some(FollowAnimation {
                        from: scroll,
                        to: target,
                        started: self.ui_time,
                        last_written: scroll,
                    });
                }
                if let Some(anim) = &mut self.tracks_view.follow_animation {
                    let t = ((self.ui_time - anim.started) / PAGE_SECONDS).clamp(0.0, 1.0) as f32;
                    let eased = t * (2.0 - t);
                    let value = anim.from + (anim.to - anim.from) * eased;
                    anim.last_written = value;
                    self.tracks_view.tracks_scroll_beats = value;
                    if t >= 1.0 {
                        self.tracks_view.follow_animation = None;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> SlimphonicApp {
        SlimphonicApp::new(crate::fonts::context(), None, None)
    }

    /// A playing app with 8 visible beats (2 bars of 4/4) over a long timeline.
    fn playing_app(mode: FollowMode) -> SlimphonicApp {
        let mut app = app();
        app.playing = true;
        app.tracks_view.follow = mode;
        app.tracks_view.tracks_visible_bars = 2.0;
        app
    }

    #[test]
    fn page_follow_sets_a_target_with_the_playhead_one_third_from_the_left() {
        let mut app = playing_app(FollowMode::Page);
        app.ui_time = 10.0;
        app.playhead_beats = 20.0;
        app.follow_playhead_view();
        let anim = app
            .tracks_view
            .follow_animation
            .expect("a page jump started");
        assert!((anim.to - (20.0 - 8.0 / 3.0)).abs() < 1e-4, "{}", anim.to);
        app.ui_time = 10.0 + PAGE_SECONDS;
        app.follow_playhead_view();
        assert!((app.tracks_view.tracks_scroll_beats - anim.to).abs() < 1e-4);
        assert!(app.tracks_view.follow_animation.is_none());
    }

    #[test]
    fn page_follow_is_strictly_between_the_ends_halfway_through_the_ease() {
        let mut app = playing_app(FollowMode::Page);
        app.ui_time = 10.0;
        app.playhead_beats = 20.0;
        app.follow_playhead_view();
        let to = app.tracks_view.follow_animation.unwrap().to;
        app.ui_time = 10.0 + PAGE_SECONDS / 2.0;
        app.follow_playhead_view();
        assert!(
            app.tracks_view.tracks_scroll_beats > 0.0 && app.tracks_view.tracks_scroll_beats < to,
            "{} of {to}",
            app.tracks_view.tracks_scroll_beats
        );
    }

    #[test]
    fn page_follow_pages_back_when_the_playhead_wraps_to_the_start() {
        let mut app = playing_app(FollowMode::Page);
        app.tracks_view.tracks_scroll_beats = 16.0;
        app.ui_time = 5.0;
        app.playhead_beats = 0.0;
        app.follow_playhead_view();
        assert_eq!(
            app.tracks_view.follow_animation.expect("paging back").to,
            0.0
        );
        app.ui_time = 5.0 + PAGE_SECONDS;
        app.follow_playhead_view();
        assert_eq!(app.tracks_view.tracks_scroll_beats, 0.0);
    }

    #[test]
    fn page_follow_leaves_the_view_while_the_playhead_is_inside_it() {
        let mut app = playing_app(FollowMode::Page);
        app.tracks_view.tracks_scroll_beats = 4.0;
        app.playhead_beats = 8.0;
        app.follow_playhead_view();
        assert!(app.tracks_view.follow_animation.is_none());
        assert_eq!(app.tracks_view.tracks_scroll_beats, 4.0);
    }

    #[test]
    fn page_follow_gives_up_an_animation_the_user_scrolled_under() {
        let mut app = playing_app(FollowMode::Page);
        app.ui_time = 1.0;
        app.playhead_beats = 20.0;
        app.follow_playhead_view();
        app.ui_time = 1.05;
        app.follow_playhead_view();
        app.tracks_view.tracks_scroll_beats = 3.0;
        app.ui_time = 1.06;
        app.playhead_beats = 4.0;
        app.follow_playhead_view();
        assert!(app.tracks_view.follow_animation.is_none());
        assert_eq!(app.tracks_view.tracks_scroll_beats, 3.0);
    }

    #[test]
    fn smooth_follow_keeps_the_playhead_one_third_from_the_left_within_the_clamps() {
        let mut app = playing_app(FollowMode::Smooth);
        app.playhead_beats = 12.0;
        app.follow_playhead_view();
        assert!((app.tracks_view.tracks_scroll_beats - (12.0 - 8.0 / 3.0)).abs() < 1e-4);
        app.playhead_beats = 1.0;
        app.follow_playhead_view();
        assert_eq!(app.tracks_view.tracks_scroll_beats, 0.0);
        let bar = app.bar_beats();
        let total = crate::ui::tracks::tracks_timeline_bars(
            app.timeline_reach_bars(),
            app.song_length_bars(),
        ) * bar;
        app.playhead_beats = total + 50.0;
        app.follow_playhead_view();
        assert!((app.tracks_view.tracks_scroll_beats - (total - 8.0)).abs() < 1e-4);
    }

    #[test]
    fn follow_does_nothing_when_off_or_stopped() {
        let mut app = playing_app(FollowMode::Off);
        app.playhead_beats = 30.0;
        app.follow_playhead_view();
        assert_eq!(app.tracks_view.tracks_scroll_beats, 0.0);
        app.tracks_view.follow = FollowMode::Smooth;
        app.playing = false;
        app.follow_playhead_view();
        assert_eq!(app.tracks_view.tracks_scroll_beats, 0.0);
    }

    #[test]
    fn count_in_rules_follow_the_rows_and_need_the_metronome() {
        let both_off = CountIn {
            on_record: false,
            on_play: false,
            bars: 1,
        };
        let play_only = CountIn {
            on_play: true,
            ..both_off
        };
        let record_only = CountIn {
            on_record: true,
            ..both_off
        };
        assert!(!both_off.on_play_press(true, true));
        assert!(play_only.on_play_press(true, false));
        assert!(
            !record_only.on_play_press(true, false),
            "Play alone: not a record count-in"
        );
        assert!(record_only.on_play_press(true, true));
        assert!(!play_only.on_record_start(true));
        assert!(record_only.on_record_start(true));
        for rows in [both_off, play_only, record_only, CountIn::default()] {
            assert!(!rows.on_play_press(false, true), "metronome off, {rows:?}");
            assert!(!rows.on_record_start(false), "metronome off, {rows:?}");
        }
    }

    #[test]
    fn follow_keys_round_trip_and_unknown_reads_as_off() {
        for mode in [FollowMode::Off, FollowMode::Page, FollowMode::Smooth] {
            assert_eq!(FollowMode::from_key(mode.to_key()), mode);
        }
        assert_eq!(FollowMode::from_key("sideways"), FollowMode::Off);
    }
}
