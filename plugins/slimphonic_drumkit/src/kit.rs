//! What the pads play, the main thread's side: the kit's `.sfz`, each pad's key, source and
//! name, what is missing, the load that follows every change and `com.slimphonic.drumkit.kit`.

use super::*;
use region_engine::Region;
use region_loader::Request;
use std::ffi::{c_char, CStr};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

/// Where a pad's sound comes from.
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) enum Source {
    #[default]
    Empty,
    /// The `.sfz`'s regions of the pad's key.
    Kit,
    File(String),
}

#[derive(Clone, Default)]
pub(crate) struct Pad {
    pub(crate) key: Option<u8>,
    pub(crate) source: Source,
    /// The name the user or the kit gave it; empty shows the sound's.
    pub(crate) name: String,
}

/// A pad's files, worked out once per change.
#[derive(Default)]
struct Found {
    /// The sound it plays first.
    path: Option<String>,
    /// The first of its files that is not there or cannot be read.
    missing: Option<String>,
}

pub(crate) struct Kit {
    /// Empty: none.
    pub(crate) sfz: String,
    /// What the `.sfz` is known by when it is gone, as it was last read: its fingerprint,
    /// size on disk and `source.json`'s text.
    pub(crate) known: (String, u64, String),
    /// Counts the changes of what `describe` says.
    revision: u32,
    pub(crate) pads: Vec<Pad>, // len == MAX_PADS
    /// The `.sfz` as last read; `None` without one, or when it is lost or cannot be parsed.
    needs: Option<sfz::Needs>,
    /// The sounds the latest load could not read, as it names them.
    unread: Vec<String>,
    /// Why the latest load failed; empty otherwise.
    error: String,
    found: Vec<Found>,
    /// Every pad with a key and a name, in pad order: what `clap.note-name` reports.
    pub(crate) named: Vec<(u8, String)>,
}

impl Default for Kit {
    fn default() -> Self {
        let pads = (0..MAX_PADS).map(|pad| Pad {
            key: default_key(pad),
            ..Pad::default()
        });
        Kit {
            sfz: String::new(),
            known: (String::new(), 0, String::new()),
            revision: 0,
            pads: pads.collect(),
            needs: None,
            unread: Vec::new(),
            error: String::new(),
            found: Vec::new(),
            named: Vec::new(),
        }
    }
}

/// Pad `pad`'s key on a fresh kit: 36 + pad for the panel's pads, none for the rest.
pub(crate) fn default_key(pad: usize) -> Option<u8> {
    (pad < PAD_COUNT).then(|| FIRST_PAD_NOTE + pad as u8)
}

impl Kit {
    /// Puts pad `pad` on `key`, taking the key from any pad that had it.
    fn take_key(&mut self, pad: usize, key: Option<u8>) {
        for other in &mut self.pads {
            if key.is_some() && other.key == key {
                other.key = None;
            }
        }
        self.pads[pad].key = key;
    }

    /// Gives pad `pad` a key when it has none, so it plays: 36 + its index when no pad holds
    /// that key (empty pads included), else the next free key above, else (a pad past key 127)
    /// the nearest free key below.
    fn key_a_keyless_pad(&mut self, pad: usize) {
        if self.pads[pad].key.is_some() {
            return;
        }
        let first = FIRST_PAD_NOTE as usize + pad;
        let free = |key: &usize| self.pads.iter().all(|p| p.key != Some(*key as u8));
        let key = (first..128)
            .find(free)
            .or_else(|| (0..first.min(128)).rev().find(free));
        self.pads[pad].key = key.map(|k| k as u8);
    }

    /// Sets one pad; `key` `None` keeps the key it has.
    pub(crate) fn set(&mut self, pad: usize, new: Pad) {
        if new.key.is_some() {
            self.take_key(pad, new.key);
        }
        self.pads[pad].source = new.source;
        self.pads[pad].name = new.name;
        if self.pads[pad].source != Source::Empty {
            self.key_a_keyless_pad(pad);
        }
    }

