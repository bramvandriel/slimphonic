//! The Recording-track input dialog: what a Recording track's name
//! button opens (`ui/tracks.rs`), analogous to `automation_targets_ui.
//! rs` for an Automation track's name button. Source/channel picking and
//! arm-mode (Disarm/Arm when DAW is armed/Go rogue: record on play/Go
//! wild: record now!) both live here, in the dialog's two columns; the
//! track's own right-click menu is back to the shared Rename/Remove
//! Track default, same as every other track kind. The dialog only
//! reports what the user asked for; `ui/tracks.rs` applies it through
//! `app_inputs.rs`.

use super::widgets::popup_title;
use std::collections::HashMap;

use eframe::egui;

use super::widgets::picker_popup_with;
use crate::app_inputs::TrackInputOffers;
use crate::app_state::LevelRow;
use crate::audio_input::{
    channel_picks, InputCapture, InputChannels, InputSource, InputSourceKind, SourceGain,
};
use crate::{truncate_label, ArmState, AudioInputBinding};

/// Width of each of the dialog's two columns, same shape as
/// `automation_targets_ui::COLUMN_WIDTH` (the analogous two-column
/// dialog this one was widened to match).
const COLUMN_WIDTH: f32 = 220.0;
/// The source tree's height: fixed, it scrolls.
const SOURCE_LIST_HEIGHT: f32 = 480.0;
/// The Hidden category's folder for what the computer plays.
const INTERNAL_AUDIO_LABEL: &str = "Internal / computer audio";
/// Room around a pill's words, each side.
const PILL_PADDING: f32 = 24.0;

/// Same length limit `pulse_input::short_hardware_name` treats a
/// `device.product.name` as still trustworthy at -- chosen together,
/// intentionally the same number: this is the actual "fits on one line"
/// guarantee that limit exists to serve, a belt-and-braces truncation
/// for whichever candidate name `short_hardware_name` picked, however
/// long it still turned out to be (e.g. a long `alsa.mixer_name` on some
/// other device this app hasn't been tested against).
const SOURCE_LABEL_MAX_CHARS: usize = 30;

/// What the user asked the input dialog to do.
#[derive(Clone, Debug)]
pub(crate) enum InputDialogAction {
    Connect {
        source: InputSource,
        channel_label: String,
        channels: InputChannels,
    },
    /// A track already roped into this one, taken as the input.
    ConnectTrack {
        source_track_id: u64,
        channels: InputChannels,
    },
    Disconnect,
    SetArm(ArmState),
    /// The Gain knob settled on this many dB over the source's neutral point.
    SetGain(f32),
    RecordNow,
}

/// The row label for a source in the dialog's left column: its short
/// hardware name when the backend found one (`InputSource::product_
/// name`'s own doc comment — e.g. "Realtek ALC285" rather than
/// PulseAudio's full "Family 17h/19h HD Audio Controller Analog Stereo"
/// description), falling back to the full description only when no
/// shorter name exists at all, then truncated to [`SOURCE_LABEL_MAX_
/// CHARS`] either way so it always fits on one line. The full
/// description is still available on hover, so nothing is actually lost
/// by shortening the row itself.
/// A microphone is named by its port instead ("Internal Microphone"), the
/// name a user looks for; a desktop monitor as the output it records
/// ("M4 output").
fn source_row_label(source: &InputSource) -> String {
    let name = source
        .product_name
        .as_deref()
        .unwrap_or(&source.display_name);
    let label = match (&source.mic_port, source.kind) {
        (Some(port), _) => port.clone(),
        (None, InputSourceKind::DesktopMonitor) => format!("{name} output"),
        (None, _) => name.to_string(),
    };
    truncate_label(&label, SOURCE_LABEL_MAX_CHARS)
}

/// The row's hover text: the full description, plus the hardware name a
/// mic label leaves out, plus why a monitor of our own output is risky.
fn source_hover_text(source: &InputSource) -> String {
    let mut text = match (&source.mic_port, &source.product_name) {
        (Some(_), Some(product)) => format!("{product} — {}", source.display_name),
        _ => source.display_name.clone(),
    };
    if source.monitors_default_output {
        text.push_str(
            "\nRecords what this computer plays, Slimphonic included: \
             a feedback risk while monitoring.",
        );
    }
    text
}

