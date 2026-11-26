//! Export's post stage (`plans/20261017.Export.md`, section 4.5): turns the
//! render's temporary 32-bit float master into the files the user chose.
//!
//! Pass 1 measures the master (peak, true peak, LUFS-I) when normalising or
//! when a lossy file needs its overload check. Pass 2 runs once per output:
//! gain, sample-rate conversion, then either dither and quantise (integer
//! WAV and FLAC only) or the encoder (MP3 and Ogg take float and are never
//! dithered), written to `<name>.part`. Nothing is renamed into place until
//! every output is done, so a cancel leaves no final file. Stems go through
//! the same gain-free path (never normalised, so they still sum), one file
//! each per format.
//!
//! The worker thread is [`ExportJob`]; [`run_export`] is the same work on
//! the calling thread.

use crate::audio::{Overs, RenderedAudio};
use crate::sndfile::{self, Encoding, Sndfile};
use audio_decode::AudioFileDecoder;
use dither::{NoiseShapedQuantiser, TpdfDither};
use loudness::{LoudnessMeter, TruePeak};
use resampling::SampleRateConverter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use wav_writer::{copy_float_wav_with_tags, PcmWavFile, WavTags};

/// The tag the files carry as their writing software.
const SOFTWARE: &str = concat!("Slimphonic ", env!("CARGO_PKG_VERSION"));
/// MPEG-1 Layer III ends at 48 kHz.
const MP3_MAX_RATE: u32 = 48_000;
/// A lossy file whose true peak is above this gets a warning.
const LOSSY_PEAK_WARNING_DBTP: f64 = -1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Wav16,
    Wav24,
    Wav32f,
    Flac16,
    Flac24,
    Mp3Cbr320,
    Mp3V0,
    Mp3V2,
    OggQ8,
    OggQ5,
}

impl ExportFormat {
    /// The libsndfile encoder, for everything but WAV.
    pub fn encoding(self) -> Option<Encoding> {
        match self {
            ExportFormat::Wav16 | ExportFormat::Wav24 | ExportFormat::Wav32f => None,
            ExportFormat::Flac16 => Some(Encoding::Flac16),
            ExportFormat::Flac24 => Some(Encoding::Flac24),
            ExportFormat::Mp3Cbr320 => Some(Encoding::Mp3Cbr320),
            ExportFormat::Mp3V0 => Some(Encoding::Mp3V0),
            ExportFormat::Mp3V2 => Some(Encoding::Mp3V2),
            ExportFormat::OggQ8 => Some(Encoding::OggQ8),
            ExportFormat::OggQ5 => Some(Encoding::OggQ5),
        }
    }

