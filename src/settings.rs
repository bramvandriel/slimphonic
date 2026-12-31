//! App-level settings persisted across restarts, independent of any
//! project: sample-library roots, the last MIDI port, recent projects.
//! Lives at `dirs::config_dir()/slimphonic/settings.json` (on Linux,
//! `$XDG_CONFIG_HOME` or `~/.config` -- the same default this used to
//! hand-roll directly; the `dirs` crate gives it a real Windows/Mac
//! equivalent for free instead of needing its own per-OS branches later,
//! per `plans/20260922.PresetManagement.md` section 7).

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use crate::lock::LockIgnorePoison;
use crate::polled_cache::PolledCache;

use serde::{Deserialize, Serialize};

use crate::audio_backend::BackendId;
use crate::platform::os::Os;

#[derive(Serialize, Deserialize, Default, Clone)]
struct SettingsFile {
    #[serde(default)]
    sample_libraries: Vec<SampleLibraryData>,
    /// The Online libraries the user switched off or added (Settings tab of their window).
    #[serde(default)]
    online_libraries: crate::online_libraries::recipe::OnlineLibrarySettings,
    /// One entry per user-added preset library, across every plugin —
    /// each tagged with which plugin it's for (a preset library is
    /// never shared between plugins, unlike a sample library). The
    /// bundled factory library for a plugin is *not* stored here at
    /// all; it's a compile-time-known path (`presets::factory_preset_
    /// dir`), never a user-editable "Add Library" entry.
    #[serde(default)]
    preset_libraries: Vec<PresetLibraryData>,
    /// Remembered so the Save dialog's Author field doesn't need
    /// retyping every time; `None` until the user saves a preset at
    /// least once.
    #[serde(default)]
    default_preset_author: Option<String>,
    /// The name others see in a shared song (Settings > Collaboration); `None` until changed.
    #[serde(default)]
    person_name: Option<String>,
    /// Every MIDI input device seen, with its enabled flag (`midi::devices`).
    #[serde(default)]
    midi_devices: Vec<MidiDeviceSetting>,
    /// The MIDI dialog's Play helpers (`app_state::PlayHelpers`): Grid assist on/off and the
    /// record Strength, 0..=1; missing means off and 1. Latch is never saved.
    #[serde(default)]
    play_grid_assist: Option<bool>,
    #[serde(default)]
    play_strength: Option<f32>,
    /// The piano roll's Quantize settings (`grid_assist::QuantizeSettings`); absent means the
    /// default.
    #[serde(default)]
    quantize: Option<crate::grid_assist::QuantizeSettings>,
    /// What a new project does with its samples (`project::SamplesChoice`); absent means leave
    /// them where they are.
    #[serde(default)]
    samples_choice: Option<crate::project::SamplesChoice>,
    /// The folder the Drum Kit's "Export kit..." last wrote into; absent means home.
    #[serde(default)]
    drumkit_export_folder: Option<PathBuf>,
    /// The folder that holds the project last saved (never the project's own folder); Open and
    /// Save As start there. Absent means the user's home (Documents on Windows).
    #[serde(default)]
    project_folder: Option<PathBuf>,
    /// This installation's id on each computer the settings folder lives on (`machine_stamp`,
    /// "" when unreadable), made at the first lock: it names the lock file in a song
    /// (`collab/locks.rs`), and two computers must not share one.
    #[serde(default)]
    collaborator_ids: std::collections::BTreeMap<String, u64>,
    /// The control scheme (`controls.rs`); absent means the default.
    #[serde(default)]
    controls: Option<crate::controls::ControlsSetting>,
    /// Shortcut overrides by action id (`actions::ROWS`), kept as written and checked entry by
    /// entry at load (`actions::Keymap::new`); the app never rewrites them.
    #[serde(default)]
    shortcuts: Option<std::collections::BTreeMap<String, serde_json::Value>>,
    /// External sync (`midi_sync::SyncMode::id`) and each clock mode's
    /// port, from the BPM field's right-click menu.
    #[serde(default)]
    midi_sync_mode: Option<String>,
    #[serde(default)]
    midi_clock_follow_port: Option<String>,
    #[serde(default)]
    midi_clock_send_port: Option<String>,
    /// Each clock mode's offset in milliseconds (`midi_sync::OFFSET_RANGE_MS`); clamped on load.
    #[serde(default)]
    midi_clock_send_offset_ms: Option<f32>,
    #[serde(default)]
    midi_clock_follow_offset_ms: Option<f32>,
    /// Ableton Link is on (remembered across restarts, like the sync mode).
    #[serde(default)]
    link_enabled: Option<bool>,
    link_start_stop_sync: Option<bool>,
    /// Project folders opened or saved, most recent first, capped at
    /// `RECENT_PROJECTS_MAX`; display order comes from each song's
    /// mtime.
    #[serde(default)]
    recent_projects: Vec<String>,
    /// The computer keyboard's octave and spelling, this machine's half of the layout
    /// (`plans/20260923.ComputerKeyboardAsMidi.md`); the root and scale are the project's
    /// key.
    /// The octave the Z row starts in; missing means 4.
    #[serde(default)]
    keyboard_low_octave: Option<u8>,
    /// "by_key" spells notes by the keyboard's root and scale; missing means plain names.
    #[serde(default)]
    keyboard_note_spelling: Option<String>,
    /// Per capture device (its source id): how much later than its
    /// reported latency its audio really arrives, in microseconds, so its
    /// takes land on the grid (`take_timing::device_delta`). Default 0;
    /// no UI yet (set by hand, later by a loopback measurement).
    #[serde(default)]
    input_record_offsets_us: std::collections::BTreeMap<String, i64>,
    /// The track layout's sizes; written out with the defaults when
    /// missing, so they can be edited by hand (no UI).
    #[serde(default)]
    track_layout: Option<TrackLayoutConfig>,
    /// Settings > UI scale, percent (`ui_scale::STEPS`); absent means 100.
    #[serde(default)]
    ui_scale: Option<u16>,
    /// What the web catalogue installed, so an uninstall removes exactly those files.
    #[serde(default)]
    web_installed: Vec<Record>,
    /// The vendor licence the user accepted per free closed-source catalogue entry
    /// (`catalog_id` to the licence URL read); a changed URL asks again.
    #[serde(default)]
    accepted_licences: std::collections::BTreeMap<String, String>,
    /// Plugins the user hid from the Browser's lists (`PluginKey` strings).
    #[serde(default)]
    hidden_plugins: Vec<String>,
    /// Plugins the Editor's catalogue list hides that the user brought back.
    #[serde(default)]
    unhidden_plugins: Vec<String>,
    /// The user's own category per plugin (`PluginKey` string to `PluginCategory` id).
    #[serde(default)]
    plugin_categories: std::collections::BTreeMap<String, String>,
    /// The user's own Effects-tab group per effect (`PluginKey` string to `EffectGroup` id).
    #[serde(default)]
    plugin_effect_categories: std::collections::BTreeMap<String, String>,
    /// The user's native-GUI scale per plugin (`PluginKey` string to percent); a plugin
    /// without a row follows the display scale.
    #[serde(default)]
    plugin_gui_scales: std::collections::BTreeMap<String, u16>,
    /// Plugins whose wrapper hands letters, digits and Space to the plugin's own GUI
    /// (`PluginKey` strings); every other plugin's go to the DAW.
    #[serde(default)]
    plugin_keys_to_plugin: Vec<String>,
    /// Plugins whose wrapper's "May be put to sleep when silent" is off (`PluginKey`
    /// strings); every other plugin may sleep.
    #[serde(default)]
    plugin_never_sleep: Vec<String>,
    /// Plugins whose wrapper's "Keep on one core" the user checked (`PluginKey` strings):
    /// every instance renders on the audio callback's own thread.
    #[serde(default)]
    plugin_keep_on_one_core: Vec<String>,
    /// Plugins the user runs in a child process of their own (`PluginKey` strings), so a crash
    /// in one takes down only that child (`plugin_sandbox::hosting_for`).
    #[serde(default)]
    plugin_sandboxed: Vec<String>,
    /// The Slicer's method and knobs as the user last set them in any Sampler; a new Sampler
    /// starts from them (never its Mode or points). Missing means the plugin's defaults.
    #[serde(default)]
    sampler_slicing: Option<SlicingSetting>,
    /// The Audio popup's Threads choice (`Threads::id`); missing means Off.
    #[serde(default)]
    threads: Option<String>,
    /// The Audio popup's Backend choice (`BackendSetting::id`); missing means Auto.
    #[serde(default)]
    backend: Option<String>,
    /// The low-latency driver the user picked, by its installed name; missing means none.
    #[serde(default)]
    audio_driver: Option<String>,
    /// Each driver's buffer size in frames; a driver without one runs at its preferred size.
    #[serde(default)]
    audio_driver_buffers: std::collections::BTreeMap<String, u32>,
    /// The Samples tab's Preview gain in dB; missing means the default.
    #[serde(default)]
    preview_gain_db: Option<f32>,
    /// The Export dialog's remembered choices.
    #[serde(default)]
    export: ExportSettings,
    /// Each input source's gain in dB relative to its neutral point, keyed by the source's
    /// description (the text every audio backend shares), re-applied at every connect.
    #[serde(default)]
    input_gains: std::collections::BTreeMap<String, f32>,
    /// The Manage plugins dialog's star toggle (editor's picks only); missing means on.
    #[serde(default)]
    plugin_picks_only: Option<bool>,
    /// The welcome screen at start; missing means on.
    #[serde(default)]
    show_welcome: Option<bool>,
    /// The webcam and microphone picked in the Tutorial mode dialog; the mode is never saved.
    #[serde(default)]
    tutorial_camera: Option<crate::platform::camera::CameraInfo>,
    #[serde(default)]
    tutorial_mic: Option<crate::app_state::MicChoice>,
}

/// Whether the mixer may render independent tracks on several cores.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Threads {
    Off,
    #[default]
    Auto,
}

impl StoredId for Threads {
    const ALL: &'static [Threads] = &[Threads::Off, Threads::Auto];

    fn id(self) -> &'static str {
        match self {
            Threads::Off => "off",
            Threads::Auto => "auto",
        }
    }
}

impl Threads {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Threads::Off => "Off",
            Threads::Auto => "Auto",
        }
    }
}

pub(crate) fn load_threads() -> Threads {
    // A test that did not redirect the settings dir must not pick up the
    // user's real choice, nor the Auto default: every `SlimphonicApp` a test
    // builds would render on the global pool.
    #[cfg(test)]
    if !in_temp_config_home() {
        return Threads::Off;
    }
    stored_choice(
        "threads",
        read_settings_or_default().threads.as_deref(),
        Threads::default(),
    )
}

/// Saves the Threads choice, leaving other settings untouched.
pub(crate) fn save_threads(threads: Threads) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.threads = Some(threads.id().to_string());
    })
}

/// The gain (dB over the source's neutral point) remembered for the source described as
/// `description`.
pub(crate) fn load_input_gain(description: &str) -> Option<f32> {
    read_settings_or_default()
        .input_gains
        .get(description)
        .copied()
}

/// Remembers `db` for the source described as `description`, leaving other settings untouched.
pub(crate) fn save_input_gain(description: &str, db: f32) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.input_gains.insert(description.to_string(), db);
    })
}

/// Which audio API the next start uses (the Audio popup's Backend row).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BackendSetting {
    #[default]
    Auto,
    Only(BackendId),
}

impl StoredId for BackendSetting {
    const ALL: &'static [Self] = &[
        BackendSetting::Auto,
        BackendSetting::Only(BackendId::Jack),
        BackendSetting::Only(BackendId::Cpal),
        BackendSetting::Only(BackendId::Driver),
    ];

    fn id(self) -> &'static str {
        match self {
            BackendSetting::Auto => "auto",
            BackendSetting::Only(backend) => backend.id(),
        }
    }
}

impl BackendSetting {
    /// What the Backend row offers on `os`.
    pub(crate) fn offered(os: Os) -> Vec<Self> {
        let pinned = BackendId::auto_order(os).iter().map(|&b| Self::Only(b));
        std::iter::once(Self::Auto).chain(pinned).collect()
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            BackendSetting::Auto => "Auto",
            BackendSetting::Only(backend) => backend.label(),
        }
    }

    pub(crate) fn policy(self) -> crate::audio_backend::auto::BackendPolicy {
        use crate::audio_backend::auto::BackendPolicy;
        match self {
            BackendSetting::Auto => BackendPolicy::Auto,
            BackendSetting::Only(backend) => BackendPolicy::Only(backend.name()),
        }
    }

    /// The setting that pins the backend of this `AudioBackend::name`.
    pub(crate) fn for_backend_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|s| matches!(s, BackendSetting::Only(b) if b.name() == name))
    }

    pub(crate) fn from_policy(policy: crate::audio_backend::auto::BackendPolicy) -> Self {
        Self::ALL
            .iter()
            .copied()
            .find(|s| s.policy() == policy)
            .unwrap_or_default()
    }
}

/// The saved Backend choice. An id this version does not know reads as Auto and is
/// reported once with the other bad settings.
pub(crate) fn load_backend() -> BackendSetting {
    stored_choice(
        "backend",
        read_settings_or_default().backend.as_deref(),
        BackendSetting::Auto,
    )
}

/// Saves the Backend choice, leaving other settings untouched.
pub(crate) fn save_backend(setting: BackendSetting) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.backend = Some(setting.id().to_string());
    })
}

/// The picked low-latency driver's name, installed or not.
#[cfg(any(windows, test))]
pub(crate) fn load_audio_driver() -> Option<String> {
    read_settings_or_default().audio_driver
}

