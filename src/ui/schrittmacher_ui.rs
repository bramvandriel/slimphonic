//! The Schrittmacher's editor: a preset bar, the global controls, and eight rows (the note,
//! the rate, three knobs, the step row and a function menu). The panel reads the
//! clip and returns `GeneratorEdit`s (`generator_ui`); every control's change becomes one
//! edit that carries the whole generator, so two changes in one frame compose.

use std::cell::RefCell;

use eframe::egui;

use super::generator_ui::{GeneratorPanelCtx, PanelOutput};
use super::icons;
use super::preset_ui::{preset_bar, BarSnapshot, PresetHost, PresetTarget};
use super::widgets::{
    audition_step, button_pill, note_selector_edit, pill_width_for, release_due_auditions,
    step_row, step_row_size, step_tools_menu, text_width, titled_pane, undo_redo_request, IntKnob,
    KnobSize, StepHit, StepLanes, StepRowStyle, StepTool, NAME_FIELD_WIDTH, STEP_SHORTCUTS,
};
use crate::edit_history::{GestureEdge, WorkingCopy};
use crate::load_safety::LoadWarnings;
use crate::midi_clip::MidiClip;
use crate::midi_generator::schrittmacher::{
    self, Mode, Rate, Schrittmacher, NOTE_RANGE, ROWS, STEPS,
};
use crate::midi_generator::steps;
use crate::midi_generator::{Generator, GeneratorEdit, GeneratorKind, Phase};
use crate::param_undo::StateAccess;
use crate::project;
use crate::theme;

const GAP: f32 = 6.0;
/// Steps sit in groups of four: a row's rate is its own, so no meter beat fits them all.
const STEP_GROUP: usize = 4;
const TOGGLE_SIZE: egui::Vec2 = egui::vec2(22.0, 20.0);
const VELOCITY_HELP: &str =
    "The row's velocity: a normal step plays at it, louder and softer steps in \
proportion, so turning it down makes the whole row quieter. Drag a step to set its own level.";
const OFFSET_HELP: &str = "Timing offset: shifts every step of the row by a share of one step. \
A negative offset on step 1 lands at the end of the row's cycle.";

/// One frame of the editor.
pub(super) fn draw_panel(
    ui: &mut egui::Ui,
    clip: &MidiClip,
    s: &Schrittmacher,
    ctx: &GeneratorPanelCtx<'_>,
) -> PanelOutput {
    let mut out = PanelOutput::default();
    let mut editor = Editor::new(clip.id, s);
    #[cfg(test)]
    test_geometry::clear(ui.ctx());
    release_due_auditions(ui.ctx(), ctx.audition_tracks, clip.id);
    shortcuts_help(ui.ctx(), clip.id);
    let drawn = ui.scope(|ui| {
        *ui.visuals_mut() = theme::plugin_visuals(ctx.accent);
        ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
        let metrics = Metrics::new(ui);
        out.history_step = top_bars(ui, clip, &mut editor, ctx, &mut out);
        let markers = playing_steps(&editor.working, ctx.marker_beat(), clip.loop_end, ctx.meter);
        let (rows, ()) = titled_pane(ui, "Rows", 0.0, None, |ui| {
            for (i, marker) in markers.into_iter().enumerate() {
                draw_row(ui, &mut editor, i, &metrics, ctx, marker);
            }
        });
        let id = rows_width_id(clip.id);
        let before = ui.memory(|m| m.data.get_temp::<f32>(id));
        if before != Some(rows.width()) {
            ui.memory_mut(|m| m.data.insert_temp(id, rows.width()));
            ui.ctx().request_repaint();
        }
        #[cfg(test)]
        test_geometry::note(ui.ctx(), "rows".to_string(), rows);
    });
    // The scope's own rect: a `CentralPanel`'s `ui.min_rect()` is its whole space.
    out.size = drawn.response.rect.size();
    out.edits = editor.edits();
    out
}

/// Where the last frame's width of the rows pane is kept, for the action row above it.
fn rows_width_id(clip_id: u64) -> egui::Id {
    egui::Id::new(("schrittmacher_rows_width", clip_id))
}

/// The generator being edited this frame: its working copy folds the frame's changes into
/// one edit.
struct Editor {
    clip_id: u64,
    working: WorkingCopy<Schrittmacher>,
    /// The preset bar's state a preset load replaced, kept with that edit.
    bar_before: Option<BarSnapshot>,
    /// "Bake MIDI" was clicked: the window bakes the clip after this frame.
    bake: bool,
}

