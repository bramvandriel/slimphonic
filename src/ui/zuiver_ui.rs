//! The Zuiver pitch-correct editor panel. The Notes pane holds the Fixed / From
//! midi choice, a one-octave keyboard of twelve equal columns with a semitone row under it
//! carrying two triangles (the pitch heard and the pitch Zuiver holds it to), and the Glide,
//! Amount and Linger knobs. The keyboard shows what the choice selects: the Fixed set (and
//! edits it), or the notes played into the effect. Below, Mode and Character.
//!
//! The panel takes a read-only [`ZuiverView`] and returns [`ZuiverAction`]s for the note set;
//! the knobs and pills write their controls like every other panel's (one undo step per gesture
//! in the editor window's `EditScope`). The plugin's params are looked up by name.

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{
    invisible_probe, probe_controls_from, probe_effect_slot, PerScale, MEASURED_SIZE_SAFETY_MARGIN,
    PROBE_SALT,
};
use super::widgets::{
    control_choice_pill, dynamics_knob_sized, equal_column_piano, equal_column_scale_row,
    knob_column, label_knob_row_width, label_knob_row_with, ms_time_format, pan_knob_control_ui,
    pane_horizontal_margins, pill_width_for, titled_pane, titled_pane_inner_width,
    widget_state_scope_why, with_full_name, KnobFormat, KnobSize, WidgetState, PANEL_ROW_GAP,
    PERCENT_FORMAT,
};
use super::widgets::{text_width, KNOB_SPACING};
use crate::effects;
use crate::effects::find_control as find;
use crate::plugin_readouts::ZuiverReadout;

/// The keyboard: one octave from C4, so a key's pitch class is its note minus the first.
const FIRST_KEY: u8 = 60;
/// The piano: twelve equal columns of 14 px, 44 px tall.
const KEYBOARD_SIZE: egui::Vec2 = egui::vec2(168.0, 44.0);
/// The semitone row under the piano, with the two triangles inside it.
const SCALE_ROW_HEIGHT: f32 = 12.0;
const TRIANGLE_SIZE: egui::Vec2 = egui::vec2(8.0, 6.0);
/// The triangles' base stands this far over the row's bottom.
const TRIANGLE_LIFT: f32 = 3.0;
/// The knobs of the Notes pane and Voice; the label column is `KNOB_COLUMN` knobs wide.
const KNOB: KnobSize = KnobSize::L;
/// The rows of the Character pane.
const ROW_KNOB: KnobSize = KnobSize::S;
/// At least this many knobs wide (the column's floor), and room beside the widest label.
const KNOB_COLUMN: f32 = 2.0;
const KNOB_LABEL_ROOM: f32 = 10.0;
/// Between Voice and the rows beside it: one large knob.
const VOICE_ROWS_GAP: f32 = KnobSize::L.px();
/// The longest latency text, which the Mode pane's width is measured for.
const WIDEST_LATENCY_TEXT: &str = "latency 107 ms";

/// A latched chord is steady but a little under a held key.
const LATCHED_SHARE: f32 = 0.8;

/// Latency of each mode at 48 kHz, rounded, for the Mode hover (the slot reports only the mode
/// in effect).
const FAST_LATENCY_MS: u32 = 20;
const PRECISE_LATENCY_MS: u32 = 107;

const FIXED_LABEL: &str = "Fixed";
const FROM_MIDI_LABEL: &str = "From midi";
/// Linger's range and the value from which it reads Latch (the plugin's `LINGER_MAX_MS` and
/// `LATCH_FROM_MS`).
const LINGER_MAX_MS: f32 = 2000.0;
const LINGER_LATCH_FROM_MS: f32 = 1990.0;

