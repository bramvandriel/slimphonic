//! Slim Zuiver's editor panel (Zuiver pitch-correct). Row 1 is the note set: From song and All
//! keys pills, a one-octave keyboard (lit = a target; it also shows the notes played into the
//! effect) and the pitch heard with the note it is pulled to. Row 2 holds the correction knobs,
//! row 3 the MIDI switch with Linger, the latency and the Mode choice.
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
use super::widgets::text_width;
use super::widgets::{
    button_pill, control_choice_pill, dynamics_knob_sized, ms_time_format, piano_strip_hinted,
    pill_width_for, titled_pane, toggle_pill, KnobFormat, KnobSize, PANEL_ROW_GAP, PERCENT_FORMAT,
};
use crate::effects;
use crate::effects::find_control as find;
use crate::plugin_readouts::ZuiverReadout;

/// The keyboard: one octave from C4, so a key's pitch class is its note minus the first.
const KEYS: std::ops::RangeInclusive<u8> = FIRST_KEY..=FIRST_KEY + 11;
const FIRST_KEY: u8 = 60;
const KEYBOARD_SIZE: egui::Vec2 = egui::vec2(168.0, 40.0);
/// Every knob; the label column is `KNOB_COLUMN` knobs wide.
const KNOB: KnobSize = KnobSize::M;
/// At least this many knobs wide (the column's floor), and room beside the widest label.
const KNOB_COLUMN: f32 = 2.6;
const KNOB_LABEL_ROOM: f32 = 10.0;

/// How much of the target colour the Notes set keeps while played notes show over it.
const DIMMED_TARGET_SHARE: f32 = 0.4;
/// A latched chord is steady but a little under a held key.
const LATCHED_SHARE: f32 = 0.8;

/// Latency of each mode at 48 kHz, rounded, for the Mode hover (the slot reports only the mode
/// in effect).
const FAST_LATENCY_MS: u32 = 30;
const PRECISE_LATENCY_MS: u32 = 107;

const FROM_SONG_LABEL: &str = "From song";
const ALL_KEYS_LABEL: &str = "All keys";
const NO_NOTES_LINE: &str = "No notes: nothing corrected";
const MIDI_OFF_LINE: &str = "MIDI Off: live keys ignored";
/// Linger's top position (the plugin's `LINGER_LATCH`).
const LINGER_LATCH: f32 = 16.0;

const SPEED_FORMAT: KnobFormat = ms_time_format(0, 0.0);
const CHARACTER_FORMAT: KnobFormat = KnobFormat::Raw {
    decimals: 1,
    suffix: " st",
};
/// Linger in sixteenths, "Latch" at the top; linear travel in the raw value.
const LINGER_FORMAT: KnobFormat = KnobFormat::Mapped {
    show: show_linger,
    number: show_number,
    from_number: identity,
};

fn show_linger(v: f32) -> String {
    if v >= LINGER_LATCH - 0.05 {
        "Latch".to_string()
    } else {
        format!("{v:.1}/16")
    }
}

fn show_number(v: f32) -> String {
    format!("{v:.1}")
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
    /// All twelve notes.
    AllKeys,
}

/// Everything the panel shows that is not a control's own value.
#[derive(Clone, Debug, Default)]
pub(crate) struct ZuiverView {
    /// The plugin's Notes set, bit 0 = C.
    pub notes: u16,
    /// The song key's notes, for From song's lit state and its write.
    pub song_notes: u16,
    pub readout: Option<ZuiverReadout>,
    /// The plugin's MIDI parameter.
    pub midi_on: bool,
    /// The slot's reported latency.
    pub latency_ms: Option<f32>,
    pub tempo_bpm: f32,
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
    tempo_bpm: f32,
    song_notes: u16,
) -> ZuiverView {
    let value = |name: &str| find(&slot.controls, name).map(|c| c.value.get());
    let frames = slot.latency.load(std::sync::atomic::Ordering::Relaxed);
    ZuiverView {
        notes: value("Notes").map_or(0, |v| v.round() as u16 & ALL_NOTES),
        song_notes,
        readout: slot.readouts.zuiver(),
        midi_on: value("MIDI").is_none_or(|v| v >= 0.5),
        latency_ms: (sample_rate > 0).then(|| 1000.0 * frames as f32 / sample_rate as f32),
        tempo_bpm,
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
        ZuiverAction::AllKeys => ALL_NOTES,
    };
    crate::parameters::apply_user_edit(notes, f32::from(mask & ALL_NOTES));
}

