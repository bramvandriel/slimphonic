//! Preset persistence: one JSON file per preset, name-keyed params so
//! applying one is just a lookup by `EffectControl::name` — no new
//! serialization machinery, matching this project's own established
//! `project.rs`-style hand-written-schema convention rather than a raw
//! `clap.state` blob. Every bundled instrument shares this one JSON
//! shape (`PresetFile`), but each gets its own file extension
//! (`preset_extension`) — TriadicSynth's is `.triadic` — so two
//! different synths' presets sitting in the same folder are still told
//! apart by extension alone, the same way a user's OS/file manager
//! would. TriadicSynth itself implements no `clap.state`
//! extension (verified, not assumed), so the named params are all a
//! preset of it holds. A plugin whose `clap.state` carries more than its
//! params (`preset_carries_state`) additionally stores that blob in the
//! optional `state` field, base64; the params stay beside it, readable
//! and applied after it, so they win. See
//! `plans/20260922.PresetManagement.md` (gitignored local plan notes,
//! not in this tree) for the full design and the adversarial-review pass
//! this file's own filename/case-sensitivity handling comes from.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::effects;

const PRESET_FORMAT_VERSION: u32 = 1;

/// Each bundled instrument's own preset file extension — deliberately
/// per-plugin, not one extension shared by every synth: a later second
/// bundled instrument's presets would otherwise sit in the same folder
/// indistinguishable from TriadicSynth's by extension alone, even
/// though the underlying JSON shape (`PresetFile`) below is identical
/// for every plugin. A plugin with no entry here falls back to the
/// plain, generic `"slimpreset"` extension rather than refusing to
/// save/load — register a real one here once that plugin's own preset
/// support ships.
pub(crate) fn preset_extension(plugin_id: &str) -> &'static str {
    OWN_EXTENSIONS
        .iter()
        .find(|(id, _, _)| *id == plugin_id)
        .map_or("slimpreset", |(_, extension, _)| extension)
}

/// Each plugin that has an extension of its own: its id, the extension and the name to call
/// it by.
const OWN_EXTENSIONS: [(&str, &str, &str); 4] = [
    (crate::BUNDLED_TRIADIC_SYNTH_ID, "triadic", "Triadic Synth"),
    (crate::BUNDLED_LUTHIER_ID, "luthier", "Luthier"),
    (crate::BUNDLED_DRUMKIT_ID, "drumkit", "Drum Kit"),
    (
        crate::midi_generator::SCHRITTMACHER_PRESET_ID,
        "schrittmacher",
        "Schrittmacher",
    ),
];

/// The plugin whose own extension `path` has, by name: what a preset file dropped on another
/// plugin says it is for. `None` for any other file, the generic extension included.
pub(crate) fn owner_of_preset_file(path: &Path) -> Option<&'static str> {
    OWN_EXTENSIONS
        .iter()
        .find(|(_, extension, _)| crate::file_kind::has_extension(path, &[extension]))
        .map(|(_, _, name)| *name)
}

/// The fixed category list, exactly as specified — a plain constant
/// (like `MOD_TYPE_LABELS` elsewhere in this codebase), not a `serde`
/// enum: `PresetFile::category` stores the string directly, so adding a
/// 12th category later, or a preset saved by a future version with one
/// this version doesn't know, never breaks loading.
pub(crate) const PRESET_CATEGORIES: [&str; 11] = [
    "Lead",
    "Bass",
    "Pluck",
    "Keys",
    "Pad",
    "Strings",
    "Wind",
    "Percussion",
    "SFX",
    "Texture",
    "Template",
];

/// One preset file's own contents — the shape every bundled instrument
/// shares, whatever its own extension (`preset_extension`) is. The
/// preset's *name* is deliberately not a field here — it's the
/// filename, exactly as specified, so renaming a preset is a plain
/// filesystem rename.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct PresetFile {
    pub(crate) format_version: u32,
    pub(crate) plugin_id: String,
    #[serde(default)]
    pub(crate) author: String,
    #[serde(default)]
    pub(crate) category: String,
    #[serde(default)]
    pub(crate) comment: String,
    /// Written sorted by name, so saving a preset again changes only the
    /// lines whose values did.
    #[serde(serialize_with = "serialize_sorted")]
    pub(crate) params: HashMap<String, f32>,
    /// The plugin's `clap.state` blob, base64 (`encode_state`), for a
    /// plugin whose state carries more than its params
    /// (`preset_carries_state`); absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) state: Option<String>,
}

