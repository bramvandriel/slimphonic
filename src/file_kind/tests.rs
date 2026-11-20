use super::*;

#[test]
fn every_listed_extension_classifies_to_its_kind_in_any_case() {
    for kind in FileKind::LISTED {
        for ext in kind.extensions() {
            let mixed: String = ext
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    if i % 2 == 0 {
                        c.to_ascii_uppercase()
                    } else {
                        c
                    }
                })
                .collect();
            for spelled in [ext.to_string(), ext.to_uppercase(), mixed] {
                let path = format!("some dir/file.{spelled}");
                assert_eq!(FileKind::of(Path::new(&path)), kind, "{path}");
                assert!(kind.is(Path::new(&path)), "{path}");
            }
        }
    }
}

#[test]
fn the_tables_are_lower_case_and_no_extension_is_in_two_of_them() {
    let all: Vec<&str> = FileKind::LISTED
        .iter()
        .flat_map(|kind| kind.extensions().iter().copied())
        .collect();
    for (i, ext) in all.iter().enumerate() {
        assert_eq!(*ext, ext.to_lowercase(), "{ext}");
        assert!(!ext.starts_with('.'), "{ext}");
        assert!(!all[i + 1..].contains(ext), "{ext} is in two tables");
    }
    assert!(FileKind::Other.extensions().is_empty());
}

#[test]
fn the_audio_table_is_audio_decodes_own() {
    assert_eq!(FileKind::Audio.extensions(), audio_decode::AUDIO_EXTENSIONS);
}

#[test]
fn a_path_without_a_listed_extension_is_other() {
    for path in [
        "readme",
        ".wav",
        "samples/",
        "my.kits/readme",
        "notes.txt",
        "kick.wav.bak",
        "",
    ] {
        assert_eq!(FileKind::of(Path::new(path)), FileKind::Other, "{path:?}");
    }
}

#[test]
fn kit_files_are_kits_in_any_case() {
    for path in ["Kit.SFZ", "kit.Idf", "drums/full_kit.sfz"] {
        assert_eq!(FileKind::of(Path::new(path)), FileKind::Kit, "{path}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_non_utf8_extension_is_other() {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::OsStr::from_bytes(b"kick.w\xffav");
    assert_eq!(FileKind::of(Path::new(name)), FileKind::Other);
}

#[test]
fn has_extension_ignores_case_and_wants_a_real_extension() {
    assert!(has_extension(Path::new("Lead.TRIADIC"), &["triadic"]));
    assert!(!has_extension(Path::new("triadic"), &["triadic"]));
    assert!(!has_extension(Path::new("Lead.json"), &["triadic"]));
}

#[test]
fn a_kind_is_described_with_the_extensions_of_its_own_table() {
    assert_eq!(
        FileKind::Kit.described().as_deref(),
        Some("a kit file (.sfz, .idf)")
    );
    assert_eq!(
        FileKind::Midi.described().as_deref(),
        Some("a MIDI file (.mid, .midi)")
    );
    let audio = FileKind::Audio.described().unwrap();
    assert!(audio.starts_with("an audio file (.wav, "), "{audio}");
    for ext in FileKind::Audio.extensions() {
        assert!(audio.contains(&format!(".{ext}")), "{audio} names .{ext}");
    }
    assert_eq!(FileKind::Other.described(), None);
}

#[test]
fn a_project_is_a_file_named_project_json_or_a_folder_holding_one() {
    let dir = std::env::temp_dir().join(format!("slimphonic_file_kind_{}", std::process::id()));
    let plain = dir.join("plain");
    let project = dir.join("song");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("project.json"), "{}").unwrap();
    assert_eq!(FileKind::of_dropped(&project), FileKind::Project);
    assert_eq!(
        FileKind::of_dropped(&project.join("project.json")),
        FileKind::Project
    );
    assert_eq!(
        FileKind::of(&project.join("project.json")),
        FileKind::Project
    );
    assert_eq!(FileKind::of_dropped(&plain), FileKind::Other);
    assert_eq!(
        FileKind::of(&project),
        FileKind::Other,
        "of never looks at the disk"
    );
    assert_eq!(FileKind::project_folder(&project), Some(project.as_path()));
    assert_eq!(
        FileKind::project_folder(&project.join("project.json")),
        Some(project.as_path())
    );
    std::fs::remove_dir_all(&dir).ok();
}
