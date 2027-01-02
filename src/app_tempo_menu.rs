//! What the tempo field's menu and the start-tempo triangle do: Tap, which tempo the field shows and edits, and when a start-tempo edit asks to restretch.
//! The menu itself is drawn in `ui/top_bar.rs`, the triangle in `ui/tracks/tempo_row.rs`.

use crate::automation::tempo::evaluate_tempo_row;
use crate::edit_history::GestureEdge;
use crate::project::pieces::PieceName;
use crate::time::TEMPO_RANGE;
use crate::ui::tracks::StartTempoDrag;
use crate::SlimphonicApp;

impl SlimphonicApp {
    /// The tempo the field shows: stopped, the tempo at the playhead without the adjustments;
    /// playing, the tempo heard with them. The start tempo while the row is empty or a MIDI
    /// clock drives the tempo.
    pub(crate) fn tempo_field_value(&self) -> f32 {
        if self.tempo_row.from_outside {
            return self.played_bpm();
        }
        if self.tempo_row.instances.is_empty() {
            return self.tempo_bpm;
        }
        let mut row = self.placed_tempo_row();
        if !self.playing {
            row.adjustments.clear();
        }
        (evaluate_tempo_row(&row, self.tempo_bpm, self.playhead_beats) as f32)
            .clamp(*TEMPO_RANGE.start(), *TEMPO_RANGE.end())
    }

    /// The bar a tempo clip takes over from at the playhead, when one sets the tempo there:
    /// editing the field then changes only the start tempo.
    pub(crate) fn tempo_clip_bar_at_playhead(&self) -> Option<u32> {
        if self.tempo_row.from_outside {
            return None;
        }
        let row = self.placed_tempo_row();
        crate::automation::evaluate_track(&row.tempo, self.playhead_beats)?;
        let governing = row
            .tempo
            .clips
            .iter()
            .rfind(|c| c.start_beats <= self.playhead_beats)?;
        Some((governing.start_beats / self.bar_beats()).floor() as u32 + 1)
    }

    /// The tempo field was edited to `bpm`, the start tempo: one undo step per drag, a typed
    /// value one step. Says in the Status bar when a tempo clip sets the tempo at the playhead.
    pub(crate) fn edit_start_tempo_from_field(&mut self, bpm: f32, drag: bool) {
        self.set_start_tempo(bpm, drag);
        if self.edit_refusal(PieceName::Song).is_some() {
            return;
        }
        if let Some(bar) = self.tempo_clip_bar_at_playhead() {
            self.status.info(format!(
                "Start tempo {}; bar {bar} on is set by a tempo clip",
                trimmed_bpm(self.tempo_bpm)
            ));
        }
    }

    /// Sets the start tempo (clamped), as one undo step with the rest of a drag.
    pub(crate) fn set_start_tempo(&mut self, bpm: f32, drag: bool) {
        self.apply_start_tempo(bpm, drag, true);
    }

    /// `set_start_tempo`; `to_link` false keeps the change out of the Link session.
    fn apply_start_tempo(&mut self, bpm: f32, drag: bool, to_link: bool) {
        let bpm = bpm.clamp(*TEMPO_RANGE.start(), *TEMPO_RANGE.end());
        if bpm == self.tempo_bpm || self.refuse_if_held(PieceName::Song) {
            return;
        }
        let before = self.song_settings();
        let edge = match (drag, std::mem::replace(&mut self.tempo_drag_open, drag)) {
            (false, _) => GestureEdge::Instant,
            (true, true) => GestureEdge::Continue,
            (true, false) => GestureEdge::Begin,
        };
        if edge != GestureEdge::Continue {
            self.tempo_edit_from.get_or_insert(before.tempo_bpm);
        }
        self.push_song_step(edge, before);
        if to_link {
            self.write_own_tempo(bpm);
        } else {
            self.tempo_bpm = bpm;
        }
    }

    /// Once a frame: an adopt-tempo offer goes when the session's tempo is no longer the one it
    /// names, so its pill never sets a tempo the session has left.
    pub(crate) fn drop_stale_tempo_offer(&mut self) {
        let offered = self.status.notice().and_then(|n| match n.action {
            Some(crate::app_state::StatusAction::AdoptTempo(bpm)) => Some(bpm),
            _ => None,
        });
        if let (Some(offered), Some(session)) = (offered, self.tempo_row.external_bpm) {
            if (session - offered).abs() > 0.01 {
                self.status.clear();
            }
        }
    }