/// Every source/channel-pick already bound to some track, keyed so a
/// picked interface's individual channel rows (not just the interface
/// as a whole) show as taken -- two tracks can each hold a different
/// channel pair off the same multi-channel interface. Built once per
/// frame (`ui/tracks.rs`), not per row.
pub(crate) fn bound_picks(
    tracks: &[crate::Track],
) -> HashMap<(String, InputChannels), (u64, String)> {
    tracks
        .iter()
        .filter_map(|t| {
            let b = t.audio_input.as_ref()?;
            Some((
                (b.device_source_id()?.to_string(), b.channels),
                (t.id, t.name.clone()),
            ))
        })
        .collect()
}

/// The Level row's live inputs: its state and the track's capture.
pub(crate) struct LevelInputs<'a> {
    pub row: &'a mut LevelRow,
    pub capture: Option<&'a dyn InputCapture>,
}

/// What the dialog shows besides the track's own binding: a read-only view.
pub(crate) struct InputDialogView<'a> {
    pub sources: &'a [InputSource],
    /// Every device pick already bound to some track (`bound_picks`).
    pub bound: &'a HashMap<(String, InputChannels), (u64, String)>,
    pub offers: &'a TrackInputOffers,
    /// The bound source's system input gain as last read; `None` before the first read.
    pub gain: Option<&'a Result<SourceGain, String>>,
}

/// The dialog: two even columns, same shape as `automation_targets_ui`'s
/// own two-column popup. Left, *Audio source*: a tree in a fixed-height
/// scroll area, Connected tracks, Audio interfaces (a collapsible device
/// per source, its mono/stereo picks below: `audio_input::channel_picks`;
/// a row taken by another track is disabled and named, the row(s) matching
/// `current` highlighted), then a folded Hidden category holding the
/// internal outputs; Disconnect at the bottom, enabled only when bound. Right, *Arm for recording*: the arm-mode picks and Record now,
/// disabled entirely until a source is connected -- arm state is
/// meaningless without one. An *Applications* section is not built yet
/// (`plans/20260919.AudioInput.md`).
pub(crate) fn draw_input_dialog_popup(
    ui: &egui::Ui,
    popup_id: egui::Id,
    anchor: &egui::Response,
    view: &InputDialogView,
    this_track_id: u64,
    current: Option<&AudioInputBinding>,
    level: LevelInputs,
) -> Option<InputDialogAction> {
    let LevelInputs {
        row: level,
        capture,
    } = level;
    let (dt, now) = ui.input(|i| (i.stable_dt, i.time));
    let key = Some((this_track_id, current.map(|c| c.origin.clone())));
    if level.key != key {
        level.chart.reset();
        level.clip_baseline = capture.map_or(0, |c| c.clipped_blocks());
        level.key = key;
    }
    picker_popup_with(
        popup_id,
        anchor,
        COLUMN_WIDTH * 2.0 + 24.0,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let mut action = None;
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(COLUMN_WIDTH, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        if let Some(a) = draw_source_column(ui, view, this_track_id, current) {
                            action = Some(a);
                        }
                    },
                );
                ui.separator();
                ui.allocate_ui_with_layout(
                    egui::vec2(COLUMN_WIDTH, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        if let Some(a) =
                            draw_arm_column(ui, current, view.gain, level, capture, dt, now)
                        {
                            action = Some(a);
                        }
                    },
                );
            });
            action
        },
    )
    .flatten()
}

