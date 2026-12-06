//! The Sampler's Slicer lower row, Slicing | Slice | Play (`plans/20261115.Slicer.md` 4.4),
//! and the slices over the waveform, with their gestures, and on the piano strip. A read-only view of the plugin's
//! slice table in, `SliceAction`s out: the table is plugin state, so the app applies an edit
//! after the window loop as one undo step per gesture. The Play pane's pills are params,
//! written in place into the window's own parameter undo, as every other control of the
//! panel.

use super::*;
use crate::edit_history::GestureEdge;
use crate::ui::widgets::MenuUntilClosedExt;
use sample_asset::{BeatGrid, SliceKnobs, SliceMethod, SliceTable};

/// The method pills, in `SliceMethod::ALL` order: (label, hover).
const METHODS: [(&str, &str); 4] = [
    (
        "Divisions",
        "Divisions: the play region cut into equal parts",
    ),
    (
        "Beats",
        "Beats: a slice on every grid line of the Sample Tempo, from Play Start",
    ),
    ("Onsets", "Onsets: a slice on every hit found in the sample"),
    (
        "Manual",
        "Manual: only the points you place; the slices shown now become yours at your first edit",
    ),
];
/// The Beats grid's entries, in `BeatGrid::ALL` order.
const GRID_LABELS: [&str; 6] = ["1 bar", "1/2", "1/4", "1/8", "1/16", "1/32"];
const COUNT_LABEL: &str = "Count";
const SENSITIVITY_LABEL: &str = "Sensitivity";
const MIN_LENGTH_LABEL: &str = "Min length";
const GRID_TOO_FINE: &str = "More than 64 slices for this sample";
const SLICE_KNOB: KnobSize = KnobSize::M;
const ONE_SHOT_LABEL: &str = "One-shot";
const GATE_LABEL: &str = "Gate";
const MONO_LABEL: &str = "Mono";
const POLY_LABEL: &str = "Poly";
const PLAY_THROUGH_LABEL: &str = "Play through";
const WHITE_KEYS_LABEL: &str = "White keys only";
const BASE_LABEL: &str = "Base";
const SELECT_A_SLICE: &str = "Select a slice";
const REVERSE_LABEL: &str = "Reverse";
const ACTIVE_LABEL: &str = "Active";
const DEACTIVATE_LABEL: &str = "Deactivate slice";
const ACTIVATE_LABEL: &str = "Activate slice";
const GAIN_LABEL: &str = "Gain";
const PITCH_LABEL: &str = "Pitch";
const TO_MIDI_CLIP_LABEL: &str = "Create MIDI clip";
const SEND_TO_KIT_LABEL: &str = "Send to Drum Kit";
/// The base key shown before the plugin has resolved one: C3, where its own rule starts.
const BASE_KEY_FALLBACK: u8 = 48;

/// One change to the slice table the panel asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SliceEdit {
    /// The first point placed, moved or deleted in Manual makes the slices the plugin shows manual (B21).
    Method(SliceMethod),
    Knobs(SliceKnobs),
    WhiteKeys(bool),
    /// `None`: the plugin picks the base key again at its next complete resolve.
    BaseKey(Option<u8>),
    /// A point dragged to `to`; a proposal becomes a manual point there (D1).
    Move {
        from: sample_asset::Slice,
        to: f32,
    },
    /// A manual point removed, a proposal suppressed until the method changes.
    Delete(sample_asset::Slice),
    /// A manual point placed.
    Add(f32),
    /// A slice's gain in dB, pitch in semitones, reverse, or whether it is active; a proposal
    /// becomes a manual point in place (D1).
    Gain(sample_asset::Slice, f32),
    Pitch(sample_asset::Slice, f32),
    Reverse(sample_asset::Slice, bool),
    Active(sample_asset::Slice, bool),
}

impl SliceEdit {
    /// `shown`: the slices the plugin plays now, which the first point placed, moved or
    /// deleted in Manual makes the user's.
    pub(crate) fn apply(self, table: &mut SliceTable, shown: &[sample_asset::Slice]) {
        if matches!(self, Self::Move { .. } | Self::Delete(_) | Self::Add(_)) {
            table.claim_shown(shown);
        }
        match self {
            Self::Method(method) => {
                table.set_method(method);
            }
            Self::Knobs(knobs) => table.set_knobs(knobs),
            Self::WhiteKeys(on) => table.set_white_keys(on),
            Self::BaseKey(key) => table.set_base_key(key),
            Self::Move { from, to } => {
                table.move_slice(&as_stored(table, from), to);
            }
            Self::Delete(slice) => {
                table.delete_slice(&as_stored(table, slice));
            }
            Self::Add(position) => {
                table.add_point(position);
            }
            Self::Gain(slice, db) => {
                table.set_slice_gain(&as_stored(table, slice), db);
            }
            Self::Pitch(slice, semitones) => {
                table.set_slice_pitch(&as_stored(table, slice), semitones);
            }
            Self::Reverse(slice, on) => {
                table.set_slice_reverse(&as_stored(table, slice), on);
            }
            Self::Active(slice, on) => {
                table.set_slice_active(&as_stored(table, slice), on);
            }
        }
    }
}

/// `slice` as the table holds it now: a knob drag's first step makes a proposal manual, and
/// the plugin's resolve that says so may come a pass after the drag's next step.
fn as_stored(table: &SliceTable, slice: sample_asset::Slice) -> sample_asset::Slice {
    let manual = slice.manual || manual_point(table, slice.start).is_some();
    sample_asset::Slice { manual, ..slice }
}

/// The table's manual point at `position`, where a slice's settings live.
fn manual_point(table: &SliceTable, position: f32) -> Option<&sample_asset::ManualPoint> {
    table
        .manual_points()
        .iter()
        .find(|m| m.position == position)
}