impl Editor {
    fn new(clip_id: u64, s: &Schrittmacher) -> Self {
        Self {
            clip_id,
            working: WorkingCopy::new(s.clone()),
            bar_before: None,
            bake: false,
        }
    }

    fn change(&mut self, gesture: GestureEdge, change: impl FnOnce(&mut Schrittmacher)) {
        self.working.change(gesture, change);
    }

    fn bake(&mut self) {
        self.bake = true;
    }

    /// The frame's edits: the one folded change, then the bake.
    fn edits(&self) -> Vec<GeneratorEdit> {
        let edit = |generator, gesture, bar_before, bake| GeneratorEdit {
            clip_id: self.clip_id,
            generator: Generator::Schrittmacher(generator),
            gesture,
            bar_before,
            bake,
        };
        let changed = self.working.edge().map(|gesture| {
            edit(
                (*self.working).clone(),
                gesture,
                self.bar_before.clone(),
                false,
            )
        });
        let baked = self
            .bake
            .then(|| edit((*self.working).clone(), GestureEdge::Instant, None, true));
        changed.into_iter().chain(baked).collect()
    }

    fn change_row(
        &mut self,
        row: usize,
        gesture: GestureEdge,
        change: impl FnOnce(&mut schrittmacher::Row),
    ) {
        self.change(gesture, |w| change(&mut w.rows[row]));
    }
}

// ------------------------------------------------------------------ measuring

/// Every width the rows need, measured in the window's own fonts (StyleGuide section 2).
struct Metrics {
    note: f32,
    rate: f32,
    len: KnobColumn,
    vel: KnobColumn,
    offset: KnobColumn,
}

/// A knob's label and the number that follows it.
struct KnobColumn {
    label: f32,
    value: f32,
}

impl Metrics {
    fn new(ui: &egui::Ui) -> Self {
        let body = egui::TextStyle::Body;
        let width = |text: &str| text_width(ui, text, body.clone());
        let widest = |texts: &[&str]| texts.iter().map(|t| width(t)).fold(0.0, f32::max);
        let padding = ui.spacing().button_padding.x;
        let rates: Vec<&str> = Rate::ALL.iter().map(|r| r.label()).collect();
        Metrics {
            // The two boxes of the note selector: a pitch class and an octave digit.
            note: widest(&[
                "C#", "D#", "G#", "A#", "Bb", "Eb", "Ab", "Db", "Gb", "B#", "E#",
            ])
            .ceil()
                + width("8").ceil()
                + 2.0 * padding.min(8.0)
                + 10.0,
            // The closed combo: its label, the arrow and both paddings.
            rate: (widest(&rates)
                + ui.spacing().icon_width
                + 2.0 * ui.spacing().button_padding.x
                + ui.spacing().item_spacing.x)
                .ceil(),
            len: KnobColumn {
                label: width("Len").ceil(),
                value: width("16").ceil(),
            },
            vel: KnobColumn {
                label: width("Vel").ceil(),
                value: width("127").ceil(),
            },
            offset: KnobColumn {
                label: width("Off").ceil(),
                value: widest(&["-100%", "+100%"]).ceil(),
            },
        }
    }
}

// ----------------------------------------------------------------- the top bars