const GLIDE_FORMAT: KnobFormat = ms_time_format(0, 0.0);
const VOICE_FORMAT: KnobFormat = KnobFormat::Raw {
    decimals: 1,
    suffix: " st",
};
/// Linger in milliseconds, "Latch" at the top; linear travel in the raw value.
const LINGER_FORMAT: KnobFormat = KnobFormat::Mapped {
    show: show_linger,
    number: show_number,
    from_number: identity,
};

fn show_linger(v: f32) -> String {
    if v >= LINGER_LATCH_FROM_MS {
        "Latch".to_string()
    } else {
        format!("{v:.0} ms")
    }
}

fn show_number(v: f32) -> String {
    format!("{v:.0}")
}

fn identity(v: f32) -> f32 {
    v
}

/// What the panel asks the app for on the note set; applied by [`apply_zuiver_action`], one
/// write (one undo step) each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ZuiverAction {
    /// Flips a pitch class (0 = C) in the set.
    Toggle(u8),
    /// Takes a pitch class out of the set.
    Remove(u8),
    /// The song key's notes replace the set.
    FromSong,
}

/// Everything the panel shows that is not a control's own value.
#[derive(Clone, Debug, Default)]
pub(crate) struct ZuiverView {
    /// The plugin's Notes set, bit 0 = C.
    pub notes: u16,
    /// The song key's notes, for the right-click on Fixed.
    pub song_notes: u16,
    pub readout: Option<ZuiverReadout>,
    /// The plugin's MIDI parameter.
    pub midi_on: bool,
    /// The slot's reported latency.
    pub latency_ms: Option<f32>,
}

impl ZuiverView {
    /// The readout's masks only count while MIDI is On: Off leaves them zero in the plugin, and
    /// whatever was published before the switch must not light a key.
    fn live(&self) -> Option<&ZuiverReadout> {
        self.readout.as_ref().filter(|_| self.midi_on)
    }

    /// A played note shows on the keyboard: held, latched or still lingering.
    fn plays_along(&self) -> bool {
        self.live()
            .is_some_and(|r| r.held != 0 || r.latched != 0 || r.lingering.iter().any(|&l| l > 0))
    }
}

/// The panel's view of `slot`: its controls, its readout and its reported latency.
pub(crate) fn zuiver_view(
    slot: &effects::EffectSlot,
    sample_rate: u32,
    song_notes: u16,
) -> ZuiverView {
    let value = |name: &str| find(&slot.controls, name).map(|c| c.value.get());
    let frames = slot.latency.load(std::sync::atomic::Ordering::Relaxed);
    ZuiverView {
        notes: value("Notes").map_or(0, |v| v.round() as u16 & ALL_NOTES),
        song_notes,
        readout: slot.readouts.zuiver(),
        midi_on: value("MIDI").is_some_and(|v| v >= 0.5),
        latency_ms: (sample_rate > 0).then(|| 1000.0 * frames as f32 / sample_rate as f32),
    }
}

const ALL_NOTES: u16 = 0x0FFF;

/// Writes `action` to the Notes control: one user edit, so one step of the window's undo.
pub(crate) fn apply_zuiver_action(
    controls: &[effects::EffectControl],
    action: ZuiverAction,
    view: &ZuiverView,
) {
    let Some(notes) = find(controls, "Notes") else {
        return;
    };
    let bit = |pc: u8| 1u16 << (pc % 12);
    let mask = match action {
        ZuiverAction::Toggle(pc) => view.notes ^ bit(pc),
        ZuiverAction::Remove(pc) => view.notes & !bit(pc),
        ZuiverAction::FromSong => view.song_notes,
    };
    crate::parameters::apply_user_edit(notes, f32::from(mask & ALL_NOTES));
}

/// Draws the panel in the editor window and applies what it asked for; returns its size.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    sample_rate: u32,
    song_notes: u16,
) -> egui::Vec2 {
    let view = zuiver_view(slot, sample_rate, song_notes);
    let salt = Arc::as_ptr(slot) as usize;
    let (size, actions) = draw_zuiver_panel(ui, &slot.controls, salt, &view);
    for action in actions {
        apply_zuiver_action(&slot.controls, action, &view);
    }
    // The readout moves while notes sound or a voice is heard; an idle panel asks for nothing.
    if view.readout.is_some_and(|r| r.voiced) || view.plays_along() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(50));
    }
    size
}