/// The dialog's left column. See `draw_input_dialog_popup`'s own doc
/// comment for the overall shape.
fn draw_source_column(
    ui: &mut egui::Ui,
    view: &InputDialogView,
    this_track_id: u64,
    current: Option<&AudioInputBinding>,
) -> Option<InputDialogAction> {
    let InputDialogView {
        sources,
        bound,
        offers,
        ..
    } = *view;
    let mut action = None;
    popup_title(ui, "Audio source");
    // Fixed height, so the dialog does not change size as sources come and go.
    egui::ScrollArea::vertical()
        .id_salt(("source_tree", this_track_id))
        .max_height(SOURCE_LIST_HEIGHT)
        .min_scrolled_height(SOURCE_LIST_HEIGHT)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let folder = |name: &str, open: bool| {
                egui::CollapsingHeader::new(name)
                    .id_salt((name, this_track_id))
                    .default_open(open)
            };
            folder("Connected tracks", true).show(ui, |ui| {
                if let Some(a) = draw_track_rows(ui, this_track_id, current, offers) {
                    action = Some(a);
                }
            });
            // An empty category keeps its header and says so. An Application kind (not built,
            // `plans/20260919.AudioInput.md`) never leaks into either list by accident.
            let of_kind = |kind: InputSourceKind| {
                sources
                    .iter()
                    .filter(move |s| s.kind == kind)
                    .collect::<Vec<&InputSource>>()
            };
            folder("Audio interfaces", true).show(ui, |ui| {
                let interfaces = of_kind(InputSourceKind::Interface);
                if interfaces.is_empty() {
                    ui.weak("No input devices found (connecting…)");
                }
                for source in interfaces {
                    if let Some(a) = draw_source_rows(ui, source, this_track_id, current, bound) {
                        action = Some(a);
                    }
                }
            });
            folder("Hidden", false).show(ui, |ui| {
                folder(INTERNAL_AUDIO_LABEL, false).show(ui, |ui| {
                    let monitors = of_kind(InputSourceKind::DesktopMonitor);
                    if monitors.is_empty() {
                        ui.weak("None");
                    }
                    for source in monitors {
                        if let Some(a) = draw_source_rows(ui, source, this_track_id, current, bound)
                        {
                            action = Some(a);
                        }
                    }
                });
            });
        });
    ui.separator();
    let disconnect = super::widgets::pill_width(ui, "Disconnect") + PILL_PADDING;
    if super::widgets::pill(
        ui,
        "Disconnect",
        Some(disconnect),
        false,
        crate::theme::palette().daw_accent,
        current.is_some(),
    )
    .clicked()
    {
        action = Some(InputDialogAction::Disconnect);
    }
    action
}

/// One pick under a source: its label, whether it is the track's current input, and who else
/// holds it, if anyone.
struct Pick {
    label: String,
    lit: bool,
    taken_by: Option<String>,
    action: InputDialogAction,
}

/// A source (a connected track or an interface) as a folder, closed until opened, over its
/// picks: the one row look both kinds share.
fn draw_pick_folder(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    header: String,
    hover: Option<String>,
    picks: Vec<Pick>,
) -> Option<InputDialogAction> {
    let mut action = None;
    let folder = egui::CollapsingHeader::new(header)
        .id_salt(id)
        .default_open(false)
        .show(ui, |ui| {
            for pick in picks {
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    let response = ui.add_enabled(
                        pick.taken_by.is_none(),
                        egui::Button::selectable(pick.lit, &pick.label),
                    );
                    if response.clicked() {
                        action = Some(pick.action);
                    }
                    if let Some(other) = &pick.taken_by {
                        ui.weak(format!("(used by {other})"));
                    }
                });
            }
        });
    if let Some(text) = hover {
        folder.header_response.on_hover_text(text);
    }
    action
}

/// The "Connected tracks" folder: each track already roped into this one, with its Mono and
/// Stereo picks. A new one comes from pulling a rope in the Mixer.
fn draw_track_rows(
    ui: &mut egui::Ui,
    this_track_id: u64,
    current: Option<&AudioInputBinding>,
    offers: &TrackInputOffers,
) -> Option<InputDialogAction> {
    let mut action = None;
    if offers.roped.is_empty() {
        ui.weak("No track is roped into this one");
    }
    for (id, name) in &offers.roped {
        let picks = [
            ("Mono", InputChannels::Mono(0)),
            ("Stereo", InputChannels::Stereo(0, 1)),
        ]
        .into_iter()
        .map(|(label, channels)| Pick {
            label: label.to_string(),
            lit: current
                .is_some_and(|c| c.source_track_id() == Some(*id) && c.channels == channels),
            taken_by: None,
            action: InputDialogAction::ConnectTrack {
                source_track_id: *id,
                channels,
            },
        })
        .collect();
        let header = truncate_label(name, SOURCE_LABEL_MAX_CHARS);
        let id = ("connected_track", id, this_track_id);
        if let Some(a) = draw_pick_folder(ui, id, header, None, picks) {
            action = Some(a);
        }
    }
    action
}

