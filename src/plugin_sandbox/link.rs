//! The requests the app sends a host child over their socket and the child's replies: small
//! serde messages, each a little-endian `u32` length and that many bytes of JSON. Each request
//! goes with a number its reply repeats, so a reply that came after its request gave up is
//! told apart and dropped. The audio and the parameter values never travel here (`wire.rs`).

use crate::clap_host::ClapNoteNameEntry;
use crate::effects::{ControlFlags, ControlMeta, EffectControl};
use crate::plugin_gui::{PluginTrackInfo, TrackRole};
use crate::plugin_source::PluginSource;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::sync::Arc;

/// The longest message either side accepts: a saved state as JSON numbers is the big one.
const MAX_MESSAGE_BYTES: usize = 1 << 30;

#[derive(Serialize, Deserialize)]
pub(crate) enum Request {
    /// Host `source` as an effect or an instrument; answered by `Reply::Instantiated`.
    Instantiate(Load),
    /// The plugin's state once job `after` is done, so it holds every value posted before the
    /// request; answered by `Reply::State`.
    SaveState { after: u64 },
    /// Every control as the plugin declares it now (after a rescan); answered by
    /// `Reply::Controls`.
    Controls,
    /// Switch the plugin to its offline render mode or back (`NativeGui::set_render_offline`);
    /// answered by `Reply::RenderSwitched`.
    RenderOffline(bool),
    /// The stream's rate changed (`NativeGui::follow_sample_rate`): re-activate the plugin at
    /// it; answered by `Reply::SampleRateFollowed`.
    SampleRate(u32),
    /// The track the plugin sits on changed (`NativeGui::set_track_info`); no reply.
    TrackInfo(TrackInfo),
    /// Put `SavedPluginState::encode`'s bytes into the plugin once job `after` is done, so no
    /// value posted before overwrites them; answered by `Reply::StateLoaded`.
    LoadState { after: u64, state: Vec<u8> },
    /// Hand the plugin the file at `path` once job `after` is done (`NativeGui::load_file`);
    /// answered by `Reply::FileLoaded`.
    LoadFile {
        after: u64,
        path: std::path::PathBuf,
    },
    /// The plugin's text for `value` of control `index` (`NativeGui::param_text`); answered by
    /// `Reply::Text`.
    ParamText { index: usize, value: f32 },
    /// The value the plugin reads `text` as for control `index`
    /// (`NativeGui::param_value_from_text`); answered by `Reply::Value`.
    ValueFromText { index: usize, text: String },
    /// The user's "May be put to sleep" for this plugin (`PluginReadouts::set_may_sleep`); no
    /// reply.
    MaySleep(bool),
    /// Whether the child's main thread answers again (`Host::poll`); answered by `Reply::Pong`.
    Ping,
    /// A call on the plugin's window (`NativeGui`'s GUI rows).
    Gui(GuiCall),
    /// Tests: the child's main thread sleeps this many milliseconds; no reply.
    #[cfg(test)]
    SleepMainThread(u64),
    /// Tests: what the fake plugin with a window does or saw in the child; answered by
    /// `Reply::FakeGui`.
    #[cfg(all(test, any(target_os = "linux", windows)))]
    FakeGui(super::gui_tests::FakeGuiAct),
}

/// The `NativeGui` calls on the plugin's window, which lives in the child.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) enum GuiCall {
    /// Answered by `Reply::GuiSupported`.
    Supported,
    /// `create` at this scale; answered by `Reply::GuiCreated`.
    Create(f32),
    /// Parent the window into this X11 window and show it; answered by `Reply::GuiEmbedded`.
    Embed(u64),
    /// Windows: `create` at this scale, shown in a window of the child's own with this title;
    /// answered by `Reply::GuiCreated`.
    OwnWindow(String, f32),
    /// The keys the DAW takes from the child's own window; no reply.
    KeyGrab(crate::embedded_gui::KeyGrab),
    /// Answered by `Reply::GuiSize`.
    SetSize(u32, u32),
    /// `show` (true) or `hide`; no reply.
    Show(bool),
    /// `set_focus`; no reply.
    Focus(bool),
    /// No reply.
    Destroy,
}

