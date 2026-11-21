//! Test-only: the `.vstpreset` reader (`preset_file.rs`) on hand-built files, valid and
//! hostile: what it returns, and the reason it gives for each file it refuses; and a file
//! handed to a plugin's `Vst3Gui` (`load_file`) against the fake plugin.

use super::fake_plugin::{load, FakeConfig, FakeState, COMPONENT_CID};
use super::preset_file::{parse, read_capped, read_preset_file};
use super::*;
use crate::plugin_gui::{FileLoad, NativeGui};
use crate::plugin_source::SavedPluginState;
use std::path::PathBuf;

pub(super) const CLASS_HEX: &str = "00112233445566778899AABBCCDDEEFF";

/// A well-formed file with `chunks` in order, the list at the end as the SDK writes it.
pub(crate) fn vstpreset(class_hex: &str, chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"VST3");
    out.extend_from_slice(&1i32.to_le_bytes());
    out.extend_from_slice(class_hex.as_bytes());
    out.extend_from_slice(&0i64.to_le_bytes());
    let mut entries = Vec::new();
    for (id, data) in chunks {
        entries.push((**id, out.len() as i64, data.len() as i64));
        out.extend_from_slice(data);
    }
    let list_at = out.len() as i64;
    out[40..48].copy_from_slice(&list_at.to_le_bytes());
    out.extend_from_slice(b"List");
    out.extend_from_slice(&(entries.len() as i32).to_le_bytes());
    for (id, offset, size) in entries {
        out.extend_from_slice(&id);
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
    }
    out
}

fn refusal(bytes: &[u8]) -> String {
    parse(bytes).err().expect("the file is refused")
}