/// One interface (or monitor) as a folder over its mono/stereo picks.
fn draw_source_rows(
    ui: &mut egui::Ui,
    source: &InputSource,
    this_track_id: u64,
    current: Option<&AudioInputBinding>,
    bound: &HashMap<(String, InputChannels), (u64, String)>,
) -> Option<InputDialogAction> {
    let picks = channel_picks(source.channels)
        .into_iter()
        .map(|(label, channels)| Pick {
            lit: current.is_some_and(|c| {
                c.device_source_id() == Some(&source.id) && c.channels == channels
            }),
            taken_by: bound
                .get(&(source.id.clone(), channels))
                .filter(|(id, _)| *id != this_track_id)
                .map(|(_, name)| name.clone()),
            action: InputDialogAction::Connect {
                source: source.clone(),
                channel_label: label.clone(),
                channels,
            },
            label,
        })
        .collect();
    let id = ("source_device", &source.id, this_track_id);
    let hover = Some(source_hover_text(source));
    draw_pick_folder(ui, id, source_row_label(source), hover, picks)
}

/// The arm choices a user picks between, in order.
const ARM_CHOICES: [(ArmState, &str); 3] = [
    (ArmState::Off, "Disarm"),
    (ArmState::WithDaw, "Arm when DAW is armed"),
    (ArmState::ArmedForPlay, "Go rogue: record on play"),
];

const GO_WILD: &str = "Go wild: record now!";

/// The width the arm pills and Go wild share: the widest label plus 12 px each side.
fn stack_pill_width(ui: &egui::Ui) -> f32 {
    ARM_CHOICES
        .iter()
        .map(|(_, label)| *label)
        .chain([GO_WILD])
        .map(|label| super::widgets::pill_width(ui, label))
        .fold(0.0_f32, f32::max)
        + PILL_PADDING
}

/// The arm choices as a vertical stack of equal-width pills (the labels are too long for
/// one row), the current one lit.
fn arm_choices(ui: &mut egui::Ui, arm: ArmState) -> Option<ArmState> {
    let width = stack_pill_width(ui);
    let accent = crate::theme::palette().daw_accent;
    let mut picked = None;
    for (state, label) in ARM_CHOICES {
        if super::widgets::pill(ui, label, Some(width), arm == state, accent, true).clicked() {
            picked = Some(state);
        }
    }
    picked
}

/// The Go wild button, as wide as the arm pills above it.
fn go_wild_pill(ui: &mut egui::Ui, connected: bool) -> egui::Response {
    let width = stack_pill_width(ui);
    let accent = crate::theme::palette().daw_accent;
    super::widgets::pill(ui, GO_WILD, Some(width), false, accent, connected)
}

/// The dialog's right column: the three arm-mode radios and Record now
/// button, reachable directly from the same dialog the source itself is
/// picked in -- the track's own right-click menu no longer carries any
/// of this (`ui/tracks.rs`'s `draw_track_context_menu` call for a
/// Recording track is back to the shared Rename/Delete default).
/// Disabled as a whole while no source is connected, since
/// `AudioInputBinding::arm` doesn't exist until then.
fn draw_arm_column(
    ui: &mut egui::Ui,
    current: Option<&AudioInputBinding>,
    gain: Option<&Result<SourceGain, String>>,
    level: &mut LevelRow,
    capture: Option<&dyn InputCapture>,
    dt: f32,
    now: f64,
) -> Option<InputDialogAction> {
    let mut action = None;
    draw_level_row(ui, level, capture, dt, now);
    ui.add_space(6.0);
    if let Some(db) = draw_gain_row(ui, gain_row_state(current.is_some(), gain)) {
        action = Some(InputDialogAction::SetGain(db));
    }
    ui.add_space(6.0);
    popup_title(ui, "Arm for recording");
    let connected = current.is_some();
    let arm = current.map(|c| c.arm).unwrap_or_default();
    super::widgets::widget_state_scope_why(
        ui,
        super::widgets::WidgetState::active_if(connected),
        "Connect an input first",
        |ui| {
            if let Some(choice) = arm_choices(ui, arm) {
                action = Some(InputDialogAction::SetArm(choice));
            }
        },
    );
    if arm == ArmState::RecordNow {
        ui.weak("Recording now: disarms on Stop");
    }
    ui.separator();
    if go_wild_pill(ui, connected).clicked() {
        action = Some(InputDialogAction::RecordNow);
        // Unlike every other action in this dialog (a source/channel
        // pick, an arm-mode radio), this one actually starts the
        // transport -- closing the dialog behind it, rather than
        // leaving it open to be dismissed separately, matches what a
        // user expects a "go" button to do.
        egui::Popup::close_all(ui.ctx());
    }
    if !connected {
        ui.weak("Connect a source first");
    }
    action
}