/// A slice table edit and where it stands in its gesture (`SlimphonicApp::edit_slice_table`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SliceAction {
    pub edit: SliceEdit,
    pub gesture: GestureEdge,
}

/// What the Slicer's panes show.
pub(crate) struct SliceView {
    pub table: SliceTable,
    /// The plugin's last resolve; `None` before it answers (and on the measuring probe).
    pub slices: Option<crate::clap_host::SamplerSlices>,
    /// What `SliceTable::resolve` is given: the sample's length, its tempo, the play region.
    pub sample_secs: f32,
    pub sample_bpm: f32,
    pub play_start: f32,
    pub play_end: f32,
    /// The selected slice's stored start (`SliceEditing::selected`).
    pub selected: Option<f32>,
}

impl SliceView {
    /// The plugin's table and slices (defaults for an instrument that is not a Sampler).
    pub(super) fn read(
        track: &crate::audio::TrackHandle,
        p: &Panes,
        selected: Option<f32>,
    ) -> Self {
        Self {
            table: track.sampler_slice_table().unwrap_or_default(),
            slices: track.sampler_slices(),
            selected,
            ..Self::probe(p)
        }
    }

    /// A default table over the panes' sample, for measuring.
    pub(super) fn probe(p: &Panes) -> Self {
        let value = |name: &str, default: f32| p.control(name).map_or(default, |c| c.value.get());
        Self {
            table: SliceTable::default(),
            slices: None,
            sample_secs: p.total_secs,
            sample_bpm: value("Sample Tempo", 120.0),
            play_start: value("Play Start", 0.0),
            play_end: value("Play End", 1.0),
            selected: None,
        }
    }

    /// A slice's settings as the table holds them: on its manual point, at once after an
    /// edit (the resolved slice follows a pass later); a proposal has the defaults.
    fn settings(&self, slice: &sample_asset::Slice) -> sample_asset::ManualPoint {
        manual_point(&self.table, slice.start)
            .copied()
            .unwrap_or_else(|| sample_asset::ManualPoint::at(slice.start))
    }

    /// What "Send to Drum Kit" sends: `source` with `edits`, the slices Create MIDI clip reads,
    /// each one's span (where it starts playing, its number in slice order).
    pub(super) fn kit_send(
        &self,
        source: std::path::PathBuf,
        edits: sample_asset::SampleEdits,
    ) -> crate::app_slice_kit::KitSend {
        crate::app_slice_kit::KitSend {
            source,
            edits,
            clip: self.clip_source(),
            spans: self
                .active()
                .map(|(i, s)| crate::slice_export::SliceSpan {
                    start: s.played_start,
                    end: s.slice.end,
                    reverse: s.slice.reverse,
                    number: i + 1,
                })
                .collect(),
        }
    }

    /// What "Create MIDI clip" builds its notes from: the active slices shown, the play region,
    /// the sample's length and tempo.
    fn clip_source(&self) -> crate::app_midi::SliceClipSource {
        crate::app_midi::SliceClipSource {
            slices: self.active().map(|(_, s)| s.slice).collect(),
            play_start: self.play_start,
            play_end: self.play_end,
            sample_secs: self.sample_secs,
            sample_bpm: self.sample_bpm,
        }
    }

    /// The timing readout for slice `number`'s point at `point`, or none without a length or
    /// a tempo.
    pub(super) fn timing_readout(&self, number: usize, point: f32) -> Option<String> {
        let (share, secs) =
            sixteenth_offset(point, self.play_start, self.sample_secs, self.sample_bpm)?;
        Some(timing_text(number, share, secs))
    }

    /// The first slice's key as the plugin resolved it.
    fn base_key(&self) -> u8 {
        self.slices
            .as_ref()
            .filter(|s| !s.slices.is_empty())
            .map(|s| s.base_key)
            .or(self.table.base_key())
            .unwrap_or(BASE_KEY_FALLBACK)
    }

    /// `knobs` would give more than 64 slices in this table's method.
    fn exceeds_max(&self, knobs: SliceKnobs) -> bool {
        self.table.exceeds_max(
            knobs,
            self.sample_secs,
            self.sample_bpm,
            self.play_start,
            self.play_end,
        )
    }
}

/// Sixteenths in a quarter note, the beat `time.rs` counts in.
const SIXTEENTHS_PER_QUARTER: f32 = 4.0;
/// Within this share of a sixteenth a point reads as on it.
const ON_THE_SIXTEENTH: f32 = 0.005;

/// How far whole-sample fraction `point` lies from the nearest sixteenth at `sample_bpm`,
/// counted from Play Start as Beats lays its grid: the share of a sixteenth (negative: early)
/// and the same in seconds. None without a length or a tempo.
pub(super) fn sixteenth_offset(
    point: f32,
    play_start: f32,
    sample_secs: f32,
    sample_bpm: f32,
) -> Option<(f32, f32)> {
    if !(sample_secs > 0.0 && sample_bpm > 0.0) {
        return None;
    }
    let secs = (point - play_start) * sample_secs;
    let sixteenths = crate::time::beat_at_seconds_f32(secs, sample_bpm) * SIXTEENTHS_PER_QUARTER;
    let share = sixteenths - sixteenths.round();
    let off = crate::time::seconds_at_beat_f32(share / SIXTEENTHS_PER_QUARTER, sample_bpm);
    Some((share, off))
}