pub(crate) fn save_audio_driver(name: Option<String>) -> Result<(), String> {
    save(WriteKind::User, |file| file.audio_driver = name)
}

/// The buffer size remembered for the driver called `name`.
pub(crate) fn load_driver_buffer(name: &str) -> Option<u32> {
    let buffers = read_settings_or_default().audio_driver_buffers;
    buffers.get(name).copied()
}

/// Remembers `frames` for the driver called `name`; `None` is its own preferred size.
pub(crate) fn save_driver_buffer(name: String, frames: Option<u32>) -> Result<(), String> {
    save(WriteKind::User, |file| match frames {
        Some(frames) => drop(file.audio_driver_buffers.insert(name, frames)),
        None => drop(file.audio_driver_buffers.remove(&name)),
    })
}

/// A value that is no step is reported and read as 100.
pub(crate) fn load_ui_scale() -> u16 {
    let step = read_settings_or_default().ui_scale.unwrap_or(100);
    if crate::ui::ui_scale::STEPS.contains(&step) {
        return step;
    }
    report_invalid_value("ui_scale", &step.to_string());
    100
}

pub(crate) fn save_ui_scale(step: u16) -> Result<(), String> {
    save(WriteKind::User, |file| file.ui_scale = Some(step))
}

/// Whether the Manage plugins tree shows only editor's picks; on until the user switches it off.
pub(crate) fn load_plugin_picks_only() -> bool {
    read_settings_or_default().plugin_picks_only.unwrap_or(true)
}

/// Saves the Manage plugins star toggle, leaving other settings untouched.
pub(crate) fn save_plugin_picks_only(on: bool) -> Result<(), String> {
    save(WriteKind::User, |file| file.plugin_picks_only = Some(on))
}

/// Whether the welcome screen shows at start; on until the user switches it off.
pub(crate) fn load_show_welcome() -> bool {
    read_settings_or_default().show_welcome.unwrap_or(true)
}

/// Saves the welcome screen's checkbox, leaving other settings untouched.
pub(crate) fn save_show_welcome(on: bool) -> Result<(), String> {
    save(WriteKind::User, |file| file.show_welcome = Some(on))
}

pub(crate) fn load_tutorial_camera() -> Option<crate::platform::camera::CameraInfo> {
    read_settings_or_default().tutorial_camera
}

pub(crate) fn save_tutorial_camera(
    camera: &crate::platform::camera::CameraInfo,
) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.tutorial_camera = Some(camera.clone())
    })
}

pub(crate) fn load_tutorial_mic() -> Option<crate::app_state::MicChoice> {
    read_settings_or_default().tutorial_mic
}

pub(crate) fn save_tutorial_mic(mic: &crate::app_state::MicChoice) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.tutorial_mic = Some(mic.clone())
    })
}

/// What the Export dialog remembers between sessions (`plans/20261017.Export.md`
/// section 3): every choice but the range, the file name and the title. Plain
/// ids rather than the pipeline's enums, so the file does not follow their
/// Rust names; the dialog (`ui/export_ui.rs`) turns them back and falls to the
/// default for an id it does not know.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ExportSettings {
    /// What to render: `master`, `stems` or `both`. The stems' checklist is
    /// not remembered.
    pub what: String,
    /// Render each stem through the Master chain (one pass per stem).
    pub stems_through_master: bool,
    /// The lit format families: `wav`, `flac`, `mp3`, `ogg`.
    pub families: Vec<String>,
    /// Each family's depth or quality, as an `ExportFormat` id.
    pub wav: String,
    pub flac: String,
    pub mp3: String,
    pub ogg: String,
    /// `None` is the project's rate.
    pub sample_rate: Option<u32>,
    /// `ring_out` or `cut`.
    pub tail: String,
    pub high_quality: bool,
    /// `off`, `tpdf` or `shaped`.
    pub dither: String,
    /// `off`, `peak` or `loudness`.
    pub normalise: String,
    pub target_lufs: f64,
    /// A folder the user chose; `None` is the project's `Exports` folder.
    pub folder: Option<PathBuf>,
    pub artist: String,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            what: "master".to_string(),
            stems_through_master: false,
            families: vec!["wav".to_string()],
            wav: "wav24".to_string(),
            flac: "flac24".to_string(),
            mp3: "mp3_320".to_string(),
            ogg: "ogg_q8".to_string(),
            sample_rate: None,
            tail: "ring_out".to_string(),
            high_quality: true,
            dither: "tpdf".to_string(),
            normalise: "off".to_string(),
            target_lufs: -14.0,
            folder: None,
            artist: String::new(),
        }
    }
}

pub(crate) fn load_export_settings() -> ExportSettings {
    read_settings_or_default().export
}

/// Replaces the Export choices, leaving other settings untouched.
pub(crate) fn save_export_settings(export: &ExportSettings) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.export = export.clone();
    })
}

/// The user's per-plugin preferences as the file holds them: the two visibility lists, the
/// category and kind overrides, the native-GUI scales, the keys-to-plugin, never-sleep and
/// keep-on-one-core lists, all keyed by `PluginKey` strings, and the Sampler's remembered
/// Slicer settings (parsed by the one owner, `plugin_prefs::PluginPrefs`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PluginPrefsState {
    pub hidden: Vec<String>,
    pub unhidden: Vec<String>,
    pub categories: std::collections::BTreeMap<String, String>,
    pub effect_categories: std::collections::BTreeMap<String, String>,
    pub gui_scales: std::collections::BTreeMap<String, u16>,
    pub keys_to_plugin: Vec<String>,
    pub never_sleep: Vec<String>,
    pub keep_on_one_core: Vec<String>,
    pub sandboxed: Vec<String>,
    /// The Sampler's remembered Slicer settings, as written (`PluginPrefs` parses them).
    pub sampler_slicing: Option<SlicingSetting>,
}

/// The Slicer's method and knobs as `settings.json` holds them: ids, not enum positions, so a
/// hand edit reads; `PluginPrefs::remembered_slicing` parses and clamps them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SlicingSetting {
    pub method: String,
    pub count: u8,
    pub grid: String,
    pub sensitivity: f32,
    pub min_length_ms: f32,
}

/// One plugin the web catalogue installed: the files it placed (a `.clap`/`.vst3` file or bundle
/// directory, and its companions), by format. Written by the app side only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    pub(crate) catalog_id: String,
    pub(crate) version: String,
    pub(crate) files: Vec<(crate::plugin_format::PluginFormat, PathBuf)>,
    /// Seconds since the Unix epoch.
    pub(crate) installed_at: u64,
    /// Data folders placed beside the plugin (`~/.u-he/<Name>`). Uninstall removes only the
    /// files `data_files` lists from them, never the user's own. Absent from a record written
    /// before data folders existed.
    #[serde(default)]
    pub(crate) data_dirs: Vec<PathBuf>,
    /// Every file the downloads placed in `data_dirs`, as it was placed. `None` in a record
    /// written before the list existed: uninstall then keeps the whole folder.
    #[serde(default)]
    pub(crate) data_files: Option<Vec<DataFile>>,
    /// The content pack's folder (Surge XT's patches), placed and removed whole.
    #[serde(default)]
    pub(crate) content: Option<ContentFolder>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ContentFolder {
    pub(crate) dir: PathBuf,
    /// The pack it was extracted from: an update with the same one downloads nothing.
    pub(crate) sha256: String,
    /// What was placed. A folder that no longer has both is kept.
    pub(crate) files: u64,
    pub(crate) bytes: u64,
}

/// One file a download placed in a data folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DataFile {
    /// Relative to the data root (`~/.u-he`), so its first component is the folder's name:
    /// `Zebralette3/Presets/Zebralette3/Init.h2p`.
    pub(crate) path: PathBuf,
    /// Its content as placed; a file that no longer matches was changed by the plugin or the
    /// user, and an uninstall keeps it.
    pub(crate) sha256: String,
}

/// The Tracks pane's and Mixer's row sizes (plan
/// `20261007-GroupingUngrouping` 2.2), in logical pixels so they scale
/// with the display. Both panes read them through `track_layout::compute`
/// only. A key missing from the file takes its default; an out-of-range
/// value is clamped on load, with a warning (`sanitized`).
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TrackLayoutConfig {
    /// A Collapsed track's line.
    pub(crate) collapsed_height: f32,
    /// A Standard row: the height every track had before height states.
    pub(crate) standard_height: f32,
    /// An Expanded track's height as a multiple of Standard, unless the
    /// track sets its own, and the range any multiple is held to.
    pub(crate) expanded_multiple: f32,
    pub(crate) expanded_multiple_min: f32,
    pub(crate) expanded_multiple_max: f32,
    /// The gap between two rows.
    pub(crate) track_spacing: f32,
    /// One indentation bar's width (`ui/tracks/indent.rs`).
    pub(crate) indent_bar_width: f32,
    /// The least height a Collapsed track's click target has, centred on
    /// its line.
    pub(crate) collapsed_click_height: f32,
    /// Below this row height a clip draws as a plain coloured bar, without
    /// its waveform, notes or automation curve.
    pub(crate) clip_content_min_height: f32,
}

impl TrackLayoutConfig {
    /// Today's sizes: rows 38 px high, 1.5 px apart.
    pub(crate) const DEFAULT: Self = Self {
        collapsed_height: 3.0,
        standard_height: 38.0,
        expanded_multiple: 2.0,
        expanded_multiple_min: 1.0,
        expanded_multiple_max: 4.0,
        track_spacing: 1.5,
        indent_bar_width: 6.0,
        collapsed_click_height: 8.0,
        clip_content_min_height: 38.0,
    };

    /// An Expanded track's multiple: its own, or the default, held to
    /// the range.
    pub(crate) fn expanded_multiple_or_default(&self, own: Option<f32>) -> f32 {
        own.filter(|m| m.is_finite())
            .unwrap_or(self.expanded_multiple)
            .clamp(self.expanded_multiple_min, self.expanded_multiple_max)
    }

    /// Every value held to a range the panes can draw (no zero or
    /// negative height, a click target no smaller than the line, ...);
    /// each value moved is reported in `warnings`.
    pub(crate) fn sanitized(self, warnings: &mut crate::load_safety::LoadWarnings) -> Self {
        let d = Self::DEFAULT;
        let mut clamp = |name: &str, value: f32, min: f32, max: f32, default: f32| -> f32 {
            let fixed = if value.is_finite() {
                value.clamp(min, max)
            } else {
                default.clamp(min, max)
            };
            if fixed != value {
                warnings.push(format!(
                    "track_layout.{name} {value} is outside {min}..={max}; using {fixed}"
                ));
            }
            fixed
        };
        let standard_height = clamp(
            "standard_height",
            self.standard_height,
            30.0,
            200.0,
            d.standard_height,
        );
        let collapsed_height = clamp(
            "collapsed_height",
            self.collapsed_height,
            1.0,
            12.0,
            d.collapsed_height,
        );
        let expanded_multiple_min = clamp(
            "expanded_multiple_min",
            self.expanded_multiple_min,
            1.0,
            8.0,
            d.expanded_multiple_min,
        );
        let expanded_multiple_max = clamp(
            "expanded_multiple_max",
            self.expanded_multiple_max,
            expanded_multiple_min,
            8.0,
            d.expanded_multiple_max,
        );
        Self {
            collapsed_height,
            standard_height,
            expanded_multiple: clamp(
                "expanded_multiple",
                self.expanded_multiple,
                expanded_multiple_min,
                expanded_multiple_max,
                d.expanded_multiple,
            ),
            expanded_multiple_min,
            expanded_multiple_max,
            track_spacing: clamp(
                "track_spacing",
                self.track_spacing,
                0.0,
                8.0,
                d.track_spacing,
            ),
            indent_bar_width: clamp(
                "indent_bar_width",
                self.indent_bar_width,
                1.0,
                16.0,
                d.indent_bar_width,
            ),
            collapsed_click_height: clamp(
                "collapsed_click_height",
                self.collapsed_click_height,
                collapsed_height,
                standard_height,
                d.collapsed_click_height,
            ),
            clip_content_min_height: clamp(
                "clip_content_min_height",
                self.clip_content_min_height,
                0.0,
                1000.0,
                d.clip_content_min_height,
            ),
        }
    }
}

impl Default for TrackLayoutConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Cap on the "Recent" list.
const RECENT_PROJECTS_MAX: usize = 16;

/// One "Recent" entry; `last_saved` is `None` if the folder or its
/// song is gone.
#[derive(Clone)]
pub(crate) struct RecentProject {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) last_saved: Option<std::time::SystemTime>,
}

