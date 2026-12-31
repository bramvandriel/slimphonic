//! The source-and-level widget the Recording dialog (`audio_input_ui.rs`) and the Bus window
//! (`bus_window.rs`) share: the source tree (inputs or outputs, each category optional), the
//! Level row, the Gain row and the arm pills. Views in, actions out; the callers decide where
//! the pieces sit and what an action does.

use std::collections::HashMap;

use eframe::egui;

use super::bus_window::{audio_pick, port_rows_grouped_by_device, PortRow};
use super::file_browser::{selectable_row, NavItem, TreeNav};
use super::widgets::popup_title;
use crate::app_bus_hardware::{PortGroup, PortPick};
use crate::app_inputs::TrackInputOffers;
use crate::app_state::LevelRow;
use crate::audio_input::{
    channel_picks, InputCapture, InputChannels, InputSource, InputSourceKind, SourceGain,
};
use crate::{truncate_label, ArmState, AudioInputBinding, InputOrigin};

/// The source tree's height: fixed, it scrolls.
pub(crate) const SOURCE_LIST_HEIGHT: f32 = 480.0;
/// The Hidden category's folder for what the computer plays.
const INTERNAL_AUDIO_LABEL: &str = "Internal / computer audio";
/// The right pane's title before a source is chosen.
const NO_SOURCE_TITLE: &str = "(none selected)";
/// The longest the right pane's title runs: the column's width at the title's size.
const TITLE_MAX_CHARS: usize = 26;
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
        text.push('\n');
        text.push_str(crate::texts::text("input.internal_feedback"));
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
    /// Restarts the chart when the owner, its input or the opening is not the one the row last
    /// showed, and discards the peak the capture gathered while no dialog drew (the first
    /// reading would be the loudest moment since the last opening). Only the open dialog
    /// calls this.
    pub(crate) fn follow(&mut self, scope: TreeScope, current: Option<&AudioInputBinding>) {
        let key = Some((scope.owner, current.map(|c| c.origin.clone()), scope.epoch));
        if self.row.key != key {
            self.row.chart.reset();
            self.row.light.reset();
            self.row.clip_linger_left = 0.0;
            if let Some(capture) = self.capture {
                capture.take_peak_hold();
            }
            self.row.key = key;
        }
    }
}

/// What a pick in the source tree asks for.
#[derive(Clone, Debug, PartialEq)]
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
/// come and go): Connected tracks, Audio interfaces (a collapsible device per sound card, its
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
    let nav_id = egui::Id::new(("source_tree_nav", scope));
    let mut nav: Nav = ui.data(|d| d.get_temp(nav_id)).unwrap_or_default();
    nav.begin();
    egui::ScrollArea::vertical()
        .id_salt(("source_tree", scope.owner))
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            match contents {
                TreeContents::Inputs {
                    sources,
                    bound,
                    offers,
                    current,
                    categories,
                } => {
                    if categories.tracks {
                        nav.fold(
                            ui,
                            0,
                            ("Connected tracks", scope),
                            "Connected tracks",
                            true,
                            |nav, ui| {
                                action = draw_track_rows(ui, nav, scope, *current, offers)
                                    .or(action.take());
                            },
                        );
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
                        let title = "Audio interfaces";
                        nav.fold(ui, 0, (title, scope), title, true, |nav, ui| {
                            let interfaces = of_kind(InputSourceKind::Interface);
                            if interfaces.is_empty() {
                                ui.weak("No input devices found (connecting…)");
                            }
                            let groups = device_groups(interfaces);
                            for (group, label) in groups.iter().zip(unique_labels(&groups)) {
                                action =
                                    draw_device(ui, nav, 1, group, label, scope, *current, bound)
                                        .or(action.take());
                            }
                        });
                    }
                    if categories.hidden {
                        nav.fold(ui, 0, ("Hidden", scope), "Hidden", false, |nav, ui| {
                            let title = INTERNAL_AUDIO_LABEL;
                            nav.fold(ui, 1, (title, scope), title, false, |nav, ui| {
                                let monitors = of_kind(InputSourceKind::DesktopMonitor);
                                if monitors.is_empty() {
                                    ui.weak("None");
                                }
                                for source in monitors {
                                    let label = source_row_label(source);
                                    let group = [source];
                                    action = draw_device(
                                        ui, nav, 2, &group, label, scope, *current, bound,
                                    )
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
                        action = draw_output_rows(ui, &mut nav, group, scope, *current, *stereo)
                            .or(action.take());
                    }
                }
            }
        });
    let out = nav.finish(ui.ctx(), None);
    if let (true, Some(NavItem::Item(pick))) = (out.enter, &nav.selected) {
        action = Some(pick.clone());
    }
    ui.data_mut(|d| d.insert_temp(nav_id, nav));
    action
}

/// The tree's navigator: a folder is an egui header, a pick is the action Enter asks for.
type Nav = TreeNav<NavItem<SourceAction>>;

/// One playback device as a folder over its mono ports or stereo pairs.
fn draw_output_rows(
    ui: &mut egui::Ui,
    nav: &mut Nav,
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
        nav,
        0,
        scope,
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

/// A source (a connected track or an interface) as a folder over its picks: the one row look
/// both kinds share. Closed on a new opening unless it holds the lit pick, which is then
/// scrolled into view once per opening.
#[allow(clippy::too_many_arguments)]
fn draw_pick_folder(
    ui: &mut egui::Ui,
    nav: &mut Nav,
    depth: usize,
    scope: TreeScope,
    id: impl std::hash::Hash + Copy,
    header: String,
    hover: Option<String>,
    picks: Vec<Pick>,
) -> Option<SourceAction> {
    let mut action = None;
    let holds_lit = picks.iter().any(|p| p.lit);
    let active = nav.active;
    let folder = nav.fold(ui, depth, id, header, holds_lit, |nav, ui| {
        for pick in picks {
            let mut add = |ui: &mut egui::Ui| {
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    let response = ui.add_enabled(
                        pick.taken_by.is_none(),
                        egui::Button::selectable(pick.lit, &pick.label),
                    );
                    if pick.lit {
                        scroll_to_lit_once(ui, scope, &response);
                    }
                    if response.clicked() {
                        action = Some(pick.action.clone());
                    }
                    if let Some(other) = &pick.taken_by {
                        ui.weak(format!("(used by {other})"));
                    }
                    response
                })
                .inner
            };
            // A row another track holds cannot be picked, so the keys skip it.
            if pick.taken_by.is_some() {
                add(ui);
            } else {
                let key = NavItem::Item(pick.action.clone());
                // The arrows start at the current pick.
                if pick.lit && nav.selected.is_none() {
                    nav.selected = Some(key.clone());
                }
                nav.row(key, depth + 1, None, |sel| {
                    selectable_row(ui, sel, active, &mut add)
                });
            }
        }
    });
    if let Some(text) = hover {
        folder.on_hover_text(text);
    }
    action
}

/// Scrolls the lit row into view on the first pass of an opening (`scope.epoch`); the user's
/// own scrolling is left alone afterwards.
fn scroll_to_lit_once(ui: &egui::Ui, scope: TreeScope, row: &egui::Response) {
    // One slot per owner holding the last opening scrolled, so openings do not pile up.
    let done_id = egui::Id::new(("source_tree_scrolled", scope.owner));
    if ui.data(|d| d.get_temp::<u64>(done_id)) != Some(scope.epoch) {
        row.scroll_to_me(Some(egui::Align::Center));
        ui.data_mut(|d| d.insert_temp(done_id, scope.epoch));
    }
}

/// The "Connected tracks" folder: each track already roped into this one, with its Mono and
/// Stereo picks. A new one comes from pulling a rope in the Mixer.
fn draw_track_rows(
    ui: &mut egui::Ui,
    nav: &mut Nav,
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
        if let Some(a) = draw_pick_folder(ui, nav, 1, scope, id, header, None, picks) {
            action = Some(a);
        }
    }
    action
}