    /// Applies the offer a Status notice carried.
    pub(crate) fn apply_status_action(&mut self, action: crate::app_state::StatusAction) {
        match action {
            crate::app_state::StatusAction::AdoptTempo(bpm) => self.adopt_session_tempo(bpm),
            crate::app_state::StatusAction::OpenAnyway => self.open_anyway(),
            crate::app_state::StatusAction::TakeOver(piece) => self.ask_take_over(piece),
            crate::app_state::StatusAction::Report => self.open_about(),
        }
    }

    /// Makes a session tempo the project's start tempo, one undo step. No restretch question:
    /// the take that prompted it was played at this tempo, so asking would stretch it off the
    /// grid it already sits on. With peers the session already has it: nothing is posted back.
    fn adopt_session_tempo(&mut self, bpm: f32) {
        let to_link = !self.link_has_peers();
        self.apply_start_tempo(bpm, false, to_link);
        self.tempo_edit_from = None;
    }

    /// What dragging the start-tempo triangle did this frame: one undo step per drag, the
    /// restretch question when it is let go.
    pub(crate) fn apply_start_tempo_drag(&mut self, drag: Option<StartTempoDrag>) {
        self.tempo_row.triangle_dragging = drag.is_some_and(|d| !d.released);
        let Some(drag) = drag else { return };
        self.set_start_tempo(drag.bpm, true);
        if drag.released {
            self.finish_start_tempo_edit();
        }
    }

    /// A start-tempo edit is over.
    pub(crate) fn finish_start_tempo_edit(&mut self) {
        self.tempo_drag_open = false;
        if let Some(from) = self.tempo_edit_from.take() {
            self.tempo_edited_from(from);
        }
    }

    /// After a start-tempo edit from `from`: asks to restretch the sample clips it moved, or,
    /// with none to ask about, says what the curves inside notes did.
    fn tempo_edited_from(&mut self, from: f32) {
        if from == self.tempo_bpm {
            return;
        }
        if self.clips_a_tempo_change_moves() > 0 {
            self.pending_tempo_restretch = Some((from, self.tempo_bpm));
        } else if let Some(words) = self.curves_follow_tempo() {
            self.status.info(words);
        }
    }

    /// The words about curves inside notes, when a MIDI clip holds one: they are in beats,
    /// so they follow the tempo by themselves.
    pub(crate) fn curves_follow_tempo(&self) -> Option<&'static str> {
        let mut notes = self.midi_library.iter().flat_map(|c| c.notes.iter());
        notes
            .any(|n| n.expressions.iter().any(|e| e.is_curve()))
            .then_some("Aftertouch and bends inside notes follow the new tempo too.")
    }

    /// One tap of the menu's Tap at `now` seconds. From the fourth tap the start tempo follows
    /// the run, all of it one undo step; the restretch question comes once, when the run ends.
    pub(crate) fn tap_tempo(&mut self, now: f64) {
        let tapped = self.tempo_row.tap.clock.tap(now);
        if tapped.restarted {
            // The clock already holds this tap alone: the next run's first.
            self.end_tap_run();
            return;
        }
        let Some(bpm) = tapped.bpm else { return };
        if bpm == self.tempo_bpm || self.refuse_if_held(PieceName::Song) {
            return;
        }
        let before = self.song_settings();
        let edge = if self.tempo_row.tap.step_open {
            GestureEdge::Continue
        } else {
            self.tempo_row.tap.step_open = true;
            self.tempo_row.tap.from = Some(before.tempo_bpm);
            GestureEdge::Begin
        };
        self.push_song_step(edge, before);
        self.write_own_tempo(bpm);
    }

    /// Once a frame: a Tap run quiet for over two seconds is over.
    pub(crate) fn end_stale_tap_run(&mut self, now: f64) {
        if self.tempo_row.tap.clock.is_over(now) {
            self.end_tap_run();
            self.tempo_row.tap.clock.clear();
        }
    }

    fn end_tap_run(&mut self) {
        let tap = &mut self.tempo_row.tap;
        if !std::mem::take(&mut tap.step_open) {
            return;
        }
        if let Some(from) = tap.from.take() {
            self.tempo_edited_from(from);
        }
    }
}

/// `bpm` with at most two decimals, trailing zeros dropped: "100", "99.5".
pub(crate) fn trimmed_bpm(bpm: f32) -> String {
    format!("{bpm:.2}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

#[cfg(test)]
mod tests;
