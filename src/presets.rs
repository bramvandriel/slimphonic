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
//! extension (verified, not assumed), so this is the only way to
//! capture its state at all; a future bundled instrument that *does*
//! implement `clap.state` may want a different strategy — not assumed
//! to be a drop-in reuse of this one. See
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
    if plugin_id == crate::BUNDLED_TRIADIC_SYNTH_ID {
        "triadic"
    } else {
        "slimpreset"
    }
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
#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct PresetFile {
    pub(crate) format_version: u32,
    pub(crate) plugin_id: String,
    #[serde(default)]
    pub(crate) author: String,
    #[serde(default)]
    pub(crate) category: String,
    #[serde(default)]
    pub(crate) comment: String,
    pub(crate) params: HashMap<String, f32>,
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
        }
    }
}

/// Whether `path`'s extension identifies it as `plugin_id`'s own preset
/// file, the picker's own file-type filter — the preset-side
/// counterpart to `file_browser::is_supported_audio_file`.
pub(crate) fn is_preset_file(plugin_id: &str, path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(preset_extension(plugin_id)))
}

/// Loads and parses a preset file; `None` on any read/parse error or
/// `plugin_id` mismatch — a corrupt, foreign, or wrong-plugin file is
/// silently skipped by a caller walking a folder, never a panic or a
/// misapplied preset. Doesn't check the extension itself (`load_preset`
/// is handed an already-filtered path by a caller that used `is_preset_
/// file`) — the `plugin_id` check below is the real guard.
pub(crate) fn load_preset(path: &Path, expected_plugin_id: &str) -> Option<PresetFile> {
    let text = std::fs::read_to_string(path).ok()?;
    let preset: PresetFile = serde_json::from_str(&text).ok()?;
    if preset.plugin_id != expected_plugin_id {
        return None;
    }
    Some(preset)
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
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// Applies `preset.params` to `controls` by name, clamped to each
/// control's own range. A saved name with no matching control today (a
/// later plugin version renamed or removed a param) is silently
/// skipped, not an error — the same pre-1.0 "tolerate a stale file,
/// don't crash on it" stance `project.rs` already takes.
pub(crate) fn apply_preset(preset: &PresetFile, controls: &[effects::EffectControl]) {
    for control in controls {
        if let Some(&value) = preset.params.get(&control.name) {
            // A user edit: automation leaves the loaded values alone for
            // this pass, and the editor's undo sees them (`param_undo`).
            control.latch_automation_override();
            control.value.set(value.clamp(control.min(), control.max()));
        }
    }
}

/// Captures every control's current value, name-keyed — the inverse of
/// `apply_preset`, what Save actually writes into a new `PresetFile`.
pub(crate) fn capture_params(controls: &[effects::EffectControl]) -> HashMap<String, f32> {
    controls
        .iter()
        .map(|c| (c.name.clone(), c.value.get()))
        .collect()
}

/// Characters illegal in a Windows filename — checked even though this
/// project only runs on Linux today, so a preset saved now doesn't
/// become an unopenable file the day this project actually runs on
/// Windows (`plans/20260922.PresetManagement.md` section 5/9, from the
/// adversarial pass; Microsoft's own reference: "Naming Files, Paths,
/// and Namespaces").
const WINDOWS_ILLEGAL_CHARS: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// Windows-reserved device names — matched as the whole name
/// case-insensitively (Windows 11 no longer reserves e.g. `NUL.txt`,
/// but a bare `NUL` stem still is, regardless of Windows version; the
/// stricter, always-safe check).
const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Whether `name` (a bare preset name, no extension) is safe to use as
/// a filename on every platform this project might ever run on.
/// `Ok(())` means valid; `Err(reason)` names what's wrong, for the Save
/// dialog to show directly.
pub(crate) fn validate_preset_name(name: &str) -> Result<(), String> {
    // Checked against the raw, untrimmed name -- trimming first would
    // silently swallow the exact thing this is meant to catch.
    if name.ends_with(' ') || name.ends_with('.') {
        return Err("Preset name can't end with a space or a period.".to_string());
    }
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Preset name can't be empty.".to_string());
    }
    if let Some(bad) = trimmed
        .chars()
        .find(|c| WINDOWS_ILLEGAL_CHARS.contains(c) || c.is_control())
    {
        return Err(format!("Preset name can't contain '{bad}'."));
    }
    // The stem alone is what Windows reserves, even with an extension
    // this project would append itself (e.g. "NUL" is reserved whether
    // or not a preset extension would follow it).
    if WINDOWS_RESERVED_NAMES
        .iter()
        .any(|r| trimmed.eq_ignore_ascii_case(r))
    {
        return Err(format!(
            "\"{trimmed}\" is a reserved name on Windows and can't be used."
        ));
    }
    Ok(())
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

/// The bundled factory presets for `plugin_id` — ships with the app
/// itself (same convention as Drum Kit's own `assets/drumkits`,
/// `default_drumkit_browse_dir`'s exact `CARGO_MANIFEST_DIR` pattern).
/// Editable/overwritable by Save now, on request ("unprotect our
/// factory presets so I can edit them and overwrite them when I feel
/// they are good to go") — see `save_target_dir`, which resolves back
/// to this exact folder whenever the preset Save is acting on was
/// itself loaded from here. `None` if the plugin has no factory folder
/// (or it doesn't exist in this checkout) — a caller building the
/// picker's library list simply omits it then, same as an empty
/// sample-library list already renders as nothing today.
pub(crate) fn factory_preset_dir(plugin_id: &str) -> Option<PathBuf> {
    let short = plugin_id.rsplit('.').next().unwrap_or(plugin_id);
    let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/presets")).join(short);
    dir.is_dir().then_some(dir)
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
    dirs::document_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Slimphonic")
        .join("Presets")
        .join(short)
        .join("User")
}

/// Where Save actually writes, given the directory the currently loaded
/// preset (if any) came from: the exact same directory again if it was
/// the Factory one — so Save-ing a tweaked factory preset overwrites it
/// in place, the "unprotect factory" request above — else always the
/// User folder. No folder/library picker any more (removed on request,
/// "it is confusing"); Save resolves to exactly one of these two places
/// and says which without asking.
pub(crate) fn save_target_dir(plugin_id: &str, loaded_from: Option<&Path>) -> PathBuf {
    if let (Some(loaded_from), Some(factory)) = (loaded_from, factory_preset_dir(plugin_id)) {
        if loaded_from == factory {
            return factory;
        }
    }
    user_preset_dir(plugin_id)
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

    #[test]
    fn is_preset_file_matches_extension_case_insensitively() {
        let id = "com.slimphonic.triwave_synth";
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
    fn apply_preset_matches_by_name_clamps_and_skips_unknowns() {
        let controls = vec![control("Osc 1 Level", 0.0, 0.0, 1.0)];
        let mut params = HashMap::new();
        params.insert("Osc 1 Level".to_string(), 5.0); // out of range
        params.insert("Nonexistent Param".to_string(), 42.0); // no matching control
        let preset = PresetFile::new(
            "com.slimphonic.triwave_synth",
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
            "com.slimphonic.triwave_synth",
            String::new(),
            String::new(),
            String::new(),
            captured,
        );
        apply_preset(&preset, &controls);
        assert_eq!(controls[0].value.get(), 0.25);
        assert_eq!(controls[1].value.get(), -0.5);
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
        assert!(load_preset(&path, "com.slimphonic.triwave_synth").is_none());
        assert!(load_preset(&path, "com.slimphonic.other_synth").is_some());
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
        let id = "com.slimphonic.triwave_synth";
        std::fs::write(dir.join("Lead Pluck.triadic"), "{}").unwrap();
        assert!(find_existing_preset_case_insensitive(id, &dir, "lead pluck").is_some());
        assert!(find_existing_preset_case_insensitive(id, &dir, "LEAD PLUCK").is_some());
        assert!(find_existing_preset_case_insensitive(id, &dir, "Bass Pluck").is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_target_dir_defaults_to_user_with_nothing_loaded() {
        let id = "com.slimphonic.triwave_synth";
        assert_eq!(save_target_dir(id, None), user_preset_dir(id));
    }

    #[test]
    fn save_target_dir_defaults_to_user_when_loaded_from_somewhere_else() {
        let id = "com.slimphonic.triwave_synth";
        let elsewhere = std::env::temp_dir().join("some_other_preset_folder");
        assert_eq!(save_target_dir(id, Some(&elsewhere)), user_preset_dir(id));
    }

    #[test]
    fn user_preset_dir_is_a_distinct_subfolder_per_plugin() {
        let a = user_preset_dir("com.slimphonic.triwave_synth");
        let b = user_preset_dir("com.slimphonic.some_other_synth");
        assert_ne!(a, b, "each plugin's own User folder must not collide");
        assert_eq!(a.file_name().unwrap(), "User");
    }
}