    pub fn extension(self) -> &'static str {
        self.encoding().map_or("wav", Encoding::extension)
    }

    /// Bit depth of an integer output (the ones that are dithered).
    pub fn integer_bits(self) -> Option<u32> {
        match self {
            ExportFormat::Wav16 => Some(16),
            ExportFormat::Wav24 => Some(24),
            _ => self.encoding().and_then(Encoding::integer_bits),
        }
    }

    pub fn is_lossy(self) -> bool {
        matches!(self.extension(), "mp3" | "ogg")
    }

    /// The rate this format is written at when `rate` is asked for.
    pub fn effective_rate(self, rate: u32) -> u32 {
        if self.extension() == "mp3" {
            rate.min(MP3_MAX_RATE)
        } else {
            rate
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Wav16 => "WAV 16-bit",
            ExportFormat::Wav24 => "WAV 24-bit",
            ExportFormat::Wav32f => "WAV 32-bit float",
            ExportFormat::Flac16 => "FLAC 16-bit",
            ExportFormat::Flac24 => "FLAC 24-bit",
            ExportFormat::Mp3Cbr320 => "MP3 320 kbps",
            ExportFormat::Mp3V0 => "MP3 V0",
            ExportFormat::Mp3V2 => "MP3 V2",
            ExportFormat::OggQ8 => "Ogg Vorbis q8",
            ExportFormat::OggQ5 => "Ogg Vorbis q5",
        }
    }

    /// Whether this format can be written at `rate`, and if not, why (a
    /// missing libsndfile, an encoder it lacks). WAV always can.
    pub fn availability(self, rate: u32) -> Result<(), String> {
        self.availability_with(sndfile::library(), rate)
    }

    fn availability_with(self, lib: &Result<Sndfile, String>, rate: u32) -> Result<(), String> {
        match self.encoding() {
            None => Ok(()),
            Some(encoding) => sndfile::availability(lib, encoding, self.effective_rate(rate), 2),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DitherMode {
    Off,
    Tpdf,
    /// TPDF plus the error-feedback shaper at 16 bit; plain TPDF at 24.
    TpdfNoiseShaped,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Normalise {
    Off,
    /// Gain so the true peak reaches `ceiling_dbtp`.
    Peak {
        ceiling_dbtp: f64,
    },
    /// Gain to `target_lufs`, but not past `ceiling_dbtp`.
    Loudness {
        target_lufs: f64,
        ceiling_dbtp: f64,
    },
}

impl Normalise {
    pub const DEFAULT_CEILING_DBTP: f64 = -1.0;
}

#[derive(Clone, Debug, Default)]
pub struct ExportTags {
    pub title: String,
    pub artist: String,
}

/// What the user asked for. One format per container: when two formats
/// share a file extension (WAV 16 and WAV 24) only the first is written.
#[derive(Clone, Debug)]
pub struct ExportRequest {
    /// The formats written. Empty with `master` set is a check: the render is measured and no
    /// file is written (the dialog's Check button).
    pub formats: Vec<ExportFormat>,
    pub sample_rate: u32,
    pub dither: DitherMode,
    pub normalise: Normalise,
    pub tags: ExportTags,
    pub out_dir: PathBuf,
    /// The file name without extension; made safe by [`crate::names::file_stem`].
    pub name: String,
    /// Whether the master mix is written.
    pub master: bool,
    /// The stems written, each as `<name> - 03 Bass.<ext>`.
    pub stems: Vec<StemLabel>,
}

/// Which track a stem file is: its place in the track list and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StemLabel {
    /// Counted from 1.
    pub number: usize,
    pub name: String,
}

impl ExportRequest {
    /// The formats actually written: duplicates by extension dropped.
    pub fn formats_written(&self) -> Vec<ExportFormat> {
        let mut seen: Vec<ExportFormat> = Vec::new();
        for &f in &self.formats {
            if !seen.iter().any(|s| s.extension() == f.extension()) {
                seen.push(f);
            }
        }
        seen
    }

    pub fn target_path(&self, format: ExportFormat) -> PathBuf {
        self.out_dir.join(format!(
            "{}.{}",
            crate::names::file_stem(&self.name),
            format.extension()
        ))
    }

    /// A stem's file: `<name> - 03 Bass.<ext>`.
    pub fn stem_target_path(&self, format: ExportFormat, stem: &StemLabel) -> PathBuf {
        self.out_dir.join(format!(
            "{} - {:02} {}.{}",
            crate::names::file_stem(&self.name),
            stem.number,
            crate::names::file_stem(&stem.name),
            format.extension()
        ))
    }

    /// The final files this request writes: the master's, then each stem's.
    pub fn target_paths(&self) -> Vec<PathBuf> {
        let formats = self.formats_written();
        let mut paths: Vec<PathBuf> = Vec::new();
        if self.master {
            paths.extend(formats.iter().map(|&f| self.target_path(f)));
        }
        for stem in &self.stems {
            paths.extend(formats.iter().map(|&f| self.stem_target_path(f, stem)));
        }
        paths
    }
}

/// The target files that already exist, for the "Replace n files?" prompt.
pub fn existing_files(request: &ExportRequest) -> Vec<PathBuf> {
    request
        .target_paths()
        .into_iter()
        .filter(|p| p.exists())
        .collect()
}

/// The finished render the pipeline reads.
#[derive(Clone, Debug)]
pub struct ExportSource {
    pub path: PathBuf,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: u64,
}

/// A stem's render file.
#[derive(Clone, Debug)]
pub struct StemInput {
    pub label: StemLabel,
    pub source: ExportSource,
}

/// Every render file one export converts.
#[derive(Clone, Debug, Default)]
pub struct ExportInputs {
    pub master: Option<ExportSource>,
    pub stems: Vec<StemInput>,
    /// The master's overs from the render.
    pub overs: Overs,
}

impl From<ExportSource> for ExportInputs {
    fn from(master: ExportSource) -> Self {
        Self {
            master: Some(master),
            stems: Vec::new(),
            overs: Overs::default(),
        }
    }
}

impl From<&RenderedAudio> for ExportInputs {
    fn from(audio: &RenderedAudio) -> Self {
        let of = |path: &Path| ExportSource {
            path: path.to_path_buf(),
            sample_rate: audio.sample_rate,
            channels: audio.channels,
            frames: audio.frames,
        };
        let of_stem = |stem: &crate::audio::RenderedStem| ExportSource {
            frames: stem.frames,
            ..of(&stem.path)
        };
        Self {
            master: audio.master.as_deref().map(of),
            stems: audio
                .stems
                .iter()
                .map(|stem| StemInput {
                    label: StemLabel {
                        number: stem.number,
                        name: stem.name.clone(),
                    },
                    source: of_stem(stem),
                })
                .collect(),
            overs: audio.overs,
        }
    }
}

/// The master's levels before any gain, from one read of the render file. Positions are
/// frames of that file, counted from 0 at the first frame of the range (the render's rate):
/// the timeline position is the range start plus the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measured {
    pub sample_peak_db: f64,
    pub true_peak_dbtp: f64,
    /// Integrated.
    pub lufs: f64,
    /// The highest 3 s loudness; `-inf` under 3 s.
    pub max_short_term_lufs: f64,
    /// EBU Tech 3342; `None` under 3 s or when no window passes the gates.
    pub loudness_range_lu: Option<f64>,
    /// Where the true peak is, to within the interpolator's reach; `None` for silence.
    pub true_peak_frame: Option<u64>,
    /// Where the loudest 3 s window starts, to a 100 ms sub-block; `None` under 3 s.
    pub loudest_window_frame: Option<u64>,
}

/// The levels of the file Normalise wrote: the mix's, moved by the gain. Exact before
/// encoding: a lossy file's decoded peak differs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Levels {
    pub sample_peak_db: f64,
    pub true_peak_dbtp: f64,
    pub lufs: f64,
    pub max_short_term_lufs: f64,
}

