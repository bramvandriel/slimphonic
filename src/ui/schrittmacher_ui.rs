//! The Schrittmacher's editor: a preset bar, the global controls, and eight rows (mute/solo,
//! the note, the rate, three knobs, the step bank and a function menu). The panel reads the
//! clip and returns `GeneratorEdit`s (`generator_ui`); every control's change becomes one
//! edit that carries the whole generator, so two changes in one frame compose.

use std::cell::RefCell;

use eframe::egui;

use super::generator_ui::{GeneratorPanelCtx, PanelOutput};
use super::icons;
use super::preset_ui::{preset_bar, PresetHost, PresetTarget};
use super::widgets::{
    checkbox_ui, claim_wheel, daw_toggle_button, knob_ui, pill_button_look, pill_width_for,
    step_bank, step_bank_size, text_width, titled_pane, undo_redo_request, KnobFormat, KnobSize,
    PillLook,
};
use crate::load_safety::LoadWarnings;
use crate::midi_clip::{note_name, parse_note_name, MidiClip};
use crate::midi_generator::schrittmacher::{
    self, Mode, Nudge, Rate, Schrittmacher, Step, ROWS, STEPS,
};
use crate::midi_generator::{Generator, GeneratorEdit, GeneratorKind, GestureEdge, Phase};
use crate::param_undo::StateAccess;
use crate::project;
use crate::theme;

const GAP: f32 = 6.0;
const TOGGLE_SIZE: egui::Vec2 = egui::vec2(22.0, 20.0);
/// The accent knob's range (an accented step adds this much velocity).
const ACCENT_MAX: i32 = 64;
const OFFSET_HELP: &str = "Timing offset: shifts every step of the row by a share of one step. \
A negative offset on step 1 lands at the end of the row's cycle.";

/// One frame of the editor.
pub(super) fn draw_panel(
    ui: &mut egui::Ui,
    clip: &MidiClip,
    s: &Schrittmacher,
    ctx: &GeneratorPanelCtx,
) -> PanelOutput {
    let mut out = PanelOutput::default();
    let mut editor = Editor::new(clip.id, s);
    #[cfg(test)]
    test_geometry::clear(ui.ctx());
    let drawn = ui.scope(|ui| {
        *ui.visuals_mut() = theme::plugin_visuals(ctx.accent);
        ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
        let metrics = Metrics::new(ui);
        out.history_step = top_bars(ui, clip, &mut editor, ctx, &mut out.status);
        let markers = playing_steps(
            &editor.working,
            ctx.marker_beat(),
            clip.loop_end,
            ctx.beats_per_bar,
        );
        titled_pane(ui, "Rows", 0.0, None, |ui| {
            for (i, marker) in markers.into_iter().enumerate() {
                draw_row(ui, &mut editor, i, &metrics, ctx, marker);
            }
        });
    });
    // The scope's own rect: a `CentralPanel`'s `ui.min_rect()` is its whole space.
    out.size = drawn.response.rect.size();
    out.edits = editor.edits;
    out
}

/// The generator being edited this frame and the edits made to it so far.
struct Editor {
    clip_id: u64,
    working: Schrittmacher,
    edits: Vec<GeneratorEdit>,
}

impl Editor {
    fn new(clip_id: u64, s: &Schrittmacher) -> Self {
        Self {
            clip_id,
            working: s.clone(),
            edits: Vec::new(),
        }
    }