    /// Drops the `.sfz` when no pad plays it.
    fn drop_unused(&mut self) {
        if self.pads.iter().all(|p| p.source != Source::Kit) {
            self.sfz.clear();
            self.known = Default::default();
            self.needs = None;
            self.error.clear();
        }
    }

    /// After a change of pads: what the latest load found is old news.
    pub(crate) fn edited(&mut self) {
        self.drop_unused();
        self.unread.clear();
        self.revision = self.revision.wrapping_add(1);
        self.index();
    }

    /// Puts a saved state's `.sfz` and pads in, a key on two pads going to the later one.
    /// True when what plays is what this asks for and none of it is missing or failed.
    pub(crate) fn restore(&mut self, sfz: String, pads: Vec<Pad>) -> bool {
        let old_sfz = std::mem::replace(&mut self.sfz, sfz);
        let old = std::mem::replace(&mut self.pads, vec![Pad::default(); MAX_PADS]);
        for (at, mut pad) in pads.into_iter().enumerate() {
            let key = pad.key.take();
            self.pads[at] = pad;
            self.take_key(at, key);
        }
        let sounds =
            |pads: &[Pad]| -> Vec<_> { pads.iter().map(|p| (p.key, p.source.clone())).collect() };
        old_sfz == self.sfz
            && sounds(&old) == sounds(&self.pads)
            && self.error.is_empty()
            && self.found.iter().all(|found| found.missing.is_none())
    }

    /// Reads the `.sfz` anew.
    pub(crate) fn read(&mut self) {
        self.drop_unused();
        self.error.clear();
        self.needs = None;
        if !self.sfz.is_empty() {
            let path = Path::new(&self.sfz);
            match sfz::needs(path, None, audio_decode::AUDIO_EXTENSIONS) {
                Ok(needs) => {
                    let files = needs.texts.iter().chain(&needs.sounds);
                    let size = files.map(|f| f.size).sum();
                    let note = sfz::source_note(path).unwrap_or_default();
                    self.known = (needs.fingerprint.clone(), size, note);
                    self.needs = Some(needs);
                }
                Err(why) => self.error = why,
            }
        }
        self.edited();
    }

    /// Each pad's files and the names, from what was read and what a load found.
    pub(crate) fn index(&mut self) {
        self.found = self.pads.iter().map(|pad| self.find(pad)).collect();
        let named = self
            .pads
            .iter()
            .zip(&self.found)
            .filter_map(|(pad, found)| {
                let name = if !pad.name.is_empty() {
                    pad.name.clone()
                } else {
                    // A lost `.sfz` names no pad.
                    let lost = found.missing.as_ref().filter(|p| **p != self.sfz);
                    sample_display_name(found.path.as_ref().or(lost)?)
                };
                Some((pad.key?, name))
            });
        self.named = named.collect();
    }

    fn find(&self, pad: &Pad) -> Found {
        match &pad.source {
            Source::Empty => Found::default(),
            Source::File(path) => Found {
                path: Some(path.clone()),
                missing: (!Path::new(path).is_file() || self.unread.contains(path))
                    .then(|| path.clone()),
            },
            Source::Kit => {
                let Some(needs) = &self.needs else {
                    return Found {
                        path: None,
                        missing: (!self.sfz.is_empty()).then(|| self.sfz.clone()),
                    };
                };
                let mut found = Found::default();
                let key = pad.key.map(i32::from);
                let regions = needs
                    .instrument
                    .regions
                    .iter()
                    .filter(|r| r.plays_at_start() && key.is_some_and(|key| r.covers_key(key)));
                for name in regions.map(|r| &r.sample).filter(|s| !s.is_empty()) {
                    let file = needs.files.get(name);
                    let shown = |path: &PathBuf| path.display().to_string();
                    found.path = found.path.or_else(|| file.map(shown));
                    let gone = file.is_none() && !name.starts_with('*');
                    if gone || self.unread.contains(name) {
                        let beside = || Path::new(&self.sfz).with_file_name(name);
                        let path = shown(&file.cloned().unwrap_or_else(beside));
                        found.missing = found.missing.or(Some(path));
                    }
                }
                found
            }
        }
    }
}

