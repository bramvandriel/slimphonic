//! A SoundFont a song names that is not there: looked for in the sample libraries and download
//! folders by its fingerprint, on a worker. Not found, it is a row of the missing-plugins dialog
//! with Download, Open page and Locate…; the song plays without it and keeps the reference.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::app_missing::{LocatePicker, MissingTarget};
use crate::file_kind::{sound_font_file, sound_font_name};
use crate::one_shot::{JobPoll, OneShot, JOB_PANICKED};
use crate::online_libraries::names::{archive_kind, clean_file_name};
use crate::online_libraries::INCOMING_DIR;
use crate::web_catalog::download::{download, verify_sha256, Download};
use crate::web_catalog::manifest::GITHUB_ASSET_HOSTS;
use crate::web_catalog::tools::ToolCtx;
use crate::{soundfont, texts, SlimphonicApp};

/// The folder of the download folders a fetched SoundFont is unpacked into.
const FETCHED: &str = "Instruments";

/// Where a SoundFont came from, as its `source.json` note says.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Source {
    pub(crate) url: String,
    sha256: String,
    bytes: u64,
}

impl Source {
    pub(crate) fn parse(note: &str) -> Option<Self> {
        let note: serde_json::Value = serde_json::from_str(note).ok()?;
        Some(Self {
            url: sfz::clean_address(note["source"].as_str()?)?,
            sha256: note["archive_sha256"].as_str().unwrap_or_default().into(),
            bytes: note["archive_bytes"].as_u64().unwrap_or(0),
        })
    }

    /// The archive's file name, when the address is one of an archive of a known size: what
    /// can be downloaded and checked. Anything else is a page to open.
    pub(crate) fn archive(&self) -> Option<String> {
        let name = clean_file_name(self.url.rsplit('/').next()?);
        let direct = self.url.starts_with("https://") && self.bytes > 0;
        (direct && archive_kind(&name).is_some()).then_some(name)
    }