/// Draws the panel in the editor window and applies what it asked for; returns its size.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    sample_rate: u32,
    tempo_bpm: f32,
    song_notes: u16,
) -> egui::Vec2 {
    let view = zuiver_view(slot, sample_rate, tempo_bpm, song_notes);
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
            titled_pane(ui, "Notes", 0.0, None, |ui| {
                actions = draw_notes_row(ui, salt, view);
            });
            pane_row(
                ui,
                c,
                salt,
                view,
                &[draw_correction_pane, draw_feel_pane, draw_voice_pane],
            );
            pane_row(ui, c, salt, view, &[draw_midi_pane, draw_mode_pane]);
        })
        .response
        .rect;
    (rect.size(), actions)
}

type PaneFn = fn(&mut egui::Ui, &[effects::EffectControl], usize, &ZuiverView, f32) -> egui::Rect;

/// `panes` side by side, all as tall as the tallest (measured on fixture controls, never the
/// live ones).
fn pane_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    view: &ZuiverView,
    panes: &[PaneFn],
) {
    let mut probe = invisible_probe(ui, ("zuiver_probe", panes.len()));
    probe.set_invisible();
    let fixture = probe_controls();
    let probe_salt = salt.wrapping_add(PROBE_SALT);
    let height = panes
        .iter()
        .map(|pane| pane(&mut probe, &fixture, probe_salt, view, 0.0).height())
        .fold(0.0, f32::max);
    ui.horizontal(|ui| {
        for pane in panes {
            pane(ui, c, salt, view, height);
        }
    });
}

/// "heard A3 -12c -> A3"; dashes on the left while unvoiced, on the right while the voice has
/// no target (an empty set, no current note).
fn readout_text(readout: Option<&ZuiverReadout>) -> String {
    let arrow = super::icons::LEADS_TO;
    let Some((r, (note, cents))) = readout
        .filter(|r| r.voiced)
        .and_then(|r| Some((r, pitch_of_hz(r.heard_hz)?)))
    else {
        return format!("heard -- {arrow} --");
    };
    let target = pitch_of_hz(r.target_hz).map_or("--".to_string(), |(target, _)| {
        crate::midi_clip::note_name_in_key(target, None)
    });
    format!(
        "heard {} {cents:+}c {arrow} {target}",
        crate::midi_clip::note_name_in_key(note, None)
    )
}

/// The nearest note of `hz` and the cents it is off it, `None` for a pitch that is no pitch.
fn pitch_of_hz(hz: f32) -> Option<(u8, i32)> {
    if !(hz.is_finite() && hz > 0.0) {
        return None;
    }
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    let note = midi.round();
    (0.0..=127.0)
        .contains(&note)
        .then(|| (note as u8, ((midi - note) * 100.0).round() as i32))
}

fn draw_notes_row(ui: &mut egui::Ui, salt: usize, view: &ZuiverView) -> Vec<ZuiverAction> {
    let mut actions = Vec::new();
    let width = pill_width_for(ui, &[FROM_SONG_LABEL, ALL_KEYS_LABEL]);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            if button_pill(ui, FROM_SONG_LABEL, view.notes == view.song_notes, width)
                .on_hover_text(
                    "Replaces the notes with the song's key and scale. The notes never follow \
                     the song key by themselves.",
                )
                .clicked()
            {
                actions.push(ZuiverAction::FromSong);
            }
            if button_pill(ui, ALL_KEYS_LABEL, view.notes == ALL_NOTES, width)
                .on_hover_text("All twelve notes: chromatic correction")
                .clicked()
            {
                actions.push(ZuiverAction::AllKeys);
            }
        });
        actions.extend(draw_keyboard(ui, salt, view));
        ui.vertical(|ui| {
            ui.label(readout_text(view.readout.as_ref())).on_hover_text(
                "The pitch heard (with how far off the note it is, in cents) and the note it \
                 is pulled to. Dashes on the left: no voice is heard. Dashes on the right: \
                 there is no note to pull it to.",
            );
            if view.notes == 0 {
                ui.weak(NO_NOTES_LINE);
            }
            if !view.midi_on {
                ui.weak(MIDI_OFF_LINE);
            }
        });
    });
    actions
}