impl Shared {
    pub(crate) fn kit(&self) -> std::sync::MutexGuard<'_, Kit> {
        self.kit.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Loads what `kit` asks for in the background, and tells the audio thread's chokes which
    /// pad each key is.
    pub(crate) fn load(&self, kit: &Kit, host: *const ClapHost) {
        for (key, slot) in self.key_pads.iter().enumerate() {
            let pad = kit.pads.iter().position(|p| p.key == Some(key as u8));
            slot.store(pad.map_or(NO_PAD, |p| p as u8), Ordering::Relaxed);
        }
        let mut keys = Vec::new();
        let mut pad_of = [0u8; 128];
        let mut files = Vec::new();
        let mut file_pads = Vec::new();
        for (pad, p) in kit.pads.iter().enumerate() {
            match (&p.source, p.key) {
                (Source::Kit, Some(key)) if kit.needs.is_some() => {
                    keys.push(key);
                    pad_of[usize::from(key)] = pad as u8;
                }
                (Source::File(path), key) => {
                    files.push(PathBuf::from(path));
                    file_pads.push((pad as u8, key));
                }
                _ => {}
            }
        }
        let request = Request {
            instrument: (!keys.is_empty()).then(|| (PathBuf::from(&kit.sfz), 0)),
            files,
            silence_allowed: true,
        };
        let edit = move |regions: &mut Vec<Region>, _: Option<&sfz::SfzInstrument>| {
            let first_file = regions.len() - file_pads.len();
            let (kit, single) = regions.split_at_mut(first_file);
            // Each on one key, its pad's; a region that plays nothing has none.
            for region in kit.iter_mut().filter(|r| !r.keys.is_empty()) {
                region.part = pad_of[usize::from(*region.keys.start() & 127)];
            }
            for (region, (pad, key)) in single.iter_mut().zip(file_pads) {
                region.part = pad;
                region.keys = key.map_or(RangeInclusive::new(1, 0), |k| k..=k);
                (region.sustain, region.sostenuto) = (false, false);
            }
        };
        self.loader.start(
            request,
            move |instrument| sfz::keep_kit_keys(instrument, &keys),
            edit,
            // SAFETY: `destroy` joins the loader.
            unsafe { Loader::wake_host(host) },
        );
    }
}

/// Takes in what the latest load found, once its sounds are in (a failed load at once).
pub(crate) unsafe fn settle(plugin: *const ClapPlugin) {
    let shared = Plugin::shared_of(plugin);
    // What cannot be read is known as soon as the worker has, a block taking the sounds or not.
    let mut found = shared.loader.found_latest();
    let mut kit = shared.kit();
    let taken = shared.loader.take_found();
    // The host reads the description and the error anew.
    kit.revision = kit.revision.wrapping_add(u32::from(taken.is_some()));
    match taken {
        Some(Ok(taken)) => {
            found = Some(taken);
            // An earlier load's failure; a lost `.sfz` stays said.
            if kit.needs.is_some() {
                kit.error.clear();
            }
        }
        Some(Err(why)) => {
            eprintln!("Drum Kit: the sounds could not be loaded: {why}");
            kit.error = why;
        }
        None => {}
    }
    if let Some(found) = found.filter(|found| found.missing != kit.unread) {
        kit.unread = found.missing;
        kit.revision = kit.revision.wrapping_add(1);
        kit.index();
    }
}

/// After a change: the sounds asked for and the host told of the names. Unlocks before it
/// calls the host.
pub(crate) unsafe fn changed(plugin: *const ClapPlugin, kit: std::sync::MutexGuard<'_, Kit>) {
    let shared = Plugin::shared_of(plugin);
    shared.load(&kit, Plugin::host_of(plugin));
    drop(kit);
    note_names_changed(plugin);
}

/// `len` bytes of UTF-8 at `bytes`; "" for none.
unsafe fn text<'a>(bytes: *const u8, len: u32) -> Option<&'a str> {
    if len == 0 || bytes.is_null() {
        return Some("");
    }
    std::str::from_utf8(std::slice::from_raw_parts(bytes, len as usize)).ok()
}