/// The panel over `view`: its size and the note-set actions asked for this frame.
pub(crate) fn draw_zuiver_panel(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    view: &ZuiverView,
) -> (egui::Vec2, Vec<ZuiverAction>) {
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    let mut actions = Vec::new();
    let rect = ui
        .vertical(|ui| {
            let (notes, ()) = titled_pane(ui, "Notes", 0.0, None, |ui| {
                actions = draw_notes_row(ui, c, salt, view);
            });
            pane_row(
                ui,
                c,
                salt,
                view,
                notes.width(),
                &[draw_mode_pane, draw_character_pane],
            );
        })
        .response
        .rect;
    (rect.size(), actions)
}

/// What a pane in the lower row is told: its height (the tallest's) and, for the last one, the
/// width that fills the row.
#[derive(Clone, Copy)]
struct PaneSlot {
    height: f32,
    width: Option<f32>,
}

type PaneFn =
    fn(&mut egui::Ui, &[effects::EffectControl], usize, &ZuiverView, PaneSlot) -> egui::Rect;

/// `panes` side by side, all as tall as the tallest (measured on fixture controls, never the
/// live ones), the last as wide as it takes to end where the Notes pane (`total` wide) ends.
fn pane_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    view: &ZuiverView,
    total: f32,
    panes: &[PaneFn],
) {
    let mut probe = invisible_probe(ui, ("zuiver_probe", panes.len()));
    probe.set_invisible();
    let fixture = probe_controls();
    let probe_salt = salt.wrapping_add(PROBE_SALT);
    let natural: Vec<egui::Rect> = panes
        .iter()
        .map(|pane| {
            let slot = PaneSlot {
                height: 0.0,
                width: None,
            };
            pane(&mut probe, &fixture, probe_salt, view, slot)
        })
        .collect();
    let height = natural.iter().map(|r| r.height()).fold(0.0, f32::max);
    let gap = ui.spacing().item_spacing.x;
    let mut used = 0.0;
    ui.horizontal(|ui| {
        for (i, pane) in panes.iter().enumerate() {
            let last = i + 1 == panes.len();
            let width = last.then(|| (total - used).max(natural[i].width()));
            let rect = pane(ui, c, salt, view, PaneSlot { height, width });
            used += rect.width() + gap;
        }
    });
}

/// Where `hz` sits on the semitone scale, in cells from C's centre: a pitch class sits on its
/// own integer, a voice 20 cents sharp of A on 9.2. Octaves fold, and the scale wraps between
/// B and the next C at the cells' border: the result is in `[-0.5, 11.5)`, so B plus 60 cents
/// lands just left of C's centre. `None` for a pitch that is no pitch.
fn semitone_position(hz: f32) -> Option<f32> {
    if !(hz.is_finite() && hz > 0.0) {
        return None;
    }
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    Some((midi + 0.5).rem_euclid(12.0) - 0.5)
}

fn draw_notes_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    view: &ZuiverView,
) -> Vec<ZuiverAction> {
    let mut actions = Vec::new();
    ui.horizontal_top(|ui| {
        actions.extend(draw_source_pills(ui, c));
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            actions.extend(draw_keyboard(ui, salt, view));
            draw_semitone_row(ui, view);
        });
        draw_notes_knobs(ui, c, salt, view);
    });
    actions
}

