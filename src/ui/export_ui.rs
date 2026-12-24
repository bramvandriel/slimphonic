//! The Export dialog (`plans/20261017.Export.md`, section 5): a modal in the
//! main window (backdrop that swallows clicks, a centred non-resizable
//! window) with four panes, a footer that turns into the progress and then
//! the report, and the choices it remembers (`settings::ExportSettings`).
//! The session side (starting, polling and cancelling a render) is
//! `app_export.rs`; this file holds the state, the pure choice logic and the
//! drawing.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;

use super::widgets::{
    checkbox_ui, confirm_modal, fixed_cell, form_row, pill, pill_width_for, text_width,
    widget_state_scope, widget_state_scope_why, WidgetState,
};
use crate::audio::{RenderPhase, RenderProgress, RenderedAudio, StemTrack, TailMode};
use crate::export_pipeline::{
    DitherMode, ExportFormat, ExportJob, ExportPhase, ExportRequest, ExportResult, ExportTags,
    Normalise, StemLabel,
};
use crate::settings::{stored_choice, ExportSettings, StoredId};
use crate::texts;
use crate::SlimphonicApp;

mod report;
pub(crate) use report::ReportSpot;
use report::{draw_measurement, Jump, ReportView};
#[cfg(test)]
mod report_tests;

/// The four format families the Format pane lights, each with its depth row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Family {
    Wav,
    Flac,
    Mp3,
    Ogg,
}

impl Family {
    const ALL: [Family; 4] = [Family::Wav, Family::Flac, Family::Mp3, Family::Ogg];

    fn index(self) -> usize {
        self as usize
    }

    fn label(self) -> &'static str {
        match self {
            Family::Wav => "WAV",
            Family::Flac => "FLAC",
            Family::Mp3 => "MP3",
            Family::Ogg => "OGG",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Family::Wav => "wav",
            Family::Flac => "flac",
            Family::Mp3 => "mp3",
            Family::Ogg => "ogg",
        }
    }

    /// The depth or quality choices: pill label and format.
    fn options(self) -> &'static [(&'static str, ExportFormat)] {
        match self {
            Family::Wav => &[
                ("16", ExportFormat::Wav16),
                ("24", ExportFormat::Wav24),
                ("32 float", ExportFormat::Wav32f),
            ],
            Family::Flac => &[("16", ExportFormat::Flac16), ("24", ExportFormat::Flac24)],
            Family::Mp3 => &[
                ("320 CBR", ExportFormat::Mp3Cbr320),
                ("V0", ExportFormat::Mp3V0),
                ("V2", ExportFormat::Mp3V2),
            ],
            Family::Ogg => &[
                ("High", ExportFormat::OggQ8),
                ("Medium", ExportFormat::OggQ5),
            ],
        }
    }

    fn default_format(self) -> ExportFormat {
        match self {
            Family::Wav => ExportFormat::Wav24,
            Family::Flac => ExportFormat::Flac24,
            Family::Mp3 => ExportFormat::Mp3Cbr320,
            Family::Ogg => ExportFormat::OggQ8,
        }
    }
}

impl StoredId for ExportFormat {
    const ALL: &'static [ExportFormat] = &[
        ExportFormat::Wav16,
        ExportFormat::Wav24,
        ExportFormat::Wav32f,
        ExportFormat::Flac16,
        ExportFormat::Flac24,
        ExportFormat::Mp3Cbr320,
        ExportFormat::Mp3V0,
        ExportFormat::Mp3V2,
        ExportFormat::OggQ8,
        ExportFormat::OggQ5,
    ];

    fn id(self) -> &'static str {
        match self {
            ExportFormat::Wav16 => "wav16",
            ExportFormat::Wav24 => "wav24",
            ExportFormat::Wav32f => "wav32f",
            ExportFormat::Flac16 => "flac16",
            ExportFormat::Flac24 => "flac24",
            ExportFormat::Mp3Cbr320 => "mp3_320",
            ExportFormat::Mp3V0 => "mp3_v0",
            ExportFormat::Mp3V2 => "mp3_v2",
            ExportFormat::OggQ8 => "ogg_q8",
            ExportFormat::OggQ5 => "ogg_q5",
        }
    }
}

impl Family {
    /// The remembered depth `id` for this family; one that is unknown, or another family's, is
    /// the family's default.
    fn stored_format(self, id: &str) -> ExportFormat {
        let format = stored_choice(
            &format!("export.{}", self.id()),
            Some(id),
            self.default_format(),
        );
        if self.options().iter().any(|(_, f)| *f == format) {
            format
        } else {
            self.default_format()
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RangeChoice {
    WholeSong,
    LoopRange,
}

/// What the render writes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum What {
    Master,
    Stems,
    MasterAndStems,
}

impl StoredId for What {
    const ALL: &'static [What] = &[What::Master, What::Stems, What::MasterAndStems];

    fn id(self) -> &'static str {
        match self {
            What::Master => "master",
            What::Stems => "stems",
            What::MasterAndStems => "both",
        }
    }
}

impl StoredId for TailMode {
    const ALL: &'static [TailMode] = &[TailMode::RingOut, TailMode::Cut];

    fn id(self) -> &'static str {
        match self {
            TailMode::RingOut => "ring_out",
            TailMode::Cut => "cut",
        }
    }
}

impl StoredId for DitherMode {
    const ALL: &'static [DitherMode] = &[
        DitherMode::Off,
        DitherMode::Tpdf,
        DitherMode::TpdfNoiseShaped,
    ];

    fn id(self) -> &'static str {
        match self {
            DitherMode::Off => "off",
            DitherMode::Tpdf => "tpdf",
            DitherMode::TpdfNoiseShaped => "shaped",
        }
    }
}

impl StoredId for NormaliseChoice {
    const ALL: &'static [NormaliseChoice] = &[
        NormaliseChoice::Off,
        NormaliseChoice::Peak,
        NormaliseChoice::Loudness,
    ];

    fn id(self) -> &'static str {
        match self {
            NormaliseChoice::Off => "off",
            NormaliseChoice::Peak => "peak",
            NormaliseChoice::Loudness => "loudness",
        }
    }
}

/// A track the Stems checklist offers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StemPick {
    pub track_id: u64,
    /// The track's place in the track list, counted from 1.
    pub number: usize,
    pub name: String,
    /// "Bus" or "Group" for a track that sums others.
    pub sums_others: Option<&'static str>,
    pub muted: bool,
    /// The track feeds Master directly.
    pub routed_to_master: bool,
    pub checked: bool,
}