/// "Slice 5: 12 % late (15 ms)", "Slice 5: on the sixteenth": a percentage of a sixteenth,
/// milliseconds second.
pub(super) fn timing_text(number: usize, share: f32, secs: f32) -> String {
    if share.abs() < ON_THE_SIXTEENTH {
        return format!("Slice {number}: on the sixteenth");
    }
    let side = if share > 0.0 { "late" } else { "early" };
    let percent = (share.abs() * 100.0).round();
    let ms = secs.abs() * 1000.0;
    // Under 10 ms a whole number would read 0 ms at a fast tempo.
    let ms = if ms < 10.0 {
        format!("{ms:.1}")
    } else {
        format!("{ms:.0}")
    };
    format!("Slice {number}: {percent} % {side} ({ms} ms)")
}

/// A strength mark's height at full strength, as a share of the plot's: the peaks stay
/// readable above the marks.
const STRENGTH_MARK_SHARE: f32 = 0.25;
/// An onset under Sensitivity keeps its mark at this share of its colour.
pub(super) const BELOW_SENSITIVITY_DIM: f32 = 0.3;
/// The sounding slice's fill over the waveform, a share of its line's colour.
pub(super) const SOUNDING_FILL: f32 = 0.15;
/// How far a key that holds a slice is tinted toward the slice's colour; the sounding
/// slice's key further.
pub(super) const KEY_TINT: f32 = 0.3;
pub(super) const SOUNDING_KEY_TINT: f32 = 0.7;
/// The selected slice's fill over the waveform, a share of the selection colour.
pub(super) const SELECTED_FILL: f32 = 0.18;
/// Half the width of a slice line's grab zone. A play marker's (8 px each side) lies over it
/// and wins where they meet.
const SLICE_GRAB_HALF_WIDTH: f32 = 5.0;
const DELETE_LABEL: &str = "Delete";

/// A slice's line colour: computed in the onsets' colour, manual in its own.
pub(super) fn slice_color(slice: &sample_asset::Slice) -> egui::Color32 {
    let colors = theme::palette();
    if slice.manual {
        colors.slice_manual
    } else {
        colors.onset_tick
    }
}

/// A slice's label over its line: its number in slice order, a reversed one marked.
fn slice_label(number: usize, reverse: bool) -> String {
    if reverse {
        format!("{}{number}", crate::ui::icons::COMES_FROM)
    } else {
        number.to_string()
    }
}

impl SliceView {
    /// The slices drawn, with their index in slice order: those whose point lies in the
    /// play region (4.8: a point outside it is kept, not played). The plugin's resolve
    /// leaves those out too, but a Play Start or End just moved reaches it a pass later.
    pub(super) fn shown(
        &self,
    ) -> impl Iterator<Item = (usize, &crate::clap_host::SamplerSlice)> + '_ {
        let region = self.play_start..self.play_end;
        self.slices
            .iter()
            .flat_map(|s| s.slices.iter().enumerate())
            .filter(move |(_, s)| region.contains(&s.slice.start))
    }

    /// The shown slices that are active, with their index in slice order: what is handed on
    /// (Create MIDI clip, Send to Drum Kit).
    pub(super) fn active(
        &self,
    ) -> impl Iterator<Item = (usize, &crate::clap_host::SamplerSlice)> + '_ {
        self.shown().filter(|(_, s)| s.slice.active)
    }

    /// Why Create MIDI clip and Send to Drum Kit are inactive, if they are.
    fn nothing_to_hand_on(&self) -> Option<&'static str> {
        if self.shown().next().is_none() {
            Some("no slices yet")
        } else if self.active().next().is_none() {
            Some("every slice is switched off")
        } else {
            None
        }
    }

    /// The slice the playhead is in, from its played start to its end; a reversed slice's
    /// playhead comes mapped back, running from its end down to its start.
    pub(super) fn sounding(&self, playhead: Option<f32>) -> Option<usize> {
        let at = playhead?;
        self.shown()
            .filter(|(_, s)| s.played_start <= at && at <= s.slice.end)
            .last()
            .map(|(i, _)| i)
    }

    /// The selected slice, if it is shown, with its index in slice order.
    pub(super) fn selected(&self) -> Option<(usize, &crate::clap_host::SamplerSlice)> {
        let at = self.selected?;
        self.shown().find(|(_, s)| s.slice.start == at)
    }

    /// The slice whose region (from its line to its end, never past Play End, which the
    /// plugin may not have seen move yet) holds whole-sample fraction `at`.
    fn slice_at(&self, at: f32) -> Option<&crate::clap_host::SamplerSlice> {
        self.shown()
            .map(|(_, s)| s)
            .filter(|s| s.played_start <= at && at < s.slice.end.min(self.play_end))
            .last()
    }

    /// The strip's tint for `note`: toward the colour of the slice it holds, by how far.
    pub(super) fn key_tint(
        &self,
        note: u8,
        sounding: Option<usize>,
    ) -> Option<(egui::Color32, f32)> {
        let (i, s) = self.shown().find(|(_, s)| s.slice.key == Some(note))?;
        let share = if Some(i) == sounding {
            SOUNDING_KEY_TINT
        } else {
            KEY_TINT
        };
        Some((slice_color(&s.slice), share))
    }
}

