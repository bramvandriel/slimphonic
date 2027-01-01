//! The SoundFont Player seen from the app: picking a file and what the player says about itself,
//! through `com.slimphonic.soundfont` (`ClapMainThread`), what the Status bar says of a load and
//! whether one is still running. Its knobs are ordinary parameters.

use crate::audio::TrackHandle;
use crate::effects::EffectControl;
use crate::file_kind::{is_sound_font, sf2_preset, sound_font_file, sound_font_name};
use crate::lock::LockIgnorePoison;
use crate::parameters::{ParameterId, ParameterOwner};
use crate::plugin_source::PluginSource;
use crate::project::pieces::PieceName;
use crate::ui::preset_ui::{BarSnapshot, PresetHost};
use crate::{SlimphonicApp, Track};
use clap_abi::ClapSoundfontStatus;
use std::ffi::{c_char, CStr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a SoundFont Player says about itself, read by its panel once per frame.
#[derive(Debug, Default)]
pub(crate) struct SoundfontInfo {
    /// The file asked for, "" with none.
    pub path: PathBuf,
    /// 0 to 1 while a load runs.
    pub loading: Option<f32>,
    pub error: Option<String>,
    /// What its sounds take in memory, in bytes.
    pub memory: u64,
    pub missing: Vec<String>,
    /// Opcodes not played, with how many regions use each.
    pub unsupported: Vec<(String, u32)>,
    /// Key switches in key order, with the file's name for each ("" when it gives none).
    pub switches: Vec<(u8, String)>,
    /// The one in force.
    pub switch: Option<u8>,
    /// The playable keys, as `ClapPluginKeyRange` gives them.
    pub keys: [u64; 2],
    /// The controllers the file uses without naming them.
    pub unnamed: Vec<u8>,
    /// The preset of an `.sf2`.
    pub preset: Option<u32>,
    /// What the file is known by when it is gone ("" before it was ever read): its
    /// fingerprint, size and `source.json` note.
    pub fingerprint: String,
    pub size: u64,
    pub note: String,
}

impl SoundfontInfo {
    /// From the plugin's status and its description's lines.
    pub(crate) fn read(status: &ClapSoundfontStatus, description: &str) -> Self {
        let text = |chars: &[c_char]| {
            // SAFETY: the plugin ends what it writes with a NUL, and the zeroed last byte
            // stays.
            let text = unsafe { CStr::from_ptr(chars.as_ptr()) };
            text.to_string_lossy().into_owned()
        };
        let error = text(&status.error);
        let mut info = Self {
            loading: status
                .loading
                .then(|| (status.done as f32 / status.total.max(1) as f32).min(1.0)),
            error: (!error.is_empty()).then_some(error),
            memory: status.memory,
            switch: u8::try_from(status.switch).ok(),
            ..Self::default()
        };
        for line in description.lines() {
            let Some((kind, rest)) = line.split_once(' ') else {
                continue;
            };
            let (first, second) = rest.split_once(' ').unwrap_or((rest, ""));
            match kind {
                "p" => info.path = rest.into(),
                "n" => info.preset = rest.parse().ok(),
                "i" => {
                    info.fingerprint = first.into();
                    info.size = second.parse().unwrap_or(0);
                }
                "o" => info.note = rest.into(),
                "m" => info.missing.push(rest.into()),
                "u" => {
                    if let Ok(regions) = first.parse() {
                        info.unsupported.push((second.into(), regions));
                    }
                }
                "s" => {
                    if let Ok(key) = first.parse() {
                        info.switches.push((key, second.into()));
                    }
                }
                "c" => info.unnamed.extend(first.parse::<u8>().ok()),
                "k" => info.keys = [first, second].map(|word| word.parse().unwrap_or(0)),
                _ => {}
            }
        }
        if let Some(number) = info.preset {
            info.path = preset_in(&info.path, number);
        }
        info
    }
}

/// The path of the preset of `number` (or `sf2::FIRST`) in the `.sf2` at `file`, `file`
/// itself when its presets cannot be read or have no such number.
pub(crate) fn preset_in(file: &Path, number: u32) -> PathBuf {
    let presets = crate::ui::sf2_presets(file);
    let of = |path: &&PathBuf| sf2_preset(path).is_some_and(|(_, n)| n == number);
    let found = presets.iter().find(of);
    let found = found.or_else(|| presets.first().filter(|_| number == sf2::FIRST));
    found.map_or_else(|| file.to_path_buf(), Clone::clone)
}

/// What the track's player says, built anew only when that changed; `None` when its instrument
/// is no SoundFont Player.
pub(crate) fn info(track: &TrackHandle) -> Option<Arc<SoundfontInfo>> {
    track
        .with_clap_main_thread(|player| player.soundfont_info())
        .flatten()
}

/// Picks `path` for the track's player, the empty path unloading it. The old sound plays on
/// until the new one is complete.
pub(crate) fn load(track: &TrackHandle, path: &Path) -> Result<(), String> {
    ask(track, path, false)
}

/// [`load`] for the instrument the player asks for, found at `path`: its knobs stay.
pub(crate) fn relocate(track: &TrackHandle, path: &Path) -> Result<(), String> {
    ask(track, path, true)
}

fn ask(track: &TrackHandle, path: &Path, moved: bool) -> Result<(), String> {
    track
        .with_clap_main_thread(|player| player.load_soundfont(path, moved))
        .unwrap_or_else(|| Err("the track has no SoundFont Player".to_string()))
}

/// Whether the parameters of `track`'s instrument may be saved beside its state, read anew
/// first: not while a SoundFont Player has yet to take in the file asked for.
pub(crate) fn params_current(track: &TrackHandle, controls: &[EffectControl]) -> bool {
    track.with_clap_main_thread(|player| player.current_params(controls)) != Some(false)
}

/// An instrument's parameters by name, as they are saved beside its state; none while
/// [`params_current`] says no, so the reopened file has its own start values.
pub(crate) fn saved_params(track: &TrackHandle, controls: &[EffectControl]) -> Vec<(String, f32)> {
    if !params_current(track, controls) {
        return Vec::new();
    }
    let by_name = controls
        .iter()
        .map(|c| (c.name().to_string(), c.value.get()));
    by_name.collect()
}

/// [`load`] from the player's window: one step of its undo, which loads like a pick.
pub(crate) fn pick(host: &dyn PresetHost, track: &TrackHandle, path: &Path) -> Result<(), String> {
    let before = host.save_state();
    load(track, path)?;
    if let Some(before) = before {
        host.state_replaced(before);
    }
    Ok(())
}

/// What the Status bar has said about a player's latest load.
#[derive(Debug, Default)]
pub(crate) struct Said {
    path: PathBuf,
    memory: bool,
}

impl Said {
    /// The memory warning, if `info` calls for one that has not been given; `free` reads the
    /// memory the machine has left. A load's failure and missing sounds reach the Status bar
    /// through the plugin's log.
    pub(crate) fn news(
        &mut self,
        info: &SoundfontInfo,
        free: impl FnOnce() -> Option<u64>,
    ) -> Option<String> {
        if info.loading.is_none() || self.path != info.path {
            *self = Said {
                path: info.path.clone(),
                memory: false,
            };
        }
        if info.loading.is_none() || self.memory {
            return None;
        }
        let name = info.path.file_stem().unwrap_or_default().to_string_lossy();
        let warning = memory_warning(&name, info.memory, free()?);
        self.memory = warning.is_some();
        warning
    }
}

/// Said when a load needs more than half of what is free.
fn memory_warning(name: &str, need: u64, free: u64) -> Option<String> {
    let size = |bytes: u64| crate::ui::export_ui::megabytes(bytes as f64);
    (need > free / 2).then(|| {
        format!(
            "{name} needs {} of memory, {} is available. Loading it anyway.",
            size(need),
            size(free)
        )
    })
}

/// The ids of the player's parameters for the controllers 0 to 127.
pub(crate) const CC_IDS: std::ops::Range<u32> = 100..228;

/// What a track's menu does with its SoundFont.
pub(crate) enum TrackEntry {
    /// "Open in" the Drum Kit or the player, whichever the track is not.
    OpenIn,
    /// "Collect anyway" for the SoundFont of this fingerprint and name.
    CollectAnyway { fingerprint: String, name: String },
}

/// The bundled instrument a SoundFont or a kit file becomes, with its default name.
fn instrument_for(kit: bool) -> (PluginSource, &'static str) {
    let (dir, file, id, name) = match kit {
        true => (
            "slimphonic_drumkit",
            "drumkit.clap",
            crate::BUNDLED_DRUMKIT_ID,
            "Drum Kit",
        ),
        false => (
            "slimphonic_soundfont",
            "soundfont.clap",
            crate::BUNDLED_SOUNDFONT_ID,
            "SoundFont Player",
        ),
    };
    let path = crate::plugin_library::bundled_clap(dir, file);
    (PluginSource::clap(&path, id), name)
}

/// The plugin id of the instrument running on `track`, "" with none.
fn instrument_id(track: &Track) -> &str {
    track.slot.handle().map_or("", |h| h.plugin_id())
}

/// Whether a SoundFont dropped on `track` is loaded there: a player takes any, a Drum Kit a
/// drum kit. Every other drop makes a track of its own.
pub(crate) fn lands_here(track: &Track, drum: bool) -> bool {
    let id = instrument_id(track);
    id == crate::BUNDLED_SOUNDFONT_ID || (id == crate::BUNDLED_DRUMKIT_ID && drum)
}

/// Whether `track` plays a SoundFont Player, a Drum Kit or a Groovebox.
fn holds_sound_files(track: &Track) -> bool {
    let ids = [
        crate::BUNDLED_SOUNDFONT_ID,
        crate::BUNDLED_DRUMKIT_ID,
        crate::BUNDLED_GROOVEBOX_ID,
    ];
    ids.contains(&instrument_id(track))
}

/// The SoundFont `track`'s player, Drum Kit or Groovebox holds, which "Open in" takes along:
/// the file the player was asked for, or the kit's `.sfz`.
pub(crate) fn sound_font_of(track: &Track) -> Option<PathBuf> {
    if !holds_sound_files(track) {
        return None;
    }
    let path = info(&track.track)?.path.clone();
    (is_sound_font(&path) && sound_font_file(&path).is_file()).then_some(path)
}

/// Whether `target` is a knob of a SoundFont Player that its file neither names nor uses: a
/// lane or a link aimed at it waits, and drives nothing.
pub(crate) fn knob_unused(tracks: &[Track], target: ParameterId) -> bool {
    let ParameterId::PluginParam(ParameterOwner::Instrument(id), _) = target else {
        return false;
    };
    let player = |t: &&Track| t.id == id && instrument_id(t) == crate::BUNDLED_SOUNDFONT_ID;
    let Some(track) = tracks.iter().find(player) else {
        return false;
    };
    let hidden = crate::parameters::control_of(tracks, None, target).filter(|c| c.flags().hidden());
    let Some(control) = hidden else {
        return false;
    };
    let cc = control
        .stable_id
        .and_then(|id| id.checked_sub(CC_IDS.start));
    let uses = |info: Arc<SoundfontInfo>| info.unnamed.iter().any(|&u| cc == Some(u32::from(u)));
    !info(&track.track).is_some_and(uses)
}

/// A load that failed keeps the old sound and its file, so the preset bar keeps that name.
fn keep_loaded_name(track: &Track) {
    let Some(info) = info(&track.track) else {
        return;
    };
    if info.loading.is_some() || info.error.is_none() || info.path.as_os_str().is_empty() {
        return;
    }
    rename_bar(track, &info.path);
}

/// The preset bar's SoundFont name follows the file at `path`; a preset of the user's own
/// keeps its name.
pub(crate) fn rename_bar(track: &Track, path: &Path) {
    let Some(handle) = track.slot.handle() else {
        return;
    };
    let bar = handle.bar.lock_ignore_poison().clone();
    if bar.path().is_some_and(|p| is_sound_font(p) && p != path) {
        let bar = BarSnapshot::of_file(path, handle.plugin_id());
        track.slot.keep_bar(&bar);
    }
}

impl SlimphonicApp {
    /// What a SoundFont let go on the track `onto` (else on empty space) becomes, one undo
    /// step: the drag, Enter, a double click and a file from the system alike.
    pub(crate) fn drop_sound_font(&mut self, path: &Path, onto: Option<u64>) {
        let path = &crate::ui::first_preset(path);
        let listed = self.sample_dir_cache.search.sound_font(path).is_some();
        let fragment = (!listed).then(|| crate::ui::fragment_reason(path));
        if let Some(why) = fragment.flatten() {
            self.status.warn(why);
            return;
        }
        let drum = crate::ui::is_drum(path);
        let row = onto.and_then(|id| self.tracks.iter().position(|t| t.id == id));
        let Some(idx) = row else {
            self.add_sound_font_track(path, drum, None);
            return;
        };
        if self.refuse_if_taken(idx) {
            return;
        }
        if !lands_here(&self.tracks[idx], drum) {
            self.add_sound_font_track(path, drum, onto);
            return;
        }
        // A refused file makes no step, so the old instrument is not loaded again.
        if let Err(why) = crate::ui::read_sound_font(path).and_then(|font| font.sound()) {
            self.not_imported(path, &why);
            return;
        }
        let mark = self.undo_mark();
        self.push_app_undo();
        self.stash_outgoing_instrument_state(idx);
        match self.load_into(idx, path) {
            Ok(said) => {
                self.record_window_step(idx);
                if let Some(said) = said {
                    self.status.info(said);
                }
            }
            Err(why) => {
                self.retract_to(mark);
                self.not_imported(path, &why);
            }
        }
    }

    /// Whether track `idx`'s instrument may not change here: frozen, or held elsewhere.
    fn refuse_if_taken(&mut self, idx: usize) -> bool {
        let sound = PieceName::Sound(self.tracks[idx].id);
        self.refuse_lane_edit(idx) || self.refuse_if_held(sound)
    }

    fn not_imported(&mut self, path: &Path, why: &str) {
        let file = sound_font_name(path);
        self.status.warn(format!("{file} was not imported: {why}"));
    }

    /// Loads `path` into track `idx`'s player or Drum Kit and names it on the preset bar; a
    /// kit's import has something to say. The caller holds the undo step.
    fn load_into(&mut self, idx: usize, path: &Path) -> Result<Option<String>, String> {
        let id = instrument_id(&self.tracks[idx]).to_string();
        let track = self.tracks[idx].track.clone();
        let said = match id.as_str() {
            crate::BUNDLED_DRUMKIT_ID => Some(crate::ui::drumkit_ui::import_kit(&track, path)?),
            crate::BUNDLED_SOUNDFONT_ID => {
                crate::ui::read_sound_font(path)?.sound()?;
                load(&track, path)?;
                None
            }
            _ => return Err("the instrument did not load".to_string()),
        };
        let bar = BarSnapshot::of_file(path, &id);
        self.tracks[idx].slot.keep_bar(&bar);
        Ok(said)
    }

    /// A new track under the track `below` (else at the end) with the Drum Kit (`kit`) or the
    /// SoundFont Player playing `path`, named after it, one undo step. A file that does not
    /// load takes the track away again, the Status bar saying why.
    pub(crate) fn add_sound_font_track(&mut self, path: &Path, kit: bool, below: Option<u64>) {
        let path = &crate::ui::first_preset(path);
        let mark = self.undo_mark();
        let (source, label) = instrument_for(kit);
        let made: Result<_, String> = self.as_one_undo_step(|app| {
            let (idx, _) = app.add_plugin_track(&source, label);
            let said = app.load_into(idx, path)?;
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let name = app.unique_instrument_name(&stem);
            app.tracks[idx].name = name.clone();
            if let Some(below) = below {
                app.move_track_below(idx, below);
            }
            Ok((name, said))
        });
        let file = sound_font_name(path);
        match made {
            Ok((track, said)) => {
                let told = match said {
                    Some(said) => format!("New track {track} with the kit {file}: {said}"),
                    None => format!("New track {track} with {file}"),
                };
                self.status.info(told);
            }
            Err(why) => {
                self.retract_to(mark);
                self.not_imported(path, &why);
            }
        }
    }

    /// The track menu's "Open in": the same track and the same SoundFont, the other of the two
    /// instruments, one undo step. Changes made to pads do not come along.
    pub(crate) fn open_in_other(&mut self, id: u64) {
        let Some(idx) = self.tracks.iter().position(|t| t.id == id) else {
            return;
        };
        let Some(path) = sound_font_of(&self.tracks[idx]) else {
            return;
        };
        if self.refuse_if_taken(idx) {
            return;
        }
        let kit = instrument_id(&self.tracks[idx]) == crate::BUNDLED_SOUNDFONT_ID;
        let (source, label) = instrument_for(kit);
        let name = self.tracks[idx].name.clone();
        let mark = self.undo_mark();
        let made = self.as_one_undo_step(|app| {
            app.change_instrument_to_plugin(idx, &source, label);
            app.tracks[idx].name = name;
            app.load_into(idx, &path)
        });
        match made {
            Ok(said) => {
                if let Some(said) = said {
                    self.status.info(said);
                }
            }
            Err(why) => {
                self.retract_to(mark);
                self.not_imported(&path, &why);
            }
        }
    }

    /// The song's "Collect anyway": a save copies the SoundFont of this fingerprint in,
    /// whatever its size.
    pub(crate) fn collect_anyway(&mut self, fingerprint: String, name: &str) {
        self.save.collect_anyway.insert(fingerprint);
        crate::edit_history::note_edit();
        let said = crate::texts::fill("soundfont.collected", &[("name", &name)]);
        self.status.info(said);
    }

    /// The automation targets that wait for their SoundFont to name the knob, as
    /// (lane, place in the lane, reason).
    pub(crate) fn unused_targets(&self) -> Vec<(u64, usize, String)> {
        let mut unused = Vec::new();
        for lane in &self.tracks {
            for (at, target) in lane.automation_targets.iter().enumerate() {
                if target.id.is_some_and(|id| knob_unused(&self.tracks, id)) {
                    let why = crate::texts::text("soundfont.unused").to_string();
                    unused.push((lane.id, at, why));
                }
            }
        }
        unused
    }

    /// Each frame: what the players have to say goes to the Status bar.
    pub(crate) fn report_soundfonts(&mut self) {
        self.poll_gone_sound_fonts();
        for track in &self.tracks {
            keep_loaded_name(track);
            let news = track.track.with_clap_main_thread(|player| {
                let info = player.soundfont_info()?;
                let free = crate::platform::memory::available_bytes;
                player.soundfont_said.news(&info, free)
            });
            if let Some(news) = news.flatten() {
                self.status.warn(news);
            }
            let unreadable = track.track.with_clap_main_thread(|kit| {
                let sfz = kit.soundfont_info()?.path.clone();
                Some((sfz, kit.drum_unreadable()?.len()))
            });
            if let Some((sfz, n)) = unreadable.flatten() {
                let kit = sfz.file_stem().map(|s| s.to_string_lossy().into_owned());
                let kit = kit.unwrap_or_else(|| track.name.clone());
                if let Some(line) = crate::ui::drumkit_ui::unreadable_sounds(&kit, n) {
                    self.status.warn(line);
                }
            }
        }
    }

    /// Whether a player or a Drum Kit is still loading: a render waits.
    pub(crate) fn sounds_loading(&self) -> bool {
        self.tracks
            .iter()
            .any(|track| info(&track.track).is_some_and(|i| i.loading.is_some()))
    }

    /// After a Save As: the Drum Kits and SoundFont Players name the copies the song now
    /// holds, as the folder it left may go. What sounds stays. A window's undo keeps whole
    /// states, which would bring the old names back, so it starts over, as the app's does:
    /// where a name moved, and for all of them when a folder goes (`folder_goes`), as an
    /// older state may name a file in it that the current one does not.
    pub(crate) fn follow_copies(&mut self, folder_goes: bool) {
        let dir = self.save.home.dir();
        let copies = &self.plugin_file_copies;
        for track in &mut self.tracks {
            let moved = track.track.with_clap_main_thread(|plugin| {
                // An earlier save's copy may lie in the folder left.
                let here = copies.iter().filter(|(_, to)| to.starts_with(dir));
                here.fold(false, |any, (from, to)| plugin.file_moved(from, to) | any)
            });
            if moved == Some(true) || folder_goes && holds_sound_files(track) {
                track.view.param_undo = Default::default();
            }
        }
    }
}

#[cfg(test)]
#[path = "soundfont_tests.rs"]
pub(crate) mod tests;