impl StemPick {
    /// The checkbox text: "Drums (Group)", "Vox (muted)".
    fn label(&self) -> String {
        let name: String = if self.name.chars().count() > 24 {
            self.name.chars().take(23).chain(['…']).collect()
        } else {
            self.name.clone()
        };
        match (self.sums_others, self.muted) {
            (Some(kind), true) => format!("{name} ({kind}, muted)"),
            (Some(kind), false) => format!("{name} ({kind})"),
            (None, true) => format!("{name} (muted)"),
            (None, false) => name,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NormaliseChoice {
    Off,
    Peak,
    Loudness,
}

/// The sample rates beside the project's own.
const RATE_CHOICES: [u32; 4] = [44_100, 48_000, 88_200, 96_000];
/// MPEG-1 Layer III ends at 48 kHz (`export_pipeline`).
const MP3_MAX_RATE: u32 = 48_000;

/// What the session tells the dialog, collected before it borrows its state.
pub(crate) struct ExportContext {
    pub song_beats: f32,
    /// The song's loop range `(start, end)` in beats, when one is set.
    pub loop_range: Option<(f32, f32)>,
    /// The song's tempo map: the info line's length is the map's seconds between the ends.
    pub map: crate::tempo_map::TempoMap,
    pub bar_beats: f32,
    pub project_rate: u32,
    pub project_name: String,
    pub project_dir: Option<PathBuf>,
    /// Why Export can't start now (`export_blocked_reason`).
    pub blocked: Option<&'static str>,
    /// Every track a stem can be made of, in track order, with the default
    /// check: the tracks routed straight to Master, unless muted.
    pub stems: Vec<StemPick>,
    /// An Input Bus has live external audio (`live_input_buses`): the file lacks it unless a
    /// real-time pass records it first.
    pub live_hardware: bool,
    /// How many tracks feed only Output Buses (`tracks_feeding_hardware_only`): the offline
    /// render leaves them out of the file.
    pub hardware_only: usize,
}

/// Every choice the dialog holds. Range, file name and title are per
/// dialog; the rest is remembered (`to_settings`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExportChoices {
    pub what: What,
    /// The Stems checklist: per dialog, not remembered.
    pub stems: Vec<StemPick>,
    /// Each stem alone through the Master chain: remembered.
    pub stems_through_master: bool,
    pub range: RangeChoice,
    pub tail: TailMode,
    pub lit: [bool; 4],
    pub depth: [ExportFormat; 4],
    /// `None` is the project's rate.
    pub sample_rate: Option<u32>,
    pub high_quality: bool,
    /// Record the external hardware's return in real time before the offline render (shown
    /// only with a live Input Bus): per dialog, not remembered.
    pub real_time_first: bool,
    pub dither: DitherMode,
    pub normalise: NormaliseChoice,
    pub target_lufs: f64,
    /// A folder the user chose; `None` is the default folder.
    pub folder: Option<PathBuf>,
    pub name: String,
    pub title: String,
    pub artist: String,
}

impl ExportChoices {
    pub(crate) fn from_settings(settings: &ExportSettings, info: &ExportContext) -> Self {
        let mut lit = [false; 4];
        for family in Family::ALL {
            lit[family.index()] = settings.families.iter().any(|f| f == family.id());
        }
        if !lit.iter().any(|l| *l) {
            lit[Family::Wav.index()] = true;
        }
        let depth_ids = [&settings.wav, &settings.flac, &settings.mp3, &settings.ogg];
        let depth = Family::ALL.map(|family| family.stored_format(depth_ids[family.index()]));
        Self {
            what: stored_choice("export.what", Some(&settings.what), What::Master),
            stems: info.stems.clone(),
            stems_through_master: settings.stems_through_master,
            range: if info.loop_range.is_some() {
                RangeChoice::LoopRange
            } else {
                RangeChoice::WholeSong
            },
            tail: stored_choice("export.tail", Some(&settings.tail), TailMode::RingOut),
            lit,
            depth,
            sample_rate: settings.sample_rate.filter(|r| RATE_CHOICES.contains(r)),
            high_quality: settings.high_quality,
            real_time_first: true,
            dither: stored_choice("export.dither", Some(&settings.dither), DitherMode::Tpdf),
            normalise: stored_choice(
                "export.normalise",
                Some(&settings.normalise),
                NormaliseChoice::Off,
            ),
            target_lufs: sanitize_lufs(settings.target_lufs),
            folder: settings.folder.clone(),
            name: info.project_name.clone(),
            title: info.project_name.clone(),
            artist: settings.artist.clone(),
        }
    }

    pub(crate) fn to_settings(&self) -> ExportSettings {
        ExportSettings {
            what: self.what.id().to_string(),
            stems_through_master: self.stems_through_master,
            families: Family::ALL
                .iter()
                .filter(|f| self.lit[f.index()])
                .map(|f| f.id().to_string())
                .collect(),
            wav: self.depth[Family::Wav.index()].id().to_string(),
            flac: self.depth[Family::Flac.index()].id().to_string(),
            mp3: self.depth[Family::Mp3.index()].id().to_string(),
            ogg: self.depth[Family::Ogg.index()].id().to_string(),
            sample_rate: self.sample_rate,
            tail: self.tail.id().to_string(),
            high_quality: self.high_quality,
            dither: self.dither.id().to_string(),
            normalise: self.normalise.id().to_string(),
            target_lufs: self.target_lufs,
            folder: self.folder.clone(),
            artist: self.artist.clone(),
        }
    }

    /// The lit formats, in the pills' order.
    pub(crate) fn formats(&self) -> Vec<ExportFormat> {
        Family::ALL
            .iter()
            .filter(|f| self.lit[f.index()])
            .map(|f| self.depth[f.index()])
            .collect()
    }

    pub(crate) fn wants_master(&self) -> bool {
        self.what != What::Stems
    }

    pub(crate) fn wants_stems(&self) -> bool {
        self.what != What::Master
    }

    fn checked_stems(&self) -> impl Iterator<Item = &StemPick> {
        self.stems
            .iter()
            .filter(|s| self.wants_stems() && s.checked)
    }

    /// The tracks the render taps.
    pub(crate) fn stem_tracks(&self) -> Vec<StemTrack> {
        self.checked_stems()
            .map(|s| StemTrack {
                track_id: s.track_id,
                tap: crate::audio::TapPoint::PostFader,
                number: s.number,
                name: s.name.clone(),
            })
            .collect()
    }

    fn has_integer_format(&self) -> bool {
        self.formats().iter().any(|f| f.integer_bits().is_some())
    }

    /// The range actually rendered: Loop only while a loop range is set.
    pub(crate) fn effective_range(&self, info: &ExportContext) -> RangeChoice {
        match (self.range, info.loop_range) {
            (RangeChoice::LoopRange, Some(_)) => RangeChoice::LoopRange,
            _ => RangeChoice::WholeSong,
        }
    }

    pub(crate) fn range_beats(&self, info: &ExportContext) -> (f64, f64) {
        match (self.effective_range(info), info.loop_range) {
            (RangeChoice::LoopRange, Some((start, end))) => (start as f64, end as f64),
            _ => (0.0, info.song_beats as f64),
        }
    }

    pub(crate) fn rate(&self, info: &ExportContext) -> u32 {
        self.sample_rate.unwrap_or(info.project_rate)
    }

    pub(crate) fn out_dir(&self, info: &ExportContext) -> PathBuf {
        self.folder
            .clone()
            .unwrap_or_else(|| default_export_dir(info.project_dir.as_deref()))
    }

    pub(crate) fn request(&self, info: &ExportContext) -> ExportRequest {
        let ceiling_dbtp = Normalise::DEFAULT_CEILING_DBTP;
        ExportRequest {
            formats: self.formats(),
            sample_rate: self.rate(info),
            dither: self.dither,
            normalise: match self.normalise {
                NormaliseChoice::Off => Normalise::Off,
                NormaliseChoice::Peak => Normalise::Peak { ceiling_dbtp },
                NormaliseChoice::Loudness => Normalise::Loudness {
                    target_lufs: self.target_lufs,
                    ceiling_dbtp,
                },
            },
            tags: ExportTags {
                title: self.title.clone(),
                artist: self.artist.clone(),
            },
            out_dir: self.out_dir(info),
            name: self.name.clone(),
            master: self.wants_master(),
            stems: self
                .checked_stems()
                .map(|s| StemLabel {
                    number: s.number,
                    name: s.name.clone(),
                })
                .collect(),
        }
    }

    /// Why Check is disabled, if it is: only the render's own conditions, no format needed.
    pub(crate) fn check_blocked_reason(&self, info: &ExportContext) -> Option<String> {
        if let Some(reason) = info.blocked {
            return Some(reason.to_string());
        }
        let (start, end) = self.range_beats(info);
        (end <= start).then(|| "Nothing to export: the song is empty.".to_string())
    }

    /// Why Export is disabled, if it is.
    pub(crate) fn blocked_reason(&self, info: &ExportContext) -> Option<String> {
        if let Some(reason) = self.check_blocked_reason(info) {
            return Some(reason);
        }
        if !self.lit.iter().any(|l| *l) {
            return Some("Light at least one format.".to_string());
        }
        if self.wants_stems() && self.checked_stems().next().is_none() {
            return Some("Check at least one track for the stems.".to_string());
        }
        let rate = self.rate(info);
        self.formats()
            .iter()
            .find_map(|f| f.availability(rate).err())
    }

    /// "Bars 1-39 · 1:11 + tail · about 24 MB".
    pub(crate) fn info_line(&self, info: &ExportContext) -> String {
        let (start, end) = self.range_beats(info);
        let bar = info.bar_beats.max(0.01) as f64;
        let first = (start / bar).floor() as i64 + 1;
        let last = ((end / bar - 1e-6).ceil() as i64).max(first);
        let secs = (info.map.seconds_at(end.max(start)) - info.map.seconds_at(start)).max(0.0);
        let tail = if self.tail == TailMode::RingOut {
            " + tail"
        } else {
            ""
        };
        let passes = self.passes();
        let passes = if passes > 1 {
            format!(" · {passes} passes")
        } else {
            String::new()
        };
        format!(
            "Bars {first}-{last} · {}{tail}{passes} · about {}",
            clock(secs),
            megabytes(self.estimated_bytes(secs, info))
        )
    }

    /// How many times the song renders: once, plus one pass per stem when
    /// they go through Master (the master's own pass only if it is wanted).
    pub(crate) fn passes(&self) -> usize {
        if self.wants_stems() && self.stems_through_master {
            self.wants_master() as usize + self.checked_stems().count()
        } else {
            1
        }
    }

    /// All the lit files together, from typical rates and compression.
    fn estimated_bytes(&self, secs: f64, info: &ExportContext) -> f64 {
        let rate = self.rate(info) as f64;
        let files = self.wants_master() as usize + self.checked_stems().count();
        files.max(1) as f64
            * self
                .formats()
                .iter()
                .map(|f| {
                    let pcm = |bytes: f64| bytes * 2.0 * rate * secs;
                    match f {
                        ExportFormat::Wav16 => pcm(2.0),
                        ExportFormat::Wav24 => pcm(3.0),
                        ExportFormat::Wav32f => pcm(4.0),
                        ExportFormat::Flac16 => pcm(2.0) * 0.6,
                        ExportFormat::Flac24 => pcm(3.0) * 0.6,
                        ExportFormat::Mp3Cbr320 => 40_000.0 * secs,
                        ExportFormat::Mp3V0 => 30_000.0 * secs,
                        ExportFormat::Mp3V2 => 24_000.0 * secs,
                        ExportFormat::OggQ8 => 32_000.0 * secs,
                        ExportFormat::OggQ5 => 20_000.0 * secs,
                    }
                })
                .sum::<f64>()
    }

    /// The extensions the files will carry: ".wav .mp3".
    fn extensions(&self) -> String {
        self.request_formats_written()
            .iter()
            .map(|f| format!(".{}", f.extension()))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn request_formats_written(&self) -> Vec<ExportFormat> {
        let mut seen: Vec<ExportFormat> = Vec::new();
        for f in self.formats() {
            if !seen.iter().any(|s| s.extension() == f.extension()) {
                seen.push(f);
            }
        }
        seen
    }
}

/// `<project>/Exports`, or `~/Music/Slimphonic` for a project never saved.
pub(crate) fn default_export_dir(project_dir: Option<&std::path::Path>) -> PathBuf {
    if let Some(dir) = project_dir {
        return dir.join("Exports");
    }
    dirs::audio_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Music")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Slimphonic")
}

/// 71 seconds as "1:11".
fn clock(secs: f64) -> String {
    let whole = secs.round().max(0.0) as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}

fn megabytes(bytes: f64) -> String {
    let mb = bytes / 1.0e6;
    if mb < 10.0 {
        format!("{mb:.1} MB")
    } else {
        format!("{mb:.0} MB")
    }
}

/// 44100 as "44.1 kHz".
fn khz(rate: u32) -> String {
    if rate.is_multiple_of(1000) {
        format!("{} kHz", rate / 1000)
    } else {
        format!("{:.1} kHz", rate as f64 / 1000.0)
    }
}

/// The render running (stage one).
pub(crate) struct RenderRun {
    pub progress: Arc<RenderProgress>,
    pub request: ExportRequest,
    pub start_beats: f64,
    /// Plugins were switched to their offline mode (`prepare_render`).
    pub offline_plugins: bool,
    pub cancelling: bool,
    /// The real-time pass whose takes this render plays; undone when the render ends.
    pub pass: Option<crate::app_export::ExportPass>,
}

/// The real-time pass running (stage zero, `app_export.rs`).
pub(crate) struct PassRun {
    pub pass: crate::app_export::ExportPass,
    pub request: ExportRequest,
    pub start_beats: f64,
    pub end_beats: f64,
    /// How far the playhead is through the pass, 0..1.
    pub fraction: f32,
    pub cancelling: bool,
}

/// The output stage running (stage two).
pub(crate) struct ConvertRun {
    pub job: ExportJob,
    pub rendered: RenderedAudio,
    pub lost_blocks: u64,
    pub bad_audio_blocks: u64,
    pub request: ExportRequest,
    pub start_beats: f64,
    pub cancelling: bool,
}

/// How an export ended, for the footer.
pub(crate) struct DoneReport {
    pub result: Option<ExportResult>,
    pub error: Option<String>,
    pub lost_blocks: u64,
    /// Blocks a plugin wrote invalid audio in; the host silenced it.
    pub bad_audio_blocks: u64,
    pub folder: PathBuf,
    /// Where the render began on the timeline, and the rate its frames count in: what the
    /// report's positions are read against.
    pub start_beats: f64,
    pub render_rate: u32,
}

pub(crate) enum Stage {
    Setup,
    /// "Replace N files?" is up.
    Replace(usize),
    /// The real-time pass that records the external hardware, before the render.
    RealTime(PassRun),
    Rendering(RenderRun),
    Converting(ConvertRun),
    Done(DoneReport),
}

pub(crate) struct ExportDialog {
    pub choices: ExportChoices,
    pub stage: Stage,
    /// A line above the buttons after a cancel or a render that did not start.
    pub notice: Option<String>,
    /// What the last frame's layout measured (the tests read it).
    pub probe: Probe,
    /// The window's rect as last drawn.
    pub window_rect: Option<egui::Rect>,
    /// The window's height besides the panes (title and footer), as last drawn.
    around_panes: f32,
    /// A running check's temporary folder, removed when the check ends.
    pub check_scratch: Option<PathBuf>,
}

impl ExportDialog {
    pub(crate) fn new(settings: &ExportSettings, info: &ExportContext) -> Self {
        Self {
            choices: ExportChoices::from_settings(settings, info),
            stage: Stage::Setup,
            notice: None,
            probe: Probe::default(),
            window_rect: None,
            around_panes: 0.0,
            check_scratch: None,
        }
    }

    /// Removes a check's temporary folder (its render files are gone by now).
    pub(crate) fn clear_check_scratch(&mut self) {
        if let Some(dir) = self.check_scratch.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        matches!(
            self.stage,
            Stage::RealTime(_) | Stage::Rendering(_) | Stage::Converting(_)
        )
    }
}

/// What the footer asked for this frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Export,
    Check,
    Jump(Jump),
    CloseDialog,
    CancelRun,
    ChooseFolder,
}

/// Where the rows landed this frame, for the layout tests.
#[derive(Default)]
pub struct Probe {
    /// Rows whose content was wider than its column (a layout bug; the
    /// tests keep it empty).
    pub overflow: Vec<&'static str>,
    /// Per row: name, the label's left x, the right-most control's right x.
    pub rows: Vec<(&'static str, f32, f32)>,
    /// The folder path as drawn, and the width it took.
    pub path_shown: (String, f32),
}

/// The measured sizes the dialog is laid out from: every row's width is
/// worked out from real text, and the widest (the folder path excluded)
/// sets the window's.
struct Metrics {
    label_w: f32,
    /// The right column: what is left of the label column.
    right_w: f32,
    row_h: f32,
    combo_w: f32,
    /// The loudness target field.
    target_w: f32,
    ext_w: f32,
    content_w: f32,
    pane_w: f32,
}

/// The loudness target's range and step, in LUFS.
const LUFS_MIN: f64 = -23.0;
const LUFS_MAX: f64 = -10.0;
const LUFS_STEP: f64 = 0.5;
const LUFS_DEFAULT: f64 = -14.0;

/// A remembered target pulled onto the slider's range and step.
fn sanitize_lufs(target: f64) -> f64 {
    if !target.is_finite() {
        return LUFS_DEFAULT;
    }
    ((target / LUFS_STEP).round() * LUFS_STEP).clamp(LUFS_MIN, LUFS_MAX)
}

/// The loudness target as a typed (or dragged) number, kept on the range and step;
/// a right-click puts it back to -14.
fn lufs_field(ui: &mut egui::Ui, target: &mut f64, width: f32) -> egui::Response {
    let response = super::widgets::flat_field(ui, |ui| {
        ui.add_sized(
            [width, ui.spacing().interact_size.y],
            super::widgets::DragField::new(target)
                .range(LUFS_MIN..=LUFS_MAX)
                .speed(LUFS_STEP)
                .fixed_decimals(1)
                .suffix(" LUFS")
                .reset_to(LUFS_DEFAULT),
        )
    });
    if response.secondary_clicked() {
        *target = LUFS_DEFAULT;
    } else if response.changed() {
        *target = sanitize_lufs(*target);
    }
    response
}

fn lufs_text(target: f64) -> String {
    format!("{target:.1} LUFS")
}

const LABELS: [&str; 8] = [
    "What",
    "Range",
    "Tail",
    "Rate",
    "Dither",
    "Normalize",
    "Folder",
    "Target",
];

impl Metrics {
    fn new(ui: &egui::Ui, choices: &ExportChoices, info: &ExportContext) -> Self {
        let style = egui::TextStyle::Body;
        let text = |s: &str| text_width(ui, s, style.clone());
        let gap = ui.spacing().item_spacing.x;
        let check = ui.spacing().icon_width + ui.spacing().icon_spacing;
        let label_w = LABELS
            .iter()
            .map(|l| text(l))
            .chain(Family::ALL.iter().map(|f| text(f.label()) + check))
            .chain(["Name", "Title", "Artist"].iter().map(|l| text(l)))
            .chain(report::LABELS.iter().map(|l| text(l)))
            .fold(0.0_f32, f32::max)
            .ceil()
            + 8.0;
        let pills = |labels: &[&str]| -> f32 {
            labels.iter().map(|l| pill_width_for(ui, &[l])).sum::<f32>()
                + (labels.len() as f32 - 1.0) * gap
        };
        let arrow = ui.spacing().icon_width + ui.spacing().button_padding.x * 2.0;
        let combo_w = (text(&format!("Project ({})", khz(96_000))) + arrow).ceil();
        let target_w = 150.0;
        let ext_w = text(".wav .flac .mp3 .ogg").ceil();
        let value_w = text(&lufs_text(LUFS_MIN)).ceil();
        let longest_rate_note =
            format!("Rendered at {}, converted to {}.", khz(88_200), khz(44_100));
        let check_w = check + text("High-quality render (plugins in offline mode)");
        let right = [
            pills(&["Master", "Stems", "Master + stems"]),
            pills(&["Whole song", "Loop range"]),
            pills(&["Ring out", "Cut"]),
            pills(&["16", "24", "32 float"]),
            pills(&["320 CBR", "V0", "V2"]),
            pills(&["Off", "TPDF", "Shaped"]),
            pills(&["Off", "Peak", "Loudness"]),
            combo_w,
            target_w + gap + value_w,
            150.0 + gap + ext_w,
            text("Choose…") + 2.0 * ui.spacing().button_padding.x,
        ]
        .into_iter()
        .fold(0.0_f32, f32::max);
        let content_w = [
            label_w + gap + right,
            text(&longest_rate_note),
            check_w,
            // The Stems header row.
            ["Stems", "All", "·", "None", "·", "Routed to Master"]
                .iter()
                .map(|t| text(t) + gap)
                .sum::<f32>()
                + gap * 2.0
                + check
                + text("Through master chain"),
            text(
                &choices
                    .info_line(info)
                    .replace(|c: char| c.is_ascii_digit(), "0"),
            ),
        ]
        .into_iter()
        .fold(0.0_f32, f32::max)
        .ceil();
        Self {
            label_w,
            right_w: content_w - label_w - gap,
            row_h: ui.spacing().interact_size.y,
            combo_w,
            target_w,
            ext_w,
            content_w,
            pane_w: content_w,
        }
    }
}

/// One `label ... controls` row: the label left-aligned in a fixed column,
/// the controls right-aligned in the rest (added right to left, so the
/// first thing `add` adds sits at the right edge).
fn row(
    ui: &mut egui::Ui,
    m: &Metrics,
    probe: &mut Probe,
    name: &'static str,
    label: impl FnOnce(&mut egui::Ui),
    add: impl FnOnce(&mut egui::Ui),
) {
    let gap = ui.spacing().item_spacing.x;
    let (label_rect, right_rect) = form_row(ui, m.label_w, m.right_w, m.row_h, label, add);
    // The right column starts one gap after the label column.
    let right_left = label_rect.left() + m.label_w + gap;
    probe
        .rows
        .push((name, label_rect.left(), right_rect.right()));
    if right_rect.left() < right_left - 0.5 || label_rect.right() > right_left - gap + 0.5 {
        probe.overflow.push(name);
    }
}

/// A row of pills, each as wide as its own text; a pill whose `enabled`
/// entry is an error is greyed with that reason on hover. In a
/// right-to-left cell the last pill is added first, so the order reads
/// left to right. Returns the pill clicked.
fn pill_choices(
    ui: &mut egui::Ui,
    labels: &[&str],
    lit: &[bool],
    enabled: &[Result<(), String>],
) -> Option<usize> {
    let mut clicked = None;
    let reversed = ui.layout().main_dir() == egui::Direction::RightToLeft;
    let order: Vec<usize> = if reversed {
        (0..labels.len()).rev().collect()
    } else {
        (0..labels.len()).collect()
    };
    for i in order {
        let ok = enabled.get(i).is_none_or(|e| e.is_ok());
        let width = pill_width_for(ui, &[labels[i]]);
        let draw = |ui: &mut egui::Ui| {
            pill(
                ui,
                labels[i],
                Some(width),
                lit[i],
                crate::theme::palette().daw_accent,
                ok,
            )
        };
        let response = match enabled.get(i) {
            Some(Err(reason)) => widget_state_scope_why(ui, WidgetState::Inactive, reason, draw),
            _ => draw(ui),
        };
        if response.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// `text` shortened in the middle with "…" until it fits `max_w`.
fn elide_middle(ui: &egui::Ui, text: &str, max_w: f32) -> String {
    let width = |s: &str| text_width(ui, s, egui::TextStyle::Body);
    if width(text) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    for keep in (0..chars.len()).rev() {
        let head: String = chars[..keep.div_ceil(2)].iter().collect();
        let tail: String = chars[chars.len() - keep / 2..].iter().collect();
        let candidate = format!("{head}…{tail}");
        if width(&candidate) <= max_w {
            return candidate;
        }
    }
    "…".to_string()
}

/// One line of fixed height and the dialog's width, so a note that comes
/// and goes doesn't change the window's height.
fn note_line(ui: &mut egui::Ui, m: &Metrics, text: &str, hover: Option<&str>) {
    let h = ui.text_style_height(&egui::TextStyle::Body);
    fixed_cell(
        ui,
        egui::vec2(m.content_w, h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let label = ui.add(egui::Label::new(egui::RichText::new(text).weak()).truncate());
            if let Some(hover) = hover {
                label.on_hover_text(hover);
            }
        },
    );
}

/// A section's header: a thin separator above (not above the first), then
/// the plain bold title.
fn section_header(ui: &mut egui::Ui, title: &str, first: bool) {
    if !first {
        ui.separator();
    }
    ui.strong(title);
}

/// How many tracks send their audio only to Output Buses: every route target is one. They
/// render silent offline, so the file lacks them. A track with a cable to Master (or to any
/// other track) is in the file; a Group counts by its own route targets, as any track does,
/// so a Group of such tracks that reaches Master itself is in the file. Automation and Midi
/// tracks make no audio and are not counted.
pub(crate) fn tracks_feeding_hardware_only(
    tracks: &[crate::Track],
    view: &crate::app_state::RoutingView,
) -> usize {
    let is_output_bus = |target: &crate::RouteTarget| match target {
        crate::RouteTarget::Track(id) => {
            tracks.iter().any(|t| t.id == *id && t.sends_to_hardware())
        }
        crate::RouteTarget::Master => false,
    };
    tracks
        .iter()
        .filter(|t| t.kind.makes_audio() && !view.routes_of(t.id).is_empty())
        .filter(|t| {
            view.routes_of(t.id)
                .iter()
                .all(|e| is_output_bus(&e.target))
        })
        .count()
}

/// The dialog's line for `n` tracks that feed hardware only.
fn hardware_only_line(n: usize) -> String {
    match n {
        1 => "1 track feeds hardware and is not in the file".to_string(),
        n => format!("{n} tracks feed hardware and are not in the file"),
    }
}

fn single_lit(count: usize, lit: usize) -> Vec<bool> {
    (0..count).map(|i| i == lit).collect()
}

impl SlimphonicApp {
    /// The session facts the dialog is built from.
    pub(crate) fn export_context(&self) -> ExportContext {
        ExportContext {
            song_beats: self.song_length_beats(),
            loop_range: self.song_loop.range.map(|r| (r.start(), r.end())),
            map: self.project_map(),
            bar_beats: self.bar_beats(),
            project_rate: self.audio.as_ref().map_or(48_000, |a| a.sample_rate),
            project_name: self.project_name.clone(),
            // Read-only: the default folder is the unsaved song's, never `<song>/Exports`.
            project_dir: (self.save.read_only.is_none())
                .then(|| self.save.home.saved().map(std::path::Path::to_path_buf))
                .flatten(),
            blocked: self.export_blocked_reason(),
            stems: self.stem_picks(),
            live_hardware: !self.live_input_buses().is_empty(),
            hardware_only: tracks_feeding_hardware_only(&self.tracks, &self.routing_view()),
        }
    }

    /// Every track a stem can be made of (Automation tracks are not), with
    /// the default check: routed straight to Master and not muted, so the
    /// stems sum to the master minus its chain.
    fn stem_picks(&self) -> Vec<StemPick> {
        let view = self.routing_view();
        self.tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.kind != crate::TrackKind::Automation)
            .map(|(i, t)| {
                let muted = t.effective_muted();
                let to_master = view
                    .routes_of(t.id)
                    .iter()
                    .any(|e| e.target == crate::RouteTarget::Master);
                StemPick {
                    track_id: t.id,
                    number: i + 1,
                    name: t.name.clone(),
                    sums_others: match t.kind {
                        crate::TrackKind::Group => Some("Group"),
                        crate::TrackKind::Bus => Some("Bus"),
                        _ => None,
                    },
                    muted,
                    routed_to_master: to_master,
                    checked: to_master && !muted,
                }
            })
            .collect()
    }

    /// File > Export… and Ctrl+Shift+E.
    pub(crate) fn open_export_dialog(&mut self) {
        if self.export_dialog.is_some() {
            return;
        }
        if let Some(reason) = self.export_blocked_reason() {
            self.status.warn(reason.to_string());
            return;
        }
        let info = self.export_context();
        let settings = crate::settings::load_export_settings();
        self.export_dialog = Some(ExportDialog::new(&settings, &info));
    }

    /// Ctrl+Shift+E, unless a text field has the keyboard.
    pub(crate) fn handle_export_shortcut(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        if crate::actions::pressed(ctx, crate::actions::Action::Export) {
            self.open_export_dialog();
        }
    }

    /// Once a frame, from the main window's update: advances a running
    /// export, then draws the dialog if one is open.
    pub(crate) fn draw_export_dialog(&mut self, ctx: &egui::Context) {
        self.poll_export();
        let Some(mut dlg) = self.export_dialog.take() else {
            return;
        };
        let info = self.export_context();

        // The replace prompt takes Escape for itself.
        let mut action = None;
        if let Stage::Replace(count) = dlg.stage {
            let noun = if count == 1 { "file" } else { "files" };
            let message = format!(
                "{count} {noun} in {} already {}. Replace {}?",
                dlg.choices.out_dir(&info).display(),
                if count == 1 { "exists" } else { "exist" },
                if count == 1 { "it" } else { "them" },
            );
            match confirm_modal(
                ctx,
                &format!("Replace {count} {noun}?"),
                &message,
                &["Replace", "Cancel"],
                1,
            ) {
                Some(0) => action = Some(Action::Export),
                Some(_) => dlg.stage = Stage::Setup,
                None => {}
            }
            if action == Some(Action::Export) {
                dlg.stage = Stage::Setup;
                self.begin_export_from(&mut dlg, &info);
                action = None;
            }
        } else if matches!(dlg.stage, Stage::Setup | Stage::Done(_))
            && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            action = Some(Action::CloseDialog);
        }

        let frame_action = self.draw_export_window(ctx, &mut dlg, &info);
        action = action.or(frame_action);
        let mut keep = true;
        match action {
            Some(Action::Export) => {
                if let Some(reason) = dlg.choices.blocked_reason(&info) {
                    dlg.notice = Some(reason);
                } else {
                    dlg.notice = None;
                    let existing =
                        crate::export_pipeline::existing_files(&dlg.choices.request(&info));
                    if existing.is_empty() {
                        self.begin_export_from(&mut dlg, &info);
                    } else {
                        dlg.stage = Stage::Replace(existing.len());
                    }
                }
            }
            Some(Action::Check) => {
                if let Some(reason) = dlg.choices.check_blocked_reason(&info) {
                    dlg.notice = Some(reason);
                } else {
                    dlg.notice = None;
                    self.begin_check_from(&mut dlg, &info);
                }
            }
            Some(Action::Jump(jump)) => {
                if let Stage::Done(report) = &dlg.stage {
                    self.jump_to_export_frame(report, &info, jump.spot, jump.frame);
                }
            }
            Some(Action::CloseDialog) => keep = false,
            Some(Action::CancelRun) => self.cancel_export_run(&mut dlg),
            Some(Action::ChooseFolder) => {
                let start = dlg.choices.out_dir(&info);
                self.save.after_save_as = None;
                self.folder_picker = Some(super::FolderPicker::choosing_export_folder(&start));
            }
            None => {}
        }
        if dlg.is_running() || matches!(dlg.stage, Stage::Replace(_)) {
            crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Live);
        }
        if keep {
            self.export_dialog = Some(dlg);
        }
    }