/// The slices over the waveform: a slice switched off veiled as what lies outside the play
/// region is, its line grey; the sounding slice's faint fill; in Onsets every onset's
/// strength mark, dimmed unless it passes Sensitivity by the table's own rule; then each slice's
/// numbered line at its played start, the snapped position the audio uses. Drawn only:
/// the play markers drawn after keep their drags.
pub(super) fn draw_on_waveform(
    ui: &mut egui::Ui,
    wave: &WaveView,
    view: &SliceView,
    onsets: &[sample_asset::OnsetPoint],
    sounding: Option<usize>,
) {
    let colors = theme::palette();
    let dim = super::unplayed_dim(ui.visuals());
    for (_, s) in view.shown().filter(|(_, s)| !s.slice.active) {
        wave.region(ui, s.played_start, s.slice.end, dim);
    }
    let selected = view.selected();
    if let Some((_, s)) = selected {
        let fill = colors.selection_fill.gamma_multiply(SELECTED_FILL);
        wave.region(ui, s.played_start, s.slice.end, fill);
    }
    if let Some((_, s)) = view.shown().find(|(i, _)| Some(*i) == sounding) {
        let fill = slice_color(&s.slice).gamma_multiply(SOUNDING_FILL);
        wave.region(ui, s.played_start, s.slice.end, fill);
    }
    if view.table.method() == SliceMethod::Onsets {
        let passing = view
            .table
            .passing_onsets(onsets, view.play_start, view.play_end);
        let full = wave.rect.height() * STRENGTH_MARK_SHARE;
        for (onset, passes) in onsets.iter().zip(passing) {
            let color = theme::palette().onset_tick;
            let color = if passes {
                color
            } else {
                color.gamma_multiply(BELOW_SENSITIVITY_DIM)
            };
            let height = onset.strength.clamp(0.0, 1.0) * full;
            wave.tick(ui, onset.position, MarkerBand::Lower, height, color);
        }
    }
    for (i, s) in view.shown() {
        let label = slice_label(i + 1, s.slice.reverse);
        let color = if selected.is_some_and(|(at, _)| at == i) {
            colors.selection_stroke
        } else if !s.slice.active {
            inactive_look(ui.visuals()).text
        } else {
            slice_color(&s.slice)
        };
        wave.slice_line(ui, s.played_start, &label, color);
    }
}

/// The Slicer's editing on the waveform, kept with the waveform (`WaveformCache`).
#[derive(Default)]
pub(crate) struct SliceEditing {
    /// The selected slice by its stored start: indices shift as points come and go.
    pub(super) selected: Option<f32>,
    /// The point being dragged, from its press to the release.
    drag: Option<SliceDrag>,
}

impl SliceEditing {
    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }
}

/// A point on the move. It follows the pointer, not its line's widget: once the table has the
/// move, the line is redrawn from the plugin's next resolve.
struct SliceDrag {
    /// Its number in slice order: it stays between its neighbours, so the number holds.
    number: usize,
    /// The slice as the table holds it now: after the first step, a manual point at the last
    /// position sent.
    slice: sample_asset::Slice,
    /// The pointer's distance from the point at the press, so the point does not jump to it.
    grab: f32,
    /// Where the point may go: between its neighbours, so slices never trade places.
    room: std::ops::RangeInclusive<f32>,
    began: bool,
}

/// What the waveform asked of the slices this frame.
#[derive(Default)]
pub(super) struct WaveformEdits {
    pub actions: Vec<SliceAction>,
    /// The key of the slice pressed on, held while the press lasts, as a strip key is.
    pub held_key: Option<u8>,
    /// The point dragged, or else the one whose line is under the pointer: its number in
    /// slice order and its stored start, for the info strip's timing readout.
    pub pointed: Option<(usize, f32)>,
}