/// The clip's name on its own line (the LFO-macher's header leads with its name too), then
/// three bars: undo and the presets; Mode, the cycle and the phase; the all-rows actions.
/// The preset bar is alone on its line because it grows by a loaded preset's name, and
/// nothing after it may be pushed out of the window.
fn top_bars(
    ui: &mut egui::Ui,
    clip: &MidiClip,
    ed: &mut Editor,
    ctx: &GeneratorPanelCtx<'_>,
    out: &mut PanelOutput,
) -> Option<crate::edit_history::UndoStep> {
    let mut step = None;
    let host = GeneratorPresetHost::new(GeneratorKind::Schrittmacher, &ed.working);
    ui.horizontal(|ui| {
        // The clip's own name, the one the lane and the Clips tab show (`rename_midi_clip`).
        ui.label(super::automation_ui::CLIP_NAME_LABEL);
        let owner = crate::editor_window::EditorWindow::PianoRoll(clip.id);
        out.renamed = super::widgets::name_field(ui, owner, &clip.name, NAME_FIELD_WIDTH);
        #[cfg(test)]
        if let Some(field) = ui.ctx().read_response(super::widgets::name_field_id(owner)) {
            test_geometry::note(ui.ctx(), "name".to_string(), field.rect);
        }
    });
    let bar = ui.horizontal(|ui| {
        step = undo_redo_request(
            ui,
            clip.generator_history.can_undo(),
            clip.generator_history.can_redo(),
        );
        let target = PresetTarget {
            plugin_id: GeneratorKind::Schrittmacher.preset_id(),
            controls: &[],
            host: Some(&host),
        };
        preset_bar(ui, &target, clip.id as usize, None);
    });
    #[cfg(test)]
    test_geometry::note(ui.ctx(), "bar1".to_string(), bar.response.rect);
    let _ = bar;
    // A preset load queued by the bar becomes one edit, before the controls below read the
    // generator.
    let bar_before = host.take_bar_before();
    for generator in host.take_loaded() {
        let Generator::Schrittmacher(loaded) = generator;
        ed.change(GestureEdge::Instant, |w| *w = loaded);
    }
    // The load's undo entry also restores the bar. Init (or a load that changes nothing) can
    // leave no edit; the bar then changed without a step, as a no-op load always did.
    if ed.working.edge().is_some() {
        ed.bar_before = bar_before;
    }
    out.status = host.take_report();

    let bar = ui.horizontal(|ui| {
        ui.label("Mode");
        let pulse_width = pill_width_for(ui, &["Pulse", "Gate"]);
        for (mode, label, hover) in [
            (
                Mode::Pulse,
                "Pulse",
                "Each step sounds for the first half of its duration",
            ),
            (
                Mode::Gate,
                "Gate",
                "Each step sounds for its whole duration; a run of steps is one note",
            ),
        ] {
            if button_pill(ui, label, ed.working.mode == mode, pulse_width)
                .on_hover_text(hover)
            .clicked()
            {
                ed.change(GestureEdge::Instant, |w| w.mode = mode);
            }
        }
        ui.separator();

        ui.label(cycle_label(clip.loop_end, ctx.meter));
        ui.separator();

        ui.label("Pattern follows");
        let phase_width = pill_width_for(ui, &["clip start", "song bars"]);
        for (phase, label, hover) in [
            (
                Phase::ClipStart,
                "clip start",
                "Step 1 sits at the start of the clip: moving it moves the pattern",
            ),
            (
                Phase::SongBars,
                "song bars",
                "Step 1 sits on the song's bar 1: a clip placed anywhere picks the running pattern up",
            ),
        ] {
            if button_pill(ui, label, ed.working.phase == phase, phase_width)
                .on_hover_text(hover)
            .clicked()
            {
                ed.change(GestureEdge::Instant, |w| w.phase = phase);
            }
        }
    });
    #[cfg(test)]
    test_geometry::note(ui.ctx(), "bar2".to_string(), bar.response.rect);
    let _ = bar;

    let left = ui.cursor().min.x;
    let bar = ui.horizontal(|ui| {
        let width = pill_width_for(ui, &["Clear all", "Randomize all", "Bake MIDI"]);
        let button = |ui: &mut egui::Ui, text: &str, hover: &str| {
            button_pill(ui, text, false, width)
                .on_hover_text(hover)
                .clicked()
        };
        if button(ui, "Clear all", "Empty every row") {
            ed.change(GestureEdge::Instant, |w| w.clear_all());
        }
        if button(ui, "Randomize all", "A new random pattern in every row") {
            let mut rng = next_rng(ui.ctx(), ed.clip_id);
            ed.change(GestureEdge::Instant, |w| w.randomize_all(&mut rng));
        }
        // Right-aligned to the rows' right edge, which the previous frame measured (the
        // scroll area gives a row no width of its own; lesson 1).
        let row_width = ui
            .memory(|m| m.data.get_temp::<f32>(rows_width_id(ed.clip_id)))
            .unwrap_or(0.0);
        let left_over = row_width - (ui.cursor().min.x - left);
        let bake_width = width + ui.spacing().item_spacing.x;
        if left_over > bake_width {
            ui.add_space(left_over - width - ui.spacing().item_spacing.x);
        }
        #[cfg(test)]
        test_geometry::note(
            ui.ctx(),
            "bake".to_string(),
            egui::Rect::from_min_size(ui.cursor().min, egui::vec2(width, TOGGLE_SIZE.y)),
        );
        if button(
            ui,
            "Bake MIDI",
            "Keep the notes as an ordinary MIDI clip and drop the Schrittmacher; the notes stay editable in the piano roll",
        ) {
            ed.bake();
        }
    });
    #[cfg(test)]
    test_geometry::note(ui.ctx(), "bar3".to_string(), bar.response.rect);
    let _ = bar;
    step
}