/// What groups sources into one device: the sound card, else the product name; a source with
/// neither stands alone.
#[derive(PartialEq, Eq)]
enum DeviceKey<'a> {
    Card(u32),
    Product(&'a str),
    Alone(&'a str),
}

fn device_key(source: &InputSource) -> DeviceKey<'_> {
    match (source.card, source.product_name.as_deref()) {
        (Some(card), _) => DeviceKey::Card(card),
        (None, Some(product)) => DeviceKey::Product(product),
        (None, None) => DeviceKey::Alone(&source.id),
    }
}

/// The sources as devices, in the order each device first appears.
fn device_groups<'a>(sources: Vec<&'a InputSource>) -> Vec<Vec<&'a InputSource>> {
    let mut groups: Vec<(DeviceKey<'a>, Vec<&'a InputSource>)> = Vec::new();
    for source in sources {
        let key = device_key(source);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, members)) => members.push(source),
            None => groups.push((key, vec![source])),
        }
    }
    groups.into_iter().map(|(_, members)| members).collect()
}

/// A device's folder name: a lone source keeps its own row label; a card with several is named
/// after the hardware.
fn device_label(group: &[&InputSource]) -> String {
    match group {
        [only] => source_row_label(only),
        [first, ..] => {
            let name = first.product_name.as_deref().unwrap_or(&first.display_name);
            truncate_label(name, SOURCE_LABEL_MAX_CHARS)
        }
        [] => String::new(),
    }
}

/// The devices' folder names, a second device of the same name told apart as "(2)".
fn unique_labels(groups: &[Vec<&InputSource>]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    groups
        .iter()
        .map(|group| {
            let label = device_label(group);
            let n = seen.iter().filter(|l| **l == label).count() + 1;
            seen.push(label.clone());
            if n > 1 {
                format!("{label} ({n})")
            } else {
                label
            }
        })
        .collect()
}

/// One row under a device: what it reads as, which source and channels it binds.
struct DevicePick<'a> {
    label: String,
    source: &'a InputSource,
    /// The `channel_picks` label the new track's name is built from.
    channel_label: String,
    channels: InputChannels,
}

/// One input of an audio interface, as a flat list names it.
pub(crate) struct MicPick {
    /// "Device, pick", from the tree's own names.
    pub label: String,
    pub source: InputSource,
    pub channel_label: String,
    pub channels: InputChannels,
}

/// The picks under the tree's "Audio interfaces", in its order.
pub(crate) fn interface_picks(sources: &[InputSource]) -> Vec<MicPick> {
    let interfaces = sources
        .iter()
        .filter(|s| s.kind == InputSourceKind::Interface)
        .collect();
    let groups = device_groups(interfaces);
    let mut picks = Vec::new();
    for (group, device) in groups.iter().zip(unique_labels(&groups)) {
        picks.extend(device_picks(group, None).into_iter().map(|pick| MicPick {
            label: format!("{device}, {}", pick.label),
            source: pick.source.clone(),
            channel_label: pick.channel_label,
            channels: pick.channels,
        }));
    }
    picks
}

/// A device's picks. A lone source offers `channel_picks`. A card with several sources offers
/// one row per source named by its port ("Mic In 1L"): the one-channel sources first, then
/// the wider ones, each in id order (the system numbers the inputs in its ids). A wider source
/// offers its sides as well as the whole, labelled with its port ("Stereo Line In L+R L"), unless
/// the card has at least as many one-channel sources as its wider sources have channels: nothing
/// the system gives (ids, port names) says which mono source is which side, but then every side
/// already exists as a mono pick and only the whole is offered. A saved one-side binding always
/// keeps its row, lit.
fn device_picks<'a>(
    group: &[&'a InputSource],
    current: Option<&AudioInputBinding>,
) -> Vec<DevicePick<'a>> {
    if let [only] = group {
        return channel_picks(only.channels)
            .into_iter()
            .map(|(label, channels)| DevicePick {
                channel_label: label.clone(),
                label,
                source: only,
                channels,
            })
            .collect();
    }
    let mut sorted = group.to_vec();
    sorted.sort_by(|a, b| (a.channels != 1, &a.id).cmp(&(b.channels != 1, &b.id)));
    let mono_sources = group.iter().filter(|s| s.channels == 1).count();
    let wide_channels: usize = group
        .iter()
        .filter(|s| s.channels > 1)
        .map(|s| usize::from(s.channels))
        .sum();
    let sides_exist_as_mono = mono_sources >= wide_channels;
    let mut picks = Vec::new();
    for source in sorted {
        let port = source
            .port_description
            .as_deref()
            .unwrap_or(&source.display_name);
        let own = channel_picks(source.channels);
        if source.channels == 1 {
            // The last pick of `channel_picks` is the whole source: "In 1" or "L+R".
            let Some((channel_label, channels)) = own.into_iter().last() else {
                continue;
            };
            picks.push(DevicePick {
                label: port.to_string(),
                source,
                channel_label,
                channels,
            });
        } else {
            let whole = own.len().saturating_sub(1);
            picks.extend(
                own.into_iter()
                    .enumerate()
                    .filter(|(i, (_, channels))| {
                        !sides_exist_as_mono || *i == whole || binds(current, source, *channels)
                    })
                    .map(|(_, (channel_label, channels))| DevicePick {
                        label: format!("{port} {channel_label}"),
                        source,
                        channel_label,
                        channels,
                    }),
            );
        }
    }
    picks
}

/// Whether the saved binding reads exactly this source and channels.
fn binds(
    current: Option<&AudioInputBinding>,
    source: &InputSource,
    channels: InputChannels,
) -> bool {
    current
        .is_some_and(|c| c.device_source_id() == Some(source.id.as_str()) && c.channels == channels)
}

/// One device (an interface's card or a monitor) as a folder over its picks.
#[allow(clippy::too_many_arguments)]
fn draw_device(
    ui: &mut egui::Ui,
    nav: &mut Nav,
    depth: usize,
    group: &[&InputSource],
    label: String,
    scope: TreeScope,
    current: Option<&AudioInputBinding>,
    bound: &HashMap<(String, InputChannels), (u64, String)>,
) -> Option<SourceAction> {
    let picks = device_picks(group, current)
        .into_iter()
        .map(|pick| {
            let id = &pick.source.id;
            Pick {
                lit: binds(current, pick.source, pick.channels),
                taken_by: bound
                    .get(&(id.clone(), pick.channels))
                    .filter(|(owner, _)| *owner != scope.owner)
                    .map(|(_, name)| name.clone()),
                action: SourceAction::Connect {
                    source: pick.source.clone(),
                    channel_label: pick.channel_label,
                    channels: pick.channels,
                },
                label: pick.label,
            }
        })
        .collect();
    let first = group.iter().map(|s| &s.id).min()?;
    let hover = match group {
        [only] => Some(source_hover_text(only)),
        _ => None,
    };
    draw_pick_folder(
        ui,
        nav,
        depth,
        scope,
        ("source_device", first, scope),
        label,
        hover,
        picks,
    )
}