/// The slices' gestures on the waveform, in `ui` over the plot and before the play markers,
/// which lie over the line zones and so win where they meet: a click on a slice's region
/// selects it and plays its key as a strip key does (no Latch, no Grid assist: C6), a click
/// outside every region deselects, a double-click places a manual point through `snap` and
/// selects it; a line drags its point through `snap`, one undo step from press to release;
/// a right-click on a line deletes the point or opens its menu, as the control scheme says;
/// Escape deselects. The first slice's line sits on Play Start and has no zone: it moves with
/// Play Start.
pub(super) fn edit_on_waveform(
    ui: &mut egui::Ui,
    wave: &WaveView,
    view: &SliceView,
    state: &mut SliceEditing,
    snap: &dyn Fn(f32) -> f32,
    salt: usize,
) -> WaveformEdits {
    let mut out = WaveformEdits::default();
    let width = wave.rect.width().max(1.0);
    let frac_at = |x: f32| wave.whole_frac_of((x - wave.rect.left()) / width);
    let pixel = frac_at(wave.rect.left() + 1.0) - frac_at(wave.rect.left());
    let area = ui.interact(
        wave.rect,
        egui::Id::new((salt, "slice_area")),
        egui::Sense::click(),
    );

    let shown: Vec<(usize, &crate::clap_host::SamplerSlice)> = view.shown().collect();
    let scheme = crate::controls::current();
    let mut delete = None;
    for (n, &(i, s)) in shown.iter().enumerate() {
        let Some(x) = wave
            .x_of(s.played_start)
            .filter(|_| s.slice.start > view.play_start)
        else {
            continue;
        };
        let zone = egui::Rect::from_x_y_ranges(
            x - SLICE_GRAB_HALF_WIDTH..=x + SLICE_GRAB_HALF_WIDTH,
            wave.rect.y_range(),
        );
        let response = ui
            .interact(
                zone,
                egui::Id::new((salt, "slice_line", i)),
                egui::Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
            .on_hover_text(line_hover(i + 1, &scheme));
        if response.hovered() {
            out.pointed = Some((i + 1, s.slice.start));
        }
        if response.clicked() {
            state.selected = Some(s.slice.start);
        }
        if response.drag_started_by(egui::PointerButton::Primary) {
            let before = n
                .checked_sub(1)
                .map_or(view.play_start, |b| shown[b].1.slice.start);
            let after = shown.get(n + 1).map_or(view.play_end, |a| a.1.slice.start);
            let pressed_at = ui.input(|i| i.pointer.press_origin()).map_or(x, |p| p.x);
            state.drag = Some(SliceDrag {
                number: i + 1,
                slice: s.slice,
                grab: frac_at(pressed_at) - s.slice.start,
                room: before + pixel..=after - pixel,
                began: false,
            });
            state.selected = Some(s.slice.start);
        }
        if response.secondary_clicked() {
            let mods = ui.input(|i| i.modifiers);
            if scheme.rmb_deletes(&mods) {
                delete = Some(s.slice);
            }
        }
        let active = view.settings(&s.slice).active;
        response.item_menu_until_closed(|ui| {
            // not a pill: a menu entry
            if ui.button(DELETE_LABEL).clicked() {
                delete = Some(s.slice);
                ui.close();
            }
            let label = if active {
                DEACTIVATE_LABEL
            } else {
                ACTIVATE_LABEL
            };
            // not a pill: a menu entry
            if ui.button(label).clicked() {
                out.actions.push(SliceAction {
                    edit: SliceEdit::Active(s.slice, !active),
                    gesture: GestureEdge::Instant,
                });
                ui.close();
            }
        });
    }
    if let Some(slice) = delete {
        out.actions.push(SliceAction {
            edit: SliceEdit::Delete(slice),
            gesture: GestureEdge::Instant,
        });
        if state.selected == Some(slice.start) {
            state.selected = None;
        }
    }

    let pointer = ui.input(|i| {
        let p = &i.pointer;
        (p.primary_down(), p.interact_pos(), p.press_origin())
    });
    if let Some(drag) = &mut state.drag {
        match pointer {
            (true, Some(pos), _) => {
                let (low, high) = (*drag.room.start(), *drag.room.end());
                let to = snap(frac_at(pos.x) - drag.grab).clamp(low, high.max(low));
                let taken = shown
                    .iter()
                    .any(|(_, s)| s.slice.manual && s.slice.start == to);
                if to != drag.slice.start && !taken {
                    let gesture = if drag.began {
                        GestureEdge::Continue
                    } else {
                        GestureEdge::Begin
                    };
                    let from = drag.slice;
                    out.actions.push(SliceAction {
                        edit: SliceEdit::Move { from, to },
                        gesture,
                    });
                    drag.slice = sample_asset::Slice {
                        start: to,
                        manual: true,
                        ..from
                    };
                    drag.began = true;
                    state.selected = Some(to);
                }
            }
            _ => state.drag = None,
        }
    }
    if let Some(drag) = &state.drag {
        out.pointed = Some((drag.number, drag.slice.start));
    }

    let (down, at, origin) = pointer;
    if down && area.is_pointer_button_down_on() {
        out.held_key = origin
            .and_then(|o| view.slice_at(frac_at(o.x)))
            .and_then(|s| s.slice.key);
    }
    if area.clicked() {
        state.selected = at
            .and_then(|p| view.slice_at(frac_at(p.x)))
            .map(|s| s.slice.start);
    }
    if area.double_clicked() {
        let point = at.map(|p| snap(frac_at(p.x)));
        let region = view.play_start..view.play_end;
        if let Some(point) = point.filter(|p| region.contains(p) && *p > view.play_start) {
            out.actions.push(SliceAction {
                edit: SliceEdit::Add(point),
                gesture: GestureEdge::Instant,
            });
            state.selected = Some(point);
        }
    }
    if state.selected.is_some()
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        state.selected = None;
    }
    out
}

/// A slice line's hover: what moves it and what deletes it under the control scheme.
pub(super) fn line_hover(number: usize, scheme: &crate::controls::Controls) -> String {
    use crate::controls::{capitalized, Intention};
    format!(
        "Slice {number}: drag to move ({} to place it freely). {} deletes it, {} opens its menu",
        scheme.describe(Intention::SnapBypass),
        capitalized(&scheme.describe(Intention::DeleteItem)),
        scheme.describe(Intention::ItemMenu),
    )
}

/// Collects the panes' actions; a closure drawn twice (measured, then drawn) only adds from
/// the drawing, as an invisible probe senses nothing.
type Sink = std::cell::RefCell<Vec<SliceAction>>;

fn push(out: &Sink, edit: SliceEdit, gesture: GestureEdge) {
    out.borrow_mut().push(SliceAction { edit, gesture });
}

/// What the Slicer's row drew and asked for.
pub(super) struct SlicerRow {
    pub rects: [egui::Rect; 3],
    pub actions: Vec<SliceAction>,
    /// "Create MIDI clip" was clicked: the slices to place, for the app after the window loop.
    pub to_midi_clip: Option<crate::app_midi::SliceClipSource>,
    /// "Send to Drum Kit" was clicked.
    pub send_to_kit: bool,
}

/// The row's three panes, `height` tall and `widths` wide (`None`: their content's).
pub(super) fn slicer_row(
    ui: &mut egui::Ui,
    p: &Panes,
    view: &SliceView,
    height: f32,
    widths: Option<&[f32]>,
) -> SlicerRow {
    let out = Sink::default();
    let width = |i: usize| widths.map(|w| w[i]);
    let slicing = slicing_pane(ui, p, view, height, width(0), &out);
    let slice = slice_pane(ui, p, view, height, width(1), &out);
    let (play, clicked) = play_pane(ui, p, view, height, width(2), &out);
    SlicerRow {
        rects: [slicing, slice, play],
        actions: out.into_inner(),
        to_midi_clip: clicked.to_midi_clip.then(|| view.clip_source()),
        send_to_kit: clicked.send_to_kit,
    }
}