/// One pad as the host gives it.
unsafe fn pad_of(data: &ClapDrumkitPadData) -> Option<Pad> {
    let key = match data.key {
        -1 => None,
        0..=127 => Some(data.key as u8),
        _ => return None,
    };
    let source = match data.source {
        CLAP_DRUMKIT_SOURCE_EMPTY => Source::Empty,
        CLAP_DRUMKIT_SOURCE_KIT => Source::Kit,
        CLAP_DRUMKIT_SOURCE_FILE => Source::File(text(data.path, data.path_len)?.to_string()),
        _ => return None,
    };
    let name = text(data.name, data.name_len)?.to_string();
    Some(Pad { key, source, name })
}

unsafe extern "C" fn set_kit(
    plugin: *const ClapPlugin,
    sfz: *const u8,
    sfz_len: u32,
    pads: *const ClapDrumkitPadData,
    count: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let count = count.min(CLAP_DRUMKIT_MAX_PADS) as usize;
        let given = match count {
            0 => &[],
            _ if pads.is_null() => return false,
            _ => std::slice::from_raw_parts(pads, count),
        };
        let Some(sfz) = text(sfz, sfz_len) else {
            return false;
        };
        let Some(given) = given.iter().map(|d| pad_of(d)).collect::<Option<Vec<_>>>() else {
            return false;
        };
        let shared = Plugin::shared_of(plugin);
        let mut kit = shared.kit();
        kit.sfz = sfz.to_string();
        kit.pads = vec![Pad::default(); MAX_PADS];
        for (pad, new) in given.into_iter().enumerate() {
            kit.set(pad, new);
        }
        kit.read();
        changed(plugin, kit);
        true
    })
}

unsafe extern "C" fn set_pad(
    plugin: *const ClapPlugin,
    pad: u32,
    data: *const ClapDrumkitPadData,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let new = data.as_ref().and_then(|d| pad_of(d));
        let Some(new) = new.filter(|_| (pad as usize) < MAX_PADS) else {
            return false;
        };
        let mut kit = Plugin::shared_of(plugin).kit();
        kit.set(pad as usize, new);
        // The `.sfz` is not read anew: that is a kit's worth of files for each pad.
        kit.edited();
        changed(plugin, kit);
        true
    })
}

unsafe extern "C" fn set_pad_name(
    plugin: *const ClapPlugin,
    pad: u32,
    name: *const u8,
    len: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(name) = text(name, len) else {
            return false;
        };
        let mut kit = Plugin::shared_of(plugin).kit();
        let Some(slot) = kit.pads.get_mut(pad as usize) else {
            return false;
        };
        slot.name = name.to_string();
        kit.index();
        drop(kit);
        note_names_changed(plugin);
        true
    })
}

unsafe extern "C" fn get_pad_key(plugin: *const ClapPlugin, pad: u32) -> i32 {
    clap_abi::ffi_guard(-1, || {
        let kit = Plugin::shared_of(plugin).kit();
        let key = kit.pads.get(pad as usize).and_then(|p| p.key);
        key.map_or(-1, i32::from)
    })
}

unsafe extern "C" fn get_pad_source(plugin: *const ClapPlugin, pad: u32) -> u32 {
    clap_abi::ffi_guard(CLAP_DRUMKIT_SOURCE_EMPTY, || {
        let kit = Plugin::shared_of(plugin).kit();
        match kit.pads.get(pad as usize).map(|p| &p.source) {
            Some(Source::Kit) => CLAP_DRUMKIT_SOURCE_KIT,
            Some(Source::File(_)) => CLAP_DRUMKIT_SOURCE_FILE,
            _ => CLAP_DRUMKIT_SOURCE_EMPTY,
        }
    })
}

/// Copies `path` out as the extension's paths go: up to `capacity` bytes, its length back.
unsafe fn copy_out(path: Option<&str>, out: *mut u8, capacity: u32) -> u32 {
    let path = path.unwrap_or("");
    if !out.is_null() {
        let n = path.len().min(capacity as usize);
        std::ptr::copy_nonoverlapping(path.as_ptr(), out, n);
    }
    path.len() as u32
}