/// "cycle: 1 bar", "cycle: 7 bars", "cycle: 3 beats", "cycle: 7.5 beats":
/// whole true bars, else beat units of the meter (eighths in 6/8).
pub(super) fn cycle_label(cycle_beats: f32, meter: crate::time_signature::TimeSignature) -> String {
    let per_bar = meter.bar_beats();
    let bars = cycle_beats / per_bar;
    if bars >= 1.0 && (bars - bars.round()).abs() < 1e-3 {
        let n = bars.round() as u32;
        return if n == 1 {
            "cycle: 1 bar".to_string()
        } else {
            format!("cycle: {n} bars")
        };
    }
    let beats = (cycle_beats / meter.beat_unit() as f32 * 100.0).round() / 100.0;
    if (beats - 1.0).abs() < 1e-3 {
        "cycle: 1 beat".to_string()
    } else {
        format!("cycle: {beats} beats")
    }
}

// ------------------------------------------------------------------------------ F1

/// The window's keys and gestures: the step gestures every step row shares, then the editor's.
const SHORTCUTS: super::ShortcutGroups = &[
    STEP_SHORTCUTS,
    (
        "Editor",
        &[
            ("Ctrl + Z", "Undo the last edit"),
            ("Ctrl + Shift + Z / Ctrl + Y", "Redo"),
        ],
    ),
    (
        "Help",
        &[
            ("F1", "Show/hide this shortcut list"),
            ("Esc", "Close this shortcut list"),
        ],
    ),
];

/// F1 in the window toggles the shortcut list (`widgets::shortcuts_window`).
fn shortcuts_help(ctx: &egui::Context, clip_id: u64) {
    let open_id = egui::Id::new(("schrittmacher_shortcuts_open", clip_id));
    let mut open: bool = ctx.data(|d| d.get_temp(open_id)).unwrap_or(false);
    if !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::F1)) {
        open = !open;
    }
    super::shortcuts_window(
        ctx,
        "schrittmacher",
        "Schrittmacher Shortcuts",
        &mut open,
        SHORTCUTS,
    );
    ctx.data_mut(|d| d.insert_temp(open_id, open));
}

// --------------------------------------------------------------------- the rows