/// The method pills stacked, then the chosen method's controls in a
/// column as wide as the widest method's, so the pane keeps its width whatever the method.
fn slicing_pane(
    ui: &mut egui::Ui,
    p: &Panes,
    view: &SliceView,
    height: f32,
    width: Option<f32>,
    out: &Sink,
) -> egui::Rect {
    titled_pane(ui, "Slicing", height, width, |ui| {
        let floor = ui.available_height().max(0.0);
        ui.horizontal_top(|ui| {
            let labels = METHODS.map(|(label, _)| label);
            let w = pill_width_for(ui, &labels);
            column(ui, w, floor, |ui| {
                for (method, (label, hover)) in SliceMethod::ALL.into_iter().zip(METHODS) {
                    let lit = view.table.method() == method;
                    if button_pill(ui, label, lit, w)
                        .on_hover_text(hover)
                        .clicked()
                        && !lit
                    {
                        push(out, SliceEdit::Method(method), GestureEdge::Instant);
                    }
                }
            });
            ui.add_space(COLUMN_GAP);
            let controls_w = SliceMethod::ALL
                .into_iter()
                .enumerate()
                .map(|(i, method)| {
                    let mut probe = invisible_probe(ui, ("slice_controls_probe", p.salt, i));
                    let salt = p.salt.wrapping_add(SLICE_CONTROLS_PROBE_SALT);
                    method_controls(&mut probe, salt, p, view, method, &Sink::default());
                    probe.min_rect().width()
                })
                .fold(0.0, f32::max)
                .ceil();
            column(ui, controls_w, floor, |ui| {
                method_controls(ui, p.salt, p, view, view.table.method(), out);
            });
        });
    })
    .0
}

/// `method`'s controls: Count; the grid and the Sample Tempo it counts in; Sensitivity and
/// Min length; nothing for Manual.
fn method_controls(
    ui: &mut egui::Ui,
    salt: usize,
    p: &Panes,
    view: &SliceView,
    method: SliceMethod,
    out: &Sink,
) {
    let knobs = view.table.knobs();
    match method {
        SliceMethod::Divisions => {
            let count = IntKnob {
                id: egui::Id::new((salt, "slice_count")),
                min: i32::from(*sample_asset::COUNT_RANGE.start()),
                max: i32::from(*sample_asset::COUNT_RANGE.end()),
                default: i32::from(SliceKnobs::DEFAULT.count),
                suffix: "",
                signed: false,
                hover: "Count: how many equal slices",
                accent: ui.visuals().selection.bg_fill,
                size: SLICE_KNOB,
                value_in_centre: false,
            };
            let (changed, _) =
                knob_row(ui, COUNT_LABEL, |ui| count.show(ui, i32::from(knobs.count)));
            if let Some((value, gesture)) = changed {
                let count = u8::try_from(value).unwrap_or(knobs.count);
                push(
                    out,
                    SliceEdit::Knobs(SliceKnobs { count, ..knobs }),
                    gesture,
                );
            }
        }
        SliceMethod::Beats => {
            grid_dropdown(ui, salt, view, out);
            if let Some(tempo) = p.control("Sample Tempo") {
                length_row(ui, p, tempo, "slice_length", length_row_width(ui));
            }
        }
        SliceMethod::Onsets => {
            let sensitivity = knob_row(ui, SENSITIVITY_LABEL, |ui| {
                slice_knob(
                    ui,
                    egui::Id::new((salt, "slice_sensitivity")),
                    None,
                    "Sensitivity: how many of the hits found become slices, strongest first",
                    (0.0, 1.0),
                    SliceKnobs::DEFAULT.sensitivity,
                    KnobFormat::Percent {
                        hundred_percent_at: 1.0,
                    },
                )
                .show(ui, knobs.sensitivity)
                .0
            });
            if let Some((sensitivity, gesture)) = sensitivity {
                let knobs = SliceKnobs {
                    sensitivity,
                    ..knobs
                };
                push(out, SliceEdit::Knobs(knobs), gesture);
            }
            let min_length = knob_row(ui, MIN_LENGTH_LABEL, |ui| {
                slice_knob(
                    ui,
                    egui::Id::new((salt, "slice_min_length")),
                    None,
                    "Min length: of two hits closer than this, the weaker is no slice",
                    (
                        *sample_asset::MIN_LENGTH_MS_RANGE.start(),
                        *sample_asset::MIN_LENGTH_MS_RANGE.end(),
                    ),
                    SliceKnobs::DEFAULT.min_length_ms,
                    KnobFormat::LogRaw {
                        decimals: 0,
                        suffix: " ms",
                    },
                )
                .show(ui, knobs.min_length_ms)
                .0
            });
            if let Some((min_length_ms, gesture)) = min_length {
                let knobs = SliceKnobs {
                    min_length_ms,
                    ..knobs
                };
                push(out, SliceEdit::Knobs(knobs), gesture);
            }
        }
        SliceMethod::Manual => {}
    }
}

/// A label left and its knob flush right, as Beats' Length row: one row style for every
/// method's controls, `knob` drawn right to left.
fn knob_row<R>(ui: &mut egui::Ui, label: &str, knob: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let mut row = knob_row_ui(ui, length_row_width(ui));
    row.label(label);
    row.with_layout(egui::Layout::right_to_left(egui::Align::Center), knob)
        .inner
}

/// A knob over a table value (no param), in the pane's size and accent, with `label` over it
/// when given.
fn slice_knob<'a>(
    ui: &egui::Ui,
    id: egui::Id,
    label: Option<&'a str>,
    hover: &'a str,
    range: (f32, f32),
    default: f32,
    format: KnobFormat,
) -> ValueKnob<'a> {
    ValueKnob {
        id,
        range,
        default,
        format,
        hover,
        accent: ui.visuals().selection.bg_fill,
        size: SLICE_KNOB,
        value_in_centre: false,
        label: label.map(|l| (l, knob_width(ui, l, SLICE_KNOB))),
    }
}