    /// Applies `change` to the working copy; a change that alters nothing makes no edit.
    fn change(&mut self, gesture: GestureEdge, change: impl FnOnce(&mut Schrittmacher)) {
        let before = self.working.clone();
        change(&mut self.working);
        if self.working != before {
            self.edits.push(GeneratorEdit {
                clip_id: self.clip_id,
                generator: Generator::Schrittmacher(self.working.clone()),
                gesture,
            });
        }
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
            note: widest(&["C#-1", "G#9", "D#-1", "A#-1"]).ceil() + 2.0 * padding.min(8.0) + 6.0,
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

/// Three bars: undo and the presets; Mode, Accent, the cycle and the phase; the
/// all-rows actions and the channels switch. The preset bar is alone on its line because
/// it grows by a loaded preset's name, and nothing after it may be pushed out of the window.
fn top_bars(
    ui: &mut egui::Ui,
    clip: &MidiClip,
    ed: &mut Editor,
    ctx: &GeneratorPanelCtx,
    status: &mut Option<String>,
) -> Option<crate::edit_history::UndoStep> {
    let mut step = None;
    let host = GeneratorPresetHost::new(GeneratorKind::Schrittmacher, &ed.working);
    let bar = ui.horizontal(|ui| {
        let keys = !ui.ctx().wants_keyboard_input();
        step = undo_redo_request(
            ui,
            clip.generator_history.can_undo(),
            clip.generator_history.can_redo(),
            keys,
        );
        let target = PresetTarget {
            plugin_id: GeneratorKind::Schrittmacher.preset_id(),
            controls: &[],
            host: Some(&host),
        };
        preset_bar(ui, &target, clip.id as usize);
    });
    #[cfg(test)]
    test_geometry::note(ui.ctx(), "bar1".to_string(), bar.response.rect);
    let _ = bar;
    // A preset load queued by the bar becomes one edit, before the controls below read the
    // generator.
    for generator in host.take_loaded() {
        let Generator::Schrittmacher(loaded) = generator;
        ed.change(GestureEdge::Instant, |w| *w = loaded);
    }
    *status = host.take_report();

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
            if pill_button_look(
                ui,
                label,
                ed.working.mode == mode,
                pulse_width,
                PillLook::Accent,
            )
            .on_hover_text(hover)
            .clicked()
            {
                ed.change(GestureEdge::Instant, |w| w.mode = mode);
            }
        }
        ui.separator();

        ui.label("Accent");
        let boost = i32::from(ed.working.accent_boost).min(ACCENT_MAX);
        let knob = IntKnob {
            id: egui::Id::new(("schrittmacher_accent", clip.id)),
            min: 0,
            max: ACCENT_MAX,
            default: 27,
            suffix: "",
            signed: false,
            hover: "How much louder an accented step is (added to the row's velocity)",
            accent: ctx.accent,
        };
        if let Some((value, edge)) = knob.show(ui, boost) {
            ed.change(edge, |w| w.accent_boost = value as u8);
        }
        ui.separator();
        ui.label(cycle_label(clip.loop_end, ctx.beats_per_bar));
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
            if pill_button_look(
                ui,
                label,
                ed.working.phase == phase,
                phase_width,
                PillLook::Accent,
            )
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

    let bar = ui.horizontal(|ui| {
        let width = pill_width_for(ui, &["Clear all", "Invert all", "Randomize all"]);
        let button = |ui: &mut egui::Ui, text: &str, hover: &str| {
            ui.add_sized([width, TOGGLE_SIZE.y], egui::Button::new(text))
                .on_hover_text(hover)
                .clicked()
        };
        if button(ui, "Clear all", "Empty every row") {
            ed.change(GestureEdge::Instant, |w| w.clear_all());
        }
        if button(ui, "Invert all", "Swap lit and unlit steps in every row") {
            ed.change(GestureEdge::Instant, |w| w.invert_all());
        }
        if button(ui, "Randomize all", "A new random pattern in every row") {
            let mut rng = next_rng(ui.ctx(), ed.clip_id);
            ed.change(GestureEdge::Instant, |w| w.randomize_all(&mut rng));
        }
        ui.separator();
        let mut channels = ed.working.use_midi_channels;
        if checkbox_ui(ui, &mut channels, "MIDI channels")
            .on_hover_text(
                "Row n on channel n. Stored with the clip, but not used yet: notes carry no channel.",
            )
            .changed()
        {
            ed.change(GestureEdge::Instant, |w| w.use_midi_channels = channels);
        }
    });
    #[cfg(test)]
    test_geometry::note(ui.ctx(), "bar3".to_string(), bar.response.rect);
    let _ = bar;
    step
}

/// "cycle: 1 bar", "cycle: 7 bars", "cycle: 3 beats", "cycle: 7.5 beats".
pub(super) fn cycle_label(cycle_beats: f32, beats_per_bar: u32) -> String {
    let per_bar = beats_per_bar.max(1) as f32;
    let bars = cycle_beats / per_bar;
    if bars >= 1.0 && (bars - bars.round()).abs() < 1e-3 {
        let n = bars.round() as u32;
        return if n == 1 {
            "cycle: 1 bar".to_string()
        } else {
            format!("cycle: {n} bars")
        };
    }
    let beats = (cycle_beats * 100.0).round() / 100.0;
    if (beats - 1.0).abs() < 1e-3 {
        "cycle: 1 beat".to_string()
    } else {
        format!("cycle: {beats} beats")
    }
}

// --------------------------------------------------------------------- the rows

fn draw_row(
    ui: &mut egui::Ui,
    ed: &mut Editor,
    i: usize,
    metrics: &Metrics,
    ctx: &GeneratorPanelCtx,
    marker: Option<u8>,
) {
    let row = ed.working.rows[i].clone();
    let audible = ed.working.row_is_audible(i);
    let gate = ed.working.mode == Mode::Gate;
    let clip_id = ed.clip_id;
    let salt = (clip_id, i);
    ui.horizontal(|ui| {
        ui.scope(|ui| {
            // Zero padding so the stacked pair keeps `TOGGLE_SIZE`, as the Tracks pane's does.
            ui.spacing_mut().button_padding = egui::Vec2::ZERO;
            ui.spacing_mut().interact_size = egui::Vec2::ZERO;
            ui.spacing_mut().item_spacing.x = 2.0;
            if daw_toggle_button(
                ui,
                TOGGLE_SIZE,
                row.mute,
                "M",
                None,
                theme::palette().mute_active,
            )
            .on_hover_text("Mute")
            .clicked()
            {
                ed.change_row(i, GestureEdge::Instant, |r| r.mute = !row.mute);
            }
            if daw_toggle_button(
                ui,
                TOGGLE_SIZE,
                row.solo,
                "S",
                None,
                theme::palette().active_note,
            )
            .on_hover_text("Solo")
            .clicked()
            {
                ed.change_row(i, GestureEdge::Instant, |r| r.solo = !row.solo);
            }
        });

        match note_field(ui, clip_id, i, row.note, metrics.note) {
            Some(NoteChange::Set(note)) => {
                ed.change_row(i, GestureEdge::Instant, |r| r.note = note)
            }
            None => {}
        }

        let mut rate = row.rate;
        egui::ComboBox::from_id_salt(("schrittmacher_rate", salt))
            .width(metrics.rate)
            .selected_text(rate.label())
            .show_ui(ui, |ui| {
                for candidate in Rate::ALL {
                    ui.selectable_value(&mut rate, candidate, candidate.label());
                }
            })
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
        };
        if let Some((value, edge)) = knob(
            "len",
            1,
            STEPS as i32,
            STEPS as i32,
            "",
            "Steps in the row's loop. Rows of different lengths drift against each other.",
        )
        .labelled(ui, "Len", &metrics.len, i32::from(row.length))
        {
            ed.change_row(i, edge, |r| r.length = value as u8);
        }
        if let Some((value, edge)) = knob("vel", 1, 127, 100, "", "Velocity of a normal step")
            .labelled(ui, "Vel", &metrics.vel, i32::from(row.velocity))
        {
            ed.change_row(i, edge, |r| r.velocity = value as u8);
        }
        if let Some((value, edge)) = knob("off", -100, 100, 0, "%", OFFSET_HELP).labelled(
            ui,
            "Off",
            &metrics.offset,
            i32::from(row.offset_pct),
        ) {
            ed.change_row(i, edge, |r| r.offset_pct = value as i8);
        }

        let (rect, _) = ui.allocate_exact_size(step_bank_size(), egui::Sense::hover());
        #[cfg(test)]
        test_geometry::note(ui.ctx(), format!("bank{i}"), rect);
        let mut steps = row.steps;
        let bank_accent = if audible {
            ctx.accent
        } else {
            ctx.accent.gamma_multiply(0.4)
        };
        let bank = step_bank(ui, rect, &mut steps, row.length, gate, marker, bank_accent);
        if bank.changed {
            ed.change_row(i, bank.gesture, |r| r.steps = steps);
        }
        let menu_id = egui::Id::new(("schrittmacher_bank_menu", salt));
        if bank.right_clicked {
            if let Some(pos) = ui.input(|input| input.pointer.interact_pos()) {
                ui.memory_mut(|m| m.data.insert_temp(menu_id, pos));
            }
        }
        let mut action = bank_context_menu(ui, menu_id, bank.right_clicked);

        let wrench = ui.menu_button(icons::ROW_MENU, row_menu);
        wrench.response.on_hover_text("Row functions");
        action = action.or(wrench.inner.flatten());

        if let Some(action) = action {
            apply_row_action(ui.ctx(), ed, i, action);
        }
    });
}

