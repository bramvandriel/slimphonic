//! The source-and-level widget the Recording dialog (`audio_input_ui.rs`) and the Bus window
//! (`bus_window.rs`) share: the source tree (inputs or outputs, each category optional), the
//! Level row, the Gain row and the arm pills. Views in, actions out; the callers decide where
//! the pieces sit and what an action does.

use std::collections::HashMap;

use eframe::egui;

use super::bus_window::{audio_pick, port_rows_grouped_by_device, PortRow};
use super::widgets::popup_title;
use crate::app_bus_hardware::{PortGroup, PortPick};
use crate::app_inputs::TrackInputOffers;
use crate::app_state::LevelRow;
use crate::audio_input::{
    channel_picks, InputCapture, InputChannels, InputSource, InputSourceKind, SourceGain,
};
use crate::{truncate_label, ArmState, AudioInputBinding};

/// The source tree's height: fixed, it scrolls.
pub(crate) const SOURCE_LIST_HEIGHT: f32 = 480.0;
/// The Hidden category's folder for what the computer plays.
const INTERNAL_AUDIO_LABEL: &str = "Internal / computer audio";
/// Room around a pill's words, each side.
pub(crate) const PILL_PADDING: f32 = 24.0;

/// Same length limit `pulse_input::short_hardware_name` treats a
/// `device.product.name` as still trustworthy at -- chosen together,
/// intentionally the same number: this is the actual "fits on one line"
/// guarantee that limit exists to serve, a belt-and-braces truncation
/// for whichever candidate name `short_hardware_name` picked, however
/// long it still turned out to be (e.g. a long `alsa.mixer_name` on some
/// other device this app hasn't been tested against).
const SOURCE_LABEL_MAX_CHARS: usize = 30;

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

impl LevelInputs<'_> {
    /// Restarts the chart and the clip baseline when `owner` or its input is not the one the
    /// row last showed.
    pub(crate) fn follow(&mut self, owner: u64, current: Option<&AudioInputBinding>) {
        let key = Some((owner, current.map(|c| c.origin.clone())));
        if self.row.key != key {
            self.row.chart.reset();
            self.row.clip_baseline = self.capture.map_or(0, |c| c.clipped_blocks());
            self.row.key = key;
        }
    }
}

/// What a pick in the source tree asks for.
#[derive(Clone, Debug)]
pub(crate) enum SourceAction {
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
    /// An output port pick (the tree in its outputs mode).
    Port(PortPick),
}

/// Whose tree this is, and which opening of it: a folder's open state is keyed by both, so a
/// new opening starts folded again and two trees on one screen keep their own.
#[derive(Clone, Copy, Debug, Hash)]
pub(crate) struct TreeScope {
    pub owner: u64,
    pub epoch: u64,
}

/// A counter that goes up each time the popup or window `id` is opened anew: it is drawn only
/// while open, so a gap since the last drawn pass is a close. Fold the result into
/// `TreeScope::epoch`.
pub(crate) fn open_epoch(ctx: &egui::Context, id: egui::Id) -> u64 {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        let (last, epoch) = d.get_temp::<(u64, u64)>(id).unwrap_or((0, 0));
        let epoch = if pass > last + 1 { epoch + 1 } else { epoch };
        d.insert_temp(id, (pass, epoch));
        epoch
    })
}

/// Which of the input tree's categories to list.
#[derive(Clone, Copy, Debug)]
pub(crate) struct InputCategories {
    pub tracks: bool,
    pub interfaces: bool,
    pub hidden: bool,
}

impl InputCategories {
    pub const ALL: Self = Self {
        tracks: true,
        interfaces: true,
        hidden: true,
    };
}

/// What the tree lists.
pub(crate) enum TreeContents<'a> {
    Inputs {
        sources: &'a [InputSource],
        /// Every device pick already bound to some track (`bound_picks`).
        bound: &'a HashMap<(String, InputChannels), (u64, String)>,
        offers: &'a TrackInputOffers,
        current: Option<&'a AudioInputBinding>,
        categories: InputCategories,
    },
    /// Playback ports grouped by device, as mono ports or stereo pairs.
    Outputs {
        groups: &'a [PortGroup],
        current: Option<&'a PortPick>,
        stereo: bool,
    },
}