    fn draw_export_window(
        &mut self,
        ctx: &egui::Context,
        dlg: &mut ExportDialog,
        info: &ExportContext,
    ) -> Option<Action> {
        let mut action = None;
        let mut choose_folder = false;
        let editable = matches!(dlg.stage, Stage::Setup);
        let ExportDialog {
            choices,
            stage,
            notice,
            probe,
            window_rect,
            around_panes,
            ..
        } = dlg;
        *probe = Probe::default();
        // The panes scroll in what the screen leaves, so the buttons stay in reach. A few rows
        // stay under a long error report, whose height would else grow frame by frame.
        let room = (ctx.content_rect().height() - *around_panes).max(80.0);
        let mut panes_h = 0.0;
        let shown = crate::ui::widgets::modal_window(ctx, egui::Id::new("export_dialog"), "Export")
            .show(ctx, |ui| {
                let m = Metrics::new(ui, choices, info);
                ui.set_width(m.pane_w);
                // The bar takes its own width while it shows, not the pills' right edge.
                let scroll_style = &mut ui.spacing_mut().scroll;
                scroll_style.floating_allocated_width = scroll_style.bar_width;
                // The minimum too: else it takes only what last frame's window left it.
                let scroll = egui::ScrollArea::vertical()
                    .max_height(room)
                    .min_scrolled_height(room)
                    .auto_shrink([false, true]);
                let panes = scroll.show(ui, |ui| {
                    widget_state_scope(ui, WidgetState::active_if(editable), |ui| {
                        choose_folder = draw_panes(ui, &m, choices, info, probe);
                    });
                });
                panes_h = panes.inner_rect.height();
                ui.add_space(4.0);
                action = draw_footer(ui, &m, choices, info, stage, notice);
            });
        if let Some(shown) = shown {
            *window_rect = Some(shown.response.rect);
            let around = shown.response.rect.height() - panes_h;
            if (around - *around_panes).abs() > 0.5 {
                *around_panes = around;
                ctx.request_repaint();
            }
        }
        if choose_folder {
            action = Some(Action::ChooseFolder);
        }
        action
    }
}

/// A row's plain label.
fn name_label(text: &str) -> impl FnOnce(&mut egui::Ui) + '_ {
    move |ui| {
        ui.label(text);
    }
}