/// A function in a row's menu.
#[derive(Clone, Copy, PartialEq, Debug)]
enum RowAction {
    Nudge(Nudge),
    Invert,
    Randomize,
    Copy,
    Paste,
    Clear,
}

fn row_menu(ui: &mut egui::Ui) -> Option<RowAction> {
    let mut picked = None;
    let can_paste = steps_clipboard(ui.ctx()).is_some();
    let mut entry = |ui: &mut egui::Ui, text: &str, action: RowAction, enabled: bool| {
        if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
            picked = Some(action);
            ui.close_menu();
        }
    };
    entry(ui, "Nudge left", RowAction::Nudge(Nudge::Left), true);
    entry(ui, "Nudge right", RowAction::Nudge(Nudge::Right), true);
    entry(ui, "Invert", RowAction::Invert, true);
    entry(ui, "Randomize", RowAction::Randomize, true);
    ui.separator();
    entry(ui, "Copy steps", RowAction::Copy, true);
    entry(ui, "Paste steps", RowAction::Paste, can_paste);
    entry(ui, "Clear steps", RowAction::Clear, true);
    picked
}

/// The bank's right-click menu: Copy, Paste and Clear steps, at the pointer.
fn bank_context_menu(ui: &mut egui::Ui, id: egui::Id, opened_now: bool) -> Option<RowAction> {
    let pos: egui::Pos2 = ui.memory(|m| m.data.get_temp(id))?;
    let mut picked = None;
    let can_paste = steps_clipboard(ui.ctx()).is_some();
    let area = egui::Area::new(id.with("area"))
        .fixed_pos(pos)
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                for (text, action, enabled) in [
                    ("Copy steps", RowAction::Copy, true),
                    ("Paste steps", RowAction::Paste, can_paste),
                    ("Clear steps", RowAction::Clear, true),
                ] {
                    if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
                        picked = Some(action);
                    }
                }
            });
        });
    let dismissed = !opened_now
        && (area.response.clicked_elsewhere() || ui.input(|i| i.key_pressed(egui::Key::Escape)));
    if picked.is_some() || dismissed {
        ui.memory_mut(|m| m.data.remove::<egui::Pos2>(id));
    }
    picked
}