fn draw_row(
    ui: &mut egui::Ui,
    ed: &mut Editor,
    i: usize,
    metrics: &Metrics,
    ctx: &GeneratorPanelCtx<'_>,
    marker: Option<u8>,
) {
    let row = ed.working.rows[i].clone();
    let gate = ed.working.mode == Mode::Gate;
    let clip_id = ed.clip_id;
    let salt = (clip_id, i);
    ui.horizontal(|ui| {
        let note_size = egui::vec2(metrics.note, TOGGLE_SIZE.y);
        #[cfg(test)]
        test_geometry::note(
            ui.ctx(),
            format!("note{i}"),
            egui::Rect::from_min_size(ui.cursor().min, note_size),
        );
        let picked = note_selector_edit(
            ui,
            egui::Id::new(("schrittmacher_note", clip_id, i)),
            row.note,
            NOTE_RANGE,
            note_size,
            ctx.note_key,
        );
        if let Some((note, edge)) = picked {
            ed.change_row(i, edge, |r| r.note = note);
        }

        let mut rate = row.rate;
        crate::ui::widgets::dropdown(
            ui,
            ("schrittmacher_rate", salt),
            crate::ui::widgets::DropdownOpts::new(rate.label()).width(metrics.rate),
            |ui| {
                for candidate in Rate::ALL {
                    ui.selectable_value(&mut rate, candidate, candidate.label());
                }
            },
        )
        .response
        .on_hover_text("One step's duration");
        if rate != row.rate {
            ed.change_row(i, GestureEdge::Instant, |r| r.rate = rate);
        }

        let knob = |what: &'static str, min, max, default, suffix, hover| IntKnob {
            id: egui::Id::new(("schrittmacher_knob", what, salt)),
            min,
            max,
            default,
            suffix,
            signed: suffix == "%",
            hover,
            accent: ctx.accent,
            size: KnobSize::M,
            value_in_centre: false,
        };
        let len = knob(
            "len",
            1,
            STEPS as i32,
            STEPS as i32,
            "",
            "Steps in the row's loop. Rows of different lengths drift against each other.",
        );
        if let Some((value, edge)) =
            labelled_knob(ui, &len, "Len", &metrics.len, i32::from(row.length))
        {
            ed.change_row(i, edge, |r| r.length = value as u8);
        }
        let vel = knob("vel", 1, 127, 100, "", VELOCITY_HELP);
        if let Some((value, edge)) =
            labelled_knob(ui, &vel, "Vel", &metrics.vel, i32::from(row.velocity))
        {
            ed.change_row(i, edge, |r| r.velocity = value as u8);
        }
        let off = knob("off", -100, 100, 0, "%", OFFSET_HELP);
        if let Some((value, edge)) =
            labelled_knob(ui, &off, "Off", &metrics.offset, i32::from(row.offset_pct))
        {
            ed.change_row(i, edge, |r| r.offset_pct = value as i8);
        }

        let (rect, _) =
            ui.allocate_exact_size(step_row_size(STEPS, STEP_GROUP), egui::Sense::hover());
        #[cfg(test)]
        test_geometry::note(ui.ctx(), format!("bank{i}"), rect);
        let (mut steps, mut pitch, mut pan) = (row.steps, row.pitch, row.pan);
        let style = StepRowStyle::new(ui, ctx.accent);
        let bank = step_row(
            ui,
            rect,
            &mut steps,
            Some(StepLanes {
                pitch: &mut pitch,
                pan: &mut pan,
            }),
            usize::from(row.length),
            STEP_GROUP,
            row.velocity,
            gate,
            marker.map(usize::from),
            &style,
        );
        if bank.changed {
            ed.change_row(i, bank.gesture, |r| {
                (r.steps, r.pitch, r.pan) = (steps, pitch, pan);
            });
        }
        if let Some(step) = bank.audition.filter(|_| !ctx.transport_playing) {
            audition(ui.ctx(), ctx, clip_id, &ed.working.rows[i], step);
        }
        let mut action = None;

        let wrench = crate::ui::widgets::menu_button_until_closed(ui, icons::ROW_MENU, |ui| {
            step_tools_menu(ui, steps_clipboard(ui.ctx()).is_some())
        });
        wrench.response.on_hover_text("Row functions");
        action = action.or(wrench.inner.flatten());

        if let Some(action) = action {
            apply_row_action(ui.ctx(), ed, i, action);
        }
    });
}

/// Sounds `step` of `row` as the generator would render it: the row's note moved by the
/// step's pitch, its velocity and pan, for one step of the row's rate.
fn audition(
    egui_ctx: &egui::Context,
    ctx: &GeneratorPanelCtx<'_>,
    salt: u64,
    row: &schrittmacher::Row,
    step: usize,
) {
    let velocity = steps::played_velocity(row.steps[step], row.velocity);
    if velocity == 0 {
        return;
    }
    let hit = StepHit {
        note: row.note_of(step),
        velocity,
        // The note already carries the pitch.
        tuning: 0,
        pan: row.pan[step],
        beats: f64::from(row.rate.ticks(ctx.meter))
            / f64::from(crate::midi_generator::TICKS_PER_BEAT),
    };
    audition_step(egui_ctx, ctx.audition_tracks, salt, &hit, ctx.tempo_bpm);
}

