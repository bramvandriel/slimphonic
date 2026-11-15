//! The Sampler's Slicer lower row, Slicing | Slice | Play (`plans/20261115.Slicer.md` 4.4),
//! and the slices over the waveform and on the piano strip. A read-only view of the plugin's
//! slice table in, `SliceAction`s out: the table is plugin state, so the app applies an edit
//! after the window loop as one undo step per gesture. The Play pane's pills are params,
//! written in place into the window's own parameter undo, as every other control of the
//! panel.

use super::*;
use crate::edit_history::GestureEdge;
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
        "Manual: only the points you place; the slices shown now become yours",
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
/// The base key shown before the plugin has resolved one: C3, where its own rule starts.
const BASE_KEY_FALLBACK: u8 = 48;

/// One change to the slice table the panel asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SliceEdit {
    /// Into Manual, the slices the plugin shows become manual points (B21).
    Method(SliceMethod),
    Knobs(SliceKnobs),
    WhiteKeys(bool),
    /// `None`: the plugin picks the base key again at its next complete resolve.
    BaseKey(Option<u8>),
}

impl SliceEdit {
    /// `shown`: the slices the plugin plays now, which a switch to Manual keeps.
    pub(crate) fn apply(self, table: &mut SliceTable, shown: &[sample_asset::Slice]) {
        match self {
            Self::Method(method) => {
                table.set_method(method, shown);
            }
            Self::Knobs(knobs) => table.set_knobs(knobs),
            Self::WhiteKeys(on) => table.set_white_keys(on),
            Self::BaseKey(key) => table.set_base_key(key),
        }
    }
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
}

impl SliceView {
    /// The plugin's table and slices (defaults for an instrument that is not a Sampler).
    pub(super) fn read(track: &crate::audio::TrackHandle, p: &Panes) -> Self {
        Self {
            table: track.sampler_slice_table().unwrap_or_default(),
            slices: track.sampler_slices(),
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
        }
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

    /// The slice the playhead is in, from its played start to its end; a reversed slice's
    /// playhead comes mapped back, running from its end down to its start.
    pub(super) fn sounding(&self, playhead: Option<f32>) -> Option<usize> {
        let at = playhead?;
        self.shown()
            .filter(|(_, s)| s.played_start <= at && at <= s.slice.end)
            .last()
            .map(|(i, _)| i)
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

/// The slices over the waveform: the sounding slice's faint fill; in Onsets every onset's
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
        wave.slice_line(ui, s.played_start, &label, slice_color(&s.slice));
    }
}

/// Collects the panes' actions; a closure drawn twice (measured, then drawn) only adds from
/// the drawing, as an invisible probe senses nothing.
type Sink = std::cell::RefCell<Vec<SliceAction>>;

fn push(out: &Sink, edit: SliceEdit, gesture: GestureEdge) {
    out.borrow_mut().push(SliceAction { edit, gesture });
}

/// The row's three panes, `height` tall and `widths` wide (`None`: their content's), and
/// what they asked for.
pub(super) fn slicer_row(
    ui: &mut egui::Ui,
    p: &Panes,
    view: &SliceView,
    height: f32,
    widths: Option<&[f32]>,
) -> ([egui::Rect; 3], Vec<SliceAction>) {
    let out = Sink::default();
    let width = |i: usize| widths.map(|w| w[i]);
    let rects = [
        slicing_pane(ui, p, view, height, width(0), &out),
        slice_pane(ui, height, width(1)),
        play_pane(ui, p, view, height, width(2), &out),
    ];
    (rects, out.into_inner())
}

/// The method pills stacked, then the chosen method's controls in a column as wide as the
/// widest method's, so the pane keeps its width whatever the method.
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
                    let salt = p.salt.wrapping_add(PROBE_SALT);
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
        SliceMethod::Divisions => on_floor(ui, p, |ui, floor_salt, _| {
            let count = IntKnob {
                id: egui::Id::new((salt, floor_salt, "slice_count")),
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
            let width = knob_width(ui, COUNT_LABEL, SLICE_KNOB);
            let (changed, _) = knob_column(ui, COUNT_LABEL, width, |ui| {
                count.show(ui, i32::from(knobs.count))
            });
            if let Some((value, gesture)) = changed {
                let count = u8::try_from(value).unwrap_or(knobs.count);
                push(
                    out,
                    SliceEdit::Knobs(SliceKnobs { count, ..knobs }),
                    gesture,
                );
            }
        }),
        SliceMethod::Beats => {
            grid_dropdown(ui, salt, view, out);
            if let Some(tempo) = p.control("Sample Tempo") {
                sample_tempo_rows(ui, p, tempo);
            }
        }
        SliceMethod::Onsets => on_floor(ui, p, |ui, floor_salt, _| {
            ui.horizontal(|ui| {
                let sensitivity = value_knob(
                    ui,
                    egui::Id::new((salt, floor_salt, "slice_sensitivity")),
                    SENSITIVITY_LABEL,
                    knobs.sensitivity,
                    0.0..=1.0,
                    SliceKnobs::DEFAULT.sensitivity,
                    KnobFormat::Percent {
                        hundred_percent_at: 1.0,
                    },
                    "Sensitivity: higher finds softer hits",
                );
                if let Some((sensitivity, gesture)) = sensitivity {
                    let knobs = SliceKnobs {
                        sensitivity,
                        ..knobs
                    };
                    push(out, SliceEdit::Knobs(knobs), gesture);
                }
                let min_length = value_knob(
                    ui,
                    egui::Id::new((salt, floor_salt, "slice_min_length")),
                    MIN_LENGTH_LABEL,
                    knobs.min_length_ms,
                    sample_asset::MIN_LENGTH_MS_RANGE,
                    SliceKnobs::DEFAULT.min_length_ms,
                    KnobFormat::LogRaw {
                        decimals: 0,
                        suffix: " ms",
                    },
                    "Min length: of two hits closer than this, the weaker is no slice",
                );
                if let Some((min_length_ms, gesture)) = min_length {
                    let knobs = SliceKnobs {
                        min_length_ms,
                        ..knobs
                    };
                    push(out, SliceEdit::Knobs(knobs), gesture);
                }
            });
        }),
        SliceMethod::Manual => {}
    }
}

