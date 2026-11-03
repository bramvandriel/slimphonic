//! What the tempo field's menu and the start-tempo triangle do: the presets on the tempo row,
//! Tap, which tempo the field shows and edits, and when a start-tempo edit asks to restretch.
//! The menu itself is drawn in `ui/top_bar.rs`, the triangle in `ui/tracks/tempo_row.rs`.

use crate::app_tempo_row::RowClip;
use crate::automation::tempo::{evaluate_tempo_row, percent_of_factor};
use crate::automation::AutomationClipKind;
use crate::edit_history::GestureEdge;
use crate::time::TEMPO_RANGE;
use crate::ui::tracks::StartTempoDrag;
use crate::SlimphonicApp;

/// A ritardando ends at this factor of the tempo it starts from; an accelerando at its mirror.
const RITARDANDO_END: f32 = 0.7;
const ACCELERANDO_END: f32 = 1.3;
/// A fermata holds its beat at this factor; two stacked make four times as long.
const FERMATA_FACTOR: f32 = 0.5;
/// A ritardando eases in: the tempo falls late in the range (tension toward the end).
const RITARDANDO_TENSION: f32 = 0.5;

/// The entries of the tempo menu that put a clip on the tempo row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TempoPreset {
    TempoChange,
    Ritardando,
    Accelerando,
    Fermata,
}

impl TempoPreset {
    pub(crate) const ALL: [TempoPreset; 4] = [
        Self::TempoChange,
        Self::Ritardando,
        Self::Accelerando,
        Self::Fermata,
    ];

    pub(crate) fn menu_label(self) -> &'static str {
        match self {
            Self::TempoChange => "Add tempo change",
            Self::Ritardando => "Add ritardando",
            Self::Accelerando => "Add accelerando",
            Self::Fermata => "Add fermata",
        }
    }
}

impl SlimphonicApp {
    /// Where a preset goes: the loop range, else the song's last bar (bar 1 in an empty song),
    /// as (start beat, length in beats).
    fn preset_range(&self) -> (f32, f32) {
        if let Some(range) = self.song_loop.range {
            return (range.start(), range.end() - range.start());
        }
        let bars = self.loop_length_bars();
        ((bars - 1.0) * self.bar_beats(), self.bar_beats())
    }

    /// Puts `preset` on the tempo row over [`Self::preset_range`], opened in the editor, as
    /// one undo step.
    pub(crate) fn add_tempo_preset(&mut self, preset: TempoPreset) {
        let (start, length) = self.preset_range();
        let adjustment = |name, from: f32, to: f32, tension| RowClip {
            kind: AutomationClipKind::Adjustment,
            name,
            start_beat: start,
            length_beats: length,
            line: [
                (percent_of_factor(from), tension),
                (percent_of_factor(to), 0.0),
            ],
            discard_if_untouched: false,
        };
        let clip = match preset {
            TempoPreset::TempoChange => {
                let percent = self.tempo_clip_percent_at(start);
                RowClip {
                    kind: AutomationClipKind::Tempo,
                    name: "Tempo change",
                    start_beat: start,
                    length_beats: length,
                    line: [(percent, 0.0), (percent, 0.0)],
                    discard_if_untouched: true,
                }
            }
            TempoPreset::Ritardando => {
                adjustment("Ritardando", 1.0, RITARDANDO_END, RITARDANDO_TENSION)
            }
            TempoPreset::Accelerando => adjustment("Accelerando", 1.0, ACCELERANDO_END, 0.0),
            TempoPreset::Fermata => {
                // The range's last beat (all of it when it is shorter than a beat).
                let beat = length.min(1.0);
                RowClip {
                    start_beat: start + length - beat,
                    length_beats: beat,
                    ..adjustment("Fermata", FERMATA_FACTOR, FERMATA_FACTOR, 0.0)
                }
            }
        };
        self.add_row_clip(clip);
    }

    /// The tempo the field shows: stopped, the tempo at the playhead without the adjustments;
    /// playing, the tempo heard with them. The start tempo while the row is empty or a MIDI
    /// clock drives the tempo.
    pub(crate) fn tempo_field_value(&self) -> f32 {
        if self.tempo_row.clock_follow || self.tempo_row.instances.is_empty() {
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
        if self.tempo_row.clock_follow {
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
        if let Some(bar) = self.tempo_clip_bar_at_playhead() {
            self.status_message = Some(format!(
                "Start tempo {}; bar {bar} on is set by a tempo clip",
                trimmed_bpm(self.tempo_bpm)
            ));
        }
    }

    /// Sets the start tempo (clamped), as one undo step with the rest of a drag.
    pub(crate) fn set_start_tempo(&mut self, bpm: f32, drag: bool) {
        let bpm = bpm.clamp(*TEMPO_RANGE.start(), *TEMPO_RANGE.end());
        if bpm == self.tempo_bpm {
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
        self.tempo_bpm = bpm;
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

    /// A start-tempo edit is over: asks to restretch the sample clips it moved.
    pub(crate) fn finish_start_tempo_edit(&mut self) {
        self.tempo_drag_open = false;
        if let Some(from) = self.tempo_edit_from.take() {
            if from != self.tempo_bpm && self.clips_a_tempo_change_moves() > 0 {
                self.pending_tempo_restretch = Some((from, self.tempo_bpm));
            }
        }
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
        if bpm == self.tempo_bpm {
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
        self.tempo_bpm = bpm;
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
            if from != self.tempo_bpm && self.clips_a_tempo_change_moves() > 0 {
                self.pending_tempo_restretch = Some((from, self.tempo_bpm));
            }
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