fn serialize_sorted<S: serde::Serializer>(
    params: &HashMap<String, f32>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    params
        .iter()
        .collect::<std::collections::BTreeMap<_, _>>()
        .serialize(serializer)
}

impl PresetFile {
    pub(crate) fn new(
        plugin_id: impl Into<String>,
        author: String,
        category: String,
        comment: String,
        params: HashMap<String, f32>,
    ) -> Self {
        Self {
            format_version: PRESET_FORMAT_VERSION,
            plugin_id: plugin_id.into(),
            author,
            category,
            comment,
            params,
            state: None,
        }
    }

    /// The `state` field decoded: `Ok(None)` without one, `Err` for one
    /// that isn't valid base64 or is over `MAX_PRESET_STATE_BYTES`.
    pub(crate) fn decoded_state(&self) -> Result<Option<Vec<u8>>, String> {
        self.state.as_deref().map(decode_state).transpose()
    }
}

/// Whether `plugin_id`'s presets store its `clap.state` blob too: only
/// for a plugin whose state holds something its params don't. The Luthier
/// keeps which Key/Vel sliders are detached from their macro there, which
/// replaying the param values alone can't reproduce; the Drum Kit its
/// pads' samples (by absolute path, so a kit preset refers to the samples
/// where they are, it doesn't copy them) and names. A generator has no
/// params at all: its whole parameter set is the state (JSON).
pub(crate) fn preset_carries_state(plugin_id: &str) -> bool {
    plugin_id == crate::BUNDLED_LUTHIER_ID
        || plugin_id == crate::BUNDLED_DRUMKIT_ID
        // The SoundFont Player's names which file it plays.
        || plugin_id == crate::BUNDLED_SOUNDFONT_ID
        || crate::midi_generator::is_generator_preset_id(plugin_id)
}

/// Whether Init, and a preset without a state, go back to the plugin's start-up state. Not for
/// the SoundFont Player, whose state names the file, which both keep.
pub(crate) fn init_loads_state(plugin_id: &str) -> bool {
    preset_carries_state(plugin_id) && plugin_id != crate::BUNDLED_SOUNDFONT_ID
}

/// The largest state blob a preset may carry, decoded. Far above any
/// bundled plugin's (the Luthier's is a few kB), far below what a
/// corrupt or hostile file could make the app allocate.
pub(crate) const MAX_PRESET_STATE_BYTES: usize = 4 << 20;