/// The right pane's title: "(none selected)" until a source is chosen, then the tree's own
/// name for the device and for the pick ("Internal Microphone, L"), or the roped track's name.
pub(crate) fn binding_title(
    current: Option<&AudioInputBinding>,
    sources: &[InputSource],
    offers: &TrackInputOffers,
) -> String {
    let Some(binding) = current else {
        return NO_SOURCE_TITLE.to_string();
    };
    let title = match &binding.origin {
        InputOrigin::Track { source_track_id } => offers
            .roped
            .iter()
            .find(|(id, _)| id == source_track_id)
            .map(|(_, name)| name.clone())
            .or_else(|| {
                let why = offers.unresolved.as_ref()?;
                Some(format!("{} ({why})", binding.display_name))
            }),
        InputOrigin::Device { source_id, .. } => device_pick_title(sources, source_id, binding),
        InputOrigin::Parent => None,
    };
    let title = title.unwrap_or_else(|| binding.display_name.clone());
    truncate_label(&title, TITLE_MAX_CHARS)
}

/// "Device, pick" for a source the list still has, built from the tree's own labels.
fn device_pick_title(
    sources: &[InputSource],
    source_id: &str,
    binding: &AudioInputBinding,
) -> Option<String> {
    let source = sources.iter().find(|s| s.id == source_id)?;
    let peers: Vec<&InputSource> = if source.kind == InputSourceKind::Interface {
        sources
            .iter()
            .filter(|s| s.kind == source.kind && device_key(s) == device_key(source))
            .collect()
    } else {
        vec![source]
    };
    let pick = device_picks(&peers, Some(binding))
        .into_iter()
        .find(|p| p.source.id == source_id && p.channels == binding.channels)?;
    Some(format!("{}, {}", device_label(&peers), pick.label))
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

/// The right pane: the chosen source's Level, Gain, the three arm-mode pills and Go wild (record now). The arm
/// pills and Go wild are disabled while no source is connected, since
/// `AudioInputBinding::arm` doesn't exist until then.
pub(crate) fn draw_arm_pane(
    ui: &mut egui::Ui,
    current: Option<&AudioInputBinding>,
    gain: Option<&Result<SourceGain, String>>,
    level: &mut LevelInputs,
    title: &str,
    dt: f32,
    now: f64,
) -> Option<ArmPaneAction> {
    let mut action = None;
    draw_level_row(ui, level, title, dt, now);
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

const LEVEL_CHART_HEIGHT: f32 = 40.0;

/// The Level row: the input's loudness chart (the one widget the Master row uses: a click
/// cycles LUFS, dB and dB(A)) and a light that reads like the Mixer's VU discs: filled by the
/// held peak and flickering while it is at full scale and for `INPUT_CLIP_LINGER_SECONDS` after, in
/// every chart mode. Empty and dark
/// without a connected input.
fn draw_level_row(ui: &mut egui::Ui, level: &mut LevelInputs, title: &str, dt: f32, now: f64) {
    use super::widgets::{loudness_chart, vu_light_ui, KnobSize, LoudnessReadings};
    popup_title(ui, title);
    let light = KnobSize::M.px();
    let LevelInputs { row, capture } = level;
    ui.horizontal(|ui| {
        let gap = ui.spacing().item_spacing.x;
        let width = (ui.available_width() - light - gap).max(1.0);
        let rect =
            egui::Rect::from_min_size(ui.cursor().min, egui::vec2(width, LEVEL_CHART_HEIGHT));
        // The capture meters loudness only while a chart asks for it, and this is that chart.
        if let Some(c) = capture {
            c.want_level_meter();
        }
        let peak_db = crate::metering::dbfs_peak(&[capture.map_or(0.0, |c| c.take_peak_hold())]);
        let readings = LoudnessReadings {
            lufs: capture.map_or(f32::NEG_INFINITY, |c| c.level_lufs()),
            db: peak_db,
            dba: capture.map_or(f32::NEG_INFINITY, |c| c.level_dba()),
        };
        let color = ui.visuals().selection.bg_fill;
        loudness_chart(ui, rect, &mut row.chart, dt, now, readings, color, &[]);
        let (fill, at_full_scale, _) = super::mixer::vu_fill_and_clip(
            row.light.update(peak_db, dt),
            color,
            crate::metering::INPUT_FULL_SCALE_DBFS,
        );
        // The flicker outlives the reading, so a lone clipped block is seen; the fill does not.
        row.clip_linger_left = if at_full_scale {
            crate::metering::INPUT_CLIP_LINGER_SECONDS
        } else {
            (row.clip_linger_left - dt).max(0.0)
        };
        let over = row.clip_linger_left > 0.0;
        vu_light_ui(
            ui,
            egui::Id::new("input_clip_light"),
            KnobSize::M,
            fill,
            over,
        )
        .on_hover_text(crate::texts::text("input.clip"));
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
        response.on_hover_text(crate::texts::text("input.gain"));
    });
    settled
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::audio_input_ui::{draw_input_dialog_popup, InputDialogAction, InputDialogView};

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
            card: None,
            port_description: None,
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
                let scope =
                    ui.scope(|ui| draw_track_rows(ui, &mut Nav::default(), SCOPE, None, offers));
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
    fn the_arrows_fold_and_walk_the_source_tree_and_enter_picks() {
        let ctx = crate::fonts::context();
        let offers = TrackInputOffers {
            roped: vec![(7, "Drums".to_string())],
            ..Default::default()
        };
        let contents = TreeContents::Inputs {
            sources: &[],
            bound: &HashMap::new(),
            offers: &offers,
            current: None,
            categories: InputCategories {
                tracks: true,
                interfaces: false,
                hidden: false,
            },
        };
        use egui::Key;
        let mut picked = None;
        // Connected tracks, the Drums folder (Right opens it and stays), its Mono pick.
        for key in [
            Key::ArrowDown,
            Key::ArrowDown,
            Key::ArrowRight,
            Key::ArrowDown,
            Key::Enter,
        ] {
            // The key's frame, then a quiet one that draws what the key opened.
            for events in [vec![crate::ui::panel_probe::key_press(key)], Vec::new()] {
                let frame = tree_frame(&ctx, events, SCOPE, &contents);
                picked = picked.or(frame.0);
            }
        }
        assert_eq!(
            picked,
            Some(SourceAction::ConnectTrack {
                source_track_id: 7,
                channels: InputChannels::Mono(0)
            })
        );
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

    /// Where a test clicks the input dialog.
    enum DialogClick<'a> {
        /// The pill labelled so, inside the popup.
        Label(&'a str),
        /// Far from the popup.
        Outside,
    }

    /// The input dialog drawn through its real popup (`draw_input_dialog_popup`) for a binding
    /// armed as `arm`, opened as a click on its anchor does: whether the click's target was
    /// painted, the action the click returned, and whether any popup is still open after it.
    fn click_the_dialog(
        arm: ArmState,
        target: DialogClick,
    ) -> (bool, Option<InputDialogAction>, bool) {
        let ctx = crate::fonts::context();
        let popup = egui::Id::new("input dialog popup");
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
        let sources = [source(InputSourceKind::Interface)];
        let bound = HashMap::new();
        let offers = no_offers();
        let mut level = LevelRow::new();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 900.0));
        let mut frame = |events: Vec<egui::Event>| {
            let mut action = None;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let anchor = ui.allocate_response(egui::vec2(80.0, 20.0), egui::Sense::click());
                    let view = InputDialogView {
                        sources: &sources,
                        bound: &bound,
                        offers: &offers,
                        gain: None,
                    };
                    let inputs = LevelInputs {
                        row: &mut level,
                        capture: None,
                    };
                    action = draw_input_dialog_popup(
                        ui,
                        popup,
                        &anchor,
                        &view,
                        1,
                        Some(&binding),
                        inputs,
                    );
                });
            });
            (out, action)
        };
        egui::Popup::open_id(&ctx, popup);
        frame(Vec::new());
        let (out, _) = frame(Vec::new());
        let pos = match target {
            DialogClick::Label(label) => {
                let Some(rect) = crate::ui::panel_probe::find_text(&out.shapes, label) else {
                    return (false, None, true);
                };
                rect.center()
            }
            DialogClick::Outside => egui::pos2(880.0, 880.0),
        };
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(pos)]);
        frame(vec![button(true)]);
        let (_, action) = frame(vec![button(false)]);
        // One more frame: a popup closes on the click and is gone the frame after.
        frame(Vec::new());
        (true, action, egui::Popup::is_any_open(&ctx))
    }

    fn click_arm_pane(arm: ArmState, label: &str) -> (bool, Option<InputDialogAction>) {
        let (shown, action, _) = click_the_dialog(arm, DialogClick::Label(label));
        (shown, action)
    }

    #[test]
    fn a_go_wild_click_leaves_the_dialog_open() {
        let (shown, action, open) = click_the_dialog(ArmState::Off, DialogClick::Label(GO_WILD));
        assert!(shown && matches!(action, Some(InputDialogAction::RecordNow)));
        assert!(open, "the dialog stays open behind Go wild");
    }

    #[test]
    fn a_click_outside_the_dialog_closes_it() {
        let (shown, action, open) = click_the_dialog(ArmState::Off, DialogClick::Outside);
        assert!(shown && action.is_none());
        assert!(!open, "the dialog closes on a click outside");
    }

    #[test]
    fn a_stop_recording_click_leaves_the_dialog_open() {
        let (shown, action, open) =
            click_the_dialog(ArmState::RecordNow, DialogClick::Label(STOP_RECORDING));
        assert!(shown && matches!(action, Some(InputDialogAction::StopRecording)));
        assert!(open, "the dialog stays open behind Stop recording");
    }

    #[test]
    fn go_wild_reads_stop_recording_while_recording_and_a_click_asks_for_the_stop() {
        let (shown, action) = click_arm_pane(ArmState::RecordNow, STOP_RECORDING);
        assert!(shown);
        assert!(
            matches!(action, Some(InputDialogAction::StopRecording)),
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
            matches!(action, Some(InputDialogAction::RecordNow)),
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
            ..Default::default()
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
            ..Default::default()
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

    /// One source of a card, as the system lists it.
    fn card_source(
        card: u32,
        id: &str,
        port: &str,
        channels: u8,
        kind: InputSourceKind,
    ) -> InputSource {
        InputSource {
            id: id.to_string(),
            display_name: format!("Card {card} {port}"),
            product_name: Some(if card == 1 { "M4" } else { "Internal Mic Chip" }.to_string()),
            mic_port: None,
            card: Some(card),
            port_description: Some(port.to_string()),
            channels,
            kind,
            monitors_default_output: false,
        }
    }

    /// A MOTU M4's six sources in the order the system lists them (reversed), the built-in
    /// stereo microphone, and three monitors.
    fn m4_and_builtin() -> Vec<InputSource> {
        let m4 =
            |id: &str, port: &str, ch| card_source(1, id, port, ch, InputSourceKind::Interface);
        let mut builtin = card_source(
            0,
            "builtin",
            "Internal Microphone",
            2,
            InputSourceKind::Interface,
        );
        builtin.mic_port = Some("Internal Microphone".to_string());
        let monitor =
            |id: &str, card| card_source(card, id, "Monitor", 2, InputSourceKind::DesktopMonitor);
        vec![
            builtin,
            m4("m4_stereo_in_0_2_3", "Stereo Line In L+R", 2),
            m4("m4_stereo_in_0_0_1", "Stereo Mic In 1L+1R", 2),
            m4("m4_mono_in_0_3", "Line In R", 1),
            m4("m4_mono_in_0_2", "Line In L", 1),
            m4("m4_mono_in_0_1", "Mic In 2R", 1),
            m4("m4_mono_in_0_0", "Mic In 1L", 1),
            monitor("mon_a", 1),
            monitor("mon_b", 1),
            monitor("mon_c", 0),
        ]
    }

    fn interfaces(sources: &[InputSource]) -> Vec<&InputSource> {
        sources
            .iter()
            .filter(|s| s.kind == InputSourceKind::Interface)
            .collect()
    }

    fn pick_labels(group: &[&InputSource]) -> Vec<String> {
        device_picks(group, None)
            .into_iter()
            .map(|p| p.label)
            .collect()
    }

    #[test]
    fn an_m4_and_a_built_in_microphone_are_two_folders_not_seven() {
        let sources = m4_and_builtin();
        let groups = device_groups(interfaces(&sources));
        assert_eq!(groups.len(), 2, "one folder per card");
        assert_eq!(unique_labels(&groups), ["Internal Microphone", "M4"]);
        assert_eq!(pick_labels(&groups[0]), ["L", "R", "L+R"]);
        assert_eq!(
            pick_labels(&groups[1]),
            [
                "Mic In 1L",
                "Mic In 2R",
                "Line In L",
                "Line In R",
                "Stereo Mic In 1L+1R L+R",
                "Stereo Line In L+R L+R",
            ],
            "four mono sources, then the two stereo ones: their sides are the mono sources"
        );
    }

    #[test]
    fn an_m4_pick_binds_the_same_source_and_channels_the_single_source_tree_did() {
        let sources = m4_and_builtin();
        let groups = device_groups(interfaces(&sources));
        let picks = device_picks(&groups[1], None);
        let mic = &picks[0];
        assert_eq!(
            (mic.source.id.as_str(), mic.channels),
            ("m4_mono_in_0_0", InputChannels::Mono(0))
        );
        assert_eq!(
            mic.channel_label, "In 1",
            "the name a track gets is unchanged"
        );
        let stereo = &picks[4];
        assert_eq!(
            (stereo.source.id.as_str(), stereo.channels),
            ("m4_stereo_in_0_0_1", InputChannels::Stereo(0, 1))
        );
        assert_eq!(stereo.channel_label, "L+R");
    }

    #[test]
    fn a_card_on_one_wide_source_keeps_its_in_n_picks_and_pairs() {
        let wide = [card_source(
            2,
            "wide",
            "Surround",
            4,
            InputSourceKind::Interface,
        )];
        let groups = device_groups(interfaces(&wide));
        assert_eq!(
            pick_labels(&groups[0]),
            ["In 1", "In 2", "In 3", "In 4", "In 1+2", "In 3+4"]
        );
    }

    #[test]
    fn a_card_with_mono_mics_and_a_stereo_line_pair_offers_the_pairs_sides() {
        let sources = [
            card_source(3, "mic", "Mic In 1L", 1, InputSourceKind::Interface),
            card_source(3, "line", "Line In L+R", 2, InputSourceKind::Interface),
        ];
        let groups = device_groups(interfaces(&sources));
        assert_eq!(
            pick_labels(&groups[0]),
            [
                "Mic In 1L",
                "Line In L+R L",
                "Line In L+R R",
                "Line In L+R L+R"
            ]
        );
    }

    #[test]
    fn a_saved_side_hidden_by_the_mono_sources_still_shows_and_lights_its_row() {
        let ctx = crate::fonts::context();
        let sources = m4_and_builtin();
        let groups = device_groups(interfaces(&sources));
        let side = binding_to("m4_stereo_in_0_2_3", InputChannels::Mono(1));
        assert_eq!(
            device_picks(&groups[1], Some(&side))
                .into_iter()
                .map(|p| p.label)
                .collect::<Vec<_>>(),
            [
                "Mic In 1L",
                "Mic In 2R",
                "Line In L",
                "Line In R",
                "Stereo Mic In 1L+1R L+R",
                "Stereo Line In L+R R",
                "Stereo Line In L+R L+R",
            ],
            "only the bound side comes back, in its place"
        );
        let (_, lit) = open_tree(&ctx, &sources, Some(&side), 0, Vec::new());
        assert!(
            lit.contains("Stereo Line In L+R R"),
            "the folder opens on it"
        );
    }

    #[test]
    fn a_saved_one_side_binding_on_a_stereo_source_beside_mono_ones_lights_and_opens_its_row() {
        let ctx = crate::fonts::context();
        let sources = [
            card_source(3, "mic", "Mic In 1L", 1, InputSourceKind::Interface),
            card_source(3, "line", "Line In L+R", 2, InputSourceKind::Interface),
        ];
        let current = binding_to("line", InputChannels::Mono(0));
        let (_, lit) = open_tree(&ctx, &sources, Some(&current), 0, Vec::new());
        assert!(
            lit.contains("Line In L+R L"),
            "the folder is open on the side's row"
        );
        let other = binding_to("line", InputChannels::Stereo(0, 1));
        let (_, whole) = open_tree(&ctx, &sources, Some(&other), 0, Vec::new());
        assert_ne!(lit, whole, "the lit row follows the pick");
    }

    #[test]
    fn a_card_with_several_stereo_sources_and_no_mono_ones_keeps_each_sources_sides() {
        let sources = [
            card_source(3, "a", "Front", 2, InputSourceKind::Interface),
            card_source(3, "b", "Rear", 2, InputSourceKind::Interface),
        ];
        let groups = device_groups(interfaces(&sources));
        assert_eq!(
            pick_labels(&groups[0]),
            [
                "Front L",
                "Front R",
                "Front L+R",
                "Rear L",
                "Rear R",
                "Rear L+R"
            ]
        );
    }

    #[test]
    fn two_cards_with_one_product_name_get_a_suffix() {
        let mut sources = [
            card_source(1, "a", "In", 2, InputSourceKind::Interface),
            card_source(2, "b", "In", 2, InputSourceKind::Interface),
            card_source(3, "c", "In", 2, InputSourceKind::Interface),
        ];
        sources
            .iter_mut()
            .for_each(|s| s.product_name = Some("M4".to_string()));
        let groups = device_groups(interfaces(&sources));
        // Each card has one source: its row label is the product name.
        assert_eq!(unique_labels(&groups), ["M4", "M4 (2)", "M4 (3)"]);
    }

    #[test]
    fn a_source_without_a_card_groups_by_product_name_and_without_either_stands_alone() {
        let mut a = card_source(1, "a", "In", 2, InputSourceKind::Interface);
        let mut b = card_source(1, "b", "In", 1, InputSourceKind::Interface);
        let mut c = card_source(1, "c", "In", 1, InputSourceKind::Interface);
        let mut d = card_source(1, "d", "In", 1, InputSourceKind::Interface);
        for s in [&mut a, &mut b, &mut c, &mut d] {
            s.card = None;
        }
        c.product_name = None;
        d.product_name = None;
        let sources = [a, b, c, d];
        let groups = device_groups(interfaces(&sources));
        assert_eq!(groups.iter().map(Vec::len).collect::<Vec<_>>(), [2, 1, 1]);
    }

    fn binding_to(source_id: &str, channels: InputChannels) -> AudioInputBinding {
        AudioInputBinding {
            origin: InputOrigin::Device {
                source_id: source_id.to_string(),
                source_channels: 1,
                source_name: None,
            },
            channels,
            display_name: "Card 1 long Pulse description (In 1)".to_string(),
            arm: ArmState::Off,
        }
    }

    /// One frame of the input tree with the owner `3`'s opening `epoch`; the painted shapes,
    /// and `events` as input.
    fn open_tree(
        ctx: &egui::Context,
        sources: &[InputSource],
        current: Option<&AudioInputBinding>,
        epoch: u64,
        events: Vec<egui::Event>,
    ) -> (Vec<egui::epaint::ClippedShape>, String) {
        let bound = HashMap::new();
        let offers = no_offers();
        let contents = TreeContents::Inputs {
            sources,
            bound: &bound,
            offers: &offers,
            current,
            categories: InputCategories::ALL,
        };
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let output = crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let scope = TreeScope { owner: 3, epoch };
                draw_source_tree(ui, scope, &contents, SOURCE_LIST_HEIGHT);
            });
        });
        let text = format!("{:?}", output.shapes);
        (output.shapes, text)
    }

    #[test]
    fn the_tree_opens_folded_when_nothing_is_selected_and_monitors_stay_hidden() {
        let ctx = crate::fonts::context();
        let sources = m4_and_builtin();
        let (_, shapes) = open_tree(&ctx, &sources, None, 0, Vec::new());
        for shown in ["Internal Microphone", "M4"] {
            assert!(shapes.contains(shown), "{shown}");
        }
        for folded in ["Mic In 1L", "L+R", "Monitor"] {
            assert!(!shapes.contains(folded), "{folded} is folded");
        }
    }

    #[test]
    fn the_folder_holding_the_selected_pick_opens_and_the_others_stay_closed() {
        let ctx = crate::fonts::context();
        let sources = m4_and_builtin();
        let current = binding_to("m4_mono_in_0_1", InputChannels::Mono(0));
        let (_, shapes) = open_tree(&ctx, &sources, Some(&current), 0, Vec::new());
        assert!(
            shapes.contains("Mic In 2R") && shapes.contains("Line In L"),
            "the M4 is open"
        );
        assert!(!shapes.contains("\"L+R\""), "the built-in card is closed");
        // The same selection on another pick paints differently: the lit row follows it.
        let other = binding_to("m4_mono_in_0_0", InputChannels::Mono(0));
        let (_, lit_elsewhere) = open_tree(&ctx, &sources, Some(&other), 0, Vec::new());
        assert_ne!(shapes, lit_elsewhere);
    }

    #[test]
    fn a_saved_binding_lights_its_pick_in_the_grouped_tree() {
        // The binding a project stores is the source id and channels, as before the grouping.
        let ctx = crate::fonts::context();
        let sources = m4_and_builtin();
        let builtin = binding_to("builtin", InputChannels::Stereo(0, 1));
        let (_, shapes) = open_tree(&ctx, &sources, Some(&builtin), 0, Vec::new());
        assert!(shapes.contains("L+R"), "the built-in folder is open");
        assert!(!shapes.contains("Mic In 1L"));
        let mono = binding_to("builtin", InputChannels::Mono(0));
        let (_, left) = open_tree(&ctx, &sources, Some(&mono), 0, Vec::new());
        assert_ne!(shapes, left, "L and L+R light different rows");
    }

    #[test]
    fn the_users_own_folding_holds_until_the_dialog_closes() {
        let ctx = crate::fonts::context();
        let sources = m4_and_builtin();
        let current = binding_to("m4_mono_in_0_1", InputChannels::Mono(0));
        let (out, shapes) = open_tree(&ctx, &sources, Some(&current), 0, Vec::new());
        assert!(shapes.contains("Line In L"));
        // Fold the M4 by clicking its header.
        let header = crate::ui::panel_probe::find_text(&out, "M4")
            .unwrap()
            .center();
        let press = |pressed| egui::Event::PointerButton {
            pos: header,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        open_tree(
            &ctx,
            &sources,
            Some(&current),
            0,
            vec![egui::Event::PointerMoved(header)],
        );
        open_tree(&ctx, &sources, Some(&current), 0, vec![press(true)]);
        open_tree(&ctx, &sources, Some(&current), 0, vec![press(false)]);
        let (_, folded) = open_tree(&ctx, &sources, Some(&current), 0, Vec::new());
        assert!(!folded.contains("Line In L"), "folded by the user");
        let (_, still) = open_tree(&ctx, &sources, Some(&current), 0, Vec::new());
        assert!(!still.contains("Line In L"), "and it stays folded");
        // A new opening starts from the selection again.
        let (_, reopened) = open_tree(&ctx, &sources, Some(&current), 1, Vec::new());
        assert!(reopened.contains("Line In L"));
    }

    #[test]
    fn a_roped_tracks_folder_opens_when_it_is_the_selection() {
        let offers = TrackInputOffers {
            roped: vec![(7, "Piano".to_string())],
            ..Default::default()
        };
        let current = AudioInputBinding {
            origin: InputOrigin::Track { source_track_id: 7 },
            channels: InputChannels::Stereo(0, 1),
            display_name: "Piano".to_string(),
            arm: ArmState::Off,
        };
        let draw = |current: Option<&AudioInputBinding>| {
            let ctx = crate::fonts::context();
            let bound = HashMap::new();
            let contents = TreeContents::Inputs {
                sources: &[],
                bound: &bound,
                offers: &offers,
                current,
                categories: InputCategories::ALL,
            };
            let output = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    draw_source_tree(ui, SCOPE, &contents, SOURCE_LIST_HEIGHT);
                });
            });
            format!("{:?}", output.shapes)
        };
        assert!(
            draw(Some(&current)).contains("Mono"),
            "the roped track's folder is open"
        );
        assert!(!draw(None).contains("Mono"), "closed with no selection");
    }

    #[test]
    fn the_title_reads_none_selected_then_the_device_and_pick_then_the_roped_track() {
        let sources = m4_and_builtin();
        let offers = TrackInputOffers {
            roped: vec![(7, "Piano".to_string())],
            ..Default::default()
        };
        assert_eq!(binding_title(None, &sources, &offers), "(none selected)");
        let builtin = binding_to("builtin", InputChannels::Mono(0));
        assert_eq!(
            binding_title(Some(&builtin), &sources, &offers),
            "Internal Microphone, L"
        );
        let m4 = binding_to("m4_mono_in_0_0", InputChannels::Mono(0));
        assert_eq!(binding_title(Some(&m4), &sources, &offers), "M4, Mic In 1L");
        let track = AudioInputBinding {
            origin: InputOrigin::Track { source_track_id: 7 },
            channels: InputChannels::Mono(0),
            display_name: "stale".to_string(),
            arm: ArmState::Off,
        };
        assert_eq!(binding_title(Some(&track), &sources, &offers), "Piano");
        let gone = binding_to("unplugged", InputChannels::Mono(0));
        assert_eq!(
            binding_title(Some(&gone), &sources, &offers),
            "Card 1 long Pulse descrip…",
            "a source the list no longer has keeps the name it was bound with"
        );
    }

    #[test]
    fn a_long_title_elides_and_the_pane_does_not_grow() {
        let mut sources = m4_and_builtin();
        sources[0].mic_port = Some("A very long microphone port name that never ends".to_string());
        let long = binding_to("builtin", InputChannels::Mono(0));
        let title = binding_title(Some(&long), &sources, &no_offers());
        assert!(title.chars().count() <= TITLE_MAX_CHARS, "{title}");
        let ctx = crate::fonts::context();
        let width = |title: &str| {
            let mut width = 0.0;
            crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let mut level = LevelRow::new();
                    let mut level = LevelInputs {
                        row: &mut level,
                        capture: None,
                    };
                    let pane =
                        ui.scope(|ui| draw_arm_pane(ui, None, None, &mut level, title, 0.016, 0.0));
                    width = pane.response.rect.width();
                });
            });
            width
        };
        assert!(width(&title) <= width("(none selected)") + 1.0, "{title}");
    }

    /// A capture that reports what a test sets.
    struct ClipCapture {
        peak_hold: crate::atomic_value::AtomicF32,
        /// The real capture meter, fed by `play`.
        core: crate::audio_input::capture_core::CaptureCore,
    }

    impl InputCapture for ClipCapture {
        fn pop_monitor_stereo(&self, _: &mut [f32]) -> usize {
            0
        }
        fn pop_take(&self, _: &mut [f32]) -> usize {
            0
        }
        fn clear_take(&self) {}
        fn begin_take(&self, _: u64) {}
        fn end_take(&self, _: u64) {}
        fn take_complete(&self) -> bool {
            true
        }
        fn clock(&self) -> crate::audio_input::InputClock {
            unimplemented!()
        }
        fn take_peak_hold(&self) -> f32 {
            self.peak_hold.swap(0.0)
        }
        fn level_lufs(&self) -> f32 {
            self.core.level_lufs()
        }
        fn level_dba(&self) -> f32 {
            self.core.level_dba()
        }
        fn want_level_meter(&self) {
            self.core.want_level_meter()
        }
        fn sample_rate(&self) -> u32 {
            48_000
        }
        fn discard_monitor(&self) {}
        fn losses(&self) -> crate::audio_input::InputLosses {
            Default::default()
        }
        fn is_alive(&self) -> bool {
            true
        }
    }

    impl ClipCapture {
        fn new() -> Self {
            Self {
                peak_hold: crate::atomic_value::AtomicF32::new(0.0),
                core: crate::audio_input::capture_core::CaptureCore::new(
                    InputChannels::Stereo(0, 1),
                    48_000,
                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
                ),
            }
        }

        /// `seconds` of a 997 Hz sine at `amplitude` in both channels through the capture's
        /// own meter: 0.1 reads -20 LUFS and -23 dB(A) once three seconds have played. A chart
        /// is drawn meanwhile, so the meter is asked for before each block.
        fn play(&self, amplitude: f32, seconds: usize) {
            self.play_blocks(amplitude, seconds, true);
        }

        fn play_blocks(&self, amplitude: f32, seconds: usize, asking: bool) {
            let mut buf = Vec::with_capacity(960);
            for block in 0..seconds * 100 {
                if asking {
                    self.core.want_level_meter();
                }
                let raw: Vec<f32> = (block * 480..(block + 1) * 480)
                    .flat_map(|n| {
                        let s = amplitude
                            * (2.0 * std::f64::consts::PI * 997.0 * n as f64 / 48_000.0).sin()
                                as f32;
                        [s, s]
                    })
                    .collect();
                self.core.produce_monitor(&raw, 2, &mut buf);
            }
        }
    }

    /// One frame of the Level row with `events`, `peak` the block peak the capture gathered.
    fn level_output(
        level: &mut LevelRow,
        capture: &ClipCapture,
        peak: f32,
        time: f64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        capture.peak_hold.set(peak);
        // One context per test thread: a click needs the frames before it.
        thread_local! {
            static CTX: egui::Context = crate::fonts::context();
        }
        let ctx = CTX.with(|c| c.clone());
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 200.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut inputs = LevelInputs {
            row: level,
            capture: Some(capture),
        };
        crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_level_row(ui, &mut inputs, "Level", 0.016, time);
            });
        })
    }

    /// One frame of the Level row, `peak` the largest block peak the capture gathered since
    /// the last frame; whether the light flickers (its white overlay is drawn) and its fill.
    fn level_frame(
        level: &mut LevelRow,
        capture: &ClipCapture,
        peak: f32,
        time: f64,
    ) -> (bool, egui::Color32) {
        let output = level_output(level, capture, peak, time, Vec::new());
        // The light is the last circle painted with a fill; the flicker repaints it white.
        let mut fills = Vec::new();
        for clipped in &output.shapes {
            crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
                if let egui::Shape::Circle(c) = shape {
                    if c.stroke.width == 0.0 {
                        fills.push(c.fill);
                    }
                }
            });
        }
        (
            fills.contains(&egui::Color32::WHITE),
            *fills.first().unwrap_or(&egui::Color32::BLACK),
        )
    }

    /// Frames of 16 ms at `peak` from `from` for `seconds`: whether any of them flickered (the
    /// flicker blinks, so one frame says little), and the last frame's fill.
    fn run_level(
        level: &mut LevelRow,
        capture: &ClipCapture,
        peak: f32,
        from: f64,
        seconds: f64,
    ) -> (bool, egui::Color32) {
        let mut any = false;
        let mut fill = egui::Color32::BLACK;
        let mut t = from;
        while t < from + seconds {
            let (over, f) = level_frame(level, capture, peak, t);
            any |= over;
            fill = f;
            t += 0.016;
        }
        (any, fill)
    }

    #[test]
    fn a_full_scale_block_makes_the_light_flicker_and_the_fill_follows_the_level() {
        let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
        let (_, quiet) = level_frame(&mut level, &capture, 0.0, 0.0);
        assert_eq!(quiet, egui::Color32::BLACK, "dark with no signal");
        assert!(
            run_level(&mut level, &capture, 1.0, 0.016, 0.3).0,
            "a peak at 0 dB is over"
        );
        // The flicker lingers a second after the full-scale block; the fill follows meanwhile.
        run_level(&mut level, &capture, 0.5, 0.316, 1.2);
        let (over, loud) = level_frame(&mut level, &capture, 0.5, 1.6);
        assert!(
            !over && loud != egui::Color32::BLACK,
            "-6 dB lights the fill, no flicker"
        );
    }

    #[test]
    fn a_peak_of_the_integer_full_scale_flickers_the_light_but_minus_a_tenth_db_does_not() {
        let one_below_full = 1.0 - f32::EPSILON / 2.0; // 8388607 / 8388608
        let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
        assert!(run_level(&mut level, &capture, one_below_full, 0.0, 0.3).0);
        let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
        let minus_a_tenth = 10f32.powf(-0.1 / 20.0);
        assert!(!run_level(&mut level, &capture, minus_a_tenth, 0.0, 0.3).0);
    }

    #[test]
    fn the_light_goes_out_a_second_after_the_held_peak_falls_below_full_scale() {
        // Hold 0 s and 24 dB/s (the Mixer's): the first quiet frame already takes the held
        // value under 0 dB; the flicker then lingers for `INPUT_CLIP_LINGER_SECONDS`.
        let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
        assert!(run_level(&mut level, &capture, 1.0, 0.0, 0.3).0);
        assert!(
            run_level(&mut level, &capture, 0.0, 0.3, 0.3).0,
            "still lingering"
        );
        run_level(&mut level, &capture, 0.0, 0.6, 0.9);
        assert!(!run_level(&mut level, &capture, 0.0, 1.5, 0.3).0);
    }

    #[test]
    fn one_full_scale_block_flickers_the_light_for_a_second_then_stops() {
        let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
        run_level(&mut level, &capture, 1.0, 0.0, 0.016);
        assert!(
            run_level(&mut level, &capture, 0.0, 0.016, 0.8).0,
            "flickers up to 0.8 s"
        );
        run_level(&mut level, &capture, 0.0, 0.816, 0.3);
        assert!(
            !run_level(&mut level, &capture, 0.0, 1.116, 1.0).0,
            "stopped after 1 s"
        );
    }

    #[test]
    fn continuous_clipping_flickers_the_light_throughout() {
        let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
        for window in 0..10 {
            let from = f64::from(window) * 0.3;
            assert!(
                run_level(&mut level, &capture, 1.0, from, 0.3).0,
                "flickers in the window from {from} s"
            );
        }
    }

    #[test]
    fn turning_gain_down_ends_the_flicker() {
        let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
        assert!(run_level(&mut level, &capture, 1.0, 0.0, 0.3).0);
        // Gain down: the blocks peak at -12 dB; the flicker lingers a second, the readout falls
        // to them meanwhile.
        run_level(&mut level, &capture, 0.25, 0.3, 1.1);
        let (over, fill) = run_level(&mut level, &capture, 0.25, 1.4, 0.5);
        assert!(!over);
        assert_ne!(fill, egui::Color32::BLACK, "still shows the level");
    }

    #[test]
    fn reopening_the_dialog_does_not_relight_an_old_peak() {
        let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
        assert!(run_level(&mut level, &capture, 1.0, 0.0, 0.3).0);
        let binding = binding_to("s", InputChannels::Mono(0));
        let mut follow = |epoch| {
            LevelInputs {
                row: &mut level,
                capture: Some(&capture),
            }
            .follow(TreeScope { owner: 3, epoch }, Some(&binding));
        };
        follow(0);
        // The dialog was closed a while: the capture kept its peak; a new opening drops it
        // and restarts the held reading.
        capture.peak_hold.set(1.0);
        follow(1);
        let (over, fill) = level_frame(&mut level, &capture, 0.0, 60.0);
        assert!(!over && fill == egui::Color32::BLACK);
    }

    #[test]
    fn the_first_reading_after_opening_is_not_the_peak_since_the_last_opening() {
        let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
        capture.peak_hold.set(0.9);
        let binding = binding_to("s", InputChannels::Mono(0));
        LevelInputs {
            row: &mut level,
            capture: Some(&capture),
        }
        .follow(TreeScope { owner: 3, epoch: 4 }, Some(&binding));
        assert_eq!(
            capture.take_peak_hold(),
            0.0,
            "drained when the dialog opened"
        );
    }

    #[test]
    fn the_bus_window_and_a_recording_popup_open_together_each_keep_their_chart() {
        // The Bus window stays open beside a click in the Tracks pane (`editor_close_requests`:
        // only Escape closes), so both can follow in one frame: each has its own row.
        let mut state = crate::app_state::InputState::new(String::new());
        let capture = ClipCapture::new();
        let binding = binding_to("s", InputChannels::Mono(0));
        for frame in 0..30 {
            for (row, owner) in [(&mut state.level, 3), (&mut state.bus_level, 9)] {
                LevelInputs {
                    row,
                    capture: Some(&capture),
                }
                .follow(TreeScope { owner, epoch: 1 }, Some(&binding));
            }
            level_frame(&mut state.level, &capture, 0.0, frame as f64 * 0.016);
            level_frame(&mut state.bus_level, &capture, 0.0, frame as f64 * 0.016);
        }
        assert_eq!(state.level.chart.plotted_points(), 30);
        assert_eq!(state.bus_level.chart.plotted_points(), 30);
    }

    #[test]
    fn with_two_recording_tracks_only_the_open_dialogs_follow_keeps_the_chart() {
        // Only the open dialog calls `follow`: the same track, input and opening every frame
        // leave the row alone, so the chart keeps its history.
        let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
        let binding = binding_to("s", InputChannels::Mono(0));
        for frame in 0..30 {
            LevelInputs {
                row: &mut level,
                capture: Some(&capture),
            }
            .follow(TreeScope { owner: 3, epoch: 1 }, Some(&binding));
            level_frame(&mut level, &capture, 0.0, frame as f64 * 0.016);
        }
        assert_eq!(level.chart.plotted_points(), 30);
    }
    /// Clicks the chart (on its readout's unit) and returns what the next frame prints.
    fn click_the_chart(level: &mut LevelRow, capture: &ClipCapture, unit: &str, time: f64) {
        let out = level_output(level, capture, 0.0, time, Vec::new());
        let at = crate::ui::panel_probe::find_text(&out.shapes, unit)
            .unwrap_or_else(|| panic!("no {unit:?} readout"))
            .center();
        let event = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for (k, events) in [
            vec![egui::Event::PointerMoved(at)],
            vec![event(true)],
            vec![event(false)],
        ]
        .into_iter()
        .enumerate()
        {
            level_output(level, capture, 0.0, time + 0.016 * (k + 1) as f64, events);
        }
    }

    fn unit_shown(level: &mut LevelRow, capture: &ClipCapture, time: f64) -> &'static str {
        let out = level_output(level, capture, 0.0, time, Vec::new());
        ["dB(A)", "LUFS", "dB"]
            .into_iter()
            .find(|unit| crate::ui::panel_probe::find_text(&out.shapes, unit).is_some())
            .expect("a unit is shown")
    }

    #[test]
    fn the_input_chart_cycles_the_same_three_modes() {
        let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
        let mut shown = vec![unit_shown(&mut level, &capture, 0.0)];
        for step in 1..=3 {
            let unit = *shown.last().unwrap();
            click_the_chart(&mut level, &capture, unit, step as f64);
            shown.push(unit_shown(&mut level, &capture, step as f64 + 0.5));
        }
        assert_eq!(shown, ["dB", "dB(A)", "LUFS", "dB"]);
    }

    #[test]
    fn the_input_chart_reads_the_captures_loudness() {
        use crate::ui::widgets::{LoudnessChartState, LoudnessMode};
        let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
        capture.play(0.1, 5);
        for (mode, value, unit) in [
            (LoudnessMode::Lufs, "-20", "LUFS"),
            (LoudnessMode::DbA, "-23", "dB(A)"),
        ] {
            level.chart = LoudnessChartState::new(mode);
            let out = level_output(&mut level, &capture, 0.0, 0.0, Vec::new());
            for text in [value, unit] {
                assert!(
                    crate::ui::panel_probe::find_text(&out.shapes, text).is_some(),
                    "{mode:?} shows {text:?}"
                );
            }
        }
    }

    #[test]
    fn the_dialog_keeps_the_meter_running_while_it_is_drawn() {
        // Four seconds of 0.1 at 100 blocks a second, nobody asking but the drawn chart: one
        // frame per block reads -20 LUFS; with no frame drawn the capture reads silence.
        let capture = ClipCapture::new();
        let mut level = LevelRow::new();
        let mut buf = Vec::with_capacity(960);
        let raw: Vec<f32> = (0..480)
            .flat_map(|n| {
                let s = 0.1 * (2.0 * std::f32::consts::PI * 997.0 * n as f32 / 48_000.0).sin();
                [s, s]
            })
            .collect();
        for block in 0..400 {
            capture.core.produce_monitor(&raw, 2, &mut buf);
            level_output(&mut level, &capture, 0.0, block as f64 * 0.01, Vec::new());
        }
        assert!(
            (capture.level_lufs() - -20.0).abs() < 0.5,
            "{}",
            capture.level_lufs()
        );
        let undrawn = ClipCapture::new();
        undrawn.play_blocks(0.1, 4, false);
        assert_eq!(undrawn.level_lufs(), f32::NEG_INFINITY);
    }

    #[test]
    fn the_full_scale_light_follows_the_peak_in_every_mode() {
        use crate::ui::widgets::{LoudnessChartState, LoudnessMode};
        for mode in [LoudnessMode::Lufs, LoudnessMode::Db, LoudnessMode::DbA] {
            let (mut level, capture) = (LevelRow::new(), ClipCapture::new());
            capture.play(0.1, 4);
            level.chart = LoudnessChartState::new(mode);
            let (flickers, _) = run_level(&mut level, &capture, 1.0, 0.0, 0.3);
            assert!(
                flickers,
                "{mode:?}: the chart reads -20, the peak is full scale"
            );
            run_level(&mut level, &capture, 0.0, 0.3, 1.2);
            let (flickers, _) = run_level(&mut level, &capture, 0.0, 1.5, 0.3);
            assert!(!flickers, "{mode:?}: dark once the peak is gone");
        }
    }
}