/// The Level row's numbers: the chart's dB and whether the clip light is on. `clipped_grew` is
/// whether blocks hit full scale since the baseline; a click on the light takes it off (the
/// caller then moves the baseline).
fn level_row_state(peak_hold: f32, clipped_grew: bool, clicked: bool) -> (f32, bool) {
    (
        crate::metering::dbfs_peak(&[peak_hold]),
        clipped_grew && !clicked,
    )
}

const CLIP_HOVER: &str = "The input hit full scale: lower its Gain. Click to clear.";
const LEVEL_CHART_HEIGHT: f32 = 40.0;

/// The Level row: the input's peak history as the Master row draws its loudness, and a clip
/// light that stays on until clicked. Empty and dark without a connected input.
fn draw_level_row(
    ui: &mut egui::Ui,
    level: &mut LevelRow,
    capture: Option<&dyn InputCapture>,
    dt: f32,
    now: f64,
) {
    use super::widgets::{loudness_chart, vu_light_ui, KnobSize};
    popup_title(ui, "Level");
    let light = KnobSize::M.px();
    let light_id = egui::Id::new("input_clip_light");
    ui.horizontal(|ui| {
        let gap = ui.spacing().item_spacing.x;
        let width = (ui.available_width() - light - gap).max(1.0);
        let rect =
            egui::Rect::from_min_size(ui.cursor().min, egui::vec2(width, LEVEL_CHART_HEIGHT));
        // Where the light lands once the chart is allocated: hit-tested first, so a click
        // clears the light in the frame it is made.
        let light_rect = egui::Rect::from_min_size(
            egui::pos2(rect.max.x + gap, rect.min.y),
            egui::vec2(light, light),
        );
        let clicked = ui
            .interact(light_rect, light_id, egui::Sense::click())
            .clicked();
        if clicked {
            level.clip_baseline = capture.map_or(0, |c| c.clipped_blocks());
        }
        let grew = capture.is_some_and(|c| c.clipped_blocks() > level.clip_baseline);
        let peak_hold = capture.map_or(0.0, |c| c.take_peak_hold());
        let (db, light_on) = level_row_state(peak_hold, grew, clicked);
        let color = ui.visuals().selection.bg_fill;
        loudness_chart(
            ui,
            rect,
            &mut level.chart,
            dt,
            now,
            db,
            color,
            "dB",
            rect.center().x,
        );
        let fill = if light_on {
            egui::Color32::from_rgb(200, 40, 40)
        } else {
            egui::Color32::BLACK
        };
        vu_light_ui(ui, light_id.with("disc"), KnobSize::M, fill, light_on)
            .on_hover_text(CLIP_HOVER);
    });
}