/// The largest preset file `read_preset` opens: its state at base64's
/// 4/3 plus room for the params.
const MAX_PRESET_FILE_BYTES: u64 = (MAX_PRESET_STATE_BYTES as u64) * 2;

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard padded base64 (RFC 4648), for `PresetFile::state`. Hand-rolled
/// rather than a crate for one small, fully tested function pair.
pub(crate) fn encode_state(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(BASE64_ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Inverse of `encode_state`. Strict: whitespace, a wrong length, a
/// stray character or misplaced padding is an error, never a guess.
pub(crate) fn decode_state(text: &str) -> Result<Vec<u8>, String> {
    let bad = || "its plugin state isn't valid base64".to_string();
    let text = text.as_bytes();
    if !text.len().is_multiple_of(4) {
        return Err(bad());
    }
    if text.len() / 4 * 3 > MAX_PRESET_STATE_BYTES + 2 {
        return Err("its plugin state is too large".to_string());
    }
    let value = |c: u8| {
        BASE64_ALPHABET
            .iter()
            .position(|&a| a == c)
            .map(|v| v as u32)
    };
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let quads = text.len() / 4;
    for (q, quad) in text.chunks(4).enumerate() {
        let pad = quad.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && q + 1 != quads) {
            return Err(bad());
        }
        let mut n = 0u32;
        for &c in &quad[..4 - pad] {
            n = n << 6 | value(c).ok_or_else(bad)?;
        }
        n <<= 6 * pad as u32;
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    if out.len() > MAX_PRESET_STATE_BYTES {
        return Err("its plugin state is too large".to_string());
    }
    Ok(out)
}

/// Whether `path`'s extension, in any case, is `plugin_id`'s own preset extension: the preset
/// picker's filter. Not a `FileKind`, as the answer depends on the plugin.
pub(crate) fn is_preset_file(plugin_id: &str, path: &Path) -> bool {
    crate::file_kind::has_extension(path, &[preset_extension(plugin_id)])
}

/// Loads and parses a preset file; `None` on any read/parse error or
/// `plugin_id` mismatch — a corrupt, foreign, or wrong-plugin file is
/// silently skipped by a caller walking a folder, never a panic or a
/// misapplied preset. Doesn't check the extension itself (`load_preset`
/// is handed an already-filtered path by a caller that used `is_preset_
/// file`) — the `plugin_id` check below is the real guard.
pub(crate) fn load_preset(path: &Path, expected_plugin_id: &str) -> Option<PresetFile> {
    read_preset(path, expected_plugin_id).ok()
}

/// `load_preset` with the reason it failed, for the status bar. Doesn't
/// decode `state` (`PresetFile::decoded_state` does, when applying).
pub(crate) fn read_preset(path: &Path, expected_plugin_id: &str) -> Result<PresetFile, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_PRESET_FILE_BYTES {
        return Err("the file is too large to be a preset".to_string());
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let preset: PresetFile =
        serde_json::from_str(&text).map_err(|e| format!("it isn't a valid preset file ({e})"))?;
    if preset.plugin_id != expected_plugin_id {
        return Err(format!("it is a preset for {}", preset.plugin_id));
    }
    Ok(preset)
}

/// Writes `preset` to `path` as pretty JSON, creating any missing parent
/// folders (Save's own "create a new folder inline" behavior). Best-
/// effort, matching this project's own `settings.rs`/`project.rs`
/// `Result<(), String>` convention.
pub(crate) fn save_preset(path: &Path, preset: &PresetFile) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(preset).map_err(|e| e.to_string())?;
    crate::platform::fs::write_atomic(
        path,
        text.as_bytes(),
        crate::platform::fs::Durability::Synced,
    )
    .map_err(|e| e.to_string())
}

/// Applies `preset.params` to `controls` by name, clamped to each
/// control's own range. A saved name with no matching control today (a
/// later plugin version renamed or removed a param) is silently
/// skipped, not an error — the same pre-1.0 "tolerate a stale file,
/// don't crash on it" stance `project.rs` already takes.
pub(crate) fn apply_preset(preset: &PresetFile, controls: &[effects::EffectControl]) {
    for control in controls {
        if let Some(&value) = preset.params.get(&*control.name()) {
            // A user edit: automation leaves the loaded values alone for
            // this pass, and the draw's undo scope sees them (`param_undo`).
            crate::parameters::write_recorded(control, value.clamp(control.min(), control.max()));
        }
    }
}

/// Captures every control's current value, name-keyed — the inverse of
/// `apply_preset`, what Save actually writes into a new `PresetFile`.
pub(crate) fn capture_params(controls: &[effects::EffectControl]) -> HashMap<String, f32> {
    controls
        .iter()
        .map(|c| (c.name().to_string(), c.value.get()))
        .collect()
}

/// Whether `name` (a bare preset name, no extension) is safe to use as
/// a filename on every platform this project might ever run on, by the
/// rule `names::safe_file_name` applies. Refused rather than mapped: the
/// preset's name is its file name, so the Save dialog names what's wrong.
/// `Ok(())` means valid.
pub(crate) fn validate_preset_name(name: &str) -> Result<(), String> {
    // Checked against the raw, untrimmed name -- trimming first would
    // silently swallow a trailing space.
    if name.trim().is_empty() {
        return Err("Preset name can't be empty.".to_string());
    }
    crate::names::refuse_as_file_name(name.trim_start())
        .map_err(|why| format!("Preset name {why}."))
}

/// Case-insensitive existence check for `dir/name.<plugin_id's own
/// extension>` — Linux's own filesystem (ext4) is case-sensitive, but
/// NTFS (Windows) and APFS (Mac) aren't, so an overwrite check must
/// never rely on a literal string/path comparison alone (section 5/9 of
/// the plan, same reasoning as the filename-legality check above).
/// Returns the actual on-disk path if a case-insensitive match exists,
/// so the caller overwrites the real file rather than creating a
/// second, differently-cased one next to it.
pub(crate) fn find_existing_preset_case_insensitive(
    plugin_id: &str,
    dir: &Path,
    name: &str,
) -> Option<PathBuf> {
    let target = format!("{name}.{}", preset_extension(plugin_id));
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(fname) = path.file_name().and_then(|f| f.to_str()) {
            if fname.eq_ignore_ascii_case(&target) {
                return Some(path);
            }
        }
    }
    None
}

