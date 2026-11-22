//! The Slim Piano's factory presets: each one's changes from the plugin's defaults, written as a
//! `.piano` preset file into `assets/presets/piano/` (every parameter explicit), and the checks
//! that the committed files are what this table says.
//!
//! The generator writes a file only when it does not exist yet, so an edit by ear survives:
//! `SLIMPHONIC_PRESETS_OUT=assets/presets/piano cargo test write_piano_factory_presets --
//! --ignored --nocapture`

use std::collections::HashMap;
use std::path::PathBuf;

use crate::presets::{self, PresetFile};

const ID: &str = crate::BUNDLED_PIANO_ID;

/// The plugin's parameters as `plugins/slimphonic_piano/src/params.rs` declares them: name,
/// minimum, maximum, default.
const PARAMS: [(&str, f32, f32, f32); 14] = [
    ("Tone", 0.0, 1.0, 0.5),
    ("Touch", 0.0, 1.0, 0.5),
    ("Resonance", 0.0, 1.0, 0.5),
    ("Mechanics", 0.0, 1.0, 0.3),
    ("Width", 0.0, 1.3, 1.0),
    ("Level", -24.0, 6.0, 0.0),
    ("Tune", -50.0, 50.0, 0.0),
    ("Polyphony", 16.0, 128.0, 64.0),
    ("Pedal", 0.0, 1.0, 0.0),
    ("Sound", 0.0, 1.0, 0.0),
    ("Tremolo", 0.0, 1.0, 0.0),
    ("Chorus", 0.0, 1.0, 0.0),
    ("Drive", 0.0, 1.0, 0.0),
    ("Tremolo rate", 1.0, 10.0, 4.5),
];

struct Preset {
    name: &'static str,
    comment: &'static str,
    /// What differs from the defaults.
    set: &'static [(&'static str, f32)],
}

const PRESETS: [Preset; 4] = [
    Preset {
        name: "Init",
        comment: "The plugin's defaults: the grand.",
        set: &[],
    },
    Preset {
        name: "Pop",
        comment: "A bright, wide grand with little mechanical noise.",
        set: &[
            ("Tone", 0.7),
            ("Width", 0.8),
            ("Mechanics", 0.15),
            ("Resonance", 0.4),
        ],
    },
    Preset {
        name: "Soft",
        comment: "A dark, close grand that answers a light touch, with a ringing bank.",
        set: &[
            ("Tone", 0.25),
            ("Touch", 0.35),
            ("Mechanics", 0.5),
            ("Resonance", 0.6),
        ],
    },
    Preset {
        name: "Electric",
        comment: "The electric piano with a little tremolo, chorus and drive.",
        set: &[
            ("Sound", 1.0),
            ("Tone", 0.55),
            ("Resonance", 0.15),
            ("Tremolo", 0.35),
            ("Chorus", 0.25),
            ("Drive", 0.25),
        ],
    },
];

fn defaults() -> HashMap<String, f32> {
    PARAMS
        .iter()
        .map(|(name, _, _, default)| (name.to_string(), *default))
        .collect()
}

fn factory_dir() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/presets/piano"))
}

fn path_of(preset: &Preset) -> PathBuf {
    factory_dir().join(format!("{}.{}", preset.name, presets::preset_extension(ID)))
}

fn preset_file(preset: &Preset) -> PresetFile {
    let mut params = defaults();
    for (name, value) in preset.set {
        params.insert(name.to_string(), *value);
    }
    PresetFile {
        format_version: 1,
        plugin_id: ID.to_string(),
        author: "Slimphonic".to_string(),
        category: if preset.name == "Init" {
            "Template"
        } else {
            "Keys"
        }
        .to_string(),
        comment: preset.comment.to_string(),
        params,
        state: None,
    }
}

#[test]
#[ignore = "writes the factory presets; run by hand"]
fn write_piano_factory_presets() {
    let out = std::env::var("SLIMPHONIC_PRESETS_OUT").expect("SLIMPHONIC_PRESETS_OUT");
    for preset in &PRESETS {
        let path = PathBuf::from(&out).join(path_of(preset).file_name().unwrap());
        if path.exists() {
            println!("kept {path:?}");
        } else {
            presets::save_preset(&path, &preset_file(preset)).unwrap();
            println!("wrote {path:?}");
        }
    }
}

#[test]
fn each_piano_factory_preset_sets_exactly_what_the_plan_lists_in_range() {
    for preset in &PRESETS {
        let path = path_of(preset);
        let file = presets::read_preset(&path, ID).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let mut expected = defaults();
        for (name, value) in preset.set {
            expected.insert(name.to_string(), *value);
        }
        assert_eq!(file.params, expected, "{path:?}");
        for (name, min, max, _) in PARAMS {
            let value = file.params[name];
            assert!((min..=max).contains(&value), "{path:?}: {name} = {value}");
        }
    }
}

#[test]
fn the_piano_factory_folder_lists_three_presets_and_keeps_init_for_its_button() {
    let dir = presets::factory_preset_dir(ID).expect("assets/presets/piano");
    let names: Vec<String> = presets::listed_presets(ID, &dir)
        .iter()
        .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["Electric", "Pop", "Soft"]);
    assert!(path_of(&PRESETS[0]).is_file());
    assert_eq!(PRESETS[0].set.len(), 0, "Init is the plugin's defaults");
}

#[test]
fn a_piano_preset_loads_onto_controls_through_apply_preset() {
    use crate::atomic_value::AtomicF32;
    use std::sync::Arc;
    let controls: Vec<_> = PARAMS
        .iter()
        .map(|(name, min, max, default)| {
            crate::effects::EffectControl::new(
                name.to_string(),
                Arc::new(AtomicF32::new(*default)),
                *min,
                *max,
                *default,
            )
        })
        .collect();
    let file = presets::read_preset(&path_of(&PRESETS[3]), ID).unwrap();
    presets::apply_preset(&file, &controls);
    let value = |name: &str| {
        crate::effects::find_control(&controls, name)
            .unwrap()
            .value
            .get()
    };
    assert_eq!(value("Sound"), 1.0);
    assert_eq!(value("Drive"), 0.25);
    assert_eq!(value("Width"), 1.0);
}