/// Fixed (the keyboard's notes) and From midi (played notes), the plugin's MIDI parameter. A
/// right-click on Fixed puts the song's key back into the set.
fn draw_source_pills(ui: &mut egui::Ui, c: &[effects::EffectControl]) -> Option<ZuiverAction> {
    let width = pill_width_for(ui, &[FIXED_LABEL, FROM_MIDI_LABEL]);
    let midi = find(c, "MIDI")?;
    let mut action = None;
    ui.vertical(|ui| {
        let fixed = control_choice_pill(ui, midi, 0, FIXED_LABEL, width).on_hover_text(
            "The keyboard's notes are the targets. Right-click: back to the song's key",
        );
        if fixed.secondary_clicked() {
            action = Some(ZuiverAction::FromSong);
        }
        control_choice_pill(ui, midi, 1, FROM_MIDI_LABEL, width).on_hover_text(
            "The notes played into this effect are the targets while they are held, and for \
             the Linger time after. With nothing played, nothing is corrected",
        );
    });
    action
}

/// The one-octave piano. With Fixed it shows the note set, lit, and edits it; with From midi it
/// shows only what the notes played into the effect select (a held key at full strength, a
/// lingering one fading by its share, a latched chord steady) and takes no clicks.
fn draw_keyboard(ui: &mut egui::Ui, salt: usize, view: &ZuiverView) -> Vec<ZuiverAction> {
    let target = ui.visuals().selection.bg_fill;
    let played = crate::theme::palette().midi_clip_fill;
    let tint = |note: u8| key_tint(view, note, target, played);
    let hint = if view.midi_on {
        "The keys lit are the notes played into this effect: held, lingering or latched. They \
         are the targets; the keyboard cannot be clicked. Choose Fixed to set the notes"
    } else {
        "Click a key to turn its note on or off, right-click to take it out. Lit keys are the \
         notes the voice is pulled to."
    };
    let out = equal_column_piano(
        ui,
        egui::Id::new((salt, "zuiver_keyboard")),
        KEYBOARD_SIZE.x,
        KEYBOARD_SIZE.y,
        FIRST_KEY,
        !view.midi_on,
        &tint,
        hint,
    );
    let pitch_class = |note: u8| (note - FIRST_KEY) % 12;
    let mut actions = Vec::new();
    if let Some(note) = out.clicked {
        actions.push(ZuiverAction::Toggle(pitch_class(note)));
    }
    if let Some(note) = out.right_clicked {
        actions.push(ZuiverAction::Remove(pitch_class(note)));
    }
    actions
}

/// What `note`'s key is blended toward, and by how much: with From midi the played notes only,
/// with Fixed the set only.
fn key_tint(
    view: &ZuiverView,
    note: u8,
    target: egui::Color32,
    played: egui::Color32,
) -> Option<(egui::Color32, f32)> {
    let pc = usize::from((note - FIRST_KEY) % 12);
    if view.midi_on {
        let r = view.live()?;
        if r.held >> pc & 1 != 0 {
            return Some((played, 1.0));
        }
        if r.latched >> pc & 1 != 0 {
            return Some((played, LATCHED_SHARE));
        }
        return (r.lingering[pc] > 0).then(|| (played, f32::from(r.lingering[pc]) / 255.0));
    }
    (view.notes >> pc & 1 != 0).then_some((target, 1.0))
}