/// The bundled factory presets for `plugin_id`: `assets/presets/<plugin>` under
/// `plugin_library::resources_root` (the checkout, or the installed folder).
/// Run from the checkout, Save overwrites them on request ("unprotect our
/// factory presets so I can edit them and overwrite them when I feel
/// they are good to go") — see `save_target_dir`. `None` if the plugin has
/// no factory folder (or it doesn't exist under the root) — a caller building the
/// picker's library list simply omits it then, same as an empty
/// sample-library list already renders as nothing today.
pub(crate) fn factory_preset_dir(plugin_id: &str) -> Option<PathBuf> {
    let short = plugin_id.rsplit('.').next().unwrap_or(plugin_id);
    let dir = crate::plugin_library::resources_root()
        .join("assets/presets")
        .join(short);
    dir.is_dir().then_some(dir)
}

/// Whether the preset picker lists `path` for `plugin_id`: a preset file
/// of that plugin, but not the bundled Factory `Init` (the Init button
/// stands in for it). The arrows step through the same list.
pub(crate) fn is_listed_preset(plugin_id: &str, path: &Path) -> bool {
    // The extension first: the factory folder is looked up on disk.
    is_preset_file(plugin_id, path)
        && factory_preset_dir(plugin_id)
            .map(|dir| dir.join(format!("Init.{}", preset_extension(plugin_id))))
            .as_deref()
            != Some(path)
}

/// The presets listed in `dir` (no subfolders), sorted by path: what the
/// tests of the bundled presets walk.
#[cfg(test)]
pub(crate) fn listed_presets(plugin_id: &str, dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = crate::polled_cache::read_dir_entries(dir)
        .into_iter()
        .filter(|(path, is_dir)| !is_dir && is_listed_preset(plugin_id, path))
        .map(|(path, _)| path)
        .collect();
    files.sort();
    files
}

/// The folder the picker opens on before it has been browsed: Factory
/// when there is one, else User.
pub(crate) fn default_load_dir(plugin_id: &str) -> PathBuf {
    factory_preset_dir(plugin_id).unwrap_or_else(|| user_preset_dir(plugin_id))
}

/// The preset the bar's arrows load next in `list` (in the picker's
/// order): the one after `current` (`forward`) or before it, wrapping
/// around at either end. With nothing loaded, forward is the first and
/// back the last; a `current` not in the list (renamed, deleted, filtered
/// out) steps from where it would sort. `None` for an empty list.
pub(crate) fn step_preset(
    list: &[PathBuf],
    current: Option<&Path>,
    forward: bool,
) -> Option<PathBuf> {
    let n = list.len();
    if n == 0 {
        return None;
    }
    let found = current.map(|c| {
        let at = list.iter().position(|p| p == c);
        at.ok_or_else(|| list.partition_point(|p| p.as_path() < c))
    });
    let index = match found {
        None if forward => 0,
        None => n - 1,
        Some(Ok(i)) if forward => (i + 1) % n,
        Some(Ok(i)) => (i + n - 1) % n,
        Some(Err(i)) if forward => i % n,
        Some(Err(i)) => (i + n - 1) % n,
    };
    Some(list[index].clone())
}