/// What `create` answers, and what the app keeps of it for the rows it asks every frame.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub(crate) struct GuiCreated {
    pub size: (u32, u32),
    pub can_resize: bool,
    pub scale_fallback_applied: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Reply {
    /// The plugin's controls and latency, or why it did not load.
    Instantiated(Result<Loaded, String>),
    /// `SavedPluginState::encode`'s bytes; `None` for a plugin that keeps none or declined.
    State(Option<Vec<u8>>),
    Controls(Vec<ControlSpec>),
    /// `RenderSwitch::hard_realtime`; a latency the switch changed is in the block's facts.
    RenderSwitched {
        hard_realtime: bool,
    },
    /// Whether the plugin took the new rate; its latency at it is in the block's facts.
    SampleRateFollowed(bool),
    /// Every control's value after the load, so the app's controls take them as an in-process
    /// load resyncs its mirror; `None` when the plugin refused the state.
    StateLoaded(Option<Vec<f32>>),
    /// What the plugin made of the file, and after a load every control's value, as
    /// `StateLoaded`.
    FileLoaded(crate::plugin_gui::FileLoad, Option<Vec<f32>>),
    Text(Option<String>),
    Value(Option<f32>),
    Pong,
    /// Sent unasked, numbered 0: the plugin's note names changed (`NativeGui::note_names`).
    NoteNames(Vec<ClapNoteNameEntry>),
    GuiSupported(bool),
    /// `None` when the plugin made no window.
    GuiCreated(Option<GuiCreated>),
    GuiEmbedded(bool),
    GuiSize(Option<(u32, u32)>),
    /// Sent unasked: the plugin asked for this size of its window
    /// (`NativeGui::take_pending_resize`).
    GuiResize(u32, u32),
    /// Sent unasked: the plugin closed its window (`NativeGui::was_closed`), or the user the
    /// child's own.
    GuiClosed,
    /// Sent unasked: what the DAW does with the keys pressed in the child's own window
    /// (`RoutedKeys`), each note key by its egui name.
    GuiKey {
        transport: bool,
        notes: Vec<(String, bool)>,
    },
    /// Sent unasked: the plugin marked its state changed (`PluginReadouts::state_dirty_epoch`
    /// moved), once per tick at most; the app marks the slot unsaved.
    StateDirty,
    #[cfg(all(test, any(target_os = "linux", windows)))]
    FakeGui(super::gui_tests::FakeGuiSeen),
}

/// The number of a message the child sends unasked (`Reply::NoteNames`, `GuiResize`,
/// `GuiClosed`, `GuiKey`, `StateDirty`); requests count from 1.
pub(crate) const UNASKED: u64 = 0;

/// What the child hosts the plugin as: the trait its jobs are replayed on.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PluginKind {
    Effect,
    Instrument,
}

/// What `PluginSource::instantiate_effect` (or `_instrument`) takes, plus the shape of the
/// audio the jobs bring.
#[derive(Serialize, Deserialize)]
pub(crate) struct Load {
    pub kind: PluginKind,
    /// The chain an effect is loaded onto (a VST3 MIDI effect switches its event output on);
    /// `Audio` for an instrument, and ignored by CLAP.
    pub role: crate::effects::EffectRole,
    pub source: PluginSource,
    pub display_name: String,
    pub sample_rate: u32,
    /// The most frames one `process` call gets (`effects::MAX_BLOCK_FRAMES`).
    pub max_frames: u32,
    pub channels: u32,
    /// `SavedPluginState::encode`'s bytes, decoded by the child with `PluginSource::decode_state`.
    pub state: Option<Vec<u8>>,
}

/// The latency and the ports, which a restart may change, are in the block's facts
/// (`Block::facts`), published before the reply.
#[derive(Serialize, Deserialize)]
pub(crate) struct Loaded {
    pub controls: Vec<ControlSpec>,
    /// `PluginFacts::loads_files`.
    pub loads_files: bool,
    /// A state was given and refused (`Instantiated::state_refused`).
    pub state_refused: bool,
    /// When no state was given: the plugin's state right after the load, the fallback a save
    /// answers with until one succeeds.
    pub state: Option<Vec<u8>>,
    /// `NativeGui::init_state`: the preset bar's Init.
    pub init_state: Option<Vec<u8>>,
    /// `NativeGui::note_names` as loaded; a change comes as `Reply::NoteNames`.
    pub note_names: Vec<ClapNoteNameEntry>,
}