unsafe extern "C" fn get_pad_path(
    plugin: *const ClapPlugin,
    pad: u32,
    out: *mut u8,
    capacity: u32,
) -> u32 {
    clap_abi::ffi_guard(0, || {
        let kit = Plugin::shared_of(plugin).kit();
        let found = kit.found.get(pad as usize);
        copy_out(found.and_then(|f| f.path.as_deref()), out, capacity)
    })
}

unsafe extern "C" fn get_unloaded_path(
    plugin: *const ClapPlugin,
    pad: u32,
    out: *mut u8,
    capacity: u32,
) -> u32 {
    clap_abi::ffi_guard(0, || {
        // What the worker has just found counts at once.
        settle(plugin);
        let kit = Plugin::shared_of(plugin).kit();
        let found = kit.found.get(pad as usize);
        copy_out(found.and_then(|f| f.missing.as_deref()), out, capacity)
    })
}

unsafe extern "C" fn set_kit_path(plugin: *const ClapPlugin, sfz: *const u8, len: u32) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(sfz) = text(sfz, len).filter(|p| !p.is_empty()) else {
            return false;
        };
        let mut kit = Plugin::shared_of(plugin).kit();
        kit.sfz = sfz.to_string();
        kit.read();
        changed(plugin, kit);
        true
    })
}

unsafe extern "C" fn file_moved(
    plugin: *const ClapPlugin,
    from: *const c_char,
    to: *const c_char,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let (Ok(from), Ok(to)) = (CStr::from_ptr(from).to_str(), CStr::from_ptr(to).to_str())
        else {
            return false;
        };
        let shared = Plugin::shared_of(plugin);
        let mut kit = shared.kit();
        let mut named = kit.sfz == from;
        if named {
            kit.sfz = to.to_string();
        }
        for pad in &mut kit.pads {
            if matches!(&pad.source, Source::File(path) if path == from) {
                pad.source = Source::File(to.to_string());
                named = true;
            }
        }
        if named {
            // No load: the sounds are the ones that play. One still running reads the old
            // place, so it starts over.
            kit.read();
            if shared.loader.loading() {
                changed(plugin, kit);
            }
        }
        named
    })
}

unsafe extern "C" fn status(plugin: *const ClapPlugin, out: *mut ClapSoundfontStatus) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(out) = out.as_mut() else {
            return false;
        };
        settle(plugin);
        let shared = Plugin::shared_of(plugin);
        out.loading = shared.loader.loading();
        let job = shared.loader.job();
        out.done = job.progress.done.load(Ordering::Relaxed);
        out.total = job.progress.total.load(Ordering::Relaxed);
        (out.memory, out.pending, out.switch) = (0, false, -1);
        let kit = shared.kit();
        out.revision = kit.revision;
        write_c_string(&mut out.error, &kit.error);
        true
    })
}

unsafe extern "C" fn describe(plugin: *const ClapPlugin, out: *mut u8, capacity: u32) -> u32 {
    clap_abi::ffi_guard(0, || {
        let kit = Plugin::shared_of(plugin).kit();
        let line = |s: &str| s.replace(['\n', '\r'], " ");
        let (fingerprint, size, note) = &kit.known;
        let mut text = format!(
            "p {}\ni {fingerprint} {size}\no {}\n",
            line(&kit.sfz),
            line(note)
        );
        // Every sound that is gone or unreadable, as the file it is.
        for name in &kit.unread {
            let file = kit.needs.as_ref().and_then(|n| n.files.get(name)).cloned();
            let file = file.unwrap_or_else(|| Path::new(&kit.sfz).with_file_name(name));
            text += &format!("m {}\n", line(&file.display().to_string()));
        }
        if !out.is_null() && text.len() <= capacity as usize {
            std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
        }
        text.len() as u32
    })
}

pub(crate) static DRUMKIT_EXT: ClapPluginDrumkit = ClapPluginDrumkit {
    set_kit,
    set_pad,
    set_pad_name,
    get_pad_key,
    get_pad_source,
    get_pad_path,
    get_unloaded_path,
    set_kit_path,
    status,
    describe,
    file_moved,
};