/// The always-present "User" library every plugin's Save writes a
/// preset into by default — a per-plugin subfolder under the platform's
/// own Documents folder (never a hand-written `~/Documents` join —
/// `dirs::document_dir()` resolves each platform's real one), auto-
/// added to Load's own library list the same way Factory is, so a saved
/// preset is always immediately browsable again. Fixed and independent
/// of whatever *browsing* libraries the user has added (unlike the
/// removed `default_preset_browse_dir`, whose "first configured
/// library" fallback would otherwise make Save's own default target
/// shift around depending on library-list order) — Save's own default
/// destination should stay put.
pub(crate) fn user_preset_dir(plugin_id: &str) -> PathBuf {
    let short = plugin_id.rsplit('.').next().unwrap_or(plugin_id);
    // A test never lists or writes the user's own Documents: it gets the test's settings root.
    #[cfg(test)]
    let documents = crate::settings::settings_dir().map(|dir| dir.join("Documents"));
    #[cfg(not(test))]
    let documents = dirs::document_dir().or_else(dirs::home_dir);
    documents
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Slimphonic")
        .join("Presets")
        .join(short)
        .join("User")
}

/// Where Save actually writes, given the directory the currently loaded
/// preset (if any) came from: the exact same directory again if it was
/// the Factory one and the app runs from the checkout — so Save-ing a tweaked
/// factory preset overwrites it in place, the "unprotect factory" request
/// above — else always the User folder (an installed factory folder is read-only).
/// No folder/library picker any more (removed on request,
/// "it is confusing"); Save resolves to exactly one of these two places
/// and says which without asking.
pub(crate) fn save_target_dir(plugin_id: &str, loaded_from: Option<&Path>) -> PathBuf {
    save_target_in(
        plugin_id,
        loaded_from,
        crate::plugin_library::CHECKOUT
            .is_some_and(|dir| crate::plugin_library::resources_root() == Path::new(dir)),
    )
}

fn save_target_in(plugin_id: &str, loaded_from: Option<&Path>, is_checkout: bool) -> PathBuf {
    if let (true, Some(loaded_from), Some(factory)) =
        (is_checkout, loaded_from, factory_preset_dir(plugin_id))
    {
        if loaded_from == factory {
            return factory;
        }
    }
    user_preset_dir(plugin_id)
}