fn apply_row_action(ctx: &egui::Context, ed: &mut Editor, i: usize, action: StepTool) {
    let length = usize::from(ed.working.rows[i].length);
    match action {
        StepTool::Fill(every) => ed.change_row(i, GestureEdge::Instant, |r| {
            steps::fill(&mut r.lanes(), length, every)
        }),
        StepTool::Nudge(dir) => ed.change_row(i, GestureEdge::Instant, |r| {
            steps::nudge(&mut r.lanes(), length, dir)
        }),
        StepTool::Randomize => {
            let mut rng = next_rng(ctx, ed.clip_id);
            ed.change_row(i, GestureEdge::Instant, |r| {
                steps::randomize(&mut r.lanes(), length, &mut rng)
            });
        }
        StepTool::Clear => ed.change_row(i, GestureEdge::Instant, |r| steps::clear(&mut r.lanes())),
        StepTool::Copy => {
            let r = &ed.working.rows[i];
            let copied = CopiedSteps {
                steps: r.steps,
                pitch: r.pitch,
                pan: r.pan,
            };
            ctx.data_mut(|d| d.insert_temp(clipboard_id(), copied));
        }
        StepTool::Paste => {
            if let Some(c) = steps_clipboard(ctx) {
                ed.change_row(i, GestureEdge::Instant, |r| {
                    (r.steps, r.pitch, r.pan) = (c.steps, c.pitch, c.pan);
                });
            }
        }
    }
}

fn clipboard_id() -> egui::Id {
    egui::Id::new("schrittmacher_steps_clipboard")
}

/// A copied row's steps with their pitch and pan.
#[derive(Clone, Copy, PartialEq, Debug)]
struct CopiedSteps {
    steps: [u8; STEPS],
    pitch: [i8; STEPS],
    pan: [i8; STEPS],
}

/// The copied steps, shared by every Schrittmacher window of the app.
fn steps_clipboard(ctx: &egui::Context) -> Option<CopiedSteps> {
    ctx.data(|d| d.get_temp(clipboard_id()))
}

/// A fresh generator for each Randomize, seeded from the clip and a per-clip counter
/// that the window keeps, so two clicks differ and a test can pin the first.
fn next_rng(ctx: &egui::Context, clip_id: u64) -> xorshift::XorShift64Star {
    let counter_id = egui::Id::new(("schrittmacher_randomize_count", clip_id));
    let count: u64 = ctx.data(|d| d.get_temp(counter_id)).unwrap_or(0);
    ctx.data_mut(|d| d.insert_temp(counter_id, count + 1));
    rng_for(clip_id, count)
}

/// The generator for the `count`-th Randomize of a clip: the seed mixes the counter with
/// an odd constant (xorshift's first outputs from neighbouring small seeds are alike),
/// and a few outputs are dropped.
pub(super) fn rng_for(clip_id: u64, count: u64) -> xorshift::XorShift64Star {
    let mut rng = xorshift::XorShift64Star::new(
        clip_id ^ count.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15),
    );
    for _ in 0..4 {
        rng.next_u64();
    }
    rng
}

// -------------------------------------------------------------------- the knobs

/// An integer knob with a label and the number after it, at the metrics' fixed widths:
/// "Len" knob "16".
fn labelled_knob(
    ui: &mut egui::Ui,
    knob: &IntKnob,
    label: &str,
    column: &KnobColumn,
    value: i32,
) -> Option<(i32, GestureEdge)> {
    ui.add_sized(
        [column.label, TOGGLE_SIZE.y],
        egui::Label::new(label).wrap_mode(egui::TextWrapMode::Extend),
    );
    let (edit, _rect) = knob.show(ui, value);
    #[cfg(test)]
    test_geometry::note(ui.ctx(), format!("{:?}", knob.id), _rect);
    let text = knob.text(edit.map_or(value, |(v, _)| v));
    ui.allocate_ui_with_layout(
        egui::vec2(column.value, TOGGLE_SIZE.y),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.add(
                egui::Label::new(egui::RichText::new(text).weak())
                    .wrap_mode(egui::TextWrapMode::Extend),
            );
        },
    );
    edit
}

// ------------------------------------------------------------- the step marker

/// The step each row is on at `content_beat` (the clip's own beat, folded into its
/// cycle), `None` for a silent row or no running transport.
pub(super) fn playing_steps(
    s: &Schrittmacher,
    content_beat: Option<f32>,
    cycle_beats: f32,
    meter: crate::time_signature::TimeSignature,
) -> [Option<u8>; ROWS] {
    let mut out = [None; ROWS];
    let Some(beat) = content_beat.filter(|b| b.is_finite()) else {
        return out;
    };
    let beat = if cycle_beats > 0.0 {
        beat.rem_euclid(cycle_beats)
    } else {
        beat.max(0.0)
    };
    let ticks = (f64::from(beat) * f64::from(crate::midi_generator::TICKS_PER_BEAT)).floor() as i64;
    for (i, row) in s.rows.iter().enumerate().take(ROWS) {
        let step_ticks = i64::from(row.rate.ticks(meter));
        let length = i64::from(row.length.clamp(1, STEPS as u8));
        let offset = i64::from(row.offset_pct) * step_ticks / 100;
        // Step n lands at n * step + offset, so the step in progress is the one whose
        // landing was last.
        let within = (ticks - offset).rem_euclid(length * step_ticks);
        out[i] = Some((within / step_ticks) as u8);
    }
    out
}