fn apply_row_action(ctx: &egui::Context, ed: &mut Editor, i: usize, action: RowAction) {
    let length = ed.working.rows[i].length;
    match action {
        RowAction::Nudge(dir) => ed.change_row(i, GestureEdge::Instant, |r| {
            schrittmacher::nudge(&mut r.steps, length, dir)
        }),
        RowAction::Invert => ed.change_row(i, GestureEdge::Instant, |r| {
            schrittmacher::invert(&mut r.steps, length)
        }),
        RowAction::Randomize => {
            let mut rng = next_rng(ctx, ed.clip_id);
            ed.change_row(i, GestureEdge::Instant, |r| {
                schrittmacher::randomize(&mut r.steps, length, &mut rng)
            });
        }
        RowAction::Clear => ed.change_row(i, GestureEdge::Instant, |r| {
            schrittmacher::clear(&mut r.steps)
        }),
        RowAction::Copy => {
            let steps = ed.working.rows[i].steps;
            ctx.data_mut(|d| d.insert_temp(clipboard_id(), steps));
        }
        RowAction::Paste => {
            if let Some(steps) = steps_clipboard(ctx) {
                ed.change_row(i, GestureEdge::Instant, |r| r.steps = steps);
            }
        }
    }
}

fn clipboard_id() -> egui::Id {
    egui::Id::new("schrittmacher_steps_clipboard")
}

/// The copied steps, shared by every Schrittmacher window of the app.
fn steps_clipboard(ctx: &egui::Context) -> Option<[Step; STEPS]> {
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

// ------------------------------------------------------------ the note field

enum NoteChange {
    Set(u8),
}

/// The note-name text edit: commits on Enter or focus loss, scrolls by semitone.
fn note_field(
    ui: &mut egui::Ui,
    clip_id: u64,
    row: usize,
    note: u8,
    width: f32,
) -> Option<NoteChange> {
    let id = note_field_id(clip_id, row);
    let buffer_id = id.with("text");
    let focused = ui.memory(|m| m.has_focus(id));
    let mut text: String = if focused {
        ui.memory(|m| m.data.get_temp(buffer_id))
            .unwrap_or_else(|| note_name(note))
    } else {
        note_name(note)
    };
    let response = ui
        .add_sized(
            [width, TOGGLE_SIZE.y],
            egui::TextEdit::singleline(&mut text)
                .id(id)
                .char_limit(5)
                .horizontal_align(egui::Align::Center),
        )
        .on_hover_text("The note this row plays: type a name such as D#3, or scroll");
    #[cfg(test)]
    test_geometry::note(ui.ctx(), format!("note{row}"), response.rect);
    ui.memory_mut(|m| m.data.insert_temp(buffer_id, text.clone()));
    if response.lost_focus() && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        return commit_note_text(&text, note).map(NoteChange::Set);
    }
    if response.hovered() && !response.has_focus() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            claim_wheel(ui);
            let stepped = (i32::from(note) + scroll.signum() as i32).clamp(0, 127) as u8;
            if stepped != note {
                return Some(NoteChange::Set(stepped));
            }
        }
    }
    None
}