/// A small Triadic Synth preset file in `dir`, for tests that need some preset to load.
#[cfg(test)]
pub(crate) fn triadic_test_preset(dir: &test_tmp::TestDir, name: &str) -> PathBuf {
    dir.file(
        format!("{name}.triadic"),
        r#"{"format_version":1,"plugin_id":"com.slimphonic.triadic_synth",
        "params":{"Osc 1 Level":0.4,"Filter Cutoff":800.0,"Filter Resonance":30.0}}"#,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atomic_value::AtomicF32;
    use std::sync::Arc;

    fn control(name: &str, value: f32, min: f32, max: f32) -> effects::EffectControl {
        effects::EffectControl::new(
            name.to_string(),
            Arc::new(AtomicF32::new(value)),
            min,
            max,
            0.0,
        )
    }

    /// Every factory preset of the synths sets exactly the params its plugin has, each in range
    /// (a renamed param would silently stay as it was).
    #[test]
    fn the_synths_factory_presets_set_every_param_in_range() {
        for (id, plugin) in [
            (crate::BUNDLED_LUTHIER_ID, crate::bundled_luthier_path()),
            (
                crate::BUNDLED_TRIADIC_SYNTH_ID,
                crate::bundled_triadic_synth_path(),
            ),
        ] {
            let info = crate::clap_host::plugins_in_file(&plugin)
                .unwrap()
                .remove(0);
            let (_synth, controls) =
                crate::clap_host::instantiate_instrument(&info, 48_000, 256).unwrap();
            let files = listed_presets(id, &factory_preset_dir(id).expect("a factory folder"));
            assert!(!files.is_empty(), "{id}");
            for path in files {
                let preset = read_preset(&path, id).unwrap_or_else(|e| panic!("{path:?}: {e}"));
                assert_eq!(preset.params.len(), controls.len(), "{path:?}");
                for control in &controls {
                    let name = control.name();
                    let value = *preset
                        .params
                        .get(&*name)
                        .unwrap_or_else(|| panic!("{path:?}: {name}"));
                    let range = control.min() - 1e-6..=control.max() + 1e-6;
                    assert!(range.contains(&value), "{path:?}: {name} = {value}");
                }
            }
        }
    }

    #[test]
    fn is_preset_file_matches_extension_case_insensitively() {
        let id = "com.slimphonic.triadic_synth";
        assert!(is_preset_file(id, Path::new("Lead.triadic")));
        assert!(is_preset_file(id, Path::new("Lead.TRIADIC")));
        assert!(!is_preset_file(id, Path::new("Lead.json")));
        assert!(!is_preset_file(id, Path::new("Lead")));
        // TriadicSynth's own presets don't match the generic fallback
        // extension a plugin with no registered one gets, and vice
        // versa -- confirms the two are genuinely distinct, not just
        // both happening to accept everything.
        assert!(!is_preset_file(id, Path::new("Lead.slimpreset")));
        assert!(is_preset_file(
            "com.slimphonic.unregistered_synth",
            Path::new("Lead.slimpreset")
        ));
    }

    #[test]
    fn a_preset_file_names_the_plugin_whose_extension_it_has() {
        let owner = |name: &str| owner_of_preset_file(Path::new(name));
        assert_eq!(owner("Lead.triadic"), Some("Triadic Synth"));
        assert_eq!(owner("Kit.DRUMKIT"), Some("Drum Kit"));
        assert_eq!(
            owner("Lead.slimpreset"),
            None,
            "the generic one is nobody's"
        );
        assert_eq!(owner("Lead.json"), None);
    }

    #[test]
    fn apply_preset_matches_by_name_clamps_and_skips_unknowns() {
        let controls = vec![control("Osc 1 Level", 0.0, 0.0, 1.0)];
        let mut params = HashMap::new();
        params.insert("Osc 1 Level".to_string(), 5.0); // out of range
        params.insert("Nonexistent Param".to_string(), 42.0); // no matching control
        let preset = PresetFile::new(
            "com.slimphonic.triadic_synth",
            String::new(),
            String::new(),
            String::new(),
            params,
        );
        apply_preset(&preset, &controls);
        assert_eq!(
            controls[0].value.get(),
            1.0,
            "clamped to the control's own max"
        );
    }

    #[test]
    fn capture_then_apply_round_trips_every_value() {
        let controls = vec![control("A", 0.25, 0.0, 1.0), control("B", -0.5, -1.0, 1.0)];
        let captured = capture_params(&controls);
        controls[0].value.set(0.0);
        controls[1].value.set(0.0);
        let preset = PresetFile::new(
            "com.slimphonic.triadic_synth",
            String::new(),
            String::new(),
            String::new(),
            captured,
        );
        apply_preset(&preset, &controls);
        assert_eq!(controls[0].value.get(), 0.25);
        assert_eq!(controls[1].value.get(), -0.5);
    }

    /// A preset's params are written in name order, whatever order the map
    /// holds them in, so saving one again diffs only the changed values.
    #[test]
    fn params_are_written_sorted_by_name() {
        let params: HashMap<String, f32> = ["Zeta", "Alpha", "Mu", "Beta"]
            .iter()
            .enumerate()
            .map(|(i, n)| (n.to_string(), i as f32 * 0.25))
            .collect();
        let preset = PresetFile::new("id", String::new(), String::new(), String::new(), params);
        let json = serde_json::to_string(&preset).unwrap();
        let at = |name: &str| json.find(&format!("\"{name}\"")).unwrap();
        assert!(at("Alpha") < at("Beta") && at("Beta") < at("Mu") && at("Mu") < at("Zeta"));
        assert!(
            json.contains("\"Alpha\":0.25"),
            "f32 values stay short: {json}"
        );
    }

    #[test]
    fn load_preset_rejects_a_wrong_plugin_id() {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_preset_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.slimpreset");
        let preset = PresetFile::new(
            "com.slimphonic.other_synth",
            String::new(),
            String::new(),
            String::new(),
            HashMap::new(),
        );
        save_preset(&path, &preset).unwrap();
        assert!(load_preset(&path, "com.slimphonic.triadic_synth").is_none());
        assert!(load_preset(&path, "com.slimphonic.other_synth").is_some());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn base64_round_trips_every_length_and_byte() {
        for len in 0..70usize {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 250) as u8).collect();
            let text = encode_state(&bytes);
            assert_eq!(decode_state(&text).unwrap(), bytes, "length {len}");
        }
        // RFC 4648's own test vectors.
        assert_eq!(encode_state(b"foob"), "Zm9vYg==");
        assert_eq!(encode_state(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_state(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn base64_rejects_malformed_text() {
        for bad in [
            "Zm9",
            "Zm9v!mFy",
            "Zm=vYmFy",
            "Zg==Zm9v",
            "Z===",
            "Zm9v YmFy",
        ] {
            assert!(decode_state(bad).is_err(), "{bad:?} decoded");
        }
    }

    #[test]
    fn an_oversized_state_is_refused_before_it_is_decoded() {
        let huge = "A".repeat((MAX_PRESET_STATE_BYTES / 3 + 8) * 4);
        assert!(decode_state(&huge).unwrap_err().contains("too large"));
    }

    /// A preset without a `state` field (every Triadic preset) reads with
    /// `state: None`, and saving one doesn't write the field.
    #[test]
    fn a_preset_without_state_reads_and_writes_without_one() {
        let text = r#"{"format_version":1,"plugin_id":"x","params":{"A":0.5}}"#;
        let preset: PresetFile = serde_json::from_str(text).unwrap();
        assert!(preset.state.is_none());
        assert_eq!(preset.decoded_state(), Ok(None));
        assert!(!serde_json::to_string(&preset).unwrap().contains("state"));
    }

    #[test]
    fn a_corrupt_state_field_is_an_error_not_a_panic() {
        let text = r#"{"format_version":1,"plugin_id":"x","params":{},"state":"%%%"}"#;
        let preset: PresetFile = serde_json::from_str(text).unwrap();
        assert!(preset.decoded_state().is_err());
    }

    #[test]
    fn read_preset_says_why_a_file_failed() {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_preset_read_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.triadic");
        std::fs::write(&path, "not json").unwrap();
        assert!(read_preset(&path, "x")
            .unwrap_err()
            .contains("valid preset"));
        assert!(read_preset(&dir.join("missing.triadic"), "x").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn step_preset_walks_the_list_in_order_and_wraps() {
        let list: Vec<PathBuf> = ["a.x", "b.x", "c.x"].iter().map(PathBuf::from).collect();
        let at = |s: &str| Some(PathBuf::from(s));
        assert_eq!(step_preset(&list, Some(Path::new("a.x")), true), at("b.x"));
        assert_eq!(step_preset(&list, Some(Path::new("b.x")), false), at("a.x"));
        assert_eq!(
            step_preset(&list, Some(Path::new("c.x")), true),
            at("a.x"),
            "wraps"
        );
        assert_eq!(
            step_preset(&list, Some(Path::new("a.x")), false),
            at("c.x"),
            "wraps"
        );
    }

    #[test]
    fn step_preset_with_nothing_loaded_starts_at_an_end() {
        let list: Vec<PathBuf> = ["a.x", "b.x"].iter().map(PathBuf::from).collect();
        assert_eq!(step_preset(&list, None, true), Some(PathBuf::from("a.x")));
        assert_eq!(step_preset(&list, None, false), Some(PathBuf::from("b.x")));
        assert_eq!(step_preset(&[], None, true), None, "empty list");
        assert_eq!(step_preset(&[], Some(Path::new("a.x")), false), None);
    }

    #[test]
    fn step_preset_from_a_preset_no_longer_listed_steps_from_its_place() {
        let list: Vec<PathBuf> = ["a.x", "c.x"].iter().map(PathBuf::from).collect();
        let gone = Some(Path::new("b.x"));
        assert_eq!(step_preset(&list, gone, true), Some(PathBuf::from("c.x")));
        assert_eq!(step_preset(&list, gone, false), Some(PathBuf::from("a.x")));
        let past_end = Some(Path::new("d.x"));
        assert_eq!(
            step_preset(&list, past_end, true),
            Some(PathBuf::from("a.x"))
        );
    }

    #[test]
    fn listed_presets_are_this_plugins_files_sorted_without_folders() {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_preset_list_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Sub.triadic")).unwrap();
        for name in ["b.triadic", "A.triadic", "c.luthier", "notes.txt"] {
            std::fs::write(dir.join(name), "{}").unwrap();
        }
        let listed = listed_presets(crate::BUNDLED_TRIADIC_SYNTH_ID, &dir);
        assert_eq!(listed, vec![dir.join("A.triadic"), dir.join("b.triadic")]);
        assert!(listed_presets(crate::BUNDLED_TRIADIC_SYNTH_ID, &dir.join("missing")).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn validate_preset_name_rejects_windows_illegal_characters() {
        for bad in ['<', '>', ':', '"', '/', '\\', '|', '?', '*'] {
            let name = format!("Lead{bad}Pluck");
            assert!(
                validate_preset_name(&name).is_err(),
                "expected '{bad}' to be rejected"
            );
        }
    }

    #[test]
    fn validate_preset_name_rejects_reserved_windows_device_names() {
        for reserved in ["CON", "con", "NUL", "Nul", "COM1", "LPT9"] {
            assert!(
                validate_preset_name(reserved).is_err(),
                "expected '{reserved}' to be rejected"
            );
        }
    }

    #[test]
    fn validate_preset_name_rejects_trailing_space_or_period() {
        assert!(validate_preset_name("Lead Pluck ").is_err());
        assert!(validate_preset_name("Lead Pluck.").is_err());
    }

    #[test]
    fn a_preset_named_like_a_path_is_refused() {
        for name in ["AC/DC", "../../x", "..", ".hidden"] {
            assert!(validate_preset_name(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn validate_preset_name_accepts_an_ordinary_name() {
        assert!(validate_preset_name("Warm Analog Lead").is_ok());
    }

    #[test]
    fn find_existing_preset_case_insensitive_matches_regardless_of_case() {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_preset_case_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let id = "com.slimphonic.triadic_synth";
        std::fs::write(dir.join("Lead Pluck.triadic"), "{}").unwrap();
        assert!(find_existing_preset_case_insensitive(id, &dir, "lead pluck").is_some());
        assert!(find_existing_preset_case_insensitive(id, &dir, "LEAD PLUCK").is_some());
        assert!(find_existing_preset_case_insensitive(id, &dir, "Bass Pluck").is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_target_is_the_factory_folder_only_from_the_checkout() {
        let id = "com.slimphonic.schrittmacher";
        let factory = factory_preset_dir(id).expect("the checkout's factory folder");
        let elsewhere = std::env::temp_dir().join("some_other_preset_folder");
        let rows = [
            (None, true, user_preset_dir(id)),
            (Some(elsewhere.as_path()), true, user_preset_dir(id)),
            (Some(factory.as_path()), true, factory.clone()),
            (Some(factory.as_path()), false, user_preset_dir(id)),
        ];
        for (loaded_from, is_checkout, want) in rows {
            let got = save_target_in(id, loaded_from, is_checkout);
            assert_eq!(got, want, "{loaded_from:?}, checkout {is_checkout}");
        }
    }

    #[test]
    fn user_preset_dir_is_a_distinct_subfolder_per_plugin() {
        let a = user_preset_dir("com.slimphonic.triadic_synth");
        let b = user_preset_dir("com.slimphonic.some_other_synth");
        assert_ne!(a, b, "each plugin's own User folder must not collide");
        assert_eq!(a.file_name().unwrap(), "User");
        let real = dirs::document_dir().or_else(dirs::home_dir).unwrap();
        assert!(
            !a.starts_with(real),
            "a test stays out of the user's Documents"
        );
    }
}