/// Under the piano: the semitone row of twelve equal columns and, inside it, the two
/// triangles. The dim one is the pitch heard, the bright one the pitch the voice is held to
/// now; both are fed from the readout as it comes, with no easing.
fn draw_semitone_row(ui: &mut egui::Ui, view: &ZuiverView) {
    let row = equal_column_scale_row(ui, KEYBOARD_SIZE.x, SCALE_ROW_HEIGHT, FIRST_KEY);
    let painter = ui.painter_at(row);
    let column = row.width() / 12.0;
    let base = row.bottom() - TRIANGLE_LIFT;
    let triangle = |hz: f32, color: egui::Color32| {
        if let Some(at) = semitone_position(hz) {
            let x = row.left() + (at + 0.5) * column;
            let half = TRIANGLE_SIZE.x / 2.0;
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(x, base - TRIANGLE_SIZE.y),
                    egui::pos2(x + half, base),
                    egui::pos2(x - half, base),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
    };
    if let Some(r) = view.readout.filter(|r| r.voiced) {
        triangle(r.heard_hz, ui.visuals().weak_text_color());
        triangle(r.output_hz, ui.visuals().selection.bg_fill);
    }
    ui.interact(
        row,
        ui.id().with("zuiver_semitone_row"),
        egui::Sense::hover(),
    )
    .on_hover_text(
        "Twelve equal steps, one per note, all octaves folded. The grey triangle is the pitch \
         heard; the bright one is where Zuiver holds the voice now",
    );
}

/// One knob of the panel for the param `name`, labelled `label`, with its hover text. A
/// `bipolar` one is drawn from its centre, like Pan.
fn knob(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    (name, label): (&str, &str),
    format: KnobFormat,
    hover: &str,
    bipolar: bool,
) {
    // A column as wide as its label, so no label wraps onto a second line.
    let width = text_width(ui, label, egui::TextStyle::Body) + KNOB_LABEL_ROOM;
    let column = (width / KNOB.px()).max(KNOB_COLUMN);
    let response = if bipolar {
        find(c, name).map(|control| {
            let response = knob_column(ui, label, KNOB.px() * column, |ui| {
                pan_knob_control_ui(ui, egui::Id::new((salt, name)), control, KNOB, format)
            });
            with_full_name(response, label)
        })
    } else {
        dynamics_knob_sized(ui, c, salt, name, label, KNOB, format, column)
    };
    if let Some(response) = response {
        response.on_hover_text(hover);
    }
}

fn draw_notes_knobs(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    view: &ZuiverView,
) {
    knob(
        ui,
        c,
        salt,
        ("Glide", "Glide"),
        GLIDE_FORMAT,
        "Glide: the time the voice takes to reach the note, to cover 95% of the way: higher \
         is slower. 0 is the hard-tune sound, which is Fast mode's: Precise smears changes \
         shorter than about 21 ms and, from Glide 10 ms up, takes at least 83 ms for a semitone (at 0 \
         it has no limit)",
        false,
    );
    knob(
        ui,
        c,
        salt,
        ("Amount", "Amount"),
        PERCENT_FORMAT,
        "Amount: the share of the correction applied",
        false,
    );
    widget_state_scope_why(
        ui,
        WidgetState::active_if(view.midi_on),
        "Linger only acts on played notes: choose From midi",
        |ui| {
            knob(
                ui,
                c,
                salt,
                ("Linger", "Linger"),
                LINGER_FORMAT,
                "Linger: how long a released MIDI note stays a target, in milliseconds. At \
                 the top, Latch: the last chord stays until the next note",
                false,
            );
        },
    );
}

/// Mode: Fast and Precise side by side, the latency under them. The pane is as wide as the
/// longest latency text needs, so it keeps its width whatever it reads.
fn draw_mode_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    _salt: usize,
    view: &ZuiverView,
    slot: PaneSlot,
) -> egui::Rect {
    let width = pill_width_for(ui, &["Fast", "Precise"]).ceil();
    // A pane's content spaces its items by `KNOB_SPACING`.
    let pills = 2.0 * width + KNOB_SPACING;
    let content = pills.max(text_width(ui, WIDEST_LATENCY_TEXT, egui::TextStyle::Body));
    let outer = titled_pane_inner_width(ui, "Mode", content) + pane_horizontal_margins();
    titled_pane(ui, "Mode", slot.height, Some(outer), |ui| {
        if let Some(mode) = find(c, "Mode") {
            let hover = format!(
                "Fast: to sing through, about {FAST_LATENCY_MS} ms. Precise: for a recorded \
                 vocal, about {PRECISE_LATENCY_MS} ms; note changes take at least about 83 ms from Glide 10 ms up (none below). A change restarts the plugin."
            );
            ui.horizontal(|ui| {
                control_choice_pill(ui, mode, 0, "Fast", width).on_hover_text(&hover);
                control_choice_pill(ui, mode, 1, "Precise", width).on_hover_text(&hover);
            });
        }
        match view.latency_ms {
            Some(ms) => ui.weak(format!("latency {ms:.0} ms")),
            None => ui.weak("latency --"),
        };
    })
    .0
}