/// Everything a control declares, so the wrapper's Generic tab lists exactly what an
/// in-process load shows. Values move separately once the parameter path exists.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub(crate) struct ControlSpec {
    pub name: String,
    pub value: f32,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub module: String,
    pub flags: ControlFlags,
    pub step_count: u32,
    pub stable_id: Option<u32>,
}

impl ControlSpec {
    pub(crate) fn of(control: &EffectControl) -> Self {
        let meta = control.meta();
        Self {
            name: control.name().to_string(),
            value: control.value.get(),
            min: control.min(),
            max: control.max(),
            default: control.default(),
            module: meta.module.to_string(),
            flags: meta.flags,
            step_count: meta.step_count,
            stable_id: control.stable_id,
        }
    }

    /// A fresh control of the app's own, as the plugin declared it.
    pub(crate) fn control(&self) -> EffectControl {
        EffectControl::new(
            self.name.clone(),
            Arc::new(crate::atomic_value::AtomicF32::new(self.value)),
            self.min,
            self.max,
            self.default,
        )
        .with_meta(self.meta())
        .with_stable_id(self.stable_id)
    }

    /// Re-declares `control` as this spec says, its value aside (`EffectControl::set_info`, as
    /// an in-process rescan does).
    pub(crate) fn apply_to(&self, control: &EffectControl) {
        control.set_info(&self.name, self.meta(), self.min, self.max, self.default);
    }

    fn meta(&self) -> ControlMeta {
        ControlMeta {
            module: Arc::from(self.module.as_str()),
            flags: self.flags,
            step_count: self.step_count,
        }
    }
}

/// `PluginTrackInfo` as it crosses the socket.
#[derive(Serialize, Deserialize)]
pub(crate) struct TrackInfo {
    pub name: String,
    /// Premultiplied RGBA (`Color32::to_array`).
    pub color: Option<[u8; 4]>,
    pub role: TrackRole,
}

impl TrackInfo {
    pub(crate) fn of(info: &PluginTrackInfo) -> Self {
        Self {
            name: info.name.to_string(),
            color: info.color.map(|c| c.to_array()),
            role: info.role,
        }
    }

    pub(crate) fn info(&self) -> PluginTrackInfo<'_> {
        PluginTrackInfo {
            name: &self.name,
            color: self
                .color
                .map(|[r, g, b, a]| egui::Color32::from_rgba_premultiplied(r, g, b, a)),
            role: self.role,
        }
    }
}

/// Writes one message, length and body in one write: on Windows a write that times out sends
/// nothing, so no message is ever left half sent.
/// A message that cannot be framed fails as `InvalidInput` before any byte reaches the socket,
/// so the caller can tell it from a broken link.
// LINUX-CHECK: save and reopen a song with a protected plugin: its settings come back.
pub(crate) fn send(channel: &mut impl Write, message: &impl Serialize) -> std::io::Result<()> {
    let mut framed = vec![0; 4];
    serde_json::to_writer(&mut framed, message)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let len = frame_len(framed.len() - 4)?;
    framed[..4].copy_from_slice(&len.to_le_bytes());
    channel.write_all(&framed)
}

pub(super) fn frame_len(body: usize) -> std::io::Result<u32> {
    u32::try_from(body)
        .ok()
        .filter(|&len| len as usize <= MAX_MESSAGE_BYTES)
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "a message too long to send",
            )
        })
}

/// Reads one message. The body is read as it arrives, so a wild length allocates no more than
/// what was actually sent.
pub(crate) fn recv<T: DeserializeOwned>(channel: &mut impl Read) -> std::io::Result<T> {
    let mut len = [0u8; 4];
    channel.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_MESSAGE_BYTES {
        return Err(invalid("a message longer than any the other side sends"));
    }
    let mut body = Vec::new();
    channel.by_ref().take(len as u64).read_to_end(&mut body)?;
    if body.len() != len {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    serde_json::from_slice(&body).map_err(|e| invalid(&e.to_string()))
}

fn invalid(why: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_string())
}