/// The four sections; true when Choose… was clicked.
fn draw_panes(
    ui: &mut egui::Ui,
    m: &Metrics,
    c: &mut ExportChoices,
    info: &ExportContext,
    probe: &mut Probe,
) -> bool {
    let mut choose_folder = false;
    let rate = c.rate(info);

    section_header(ui, "Render", true);
    row(ui, m, probe, "what", name_label("What"), |ui| {
        let lit = single_lit(3, c.what as usize);
        match pill_choices(ui, &["Master", "Stems", "Master + stems"], &lit, &[]) {
            Some(0) => c.what = What::Master,
            Some(1) => c.what = What::Stems,
            Some(_) => c.what = What::MasterAndStems,
            None => {}
        }
    });
    if info.loop_range.is_some() {
        row(ui, m, probe, "range", name_label("Range"), |ui| {
            let lit = single_lit(2, c.effective_range(info) as usize);
            match pill_choices(ui, &["Whole song", "Loop range"], &lit, &[]) {
                Some(0) => c.range = RangeChoice::WholeSong,
                Some(_) => c.range = RangeChoice::LoopRange,
                None => {}
            }
        });
    }
    row(ui, m, probe, "tail", name_label("Tail"), |ui| {
        let lit = [c.tail == TailMode::RingOut, c.tail == TailMode::Cut];
        match pill_choices(ui, &["Ring out", "Cut"], &lit, &[]) {
            Some(0) => c.tail = TailMode::RingOut,
            Some(_) => c.tail = TailMode::Cut,
            None => {}
        }
    });
    ui.weak(c.info_line(info));
    if c.wants_stems() {
        draw_stem_checklist(ui, m, c, &mut probe.overflow);
    }

    section_header(ui, "Format", false);
    for family in Family::ALL {
        let i = family.index();
        let options = family.options();
        let current = options
            .iter()
            .position(|(_, f)| *f == c.depth[i])
            .unwrap_or(0);
        let labels: Vec<&str> = options.iter().map(|(l, _)| *l).collect();
        let unavailable: Vec<Result<(), String>> =
            options.iter().map(|(_, f)| f.availability(rate)).collect();
        let family_ok = c.depth[i].availability(rate);
        let on = c.lit[i];
        let lit = &mut c.lit[i];
        let depth = &mut c.depth[i];
        row(
            ui,
            m,
            probe,
            family.id(),
            |ui| {
                // A lit family can always be switched off, whatever the rate.
                match (on, &family_ok) {
                    (false, Err(reason)) => {
                        widget_state_scope_why(ui, WidgetState::Inactive, reason, |ui| {
                            checkbox_ui(ui, lit, family.label());
                        });
                    }
                    _ => {
                        checkbox_ui(ui, lit, family.label());
                    }
                }
            },
            |ui| {
                widget_state_scope(ui, WidgetState::active_if(on), |ui| {
                    if let Some(k) = pill_choices(
                        ui,
                        &labels,
                        &single_lit(options.len(), current),
                        &unavailable,
                    ) {
                        *depth = options[k].1;
                    }
                });
            },
        );
    }
    row(ui, m, probe, "rate", name_label("Rate"), |ui| {
        let selected = match c.sample_rate {
            None => format!("Project ({})", khz(info.project_rate)),
            Some(r) => khz(r),
        };
        crate::ui::widgets::dropdown(
            ui,
            "export_rate",
            crate::ui::widgets::DropdownOpts::new(selected).width(m.combo_w),
            |ui| {
                ui.selectable_value(
                    &mut c.sample_rate,
                    None,
                    format!("Project ({})", khz(info.project_rate)),
                );
                for r in RATE_CHOICES {
                    ui.selectable_value(&mut c.sample_rate, Some(r), khz(r));
                }
            },
        );
    });
    let mut notes = Vec::new();
    if rate != info.project_rate {
        notes.push(texts::fill(
            "export.rendered_at",
            &[
                ("rendered", &khz(info.project_rate)),
                ("converted", &khz(rate)),
            ],
        ));
    }
    if c.lit[Family::Mp3.index()] && rate > MP3_MAX_RATE {
        notes.push(texts::fill(
            "export.mp3_rate",
            &[("rate", &khz(MP3_MAX_RATE))],
        ));
    }
    let notes = notes.join(" ");
    note_line(
        ui,
        m,
        &notes,
        Some(&notes).filter(|n| !n.is_empty()).map(|n| n.as_str()),
    );

    section_header(ui, "Quality", false);
    checkbox_ui(
        ui,
        &mut c.high_quality,
        "High-quality render (plugins in offline mode)",
    )
    .on_hover_text(texts::text("export.high_quality"));
    if info.live_hardware {
        checkbox_ui(
            ui,
            &mut c.real_time_first,
            "External hardware: record in real time first",
        )
        .on_hover_text(texts::text("export.real_time_first"));
        if !c.real_time_first {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "External hardware is not in the file",
            );
        }
    }
    if info.hardware_only > 0 {
        note_line(ui, m, &hardware_only_line(info.hardware_only), None);
    }
    let integer = c.has_integer_format();
    row(ui, m, probe, "dither", name_label("Dither"), |ui| {
        widget_state_scope(ui, WidgetState::active_if(integer), |ui| {
            let lit = single_lit(
                3,
                match c.dither {
                    DitherMode::Off => 0,
                    DitherMode::Tpdf => 1,
                    DitherMode::TpdfNoiseShaped => 2,
                },
            );
            match pill_choices(ui, &["Off", "TPDF", "Shaped"], &lit, &[]) {
                Some(0) => c.dither = DitherMode::Off,
                Some(1) => c.dither = DitherMode::Tpdf,
                Some(_) => c.dither = DitherMode::TpdfNoiseShaped,
                None => {}
            }
        });
    });
    row(ui, m, probe, "normalize", name_label("Normalize"), |ui| {
        let lit = single_lit(3, c.normalise as usize);
        match pill_choices(ui, &["Off", "Peak", "Loudness"], &lit, &[]) {
            Some(0) => c.normalise = NormaliseChoice::Off,
            Some(1) => c.normalise = NormaliseChoice::Peak,
            Some(_) => c.normalise = NormaliseChoice::Loudness,
            None => {}
        }
    });
    row(ui, m, probe, "target", name_label("Target"), |ui| {
        let ceiling = format!("≤ {} dBTP", Normalise::DEFAULT_CEILING_DBTP);
        match c.normalise {
            NormaliseChoice::Peak => {
                ui.weak(format!("Peak {ceiling}"));
            }
            choice => {
                let on = choice == NormaliseChoice::Loudness;
                widget_state_scope(ui, WidgetState::active_if(on), |ui| {
                    lufs_field(ui, &mut c.target_lufs, m.target_w)
                        .on_hover_text(texts::fill("export.target_lufs", &[("ceiling", &ceiling)]));
                });
            }
        }
    });

    section_header(ui, "Output", false);
    row(ui, m, probe, "folder", name_label("Folder"), |ui| {
        if super::widgets::pill_button(ui, "Choose…").clicked() {
            choose_folder = true;
        }
    });
    let path = c.out_dir(info).display().to_string();
    let shown = elide_middle(ui, &path, m.content_w);
    let drawn = ui.label(&shown).on_hover_text(path);
    probe.path_shown = (shown, drawn.rect.width());
    row(ui, m, probe, "name", name_label("Name"), |ui| {
        fixed_cell(
            ui,
            egui::vec2(m.ext_w, m.row_h),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| ui.weak(c.extensions()),
        );
        let w = m.right_w - m.ext_w - ui.spacing().item_spacing.x;
        crate::ui::widgets::flat_field(ui, |ui| {
            ui.add(egui::TextEdit::singleline(&mut c.name).desired_width(w))
        });
    });
    row(ui, m, probe, "title", name_label("Title"), |ui| {
        crate::ui::widgets::flat_field(ui, |ui| {
            ui.add(egui::TextEdit::singleline(&mut c.title).desired_width(m.right_w))
        });
    });
    row(ui, m, probe, "artist", name_label("Artist"), |ui| {
        crate::ui::widgets::flat_field(ui, |ui| {
            ui.add(egui::TextEdit::singleline(&mut c.artist).desired_width(m.right_w))
        });
    });
    choose_folder
}

/// The checklist of tracks to make stems of, in columns, with the All /
/// None / Routed to Master links. Long lists scroll.
fn draw_stem_checklist(
    ui: &mut egui::Ui,
    m: &Metrics,
    c: &mut ExportChoices,
    overflow: &mut Vec<&'static str>,
) {
    let gap = ui.spacing().item_spacing.x;
    let box_w = ui.spacing().icon_width + ui.spacing().icon_spacing;
    let widest = c
        .stems
        .iter()
        .map(|s| text_width(ui, &s.label(), egui::TextStyle::Body))
        .fold(0.0_f32, f32::max);
    let natural = widest + box_w + gap;
    let columns = (((m.content_w - 16.0) / natural).floor() as usize).clamp(1, 4);
    let column_w = natural.max(m.content_w / columns as f32 - gap * 2.0);
    ui.horizontal(|ui| {
        ui.label("Stems");
        if ui.link("All").clicked() {
            c.stems.iter_mut().for_each(|s| s.checked = true);
        }
        ui.weak("·");
        if ui.link("None").clicked() {
            c.stems.iter_mut().for_each(|s| s.checked = false);
        }
        ui.weak("·");
        if ui.link("Routed to Master").clicked() {
            // The context's defaults.
            for pick in &mut c.stems {
                pick.checked = pick.routed_to_master && !pick.muted;
            }
        }
        ui.add_space(gap * 2.0);
        checkbox_ui(ui, &mut c.stems_through_master, "Through master chain")
            .on_hover_text(texts::text("export.stems"));
    });
    if c.stems.is_empty() {
        ui.weak("There are no tracks to make stems of.");
    }
    egui::ScrollArea::vertical()
        .max_height(ui.spacing().interact_size.y * 3.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for row in c.stems.chunks_mut(columns) {
                let limit = ui.cursor().left() + m.content_w - 16.0 + 0.5;
                let rect = ui
                    .horizontal(|ui| {
                        for pick in row {
                            let label = pick.label();
                            ui.allocate_ui(egui::vec2(column_w, 0.0), |ui| {
                                checkbox_ui(ui, &mut pick.checked, &label)
                            });
                        }
                    })
                    .response
                    .rect;
                if rect.right() > limit {
                    overflow.push("stems");
                }
            }
        });
}