/// Newest first; entries with no mtime sort last but stay listed until
/// the user tries to open them.
fn sort_recent_by_last_saved(mut entries: Vec<RecentProject>) -> Vec<RecentProject> {
    entries.sort_by(|a, b| match (a.last_saved, b.last_saved) {
        (Some(x), Some(y)) => y.cmp(&x),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    entries
}

#[derive(Serialize, Deserialize, Clone)]
struct SampleLibraryData {
    name: String,
    path: String,
}

/// One configured sample-library root, pure data.
pub(crate) struct SampleLibraryEntry {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
}

#[derive(Serialize, Deserialize, Clone)]
struct PresetLibraryData {
    plugin_id: String,
    name: String,
    path: String,
}

/// One configured preset-library root for one specific plugin, pure
/// data — same shape as `SampleLibraryEntry`, kept a separate type
/// rather than reused directly: a sample library and a preset library
/// are never the same folder, and callers (the preset picker) already
/// take `(name, path)` pairs generically rather than either named type
/// (`ui::file_browser::draw_file_picker`).
pub(crate) struct PresetLibraryEntry {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
}

#[cfg(test)]
thread_local! {
    /// The folder this thread's test redirected `settings_dir()` into (`with_temp_config_home`),
    /// one per test, so redirected tests run side by side. A thread the app spawns carries it
    /// over with `inherit_test_root`.
    static TEST_ROOT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn test_root() -> Option<PathBuf> {
    TEST_ROOT.with_borrow(Clone::clone)
}

/// The test's settings root, taken on the spawning thread and applied first on the new one;
/// zero-sized outside tests. Every spawn in `src/` applies it or says why not
/// (`source_audit::every_spawned_thread_inherits_the_test_settings_root`).
#[derive(Clone)]
pub(crate) struct TestRoot {
    #[cfg(test)]
    root: Option<PathBuf>,
}

pub(crate) fn inherit_test_root() -> TestRoot {
    TestRoot {
        #[cfg(test)]
        root: test_root(),
    }
}

impl TestRoot {
    pub(crate) fn apply(self) {
        #[cfg(test)]
        TEST_ROOT.set(self.root);
    }
}

pub(crate) fn settings_dir() -> Option<PathBuf> {
    // Tests override this via a thread-local rather than
    // `std::env::set_var`: unrelated tests construct `SlimphonicApp`
    // concurrently and read the real env, and racing `set_var` is a data
    // race that lost writes here.
    #[cfg(test)]
    {
        if let Some(dir) = test_root() {
            return Some(dir.join("slimphonic"));
        }
        // A test that did not redirect still never reaches the user's real settings: the
        // freeze tests' saves filled Bram's recent projects, and an unguarded save of a
        // test's sample libraries replaced his own (2026-10-30). Shared by every unguarded
        // test of this run, never by the user.
        return Some(unredirected_test_settings_dir());
    }
    #[allow(unreachable_code)]
    dirs::config_dir().map(|dir| dir.join("slimphonic"))
}

/// Where the app keeps state that is not configuration: the hidden folders of projects never
/// saved, the saved plugin scans. Under the same test redirect as `settings_dir()`.
pub(crate) fn state_dir() -> Option<PathBuf> {
    #[cfg(test)]
    {
        // Only the thread that holds the redirect: another test's redirect is deleted when
        // that test ends, which would pull a folder out from under this one.
        return test_sibling_dir("slimphonic-state");
    }
    #[allow(unreachable_code)]
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .map(|dir| dir.join("slimphonic"))
}

/// The app's own data folder (`$XDG_DATA_HOME/slimphonic`, `~/.local/share/slimphonic`): the
/// online libraries' logins and staging, the web catalogue's installs. Under the same test
/// redirect as `state_dir()`.
pub(crate) fn data_dir() -> Option<PathBuf> {
    #[cfg(test)]
    {
        return test_sibling_dir("slimphonic-data");
    }
    #[allow(unreachable_code)]
    dirs::data_dir().map(|dir| dir.join("slimphonic"))
}

/// The user's wastebasket (`$XDG_DATA_HOME/Trash`); under a test a folder of its own, never the
/// real one. Windows keeps a bin per drive: `platform::trash::put` ignores this folder there.
pub(crate) fn trash_home() -> Option<PathBuf> {
    #[cfg(test)]
    {
        return test_sibling_dir("Trash");
    }
    #[allow(unreachable_code)]
    dirs::data_dir().map(|dir| dir.join("Trash"))
}

/// A folder beside the settings folder a test works in, or beside the shared unredirected one.
#[cfg(test)]
fn test_sibling_dir(name: &str) -> Option<PathBuf> {
    let base = if in_temp_config_home() {
        settings_dir()?
    } else {
        unredirected_test_settings_dir()
    };
    Some(base.parent()?.join(name))
}

/// The folder holding one session marker per running Slimphonic (`app_state::session_marker`).
/// A test that did not redirect gets none: markers are shared between processes, and one
/// test's would be reopened by the next test's app.
pub(crate) fn sessions_dir() -> Option<PathBuf> {
    #[cfg(test)]
    if !in_temp_config_home() {
        return None;
    }
    state_dir().map(|dir| dir.join("sessions"))
}

/// The folder holding one hidden folder per never-saved project.
pub(crate) fn unsaved_root() -> Option<PathBuf> {
    state_dir().map(|dir| dir.join("unsaved"))
}

/// Whether `dir` is a never-saved project's hidden folder.
pub(crate) fn is_unsaved_dir(dir: &Path) -> bool {
    unsaved_root().is_some_and(|root| dir.parent() == Some(&root))
}

/// An unsaved project's folder name: the local start time and the process id (with a counter after the first
/// folder of a process), so two sessions never share one.
// On the night the clock goes back two folders can carry the same local time; the session part
// keeps them apart, only their order within that hour can be off (an accepted edge case).
pub(crate) fn unsaved_folder_name(t: crate::platform::stdout::LocalTime, session: &str) -> String {
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}-{session}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// "Unsaved 2026-11-08 14:03" for a folder named by `unsaved_folder_name`.
pub(crate) fn unsaved_label(folder_name: &str) -> String {
    let mut parts = folder_name.split('-');
    let (date, time) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if date.len() == 8 && time.len() >= 4 {
        format!(
            "Unsaved {}-{}-{} {}:{}",
            &date[..4],
            &date[4..6],
            &date[6..],
            &time[..2],
            &time[2..4]
        )
    } else {
        format!("Unsaved {folder_name}")
    }
}

/// The unsaved folders under the root that hold a song.
fn orphaned_unsaved_projects() -> Vec<RecentProject> {
    let Some(root) = unsaved_root() else {
        return Vec::new();
    };
    let mut found: Vec<RecentProject> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let saved = crate::project::pieces::last_saved(&path)?;
            // Pieces without their Song are a folder still arriving, not a song to open.
            if !crate::project::pieces::is_project_dir(&path) {
                return None;
            }
            Some(RecentProject {
                name: unsaved_label(&entry.file_name().to_string_lossy()),
                path,
                last_saved: Some(saved),
            })
        })
        .collect();
    found.sort_by_key(|p| std::cmp::Reverse(p.last_saved));
    found
}

/// How long an orphaned unsaved project is kept.
pub(crate) const UNSAVED_KEEP_DAYS: u64 = 30;

/// Removes the unsaved folders whose song (or the folder itself, when there is none) is older
/// than 30 days, with their audio and machine folder, unless a live session has them in `open`;
/// returns how many.
pub(crate) fn prune_old_unsaved_projects(open: &[PathBuf]) -> usize {
    let Some(root) = unsaved_root() else {
        return 0;
    };
    let limit = std::time::Duration::from_secs(UNSAVED_KEEP_DAYS * 86_400);
    let mut removed = 0;
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        let modified = crate::project::pieces::last_saved(&path)
            .or_else(|| std::fs::metadata(&path).ok()?.modified().ok());
        let old = modified
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age > limit);
        if !old || open.contains(&path) {
            continue;
        }
        let id = crate::project::pieces::project_id_of(&path);
        if std::fs::remove_dir_all(&path).is_ok() {
            // Its machine folder (frozen renders, its takes) goes with it.
            if let Some(id) = id {
                crate::project::pieces::forget_machine(&path, id);
            }
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
fn in_temp_config_home() -> bool {
    TEST_ROOT.with_borrow(Option::is_some)
}

/// Where a test's settings go when it did not redirect them (`with_temp_config_home`).
#[cfg(test)]
fn unredirected_test_settings_dir() -> PathBuf {
    std::env::temp_dir()
        .join(format!("slimphonic-test-settings-{}", std::process::id()))
        .join("slimphonic")
}

fn settings_path() -> Option<PathBuf> {
    settings_dir().map(|dir| dir.join("settings.json"))
}

/// What the user should hear about the settings file: bad keys at start-up, and the
/// first write after a damaged file. Static because `MidiManager::persist` and the
/// other savers have no app handle.
#[derive(Default)]
struct SettingsNotices {
    /// Bad keys already reported, so every load after the first stays quiet.
    reported: std::collections::BTreeSet<String>,
    startup: Vec<String>,
    after_write: Option<String>,
}

/// One set per test root (`None` outside tests), so a notice one test raised never shows in
/// another.
static NOTICES: std::sync::Mutex<std::collections::BTreeMap<Option<PathBuf>, SettingsNotices>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn with_notices<T>(f: impl FnOnce(&mut SettingsNotices) -> T) -> T {
    #[cfg(test)]
    let key = test_root();
    #[cfg(not(test))]
    let key = None;
    let mut guard = NOTICES.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.entry(key).or_default())
}

/// Tells the user, once per key and value, that a stored value was reset to its default.
pub(crate) fn report_invalid_value(key: &str, value: &str) {
    let key = format!("{key} (unknown value \"{value}\")");
    with_notices(|n| {
        if n.reported.insert(key.clone()) {
            let line = format!("settings.json: {key} is invalid and was reset to its default");
            eprintln!("[settings] {line}");
            n.startup.push(line);
        }
    });
}

/// A choice stored as a string id: the one place that turns an id back into a value.
pub(crate) trait StoredId: Copy + 'static {
    const ALL: &'static [Self];

    fn id(self) -> &'static str;

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.id() == id)
    }
}

/// The value stored under `key`: a missing id is `default`; an id this version does not know is
/// `default` too, reported once at start-up (the key keeps its neighbours).
pub(crate) fn stored_choice<T: StoredId>(key: &str, id: Option<&str>, default: T) -> T {
    let Some(id) = id else { return default };
    T::from_id(id).unwrap_or_else(|| {
        report_invalid_value(key, id);
        default
    })
}

/// The complaints a load collected (bad keys), for `LoadWarnings` at start-up.
pub(crate) fn take_startup_notices() -> Vec<String> {
    with_notices(|n| std::mem::take(&mut n.startup))
}

/// The Status line for the first user write after a damaged file, once.
pub(crate) fn take_write_notice() -> Option<String> {
    with_notices(|n| n.after_write.take())
}

/// Parses `text` key by key: a key that does not deserialize alone is dropped (its field
/// takes the default) and named in the second result. `Err` only for text that is not a
/// JSON object.
fn parse_settings_keys(text: &str) -> Result<(SettingsFile, Vec<String>), String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("settings.json couldn't be parsed: {e}"))?;
    let serde_json::Value::Object(map) = value else {
        return Err("settings.json couldn't be parsed: it is not a JSON object".to_string());
    };
    let mut good = serde_json::Map::new();
    let mut bad = Vec::new();
    for (key, value) in map {
        let mut one = serde_json::Map::new();
        one.insert(key.clone(), value.clone());
        match serde_json::from_value::<SettingsFile>(serde_json::Value::Object(one)) {
            Ok(_) => {
                good.insert(key, value);
            }
            Err(e) => bad.push(format!("{key} ({e})")),
        }
    }
    let file = serde_json::from_value(serde_json::Value::Object(good))
        .map_err(|e| format!("settings.json couldn't be parsed: {e}"))?;
    Ok((file, bad))
}

/// Copies a damaged file next to itself as `settings.json.bad-<unix seconds>`, unless a
/// `.bad-*` copy with the same bytes is already there. Returns the copy's path.
fn copy_damaged_file_aside(path: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(path).ok()?;
    let dir = path.parent()?;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("settings.json.bad-")
            && std::fs::read(entry.path()).is_ok_and(|b| b == bytes)
        {
            return Some(entry.path());
        }
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut copy = dir.join(format!("settings.json.bad-{secs}"));
    let mut n = 1;
    while copy.exists() {
        copy = dir.join(format!("settings.json.bad-{secs}-{n}"));
        n += 1;
    }
    std::fs::write(&copy, bytes).ok()?;
    Some(copy)
}

/// The settings file as on disk. A missing file is the defaults; good keys of a file
/// with bad ones are kept and the bad ones reported once. A file that is not JSON (or not
/// readable) is an error, so no caller mistakes it for "empty": the file is copied aside
/// once and the error says where.
fn read_settings_file() -> Result<SettingsFile, String> {
    let Some(path) = settings_path() else {
        return Ok(SettingsFile::default());
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(SettingsFile::default()),
        Err(e) => return Err(format!("settings.json couldn't be read: {e}")),
    };
    match parse_settings_keys(&text) {
        Ok((file, bad)) => {
            for key in bad {
                let line = format!("settings.json: {key} is invalid and was reset to its default");
                with_notices(|n| {
                    if n.reported.insert(key) {
                        eprintln!("[settings] {line}");
                        n.startup.push(line);
                    }
                });
            }
            Ok(file)
        }
        Err(e) => {
            let copy = copy_damaged_file_aside(&path)
                .map(|c| format!(" A copy is at {}.", c.display()))
                .unwrap_or_default();
            Err(format!(
                "{e}.{copy} Fix or delete it; Slimphonic runs on defaults until you change a setting"
            ))
        }
    }
}

/// The file as the last sweep left it: parsed once, then re-read when its mtime moves or
/// after the app's own write. Every load goes through this; `update` reads fresh, so a write
/// never builds on a stale copy.
fn cached_settings_file() -> Result<SettingsFile, String> {
    let Some(path) = settings_path() else {
        return Ok(SettingsFile::default());
    };
    SETTINGS_CACHE
        .lock_ignore_poison()
        .get_or_load(&path, read_settings_file)
        .clone()
}

static SETTINGS_CACHE: LazyLock<Mutex<PolledCache<Result<SettingsFile, String>>>> =
    LazyLock::new(Default::default);