/// What the Gain row shows.
#[derive(Clone, Copy, Debug, PartialEq)]
enum GainRow {
    /// A knob over `min..=max` at `db`.
    Knob { db: f32, min: f32, max: f32 },
    /// Nothing to turn, with the hover text saying why.
    Off(&'static str),
}

/// The row's state from the binding and the last gain read.
fn gain_row_state(connected: bool, gain: Option<&Result<SourceGain, String>>) -> GainRow {
    match (connected, gain) {
        (false, _) => GainRow::Off("Connect an input first"),
        (true, Some(Ok(g))) => GainRow::Knob {
            db: g.db.clamp(g.min_db, g.max_db),
            min: g.min_db,
            max: g.max_db,
        },
        (true, Some(Err(_))) => GainRow::Off("No input gain for this source"),
        (true, None) => GainRow::Off("Reading the input gain…"),
    }
}

const GAIN_HOVER: &str = "The system's input volume for this source, relative to the \
    hardware's neutral point. 0 dB is the clean default; the system's own default is often \
    much higher.";

/// The Gain row: label and knob. `Some(db)` once a change settles (a drag's end, a reset, a
/// typed value), so the system is asked once per gesture, not once per frame.
fn draw_gain_row(ui: &mut egui::Ui, state: GainRow) -> Option<f32> {
    use super::widgets::{knob_ui, KnobFormat, KnobSize};
    let id = egui::Id::new("input_gain_knob");
    let held_id = id.with("held");
    let mut settled = None;
    ui.horizontal(|ui| {
        ui.label("Gain");
        let (mut value, min, max, why) = match state {
            GainRow::Knob { db, min, max } => (db, min, max, None),
            GainRow::Off(why) => (0.0, -20.0, 30.0, Some(why)),
        };
        // A drag's running value lives here: the stored gain only changes once it settles.
        let held: Option<f32> = ui.data(|d| d.get_temp(held_id));
        if let Some(h) = held {
            value = h;
        }
        let state = match why {
            Some(_) => super::widgets::WidgetState::Inactive,
            None => super::widgets::WidgetState::Active,
        };
        let response =
            super::widgets::widget_state_scope_why(ui, state, why.unwrap_or_default(), |ui| {
                knob_ui(
                    ui,
                    id,
                    &mut value,
                    min,
                    max,
                    KnobSize::M,
                    0.0,
                    KnobFormat::Raw {
                        decimals: 1,
                        suffix: " dB",
                    },
                    None,
                    None,
                )
            });
        if why.is_some() {
            return;
        }
        if response.dragged() {
            ui.data_mut(|d| d.insert_temp(held_id, value));
        } else if let Some(h) = held {
            ui.data_mut(|d| d.remove_temp::<f32>(held_id));
            settled = Some(h);
        } else if response.changed() {
            settled = Some(value);
        }
        response.on_hover_text(GAIN_HOVER);
    });
    settled
}

/// The feedback-risk warning as a modal (`widgets::confirm_modal`).
/// `Some(true)` for Connect anyway, `Some(false)` for Cancel or Escape,
/// `None` while it's still open.
pub(crate) fn draw_feedback_confirm(ctx: &egui::Context, message: &str) -> Option<bool> {
    crate::ui::confirm_modal(
        ctx,
        "Feedback risk",
        message,
        &["Cancel", "Connect anyway"],
        0,
    )
    .map(|button| button == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arm_choices_are_equal_width_pills_one_lit() {
        let ctx = crate::fonts::context();
        // The stack's size, and the painted shapes, for each current arm state.
        let draw = |arm: ArmState| {
            let mut size = egui::Vec2::ZERO;
            let mut widest = 0.0_f32;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            };
            let output = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    widest = stack_pill_width(ui);
                    size = ui.scope(|ui| arm_choices(ui, arm)).response.rect.size();
                });
            });
            (size, widest, format!("{:?}", output.shapes))
        };
        let (size, widest, off) = draw(ArmState::Off);
        // One column as wide as the shared pill width, three pills tall.
        assert!((size.x - widest).abs() < 0.5, "{size:?} vs {widest}");
        assert!(size.y > 3.0 * 18.0, "{size:?}");
        // The lit pill follows the current choice.
        assert_eq!(off, draw(ArmState::Off).2);
        assert_ne!(off, draw(ArmState::WithDaw).2);
        assert_ne!(draw(ArmState::WithDaw).2, draw(ArmState::ArmedForPlay).2);
    }

    fn source(kind: InputSourceKind) -> InputSource {
        InputSource {
            id: "alsa_input.pci-0000_06_00.6.analog-stereo".to_string(),
            display_name: "Family 17h/19h HD Audio Controller Analog Stereo".to_string(),
            product_name: Some("Realtek ALC285".to_string()),
            mic_port: None,
            channels: 2,
            kind,
            monitors_default_output: false,
        }
    }

    /// The built-in mic reads as a microphone, not as its codec chip;
    /// the chip is still one hover away.
    #[test]
    fn a_microphone_is_labelled_by_its_port() {
        let mut mic = source(InputSourceKind::Interface);
        mic.mic_port = Some("Internal Microphone".to_string());
        assert_eq!(source_row_label(&mic), "Internal Microphone");
        assert!(source_hover_text(&mic).starts_with("Realtek ALC285 — "));
    }

    #[test]
    fn an_interface_keeps_its_hardware_name() {
        let interface = source(InputSourceKind::Interface);
        assert_eq!(source_row_label(&interface), "Realtek ALC285");
        assert_eq!(source_hover_text(&interface), interface.display_name);
    }

    #[test]
    fn a_monitor_is_labelled_as_the_output_it_records_and_warns_on_hover() {
        let mut monitor = source(InputSourceKind::DesktopMonitor);
        monitor.product_name = Some("M4".to_string());
        monitor.monitors_default_output = true;
        assert_eq!(source_row_label(&monitor), "M4 output");
        assert!(source_hover_text(&monitor).contains("feedback"));
    }

    /// One frame of the "Connected tracks" section with `events` as input: the action it returned and
    /// the section's rectangle.
    fn run_section(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        offers: &TrackInputOffers,
    ) -> (Option<InputDialogAction>, egui::Rect, String) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            events,
            ..Default::default()
        };
        let mut action = None;
        let mut rect = egui::Rect::NOTHING;
        let output = crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let scope = ui.scope(|ui| draw_track_rows(ui, 3, None, offers));
                rect = scope.response.rect;
                action = scope.inner;
            });
        });
        (action, rect, format!("{:?}", output.shapes))
    }

    /// The action a click at `pos` gives (move, press, release).
    fn click(
        ctx: &egui::Context,
        pos: egui::Pos2,
        offers: &TrackInputOffers,
    ) -> Option<InputDialogAction> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        run_section(ctx, vec![egui::Event::PointerMoved(pos)], offers);
        run_section(ctx, vec![button(true)], offers);
        run_section(ctx, vec![button(false)], offers).0
    }

    /// One frame of the left column's tree: the painted shapes as text.
    fn tree_shapes(
        ctx: &egui::Context,
        sources: &[InputSource],
        offers: &TrackInputOffers,
    ) -> String {
        let bound = HashMap::new();
        let view = InputDialogView {
            sources,
            bound: &bound,
            offers,
            gain: None,
        };
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 800.0),
            )),
            ..Default::default()
        };
        let output = crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_source_column(ui, &view, 3, None);
            });
        });
        format!("{:?}", output.shapes)
    }

    fn no_offers() -> TrackInputOffers {
        TrackInputOffers::default()
    }

    #[test]
    fn the_source_tree_reads_connected_tracks_interfaces_then_hidden() {
        let ctx = crate::fonts::context();
        let shapes = tree_shapes(&ctx, &[source(InputSourceKind::Interface)], &no_offers());
        let at = |text: &str| {
            shapes
                .find(text)
                .unwrap_or_else(|| panic!("{text} is painted"))
        };
        assert!(at("Connected tracks") < at("Audio interfaces"));
        assert!(at("Audio interfaces") < at("Realtek ALC285"));
        assert!(at("Realtek ALC285") < at("Hidden"));
    }

    #[test]
    fn an_empty_category_still_shows_its_header_and_hint() {
        let ctx = crate::fonts::context();
        let shapes = tree_shapes(&ctx, &[], &no_offers());
        for text in [
            "Connected tracks",
            "No track is roped into this one",
            "Audio interfaces",
            "No input devices found",
            "Hidden",
        ] {
            assert!(shapes.contains(text), "{text}");
        }
    }

    #[test]
    fn hidden_is_folded_and_labelled_internal_computer_audio() {
        let ctx = crate::fonts::context();
        let mut monitor = source(InputSourceKind::DesktopMonitor);
        monitor.product_name = Some("Speakers".to_string());
        let shapes = tree_shapes(&ctx, &[monitor], &no_offers());
        assert!(shapes.contains("Hidden"));
        assert!(!shapes.contains(INTERNAL_AUDIO_LABEL), "Hidden is folded");
        assert!(!shapes.contains("Speakers"));
        assert_eq!(INTERNAL_AUDIO_LABEL, "Internal / computer audio");
    }

    #[test]
    fn the_arm_pills_and_go_wild_share_one_width() {
        let ctx = crate::fonts::context();
        let mut widths = Vec::new();
        let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                widths.clear();
                let stack = ui.scope(|ui| arm_choices(ui, ArmState::Off)).response.rect;
                let wild = go_wild_pill(ui, true).rect;
                widths.push((stack.width(), wild.width(), stack_pill_width(ui)));
            });
        });
        let (stack, wild, shared) = widths[0];
        assert!(
            (stack - shared).abs() < 0.5 && (wild - shared).abs() < 0.5,
            "{widths:?}"
        );
    }

    #[test]
    fn the_dialog_opens_with_categories_and_sources_shown_and_channels_folded() {
        let ctx = crate::fonts::context();
        let offers = TrackInputOffers {
            roped: vec![(7, "Piano".to_string())],
        };
        let shapes = tree_shapes(&ctx, &[source(InputSourceKind::Interface)], &offers);
        for shown in [
            "Connected tracks",
            "Piano",
            "Audio interfaces",
            "Realtek ALC285",
        ] {
            assert!(shapes.contains(shown), "{shown}");
        }
        for folded in ["Mono", "Stereo", "In 1", "Hidden"] {
            let hidden = folded == "Hidden";
            assert_eq!(shapes.contains(folded), hidden, "{folded}");
        }
    }

    #[test]
    fn a_connected_track_unfolds_to_mono_and_stereo_like_an_interface() {
        let ctx = crate::fonts::context();
        let offers = TrackInputOffers {
            roped: vec![(7, "Piano".to_string())],
        };
        let (_, rect, shapes) = run_section(&ctx, Vec::new(), &offers);
        assert!(shapes.contains("Piano") && !shapes.contains("Mono"));
        let header = egui::pos2(rect.left() + 30.0, rect.top() + 8.0);
        click(&ctx, header, &offers);
        let (_, rect, shapes) = run_section(&ctx, Vec::new(), &offers);
        assert!(shapes.contains("Mono") && shapes.contains("Stereo"));
        let mut found = Vec::new();
        // Below the header row, whose click would fold the picks again.
        let mut y = rect.top() + 24.0;
        while y < rect.bottom() {
            let pos = egui::pos2(rect.left() + 45.0, y);
            if let Some(action) = click(&ctx, pos, &offers) {
                let action = format!("{action:?}");
                if !found.contains(&action) {
                    found.push(action);
                }
            }
            y += 3.0;
        }
        assert_eq!(
            found,
            [
                "ConnectTrack { source_track_id: 7, channels: Mono(0) }",
                "ConnectTrack { source_track_id: 7, channels: Stereo(0, 1) }",
            ]
        );
    }

    #[test]
    fn no_connect_a_track_buttons_are_drawn() {
        let ctx = crate::fonts::context();
        let (_, _, shapes) = run_section(&ctx, Vec::new(), &no_offers());
        assert!(!shapes.contains("Connect a track"));
    }

    #[test]
    fn the_gain_row_follows_the_connection_and_the_last_read() {
        let gain = Ok(SourceGain {
            db: 60.0,
            min_db: -20.0,
            max_db: 30.0,
        });
        assert!(matches!(
            gain_row_state(false, Some(&gain)),
            GainRow::Off(_)
        ));
        assert!(matches!(gain_row_state(true, None), GainRow::Off(_)));
        let none = Err("no".to_string());
        assert_eq!(
            gain_row_state(true, Some(&none)),
            GainRow::Off("No input gain for this source")
        );
        // A system volume above the offered range shows at the top of the knob.
        assert_eq!(
            gain_row_state(true, Some(&gain)),
            GainRow::Knob {
                db: 30.0,
                min: -20.0,
                max: 30.0
            }
        );
    }

    #[test]
    fn the_level_row_reads_the_peak_in_db_and_the_light_stays_until_clicked() {
        let (db, on) = level_row_state(0.5, true, false);
        assert!((db + 6.02).abs() < 0.05, "{db}");
        assert!(on);
        assert!(!level_row_state(0.5, false, false).1, "no clip, no light");
        assert!(!level_row_state(0.5, true, true).1, "a click clears it");
        assert_eq!(level_row_state(0.0, false, false).0, f32::NEG_INFINITY);
    }
}