/// The footer for the current stage; its button's action.
fn draw_footer(
    ui: &mut egui::Ui,
    m: &Metrics,
    c: &ExportChoices,
    info: &ExportContext,
    stage: &Stage,
    notice: &Option<String>,
) -> Option<Action> {
    let mut action = None;
    let buttons = |ui: &mut egui::Ui, add: &mut dyn FnMut(&mut egui::Ui)| {
        ui.allocate_ui_with_layout(
            egui::vec2(m.pane_w, ui.spacing().interact_size.y),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| add(ui),
        );
    };
    match stage {
        Stage::Setup | Stage::Replace(_) => {
            let reason = c.blocked_reason(info);
            if let Some(text) = notice.as_ref().or(reason.as_ref()) {
                ui.colored_label(ui.visuals().warn_fg_color, text);
            }
            let ready = matches!(stage, Stage::Setup) && reason.is_none();
            buttons(ui, &mut |ui| {
                if super::widgets::pill_button_enabled(ui, "Export", ready).clicked() {
                    action = Some(Action::Export);
                }
                let checkable =
                    matches!(stage, Stage::Setup) && c.check_blocked_reason(info).is_none();
                if super::widgets::pill_button_enabled(ui, "Check", checkable)
                    .on_hover_text(texts::text("export.check"))
                    .on_disabled_hover_text(texts::text("export.check"))
                    .clicked()
                {
                    action = Some(Action::Check);
                }
                if super::widgets::pill_button(ui, "Cancel").clicked() {
                    action = Some(Action::CloseDialog);
                }
            });
        }
        Stage::RealTime(run) => {
            progress_row(
                ui,
                m,
                "Recording the external hardware in real time…",
                run.fraction,
                None,
                None,
            );
            buttons(ui, &mut |ui| {
                if super::widgets::pill_button_enabled(ui, "Cancel", !run.cancelling).clicked() {
                    action = Some(Action::CancelRun);
                }
            });
        }
        Stage::Rendering(run) => {
            let progress = &run.progress;
            let phase = match progress.phase() {
                RenderPhase::RingingOut => "Letting the tail ring out…".to_string(),
                _ => rendering_text(&run.request),
            };
            let phase = if progress.passes() > 1 {
                format!("{phase} Pass {} of {}.", progress.pass(), progress.passes())
            } else {
                phase
            };
            progress_row(
                ui,
                m,
                &phase,
                progress.fraction(),
                Some(progress.speed()),
                progress.paced_by(),
            );
            if let Some(text) = notice {
                ui.colored_label(ui.visuals().warn_fg_color, text);
            }
            buttons(ui, &mut |ui| {
                if super::widgets::pill_button_enabled(ui, "Cancel", !run.cancelling).clicked() {
                    action = Some(Action::CancelRun);
                }
            });
        }
        Stage::Converting(run) => {
            let progress = run.job.progress();
            let phase = match progress.phase {
                ExportPhase::Measuring => "Measuring levels…".to_string(),
                ExportPhase::Writing(f) => format!("Writing {}…", f.label()),
                ExportPhase::Finishing => "Finishing…".to_string(),
            };
            progress_row(ui, m, &phase, progress.fraction, None, None);
            buttons(ui, &mut |ui| {
                if super::widgets::pill_button_enabled(ui, "Cancel", !run.cancelling).clicked() {
                    action = Some(Action::CancelRun);
                }
            });
        }
        Stage::Done(report) => {
            if let Some(jump) = draw_report(ui, m, report) {
                action = Some(Action::Jump(jump));
            }
            buttons(ui, &mut |ui| {
                if super::widgets::pill_button(ui, "Close").clicked() {
                    action = Some(Action::CloseDialog);
                }
            });
        }
    }
    action
}

/// "Rendering…", "Rendering master + 5 stems…".
fn rendering_text(request: &ExportRequest) -> String {
    let stems = request.stems.len();
    let noun = if stems == 1 { "stem" } else { "stems" };
    match (request.master, stems) {
        (_, 0) => "Rendering…".to_string(),
        (true, n) => format!("Rendering master + {n} {noun}…"),
        (false, n) => format!("Rendering {n} {noun}…"),
    }
}

fn progress_row(
    ui: &mut egui::Ui,
    m: &Metrics,
    phase: &str,
    fraction: f32,
    speed: Option<f64>,
    paced_by: Option<&str>,
) {
    ui.label(phase);
    ui.horizontal(|ui| {
        let percent = (fraction * 100.0).round() as u32;
        ui.add(
            egui::ProgressBar::new(fraction)
                .desired_width(m.pane_w * 0.6)
                .text(format!("{percent} %")),
        );
        if let Some(speed) = speed {
            ui.label(format!("{speed:.0}x realtime"));
        }
    });
    if let Some(plugin) = paced_by {
        ui.weak(format!(
            "rendering at 1x: {plugin} can only run in real time"
        ));
    }
}

fn draw_report(ui: &mut egui::Ui, m: &Metrics, report: &DoneReport) -> Option<Jump> {
    let warn = ui.visuals().warn_fg_color;
    if let Some(error) = &report.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    let result = report.result.as_ref()?;
    if let Some(error) = &result.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    let written: Vec<_> = result.files.iter().filter(|f| f.result.is_ok()).collect();
    let longest = written
        .iter()
        .filter_map(|f| f.result.as_ref().ok())
        .map(|w| w.frames as f64 / w.sample_rate.max(1) as f64)
        .fold(0.0_f64, f64::max);
    if !written.is_empty() {
        let noun = if written.len() == 1 { "file" } else { "files" };
        ui.label(format!(
            "{} {noun} in {}   {}",
            written.len(),
            report.folder.display(),
            long_clock(longest)
        ));
    }
    for file in &result.files {
        if let Err(why) = &file.result {
            ui.colored_label(
                ui.visuals().error_fg_color,
                match &file.stem {
                    Some(stem) => format!("{} {}: {why}", stem.name, file.format.label()),
                    None => format!("{}: {why}", file.format.label()),
                },
            );
        }
    }
    let jump = ReportView::of(result).and_then(|view| draw_measurement(ui, m, &view));
    if let Some(note) = &result.normalise_note {
        ui.label(note);
    }
    for line in &result.warnings {
        ui.colored_label(warn, line);
    }
    if report.lost_blocks > 0 {
        ui.colored_label(
            warn,
            format!(
                "{} blocks were lost while rendering (a plugin was busy): render again.",
                report.lost_blocks
            ),
        );
    }
    if report.bad_audio_blocks > 0 {
        ui.colored_label(
            warn,
            format!(
                "A plugin produced invalid audio while rendering ({} blocks); it was silenced.",
                report.bad_audio_blocks
            ),
        );
    }
    jump
}