// ------------------------------------------------------------------ the presets

/// The preset bar's host for a generator: its state is the generator's JSON (the project
/// file's own mapping), and a load is queued as an edit instead of changing anything,
/// because the bar runs while the clip is borrowed.
pub(super) struct GeneratorPresetHost {
    kind: GeneratorKind,
    current: Generator,
    loaded: RefCell<Vec<Generator>>,
    bar_before: RefCell<Option<BarSnapshot>>,
    report: RefCell<Option<String>>,
}

impl GeneratorPresetHost {
    pub(super) fn new(kind: GeneratorKind, current: &Schrittmacher) -> Self {
        Self {
            kind,
            current: Generator::Schrittmacher(current.clone()),
            loaded: RefCell::new(Vec::new()),
            bar_before: RefCell::new(None),
            report: RefCell::new(None),
        }
    }

    pub(super) fn take_loaded(&self) -> Vec<Generator> {
        std::mem::take(&mut *self.loaded.borrow_mut())
    }

    /// The preset bar's state the last load or Init replaced.
    pub(super) fn take_bar_before(&self) -> Option<BarSnapshot> {
        self.bar_before.borrow_mut().take()
    }

    pub(super) fn take_report(&self) -> Option<String> {
        self.report.borrow_mut().take()
    }
}

/// A generator as the bytes a preset stores.
pub(crate) fn generator_state_bytes(generator: &Generator) -> Vec<u8> {
    serde_json::to_vec(&project::generator_to_data(generator)).unwrap_or_default()
}

impl StateAccess for GeneratorPresetHost {
    fn save_state(&self) -> Option<Vec<u8>> {
        Some(generator_state_bytes(&self.current))
    }

    fn load_state(&self, bytes: &[u8]) -> bool {
        let Ok(data) = serde_json::from_slice::<project::GeneratorData>(bytes) else {
            return false;
        };
        let mut warnings = LoadWarnings::default();
        let generator = project::generator_from_data(data, &mut warnings);
        if generator.kind() != self.kind {
            return false;
        }
        if let Some(message) = warnings.into_status_message("Preset") {
            *self.report.borrow_mut() = Some(message);
        }
        self.loaded.borrow_mut().push(generator);
        true
    }
}

impl PresetHost for GeneratorPresetHost {
    fn init_state(&self) -> Option<Vec<u8>> {
        Some(generator_state_bytes(&self.kind.init()))
    }

    /// The undo is the clip's generator history: the load becomes an edit that pushes the
    /// state it replaces.
    fn state_replaced(&self, _before: Vec<u8>) {}

    fn bar_replaced(&self, before: BarSnapshot) {
        self.bar_before.borrow_mut().get_or_insert(before);
    }

    fn report(&self, message: String) {
        *self.report.borrow_mut() = Some(message);
    }

    fn missing_files(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Where the tests find the widgets they drive.
#[cfg(test)]
pub(super) mod test_geometry {
    use eframe::egui;

    type Found = Vec<(String, egui::Rect)>;

    fn id() -> egui::Id {
        egui::Id::new("schrittmacher_test_geometry")
    }

    pub(super) fn clear(ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_temp::<Found>(id(), Vec::new()));
    }

    pub(super) fn note(ctx: &egui::Context, what: String, rect: egui::Rect) {
        ctx.data_mut(|d| d.get_temp_mut_or_default::<Found>(id()).push((what, rect)));
    }

    pub(crate) fn find(ctx: &egui::Context, what: &str) -> Option<egui::Rect> {
        ctx.data(|d| d.get_temp::<Found>(id()))
            .and_then(|all| all.into_iter().find(|(name, _)| name == what))
            .map(|(_, rect)| rect)
    }
}

#[cfg(test)]
mod tests;