/// The whole "Recent" list with the unsaved folders' orphans, keyed by the settings file and
/// watching it, the unsaved root and every listed project's `song.json`.
static RECENT_CACHE: LazyLock<Mutex<PolledCache<Vec<RecentProject>>>> =
    LazyLock::new(Default::default);

/// Once per frame with the frame time: notices an edit of `settings.json` made outside the
/// app, and a project moved in or out of the "Recent" list's folders.
pub(crate) fn poll_files(now: f64) {
    SETTINGS_CACHE.lock_ignore_poison().sweep(now);
    RECENT_CACHE.lock_ignore_poison().sweep(now);
}

/// For loads: a damaged file reads as defaults, and nothing is written.
fn read_settings_or_default() -> SettingsFile {
    cached_settings_file().unwrap_or_default()
}

/// Whether a save answers something the user did or happens by itself (a device poll, a
/// recent project): only the first may replace a damaged file.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteKind {
    User,
    Automatic,
}

/// What `update` did with the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Saved {
    Written,
    /// The file is damaged and the write was automatic: left as it is.
    SkippedDamaged,
}

/// The one read-modify-write of `settings.json`. A damaged file is replaced by defaults plus
/// the change when the user asked for it (the copy beside it keeps the original), and left
/// alone by an automatic write. One at a time: the input gain worker saves beside the GUI
/// thread, and of two overlapping updates the later write would drop the earlier's change.
fn update(kind: WriteKind, change: impl FnOnce(&mut SettingsFile)) -> Result<Saved, String> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _updating = ONE_AT_A_TIME.lock_ignore_poison();
    let mut file = match read_settings_file() {
        Ok(file) => file,
        Err(_) if kind == WriteKind::Automatic => return Ok(Saved::SkippedDamaged),
        Err(e) => {
            let line = "The damaged settings.json was replaced by defaults plus your change; \
                        the copy beside it keeps the original."
                .to_string();
            eprintln!("[settings] {e}");
            with_notices(|n| n.after_write = Some(line));
            SettingsFile::default()
        }
    };
    change(&mut file);
    let written = write_settings_file(&file);
    if let Some(path) = settings_path() {
        SETTINGS_CACHE.lock_ignore_poison().invalidate(&path);
        RECENT_CACHE.lock_ignore_poison().invalidate(&path);
    }
    written.map(|()| Saved::Written)
}

/// `update` for a saver whose caller does not care whether an automatic write was skipped.
fn save(kind: WriteKind, change: impl FnOnce(&mut SettingsFile)) -> Result<(), String> {
    update(kind, change).map(|_| ())
}

/// Writes the file atomically: a uniquely named temp file renamed over
/// `settings.json`, so a reader never sees a torn file (which parsed as
/// "empty" and let the next save wipe real settings).
fn write_settings_file(file: &SettingsFile) -> Result<(), String> {
    let dir = settings_dir().ok_or("No home directory found — can't save settings.".to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
    crate::platform::fs::write_atomic(
        &dir.join("settings.json"),
        text.as_bytes(),
        crate::platform::fs::Durability::Synced,
    )
    .map_err(|e| e.to_string())
}

/// The track layout's sizes, clamped (`TrackLayoutConfig::sanitized`, its
/// complaints in `warnings`). A file without them gets the defaults
/// written in, so there is something to edit.
pub(crate) fn load_track_layout(
    warnings: &mut crate::load_safety::LoadWarnings,
) -> TrackLayoutConfig {
    let file = match cached_settings_file() {
        Ok(file) => file,
        Err(e) => {
            warnings.push(e);
            return TrackLayoutConfig::DEFAULT;
        }
    };
    for line in take_startup_notices() {
        warnings.push(line);
    }
    match file.track_layout {
        Some(config) => config.sanitized(warnings),
        None => {
            if let Err(e) = save_track_layout(&TrackLayoutConfig::DEFAULT) {
                warnings.push(format!("couldn't write the track layout defaults: {e}"));
            }
            TrackLayoutConfig::DEFAULT
        }
    }
}

/// Saves the track layout's sizes, leaving other settings untouched.
pub(crate) fn save_track_layout(config: &TrackLayoutConfig) -> Result<(), String> {
    save(WriteKind::Automatic, |file| {
        file.track_layout = Some(*config);
    })
}

pub(crate) fn load_sample_libraries() -> Vec<SampleLibraryEntry> {
    read_settings_or_default()
        .sample_libraries
        .into_iter()
        .map(|d| SampleLibraryEntry {
            name: d.name,
            path: PathBuf::from(d.path),
        })
        .collect()
}

/// Saves the sample libraries, leaving other settings untouched.
/// Best-effort.
pub(crate) fn save_sample_libraries(libraries: &[SampleLibraryEntry]) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.sample_libraries = libraries
            .iter()
            .map(|e| SampleLibraryData {
                name: e.name.clone(),
                path: e.path.display().to_string(),
            })
            .collect();
    })
}

/// Which Online libraries are off and which the user added.
pub(crate) fn load_online_libraries() -> crate::online_libraries::recipe::OnlineLibrarySettings {
    read_settings_or_default().online_libraries
}

/// Saves the Online libraries' settings, leaving other settings untouched.
pub(crate) fn save_online_libraries(
    libraries: &crate::online_libraries::recipe::OnlineLibrarySettings,
) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.online_libraries = libraries.clone();
    })
}

/// This plugin's own configured preset libraries — never another
/// plugin's, and never the bundled factory library (that's the
/// resources root, not a setting; see `presets::factory_preset_dir`).
pub(crate) fn load_preset_libraries(plugin_id: &str) -> Vec<PresetLibraryEntry> {
    read_settings_or_default()
        .preset_libraries
        .into_iter()
        .filter(|d| d.plugin_id == plugin_id)
        .map(|d| PresetLibraryEntry {
            name: d.name,
            path: PathBuf::from(d.path),
        })
        .collect()
}

/// Replaces this plugin's own preset libraries, leaving every other
/// plugin's (and every other setting) untouched. Best-effort.
pub(crate) fn save_preset_libraries(
    plugin_id: &str,
    libraries: &[PresetLibraryEntry],
) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.preset_libraries.retain(|d| d.plugin_id != plugin_id);
        file.preset_libraries
            .extend(libraries.iter().map(|e| PresetLibraryData {
                plugin_id: plugin_id.to_string(),
                name: e.name.clone(),
                path: e.path.display().to_string(),
            }));
    })
}

/// The Author name to pre-fill a new preset's Save dialog with, if one
/// has been saved before.
pub(crate) fn load_default_preset_author() -> Option<String> {
    read_settings_or_default().default_preset_author
}

/// Remembers `author` as the default for next time; an empty/
/// whitespace-only string clears it back to `None` instead of storing
/// an empty string.
pub(crate) fn save_default_preset_author(author: &str) -> Result<(), String> {
    save(WriteKind::User, |file| {
        let trimmed = author.trim();
        file.default_preset_author = (!trimmed.is_empty()).then(|| trimmed.to_string());
    })
}

/// The longest name of a person in a shared song.
pub(crate) const NAME_MAX_CHARS: usize = 40;

/// A person's name as shown, wherever it came from (a hostile file included): control
/// characters gone, trimmed, at most `NAME_MAX_CHARS` characters.
pub(crate) fn clean_name(raw: &str) -> String {
    let printable: String = raw
        .chars()
        .filter(|c| !c.is_control() && !crate::names::is_format_char(*c))
        .collect();
    let cut: String = printable.trim().chars().take(NAME_MAX_CHARS).collect();
    cut.trim_end().to_string()
}

/// The name others see: the saved one, else the login name with a capital, else the computer's.
fn resolve_person_name(saved: Option<&str>, login: Option<&str>, host: &str) -> String {
    let capital = login.map(clean_name).map(|name| {
        let mut chars = name.chars();
        chars.next().map_or(name.clone(), |first| {
            first.to_uppercase().chain(chars).collect()
        })
    });
    [saved.map(clean_name), capital]
        .into_iter()
        .flatten()
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| clean_name(host))
}

pub(crate) fn person_name() -> String {
    let saved = read_settings_or_default().person_name;
    let login = crate::platform::os::login_name();
    resolve_person_name(
        saved.as_deref(),
        login.as_deref(),
        &crate::platform::os::host_name(),
    )
}

/// Remembers `name` as mine; one that cleans to nothing goes back to the default.
pub(crate) fn save_person_name(name: &str) -> Result<(), String> {
    save(WriteKind::User, |file| {
        let name = clean_name(name);
        file.person_name = (!name.is_empty()).then_some(name);
    })
}

/// Every capture device's record offset (see `SettingsFile::
/// input_record_offsets_us`), by source id.
pub(crate) fn load_input_record_offsets() -> std::collections::HashMap<String, i64> {
    read_settings_or_default()
        .input_record_offsets_us
        .into_iter()
        .collect()
}

/// What the web catalogue installed. Only `app_web_catalog.rs` calls the save.
pub(crate) fn load_web_installed() -> Vec<Record> {
    read_settings_or_default().web_installed
}

/// Replaces the install records, leaving other settings untouched.
pub(crate) fn save_web_installed(records: &[Record], kind: WriteKind) -> Result<Saved, String> {
    update(kind, |file| {
        file.web_installed = records.to_vec();
    })
}

/// The licence URLs the user accepted, by catalogue entry.
pub(crate) fn load_accepted_licences() -> std::collections::BTreeMap<String, String> {
    read_settings_or_default().accepted_licences
}

/// Replaces the accepted licences, leaving other settings untouched.
pub(crate) fn save_accepted_licences(
    accepted: &std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.accepted_licences = accepted.clone()
    })
}

pub(crate) fn load_plugin_prefs() -> PluginPrefsState {
    let file = read_settings_or_default();
    PluginPrefsState {
        hidden: file.hidden_plugins,
        unhidden: file.unhidden_plugins,
        categories: file.plugin_categories,
        effect_categories: file.plugin_effect_categories,
        gui_scales: file.plugin_gui_scales,
        keys_to_plugin: file.plugin_keys_to_plugin,
        never_sleep: file.plugin_never_sleep,
        keep_on_one_core: file.plugin_keep_on_one_core,
        sandboxed: file.plugin_sandboxed,
        sampler_slicing: remembered_in_this_test(file.sampler_slicing),
    }
}

/// A test that did not redirect the settings dir shares one file with every other such test:
/// a Slicer setting one of them remembered must not reach another's new Sampler.
fn remembered_in_this_test<T>(value: Option<T>) -> Option<T> {
    #[cfg(test)]
    if !in_temp_config_home() {
        return None;
    }
    value
}

/// Replaces every per-plugin preference together (`PluginPrefsState`), leaving other
/// settings untouched.
pub(crate) fn save_plugin_prefs(state: &PluginPrefsState) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.hidden_plugins = state.hidden.clone();
        file.unhidden_plugins = state.unhidden.clone();
        file.plugin_categories = state.categories.clone();
        file.plugin_effect_categories = state.effect_categories.clone();
        file.plugin_gui_scales = state.gui_scales.clone();
        file.plugin_keys_to_plugin = state.keys_to_plugin.clone();
        file.plugin_never_sleep = state.never_sleep.clone();
        file.plugin_keep_on_one_core = state.keep_on_one_core.clone();
        file.plugin_sandboxed = state.sandboxed.clone();
        file.sampler_slicing = state.sampler_slicing.clone();
    })
}

/// The saved control scheme, or the default; a hand-edited file that breaks
/// a rule is repaired by `Controls::from_setting`.
pub(crate) fn load_controls() -> crate::controls::Controls {
    read_settings_or_default()
        .controls
        .as_ref()
        .map(crate::controls::Controls::from_setting)
        .unwrap_or_default()
}

/// The shortcuts: the table's defaults and the file's valid overrides.
pub(crate) fn load_keymap() -> crate::actions::Keymap {
    crate::actions::Keymap::new(read_settings_or_default().shortcuts.as_ref())
}

/// Replaces the control scheme, leaving other settings untouched.
pub(crate) fn save_controls(controls: &crate::controls::Controls) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.controls = Some(controls.to_setting());
    })
}

/// One remembered MIDI device: its stable id (`midi::devices::DeviceId`),
/// whether it connects, and when it was last present.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct MidiDeviceSetting {
    pub id: String,
    /// A setting without one is an input, the only kind there was.
    #[serde(default)]
    pub direction: crate::midi::Direction,
    pub enabled: bool,
    /// The device's MPE switch.
    #[serde(default)]
    pub mpe: bool,
    pub last_seen_unix: u64,
}

/// The remembered MIDI input devices.
pub(crate) fn load_midi_devices() -> Vec<MidiDeviceSetting> {
    read_settings_or_default().midi_devices
}

/// Replaces the remembered MIDI input devices, leaving other settings untouched.
pub(crate) fn save_midi_devices(
    devices: &[MidiDeviceSetting],
    kind: WriteKind,
) -> Result<Saved, String> {
    update(kind, |file| {
        file.midi_devices = devices.to_vec();
    })
}

/// The Play helpers this machine saved: Grid assist (off if never saved) and the record
/// Strength (1 if never saved, clamped to 0..=1).
pub(crate) fn load_play_helpers() -> (bool, f32) {
    let file = read_settings_or_default();
    let strength = file.play_strength.unwrap_or(1.0).clamp(0.0, 1.0);
    (file.play_grid_assist.unwrap_or(false), strength)
}

/// Saves Grid assist and the record Strength, leaving other settings untouched.
pub(crate) fn save_play_helpers(grid_assist: bool, strength: f32) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.play_grid_assist = Some(grid_assist);
        file.play_strength = Some(strength.clamp(0.0, 1.0));
    })
}