/// Character: Voice with its label above, a gap, and Humanize, Vibrato and Hold as rows with
/// their labels at the left.
fn draw_character_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    _view: &ZuiverView,
    slot: PaneSlot,
) -> egui::Rect {
    let rows: [(&str, &str); 3] = [
        (
            "Humanize",
            "Humanize: on a note held past 150 ms, Glide slows down, up to four times slower \
             at 100%",
        ),
        (
            "Vibrato",
            "Vibrato: how much of the sung vibrato is kept around the corrected centre. 0 %: the \
             pitch is pulled fully to the note; raise it to keep your vibrato",
        ),
        (
            "Hold",
            "Hold: how firmly a note is kept before the next one takes over (up to 45 cents \
             of hysteresis). A voice off its note by less than the dead zone (up to 25 \
             cents) is left alone, one off by twice the zone or more is fully corrected, \
             and in between it is corrected a little more the further off it is",
        ),
    ];
    let labels = rows.map(|(name, _)| name);
    let row_width = label_knob_row_width(ui, &labels, ROW_KNOB);
    titled_pane(ui, "Character", slot.height, slot.width, |ui| {
        ui.horizontal_top(|ui| {
            knob(
                ui,
                c,
                salt,
                ("Voice", "Voice"),
                VOICE_FORMAT,
                "Voice: the formant only, the pitch is unchanged. -3 deeper, +3 lighter, +5 \
                 smaller (-6 to +6 semitones). The middle is the voice as sung",
                true,
            );
            ui.add_space(VOICE_ROWS_GAP);
            ui.vertical(|ui| {
                for (name, hover) in rows {
                    let Some(control) = find(c, name) else {
                        continue;
                    };
                    let (_, response) = label_knob_row_with(
                        ui,
                        name,
                        (salt, name),
                        control,
                        ROW_KNOB,
                        PERCENT_FORMAT,
                        row_width,
                        false,
                    );
                    response.on_hover_text(hover);
                }
            });
        });
    })
    .0
}

/// The panel's non-linear knobs by param name, for
/// `effects_ui::panel_knob_formats`; must match the knobs drawn above.
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    (name == "Glide").then_some(GLIDE_FORMAT)
}

pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| {
        // The widest state: the longest latency text. Nothing else changes the size: the
        // keyboard, the row and the knobs are fixed.
        let slot = probe_effect_slot("Zuiver", probe_controls());
        slot.latency.store(
            PRECISE_LATENCY_MS * 48,
            std::sync::atomic::Ordering::Relaxed,
        );
        let size = draw_panel(ui, &slot, 48_000, 0);
        size + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// Mirrors the plugin's `PARAM_SPECS` (name, min, max, default), in its order;
/// `the_probe_matches_the_bundled_plugin` checks it.
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Notes", 0.0, 4095.0, 1717.0),
        ("Glide", 0.0, 400.0, 25.0),
        ("Amount", 0.0, 100.0, 100.0),
        ("Humanize", 0.0, 100.0, 0.0),
        ("Vibrato", 0.0, 100.0, 0.0),
        ("Hold", 0.0, 100.0, 30.0),
        ("Voice", -6.0, 6.0, 0.0),
        ("MIDI", 0.0, 1.0, 0.0),
        ("Linger", 0.0, LINGER_MAX_MS, 250.0),
        ("Mode", 0.0, 1.0, 0.0),
    ])
}

#[cfg(test)]
mod tests;