/// The source tree in a scroll area of the fixed `height` (the window does not change size as sources
/// come and go): Connected tracks, Audio interfaces (a collapsible device per source, its
/// picks below, a row taken by another track disabled and named, the row(s) matching the
/// current pick lit), then a folded Hidden category holding the internal outputs. Outputs mode
/// lists the devices alone.
pub(crate) fn draw_source_tree(
    ui: &mut egui::Ui,
    scope: TreeScope,
    contents: &TreeContents,
    height: f32,
) -> Option<SourceAction> {
    let mut action = None;
    egui::ScrollArea::vertical()
        .id_salt(("source_tree", scope.owner))
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let folder = |name: &str, open: bool| {
                egui::CollapsingHeader::new(name)
                    .id_salt((name, scope))
                    .default_open(open)
            };
            match contents {
                TreeContents::Inputs {
                    sources,
                    bound,
                    offers,
                    current,
                    categories,
                } => {
                    if categories.tracks {
                        folder("Connected tracks", true).show(ui, |ui| {
                            action = draw_track_rows(ui, scope, *current, offers).or(action.take());
                        });
                    }
                    // An empty category keeps its header and says so. An Application kind (not
                    // built, `plans/20260919.AudioInput.md`) never leaks into either list.
                    let of_kind = |kind: InputSourceKind| {
                        sources
                            .iter()
                            .filter(move |s| s.kind == kind)
                            .collect::<Vec<&InputSource>>()
                    };
                    if categories.interfaces {
                        folder("Audio interfaces", true).show(ui, |ui| {
                            let interfaces = of_kind(InputSourceKind::Interface);
                            if interfaces.is_empty() {
                                ui.weak("No input devices found (connecting…)");
                            }
                            for source in interfaces {
                                action = draw_source_rows(ui, source, scope, *current, bound)
                                    .or(action.take());
                            }
                        });
                    }
                    if categories.hidden {
                        folder("Hidden", false).show(ui, |ui| {
                            folder(INTERNAL_AUDIO_LABEL, false).show(ui, |ui| {
                                let monitors = of_kind(InputSourceKind::DesktopMonitor);
                                if monitors.is_empty() {
                                    ui.weak("None");
                                }
                                for source in monitors {
                                    action = draw_source_rows(ui, source, scope, *current, bound)
                                        .or(action.take());
                                }
                            });
                        });
                    }
                }
                TreeContents::Outputs {
                    groups,
                    current,
                    stereo,
                } => {
                    if groups.is_empty() {
                        ui.weak("No ports found");
                    }
                    for group in *groups {
                        action =
                            draw_output_rows(ui, group, scope, *current, *stereo).or(action.take());
                    }
                }
            }
        });
    action
}

/// One playback device as a folder over its mono ports or stereo pairs.
fn draw_output_rows(
    ui: &mut egui::Ui,
    group: &PortGroup,
    scope: TreeScope,
    current: Option<&PortPick>,
    stereo: bool,
) -> Option<SourceAction> {
    let picks = port_rows_grouped_by_device(std::slice::from_ref(group), stereo)
        .into_iter()
        .filter_map(|row| match row {
            PortRow::Port { index, label, .. } => {
                let pick = audio_pick(group, index, stereo)?;
                Some(Pick {
                    lit: current == Some(&pick),
                    label,
                    taken_by: None,
                    action: SourceAction::Port(pick),
                })
            }
            PortRow::Device(_) => None,
        })
        .collect();
    let id = ("output_device", &group.device, scope);
    draw_pick_folder(
        ui,
        id,
        truncate_label(&group.label, SOURCE_LABEL_MAX_CHARS),
        None,
        picks,
    )
}

/// One pick under a source: its label, whether it is the track's current input, and who else
/// holds it, if anyone.
struct Pick {
    label: String,
    lit: bool,
    taken_by: Option<String>,
    action: SourceAction,
}