/// The Beats grid; an entry that would cut more than 64 slices from this sample is inactive.
fn grid_dropdown(ui: &mut egui::Ui, salt: usize, view: &SliceView, out: &Sink) {
    let knobs = view.table.knobs();
    let current = BeatGrid::ALL
        .iter()
        .position(|g| *g == knobs.grid)
        .unwrap_or(0);
    let width = pill_width_for(ui, &GRID_LABELS);
    let mut picked = None;
    dropdown(
        ui,
        (salt, "slice_grid"),
        DropdownOpts::new(GRID_LABELS[current]).width(width),
        |ui| {
            for (grid, label) in BeatGrid::ALL.into_iter().zip(GRID_LABELS) {
                let too_fine = view.exceeds_max(SliceKnobs { grid, ..knobs });
                let state = WidgetState::active_if(!too_fine);
                widget_state_scope_why(ui, state, GRID_TOO_FINE, |ui| {
                    // not a pill: a dropdown entry
                    if ui.selectable_label(grid == knobs.grid, label).clicked() {
                        picked = Some(grid);
                    }
                });
            }
        },
    )
    .response
    .on_hover_text("Grid: a slice on every line of this note value");
    if let Some(grid) = picked.filter(|g| *g != knobs.grid) {
        push(
            out,
            SliceEdit::Knobs(SliceKnobs { grid, ..knobs }),
            GestureEdge::Instant,
        );
    }
}

/// The selected slice's name, Reverse, and its Gain and Pitch knobs on the floor; with no
/// selection "Select a slice" and the same controls inactive, so the pane keeps its size.
fn slice_pane(
    ui: &mut egui::Ui,
    p: &Panes,
    view: &SliceView,
    height: f32,
    width: Option<f32>,
    out: &Sink,
) -> egui::Rect {
    titled_pane(ui, "Slice", height, width, |ui| {
        let selected = view.selected();
        match selected {
            Some((i, _)) => ui.label(format!("Slice {}", i + 1)),
            None => ui.weak(SELECT_A_SLICE),
        };
        let slice = selected.map(|(_, s)| s.slice);
        let settings = slice.map_or(sample_asset::ManualPoint::at(0.0), |s| view.settings(&s));
        let (gain, pitch, reverse) = (settings.gain_db, settings.pitch, settings.reverse);
        let state = WidgetState::active_if(slice.is_some());
        widget_state_scope_why(ui, state, SELECT_A_SLICE, |ui| {
            ui.horizontal(|ui| {
                let w = pill_width_for(ui, &[REVERSE_LABEL]);
                let response = button_pill(ui, REVERSE_LABEL, reverse, w).on_hover_text(
                    "Reverse: this slice plays backwards, from its end to its start",
                );
                if let Some(slice) = slice.filter(|_| response.clicked()) {
                    push(
                        out,
                        SliceEdit::Reverse(slice, !reverse),
                        GestureEdge::Instant,
                    );
                }
                let active = settings.active;
                let w = pill_width_for(ui, &[ACTIVE_LABEL]);
                let response = button_pill(ui, ACTIVE_LABEL, active, w).on_hover_text(
                    "Active: this slice has a key and is sent on. Off, it keeps its place \
                     but no key plays it, the keys after it move down, and Create MIDI clip and \
                     Send to Drum Kit leave it out",
                );
                if let Some(slice) = slice.filter(|_| response.clicked()) {
                    push(out, SliceEdit::Active(slice, !active), GestureEdge::Instant);
                }
            });
            on_floor(ui, p, |ui, floor_salt, _| {
                ui.horizontal(|ui| {
                    let gain = slice_knob(
                        ui,
                        egui::Id::new((p.salt, floor_salt, "slice_gain")),
                        Some(GAIN_LABEL),
                        "Gain: this slice's level",
                        (
                            *sample_asset::SLICE_GAIN_DB_RANGE.start(),
                            *sample_asset::SLICE_GAIN_DB_RANGE.end(),
                        ),
                        0.0,
                        KnobFormat::Raw {
                            decimals: 1,
                            suffix: " dB",
                        },
                    )
                    .show(ui, gain)
                    .0;
                    if let Some(((db, gesture), slice)) = gain.zip(slice) {
                        push(out, SliceEdit::Gain(slice, db), gesture);
                    }
                    // Whole semitones, as the Tune pane's Step; Fine has no per-slice twin.
                    let pitch_knob = IntKnob {
                        id: egui::Id::new((p.salt, floor_salt, "slice_pitch")),
                        min: *sample_asset::SLICE_PITCH_RANGE.start() as i32,
                        max: *sample_asset::SLICE_PITCH_RANGE.end() as i32,
                        default: 0,
                        suffix: " st",
                        signed: true,
                        hover: "Pitch: this slice transposed, in semitones",
                        accent: ui.visuals().selection.bg_fill,
                        size: SLICE_KNOB,
                        value_in_centre: false,
                    };
                    let width = knob_width(ui, PITCH_LABEL, SLICE_KNOB);
                    let (changed, _) = knob_column(ui, PITCH_LABEL, width, |ui| {
                        pitch_knob.show(ui, pitch.round() as i32)
                    });
                    if let Some(((semitones, gesture), slice)) = changed.zip(slice) {
                        push(out, SliceEdit::Pitch(slice, semitones as f32), gesture);
                    }
                });
            });
        });
    })
    .0
}

/// "Create MIDI clip"'s hover: whether the clip keeps time at any song tempo, which Stretch decides.
pub(super) fn to_midi_clip_hover(stretching: bool) -> &'static str {
    if stretching {
        "Create MIDI clip: a clip that plays the slices in order, placed on this track at the bar \
         under the playhead. With Stretch on it plays the loop at any song tempo"
    } else {
        "Create MIDI clip: a clip that plays the slices in order, placed on this track at the bar \
         under the playhead. With Stretch off it plays the loop only at the sample's own tempo"
    }
}