/// 74.6 seconds as "1:14.6".
fn long_clock(secs: f64) -> String {
    let tenths = (secs * 10.0).round().max(0.0) as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_backend::fake::FakeBackend;

    pub(super) fn info() -> ExportContext {
        ExportContext {
            song_beats: 4.0 * 38.0,
            loop_range: None,
            map: crate::tempo_map::TempoMap::flat(120.0),
            bar_beats: 4.0,
            project_rate: 48_000,
            project_name: "My Song".to_string(),
            project_dir: Some(PathBuf::from("/tmp/My Song")),
            blocked: None,
            stems: Vec::new(),
            live_hardware: false,
            hardware_only: 0,
        }
    }

    fn defaults() -> ExportChoices {
        ExportChoices::from_settings(&ExportSettings::default(), &info())
    }

    /// The text the frame painted, tooltips included.
    pub(super) fn painted_text(out: &egui::FullOutput) -> String {
        let mut text = String::new();
        for clipped in &out.shapes {
            crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    text.push_str(t.galley.text());
                    text.push('\n');
                }
            });
        }
        text
    }

    #[test]
    fn an_inactive_export_format_still_says_why() {
        let ctx = crate::fonts::context();
        let reason = "Not at this sample rate";
        let enabled = [Err(reason.to_string()), Ok(())];
        let draw = |ctx: &egui::Context, time: f64, pointer: Option<egui::Pos2>| {
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 200.0),
                )),
                events: pointer.map(egui::Event::PointerMoved).into_iter().collect(),
                ..Default::default()
            };
            crate::headless_frame::run_frame(ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    ui.horizontal(|ui| {
                        pill_choices(ui, &["One", "Two"], &[false, false], &enabled);
                    });
                });
            })
        };
        let first = painted_text(&draw(&ctx, 0.0, None));
        assert!(!first.contains(reason));
        // The first pill sits at the panel's top-left corner.
        let over = Some(egui::pos2(14.0, 14.0));
        let mut shown = String::new();
        for i in 1..6 {
            // A pointer event every frame would count as movement: the hover delay needs stillness.
            shown = painted_text(&draw(&ctx, f64::from(i), over.filter(|_| i == 1)));
        }
        assert!(shown.contains(reason), "{shown}");
    }

    #[test]
    fn the_defaults_are_wav_24_tpdf_no_normalising_ring_out_in_the_exports_folder() {
        let c = defaults();
        assert_eq!(c.formats(), vec![ExportFormat::Wav24]);
        assert_eq!(c.dither, DitherMode::Tpdf);
        assert_eq!(c.normalise, NormaliseChoice::Off);
        assert_eq!(c.tail, TailMode::RingOut);
        assert_eq!(c.rate(&info()), 48_000);
        assert!(c.high_quality);
        assert_eq!(c.out_dir(&info()), PathBuf::from("/tmp/My Song/Exports"));
        assert_eq!(c.name, "My Song");
        assert_eq!(c.title, "My Song");
    }

    #[test]
    fn an_unsaved_project_exports_into_the_music_folder() {
        let dir = default_export_dir(None);
        assert!(dir.ends_with("Slimphonic"), "{dir:?}");
    }

    #[test]
    fn the_info_line_measures_the_range_on_the_tempo_map() {
        let mut ramped = info();
        ramped.map = crate::tempo_map::test_ramp_map();
        ramped.song_beats = 16.0;
        let c = ExportChoices::from_settings(&ExportSettings::default(), &ramped);
        let (start, end) = c.range_beats(&ramped);
        let secs = ramped.map.seconds_at(end) - ramped.map.seconds_at(start);
        assert!(
            (secs - 16.0 * 60.0 / 120.0).abs() > 1.0,
            "a ramp is not the flat length"
        );
        let line = c.info_line(&ramped);
        assert!(line.contains(&clock(secs)), "{line}: {}", clock(secs));
    }

    #[test]
    fn a_set_loop_range_is_the_default_range() {
        let mut with_loop = info();
        with_loop.loop_range = Some((8.0, 24.0));
        let c = ExportChoices::from_settings(&ExportSettings::default(), &with_loop);
        assert_eq!(c.range, RangeChoice::LoopRange);
        assert_eq!(c.range_beats(&with_loop), (8.0, 24.0));
        assert_eq!(defaults().range, RangeChoice::WholeSong);
        assert_eq!(defaults().range_beats(&info()), (0.0, 152.0));
    }

    #[test]
    fn the_info_line_names_the_bars_the_length_and_the_size() {
        let line = defaults().info_line(&info());
        assert!(
            line.starts_with("Bars 1-38 · 1:16 + tail · about "),
            "{line}"
        );
        let mut cut = defaults();
        cut.tail = TailMode::Cut;
        assert!(!cut.info_line(&info()).contains("tail"));
    }

    #[test]
    fn settings_round_trip_all_but_the_range_the_name_and_the_title() {
        crate::settings::with_temp_config_home(|| {
            let mut c = defaults();
            c.lit = [false, true, true, false];
            c.depth[Family::Flac.index()] = ExportFormat::Flac16;
            c.depth[Family::Mp3.index()] = ExportFormat::Mp3V0;
            c.sample_rate = Some(44_100);
            c.tail = TailMode::Cut;
            c.high_quality = false;
            c.dither = DitherMode::TpdfNoiseShaped;
            c.normalise = NormaliseChoice::Loudness;
            c.target_lufs = -16.0;
            c.folder = Some(PathBuf::from("/tmp/elsewhere"));
            c.artist = "Bram".to_string();
            c.range = RangeChoice::LoopRange;
            c.name = "Another".to_string();
            c.title = "Other title".to_string();
            crate::settings::save_export_settings(&c.to_settings()).unwrap();

            let mut other = info();
            other.project_name = "Fresh".to_string();
            let loaded =
                ExportChoices::from_settings(&crate::settings::load_export_settings(), &other);
            assert_eq!(loaded.lit, c.lit);
            assert_eq!(loaded.depth, c.depth);
            assert_eq!(loaded.sample_rate, Some(44_100));
            assert_eq!(loaded.tail, TailMode::Cut);
            assert!(!loaded.high_quality);
            assert_eq!(loaded.dither, DitherMode::TpdfNoiseShaped);
            assert_eq!(loaded.normalise, NormaliseChoice::Loudness);
            assert_eq!(loaded.target_lufs, -16.0);
            assert_eq!(loaded.folder, Some(PathBuf::from("/tmp/elsewhere")));
            assert_eq!(loaded.artist, "Bram");
            assert_eq!(loaded.range, RangeChoice::WholeSong);
            assert_eq!(loaded.name, "Fresh");
            assert_eq!(loaded.title, "Fresh");
        });
    }

    #[test]
    fn stems_go_through_the_master_chain_only_when_asked_and_it_is_remembered() {
        let mut c = defaults();
        assert!(!c.stems_through_master, "off by default");
        c.stems = vec![
            StemPick {
                track_id: 1,
                number: 1,
                name: "A".to_string(),
                sums_others: None,
                routed_to_master: true,
                muted: false,
                checked: true,
            },
            StemPick {
                track_id: 2,
                number: 2,
                name: "B".to_string(),
                sums_others: None,
                routed_to_master: true,
                muted: false,
                checked: true,
            },
        ];
        c.what = What::MasterAndStems;
        assert_eq!(c.passes(), 1);
        assert!(!c.info_line(&info()).contains("passes"));
        c.stems_through_master = true;
        assert_eq!(c.passes(), 3);
        assert!(c.info_line(&info()).contains("3 passes"));
        c.what = What::Master;
        assert_eq!(c.passes(), 1, "no stems, no extra passes");
        let back = ExportChoices::from_settings(&c.to_settings(), &info());
        assert!(back.stems_through_master);
    }

    #[test]
    fn an_unknown_remembered_id_falls_back_to_the_default() {
        let settings = ExportSettings {
            families: vec!["aiff".to_string()],
            wav: "bogus".to_string(),
            dither: "weird".to_string(),
            ..Default::default()
        };
        let c = ExportChoices::from_settings(&settings, &info());
        assert_eq!(c.formats(), vec![ExportFormat::Wav24]);
        assert_eq!(c.dither, DitherMode::Tpdf);
    }

    #[test]
    fn export_is_disabled_with_a_reason_when_nothing_is_lit_or_the_song_is_empty() {
        let mut c = defaults();
        assert_eq!(c.blocked_reason(&info()), None);
        c.lit = [false; 4];
        assert!(c.blocked_reason(&info()).unwrap().contains("format"));
        let mut empty = info();
        empty.song_beats = 0.0;
        assert!(defaults().blocked_reason(&empty).unwrap().contains("empty"));
        let mut recording = info();
        recording.blocked = Some("Stop recording before exporting.");
        assert_eq!(
            defaults().blocked_reason(&recording).as_deref(),
            Some("Stop recording before exporting.")
        );
    }

    #[test]
    fn toggling_a_format_adds_its_request_file_and_its_extension() {
        let mut c = defaults();
        c.lit[Family::Flac.index()] = true;
        assert_eq!(c.extensions(), ".wav .flac");
        let request = c.request(&info());
        assert_eq!(request.target_paths().len(), 2);
        assert!(request.target_paths()[1].ends_with("My Song.flac"));
    }

    pub(super) fn run_frame(
        ctx: &egui::Context,
        app: &mut SlimphonicApp,
        size: egui::Vec2,
        events: Vec<egui::Event>,
    ) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.draw_export_dialog(ctx)
        });
    }

    fn test_app() -> SlimphonicApp {
        let (backend, _driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        SlimphonicApp::new(crate::fonts::context(), Some(engine), None)
    }

    /// A one-bar song: 2 s at 120 bpm.
    pub(super) fn short_song_app() -> SlimphonicApp {
        let mut app = test_app();
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let clip = app.add_midi_clip_at(idx, 0.0);
        app.midi_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap()
            .discard_if_closed_empty = false;
        assert!(app.song_length_beats() > 0.0);
        app
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn every_row_fits_and_the_window_stays_on_the_narrowest_screen() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            app.song_loop.range = crate::loop_range::LoopRange::new(0.0, 2.0);
            // A full stem checklist makes the dialog taller than the screen.
            for _ in 0..12 {
                app.add_track(crate::InstrumentKind::Bus);
            }
            app.open_export_dialog();
            // Everything lit, the longest notes showing.
            {
                let dlg = app.export_dialog.as_mut().unwrap();
                dlg.choices.what = What::MasterAndStems;
                dlg.choices.lit = [true; 4];
                dlg.choices.sample_rate = Some(44_100);
                dlg.choices.normalise = NormaliseChoice::Loudness;
            }
            // The smallest window the app is laid out for: the panes scroll, the buttons stay.
            let screen = egui::vec2(1024.0, 600.0);
            for _ in 0..4 {
                run_frame(&ctx, &mut app, screen, vec![]);
            }
            let dlg = app.export_dialog.as_ref().unwrap();
            assert!(
                dlg.probe.overflow.is_empty(),
                "rows too wide: {:?}",
                dlg.probe.overflow
            );
            let rect = dlg.window_rect.unwrap();
            assert!(rect.min.x >= 0.0 && rect.max.x <= screen.x, "{rect:?}");
            assert!(rect.min.y >= 0.0 && rect.max.y <= screen.y, "{rect:?}");
            eprintln!("export dialog size {:?}", rect.size());
        });
    }

    /// Frames until the layout settles, then the window's rect.
    fn settled(ctx: &egui::Context, app: &mut SlimphonicApp, screen: egui::Vec2) -> egui::Rect {
        for _ in 0..4 {
            run_frame(ctx, app, screen, vec![]);
        }
        app.export_dialog.as_ref().unwrap().window_rect.unwrap()
    }

    #[test]
    fn the_window_height_is_the_same_with_one_two_or_four_formats_lit_and_with_each_normalize_choice(
    ) {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            app.open_export_dialog();
            let screen = egui::vec2(1024.0, 900.0);
            let base = settled(&ctx, &mut app, screen);
            for lit in [
                [true, false, false, false],
                [true, true, false, false],
                [true, true, true, true],
                [false, false, true, false],
            ] {
                for normalise in [
                    NormaliseChoice::Off,
                    NormaliseChoice::Peak,
                    NormaliseChoice::Loudness,
                ] {
                    {
                        let c = &mut app.export_dialog.as_mut().unwrap().choices;
                        c.lit = lit;
                        c.normalise = normalise;
                    }
                    // A lit format this machine cannot encode (no libsndfile) adds the
                    // footer's reason line; the claim is about formats that can be written.
                    let info = app.export_context();
                    let c = &app.export_dialog.as_ref().unwrap().choices;
                    if c.blocked_reason(&info).is_some() {
                        continue;
                    }
                    let rect = settled(&ctx, &mut app, screen);
                    assert_eq!(rect.height(), base.height(), "{lit:?} {normalise:?}");
                    assert_eq!(rect.width(), base.width(), "{lit:?} {normalise:?}");
                }
            }
        });
    }

    #[test]
    fn the_dither_row_stays_and_is_greyed_without_an_integer_format() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            app.open_export_dialog();
            let screen = egui::vec2(1024.0, 900.0);
            let with_dither = settled(&ctx, &mut app, screen);
            app.export_dialog.as_mut().unwrap().choices.depth[Family::Wav.index()] =
                ExportFormat::Wav32f;
            assert_eq!(
                settled(&ctx, &mut app, screen).height(),
                with_dither.height()
            );
            let dlg = app.export_dialog.as_ref().unwrap();
            assert!(dlg.probe.rows.iter().any(|r| r.0 == "dither"));
        });
    }

    #[test]
    fn the_width_does_not_depend_on_the_folder_path_and_the_drawn_path_is_elided() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            app.open_export_dialog();
            let screen = egui::vec2(1024.0, 900.0);
            app.export_dialog.as_mut().unwrap().choices.folder = Some(PathBuf::from("/tmp/a"));
            let short = settled(&ctx, &mut app, screen);
            let long = format!("/tmp/{}", "very_long_folder_name/".repeat(10));
            assert!(long.len() > 200);
            app.export_dialog.as_mut().unwrap().choices.folder = Some(PathBuf::from(&long));
            let wide = settled(&ctx, &mut app, screen);
            assert_eq!(short.size(), wide.size());
            let (elided, drawn_w) = app.export_dialog.as_ref().unwrap().probe.path_shown.clone();
            assert!(drawn_w <= wide.width());
            assert!(
                elided.contains('…') && elided.starts_with("/tmp/") && elided.len() < long.len()
            );
        });
    }

    #[test]
    fn labels_share_one_left_x_and_each_rows_right_most_control_one_right_x() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            app.song_loop.range = crate::loop_range::LoopRange::new(0.0, 2.0);
            app.open_export_dialog();
            app.export_dialog.as_mut().unwrap().choices.normalise = NormaliseChoice::Loudness;
            settled(&ctx, &mut app, egui::vec2(1024.0, 900.0));
            let rows = &app.export_dialog.as_ref().unwrap().probe.rows;
            assert!(rows.len() >= 15, "{rows:?}");
            for r in rows {
                assert_eq!(r.1, rows[0].1, "label x of {}", r.0);
                assert!(
                    (r.2 - rows[0].2).abs() < 0.01,
                    "right x of {}: {rows:?}",
                    r.0
                );
            }
        });
    }

    /// Runs `lufs_field` over `frames` of input events and returns the target after.
    fn run_lufs_field(start: f64, script: impl Fn(egui::Pos2) -> Vec<Vec<egui::Event>>) -> f64 {
        let ctx = crate::fonts::context();
        let mut target = start;
        let mut rect = egui::Rect::NOTHING;
        let frame = |target: &mut f64, events: Vec<egui::Event>, rect: &mut egui::Rect| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 400.0),
                )),
                events,
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    *rect = lufs_field(ui, target, 150.0).rect;
                });
            });
        };
        frame(&mut target, Vec::new(), &mut rect);
        for events in script(rect.center()) {
            frame(&mut target, events, &mut rect);
        }
        target
    }

    pub(super) fn click_event(
        pos: egui::Pos2,
        button: egui::PointerButton,
        pressed: bool,
    ) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn right_click_resets_the_lufs_target() {
        let secondary = egui::PointerButton::Secondary;
        let after = run_lufs_field(-19.0, |at| {
            vec![
                vec![egui::Event::PointerMoved(at)],
                vec![click_event(at, secondary, true)],
                vec![click_event(at, secondary, false)],
                Vec::new(),
            ]
        });
        assert_eq!(after, LUFS_DEFAULT);
    }

    #[test]
    fn a_typed_lufs_target_is_clamped() {
        let primary = egui::PointerButton::Primary;
        // Dragging far right and far left pins the number to the range ends.
        for (dx, expected) in [(5000.0, LUFS_MAX), (-5000.0, LUFS_MIN)] {
            let after = run_lufs_field(-14.0, |at| {
                let far = at + egui::vec2(dx, 0.0);
                vec![
                    vec![egui::Event::PointerMoved(at)],
                    vec![click_event(at, primary, true)],
                    vec![egui::Event::PointerMoved(far)],
                    vec![click_event(far, primary, false)],
                    Vec::new(),
                ]
            });
            assert_eq!(after, expected);
        }
    }

    #[test]
    fn the_loudness_target_defaults_to_minus_14_clamps_steps_by_half_and_is_remembered() {
        assert_eq!(defaults().target_lufs, -14.0);
        assert_eq!(sanitize_lufs(-30.0), -23.0);
        assert_eq!(sanitize_lufs(-5.0), -10.0);
        assert_eq!(sanitize_lufs(-11.3), -11.5);
        assert_eq!(sanitize_lufs(f64::NAN), -14.0);
        crate::settings::with_temp_config_home(|| {
            let mut c = defaults();
            c.normalise = NormaliseChoice::Loudness;
            c.target_lufs = -11.0;
            crate::settings::save_export_settings(&c.to_settings()).unwrap();
            let loaded =
                ExportChoices::from_settings(&crate::settings::load_export_settings(), &info());
            assert_eq!(loaded.target_lufs, -11.0);
            assert_eq!(
                loaded.request(&info()).normalise,
                Normalise::Loudness {
                    target_lufs: -11.0,
                    ceiling_dbtp: Normalise::DEFAULT_CEILING_DBTP
                }
            );
        });
    }

    #[test]
    fn ctrl_shift_e_opens_the_dialog_and_escape_closes_it() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            assert!(app.export_dialog.is_none());
            let both = egui::Modifiers {
                command: true,
                ctrl: true,
                shift: true,
                ..Default::default()
            };
            let input = egui::RawInput {
                modifiers: both,
                events: vec![key(egui::Key::E, both)],
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                let ctx = &ui.ctx().clone();
                app.handle_export_shortcut(ctx)
            });
            assert!(app.export_dialog.is_some());
            run_frame(
                &ctx,
                &mut app,
                egui::vec2(1024.0, 900.0),
                vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
            );
            assert!(app.export_dialog.is_none());
        });
    }

    #[test]
    fn export_names_the_tracks_that_feed_hardware_only() {
        use crate::app_bus_hardware::HardwareKind;
        use crate::ui::bus_window::BusAction;
        let mut app = short_song_app();
        let out = app.add_track(crate::InstrumentKind::Bus);
        let out_id = app.tracks[out].id;
        app.apply_bus_action(out_id, BusAction::SetKind(Some(HardwareKind::Output)));
        let a = app.add_track(crate::InstrumentKind::Bus);
        let b = app.add_track(crate::InstrumentKind::Bus);
        let to_out = || crate::RouteEdge {
            target: crate::RouteTarget::Track(out_id),
            gain: 100.0,
        };
        for t in &mut app.tracks {
            t.route_targets = to_master();
        }
        assert_eq!(app.export_context().hardware_only, 0);
        app.tracks[a].route_targets = vec![to_out()];
        assert_eq!(app.export_context().hardware_only, 1);
        assert_eq!(
            hardware_only_line(1),
            "1 track feeds hardware and is not in the file"
        );
        app.tracks[b].route_targets = vec![to_out()];
        assert_eq!(app.export_context().hardware_only, 2);
        assert_eq!(
            hardware_only_line(2),
            "2 tracks feed hardware and are not in the file"
        );
        // Also cabled to Master: in the file, not counted.
        app.tracks[b].route_targets.extend(to_master());
        assert_eq!(app.export_context().hardware_only, 1);
    }

    #[test]
    fn the_option_shows_only_with_a_live_input_bus() {
        use crate::app_bus_hardware::{BusHardware, HardwareKind, PortPick};
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            app.open_export_dialog();
            let screen = egui::vec2(1024.0, 900.0);
            let text_of = |app: &mut SlimphonicApp| {
                let mut text = String::new();
                for _ in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)),
                        ..Default::default()
                    };
                    let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
                        let ctx = &ui.ctx().clone();
                        app.draw_export_dialog(ctx)
                    });
                    text = painted_text(&out);
                }
                text
            };
            let option = "External hardware: record in real time first";
            let warning = "External hardware is not in the file";
            let text = text_of(&mut app);
            assert!(!text.contains(option) && !text.contains(warning));

            // An Input Bus with a port but no input behind it is not live.
            let idx = app.add_track(crate::InstrumentKind::Bus);
            app.tracks[idx].hardware = Some(BusHardware {
                kind: HardwareKind::Input,
                signal: crate::app_bus_hardware::Signal::Audio,
                port: Some(PortPick::Audio {
                    device: "dev".into(),
                    ports: vec!["In 1".into()],
                }),
            });
            assert!(!text_of(&mut app).contains(option));

            app.tracks[idx].audio_input = Some(crate::AudioInputBinding {
                origin: crate::InputOrigin::Parent,
                channels: crate::audio_input::InputChannels::Mono(0),
                display_name: "dev".into(),
                arm: crate::ArmState::Off,
            });
            let text = text_of(&mut app);
            assert!(text.contains(option), "{text}");
            assert!(!text.contains(warning), "ticked by default");

            app.export_dialog.as_mut().unwrap().choices.real_time_first = false;
            assert!(text_of(&mut app).contains(warning));
        });
    }

    #[test]
    fn export_does_not_open_while_recording() {
        crate::settings::with_temp_config_home(|| {
            let mut app = short_song_app();
            app.recording = true;
            app.open_export_dialog();
            assert!(app.export_dialog.is_none());
            assert!(app.status.text().is_some());
        });
    }

    #[test]
    fn an_export_failure_reaches_the_status_line() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            let out = temp_out("settings-blocked");
            start_with(&mut app, &out, &[Family::Wav]);
            // A file where the settings folder belongs: the choices cannot be saved.
            std::fs::write(crate::settings::settings_dir().unwrap(), "in the way").unwrap();
            click_export(&ctx, &mut app);
            let notice = app.status.notice().expect("the failure is shown").clone();
            assert_eq!(notice.severity, crate::app_state::Severity::Error);
            assert!(notice.text.contains("export choices"), "{}", notice.text);
            pump(&ctx, &mut app);
            std::fs::remove_dir_all(&out).ok();
        });
    }

    /// Frames until the export is over (done or back at setup), at most
    /// `limit` of them.
    pub(super) fn pump(ctx: &egui::Context, app: &mut SlimphonicApp) {
        for _ in 0..4000 {
            run_frame(ctx, app, egui::vec2(1024.0, 900.0), vec![]);
            let dlg = app.export_dialog.as_ref().unwrap();
            if !dlg.is_running() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the export did not finish");
    }

    pub(super) fn temp_out(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic-export-ui-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    pub(super) fn start_with(app: &mut SlimphonicApp, out: &std::path::Path, formats: &[Family]) {
        app.open_export_dialog();
        let dlg = app.export_dialog.as_mut().unwrap();
        dlg.choices.lit = Family::ALL.map(|f| formats.contains(&f));
        dlg.choices.depth[Family::Wav.index()] = ExportFormat::Wav24;
        dlg.choices.depth[Family::Flac.index()] = ExportFormat::Flac16;
        dlg.choices.tail = TailMode::Cut;
        dlg.choices.folder = Some(out.to_path_buf());
        dlg.choices.name = "short".to_string();
    }

    pub(super) fn click_export(ctx: &egui::Context, app: &mut SlimphonicApp) {
        // Find the Export button by pressing it: the footer's rect is the
        // window's bottom-right area.
        let screen = egui::vec2(1024.0, 900.0);
        for _ in 0..3 {
            run_frame(ctx, app, screen, vec![]);
        }
        app.export_action_for_test(Action::Export);
        run_frame(ctx, app, screen, vec![]);
    }

    impl SlimphonicApp {
        pub(super) fn export_action_for_test(&mut self, action: Action) {
            let mut dlg = self.export_dialog.take().unwrap();
            let info = self.export_context();
            match action {
                Action::Export => {
                    let existing =
                        crate::export_pipeline::existing_files(&dlg.choices.request(&info));
                    if existing.is_empty() {
                        self.begin_export_from(&mut dlg, &info);
                    } else {
                        dlg.stage = Stage::Replace(existing.len());
                    }
                }
                Action::Check => self.begin_check_from(&mut dlg, &info),
                Action::CancelRun => self.cancel_export_run(&mut dlg),
                _ => {}
            }
            self.export_dialog = Some(dlg);
        }
    }

    #[test]
    fn exporting_a_short_song_as_wav_and_flac_writes_both_files_and_restores_everything() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            let out = temp_out("both");
            start_with(&mut app, &out, &[Family::Wav, Family::Flac]);
            click_export(&ctx, &mut app);
            assert!(app.export_dialog.as_ref().unwrap().is_running());
            pump(&ctx, &mut app);

            let dlg = app.export_dialog.as_ref().unwrap();
            let Stage::Done(report) = &dlg.stage else {
                panic!("not done: {:?}", dlg.notice);
            };
            let result = report.result.as_ref().expect("a result");
            assert!(result.all_written(), "{result:?}");
            let wav = out.join("short.wav");
            let flac = out.join("short.flac");
            assert!(wav.is_file() && flac.is_file());
            let frames = (48_000.0 * 60.0 / 120.0 * app.song_length_beats() as f64) as u64;
            let written = result.files[0].result.as_ref().unwrap();
            assert_eq!(written.frames, frames);
            let read = audio_decode::AudioFileDecoder::open(&flac).unwrap();
            drop(read);
            // Only the two files are left: no temp folder, no .part.
            let left: Vec<_> = std::fs::read_dir(&out)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(left.len(), 2, "{left:?}");
            // The transport and the stream are back.
            let audio = app.audio.as_ref().unwrap();
            assert!(!audio.is_rendering());
            assert!(audio.has_stream());
            assert!(!app.playing);
            std::fs::remove_dir_all(&out).ok();
        });
    }

    /// A 120 BPM project exported while following a 100 BPM clock renders at its own tempo,
    /// and the engine is back on the clock's tempo once the render ends.
    #[test]
    fn an_export_while_following_a_100_bpm_clock_renders_at_the_projects_120() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            app.tempo_row.from_outside = true;
            app.tempo_row.external_bpm = Some(100.0);
            let beats = app.song_length_beats();
            assert_eq!(app.export_context().song_beats, beats);
            let out = temp_out("following");
            start_with(&mut app, &out, &[Family::Wav]);
            click_export(&ctx, &mut app);
            pump(&ctx, &mut app);

            let dlg = app.export_dialog.as_ref().unwrap();
            let Stage::Done(report) = &dlg.stage else {
                panic!("not done: {:?}", dlg.notice);
            };
            let written = report.result.as_ref().unwrap().files[0]
                .result
                .as_ref()
                .unwrap();
            assert_eq!(
                written.frames,
                (48_000.0 * 60.0 / 120.0 * f64::from(beats)) as u64
            );
            // What the next frame publishes is what the follower plays again.
            assert!(!app.audio.as_ref().unwrap().is_rendering());
            assert!((app.played_map().start_bpm - 100.0).abs() < 0.5);
            std::fs::remove_dir_all(&out).ok();
        });
    }

    #[test]
    fn cancelling_mid_render_leaves_no_files() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            let out = temp_out("cancel");
            start_with(&mut app, &out, &[Family::Wav]);
            click_export(&ctx, &mut app);
            assert!(app.export_dialog.as_ref().unwrap().is_running());
            app.export_action_for_test(Action::CancelRun);
            pump(&ctx, &mut app);
            let dlg = app.export_dialog.as_ref().unwrap();
            assert!(matches!(dlg.stage, Stage::Setup), "back at setup");
            assert!(dlg.notice.is_some());
            let leftovers = std::fs::read_dir(&out).map_or(0, |d| d.count());
            assert_eq!(leftovers, 0);
            assert!(app.audio.as_ref().unwrap().has_stream());
            std::fs::remove_dir_all(&out).ok();
        });
    }

    #[test]
    fn starting_an_export_closes_an_open_piano_roll() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            let clip = app.midi_library[0].id;
            app.open_editor(crate::editor_window::EditorWindow::PianoRoll(clip));
            assert!(app.open_editor_window().is_some());
            let out = temp_out("closes-editor");
            start_with(&mut app, &out, &[Family::Wav]);
            click_export(&ctx, &mut app);
            assert!(app.open_editor_window().is_none());
            app.export_action_for_test(Action::CancelRun);
            pump(&ctx, &mut app);
            std::fs::remove_dir_all(&out).ok();
        });
    }

    #[test]
    fn an_existing_target_asks_before_replacing() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            let out = temp_out("replace");
            std::fs::create_dir_all(&out).unwrap();
            std::fs::write(out.join("short.wav"), b"old").unwrap();
            start_with(&mut app, &out, &[Family::Wav]);
            click_export(&ctx, &mut app);
            let dlg = app.export_dialog.as_ref().unwrap();
            assert!(matches!(dlg.stage, Stage::Replace(1)));
            assert!(!app.audio.as_ref().unwrap().is_rendering());
            assert_eq!(std::fs::read(out.join("short.wav")).unwrap(), b"old");
            std::fs::remove_dir_all(&out).ok();
        });
    }

    fn export_frame(app: &mut SlimphonicApp) -> impl FnMut(&mut egui::Ui) + '_ {
        move |ui| {
            let ctx = ui.ctx().clone();
            app.draw_export_dialog(&ctx)
        }
    }

    #[test]
    fn a_click_outside_the_export_dialog_changes_nothing_and_its_buttons_still_answer() {
        use crate::ui::widgets::modal_tests::{Screen, OUTSIDE};
        crate::settings::with_temp_config_home(|| {
            let mut app = short_song_app();
            app.open_export_dialog();
            let screen = Screen::new();
            screen.settle(&mut export_frame(&mut app));
            screen.click(OUTSIDE, &mut export_frame(&mut app));
            assert!(app.export_dialog.is_some(), "a click beside it closed it");
            screen.click_text("Cancel", &mut export_frame(&mut app));
            assert!(app.export_dialog.is_none(), "its Cancel button answers");
        });
    }

    #[test]
    fn the_replace_prompt_answers_before_the_export_dialog_under_it() {
        use crate::ui::widgets::modal_tests::{Screen, OUTSIDE};
        crate::settings::with_temp_config_home(|| {
            let mut app = short_song_app();
            app.open_export_dialog();
            let screen = Screen::new();
            screen.settle(&mut export_frame(&mut app));
            // As in use: the prompt comes up over a dialog already shown.
            app.export_dialog.as_mut().unwrap().stage = Stage::Replace(1);
            screen.settle(&mut export_frame(&mut app));
            screen.click(OUTSIDE, &mut export_frame(&mut app));
            assert!(matches!(
                app.export_dialog.as_ref().unwrap().stage,
                Stage::Replace(1)
            ));
            // Both dialogs have a Cancel; the prompt's is the upper one.
            screen.click_text("Cancel", &mut export_frame(&mut app));
            let dlg = app.export_dialog.as_ref().expect("only the prompt closed");
            assert!(matches!(dlg.stage, Stage::Setup));
            screen.click_text("Cancel", &mut export_frame(&mut app));
            assert!(app.export_dialog.is_none(), "now the export dialog answers");
        });
    }

    fn to_master() -> Vec<crate::RouteEdge> {
        vec![crate::RouteEdge {
            target: crate::RouteTarget::Master,
            gain: 100.0,
        }]
    }

    /// Bus "Bass" (to Master), a muted Bus, an Automation track, a Group and
    /// a Bus that feeds no Master.
    fn mixed_tracks_app() -> SlimphonicApp {
        let mut app = short_song_app();
        let muted = app.add_track(crate::InstrumentKind::Bus);
        app.tracks[muted].muted = true;
        app.add_automation_track();
        app.add_group_track();
        let unrouted = app.add_track(crate::InstrumentKind::Bus);
        for (i, t) in app.tracks.iter_mut().enumerate() {
            t.route_targets = if i == unrouted {
                Vec::new()
            } else {
                to_master()
            };
        }
        app.tracks[0].name = "Bass".to_string();
        app
    }

    #[test]
    fn export_stem_picks_follow_the_resolved_routes() {
        let mut app = mixed_tracks_app();
        let stored: Vec<bool> = app
            .tracks
            .iter()
            .filter(|t| t.kind != crate::TrackKind::Automation)
            .map(|t| {
                t.route_targets
                    .iter()
                    .any(|e| e.target == crate::RouteTarget::Master)
            })
            .collect();
        let picked = |app: &SlimphonicApp| -> Vec<bool> {
            app.stem_picks()
                .iter()
                .map(|p| p.routed_to_master)
                .collect()
        };
        assert_eq!(
            picked(&app),
            stored,
            "a healthy song: what is stored is in effect"
        );
        // Two Buses cabled to each other and nowhere else: the cable leaving the higher id is
        // cut, so that pick is not routed to Master, as the stored edge alone would also say.
        let (low, high) = (
            app.add_track(crate::InstrumentKind::Bus),
            app.add_track(crate::InstrumentKind::Bus),
        );
        let edge = |to: usize| crate::RouteEdge {
            target: crate::RouteTarget::Track(app.tracks[to].id),
            gain: 100.0,
        };
        let (to_high, to_low) = (edge(high), edge(low));
        app.tracks[low].route_targets = vec![to_high];
        app.tracks[high].route_targets = vec![to_low];
        let picks = app.stem_picks();
        let high_pick = picks
            .iter()
            .find(|p| p.track_id == app.tracks[high].id)
            .unwrap();
        assert!(!high_pick.routed_to_master && !high_pick.checked);
        assert!(
            app.routing_view().routes_of(app.tracks[high].id).is_empty(),
            "its cable is cut"
        );
    }

    #[test]
    fn tracks_feeding_only_hardware_come_from_the_resolved_routes() {
        use crate::app_bus_hardware::HardwareKind;
        use crate::ui::bus_window::BusAction;
        let mut app = short_song_app();
        let out = app.add_track(crate::InstrumentKind::Bus);
        let out_id = app.tracks[out].id;
        app.apply_bus_action(out_id, BusAction::SetKind(Some(HardwareKind::Output)));
        // `b` is made before `a`, so `a` has the higher id and its cable to `b` is the one a
        // loop between them cuts: only its cable to the Output Bus is in effect.
        let b = app.add_track(crate::InstrumentKind::Bus);
        let a = app.add_track(crate::InstrumentKind::Bus);
        let (a_id, b_id) = (app.tracks[a].id, app.tracks[b].id);
        let edge = |target| crate::RouteEdge {
            target,
            gain: 100.0,
        };
        for t in &mut app.tracks {
            t.route_targets = to_master();
        }
        app.tracks[a].route_targets = vec![
            edge(crate::RouteTarget::Track(out_id)),
            edge(crate::RouteTarget::Track(b_id)),
        ];
        app.tracks[b].route_targets = vec![edge(crate::RouteTarget::Track(a_id))];
        assert!(app.routing_view().routes_of(a_id).len() == 1);
        assert_eq!(app.export_context().hardware_only, 1, "only `a`");
    }

    #[test]
    fn the_default_stem_checklist_is_the_direct_to_master_tracks_without_muted_or_automation() {
        let app = mixed_tracks_app();
        let picks = app.stem_picks();
        let seen: Vec<_> = picks
            .iter()
            .map(|p| (p.number, p.label(), p.checked))
            .collect();
        assert_eq!(
            seen,
            vec![
                (1, "Bass (Bus)".to_string(), true),
                (2, format!("{} (Bus, muted)", picks[1].name), false),
                (4, "Group (Group)".to_string(), true),
                (5, format!("{} (Bus)", picks[3].name), false),
            ]
        );
        assert!(picks[1].muted && picks[2].sums_others == Some("Group"));
    }

    #[test]
    fn the_stems_list_leaves_a_reference_unchecked() {
        let mut app = mixed_tracks_app();
        let reference = app.add_track(crate::InstrumentKind::Reference);
        let id = app.tracks[reference].id;
        let picks = app.stem_picks();
        let pick = picks.iter().find(|p| p.track_id == id).expect("listed");
        assert!(!pick.checked && !pick.routed_to_master);
        assert!(!pick.muted);
    }

    #[test]
    fn export_is_disabled_with_a_reason_while_the_stem_checklist_is_empty() {
        let app = mixed_tracks_app();
        let mut info = info();
        info.stems = app.stem_picks();
        let mut c = ExportChoices::from_settings(&ExportSettings::default(), &info);
        assert_eq!(c.blocked_reason(&info), None);
        c.what = What::Stems;
        assert_eq!(c.blocked_reason(&info), None);
        c.stems.iter_mut().for_each(|s| s.checked = false);
        assert!(c
            .blocked_reason(&info)
            .unwrap()
            .contains("Check at least one"));
        c.what = What::MasterAndStems;
        assert!(c.blocked_reason(&info).is_some());
        c.what = What::Master;
        assert_eq!(c.blocked_reason(&info), None);
        // The request carries the master and only the checked stems.
        c.what = What::MasterAndStems;
        c.stems[0].checked = true;
        let request = c.request(&info);
        assert!(request.master);
        assert_eq!(request.stems.len(), 1);
        assert_eq!(c.stem_tracks()[0].track_id, c.stems[0].track_id);
        c.what = What::Stems;
        assert!(!c.request(&info).master);
    }

    #[test]
    fn the_what_choice_is_remembered_but_not_the_checklist() {
        crate::settings::with_temp_config_home(|| {
            let app = mixed_tracks_app();
            let mut info = info();
            info.stems = app.stem_picks();
            let mut c = ExportChoices::from_settings(&ExportSettings::default(), &info);
            assert_eq!(c.what, What::Master);
            c.what = What::MasterAndStems;
            c.stems.iter_mut().for_each(|s| s.checked = !s.checked);
            crate::settings::save_export_settings(&c.to_settings()).unwrap();
            let loaded =
                ExportChoices::from_settings(&crate::settings::load_export_settings(), &info);
            assert_eq!(loaded.what, What::MasterAndStems);
            assert_eq!(
                loaded.stems, info.stems,
                "the checklist starts from its defaults"
            );
        });
    }

    #[test]
    fn the_stems_pane_shows_only_with_stems_and_the_window_still_fits_the_narrowest_screen() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = mixed_tracks_app();
            for _ in 0..12 {
                let idx = app.add_track(crate::InstrumentKind::Bus);
                app.tracks[idx].name = format!("A rather long track name number {idx}");
            }
            app.open_export_dialog();
            let screen = egui::vec2(1024.0, 700.0);
            let height = |app: &mut SlimphonicApp| {
                for _ in 0..4 {
                    run_frame(&ctx, app, screen, vec![]);
                }
                let dlg = app.export_dialog.as_ref().unwrap();
                assert!(
                    dlg.probe.overflow.is_empty(),
                    "rows too wide: {:?}",
                    dlg.probe.overflow
                );
                dlg.window_rect.unwrap()
            };
            let master_only = height(&mut app);
            app.export_dialog.as_mut().unwrap().choices.what = What::Stems;
            let with_stems = height(&mut app);
            assert!(
                with_stems.height() > master_only.height() + 20.0,
                "{master_only:?} {with_stems:?}"
            );
            assert_eq!(with_stems.width(), master_only.width());
            {
                let dlg = app.export_dialog.as_mut().unwrap();
                dlg.choices.what = What::MasterAndStems;
                dlg.choices.lit = [true; 4];
                dlg.choices.sample_rate = Some(44_100);
                dlg.choices.normalise = NormaliseChoice::Loudness;
                dlg.choices.stems_through_master = true;
            }
            let full = height(&mut app);
            assert!(full.min.x >= 0.0 && full.max.x <= screen.x, "{full:?}");
            assert!(full.min.y >= 0.0 && full.max.y <= screen.y, "{full:?}");
            app.export_dialog.as_mut().unwrap().choices.what = What::Master;
            assert!(height(&mut app).height() < full.height() - 20.0);
        });
    }

    #[test]
    fn the_rendering_footer_names_the_master_and_the_stems() {
        let mut request = defaults().request(&info());
        assert_eq!(rendering_text(&request), "Rendering…");
        request.stems = (1..=5)
            .map(|n| StemLabel {
                number: n,
                name: format!("T{n}"),
            })
            .collect();
        assert_eq!(rendering_text(&request), "Rendering master + 5 stems…");
        request.stems.truncate(1);
        assert_eq!(rendering_text(&request), "Rendering master + 1 stem…");
        request.master = false;
        assert_eq!(rendering_text(&request), "Rendering 1 stem…");
    }

    #[test]
    fn exporting_master_and_stems_of_a_three_track_song_writes_four_files_of_equal_length() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = short_song_app();
            for _ in 0..2 {
                let idx = app.add_track(crate::InstrumentKind::Bus);
                app.add_midi_clip_at(idx, 0.0);
            }
            let out = temp_out("stems");
            start_with(&mut app, &out, &[Family::Wav]);
            app.export_dialog.as_mut().unwrap().choices.what = What::MasterAndStems;
            assert_eq!(
                app.export_dialog
                    .as_ref()
                    .unwrap()
                    .choices
                    .stem_tracks()
                    .len(),
                3
            );
            click_export(&ctx, &mut app);
            assert!(app.export_dialog.as_ref().unwrap().is_running());
            pump(&ctx, &mut app);
            let dlg = app.export_dialog.as_ref().unwrap();
            let Stage::Done(report) = &dlg.stage else {
                panic!("not done");
            };
            let result = report.result.as_ref().expect("a result");
            assert!(result.all_written(), "{result:?} {:?}", report.error);
            assert_eq!(result.files.len(), 4);
            let mut names: Vec<_> = std::fs::read_dir(&out)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            assert_eq!(names.len(), 4, "{names:?}");
            assert!(names.iter().any(|n| n == "short.wav"));
            assert!(names.iter().filter(|n| n.starts_with("short - 0")).count() == 3);
            let lengths: Vec<u64> = result
                .files
                .iter()
                .map(|f| f.result.as_ref().unwrap().frames)
                .collect();
            assert!(
                lengths.iter().all(|&l| l == lengths[0] && l > 0),
                "{lengths:?}"
            );
            assert!(app.audio.as_ref().unwrap().has_stream());
            std::fs::remove_dir_all(&out).ok();
        });
    }
}