impl Measured {
    fn after_gain(&self, gain_db: f64) -> Levels {
        Levels {
            sample_peak_db: self.sample_peak_db + gain_db,
            true_peak_dbtp: self.true_peak_dbtp + gain_db,
            lufs: self.lufs + gain_db,
            max_short_term_lufs: self.max_short_term_lufs + gain_db,
        }
    }
}

#[derive(Debug)]
pub struct FileOutcome {
    /// `None` for the master.
    pub stem: Option<StemLabel>,
    pub format: ExportFormat,
    pub path: PathBuf,
    /// The file's rate and length in frames, or why it was not written.
    pub result: Result<WrittenFile, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrittenFile {
    pub sample_rate: u32,
    pub frames: u64,
}

#[derive(Debug, Default)]
pub struct ExportResult {
    pub files: Vec<FileOutcome>,
    /// One line each for the done panel.
    pub warnings: Vec<String>,
    /// The master mix as rendered, before Normalise; `None` without a master.
    pub measured: Option<Measured>,
    /// The written master's levels when Normalise applied a gain.
    pub normalised: Option<Levels>,
    /// The master's samples above full scale before the hard clip. Everything in `measured`
    /// is of the clipped file, so with overs the report says "measured after clipping".
    pub overs: Overs,
    /// The normalising gain applied (0 when off).
    pub gain_db: f64,
    /// For Loudness: "reached -1 dBTP at -15.2 LUFS" when the ceiling
    /// stopped the gain short of the target.
    pub normalise_note: Option<String>,
    pub cancelled: bool,
    /// The run itself failed before any file (an unreadable master, an
    /// output folder that cannot be made).
    pub error: Option<String>,
}

impl ExportResult {
    /// Whether `measured` reads the mix after the hard clip cut samples off.
    pub fn measured_after_clipping(&self) -> bool {
        self.overs.frames > 0
    }