/// "Send to Drum Kit"'s hover: what it makes, or that the last send is still writing.
pub(super) fn send_to_kit_hover(sending: bool) -> &'static str {
    if sending {
        "Sending the slices to a Drum Kit..."
    } else {
        "Send to Drum Kit: a new track under this one with a Drum Kit, one pad per slice with \
         its gain and pitch, and a clip that plays them in order. Each slice is written to the \
         project's samples folder"
    }
}

/// The Play pane's two buttons that hand the slices on, clicked this frame.
#[derive(Default)]
struct PlayClicks {
    to_midi_clip: bool,
    send_to_kit: bool,
}

/// One-shot | Gate and Mono | Poly in pairs with "Create MIDI clip" and "Send to Drum Kit" under
/// them; Play through, White keys only and the base key in a column right of them. Also which
/// of the two buttons was clicked; a send while the last one is still writing is no click.
fn play_pane(
    ui: &mut egui::Ui,
    p: &Panes,
    view: &SliceView,
    height: f32,
    width: Option<f32>,
    out: &Sink,
) -> (egui::Rect, PlayClicks) {
    titled_pane(ui, "Play", height, width, |ui| {
        let mut clicks = PlayClicks::default();
        ui.horizontal_top(|ui| {
            let w = pill_width_for(ui, &[ONE_SHOT_LABEL, GATE_LABEL, MONO_LABEL, POLY_LABEL]);
            let pairs = [
                (
                    "Slice Trigger",
                    [
                        (0, ONE_SHOT_LABEL, "One-shot: a slice plays to its end"),
                        (1, GATE_LABEL, "Gate: a slice stops when its key is let go"),
                    ],
                ),
                (
                    "Slice Voices",
                    [
                        (
                            1,
                            MONO_LABEL,
                            "Mono: a new slice fades out the one sounding",
                        ),
                        (0, POLY_LABEL, "Poly: slices sound over each other"),
                    ],
                ),
            ];
            let pairs_w = 2.0 * w + ui.spacing().item_spacing.x;
            column(ui, pairs_w, 0.0, |ui| {
                for (name, pills) in pairs {
                    let Some(ctrl) = p.control(name) else {
                        continue;
                    };
                    ui.horizontal(|ui| {
                        for (value, label, hover) in pills {
                            control_choice_pill(ui, ctrl, value, label, w).on_hover_text(hover);
                        }
                    });
                }
                let why_not = view.nothing_to_hand_on();
                let has_slices = why_not.is_none();
                let state = WidgetState::active_if(has_slices);
                let why = |label: &str| format!("{label}: {}", why_not.unwrap_or_default());
                widget_state_scope_why(ui, state, &why(TO_MIDI_CLIP_LABEL), |ui| {
                    clicks.to_midi_clip = button_pill(ui, TO_MIDI_CLIP_LABEL, false, pairs_w)
                        .on_hover_text(to_midi_clip_hover(p.stretching()))
                        .clicked()
                        && has_slices;
                });
                widget_state_scope_why(ui, state, &why(SEND_TO_KIT_LABEL), |ui| {
                    let sending = p.sending_to_kit;
                    clicks.send_to_kit = button_pill(ui, SEND_TO_KIT_LABEL, sending, pairs_w)
                        .on_hover_text(send_to_kit_hover(sending))
                        .clicked()
                        && has_slices
                        && !sending;
                });
            });
            ui.add_space(COLUMN_GAP);
            let w = pill_width_for(ui, &[PLAY_THROUGH_LABEL, WHITE_KEYS_LABEL]);
            column(ui, w, 0.0, |ui| {
                if let Some(c) = p.control("Play Through") {
                    toggle_pill(ui, c, PLAY_THROUGH_LABEL, w)
                        .on_hover_text("Play through: a slice plays on to Play End");
                }
                let white = view.table.white_keys();
                let response = button_pill(ui, WHITE_KEYS_LABEL, white, w).on_hover_text(
                    "White keys only: the slices sit on the white keys from the base key",
                );
                if response.clicked() {
                    push(out, SliceEdit::WhiteKeys(!white), GestureEdge::Instant);
                }
                base_key_field(ui, p, view, out);
            });
        });
        clicks
    })
}

/// The first slice's key as a note name, the Root readout's field over the table: a drag or
/// a typed note sets it, a right-click hands it back to the plugin to pick.
fn base_key_field(ui: &mut egui::Ui, p: &Panes, view: &SliceView, out: &Sink) {
    let shown = view.base_key();
    ui.horizontal(|ui| {
        ui.label(BASE_LABEL);
        ui.spacing_mut().interact_size.x = note_field_width(ui);
        let mut set = None;
        let response = super::super::widgets::derived_drag_value(
            ui,
            f64::from(shown),
            p.has_sample,
            1.0,
            |drag| note_drag(drag, 0.0..=127.0),
            |key| set = Some(key.round().clamp(0.0, 127.0) as u8),
        );
        let changed = set.is_some_and(|key| key != shown);
        let open_id = response.id.with("gesture_open");
        if let Some(gesture) = drag_gesture_edge(ui, open_id, response.dragged(), changed) {
            push(out, SliceEdit::BaseKey(set), gesture);
        }
        if p.has_sample && response.secondary_clicked() {
            push(out, SliceEdit::BaseKey(None), GestureEdge::Instant);
        }
        response.on_hover_text(
            "Base: the key of the first slice (drag or type a note; right-click: chosen \
             again for this sample)",
        );
    });
}