    fn host(&self) -> &str {
        let rest = self.url.split_once("://").map_or("", |(_, rest)| rest);
        rest.split('/').next().unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GoneState {
    Searching,
    NotFound,
    Downloading,
    Failed(String),
    Back,
}

/// One SoundFont a player asks for and does not find.
pub(crate) struct Gone {
    pub(crate) track: u64,
    /// As the player asks for it.
    pub(crate) path: PathBuf,
    /// The preset of an `.sf2`.
    preset: Option<u32>,
    pub(crate) size: u64,
    fingerprint: String,
    pub(crate) source: Option<Source>,
    pub(crate) state: GoneState,
}

type Found = Result<Option<PathBuf>, String>;

/// The SoundFonts the open song lacks, and the searches and downloads that run.
#[derive(Default)]
pub(crate) struct GoneSoundFonts {
    pub(crate) list: Vec<Gone>,
    jobs: Vec<(u64, OneShot<Found>)>,
    /// Ends a download's `curl` when the list goes.
    cancel: Arc<AtomicBool>,
}

impl Drop for GoneSoundFonts {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// The SoundFont of `fingerprint` under `roots`, one of the old file's name before any other.
fn search(roots: &[PathBuf], name: &std::ffi::OsStr, fingerprint: &str) -> Option<PathBuf> {
    let mut renamed = None;
    for root in roots {
        for (path, font) in crate::ui::sound_fonts_under(root) {
            if font.fingerprint != fingerprint {
                continue;
            }
            if path.file_name() == Some(name) {
                return Some(path);
            }
            renamed.get_or_insert(path);
        }
    }
    renamed
}

/// Downloads the archive of `source`, checks it, unpacks it below `root` and looks in it.
fn fetch(
    source: &Source,
    root: &Path,
    cancel: Arc<AtomicBool>,
    name: &std::ffi::OsStr,
    fingerprint: &str,
) -> Found {
    let archive = source.archive().ok_or("it has no address to download")?;
    let incoming = root.join(INCOMING_DIR);
    std::fs::create_dir_all(&incoming).map_err(|e| e.to_string())?;
    let zip = incoming.join(archive);
    let host = source.host();
    let hosts = [host];
    let request = Download {
        url: &source.url,
        dest: &zip,
        size_bytes: source.bytes,
        hosts: match host {
            "github.com" => &GITHUB_ASSET_HOSTS,
            _ => &hosts,
        },
    };
    let ctx = ToolCtx::new(cancel);
    download(&ctx, &request, &|_| crate::gui_wake::wake()).map_err(|e| e.to_string())?;
    if !source.sha256.is_empty() {
        verify_sha256(&zip, &source.sha256, false)?;
    }
    let folder = crate::app_online_libraries::unpack_pack(
        &zip,
        &root.join(FETCHED),
        &incoming,
        &source.url,
        host,
    )?;
    match search(&[folder], name, fingerprint) {
        Some(found) => Ok(Some(found)),
        None => Err("the download does not hold it".to_string()),
    }
}

impl SlimphonicApp {
    /// Each frame: a player whose file is not there is looked for, and what a search or a
    /// download found is loaded.
    pub(crate) fn poll_gone_sound_fonts(&mut self) {
        let mut sought = Vec::new();
        for track in &self.tracks {
            let Some(info) = soundfont::info(&track.track) else {
                continue;
            };
            let lost = info.loading.is_none()
                && info.error.is_some()
                && !info.fingerprint.is_empty()
                && !sound_font_file(&info.path).exists();
            let seen = |g: &Gone| g.track == track.id && g.path == info.path;
            if lost && !self.dialogs.gone.list.iter().any(seen) {
                sought.push(Gone {
                    track: track.id,
                    path: info.path.clone(),
                    preset: info.preset,
                    size: info.size,
                    fingerprint: info.fingerprint.clone(),
                    source: Source::parse(&info.note),
                    state: GoneState::Searching,
                });
            }
        }
        for gone in sought {
            let mut roots: Vec<PathBuf> = (crate::settings::load_sample_libraries().into_iter())
                .map(|lib| lib.path)
                .collect();
            roots.push(self.online().download_root.clone());
            let name = sound_font_file(&gone.path).file_name().unwrap_or_default();
            let (name, print) = (name.to_os_string(), gone.fingerprint.clone());
            let job = move || Ok(search(&roots, &name, &print));
            self.run_gone_job(gone.track, "sound-font-search", job);
            let list = &mut self.dialogs.gone.list;
            list.retain(|g| g.track != gone.track);
            list.push(gone);
        }
        self.take_gone_jobs();
    }

    fn run_gone_job(
        &mut self,
        track: u64,
        name: &str,
        job: impl FnOnce() -> Found + Send + 'static,
    ) {
        match OneShot::spawn(name, job) {
            Ok(job) => self.dialogs.gone.jobs.push((track, job)),
            Err(why) => self.status.error(why),
        }
    }

    fn take_gone_jobs(&mut self) {
        let mut done = Vec::new();
        self.dialogs.gone.jobs.retain(|(track, job)| {
            let found = match job.poll() {
                JobPoll::Pending => return true,
                JobPoll::Done(found) => found,
                JobPoll::Lost => Err(JOB_PANICKED.to_string()),
            };
            done.push((*track, found));
            false
        });
        for (track, found) in done {
            let state = match found {
                Ok(Some(file)) => {
                    let folder = file.parent().unwrap_or(&file).display().to_string();
                    if let Some(name) = self.load_gone(track, &file) {
                        let said =
                            texts::fill("soundfont.found", &[("name", &name), ("folder", &folder)]);
                        self.status.info(said);
                    }
                    continue;
                }
                Ok(None) => GoneState::NotFound,
                Err(why) => GoneState::Failed(why),
            };
            if let Some(gone) = self.gone_mut(track) {
                gone.state = state;
                self.show_missing_dialog();
            }
        }
    }

    fn gone_mut(&mut self, track: u64) -> Option<&mut Gone> {
        self.dialogs.gone.list.iter_mut().find(|g| g.track == track)
    }

    /// Loads `file` into the player that lacked its SoundFont; the old name when it did.
    fn load_gone(&mut self, track: u64, file: &Path) -> Option<String> {
        let gone = self.gone_mut(track)?;
        let (name, preset) = (sound_font_name(&gone.path), gone.preset);
        gone.state = GoneState::Back;
        let handle = &self.tracks.iter().find(|t| t.id == track)?.track;
        let path = preset.map_or_else(|| file.to_path_buf(), |n| soundfont::preset_in(file, n));
        match soundfont::load(handle, &path) {
            Ok(()) => Some(name),
            Err(why) => {
                self.status.error(why);
                None
            }
        }
    }

    /// The dialog's Download: into the download folders, then into the player.
    pub(crate) fn download_gone_sound_font(&mut self, track: u64) {
        let root = self.online().download_root.clone();
        let cancel = self.dialogs.gone.cancel.clone();
        let Some(gone) = self.gone_mut(track) else {
            return;
        };
        let Some(source) = gone.source.clone() else {
            return;
        };
        gone.state = GoneState::Downloading;
        let name = sound_font_file(&gone.path).file_name().unwrap_or_default();
        let (name, print) = (name.to_os_string(), gone.fingerprint.clone());
        let job = move || fetch(&source, &root, cancel, &name, &print);
        self.run_gone_job(track, "sound-font-download", job);
    }

    /// The name and track of the SoundFont that `target`'s player lacks.
    pub(crate) fn gone_sound_font(&self, target: MissingTarget) -> Option<(String, u64)> {
        let MissingTarget::Instrument(track) = target else {
            return None;
        };
        let gone = self.dialogs.gone.list.iter().find(|g| g.track == track)?;
        (gone.state != GoneState::Back).then(|| (sound_font_name(&gone.path), track))
    }

    /// The dialog's Locate…: the folder browser, from the nearest folder that is still there.
    pub(crate) fn ask_for_sound_font(&mut self, track: u64) {
        let Some(gone) = self.dialogs.gone.list.iter().find(|g| g.track == track) else {
            return;
        };
        let start = sound_font_file(&gone.path)
            .ancestors()
            .find(|dir| dir.is_dir())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        self.missing_dialogs.locate = Some(LocatePicker {
            target: MissingTarget::Instrument(track),
            dir: start,
            refused: None,
        });
    }

    /// The file picked by Locate…: the SoundFont itself, or one of its name with other
    /// content, which only a pick takes, and the Status bar says so.
    pub(crate) fn locate_gone_sound_font(&mut self, track: u64, file: &Path) -> Result<(), String> {
        let gone = self.gone_mut(track).ok_or("It is no longer missing.")?;
        let wanted = sound_font_file(&gone.path);
        let same_name = wanted.file_name() == file.file_name();
        let name = sound_font_name(wanted);
        let fingerprint = gone.fingerprint.clone();
        let picked = crate::plugin_file_drop::file_name(file);
        let same = crate::ui::read_sound_font(file)?.fingerprint == fingerprint;
        if !same && !same_name {
            return Err(texts::fill(
                "soundfont.locate_refused",
                &[("file", &picked), ("name", &name)],
            ));
        }
        self.load_gone(track, file);
        if !same {
            let said = texts::fill("soundfont.other_content", &[("name", &name)]);
            self.status.warn(said);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "soundfont_missing_tests.rs"]
mod tests;
