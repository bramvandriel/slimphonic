//! A SoundFont a song names that is not there: looked for in the sample libraries and download
//! folders by its fingerprint, on a worker. Not found, it is a row of the missing-plugins dialog
//! with Download, Open page and Locate…; the song plays without it and keeps the reference.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::app_missing::MissingTarget;
use crate::file_kind::{has_extension, is_sound_font, sound_font_file, sound_font_name};
use crate::one_shot::{JobPoll, OneShot, JOB_PANICKED};
use crate::online_libraries::names::{archive_kind, archive_stem, clean_file_name};
use crate::online_libraries::INCOMING_DIR;
use crate::project::pieces::PieceName;
use crate::web_catalog::archive::MAX_TOTAL_BYTES;
use crate::web_catalog::download::{download, verify_sha256, Download};
use crate::web_catalog::install::LockFile;
use crate::web_catalog::tools::ToolCtx;
use crate::{soundfont, texts, SlimphonicApp};

/// The folder of the download folders a fetched SoundFont is unpacked into.
const FETCHED: &str = "Instruments";

/// Where a SoundFont came from, as its `source.json` note says.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Source {
    pub(crate) url: String,
    sha256: String,
    pub(crate) bytes: u64,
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

    /// The name the archive is saved as, its hash in it, when the address is an https one of
    /// an archive whose size and SHA-256 are known: what can be downloaded and checked.
    /// Anything else is a page to open.
    pub(crate) fn archive(&self) -> Option<String> {
        let name = clean_file_name(self.url.rsplit('/').next()?);
        let hashed = self.sha256.len() == 64 && self.sha256.bytes().all(|b| b.is_ascii_hexdigit());
        let direct = self.url.starts_with("https://")
            && (1..=MAX_TOTAL_BYTES).contains(&self.bytes)
            && archive_kind(&name).is_some();
        if !(direct && hashed) {
            return None;
        }
        let stem = archive_stem(&name);
        let ext = name.strip_prefix(&stem)?;
        Some(format!("{stem}-{}{ext}", &self.sha256[..8]))
    }

    pub(crate) fn host(&self) -> &str {
        let rest = self.url.split_once("://").map_or("", |(_, rest)| rest);
        rest.split('/').next().unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GoneState {
    /// To be looked for by the next search.
    Wanted,
    Searching,
    NotFound,
    Downloading,
    Failed(String),
    Back,
}

/// What a search looks for.
#[derive(Clone)]
struct Wanted {
    name: OsString,
    fingerprint: String,
    /// What it takes on disk: an `.sf2`'s length.
    size: u64,
}

/// One SoundFont a player asks for and does not find.
pub(crate) struct Gone {
    pub(crate) track: u64,
    /// As the player asks for it.
    pub(crate) path: PathBuf,
    /// The preset of an `.sf2`.
    preset: Option<u32>,
    pub(crate) size: u64,
    /// "" for a file never read: it cannot be searched for.
    fingerprint: String,
    pub(crate) source: Option<Source>,
    pub(crate) state: GoneState,
    download: Option<OneShot<Result<PathBuf, String>>>,
}

impl Gone {
    fn wanted(&self) -> Wanted {
        let name = sound_font_file(&self.path).file_name().unwrap_or_default();
        Wanted {
            name: name.to_os_string(),
            fingerprint: self.fingerprint.clone(),
            size: self.size,
        }
    }
}

/// What one search found, per track and path asked for.
type Searched = Vec<(u64, PathBuf, Option<PathBuf>)>;

/// The SoundFonts the open song lacks, and the search that runs.
#[derive(Default)]
pub(crate) struct GoneSoundFonts {
    pub(crate) list: Vec<Gone>,
    search: Option<OneShot<Searched>>,
    /// Ends a download's `curl` when the list goes.
    cancel: Arc<AtomicBool>,
}

impl Drop for GoneSoundFonts {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// The SoundFont of `wanted` among `files`, those of the old file's name looked at first.
fn find(files: &[PathBuf], wanted: &Wanted) -> Option<PathBuf> {
    let named = |p: &&PathBuf| p.file_name() == Some(&wanted.name);
    let others = files.iter().filter(|p| !named(p));
    let mut ordered = files.iter().filter(named).chain(others);
    let found = ordered.find(|path| {
        // An `.sf2` of another length is another one, without reading it.
        let sized = !has_extension(path, &["sf2"])
            || std::fs::metadata(path).is_ok_and(|m| m.len() == wanted.size);
        sized && crate::ui::read_sound_font(path).is_ok_and(|f| f.fingerprint == wanted.fingerprint)
    });
    found.cloned()
}

fn files_under(roots: &[PathBuf]) -> Vec<PathBuf> {
    let files = roots.iter().flat_map(|root| crate::ui::files_under(root));
    files.filter(|path| is_sound_font(path)).collect()
}

/// Downloads the archive of `source`, checks it and unpacks it below `root`, unless it is
/// there already; the folder that holds `wanted`.
fn fetch(source: &Source, root: &Path, ctx: ToolCtx, wanted: &Wanted) -> Result<PathBuf, String> {
    let archive = source.archive().ok_or("it has no address to download")?;
    let fetched = root.join(FETCHED);
    let mut folder = fetched.join(archive_stem(&archive));
    if !folder.is_dir() {
        let incoming = root.join(INCOMING_DIR);
        std::fs::create_dir_all(&incoming).map_err(|e| e.to_string())?;
        // One at a time, across windows too.
        let _lock = LockFile::acquire(&incoming, FETCHED).map_err(|e| e.to_string())?;
        let zip = incoming.join(archive);
        let request = Download {
            url: &source.url,
            dest: &zip,
            size_bytes: source.bytes,
            // Any https host: the hash says whether it is the right file.
            hosts: &[],
        };
        // The size is the song's here, not a catalogue's.
        download(&ctx, &request, &|_| crate::gui_wake::wake())
            .map_err(|e| e.to_string().replace("the catalogue", "the song"))?;
        verify_sha256(&zip, &source.sha256, false)?;
        let host = source.host();
        folder =
            crate::app_online_libraries::unpack_pack(&zip, &fetched, &incoming, &source.url, host)?;
    }
    let files = files_under(std::slice::from_ref(&folder));
    match find(&files, wanted) {
        Some(_) => Ok(folder),
        None => Err("the download does not hold it".to_string()),
    }
}

impl SlimphonicApp {
    /// Whether the player of `track` still asks for `path` and does not have it.
    pub(crate) fn lacks(&self, track: u64, path: &Path) -> bool {
        let track = self.tracks.iter().find(|t| t.id == track);
        let info = track.and_then(|t| soundfont::info(&t.track));
        info.is_some_and(|i| i.path == path && i.loading.is_none() && i.error.is_some())
    }

    /// Each frame: a player whose file is not there is looked for, and what a search or a
    /// download found is loaded.
    pub(crate) fn poll_gone_sound_fonts(&mut self) {
        let mut new = Vec::new();
        for track in &self.tracks {
            let Some(info) = soundfont::info(&track.track) else {
                continue;
            };
            let seen = |g: &Gone| g.track == track.id && g.path == info.path;
            let lost = info.loading.is_none()
                && info.error.is_some()
                && !self.dialogs.gone.list.iter().any(seen)
                && !sound_font_file(&info.path).exists();
            if lost {
                new.push(Gone {
                    track: track.id,
                    path: info.path.clone(),
                    preset: info.preset,
                    size: info.size,
                    fingerprint: info.fingerprint.clone(),
                    source: Source::parse(&info.note),
                    state: match info.fingerprint.is_empty() {
                        true => GoneState::NotFound,
                        false => GoneState::Wanted,
                    },
                    download: None,
                });
            }
        }
        for gone in new {
            if gone.state == GoneState::NotFound {
                self.dialogs.missing_plugins.get_or_insert_default();
            }
            let list = &mut self.dialogs.gone.list;
            list.retain(|g| g.track != gone.track);
            list.push(gone);
        }
        self.start_sound_font_search();
        self.take_sound_font_search();
        self.take_sound_font_downloads();
    }

    fn start_sound_font_search(&mut self) {
        let gone = &mut self.dialogs.gone;
        if gone.search.is_some() {
            return;
        }
        let wanted: Vec<(u64, PathBuf, Wanted)> = (gone.list.iter_mut())
            .filter(|g| g.state == GoneState::Wanted)
            .map(|g| {
                g.state = GoneState::Searching;
                (g.track, g.path.clone(), g.wanted())
            })
            .collect();
        if wanted.is_empty() {
            return;
        }
        let libraries = crate::settings::load_sample_libraries().into_iter();
        let mut roots: Vec<PathBuf> = libraries.map(|lib| lib.path).collect();
        roots.push(self.online().download_root.clone());
        let job = move || {
            let files = files_under(&roots);
            let found = wanted.into_iter();
            found
                .map(|(track, path, w)| (track, path, find(&files, &w)))
                .collect()
        };
        match OneShot::spawn("sound-font-search", job) {
            Ok(job) => self.dialogs.gone.search = Some(job),
            Err(why) => self.status.error(why),
        }
    }

    fn take_sound_font_search(&mut self) {
        let Some(job) = &self.dialogs.gone.search else {
            return;
        };
        let searched = match job.poll() {
            JobPoll::Pending => return,
            JobPoll::Done(searched) => searched,
            JobPoll::Lost => {
                self.status.error(JOB_PANICKED);
                Vec::new()
            }
        };
        self.dialogs.gone.search = None;
        for (track, path, found) in searched {
            match found {
                Some(file) => {
                    if let Some(name) = self.load_gone(track, &file) {
                        let folder = file.parent().unwrap_or(&file).display().to_string();
                        let said =
                            texts::fill("soundfont.found", &[("name", &name), ("folder", &folder)]);
                        self.status.info(said);
                    }
                }
                None if self.lacks(track, &path) => {
                    if let Some(gone) = self.gone_mut(track) {
                        gone.state = GoneState::NotFound;
                        self.dialogs.missing_plugins.get_or_insert_default();
                    }
                }
                None => {}
            }
        }
    }

    fn take_sound_font_downloads(&mut self) {
        let mut done = Vec::new();
        for gone in &mut self.dialogs.gone.list {
            let found = match gone.download.as_ref().map(OneShot::poll) {
                None | Some(JobPoll::Pending) => continue,
                Some(JobPoll::Done(found)) => found,
                Some(JobPoll::Lost) => Err(JOB_PANICKED.to_string()),
            };
            gone.download = None;
            done.push((gone.track, found));
        }
        for (track, found) in done {
            match found {
                // The next search finds it, and whatever else came with it.
                Ok(_) => {
                    for gone in &mut self.dialogs.gone.list {
                        let out = matches!(gone.state, GoneState::NotFound | GoneState::Failed(_));
                        if gone.track == track || out && !gone.fingerprint.is_empty() {
                            gone.state = GoneState::Wanted;
                        }
                    }
                }
                Err(why) => {
                    if let Some(gone) = self.gone_mut(track) {
                        gone.state = GoneState::Failed(why);
                    }
                }
            }
        }
    }

    fn gone_mut(&mut self, track: u64) -> Option<&mut Gone> {
        self.dialogs.gone.list.iter_mut().find(|g| g.track == track)
    }

    /// Loads `file` into the player that lacks its SoundFont, its knobs staying as the song
    /// has them; the old name when it did.
    fn load_gone(&mut self, track: u64, file: &Path) -> Option<String> {
        let gone = self.dialogs.gone.list.iter().find(|g| g.track == track)?;
        let (asked, preset) = (gone.path.clone(), gone.preset);
        if !self.lacks(track, &asked) || self.refuse_if_held(PieceName::Sound(track)) {
            return None;
        }
        let idx = self.tracks.iter().position(|t| t.id == track)?;
        let path = preset.map_or_else(|| file.to_path_buf(), |n| soundfont::preset_in(file, n));
        if let Err(why) = soundfont::relocate(&self.tracks[idx].track, &path) {
            self.status.error(why);
            return None;
        }
        soundfont::rename_bar(&self.tracks[idx], &path);
        self.gone_mut(track)?.state = GoneState::Back;
        Some(sound_font_name(&asked))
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
        let wanted = gone.wanted();
        let job = move || fetch(&source, &root, ToolCtx::new(cancel), &wanted);
        match OneShot::spawn("sound-font-download", job) {
            Ok(job) => {
                gone.state = GoneState::Downloading;
                gone.download = Some(job);
            }
            Err(why) => self.status.error(why),
        }
    }

    /// The name of the SoundFont that `target`'s player lacks.
    pub(crate) fn gone_sound_font(&self, target: MissingTarget) -> Option<String> {
        let MissingTarget::Instrument(track) = target else {
            return None;
        };
        let gone = self.dialogs.gone.list.iter().find(|g| g.track == track)?;
        self.lacks(track, &gone.path)
            .then(|| sound_font_name(&gone.path))
    }

    /// The dialog's Locate…: the folder browser, from the nearest folder that is still there.
    pub(crate) fn ask_for_sound_font(&mut self, track: u64) {
        let Some(gone) = self.dialogs.gone.list.iter().find(|g| g.track == track) else {
            return;
        };
        let path = sound_font_file(&gone.path).to_path_buf();
        self.open_locate(MissingTarget::Instrument(track), &path);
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
        let read = crate::ui::read_sound_font(file)?.fingerprint.clone();
        if read != fingerprint && !same_name {
            return Err(texts::fill(
                "soundfont.locate_refused",
                &[("file", &picked), ("name", &name)],
            ));
        }
        let loaded = self.load_gone(track, file).is_some();
        if loaded && !fingerprint.is_empty() && read != fingerprint {
            let said = texts::fill("soundfont.other_content", &[("name", &name)]);
            self.status.warn(said);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "soundfont_missing_tests.rs"]
mod tests;