fn note_field_id(clip_id: u64, row: usize) -> egui::Id {
    egui::Id::new(("schrittmacher_note", clip_id, row))
}

/// The note typed in the field, if it names a different one; junk and an unchanged name
/// make no edit.
pub(super) fn commit_note_text(text: &str, current: u8) -> Option<u8> {
    parse_note_name(text).filter(|&n| n != current)
}

// -------------------------------------------------------------------- the knobs

/// An integer knob with a label and the number after it. The knob keeps its own
/// continuous position (StyleGuide section 4): a drag of a few pixels moves a 1..16 knob
/// far less than one step, so rounding the model's value back into it every frame would
/// leave it stuck.
struct IntKnob {
    id: egui::Id,
    min: i32,
    max: i32,
    default: i32,
    suffix: &'static str,
    /// Shown with a plus sign when positive (a timing offset).
    signed: bool,
    hover: &'static str,
    accent: egui::Color32,
}

impl IntKnob {
    /// "Len" knob "16", at the metrics' fixed widths.
    fn labelled(
        &self,
        ui: &mut egui::Ui,
        label: &str,
        column: &KnobColumn,
        value: i32,
    ) -> Option<(i32, GestureEdge)> {
        ui.add_sized(
            [column.label, TOGGLE_SIZE.y],
            egui::Label::new(label).wrap_mode(egui::TextWrapMode::Extend),
        );
        let edit = self.show(ui, value);
        let shown = edit.map_or(value, |(v, _)| v);
        let text = if self.signed && shown > 0 {
            format!("+{shown}{}", self.suffix)
        } else {
            format!("{shown}{}", self.suffix)
        };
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

    /// The knob alone: a new value and how it was reached, if it changed.
    fn show(&self, ui: &mut egui::Ui, value: i32) -> Option<(i32, GestureEdge)> {
        let raw_id = self.id.with("raw");
        let open_id = self.id.with("open");
        let mut raw = ui
            .memory(|m| m.data.get_temp::<f32>(raw_id))
            .filter(|r| r.round() as i32 == value)
            .unwrap_or(value as f32);
        let response = knob_ui(
            ui,
            self.id,
            &mut raw,
            self.min as f32,
            self.max as f32,
            KnobSize::M,
            self.default as f32,
            KnobFormat::Raw {
                decimals: 0,
                suffix: self.suffix,
            },
            Some(egui::Color32::BLACK),
            Some(self.accent),
        )
        .on_hover_text(self.hover);
        #[cfg(test)]
        test_geometry::note(ui.ctx(), format!("{:?}", self.id), response.rect);
        let new = (raw.round() as i32).clamp(self.min, self.max);
        let dragging = response.dragged();
        let was_open: bool = ui.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
        let edit = (new != value).then(|| {
            let edge = match (dragging, was_open) {
                (false, _) => GestureEdge::Instant,
                (true, false) => GestureEdge::Begin,
                (true, true) => GestureEdge::Continue,
            };
            (new, edge)
        });
        ui.memory_mut(|m| {
            m.data.insert_temp(raw_id, raw);
            m.data
                .insert_temp(open_id, dragging && (was_open || edit.is_some()));
        });
        edit
    }
}

// ------------------------------------------------------------- the step marker

/// The step each row is on at `content_beat` (the clip's own beat, folded into its
/// cycle), `None` for a silent row or no running transport.
pub(super) fn playing_steps(
    s: &Schrittmacher,
    content_beat: Option<f32>,
    cycle_beats: f32,
    beats_per_bar: u32,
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
        if !s.row_is_audible(i) {
            continue;
        }
        let step_ticks = i64::from(row.rate.ticks(beats_per_bar));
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
    report: RefCell<Option<String>>,
}

impl GeneratorPresetHost {
    pub(super) fn new(kind: GeneratorKind, current: &Schrittmacher) -> Self {
        Self {
            kind,
            current: Generator::Schrittmacher(current.clone()),
            loaded: RefCell::new(Vec::new()),
            report: RefCell::new(None),
        }
    }

    pub(super) fn take_loaded(&self) -> Vec<Generator> {
        std::mem::take(&mut *self.loaded.borrow_mut())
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