    #[cfg(test)]
    pub fn all_written(&self) -> bool {
        !self.cancelled && self.error.is_none() && self.files.iter().all(|f| f.result.is_ok())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportPhase {
    Measuring,
    Writing(ExportFormat),
    Finishing,
}

#[derive(Clone, Copy, Debug)]
pub struct ExportProgress {
    pub phase: ExportPhase,
    /// 0..=1 over the measure pass and every output.
    pub fraction: f32,
}

/// What the worker shares with whoever watches it.
struct Control {
    cancel: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
    phase: Mutex<ExportPhase>,
}

impl Control {
    fn new() -> Self {
        Self {
            cancel: AtomicBool::new(false),
            done: AtomicU64::new(0),
            total: AtomicU64::new(1),
            phase: Mutex::new(ExportPhase::Measuring),
        }
    }

    fn set_phase(&self, phase: ExportPhase) {
        *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = phase;
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// The export running on its own thread.
pub struct ExportJob {
    control: Arc<Control>,
    thread: Option<std::thread::JoinHandle<ExportResult>>,
}

impl ExportJob {
    pub fn start(request: ExportRequest, inputs: ExportInputs) -> Self {
        let control = Arc::new(Control::new());
        let worker = control.clone();
        // no settings on this thread: the export writes to the folder it is given
        let thread = std::thread::Builder::new()
            .name("export-pipeline".into())
            .spawn(move || run_with(&request, &inputs, &worker, sndfile::library()))
            .expect("spawn the export thread");
        Self {
            control,
            thread: Some(thread),
        }
    }

    pub fn progress(&self) -> ExportProgress {
        let total = self.control.total.load(Ordering::Relaxed).max(1);
        let done = self.control.done.load(Ordering::Relaxed);
        ExportProgress {
            phase: *self.control.phase.lock().unwrap_or_else(|e| e.into_inner()),
            fraction: (done as f64 / total as f64).min(1.0) as f32,
        }
    }

    /// Asks the worker to stop at the next chunk; it removes its partial
    /// files and reports `cancelled`.
    pub fn cancel(&self) {
        self.control.cancel.store(true, Ordering::Release);
    }

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    /// The result once the worker is done (`None` before, and after it was
    /// taken).
    pub fn poll(&mut self) -> Option<ExportResult> {
        if !self.is_finished() {
            return None;
        }
        self.wait()
    }

    /// Blocks until the worker is done.
    pub fn wait(&mut self) -> Option<ExportResult> {
        let thread = self.thread.take()?;
        Some(thread.join().unwrap_or_else(|_| ExportResult {
            error: Some("the export stopped unexpectedly".into()),
            ..Default::default()
        }))
    }
}

/// The export on the calling thread, uncancellable.
#[cfg(test)]
pub fn run_export(request: &ExportRequest, inputs: &ExportInputs) -> ExportResult {
    run_with(request, inputs, &Control::new(), sndfile::library())
}

enum Stop {
    Cancelled,
    Failed(String),
}

impl From<std::io::Error> for Stop {
    fn from(e: std::io::Error) -> Self {
        Stop::Failed(e.to_string())
    }
}

fn run_with(
    request: &ExportRequest,
    inputs: &ExportInputs,
    control: &Control,
    lib: &Result<Sndfile, String>,
) -> ExportResult {
    let mut result = ExportResult {
        overs: inputs.overs,
        ..Default::default()
    };
    let formats = request.formats_written();
    // A check (no formats) writes nothing, so it makes no folder.
    let folder = if formats.is_empty() {
        Ok(())
    } else {
        std::fs::create_dir_all(&request.out_dir)
    };
    if let Err(e) = folder {
        result.error = Some(format!(
            "cannot create the folder {}: {e}",
            request.out_dir.display()
        ));
        return result;
    }
    // Every master is measured, whatever is written: the report is of the mix. Only the master
    // is normalised: stems must still sum.
    let needs_measure = inputs.master.is_some();
    let mut total = 0;
    if let Some(master) = &inputs.master {
        total += master.frames * (needs_measure as u64 + formats.len() as u64);
    }
    for stem in &inputs.stems {
        total += stem.source.frames * formats.len() as u64;
    }
    control.total.store(total.max(1), Ordering::Relaxed);

    if let (true, Some(master)) = (needs_measure, &inputs.master) {
        control.set_phase(ExportPhase::Measuring);
        match measure(master, control) {
            Ok(m) => result.measured = Some(m),
            Err(Stop::Cancelled) => {
                result.cancelled = true;
                return result;
            }
            Err(Stop::Failed(e)) => {
                result.error = Some(format!("cannot read the render: {e}"));
                return result;
            }
        }
    }
    let gain_db = plan_gain(request.normalise, result.measured, &mut result);
    result.gain_db = gain_db;
    let master_gain = decibel::db_to_gain_f64(gain_db) as f32;
    if gain_db != 0.0 {
        result.normalised = result.measured.map(|m| m.after_gain(gain_db));
    }

    let outputs = inputs
        .master
        .iter()
        .map(|source| (None, source, master_gain))
        .chain(
            inputs
                .stems
                .iter()
                .map(|stem| (Some(&stem.label), &stem.source, 1.0)),
        );
    let mut parts: Vec<(usize, PathBuf)> = Vec::new();
    'outputs: for (stem, source, gain) in outputs {
        for &format in &formats {
            let path = match stem {
                None => request.target_path(format),
                Some(label) => request.stem_target_path(format, label),
            };
            let part = part_path(&path);
            control.set_phase(ExportPhase::Writing(format));
            let out_rate = format.effective_rate(request.sample_rate);
            let outcome = write_output(format, request, source, gain, &part, control, lib);
            let file_result = match outcome {
                Ok(frames) => {
                    parts.push((result.files.len(), part));
                    Ok(WrittenFile {
                        sample_rate: out_rate,
                        frames,
                    })
                }
                Err(Stop::Cancelled) => {
                    let _ = std::fs::remove_file(&part);
                    result.cancelled = true;
                    break 'outputs;
                }
                Err(Stop::Failed(e)) => {
                    let _ = std::fs::remove_file(&part);
                    Err(e)
                }
            };
            result.files.push(FileOutcome {
                stem: stem.cloned(),
                format,
                path,
                result: file_result,
            });
        }
    }

    control.set_phase(ExportPhase::Finishing);
    if result.cancelled {
        for (_, part) in &parts {
            let _ = std::fs::remove_file(part);
        }
        result.files.clear();
        return result;
    }
    for (index, part) in parts {
        let outcome = &mut result.files[index];
        if let Err(e) = std::fs::rename(&part, &outcome.path) {
            let _ = std::fs::remove_file(&part);
            outcome.result = Err(format!("cannot move the finished file into place: {e}"));
        }
    }
    if let Some(m) = result.measured {
        for file in &result.files {
            let peak = m.true_peak_dbtp + gain_db;
            if file.stem.is_none()
                && file.format.is_lossy()
                && file.result.is_ok()
                && peak > LOSSY_PEAK_WARNING_DBTP + 0.005
            {
                result.warnings.push(format!(
                    "{}: true peak {peak:.1} dBTP is above -1 dBTP; lossy encoding may clip",
                    file.format.label()
                ));
            }
        }
    }
    result
}

/// The gain in dB for `normalise`; notes and warnings go to `result`.
fn plan_gain(normalise: Normalise, measured: Option<Measured>, result: &mut ExportResult) -> f64 {
    let Some(m) = measured.filter(|_| normalise != Normalise::Off) else {
        return 0.0;
    };
    if !m.true_peak_dbtp.is_finite() {
        result
            .warnings
            .push("The render is silent; nothing to normalise".into());
        return 0.0;
    }
    match normalise {
        Normalise::Off => 0.0,
        Normalise::Peak { ceiling_dbtp } => ceiling_dbtp - m.true_peak_dbtp,
        Normalise::Loudness {
            target_lufs,
            ceiling_dbtp,
        } => {
            if !m.lufs.is_finite() {
                result
                    .warnings
                    .push("The render is too quiet to measure loudness; not normalised".into());
                return 0.0;
            }
            let to_target = target_lufs - m.lufs;
            let to_ceiling = ceiling_dbtp - m.true_peak_dbtp;
            if to_ceiling < to_target {
                result.normalise_note = Some(format!(
                    "reached {ceiling_dbtp:.1} dBTP at {:.1} LUFS",
                    m.lufs + to_ceiling
                ));
                to_ceiling
            } else {
                to_target
            }
        }
    }
}

fn part_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// Streams `source` to `visit`, interleaved chunks, checking for cancel
/// between them.
fn for_each_chunk(
    source: &ExportSource,
    control: &Control,
    mut visit: impl FnMut(&[f32]) -> Result<(), Stop>,
) -> Result<(), Stop> {
    let mut decoder = AudioFileDecoder::open(&source.path).map_err(Stop::Failed)?;
    loop {
        if control.cancelled() {
            return Err(Stop::Cancelled);
        }
        match decoder
            .next_packet(|p| visit(p.samples))
            .map_err(Stop::Failed)?
        {
            Some(r) => r?,
            None => return Ok(()),
        }
    }
}

fn measure(source: &ExportSource, control: &Control) -> Result<Measured, Stop> {
    let channels = source.channels as usize;
    let mut meter = LoudnessMeter::new(source.sample_rate, channels);
    for_each_chunk(source, control, |samples| {
        meter.push_interleaved(samples);
        control
            .done
            .fetch_add((samples.len() / channels) as u64, Ordering::Relaxed);
        Ok(())
    })?;
    // The true peak lags its sample; silence behind the end lets the last ones count.
    meter.push_interleaved(&vec![0.0; TruePeak::GROUP_DELAY_FRAMES * channels]);
    Ok(Measured {
        sample_peak_db: meter.sample_peak_db(),
        true_peak_dbtp: meter.true_peak_dbtp(),
        lufs: meter.integrated_lufs(),
        max_short_term_lufs: meter.max_short_term_lufs(),
        loudness_range_lu: meter.loudness_range(),
        true_peak_frame: meter.true_peak_frame(),
        loudest_window_frame: meter.loudest_window_frame(),
    })
}

/// One channel's float to integer step.
enum ChannelQuantiser {
    Round,
    Tpdf(TpdfDither),
    Shaped(NoiseShapedQuantiser),
}

/// Quantises interleaved floats to `bits`, with each channel's own noise.
struct Quantiser {
    bits: u32,
    channels: Vec<ChannelQuantiser>,
    /// Left shift into the top of an i32 (FLAC through libsndfile); 0 for
    /// WAV, which takes the plain sample value.
    shift: u32,
}

impl Quantiser {
    fn new(bits: u32, mode: DitherMode, channels: usize, left_justify: bool) -> Self {
        let channels = (0..channels)
            .map(|c| {
                let seed = 0x9E37_79B9u32.wrapping_mul(c as u32 + 1) ^ 0x5EED_1234;
                match mode {
                    DitherMode::Off => ChannelQuantiser::Round,
                    DitherMode::Tpdf => ChannelQuantiser::Tpdf(TpdfDither::new(seed)),
                    DitherMode::TpdfNoiseShaped if bits == 16 => {
                        ChannelQuantiser::Shaped(NoiseShapedQuantiser::new(seed))
                    }
                    DitherMode::TpdfNoiseShaped => ChannelQuantiser::Tpdf(TpdfDither::new(seed)),
                }
            })
            .collect();
        Self {
            bits,
            channels,
            shift: if left_justify { 32 - bits } else { 0 },
        }
    }

    fn quantise(&mut self, samples: &[f32], out: &mut Vec<i32>) {
        out.clear();
        let bits = self.bits;
        let scale = 2f64.powi(bits as i32 - 1);
        let n = self.channels.len();
        for (i, &x) in samples.iter().enumerate() {
            let q = match &mut self.channels[i % n] {
                ChannelQuantiser::Round => {
                    (x as f64 * scale).round().clamp(-scale, scale - 1.0) as i32
                }
                ChannelQuantiser::Tpdf(d) => d.quantise(x, bits),
                ChannelQuantiser::Shaped(d) => d.quantise(x, bits),
            };
            out.push(q << self.shift);
        }
    }
}

/// Where one output's samples go.
enum Sink<'a> {
    WavFloat(PcmWavFile),
    WavPcm(PcmWavFile),
    Encoder(sndfile::Writer<'a>),
}

fn write_output(
    format: ExportFormat,
    request: &ExportRequest,
    source: &ExportSource,
    gain: f32,
    part: &Path,
    control: &Control,
    lib: &Result<Sndfile, String>,
) -> Result<u64, Stop> {
    let channels = source.channels as usize;
    let out_rate = format.effective_rate(request.sample_rate);
    let expected = resampling::output_len(source.frames, source.sample_rate, out_rate);

    let title = Some(request.tags.title.as_str());
    let artist = Some(request.tags.artist.as_str());
    let wav_tags = WavTags {
        title,
        artist,
        software: Some(SOFTWARE),
    };

    // Same bytes in, same bytes out: a plain copy, then the tags.
    if format == ExportFormat::Wav32f && gain == 1.0 && out_rate == source.sample_rate {
        copy_float_wav_with_tags(&source.path, part, &wav_tags)?;
        control.done.fetch_add(source.frames, Ordering::Relaxed);
        return Ok(source.frames);
    }

    let lib_tags = sndfile::Tags {
        title,
        artist,
        software: Some(SOFTWARE),
    };
    let mut sink = match (format, format.encoding()) {
        (ExportFormat::Wav32f, _) => Sink::WavFloat(PcmWavFile::create_float(
            part,
            source.channels,
            out_rate,
            &wav_tags,
        )?),
        (_, None) => Sink::WavPcm(PcmWavFile::create(
            part,
            source.channels,
            out_rate,
            format.integer_bits().unwrap_or(24) as u16,
            &wav_tags,
        )?),
        (_, Some(encoding)) => {
            sndfile::availability(lib, encoding, out_rate, source.channels)
                .map_err(Stop::Failed)?;
            let sf = lib.as_ref().map_err(|e| Stop::Failed(e.clone()))?;
            Sink::Encoder(
                sf.create(part, encoding, out_rate, source.channels, &lib_tags)
                    .map_err(Stop::Failed)?,
            )
        }
    };
    let mut quantiser = format
        .integer_bits()
        .map(|bits| Quantiser::new(bits, request.dither, channels, format.encoding().is_some()));
    let mut converter = (out_rate != source.sample_rate)
        .then(|| SampleRateConverter::new(channels, source.sample_rate, out_rate));

    let mut gained: Vec<f32> = Vec::new();
    let mut converted: Vec<f32> = Vec::new();
    let mut ints: Vec<i32> = Vec::new();
    let mut frames_out = 0u64;
    let mut emit = |sink: &mut Sink, samples: &[f32]| -> Result<(), Stop> {
        frames_out += (samples.len() / channels) as u64;
        match sink {
            Sink::WavFloat(file) => file.append_f32(samples)?,
            Sink::WavPcm(file) => {
                let q = quantiser.as_mut().expect("integer output has a quantiser");
                q.quantise(samples, &mut ints);
                file.append_samples(&ints)?;
            }
            Sink::Encoder(writer) => match quantiser.as_mut() {
                Some(q) => {
                    q.quantise(samples, &mut ints);
                    writer
                        .write_int_left_justified(&ints)
                        .map_err(Stop::Failed)?;
                }
                None => writer.write_float(samples).map_err(Stop::Failed)?,
            },
        }
        Ok(())
    };

    let streamed = for_each_chunk(source, control, |samples| {
        gained.clear();
        gained.extend(samples.iter().map(|&s| s * gain));
        match converter.as_mut() {
            Some(c) => {
                converted.clear();
                c.push(&gained, &mut converted);
                emit(&mut sink, &converted)?;
            }
            None => emit(&mut sink, &gained)?,
        }
        control
            .done
            .fetch_add((samples.len() / channels) as u64, Ordering::Relaxed);
        Ok(())
    });
    let finished = streamed.and_then(|()| {
        if let Some(c) = converter.as_mut() {
            converted.clear();
            c.finish(&mut converted);
            emit(&mut sink, &converted)?;
        }
        Ok(())
    });
    // On an error the sink drops here, closing the file; the caller deletes it.
    finished?;
    match sink {
        Sink::WavFloat(file) | Sink::WavPcm(file) => file.finish()?,
        Sink::Encoder(writer) => writer.finish().map_err(Stop::Failed)?,
    }
    if matches!(format.encoding(), Some(e) if e.is_mp3()) {
        sndfile::prepend_id3v2(part, &lib_tags)?;
    }
    debug_assert_eq!(frames_out, expected);
    Ok(frames_out)
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
