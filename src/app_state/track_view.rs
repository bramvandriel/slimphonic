//! A track's per-frame GUI state: the instrument editor window, its embedded
//! native GUI, the editor's parameter undo and the meters' ballistics. Never saved, never in an undo
//! snapshot (`AppSnapshot`); it lives apart from the session model and the
//! engine handle on `Track`.

use std::sync::Arc;

use crate::app_follow::{ease_out, LAYER_ANIMATION_SECS};
use crate::{audio, embedded_gui, metering, ui, WrapperTab};

pub(crate) struct TrackView {
    /// Whether the instrument editor window is open (every editor is its
    /// own native window).
    pub(crate) show_editor: bool,
    /// Whether a Bus's window (`ui/bus_window.rs`) is open.
    pub(crate) show_bus_window: bool,
    /// Whether the editor's "Test Note" button is held.
    pub(crate) test_note_held: bool,
    /// The Sampler editor's piano strip key the mouse is holding, on this track.
    pub(crate) sampler_strip_key_held: Option<(Arc<audio::TrackHandle>, u8)>,
    /// The Sampler panel's decoded waveform, re-decoded only when the
    /// sample changes.
    pub(crate) sampler_waveform_cache: ui::sampler_ui::WaveformCache,
    /// The Sampler's Send to Drum Kit while its slice files are written.
    pub(crate) kit_send: Option<crate::app_slice_kit::PendingKitSend>,
    /// The wrapper tab showing; `None` = Native if the plugin has a GUI,
    /// else Generic.
    pub(crate) wrapper_tab: Option<WrapperTab>,
    /// The plugin's embedded native GUI, live while the Native tab shows.
    pub(crate) embedded_gui: Option<embedded_gui::EmbeddedPluginGui>,
    /// `ui_time` since when that GUI has been hidden (window closed, or the
    /// Generic tab showing); `None` while it shows or once it is gone.
    /// `SlimphonicApp::destroy_long_hidden_editors` tears it down after
    /// `GUI_DESTROY_AFTER_HIDDEN_SECS` with the window closed.
    pub(crate) gui_hidden_since: Option<f64>,
    /// Physical key -> the exact note it sent while the plugin's own
    /// native GUI had focus and its keyboard pill was not selected -- the
    /// wrapper-focused counterpart of `SlimphonicApp::keyboard_held_
    /// notes`, kept separate because it targets *this* track
    /// specifically rather than whichever track the Tracks pane has
    /// selected.
    pub(crate) wrapper_keyboard_held_notes: crate::computer_keyboard::HeldKeys,
    /// Bumped on every instrument swap, so the new instrument's editor is
    /// a fresh viewport (`instrument_viewport_id`): opened at its own size,
    /// with its own app id for docking, never the old plugin's window.
    pub(crate) editor_generation: u64,
    /// VU-meter ballistics for the mixer strip's Pan (left channel) and
    /// Gain (right channel) knobs -- independent so one channel's decay
    /// never drags the other's reading down with it.
    pub(crate) vu_peak_hold_l: metering::PeakHold,
    pub(crate) vu_peak_hold_r: metering::PeakHold,
    /// VU-meter ballistics for a hardware input Bus's Input gain knob (`Track::shows_input_knobs`).
    pub(crate) input_vu_peak_hold: metering::PeakHold,
    /// The editor window's own undo of its instrument's parameters; kept
    /// across closing and reopening the window, emptied when the
    /// instrument is replaced (`ParamUndo::bind`).
    pub(crate) param_undo: crate::param_undo::ParamUndo,
    /// Our own preset files dropped on this track's editor (`plugin_file_drop::DropUse::
    /// OurPreset`), loaded by the window's next frame through its preset bar's reader, which
    /// needs the window's own egui state.
    pub(crate) pending_preset_drops: Vec<std::path::PathBuf>,
    /// A file dropped on this track's editor that the plugin has no way to load
    /// (`FileLoad::Unsupported`), for the window's next frame to hand to its docked GUI as
    /// an OS file drop (`EmbeddedPluginGui::offer_path`).
    pub(crate) pending_native_offer: Option<std::path::PathBuf>,
    /// The layer row of each clip (id, row): empty while no two clips have anything to unfold
    /// (`clip_mix::Layers::None`). This and `layer_lines` are written only by
    /// `SlimphonicApp::refresh_track_layout`.
    pub(crate) layer_rows: Vec<(u64, usize)>,
    /// Whether the folded rows show as thin lines (`clip_mix::Layers::Shown`).
    pub(crate) layer_lines: bool,
    /// Whether the layer rows under the lane are unfolded (the layers icon, no undo step).
    pub(crate) layers_open: bool,
    /// The layers' height ease (rule 15), written only by `refresh_track_layout`: the height
    /// shown when the target last changed, when, that target (`None`: new to the layout, which
    /// shows it at once) and the eased height the layout uses while the ease runs.
    pub(crate) layers_from: f32,
    pub(crate) layers_changed_at: f64,
    pub(crate) layers_target: Option<f32>,
    pub(crate) layers_shown: Option<f32>,
}

impl TrackView {
    /// The layers' height at `now`, eased from where the last change found it.
    pub(crate) fn layers_height_at(&self, now: f64) -> f32 {
        let to = self.layers_target.unwrap_or(self.layers_from);
        let eased = ease_out(now - self.layers_changed_at, LAYER_ANIMATION_SECS);
        self.layers_from + (to - self.layers_from) * eased
    }

    pub(crate) fn layers_easing(&self, now: f64) -> bool {
        now < self.layers_changed_at + LAYER_ANIMATION_SECS
    }

    /// Whether the track shows its layer rows under an empty lane (open, and with rows).
    pub(crate) fn layers_unfolded(&self) -> bool {
        self.layers_open && !self.layer_rows.is_empty()
    }

    pub(crate) fn new() -> Self {
        let hold =
            || metering::PeakHold::new(metering::VU_HOLD_SECONDS, metering::VU_DECAY_DB_PER_SECOND);
        Self {
            show_editor: false,
            show_bus_window: false,
            test_note_held: false,
            sampler_strip_key_held: None,
            sampler_waveform_cache: ui::sampler_ui::WaveformCache::default(),
            kit_send: None,
            wrapper_tab: None,
            embedded_gui: None,
            gui_hidden_since: None,
            wrapper_keyboard_held_notes: Default::default(),
            editor_generation: 0,
            vu_peak_hold_l: hold(),
            vu_peak_hold_r: hold(),
            input_vu_peak_hold: hold(),
            param_undo: Default::default(),
            pending_preset_drops: Vec::new(),
            pending_native_offer: None,
            layer_rows: Vec::new(),
            layer_lines: false,
            layers_open: false,
            layers_from: 0.0,
            layers_changed_at: f64::NEG_INFINITY,
            layers_target: None,
            layers_shown: None,
        }
    }
}