fn put_i64(bytes: &mut [u8], at: usize, value: i64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

#[test]
fn a_preset_with_component_and_controller_state_gives_both() {
    let bytes = vstpreset(
        CLASS_HEX,
        &[(b"Comp", b"component"), (b"Cont", b"controller")],
    );
    let preset = parse(&bytes).unwrap();
    assert_eq!(preset.class_id_hex, CLASS_HEX);
    assert_eq!(preset.state.component, b"component");
    assert_eq!(preset.state.controller.as_deref(), Some(&b"controller"[..]));
}

#[test]
fn a_preset_with_only_component_state_has_no_controller_state() {
    let preset = parse(&vstpreset(CLASS_HEX, &[(b"Comp", b"abc")])).unwrap();
    assert_eq!(preset.state.component, b"abc");
    assert_eq!(preset.state.controller, None);
}

#[test]
fn info_and_program_chunks_are_ignored_even_when_they_lie_outside_the_file() {
    let mut bytes = vstpreset(
        CLASS_HEX,
        &[(b"Info", b"<xml/>"), (b"Comp", b"c"), (b"Prog", b"p")],
    );
    // Info's entry: a size nobody could satisfy; it is never looked at.
    let list_at = i64::from_le_bytes(bytes[40..48].try_into().unwrap()) as usize;
    put_i64(&mut bytes, list_at + 8 + 12, i64::MAX);
    let preset = parse(&bytes).unwrap();
    assert_eq!(preset.state.component, b"c");
    assert_eq!(preset.state.controller, None);
}

#[test]
fn the_first_component_chunk_wins() {
    let bytes = vstpreset(CLASS_HEX, &[(b"Comp", b"first"), (b"Comp", b"second")]);
    assert_eq!(parse(&bytes).unwrap().state.component, b"first");
}

#[test]
fn a_file_with_the_wrong_magic_is_refused() {
    let mut bytes = vstpreset(CLASS_HEX, &[(b"Comp", b"c")]);
    bytes[0..4].copy_from_slice(b"RIFF");
    assert_eq!(refusal(&bytes), "it is not a .vstpreset (wrong header)");
}

#[test]
fn version_zero_and_a_negative_version_are_refused() {
    for version in [0i32, -1] {
        let mut bytes = vstpreset(CLASS_HEX, &[(b"Comp", b"c")]);
        bytes[4..8].copy_from_slice(&version.to_le_bytes());
        assert_eq!(refusal(&bytes), "its version is not one that is known");
    }
}

#[test]
fn a_truncated_header_list_or_chunk_is_refused() {
    let bytes = vstpreset(CLASS_HEX, &[(b"Comp", b"component")]);
    assert_eq!(refusal(&bytes[..47]), "it is too short to be a .vstpreset");
    // Cut inside the chunk list's entries.
    assert_eq!(
        refusal(&bytes[..bytes.len() - 5]),
        "its chunk list runs past the end of the file"
    );
    // Cut before the list header.
    assert_eq!(
        refusal(&bytes[..52]),
        "its chunk list lies outside the file"
    );
    // The chunk's data cut, its entry intact: the entry is moved to claim more than there is.
    let mut bytes = bytes;
    let list_at = i64::from_le_bytes(bytes[40..48].try_into().unwrap()) as usize;
    put_i64(&mut bytes, list_at + 8 + 12, 10_000);
    assert_eq!(refusal(&bytes), "a chunk lies outside the file");
}

#[test]
fn an_offset_or_size_past_the_end_is_refused() {
    let good = vstpreset(CLASS_HEX, &[(b"Comp", b"c")]);
    let list_at = i64::from_le_bytes(good[40..48].try_into().unwrap()) as usize;
    let mut offset = good.clone();
    put_i64(&mut offset, list_at + 8 + 4, good.len() as i64);
    assert_eq!(refusal(&offset), "a chunk lies outside the file");
    let mut list = good.clone();
    put_i64(&mut list, 40, good.len() as i64);
    assert_eq!(refusal(&list), "its chunk list lies outside the file");
}

#[test]
fn offsets_and_sizes_that_overflow_or_are_negative_are_refused() {
    let good = vstpreset(CLASS_HEX, &[(b"Comp", b"c")]);
    let list_at = i64::from_le_bytes(good[40..48].try_into().unwrap()) as usize;
    for (at, value) in [
        (list_at + 8 + 4, i64::MAX),
        (list_at + 8 + 4, -1),
        (list_at + 8 + 12, i64::MAX),
        (list_at + 8 + 12, -8),
        (list_at + 8 + 4, i64::MIN),
    ] {
        let mut bytes = good.clone();
        put_i64(&mut bytes, at, value);
        assert_eq!(refusal(&bytes), "a chunk lies outside the file", "{value}");
    }
    // Offset and size each in range but summing past i64.
    let mut bytes = good.clone();
    put_i64(&mut bytes, list_at + 8 + 4, i64::MAX);
    put_i64(&mut bytes, list_at + 8 + 12, i64::MAX);
    assert_eq!(refusal(&bytes), "a chunk lies outside the file");
    for list in [-1, i64::MIN, i64::MAX] {
        let mut bytes = good.clone();
        put_i64(&mut bytes, 40, list);
        assert_eq!(refusal(&bytes), "its chunk list lies outside the file");
    }
}

#[test]
fn a_huge_or_negative_chunk_count_is_refused_without_reading_that_many() {
    let good = vstpreset(CLASS_HEX, &[(b"Comp", b"c")]);
    let list_at = i64::from_le_bytes(good[40..48].try_into().unwrap()) as usize;
    for count in [65i32, i32::MAX] {
        let mut bytes = good.clone();
        bytes[list_at + 4..list_at + 8].copy_from_slice(&count.to_le_bytes());
        assert_eq!(refusal(&bytes), "it lists too many chunks");
    }
    let mut bytes = good.clone();
    bytes[list_at + 4..list_at + 8].copy_from_slice(&(-1i32).to_le_bytes());
    assert_eq!(refusal(&bytes), "its chunk list is damaged");
    // A count the file's own length cannot hold.
    let mut bytes = good;
    bytes[list_at + 4..list_at + 8].copy_from_slice(&64i32.to_le_bytes());
    assert_eq!(
        refusal(&bytes),
        "its chunk list runs past the end of the file"
    );
}

#[test]
fn a_damaged_list_marker_is_refused() {
    let mut bytes = vstpreset(CLASS_HEX, &[(b"Comp", b"c")]);
    let list_at = i64::from_le_bytes(bytes[40..48].try_into().unwrap()) as usize;
    bytes[list_at..list_at + 4].copy_from_slice(b"Lost");
    assert_eq!(refusal(&bytes), "its chunk list is damaged");
}

#[test]
fn a_preset_without_component_state_is_refused() {
    let bytes = vstpreset(CLASS_HEX, &[(b"Cont", b"x"), (b"Info", b"y")]);
    assert_eq!(refusal(&bytes), "it holds no plugin state (no Comp chunk)");
    assert_eq!(
        refusal(&vstpreset(CLASS_HEX, &[])),
        "it holds no plugin state (no Comp chunk)"
    );
}

#[test]
fn a_class_id_that_is_not_hex_is_refused() {
    let bytes = vstpreset("0011223344556677889900AABBCCDDEG", &[(b"Comp", b"c")]);
    assert_eq!(refusal(&bytes), "its class id is not 32 hex digits");
}

/// A folder of the test's own, removed when it ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_vstpreset_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, content).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_file_is_read_from_disk_and_a_missing_one_gives_a_reason() {
    let dir = TempDir::new("disk");
    let path = dir.file("a.vstpreset", &vstpreset(CLASS_HEX, &[(b"Comp", b"c")]));
    assert_eq!(read_preset_file(&path).unwrap().state.component, b"c");
    let reason = read_preset_file(&dir.0.join("none.vstpreset"))
        .err()
        .unwrap();
    assert!(reason.starts_with("it cannot be read"), "{reason}");
}

#[test]
fn a_file_over_the_cap_is_refused_before_it_is_parsed() {
    let dir = TempDir::new("cap");
    let bytes = vstpreset(CLASS_HEX, &[(b"Comp", b"component")]);
    let path = dir.file("big.vstpreset", &bytes);
    let cap = bytes.len() as u64;
    assert!(read_capped(&path, cap).is_ok(), "exactly at the cap");
    assert_eq!(
        read_capped(&path, cap - 1).err().unwrap(),
        "it is too large to be a preset"
    );
}