/// The one-octave strip over the note set. A key is lit when its note is a target; a played
/// note shows over it in the colour of the piano roll's notes, a lingering one fading by its
/// share, a latched chord steady, and the set dims behind them.
fn draw_keyboard(ui: &mut egui::Ui, salt: usize, view: &ZuiverView) -> Vec<ZuiverAction> {
    let target = ui.visuals().selection.bg_fill;
    let played = crate::theme::palette().midi_clip_fill;
    let target_share = if view.plays_along() {
        DIMMED_TARGET_SHARE
    } else {
        1.0
    };
    let tint = |note: u8| key_tint(view, note, target, played, target_share);
    let out = piano_strip_hinted(
        ui,
        egui::Id::new((salt, "zuiver_keyboard")),
        KEYBOARD_SIZE.x,
        KEYBOARD_SIZE.y,
        KEYS,
        None,
        false,
        &tint,
        "Click a key to turn its note on or off, right-click to take it out. Lit keys are the \
         notes the voice is pulled to.",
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

/// What `note`'s key is blended toward, and by how much.
fn key_tint(
    view: &ZuiverView,
    note: u8,
    target: egui::Color32,
    played: egui::Color32,
    target_share: f32,
) -> Option<(egui::Color32, f32)> {
    let pc = usize::from((note - FIRST_KEY) % 12);
    if let Some(r) = view.live() {
        if r.held >> pc & 1 != 0 {
            return Some((played, 1.0));
        }
        if r.latched >> pc & 1 != 0 {
            return Some((played, LATCHED_SHARE));
        }
        if r.lingering[pc] > 0 {
            return Some((played, f32::from(r.lingering[pc]) / 255.0));
        }
    }
    (view.notes >> pc & 1 != 0).then_some((target, target_share))
}

/// One knob of the panel for the param `name`, with its hover text.
fn knob(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    name: &str,
    format: KnobFormat,
    hover: &str,
) {
    // A column as wide as its label, so no label wraps onto a second line.
    let label = text_width(ui, name, egui::TextStyle::Body) + KNOB_LABEL_ROOM;
    let column = (label / KNOB.px()).max(KNOB_COLUMN);
    if let Some(response) = dynamics_knob_sized(ui, c, salt, name, name, KNOB, format, column) {
        response.on_hover_text(hover);
    }
}

fn draw_correction_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    _view: &ZuiverView,
    height: f32,
) -> egui::Rect {
    titled_pane(ui, "Correction", height, None, |ui| {
        ui.horizontal(|ui| {
            knob(
                ui,
                c,
                salt,
                "Speed",
                SPEED_FORMAT,
                "Speed: how long the pitch takes to cover 95% of the way to the note. Low is \
                 the hard-tune sound, which is Fast mode's: Precise smears changes shorter \
                 than about 21 ms",
            );
            knob(
                ui,
                c,
                salt,
                "Amount",
                PERCENT_FORMAT,
                "Amount: the share of the correction applied",
            );
        });
    })
    .0
}

fn draw_feel_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    _view: &ZuiverView,
    height: f32,
) -> egui::Rect {
    titled_pane(ui, "Feel", height, None, |ui| {
        ui.horizontal(|ui| {
            knob(
                ui,
                c,
                salt,
                "Humanize",
                PERCENT_FORMAT,
                "Humanize: on a note held past 150 ms, Speed slows down, up to four times \
                 slower at 100%",
            );
            knob(
                ui,
                c,
                salt,
                "Vibrato",
                PERCENT_FORMAT,
                "Vibrato: how much of the sung vibrato is kept around the corrected centre",
            );
            knob(
                ui,
                c,
                salt,
                "Hold",
                PERCENT_FORMAT,
                "Hold: how firmly a note is kept before the next one takes over (up to 45 \
                 cents of hysteresis). A voice off its note by less than the dead zone (up to \
                 25 cents) is left alone, one off by twice the zone or more is fully \
                 corrected, and in between it is corrected a little more the further off it is",
            );
        });
    })
    .0
}