/// The piano roll's Quantize settings, strength clamped to 0..=1; the default if never saved.
pub(crate) fn load_quantize() -> crate::grid_assist::QuantizeSettings {
    let mut q = read_settings_or_default().quantize.unwrap_or_default();
    q.strength = q.strength.clamp(0.0, 1.0);
    q
}

/// Saves the piano roll's Quantize settings, leaving other settings untouched.
pub(crate) fn save_quantize(settings: crate::grid_assist::QuantizeSettings) -> Result<(), String> {
    save(WriteKind::User, |file| file.quantize = Some(settings))
}

/// What a new project does with its samples; leave them where they are if never chosen.
pub(crate) fn load_samples_choice() -> crate::project::SamplesChoice {
    read_settings_or_default()
        .samples_choice
        .unwrap_or_default()
}

/// The machine id hashed (systemd asks never to hand it out raw); empty when unreadable.
fn machine_stamp() -> String {
    match crate::platform::os::machine_id().as_str() {
        "" => String::new(),
        id => crate::project::pieces::sha256_hex(id.as_bytes())[..16].to_string(),
    }
}

/// The installation id of this computer, made and kept on the first call. A damaged
/// `settings.json` is left alone, so that app run uses a new id nobody keeps.
pub(crate) fn collaborator_id() -> u64 {
    make_id_of(&machine_stamp())
}

fn make_id_of(stamp: &str) -> u64 {
    let mut id = crate::app_state::random_id();
    let _ = update(WriteKind::Automatic, |file| {
        id = *file.collaborator_ids.entry(stamp.to_string()).or_insert(id);
    });
    id
}

#[cfg(test)]
pub(crate) fn load_collaborator_id() -> Option<u64> {
    let ids = read_settings_or_default().collaborator_ids;
    ids.get(&machine_stamp()).copied()
}

/// The folder the Drum Kit's "Export kit..." last wrote into, if it was ever used.
pub(crate) fn load_drumkit_export_folder() -> Option<PathBuf> {
    read_settings_or_default().drumkit_export_folder
}

/// Remembers `folder` as where the next Drum Kit export starts.
pub(crate) fn save_drumkit_export_folder(folder: &Path) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.drumkit_export_folder = Some(folder.to_path_buf());
    })
}

/// Where Open and Save As start: the folder that held the last saved project while it is still
/// there, else the user's home (Documents on Windows).
pub(crate) fn load_project_start_folder() -> PathBuf {
    read_settings_or_default()
        .project_folder
        .filter(|folder| folder.is_dir())
        .or(dirs::document_dir().filter(|_| cfg!(windows)))
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Remembers `folder`, the one a project was just saved in, as where Open and Save As start.
pub(crate) fn save_project_folder(folder: &Path) -> Result<(), String> {
    save(WriteKind::Automatic, |file| {
        file.project_folder = Some(folder.to_path_buf());
    })
}

/// The external-sync choice; Internal with no ports if never saved.
pub(crate) fn load_midi_sync() -> crate::midi_sync::MidiSyncSettings {
    let file = read_settings_or_default();
    crate::midi_sync::MidiSyncSettings {
        mode: stored_choice(
            "midi_sync_mode",
            file.midi_sync_mode.as_deref(),
            crate::midi_sync::SyncMode::default(),
        ),
        // A name saved with ALSA's client numbers parses to the same id as a bare id.
        follow_port: file
            .midi_clock_follow_port
            .as_deref()
            .map(crate::midi::device_id_from_port_name),
        send_port: file
            .midi_clock_send_port
            .as_deref()
            .map(crate::midi::device_id_from_port_name),
        send_offset_ms: crate::midi_sync::sanitize_offset_ms(
            file.midi_clock_send_offset_ms.unwrap_or(0.0),
        ),
        follow_offset_ms: crate::midi_sync::sanitize_offset_ms(
            file.midi_clock_follow_offset_ms.unwrap_or(0.0),
        ),
    }
}

/// Saves the external-sync choice, leaving other settings untouched.
pub(crate) fn save_midi_sync(sync: &crate::midi_sync::MidiSyncSettings) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.midi_sync_mode = Some(sync.mode.id().to_string());
        file.midi_clock_follow_port = sync.follow_port.as_ref().map(|id| id.as_str().to_string());
        file.midi_clock_send_port = sync.send_port.as_ref().map(|id| id.as_str().to_string());
        file.midi_clock_send_offset_ms = Some(sync.send_offset_ms);
        file.midi_clock_follow_offset_ms = Some(sync.follow_offset_ms);
    })
}

/// The Browser's Preview gain in dB, clamped to its range; the default if never saved.
pub(crate) fn load_preview_gain_db() -> f32 {
    use crate::audio::{PREVIEW_GAIN_DEFAULT_DB, PREVIEW_GAIN_MAX_DB, PREVIEW_GAIN_MIN_DB};
    let db = read_settings_or_default().preview_gain_db;
    db.filter(|db| db.is_finite())
        .map_or(PREVIEW_GAIN_DEFAULT_DB, |db| {
            db.clamp(PREVIEW_GAIN_MIN_DB, PREVIEW_GAIN_MAX_DB)
        })
}

/// Saves the Preview gain, leaving other settings untouched.
pub(crate) fn save_preview_gain_db(db: f32) -> Result<(), String> {
    save(WriteKind::User, |file| file.preview_gain_db = Some(db))
}

/// Whether Ableton Link was left on; off if never saved.
pub(crate) fn load_link_enabled() -> bool {
    read_settings_or_default().link_enabled.unwrap_or(false)
}

/// Saves whether Ableton Link is on, leaving other settings untouched.
pub(crate) fn save_link_enabled(on: bool) -> Result<(), String> {
    save(WriteKind::User, |file| file.link_enabled = Some(on))
}

/// Whether Ableton Link's Start Stop Sync was left on; off if never saved.
pub(crate) fn load_link_start_stop_sync() -> bool {
    read_settings_or_default()
        .link_start_stop_sync
        .unwrap_or(false)
}

/// Saves whether Start Stop Sync is on, leaving other settings untouched.
pub(crate) fn save_link_start_stop_sync(on: bool) -> Result<(), String> {
    save(WriteKind::User, |file| file.link_start_stop_sync = Some(on))
}

/// The remembered computer-keyboard octave and spelling, each defaulted on its own: a file
/// without the octave loads 4, one without the spelling (or with one this version cannot
/// read, reported) loads plain names.
pub(crate) fn load_keyboard_layout() -> (u8, crate::computer_keyboard::NoteSpelling) {
    let file = read_settings_or_default();
    let mut layout = crate::computer_keyboard::KeyboardLayout::default();
    if let Some(octave) = file.keyboard_low_octave {
        layout.set_low_octave(octave);
    }
    let spelling = stored_choice(
        "keyboard_note_spelling",
        file.keyboard_note_spelling.as_deref(),
        layout.spelling,
    );
    (layout.low_octave, spelling)
}

/// Saves the computer keyboard's octave and spelling, leaving other settings untouched.
pub(crate) fn save_keyboard_layout(
    low_octave: u8,
    spelling: crate::computer_keyboard::NoteSpelling,
) -> Result<(), String> {
    save(WriteKind::User, |file| {
        file.keyboard_low_octave = Some(low_octave);
        file.keyboard_note_spelling = Some(spelling.id().to_string());
    })
}

/// A stable, hand-picked on-disk identifier per scale -- independent of
/// `KeyboardScale::name()`'s own display text, which is free to reword
/// without breaking a saved settings file.
impl StoredId for crate::computer_keyboard::KeyboardScale {
    const ALL: &'static [Self] = &Self::ALL;

    fn id(self) -> &'static str {
        use crate::computer_keyboard::KeyboardScale::*;
        match self {
            Major => "major",
            NaturalMinor => "natural_minor",
            MajorPentatonic => "major_pentatonic",
            MinorPentatonic => "minor_pentatonic",
            Lydian => "lydian",
            Dorian => "dorian",
            Mixolydian => "mixolydian",
            Phrygian => "phrygian",
            MajorBlues => "major_blues",
            HarmonicMinor => "harmonic_minor",
            WholeTone => "whole_tone",
            MelodicMinor => "melodic_minor",
        }
    }
}

impl StoredId for crate::computer_keyboard::NoteSpelling {
    const ALL: &'static [Self] = &[Self::Plain, Self::ByKey];

    fn id(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::ByKey => "by_key",
        }
    }
}

/// The "Recent" list, newest first; renamed or deleted projects still
/// appear.
pub(crate) fn load_recent_projects(current_unsaved: Option<&Path>) -> Vec<RecentProject> {
    let mut recent = match settings_path() {
        Some(key) => RECENT_CACHE
            .lock_ignore_poison()
            .get_or_load_watching(&key, || recent_watch_list(&key), recent_with_orphans)
            .clone(),
        None => recent_with_orphans(),
    };
    // Never this session's own folder.
    recent.retain(|p| Some(p.path.as_path()) != current_unsaved);
    recent
}

/// What the "Recent" list is built from: the settings file, the unsaved root and each listed
/// project's `song.json`.
fn recent_watch_list(settings: &Path) -> Vec<PathBuf> {
    let listed = read_settings_or_default().recent_projects;
    [settings.to_path_buf()]
        .into_iter()
        .chain(unsaved_root())
        .chain(
            listed
                .iter()
                .map(|p| Path::new(p).join(crate::project::pieces::SONG_FILE)),
        )
        .collect()
}

/// The listed projects newest first, then what a crash or a closed window left in the
/// unsaved root.
fn recent_with_orphans() -> Vec<RecentProject> {
    let mapped = read_settings_or_default()
        .recent_projects
        .into_iter()
        .map(|p| {
            let path = PathBuf::from(p);
            let name = crate::project::pieces::shown_folder_name(&path);
            let last_saved = crate::project::pieces::last_saved(&path);
            RecentProject {
                path,
                name,
                last_saved,
            }
        })
        .collect();
    let mut recent = sort_recent_by_last_saved(mapped);
    recent.extend(orphaned_unsaved_projects());
    recent
}

/// Moves `dir` to the front of the "Recent" list (canonicalized,
/// deduped, capped).
pub(crate) fn remember_recent_project(dir: &Path) -> Result<(), String> {
    let canonical = crate::platform::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    // A hidden unsaved folder is listed by `load_recent_projects` itself, never remembered.
    if unsaved_root().is_some_and(|root| {
        canonical.starts_with(crate::platform::fs::canonicalize(&root).unwrap_or(root))
    }) {
        return Ok(());
    }
    save(WriteKind::Automatic, |file| {
        file.recent_projects.retain(|p| {
            crate::platform::fs::canonicalize(PathBuf::from(p)).unwrap_or_else(|_| PathBuf::from(p))
                != canonical
        });
        file.recent_projects
            .insert(0, canonical.display().to_string());
        file.recent_projects.truncate(RECENT_PROJECTS_MAX);
    })
}

/// Whether this thread's test has redirected `settings_dir()` (`with_temp_config_home`). Per
/// thread: another test's scan must not arm markers in a redirect that is not its own.
#[cfg(test)]
pub(crate) fn test_settings_dir_redirected() -> bool {
    in_temp_config_home()
}

/// For a test that writes the file behind the cache's back.
#[cfg(test)]
fn forget_cached_files() {
    if let Some(path) = settings_path() {
        SETTINGS_CACHE.lock_ignore_poison().invalidate(&path);
        RECENT_CACHE.lock_ignore_poison().invalidate(&path);
    }
}