/// A source (a connected track or an interface) as a folder, closed until opened, over its
/// picks: the one row look both kinds share.
fn draw_pick_folder(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    header: String,
    hover: Option<String>,
    picks: Vec<Pick>,
) -> Option<SourceAction> {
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
    scope: TreeScope,
    current: Option<&AudioInputBinding>,
    offers: &TrackInputOffers,
) -> Option<SourceAction> {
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
            action: SourceAction::ConnectTrack {
                source_track_id: *id,
                channels,
            },
        })
        .collect();
        let header = truncate_label(name, SOURCE_LABEL_MAX_CHARS);
        let id = ("connected_track", id, scope);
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
    scope: TreeScope,
    current: Option<&AudioInputBinding>,
    bound: &HashMap<(String, InputChannels), (u64, String)>,
) -> Option<SourceAction> {
    let picks = channel_picks(source.channels)
        .into_iter()
        .map(|(label, channels)| Pick {
            lit: current.is_some_and(|c| {
                c.device_source_id() == Some(&source.id) && c.channels == channels
            }),
            taken_by: bound
                .get(&(source.id.clone(), channels))
                .filter(|(id, _)| *id != scope.owner)
                .map(|(_, name)| name.clone()),
            action: SourceAction::Connect {
                source: source.clone(),
                channel_label: label.clone(),
                channels,
            },
            label,
        })
        .collect();
    let id = ("source_device", &source.id, scope);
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
/// What the Go wild button reads while its recording runs.
const STOP_RECORDING: &str = "Stop recording";

/// The width the arm pills and Go wild share: the widest label plus 12 px each side.
fn stack_pill_width(ui: &egui::Ui) -> f32 {
    ARM_CHOICES
        .iter()
        .map(|(_, label)| *label)
        .chain([GO_WILD, STOP_RECORDING])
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

/// The Go wild button, as wide as the arm pills above it; while its recording runs it reads
/// "Stop recording" and is the main window's Stop.
fn go_wild_pill(ui: &mut egui::Ui, connected: bool, recording: bool) -> egui::Response {
    let width = stack_pill_width(ui);
    let accent = crate::theme::palette().daw_accent;
    let label = if recording { STOP_RECORDING } else { GO_WILD };
    super::widgets::pill(ui, label, Some(width), false, accent, connected)
}

/// What the right pane asks for.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ArmPaneAction {
    SetArm(ArmState),
    /// The Gain knob settled on this many dB over the source's neutral point.
    SetGain(f32),
    RecordNow,
    /// "Stop recording" (Go wild while its recording runs): the main window's Stop.
    StopRecording,
}

/// The right pane: Level, Gain, the three arm-mode pills and Go wild (record now). The arm
/// pills and Go wild are disabled while no source is connected, since
/// `AudioInputBinding::arm` doesn't exist until then.
pub(crate) fn draw_arm_pane(
    ui: &mut egui::Ui,
    current: Option<&AudioInputBinding>,
    gain: Option<&Result<SourceGain, String>>,
    level: &mut LevelRow,
    capture: Option<&dyn InputCapture>,
    dt: f32,
    now: f64,
) -> Option<ArmPaneAction> {
    let mut action = None;
    draw_level_row(ui, level, capture, dt, now);
    ui.add_space(6.0);
    if let Some(db) = draw_gain_row(ui, gain_row_state(current.is_some(), gain)) {
        action = Some(ArmPaneAction::SetGain(db));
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
                action = Some(ArmPaneAction::SetArm(choice));
            }
        },
    );
    if arm == ArmState::RecordNow {
        ui.weak("Recording now: disarms on Stop");
    }
    ui.separator();
    let recording = arm == ArmState::RecordNow;
    if go_wild_pill(ui, connected, recording).clicked() {
        action = Some(if recording {
            ArmPaneAction::StopRecording
        } else {
            ArmPaneAction::RecordNow
        });
        // The dialog stays open on purpose: while the take runs its "Stop recording" pill is
        // at hand. A click outside still closes it.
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
    use crate::edit_history::GestureEdge;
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
            ui.data_mut(|d| d.remove_temp::<f32>(held_id));
            return;
        }
        // One system call per gesture: a drag or a run of wheel notches only moves the held
        // value; a reset or typed value settles at once.
        match super::widgets::knob_gesture_edge(ui, id, &response) {
            Some(GestureEdge::Instant) => {
                ui.data_mut(|d| d.remove_temp::<f32>(held_id));
                settled = Some(value);
            }
            Some(_) => ui.data_mut(|d| {
                d.insert_temp(held_id, value);
            }),
            None if held.is_some() && super::widgets::knob_gesture_over(ui, id, &response) => {
                ui.data_mut(|d| d.remove_temp::<f32>(held_id));
                settled = held;
            }
            None => {}
        }
        response.on_hover_text(GAIN_HOVER);
    });
    settled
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

    /// One frame of the Gain row at time `time` (seconds), with the knob's centre found by
    /// the first call; returns the settled value and the row's rect.
    fn gain_frame(
        ctx: &egui::Context,
        time: f64,
        events: impl FnOnce(egui::Pos2) -> Vec<egui::Event>,
        centre: Option<egui::Pos2>,
    ) -> (Option<f32>, egui::Pos2) {
        let input = |events| egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 200.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut settled = None;
        let mut knob = egui::Pos2::ZERO;
        let events = events(centre.unwrap_or(egui::pos2(60.0, 30.0)));
        crate::headless_frame::run_frame(ctx, input(events), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let row = GainRow::Knob {
                    db: 0.0,
                    min: -20.0,
                    max: 30.0,
                };
                let rect = ui
                    .scope(|ui| settled = draw_gain_row(ui, row))
                    .response
                    .rect;
                knob = rect.right_center() - egui::vec2(10.0, 0.0);
            });
        });
        (settled, knob)
    }

    #[test]
    fn a_run_of_wheel_notches_on_the_gain_knob_settles_once_when_it_ends() {
        let ctx = crate::fonts::context();
        let (_, _) = gain_frame(&ctx, 0.0, |_| Vec::new(), None);
        let (_, centre) = gain_frame(&ctx, 0.1, |_| Vec::new(), None);
        let notch = |at: egui::Pos2| {
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, 1.0),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                },
            ]
        };
        let mut settles = 0;
        for (i, time) in [1.0, 1.1, 1.2].into_iter().enumerate() {
            let (settled, _) = gain_frame(&ctx, time, notch, Some(centre));
            settles += usize::from(settled.is_some());
            assert!(settled.is_none(), "notch {i} settled the gain at once");
        }
        let (settled, _) = gain_frame(&ctx, 1.3, |_| Vec::new(), Some(centre));
        settles += usize::from(settled.is_some());
        assert_eq!(settles, 0, "still inside the settle window");
        let (settled, _) = gain_frame(&ctx, 2.0, |_| Vec::new(), Some(centre));
        assert!(settled.is_some(), "the run ends in one settled value");
    }

    const SCOPE: TreeScope = TreeScope { owner: 3, epoch: 0 };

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
    ) -> (Option<SourceAction>, egui::Rect, String) {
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
                let scope = ui.scope(|ui| draw_track_rows(ui, SCOPE, None, offers));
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
    ) -> Option<SourceAction> {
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
        let contents = TreeContents::Inputs {
            sources,
            bound: &bound,
            offers,
            current: None,
            categories: InputCategories::ALL,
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
                draw_source_tree(ui, SCOPE, &contents, SOURCE_LIST_HEIGHT);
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
                let wild = go_wild_pill(ui, true, false).rect;
                let stop = go_wild_pill(ui, true, true).rect;
                assert!((stop.width() - wild.width()).abs() < 0.5);
                widths.push((stack.width(), wild.width(), stack_pill_width(ui)));
            });
        });
        let (stack, wild, shared) = widths[0];
        assert!(
            (stack - shared).abs() < 0.5 && (wild - shared).abs() < 0.5,
            "{widths:?}"
        );
    }

    /// The right pane drawn for a binding armed as `arm`: the action a click on the pill
    /// labelled `label` returns, and whether that label was painted at all.
    fn click_arm_pane(arm: ArmState, label: &str) -> (bool, Option<ArmPaneAction>) {
        let (shown, action, _) = click_arm_pane_in_a_popup(arm, label);
        (shown, action)
    }

    /// `click_arm_pane`, with a popup held open the way the picker's is, and whether any
    /// popup is still open after the click.
    fn click_arm_pane_in_a_popup(
        arm: ArmState,
        label: &str,
    ) -> (bool, Option<ArmPaneAction>, bool) {
        let ctx = crate::fonts::context();
        let popup = egui::Id::new("arm pane popup");
        let binding = AudioInputBinding {
            origin: crate::InputOrigin::Device {
                source_id: "s".to_string(),
                source_channels: 1,
                source_name: None,
            },
            channels: crate::audio_input::InputChannels::Mono(0),
            display_name: "Test".to_string(),
            arm,
        };
        let mut level = LevelRow::new();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 800.0));
        let mut frame = |events: Vec<egui::Event>| {
            let mut action = None;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    action = draw_arm_pane(ui, Some(&binding), None, &mut level, None, 0.016, 0.0);
                });
            });
            (out, action)
        };
        let (out, _) = frame(Vec::new());
        let (out2, _) = frame(Vec::new());
        let _ = out;
        let Some(rect) = crate::ui::panel_probe::find_text(&out2.shapes, label) else {
            return (false, None, true);
        };
        let pos = rect.center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(pos)]);
        frame(vec![button(true)]);
        // Opened in the click's own frame, which is as long as egui keeps an unshown popup.
        egui::Popup::open_id(&ctx, popup);
        let (_, action) = frame(vec![button(false)]);
        (true, action, egui::Popup::is_any_open(&ctx))
    }

    #[test]
    fn a_go_wild_click_leaves_the_dialog_open() {
        let (shown, action, open) = click_arm_pane_in_a_popup(ArmState::Off, GO_WILD);
        assert!(shown && matches!(action, Some(ArmPaneAction::RecordNow)));
        assert!(open, "the dialog stays open behind Go wild");
    }

    #[test]
    fn a_stop_recording_click_leaves_the_dialog_open() {
        let (shown, action, open) = click_arm_pane_in_a_popup(ArmState::RecordNow, STOP_RECORDING);
        assert!(shown && matches!(action, Some(ArmPaneAction::StopRecording)));
        assert!(open, "the dialog stays open behind Stop recording");
    }

    #[test]
    fn go_wild_reads_stop_recording_while_recording_and_a_click_asks_for_the_stop() {
        let (shown, action) = click_arm_pane(ArmState::RecordNow, STOP_RECORDING);
        assert!(shown);
        assert!(
            matches!(action, Some(ArmPaneAction::StopRecording)),
            "{action:?}"
        );
        let (old_label, _) = click_arm_pane(ArmState::RecordNow, GO_WILD);
        assert!(!old_label, "Go wild is replaced, not joined");
    }

    #[test]
    fn go_wild_reads_as_before_while_not_recording() {
        let (shown, action) = click_arm_pane(ArmState::Off, GO_WILD);
        assert!(shown);
        assert!(
            matches!(action, Some(ArmPaneAction::RecordNow)),
            "{action:?}"
        );
        let (stop_label, _) = click_arm_pane(ArmState::Off, STOP_RECORDING);
        assert!(!stop_label);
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

    /// One frame of the tree over `contents`, `events` as input; its action and painted text.
    fn tree_frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        scope: TreeScope,
        contents: &TreeContents,
    ) -> (Option<SourceAction>, egui::Rect, String) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let mut result = (None, egui::Rect::NOTHING);
        let output = crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let scoped =
                    ui.scope(|ui| draw_source_tree(ui, scope, contents, SOURCE_LIST_HEIGHT));
                result = (scoped.inner, scoped.response.rect);
            });
        });
        (result.0, result.1, format!("{:?}", output.shapes))
    }

    #[test]
    fn the_source_tree_lists_only_the_categories_it_is_given() {
        let ctx = crate::fonts::context();
        let sources = [source(InputSourceKind::Interface)];
        let offers = no_offers();
        let bound = HashMap::new();
        let shapes = |categories| {
            let contents = TreeContents::Inputs {
                sources: &sources,
                bound: &bound,
                offers: &offers,
                current: None,
                categories,
            };
            tree_frame(&ctx, Vec::new(), SCOPE, &contents).2
        };
        let interfaces_only = shapes(InputCategories {
            tracks: false,
            interfaces: true,
            hidden: false,
        });
        assert!(interfaces_only.contains("Audio interfaces"));
        assert!(!interfaces_only.contains("Connected tracks"));
        assert!(!interfaces_only.contains("Hidden"));
        let tracks_only = shapes(InputCategories {
            tracks: true,
            interfaces: false,
            hidden: false,
        });
        assert!(tracks_only.contains("Connected tracks"));
        assert!(!tracks_only.contains("Audio interfaces"));
    }

    #[test]
    fn the_tree_in_outputs_mode_lists_devices_and_picks_a_port() {
        let ctx = crate::fonts::context();
        let groups = [PortGroup {
            device: "dev".to_string(),
            label: "Speakers".to_string(),
            ports: vec!["dev:out_FL".to_string(), "dev:out_FR".to_string()],
        }];
        let contents = TreeContents::Outputs {
            groups: &groups,
            current: None,
            stereo: true,
        };
        let (_, rect, shapes) = tree_frame(&ctx, Vec::new(), SCOPE, &contents);
        assert!(shapes.contains("Speakers") && !shapes.contains("Audio interfaces"));
        let header = egui::pos2(rect.left() + 30.0, rect.top() + 8.0);
        let press = |pressed| egui::Event::PointerButton {
            pos: header,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        tree_frame(
            &ctx,
            vec![egui::Event::PointerMoved(header)],
            SCOPE,
            &contents,
        );
        tree_frame(&ctx, vec![press(true)], SCOPE, &contents);
        tree_frame(&ctx, vec![press(false)], SCOPE, &contents);
        let (_, _, shapes) = tree_frame(&ctx, Vec::new(), SCOPE, &contents);
        assert!(shapes.contains("FL + FR"), "the pair is a pick");
    }

    #[test]
    fn reopening_the_dialog_folds_the_channels_again() {
        let ctx = crate::fonts::context();
        let sources = [source(InputSourceKind::Interface)];
        let offers = no_offers();
        let bound = HashMap::new();
        let contents = TreeContents::Inputs {
            sources: &sources,
            bound: &bound,
            offers: &offers,
            current: None,
            categories: InputCategories {
                tracks: false,
                interfaces: true,
                hidden: false,
            },
        };
        let open_id = egui::Id::new("test_open");
        // One frame as the popup draws it: the epoch first, then the tree.
        let frame = |events: Vec<egui::Event>| {
            let mut epoch = 0;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 800.0),
                )),
                events,
                ..Default::default()
            };
            let mut rect = egui::Rect::NOTHING;
            let output = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    epoch = open_epoch(ui.ctx(), open_id);
                    let scope = TreeScope { owner: 3, epoch };
                    let scoped =
                        ui.scope(|ui| draw_source_tree(ui, scope, &contents, SOURCE_LIST_HEIGHT));
                    rect = scoped.response.rect;
                });
            });
            (rect, format!("{:?}", output.shapes))
        };
        let (rect, shapes) = frame(Vec::new());
        assert!(!shapes.contains("L+R"));
        // Unfold the interface: click down the rows below the category line until its
        // channels show.
        let mut y = rect.top() + 24.0;
        while !frame(Vec::new()).1.contains("L+R") && y < rect.top() + 130.0 {
            let pos = egui::pos2(rect.left() + 38.0, y);
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            frame(vec![egui::Event::PointerMoved(pos)]);
            frame(vec![press(true)]);
            frame(vec![press(false)]);
            y += 6.0;
        }
        assert!(frame(Vec::new()).1.contains("L+R"), "unfolded");
        // A frame without the dialog drawn is a close; the next draw is a fresh opening.
        let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |_| {});
        assert!(!frame(Vec::new()).1.contains("L+R"), "folded again");
    }
}