fn draw_voice_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    _view: &ZuiverView,
    height: f32,
) -> egui::Rect {
    titled_pane(ui, "Voice", height, None, |ui| {
        knob(
            ui,
            c,
            salt,
            "Character",
            CHARACTER_FORMAT,
            "Character: the formant only, the pitch is unchanged. -3 deeper, +3 lighter, +5 \
             smaller (-6 to +6 semitones)",
        );
    })
    .0
}

fn draw_midi_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    view: &ZuiverView,
    height: f32,
) -> egui::Rect {
    let width = pill_width_for(ui, &["MIDI"]);
    titled_pane(ui, "MIDI", height, None, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                if let Some(midi) = find(c, "MIDI") {
                    toggle_pill(ui, midi, "MIDI", width).on_hover_text(
                        "MIDI On: the notes played into this effect are the targets while \
                         they are held, and for the Linger time after. Off: only the \
                         keyboard's notes count",
                    );
                }
                ui.weak(linger_ms_text(c, view.tempo_bpm));
            });
            knob(
                ui,
                c,
                salt,
                "Linger",
                LINGER_FORMAT,
                "Linger: how long a released MIDI note stays a target, in sixteenths (the \
                 milliseconds are under the MIDI switch). At the top, Latch: the last chord \
                 stays until the next note",
            );
        });
    })
    .0
}

/// Linger as milliseconds at the song tempo: "= 250 ms", or what Latch means.
fn linger_ms_text(c: &[effects::EffectControl], tempo_bpm: f32) -> String {
    let Some(linger) = find(c, "Linger").map(|l| l.value.get()) else {
        return String::new();
    };
    if linger >= LINGER_LATCH - 0.05 {
        return "until the next note".to_string();
    }
    // A sixteenth is a quarter of a beat.
    let ms = 1000.0 * crate::time::seconds_at_beat_f32(linger / 4.0, tempo_bpm.max(1.0));
    format!("= {ms:.0} ms")
}

fn draw_mode_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    _salt: usize,
    view: &ZuiverView,
    height: f32,
) -> egui::Rect {
    let width = pill_width_for(ui, &["Fast", "Precise"]);
    titled_pane(ui, "Mode", height, None, |ui| {
        if let Some(mode) = find(c, "Mode") {
            ui.horizontal(|ui| {
                let hover = format!(
                    "Fast: to sing through, about {FAST_LATENCY_MS} ms. Precise: for a \
                     recorded vocal, about {PRECISE_LATENCY_MS} ms. A change restarts the \
                     plugin."
                );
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

/// The panel's non-linear knobs by param name, for
/// `effects_ui::panel_knob_formats`; must match the knobs drawn above.
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    (name == "Speed").then_some(SPEED_FORMAT)
}

pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| {
        // The widest state: an empty set and MIDI Off each add a line beside the keyboard, and
        // a voiced readout with sharps is the longest text.
        let slot = probe_effect_slot("Zuiver", probe_controls());
        if let Some(notes) = find(&slot.controls, "Notes") {
            notes.value.set(0.0);
        }
        if let Some(midi) = find(&slot.controls, "MIDI") {
            midi.value.set(0.0);
        }
        slot.readouts.set_zuiver(Some(ZuiverReadout {
            voiced: true,
            heard_hz: 233.0,
            target_hz: 233.08,
            ..Default::default()
        }));
        let size = draw_panel(ui, &slot, 48_000, 120.0, 0);
        size + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// Mirrors the plugin's `PARAM_SPECS` (name, min, max, default), in its order;
/// `the_probe_matches_the_bundled_plugin` checks it.
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Notes", 0.0, 4095.0, 1717.0),
        ("Speed", 0.0, 400.0, 25.0),
        ("Amount", 0.0, 100.0, 100.0),
        ("Humanize", 0.0, 100.0, 0.0),
        ("Vibrato", 0.0, 100.0, 100.0),
        ("Hold", 0.0, 100.0, 30.0),
        ("Character", -6.0, 6.0, 0.0),
        ("MIDI", 0.0, 1.0, 1.0),
        ("Linger", 0.0, LINGER_LATCH, 2.0),
        ("Mode", 0.0, 1.0, 0.0),
    ])
}

#[cfg(test)]
mod tests;