/// Runs `f` with `settings_dir()`, `state_dir()` and `data_dir()` in a folder of its own, so
/// redirected tests run side by side; the folder, its cache entries and its notices go when
/// `f` ends or panics. Any test that saves or opens a project must use this: a test that
/// skipped it once wiped the user's real settings. A thread `f` spawns reads the folder only
/// if the spawn carries `inherit_test_root()`.
#[cfg(test)]
pub(crate) fn with_temp_config_home<T>(f: impl FnOnce() -> T) -> T {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    struct Redirect(PathBuf);
    impl Drop for Redirect {
        fn drop(&mut self) {
            forget_cached_files();
            NOTICES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&Some(self.0.clone()));
            TEST_ROOT.set(None);
            std::fs::remove_dir_all(&self.0).ok();
        }
    }
    let dir = std::env::temp_dir().join(format!(
        "slimphonic_settings_test_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    TEST_ROOT.set(Some(dir.clone()));
    let _redirect = Redirect(dir);
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_computer_of_a_shared_settings_folder_keeps_an_id_of_its_own() {
        with_temp_config_home(|| {
            // "" is a computer whose machine id cannot be read.
            let ids = ["a", "b", ""].map(make_id_of);
            assert!(ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2]);
            for (stamp, id) in ["a", "b", ""].into_iter().zip(ids) {
                assert_eq!(make_id_of(stamp), id, "{stamp:?} gets its own back");
            }
        });
    }

    #[test]
    fn a_persons_name_is_the_setting_else_the_capitalised_login_else_the_computer() {
        let long = "y".repeat(50);
        let cases = [
            (Some(" Ann "), Some("bob"), "pc", "Ann"),
            (None, Some("bob"), "pc", "Bob"),
            (Some("  "), None, "studio-pc", "studio-pc"),
            (Some("A\u{7}\nn\u{202E}n\u{200B}"), None, "pc", "Ann"),
            (Some(long.as_str()), None, "pc", &long[..NAME_MAX_CHARS]),
        ];
        for (saved, login, host, name) in cases {
            assert_eq!(resolve_person_name(saved, login, host), name, "{saved:?}");
        }
    }

    #[test]
    fn an_unsaved_folder_name_reads_back_as_its_label() {
        let t = crate::platform::stdout::LocalTime {
            year: 2026,
            month: 11,
            day: 8,
            hour: 14,
            minute: 3,
            second: 9,
        };
        assert_eq!(
            unsaved_label(&unsaved_folder_name(t, "123.1")),
            "Unsaved 2026-11-08 14:03"
        );
    }

    #[test]
    fn a_test_never_reaches_the_users_real_settings() {
        // Without `with_temp_config_home`: never the user's config folder.
        let real = dirs::config_dir().map(|dir| dir.join("slimphonic"));
        assert_ne!(settings_dir(), real);
        assert!(settings_dir().unwrap().starts_with(std::env::temp_dir()));
    }

    #[test]
    fn two_redirected_tests_running_at_once_keep_their_own_settings() {
        // The barrier is passed only if both closures are inside `with_temp_config_home` at
        // the same time: a lock held for the whole closure would deadlock here.
        let both_inside = std::sync::Barrier::new(2);
        let (a, b) = std::thread::scope(|scope| {
            let run = |choice: Threads| {
                let both_inside = &both_inside;
                move || {
                    with_temp_config_home(|| {
                        save_threads(choice).unwrap();
                        both_inside.wait();
                        let root = inherit_test_root();
                        let worker = std::thread::spawn(move || {
                            root.apply();
                            load_threads()
                        });
                        (load_threads(), worker.join().unwrap(), settings_dir())
                    })
                }
            };
            let a = scope.spawn(run(Threads::Off));
            let b = scope.spawn(run(Threads::Auto));
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_eq!((a.0, a.1), (Threads::Off, Threads::Off));
        assert_eq!((b.0, b.1), (Threads::Auto, Threads::Auto));
        assert_ne!(a.2, b.2);
    }

    #[test]
    fn a_thread_spawned_inside_a_redirected_test_reads_that_tests_root() {
        with_temp_config_home(|| {
            let mine = settings_dir();
            let root = inherit_test_root();
            let seen = std::thread::spawn(move || {
                root.apply();
                (settings_dir(), test_settings_dir_redirected())
            })
            .join()
            .unwrap();
            assert_eq!(seen, (mine, true));
            // One that did not carry the root is not redirected.
            let bare = std::thread::spawn(test_settings_dir_redirected)
                .join()
                .unwrap();
            assert!(!bare);
        });
    }

    #[test]
    fn a_panicking_redirected_test_removes_its_directory() {
        let seen = std::sync::Mutex::new(None);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_temp_config_home(|| {
                let dir = settings_dir().unwrap();
                save_threads(Threads::Off).unwrap();
                assert!(dir.exists());
                *seen.lock().unwrap() = Some(dir);
                panic!("the test fails on purpose");
            })
        }));
        assert!(outcome.is_err());
        let dir = seen.lock().unwrap().take().unwrap();
        assert!(!dir.exists() && !dir.parent().unwrap().exists());
        assert!(!test_settings_dir_redirected());
    }

    #[test]
    fn a_notice_raised_in_one_redirected_test_is_not_seen_by_another() {
        let raised = std::sync::Barrier::new(2);
        let (mine, other) = std::thread::scope(|scope| {
            let raiser = scope.spawn(|| {
                with_temp_config_home(|| {
                    report_invalid_value("threads", "bogus");
                    raised.wait();
                    raised.wait();
                    take_startup_notices()
                })
            });
            let watcher = scope.spawn(|| {
                with_temp_config_home(|| {
                    raised.wait();
                    let seen = take_startup_notices();
                    raised.wait();
                    seen
                })
            });
            (raiser.join().unwrap(), watcher.join().unwrap())
        });
        assert_eq!(mine.len(), 1);
        assert!(other.is_empty());
    }

    /// The settings, state and data folders are where users' files already are; a `dirs` bump
    /// that moved one would orphan them.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_data_folder_and_settings_path_do_not_move() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let xdg = |var: &str, fallback: &str| match std::env::var_os(var) {
            Some(v) if Path::new(&v).is_absolute() => PathBuf::from(v),
            _ => home.join(fallback),
        };
        assert_eq!(dirs::config_dir(), Some(xdg("XDG_CONFIG_HOME", ".config")));
        assert_eq!(dirs::data_dir(), Some(xdg("XDG_DATA_HOME", ".local/share")));
        assert_eq!(dirs::cache_dir(), Some(xdg("XDG_CACHE_HOME", ".cache")));
        assert_eq!(dirs::home_dir(), Some(home.clone()));
    }

    fn device_setting(id: &str, enabled: bool) -> MidiDeviceSetting {
        MidiDeviceSetting {
            id: id.to_string(),
            direction: crate::midi::Direction::Input,
            enabled,
            mpe: false,
            last_seen_unix: 1_700_000_000,
        }
    }

    #[test]
    fn threads_setting_round_trips_and_defaults_to_auto() {
        with_temp_config_home(|| {
            assert_eq!(load_threads(), Threads::Auto);
            save_midi_devices(&[device_setting("Port A", true)], WriteKind::Automatic).unwrap();
            save_threads(Threads::Auto).unwrap();
            assert_eq!(load_threads(), Threads::Auto);
            assert_eq!(load_midi_devices(), vec![device_setting("Port A", true)]);
            save_threads(Threads::Off).unwrap();
            assert_eq!(load_threads(), Threads::Off);
        });
    }

    #[test]
    fn input_gain_round_trips_per_source() {
        with_temp_config_home(|| {
            assert_eq!(load_input_gain("Internal Microphone"), None);
            save_input_gain("Internal Microphone", 3.5).unwrap();
            save_input_gain("MOTU M4", -6.0).unwrap();
            save_threads(Threads::Off).unwrap();
            assert_eq!(load_input_gain("Internal Microphone"), Some(3.5));
            assert_eq!(load_input_gain("MOTU M4"), Some(-6.0));
            assert_eq!(load_input_gain("Other"), None);
        });
    }

    /// The input gain worker saves while the GUI thread may be in the middle of a save of its
    /// own: neither write may be built on a copy read before the other landed.
    #[test]
    fn a_save_from_another_thread_during_a_save_keeps_both_changes() {
        with_temp_config_home(|| {
            let (read_tx, read_rx) = std::sync::mpsc::channel();
            let (saved_tx, saved_rx) = std::sync::mpsc::channel::<()>();
            let root = inherit_test_root();
            std::thread::scope(|scope| {
                // Between its read and its write until the other save is done, or 200 ms (a
                // save that waits for this one is never done meanwhile).
                scope.spawn(move || {
                    root.apply();
                    save(WriteKind::Automatic, |file| {
                        read_tx.send(()).unwrap();
                        let _ = saved_rx.recv_timeout(std::time::Duration::from_millis(200));
                        file.default_preset_author = Some("Ann".to_string());
                    })
                    .unwrap();
                });
                read_rx.recv().unwrap();
                save_input_gain("mic", 3.0).unwrap();
                let _ = saved_tx.send(());
            });
            assert_eq!(load_input_gain("mic"), Some(3.0));
            assert_eq!(load_default_preset_author().as_deref(), Some("Ann"));
        });
    }

    #[test]
    fn the_plugin_picks_toggle_defaults_on_and_round_trips() {
        with_temp_config_home(|| {
            assert!(load_plugin_picks_only());
            save_plugin_picks_only(false).unwrap();
            assert!(!load_plugin_picks_only());
            save_plugin_picks_only(true).unwrap();
            assert!(load_plugin_picks_only());
        });
    }

    #[test]
    fn the_play_helpers_round_trip_beside_the_midi_devices() {
        with_temp_config_home(|| {
            save_midi_devices(&[device_setting("Port A", true)], WriteKind::User).unwrap();
            save_play_helpers(true, 0.25).unwrap();
            assert_eq!(load_play_helpers(), (true, 0.25));
            assert_eq!(load_midi_devices(), vec![device_setting("Port A", true)]);
            save_play_helpers(false, 0.0).unwrap();
            assert_eq!(load_play_helpers(), (false, 0.0));
        });
    }

    #[test]
    fn absent_or_malformed_play_helpers_read_as_grid_assist_off_and_full_strength() {
        with_temp_config_home(|| {
            assert_eq!(load_play_helpers(), (false, 1.0));
            write_settings_text(r#"{"play_grid_assist": "yes", "play_strength": "half"}"#);
            assert_eq!(load_play_helpers(), (false, 1.0));
            write_settings_text(r#"{"play_grid_assist": true}"#);
            assert_eq!(load_play_helpers(), (true, 1.0));
        });
    }

    #[test]
    fn the_play_strength_is_clamped_to_zero_to_one_on_save_and_load() {
        with_temp_config_home(|| {
            write_settings_text(r#"{"play_strength": 3.5}"#);
            assert_eq!(load_play_helpers().1, 1.0);
            write_settings_text(r#"{"play_strength": -0.5}"#);
            assert_eq!(load_play_helpers().1, 0.0);
            save_play_helpers(true, 7.0).unwrap();
            assert_eq!(load_play_helpers(), (true, 1.0));
        });
    }

    #[test]
    fn a_hand_set_samples_default_applies_to_a_new_project() {
        use crate::project::SamplesChoice;
        with_temp_config_home(|| {
            assert_eq!(load_samples_choice(), SamplesChoice::Reference);
            write_settings_text(r#"{"samples_choice": "collect"}"#);
            assert_eq!(load_samples_choice(), SamplesChoice::Collect);
            let mut app = crate::SlimphonicApp::for_test();
            assert_eq!(app.save.samples, SamplesChoice::Collect);
            app.save.samples = SamplesChoice::Reference;
            app.reset_to_blank_project();
            assert_eq!(app.save.samples, SamplesChoice::Collect);
            app.remove_session_marker();
        });
    }

    #[test]
    fn the_quantize_settings_round_trip_default_when_absent_and_clamp_the_strength() {
        use crate::grid_assist::QuantizeSettings;
        with_temp_config_home(|| {
            assert_eq!(load_quantize(), QuantizeSettings::default());
            let edited = QuantizeSettings {
                strength: 0.5,
                starts: false,
                ends: true,
                keep_length: false,
            };
            save_quantize(edited).unwrap();
            assert_eq!(load_quantize(), edited);
            write_settings_text(r#"{"quantize": {"strength": 4.0, "ends": true}}"#);
            let loaded = load_quantize();
            assert!(loaded.strength == 1.0 && loaded.ends && loaded.starts);
            write_settings_text(r#"{"quantize": "loud"}"#);
            assert_eq!(load_quantize(), QuantizeSettings::default());
        });
    }

    #[test]
    fn backend_setting_round_trips_and_defaults_to_auto() {
        with_temp_config_home(|| {
            assert_eq!(load_backend(), BackendSetting::Auto);
            save_threads(Threads::Off).unwrap();
            for setting in [
                BackendSetting::Only(BackendId::Jack),
                BackendSetting::Only(BackendId::Cpal),
                BackendSetting::Only(BackendId::Driver),
                BackendSetting::Auto,
            ] {
                save_backend(setting).unwrap();
                assert_eq!(load_backend(), setting);
                assert_eq!(BackendSetting::from_policy(setting.policy()), setting);
            }
            assert_eq!(load_threads(), Threads::Off);
        });
    }

    #[test]
    fn an_unknown_backend_setting_reads_as_auto_and_is_reported() {
        with_temp_config_home(|| {
            let dir = settings_dir().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("settings.json"), r#"{"backend": "oss4"}"#).unwrap();
            assert_eq!(load_backend(), BackendSetting::Auto);
            let notices = with_notices(|n| n.startup.clone());
            assert!(
                notices
                    .iter()
                    .any(|n| n.contains("backend") && n.contains("oss4")),
                "{notices:?}"
            );
        });
    }

    #[test]
    fn missing_settings_file_loads_as_empty_not_an_error() {
        with_temp_config_home(|| {
            assert!(load_sample_libraries().is_empty());
        });
    }

    #[test]
    fn sample_libraries_round_trip_through_save_and_load() {
        with_temp_config_home(|| {
            let libs = vec![
                SampleLibraryEntry {
                    name: "Drums".to_string(),
                    path: PathBuf::from("/home/user/Samples/Drums"),
                },
                SampleLibraryEntry {
                    name: "Vocals".to_string(),
                    path: PathBuf::from("/home/user/Samples/Vocals"),
                },
            ];
            save_sample_libraries(&libs).expect("save should succeed");

            let loaded = load_sample_libraries();
            assert_eq!(loaded.len(), 2);
            assert_eq!(loaded[0].name, "Drums");
            assert_eq!(loaded[0].path, PathBuf::from("/home/user/Samples/Drums"));
            assert_eq!(loaded[1].name, "Vocals");
        });
    }

    #[test]
    fn plugin_prefs_round_trip_without_clobbering_other_settings() {
        with_temp_config_home(|| {
            assert_eq!(load_plugin_prefs(), PluginPrefsState::default());
            save_midi_devices(&[device_setting("Port A", true)], WriteKind::Automatic).unwrap();
            let state = PluginPrefsState {
                hidden: vec!["clap:com.example.a".into(), "ladspa:1773".into()],
                unhidden: vec!["ladspa:2601".into()],
                categories: [("clap:com.example.b".to_string(), "fm".to_string())].into(),
                effect_categories: [("clap:com.example.h".to_string(), "vocal".to_string())].into(),
                gui_scales: [("vst3:00112233445566778899aabbccddeeff".to_string(), 125)].into(),
                keys_to_plugin: vec!["clap:com.example.c".into()],
                never_sleep: vec!["clap:com.example.d".into()],
                keep_on_one_core: vec!["clap:com.example.e".into()],
                sandboxed: vec!["clap:com.example.f".into()],
                sampler_slicing: Some(SlicingSetting {
                    method: "divisions".into(),
                    count: 12,
                    grid: "1/8".into(),
                    sensitivity: 0.25,
                    min_length_ms: 80.0,
                }),
            };
            save_plugin_prefs(&state).unwrap();
            assert_eq!(load_plugin_prefs(), state);
            assert_eq!(load_midi_devices(), vec![device_setting("Port A", true)]);
            save_midi_devices(&[device_setting("Port B", true)], WriteKind::Automatic).unwrap();
            assert_eq!(
                load_plugin_prefs(),
                state,
                "another save must not touch the lists"
            );
            save_plugin_prefs(&PluginPrefsState::default()).unwrap();
            assert_eq!(load_plugin_prefs(), PluginPrefsState::default());
        });
    }

    #[test]
    fn corrupted_settings_file_loads_as_empty_rather_than_panicking() {
        with_temp_config_home(|| {
            let dir = settings_dir().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("settings.json"), "not valid json").unwrap();
            assert!(load_sample_libraries().is_empty());
        });
    }

    #[test]
    fn missing_computer_keyboard_settings_load_the_default_octave_and_plain_names() {
        with_temp_config_home(|| {
            assert_eq!(
                load_keyboard_layout(),
                (2, crate::computer_keyboard::NoteSpelling::Plain)
            );
        });
    }

    #[test]
    fn the_computer_keyboard_octave_and_spelling_round_trip() {
        use crate::computer_keyboard::NoteSpelling;
        with_temp_config_home(|| {
            for saved in [(2, NoteSpelling::ByKey), (5, NoteSpelling::Plain)] {
                save_keyboard_layout(saved.0, saved.1).expect("save should succeed");
                assert_eq!(load_keyboard_layout(), saved);
            }
        });
    }

    fn write_settings_text(text: &str) {
        let dir = settings_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.json"), text).unwrap();
        forget_cached_files();
    }

    #[test]
    fn an_unknown_stored_id_falls_back_to_the_default_and_reports_once() {
        with_temp_config_home(|| {
            write_settings_text(r#"{"threads": "turbo", "midi_sync_mode": "link"}"#);
            for _ in 0..3 {
                assert_eq!(load_threads(), Threads::Auto);
            }
            assert_eq!(load_midi_sync().mode, crate::midi_sync::SyncMode::Internal);
            let notices = with_notices(|n| n.startup.clone());
            assert_eq!(notices.len(), 2, "{notices:?}");
            assert!(notices[0].contains("threads") && notices[0].contains("turbo"));
            assert!(notices[1].contains("midi_sync_mode") && notices[1].contains("link"));
            assert_eq!(stored_choice("x", None, Threads::Auto), Threads::Auto);
            assert_eq!(
                with_notices(|n| n.startup.len()),
                2,
                "a missing id is silent"
            );
        });
    }

    #[test]
    fn a_bad_shortcut_entry_costs_only_that_entry_and_is_never_rewritten() {
        with_temp_config_home(|| {
            write_settings_text(
                r#"{"threads": "off", "shortcuts": {"new_track": ["Ctrl+Bogus"], "save": "Ctrl+B"}}"#,
            );
            assert_eq!(load_threads(), Threads::Off);
            let keymap = load_keymap();
            assert_eq!(
                keymap.chords(crate::actions::Action::Save)[0].render(false),
                "Ctrl+B"
            );
            save_threads(Threads::Auto).unwrap();
            let written = std::fs::read_to_string(settings_path().unwrap()).unwrap();
            assert!(written.contains("Ctrl+Bogus"), "{written}");
        });
    }

    #[test]
    fn a_bad_keyboard_spelling_keeps_the_octave() {
        with_temp_config_home(|| {
            write_settings_text(r#"{"keyboard_low_octave": 3, "keyboard_note_spelling": "fancy"}"#);
            assert_eq!(
                load_keyboard_layout(),
                (3, crate::computer_keyboard::NoteSpelling::Plain)
            );
            let notices = with_notices(|n| n.startup.clone());
            assert!(
                notices.iter().any(|n| n.contains("keyboard_note_spelling")),
                "{notices:?}"
            );
        });
    }

    #[test]
    fn every_stored_choice_round_trips_its_id() {
        use crate::computer_keyboard::{KeyboardScale, NoteSpelling};
        use crate::controls::{Modifier, Preset, RenameGesture, RmbAction};
        use crate::export_pipeline::{DitherMode, ExportFormat};
        use crate::midi_sync::SyncMode;
        use crate::ui::export_ui::{NormaliseChoice, What};
        fn check<T: StoredId + PartialEq + std::fmt::Debug>() {
            let ids: Vec<&str> = T::ALL.iter().map(|v| v.id()).collect();
            for (i, &v) in T::ALL.iter().enumerate() {
                assert_eq!(T::from_id(v.id()), Some(v));
                assert!(!ids[..i].contains(&v.id()), "{:?} repeats an id", v);
            }
            assert_eq!(T::from_id("no such id"), None);
        }
        check::<Threads>();
        check::<crate::audio_backend::BackendId>();
        check::<BackendSetting>();
        check::<SyncMode>();
        check::<KeyboardScale>();
        check::<NoteSpelling>();
        check::<Modifier>();
        check::<RmbAction>();
        check::<RenameGesture>();
        check::<Preset>();
        check::<What>();
        check::<crate::audio::TailMode>();
        check::<DitherMode>();
        check::<NormaliseChoice>();
        check::<ExportFormat>();
    }

    #[test]
    fn a_keyboard_settings_file_without_an_octave_loads_the_default_one() {
        with_temp_config_home(|| {
            write_settings_text(r#"{"keyboard_note_spelling": "by_key"}"#);
            assert_eq!(
                load_keyboard_layout(),
                (2, crate::computer_keyboard::NoteSpelling::ByKey)
            );
        });
    }

    #[test]
    fn the_preview_gain_survives_a_restart_and_is_not_in_the_song() {
        with_temp_config_home(|| {
            assert_eq!(load_preview_gain_db(), -6.0);
            save_preview_gain_db(-13.5).unwrap();
            forget_cached_files();
            assert_eq!(load_preview_gain_db(), -13.5);
            save_preview_gain_db(-60.0).unwrap();
            assert_eq!(load_preview_gain_db(), -24.0, "clamped into the range");
            save_link_enabled(true).unwrap();
            assert_eq!(
                load_preview_gain_db(),
                -24.0,
                "other settings don't clobber it"
            );
        });
        // A song saved with a non-default gain holds no trace of it, and opening it leaves
        // this machine's setting alone.
        with_temp_config_home(|| {
            let dir = test_tmp::TestDir::new("slim_preview_gain_song");
            save_preview_gain_db(-13.5).unwrap();
            let mut app = crate::SlimphonicApp::for_test();
            assert_eq!(app.preview_decoder.gain_db, -13.5);
            app.save_project_as(dir.join("song")).unwrap();
            let mut files = vec![dir.join("song")];
            while let Some(path) = files.pop() {
                if path.is_dir() {
                    files.extend(
                        std::fs::read_dir(&path)
                            .unwrap()
                            .flatten()
                            .map(|e| e.path()),
                    );
                } else if let Ok(text) = std::fs::read_to_string(&path) {
                    assert!(!text.contains("preview_gain"), "{}", path.display());
                }
            }
            save_preview_gain_db(-9.0).unwrap();
            let mut fresh = crate::SlimphonicApp::for_test();
            fresh.open_project(dir.join("song")).unwrap();
            assert_eq!(fresh.preview_decoder.gain_db, -9.0);
            assert_eq!(load_preview_gain_db(), -9.0);
        });
    }

    #[test]
    fn link_enabled_round_trips_and_defaults_to_off() {
        with_temp_config_home(|| {
            assert!(!load_link_enabled());
            save_link_enabled(true).unwrap();
            assert!(load_link_enabled());
            save_midi_sync(&crate::midi_sync::MidiSyncSettings::default()).unwrap();
            assert!(load_link_enabled(), "other settings don't clobber it");
            save_link_enabled(false).unwrap();
            assert!(!load_link_enabled());
        });
    }

    #[test]
    fn link_start_stop_sync_round_trips_and_defaults_to_off() {
        with_temp_config_home(|| {
            assert!(!load_link_start_stop_sync());
            save_link_start_stop_sync(true).unwrap();
            assert!(load_link_start_stop_sync());
            save_link_enabled(true).unwrap();
            assert!(
                load_link_start_stop_sync(),
                "other settings don't clobber it"
            );
            save_link_start_stop_sync(false).unwrap();
            assert!(!load_link_start_stop_sync());
            assert!(load_link_enabled());
        });
    }

    #[test]
    fn midi_sync_round_trips_and_defaults_to_internal() {
        use crate::midi::DeviceId;
        use crate::midi_sync::{MidiSyncSettings, SyncMode};
        with_temp_config_home(|| {
            assert_eq!(load_midi_sync(), MidiSyncSettings::default());
            let sync = MidiSyncSettings {
                mode: SyncMode::FollowClock,
                follow_port: Some(DeviceId::new("Midi Through:Midi Through Port-0")),
                send_port: Some(DeviceId::new("M4:M4 MIDI 1 #2")),
                send_offset_ms: -12.5,
                follow_offset_ms: 7.0,
            };
            save_midi_sync(&sync).expect("save should succeed");
            save_midi_devices(&[device_setting("Keyboard", true)], WriteKind::Automatic)
                .expect("save should succeed");
            assert_eq!(load_midi_sync(), sync, "other settings don't clobber it");
            assert_eq!(load_midi_devices(), vec![device_setting("Keyboard", true)]);
        });
    }

    #[test]
    fn a_hand_edited_sync_offset_loads_clamped() {
        with_temp_config_home(|| {
            let dir = settings_dir().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("settings.json"),
                r#"{"midi_clock_send_offset_ms": 5000.0, "midi_clock_follow_offset_ms": -250.0}"#,
            )
            .unwrap();
            let sync = load_midi_sync();
            assert_eq!(sync.send_offset_ms, 100.0);
            assert_eq!(sync.follow_offset_ms, -100.0);
        });
    }

    #[test]
    fn an_old_saved_raw_port_name_loads_as_its_device_id() {
        with_temp_config_home(|| {
            let dir = settings_dir().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("settings.json"),
                r#"{"midi_clock_follow_port": "Midi Through:Midi Through Port-0 14:0",
                    "midi_clock_send_port": "M4:M4 MIDI 1 16:0"}"#,
            )
            .unwrap();
            let sync = load_midi_sync();
            assert_eq!(
                sync.follow_port.unwrap().as_str(),
                "Midi Through:Midi Through Port-0"
            );
            assert_eq!(sync.send_port.unwrap().as_str(), "M4:M4 MIDI 1");
        });
    }

    #[test]
    fn an_unparsable_file_is_left_untouched_with_a_warning() {
        with_temp_config_home(|| {
            let dir = settings_dir().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("settings.json");
            std::fs::write(&path, r#"{"track_layout": {"#).unwrap();
            let mut warnings = crate::load_safety::LoadWarnings::default();
            assert_eq!(load_track_layout(&mut warnings), TrackLayoutConfig::DEFAULT);
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                r#"{"track_layout": {"#
            );
            let message = warnings.into_status_message("Settings").unwrap();
            assert!(message.contains("couldn't be parsed"), "{message}");
            assert!(message.contains("Fix or delete it"), "{message}");
        });
    }

    fn bad_copies(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("settings.json.bad-")
            })
            .map(|e| e.path())
            .collect()
    }

    #[test]
    fn a_settings_file_with_one_bad_key_keeps_the_rest() {
        with_temp_config_home(|| {
            let dir = settings_dir().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("settings.json"),
                r#"{"threads": "off", "midi_devices": "nonsense", "default_preset_author": "Ann"}"#,
            )
            .unwrap();
            assert_eq!(load_threads(), Threads::Off);
            assert_eq!(load_default_preset_author().as_deref(), Some("Ann"));
            assert!(load_midi_devices().is_empty());
            let mut warnings = crate::load_safety::LoadWarnings::default();
            load_track_layout(&mut warnings);
            let message = warnings.into_status_message("Settings").unwrap();
            assert!(message.contains("midi_devices"), "{message}");
            assert!(bad_copies(&dir).is_empty(), "a bad key is no damaged file");
            save_midi_devices(&[device_setting("Port", true)], WriteKind::Automatic).unwrap();
            assert_eq!(load_default_preset_author().as_deref(), Some("Ann"));
            assert_eq!(load_midi_devices(), vec![device_setting("Port", true)]);
        });
    }

    #[test]
    fn a_corrupt_settings_file_is_not_overwritten_by_a_device_poll() {
        with_temp_config_home(|| {
            let dir = settings_dir().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("settings.json");
            std::fs::write(&path, "{ broken").unwrap();
            assert_eq!(
                save_midi_devices(&[device_setting("Port", true)], WriteKind::Automatic),
                Ok(Saved::SkippedDamaged)
            );
            remember_recent_project(&dir).unwrap();
            assert_eq!(
                save_web_installed(&[], WriteKind::Automatic),
                Ok(Saved::SkippedDamaged)
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ broken");
        });
    }

    fn write_damaged_settings() -> std::path::PathBuf {
        let dir = settings_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, "{ broken").unwrap();
        path
    }

    #[test]
    fn a_user_midi_toggle_replaces_a_damaged_settings_file_and_a_hotplug_poll_does_not() {
        with_temp_config_home(|| {
            let path = write_damaged_settings();
            let devices = [device_setting("Port", true)];
            assert_eq!(
                save_midi_devices(&devices, WriteKind::Automatic),
                Ok(Saved::SkippedDamaged)
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ broken");
            assert_eq!(
                save_midi_devices(&devices, WriteKind::User),
                Ok(Saved::Written)
            );
            assert_eq!(load_midi_devices(), devices.to_vec());
        });
    }

    #[test]
    fn an_install_record_replaces_a_damaged_settings_file_and_adoption_does_not() {
        with_temp_config_home(|| {
            let path = write_damaged_settings();
            let records = [Record {
                catalog_id: "dexed".to_string(),
                version: "1".to_string(),
                files: Vec::new(),
                installed_at: 0,
                data_dirs: Vec::new(),
                data_files: None,
                content: None,
            }];
            assert_eq!(
                save_web_installed(&records, WriteKind::Automatic),
                Ok(Saved::SkippedDamaged)
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ broken");
            assert_eq!(
                save_web_installed(&records, WriteKind::User),
                Ok(Saved::Written)
            );
            assert_eq!(load_web_installed().len(), 1);
        });
    }

    #[test]
    fn a_user_plugin_hide_is_saved_over_a_damaged_file() {
        with_temp_config_home(|| {
            write_damaged_settings();
            let state = PluginPrefsState {
                hidden: vec!["clap:com.example.synth".to_string()],
                ..PluginPrefsState::default()
            };
            save_plugin_prefs(&state).unwrap();
            assert_eq!(load_plugin_prefs().hidden, state.hidden);
        });
    }

    #[test]
    fn a_corrupt_settings_file_is_copied_aside_once() {
        with_temp_config_home(|| {
            let dir = settings_dir().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("settings.json"), "{ broken").unwrap();
            let first = read_settings_file().err().unwrap();
            let _ = read_settings_file();
            let copies = bad_copies(&dir);
            assert_eq!(copies.len(), 1);
            assert_eq!(std::fs::read_to_string(&copies[0]).unwrap(), "{ broken");
            assert!(first.contains(&copies[0].display().to_string()), "{first}");
            assert!(first.contains("Fix or delete it"), "{first}");
        });
    }

    #[test]
    fn the_first_user_write_after_a_corrupt_load_saves_defaults_plus_the_change() {
        with_temp_config_home(|| {
            let dir = settings_dir().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("settings.json"), "{ broken").unwrap();
            assert_eq!(load_threads(), Threads::Auto);
            save_threads(Threads::Off).unwrap();
            assert_eq!(load_threads(), Threads::Off);
            assert!(load_midi_devices().is_empty());
            assert!(take_write_notice().is_some_and(|m| m.contains("replaced")));
            assert!(take_write_notice().is_none(), "said once");
            let copies = bad_copies(&dir);
            assert_eq!(copies.len(), 1);
            assert_eq!(std::fs::read_to_string(&copies[0]).unwrap(), "{ broken");
            save_midi_devices(&[device_setting("Port", true)], WriteKind::Automatic).unwrap();
            assert_eq!(load_midi_devices(), vec![device_setting("Port", true)]);
        });
    }

    #[test]
    fn the_track_layout_round_trips_and_defaults_are_written_when_missing() {
        with_temp_config_home(|| {
            let mut warnings = crate::load_safety::LoadWarnings::default();
            assert_eq!(load_track_layout(&mut warnings), TrackLayoutConfig::DEFAULT);
            assert!(warnings.into_status_message("x").is_none());
            assert_eq!(
                read_settings_or_default().track_layout,
                Some(TrackLayoutConfig::DEFAULT),
                "the defaults went into the file"
            );
            let custom = TrackLayoutConfig {
                standard_height: 44.0,
                track_spacing: 2.0,
                expanded_multiple: 3.0,
                ..TrackLayoutConfig::DEFAULT
            };
            save_track_layout(&custom).unwrap();
            save_midi_devices(&[device_setting("Some port", true)], WriteKind::Automatic).unwrap();
            let mut warnings = crate::load_safety::LoadWarnings::default();
            assert_eq!(load_track_layout(&mut warnings), custom);
            assert!(warnings.into_status_message("x").is_none());
        });
    }

    #[test]
    fn a_bad_track_layout_value_is_clamped_with_a_warning() {
        with_temp_config_home(|| {
            let dir = settings_dir().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("settings.json"),
                r#"{"track_layout": {"standard_height": 0, "collapsed_height": -3,
                    "collapsed_click_height": 500, "expanded_multiple": 9}}"#,
            )
            .unwrap();
            let mut warnings = crate::load_safety::LoadWarnings::default();
            let config = load_track_layout(&mut warnings);
            assert_eq!(config.standard_height, 30.0);
            assert_eq!(config.collapsed_height, 1.0);
            assert_eq!(config.collapsed_click_height, 30.0, "no taller than a row");
            assert_eq!(config.expanded_multiple, 4.0);
            // Keys left out keep their defaults, silently.
            assert_eq!(
                config.track_spacing,
                TrackLayoutConfig::DEFAULT.track_spacing
            );
            let message = warnings.into_status_message("Settings").unwrap();
            for key in [
                "standard_height",
                "collapsed_height",
                "collapsed_click_height",
                "expanded_multiple",
            ] {
                assert!(message.contains(key), "{message}");
            }
            assert!(!message.contains("track_spacing"), "{message}");
        });
    }

    #[test]
    fn the_default_track_layout_needs_no_clamping() {
        let mut warnings = crate::load_safety::LoadWarnings::default();
        assert_eq!(
            TrackLayoutConfig::DEFAULT.sanitized(&mut warnings),
            TrackLayoutConfig::DEFAULT
        );
        assert!(warnings.into_status_message("x").is_none());
    }

    #[test]
    fn midi_devices_settings_round_trip() {
        with_temp_config_home(|| {
            assert!(load_midi_devices().is_empty());
            let devices = vec![
                device_setting("Arturia KeyStep 32:Arturia KeyStep 32 MIDI 1", true),
                device_setting("Midi Through:Midi Through Port-0", false),
            ];
            save_midi_devices(&devices, WriteKind::Automatic).expect("save should succeed");
            save_sample_libraries(&[]).expect("save should succeed");
            assert_eq!(load_midi_devices(), devices, "other saves don't clobber it");
        });
    }

    /// Saving one setting must not clobber the other.
    #[test]
    fn saving_sample_libraries_and_midi_devices_dont_clobber_each_other() {
        with_temp_config_home(|| {
            save_midi_devices(&[device_setting("Keyboard A", true)], WriteKind::Automatic)
                .expect("save should succeed");
            save_sample_libraries(&[SampleLibraryEntry {
                name: "Drums".to_string(),
                path: PathBuf::from("/home/user/Samples/Drums"),
            }])
            .expect("save should succeed");
            assert_eq!(
                load_midi_devices(),
                vec![device_setting("Keyboard A", true)],
                "saving sample libraries shouldn't have erased the previously saved MIDI devices"
            );

            save_midi_devices(&[device_setting("Keyboard B", true)], WriteKind::Automatic)
                .expect("save should succeed");
            let loaded = load_sample_libraries();
            assert_eq!(
                loaded.len(),
                1,
                "saving the MIDI devices shouldn't have erased the previously saved sample libraries"
            );
            assert_eq!(loaded[0].name, "Drums");
        });
    }

    /// Pure ordering logic, no real mtimes (which could tie).
    #[test]
    fn sort_recent_by_last_saved_puts_newest_first_and_missing_mtimes_last() {
        let now = std::time::SystemTime::now();
        let older = now - std::time::Duration::from_secs(60);
        let entries = vec![
            RecentProject {
                path: PathBuf::from("/a"),
                name: "a".to_string(),
                last_saved: Some(older),
            },
            RecentProject {
                path: PathBuf::from("/b"),
                name: "b".to_string(),
                last_saved: None,
            },
            RecentProject {
                path: PathBuf::from("/c"),
                name: "c".to_string(),
                last_saved: Some(now),
            },
        ];
        let sorted = sort_recent_by_last_saved(entries);
        assert_eq!(
            sorted.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["c", "a", "b"]
        );
    }

    fn temp_project_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_recent_projects_test_{}_{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("song.json"), "{}").unwrap();
        dir
    }

    #[test]
    fn missing_recent_projects_loads_as_empty() {
        with_temp_config_home(|| {
            assert!(load_recent_projects(None).is_empty());
        });
    }

    #[test]
    fn remembering_a_project_makes_it_load_back() {
        with_temp_config_home(|| {
            let dir = temp_project_dir("solo");
            remember_recent_project(&dir).expect("remember should succeed");
            let loaded = load_recent_projects(None);
            assert_eq!(loaded.len(), 1);
            assert_eq!(
                loaded[0].path,
                crate::platform::fs::canonicalize(&dir).unwrap()
            );
            assert!(loaded[0].last_saved.is_some());
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn remembering_an_already_present_project_moves_it_to_front_without_duplicating() {
        with_temp_config_home(|| {
            let a = temp_project_dir("a");
            let b = temp_project_dir("b");
            remember_recent_project(&a).expect("remember should succeed");
            remember_recent_project(&b).expect("remember should succeed");
            remember_recent_project(&a).expect("remember should succeed");
            let stored = read_settings_or_default().recent_projects;
            assert_eq!(
                stored.len(),
                2,
                "re-remembering `a` shouldn't add a second entry for it"
            );
            assert_eq!(
                stored[0],
                crate::platform::fs::canonicalize(&a)
                    .unwrap()
                    .display()
                    .to_string()
            );
            std::fs::remove_dir_all(&a).ok();
            std::fs::remove_dir_all(&b).ok();
        });
    }

    #[test]
    fn recent_projects_capped_at_max() {
        with_temp_config_home(|| {
            let dirs: Vec<PathBuf> = (0..RECENT_PROJECTS_MAX + 4)
                .map(|i| temp_project_dir(&format!("cap{i}")))
                .collect();
            for dir in &dirs {
                remember_recent_project(dir).expect("remember should succeed");
            }
            assert_eq!(load_recent_projects(None).len(), RECENT_PROJECTS_MAX);
            for dir in &dirs {
                std::fs::remove_dir_all(dir).ok();
            }
        });
    }

    #[test]
    fn state_dir_follows_the_test_redirect_and_the_unsaved_root_sits_in_it() {
        with_temp_config_home(|| {
            let state = state_dir().unwrap();
            assert!(state.ends_with("slimphonic-state"));
            assert!(state.starts_with(std::env::temp_dir()));
            assert_eq!(unsaved_root(), Some(state.join("unsaved")));
        });
    }

    #[test]
    fn a_hidden_unsaved_folder_is_never_remembered() {
        with_temp_config_home(|| {
            let hidden = unsaved_root().unwrap().join("20261108-140309-1");
            std::fs::create_dir_all(&hidden).unwrap();
            remember_recent_project(&hidden).unwrap();
            assert!(read_settings_or_default().recent_projects.is_empty());
        });
    }

    #[test]
    fn missing_project_json_still_appears_in_the_list_with_no_last_saved_time() {
        with_temp_config_home(|| {
            let dir = temp_project_dir("vanishes");
            remember_recent_project(&dir).expect("remember should succeed");
            std::fs::remove_dir_all(&dir).unwrap();

            let loaded = load_recent_projects(None);
            assert_eq!(
                loaded.len(),
                1,
                "a renamed/deleted project should stay in the list, not be silently dropped"
            );
            assert_eq!(loaded[0].last_saved, None);
        });
    }

    #[test]
    fn settings_are_parsed_once_until_a_write() {
        with_temp_config_home(|| {
            write_settings_text(r#"{"threads": "auto"}"#);
            assert_eq!(load_threads(), Threads::Auto);
            // Gone from disk, still answered: the reads come from the cache.
            let path = settings_path().unwrap();
            std::fs::remove_file(&path).unwrap();
            for _ in 0..20 {
                assert_eq!(load_threads(), Threads::Auto);
            }
            save_threads(Threads::Off).unwrap();
            assert_eq!(
                load_threads(),
                Threads::Off,
                "the app's own write is seen at once"
            );
        });
    }

    #[test]
    fn an_external_settings_edit_is_picked_up_on_the_next_sweep() {
        with_temp_config_home(|| {
            write_settings_text(r#"{"threads": "auto"}"#);
            assert_eq!(load_threads(), Threads::Auto);
            let path = settings_path().unwrap();
            std::fs::write(&path, r#"{"threads": "off"}"#).unwrap();
            assert_eq!(
                load_threads(),
                Threads::Auto,
                "between sweeps the cache answers"
            );
            poll_files(2.0e9);
            assert_eq!(load_threads(), Threads::Off);
        });
    }

    #[test]
    fn the_open_file_menu_reads_recent_projects_once() {
        with_temp_config_home(|| {
            let project = settings_dir().unwrap().join("a_project");
            std::fs::create_dir_all(&project).unwrap();
            std::fs::write(project.join("song.json"), "{}").unwrap();
            remember_recent_project(&project).unwrap();
            assert!(load_recent_projects(None)[0].last_saved.is_some());
            // Frames with the menu open do not stat the project again ...
            std::fs::remove_file(project.join("song.json")).unwrap();
            for _ in 0..20 {
                assert!(load_recent_projects(None)[0].last_saved.is_some());
            }
            // ... until a sweep sees the file gone.
            poll_files(3.0e9);
            assert!(load_recent_projects(None)[0].last_saved.is_none());
        });
    }
}