/// A labelled knob over a table value (no param): the new value and its undo edge.
#[allow(clippy::too_many_arguments)]
fn value_knob(
    ui: &mut egui::Ui,
    id: egui::Id,
    label: &str,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    default: f32,
    format: KnobFormat,
    hover: &str,
) -> Option<(f32, GestureEdge)> {
    let width = knob_width(ui, label, SLICE_KNOB);
    knob_column(ui, label, width, |ui| {
        let mut edited = value;
        let face = KnobFace {
            fill: Some(egui::Color32::BLACK),
            ring_accent: Some(ui.visuals().selection.bg_fill),
            no_hardware_link: true,
            ..KnobFace::default()
        };
        let response = knob_ui_face(
            ui,
            id,
            &mut edited,
            *range.start(),
            *range.end(),
            SLICE_KNOB,
            default,
            format,
            face,
        )
        .on_hover_text(hover);
        let changed = edited != value;
        drag_gesture_edge(ui, id.with("gesture_open"), response.dragged(), changed)
            .map(|gesture| (edited, gesture))
    })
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

/// Empty until a slice can be selected on the waveform.
fn slice_pane(ui: &mut egui::Ui, height: f32, width: Option<f32>) -> egui::Rect {
    titled_pane(ui, "Slice", height, width, |ui| {
        ui.weak("Select a slice");
    })
    .0
}

/// One-shot | Gate and Mono | Poly in pairs; Play through, White keys only and the base key
/// in a column right of them.
fn play_pane(
    ui: &mut egui::Ui,
    p: &Panes,
    view: &SliceView,
    height: f32,
    width: Option<f32>,
    out: &Sink,
) -> egui::Rect {
    titled_pane(ui, "Play", height, width, |ui| {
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
            column(ui, 2.0 * w + ui.spacing().item_spacing.x, 0.0, |ui| {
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
    })
    .0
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