/// A cheap deterministic byte source, so a failure reproduces.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

#[test]
fn random_bytes_and_mangled_presets_never_panic() {
    let good = vstpreset(
        CLASS_HEX,
        &[(b"Comp", b"component"), (b"Cont", b"controller")],
    );
    for len in [0, 1, 3, 4, 8, 47, 48, 49, 55, 56, 76, 100, 300, 4096] {
        for seed in 0..40 {
            let _ = parse(&noise(len, seed));
            // The real header with noise behind it, and a good file with one byte mangled.
            let mut headed = good[..48.min(len)].to_vec();
            headed.extend(noise(len.saturating_sub(48), seed));
            let _ = parse(&headed);
            let mut mangled = good.clone();
            let at = (seed as usize * 7 + len) % mangled.len();
            mangled[at] = noise(1, seed + len as u64)[0];
            let _ = parse(&mangled);
        }
    }
}

/// The fake's own class id as a `.vstpreset` writes it (upper case, as the SDK does).
fn own_class_hex() -> String {
    crate::plugin_key::vst3_class_id_hex(&COMPONENT_CID).to_ascii_uppercase()
}

fn fake_gui(split: bool) -> (Arc<FakeState>, Box<Vst3Gui>) {
    let state = FakeState::new(FakeConfig {
        split,
        audio_in: true,
    });
    let loaded = load(&state, None, BusKind::Audio).expect("loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    drop(parts.core);
    (state, parts.gui)
}

#[test]
fn a_preset_for_this_plugin_loads_its_component_and_controller_state() {
    let dir = TempDir::new("loads");
    for (split, hex) in [
        (false, own_class_hex()),
        (true, own_class_hex().to_ascii_lowercase()),
    ] {
        let (state, mut gui) = fake_gui(split);
        assert!(gui.loads_files());
        let path = dir.file(
            "Warm.vstpreset",
            &vstpreset(&hex, &[(b"Comp", &[51, 204]), (b"Cont", &[9, 8, 7])]),
        );
        let dirty = gui.readouts().state_dirty_epoch();
        assert_eq!(gui.load_file(&path), FileLoad::Loaded);
        assert_eq!(*state.component_state.lock().unwrap(), vec![51, 204]);
        assert_eq!(*state.controller_state.lock().unwrap(), vec![9, 8, 7]);
        assert_eq!(gui.controls[0].value.get(), 51.0 / 255.0, "controls follow");
        assert_eq!(
            gui.readouts().state_dirty_epoch(),
            dirty + 1,
            "an unsaved change"
        );
    }
}

#[test]
fn a_preset_for_another_plugin_or_another_kind_of_file_is_not_offered() {
    let dir = TempDir::new("foreign");
    let (state, mut gui) = fake_gui(false);
    let other = dir.file(
        "Theirs.vstpreset",
        &vstpreset(&"AB".repeat(16), &[(b"Comp", &[1, 2])]),
    );
    assert_eq!(
        gui.load_file(&other),
        FileLoad::NotOffered("it is a preset for another plugin".to_string())
    );
    let sfz = dir.file("Kit.sfz", b"<region>");
    assert_eq!(
        gui.load_file(&sfz),
        FileLoad::NotOffered("it lists only .vstpreset files".to_string())
    );
    assert!(
        state.component_state.lock().unwrap().is_empty(),
        "untouched"
    );
}

#[test]
fn a_damaged_preset_is_refused_with_the_reader_s_reason_and_a_refusing_plugin_without() {
    let dir = TempDir::new("damaged");
    let (state, mut gui) = fake_gui(false);
    let mut bytes = vstpreset(&own_class_hex(), &[(b"Comp", &[1, 2])]);
    bytes.truncate(60);
    assert_eq!(
        gui.load_file(&dir.file("Cut.vstpreset", &bytes)),
        FileLoad::Refused(Some(
            "its chunk list runs past the end of the file".to_string()
        ))
    );
    state.set_fail("component.setState");
    let good = dir.file(
        "Good.vstpreset",
        &vstpreset(&own_class_hex(), &[(b"Comp", &[1, 2])]),
    );
    assert_eq!(gui.load_file(&good), FileLoad::Refused(None));
}

#[test]
fn a_state_made_of_encoded_bytes_decodes_back_through_the_plugin() {
    let (_state, mut gui) = fake_gui(false);
    let saved = Vst3SavedState {
        component: vec![5],
        controller: Some(vec![6]),
    };
    let Some(SavedPluginState::Vst3(back)) = gui.decode_state(saved.encode()) else {
        panic!("a VST3 state");
    };
    assert_eq!((back.component, back.controller), (vec![5], Some(vec![6])));
    assert!(gui.decode_state(vec![1, 2]).is_none(), "not an encoding");
}
