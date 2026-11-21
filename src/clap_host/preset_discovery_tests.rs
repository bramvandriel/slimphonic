//! Test-only: preset discovery (`preset_discovery.rs`) against the fake plugin's factory:
//! the declared file types and their caps, which presets a file holds for which plugin, a
//! plugin without a factory, and every provider destroyed.

use super::fake_plugin::{
    FakeDiscovery, FakeFactory, FakeState, CONTAINER_PRESET, FAKE_PLUGIN_ID, FAKE_PRESET,
    OTHER_PRESET,
};
use super::preset_discovery::{declared_file_types, presets_for, MAX_FILE_TYPES, MAX_STRING_BYTES};
use super::*;
use std::path::{Path, PathBuf};

/// A folder of the test's own, removed when it ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_preset_discovery_{name}_{}",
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

fn types(declared: &[(Option<&str>, Option<&str>)]) -> Arc<FakeState> {
    let state = Arc::new(FakeState::default());
    *state.discovery.lock_ignore_poison() = Some(FakeDiscovery {
        types: declared
            .iter()
            .map(|(n, e)| (n.map(str::to_string), e.map(str::to_string)))
            .collect(),
    });
    state
}

fn fxp() -> Arc<FakeState> {
    types(&[(Some("Fake preset"), Some("fxp"))])
}

fn declared(state: &Arc<FakeState>) -> Vec<super::preset_discovery::PresetFileType> {
    let factory = FakeFactory::new(state.clone());
    unsafe { declared_file_types(factory.discovery_factory()) }
}

fn find(
    state: &Arc<FakeState>,
    path: &Path,
) -> Result<Option<super::preset_discovery::PresetMatch>, String> {
    let factory = FakeFactory::new(state.clone());
    unsafe { presets_for(factory.discovery_factory(), path, FAKE_PLUGIN_ID) }
}

#[test]
fn the_declared_file_types_are_read_and_the_provider_is_destroyed() {
    let state = fxp();
    let list = declared(&state);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].extension, "fxp");
    assert_eq!(list[0].name, "Fake preset");
    assert_eq!(list[0].provider, "com.slimphonic.fake.presets");
    assert_eq!(state.discovery_creates.load(Ordering::Relaxed), 1);
    assert_eq!(state.discovery_destroys.load(Ordering::Relaxed), 1);
}

#[test]
fn a_wildcard_type_matches_every_file_and_a_dot_is_dropped() {
    let dir = TempDir::new("wildcard");
    let state = types(&[(None, None), (Some("x"), Some(".h2p"))]);
    let list = declared(&state);
    assert_eq!(list[0].extension, "", "a null extension means every file");
    assert_eq!(list[1].extension, "h2p");
    let any = dir.file("whatever.sfz", FAKE_PRESET);
    assert_eq!(
        find(&state, &any).unwrap().map(|m| m.load_key),
        Some(None),
        "a wildcard provider is asked about any file"
    );
}

#[test]
fn a_null_name_pointer_is_survived() {
    let state = types(&[(None, Some("fxp"))]);
    let list = declared(&state);
    assert_eq!(
        (list[0].name.as_str(), list[0].extension.as_str()),
        ("", "fxp")
    );
}

#[test]
fn a_provider_that_declares_100_types_is_capped_at_64() {
    let many: Vec<(Option<&str>, Option<&str>)> =
        (0..100).map(|_| (Some("t"), Some("a"))).collect();
    assert_eq!(declared(&types(&many)).len(), MAX_FILE_TYPES);
}

#[test]
fn an_overlong_string_is_cut_at_256_bytes_on_a_character_boundary() {
    // One ASCII byte, then two-byte characters: byte 256 falls inside one.
    let long = format!("a{}", "é".repeat(200));
    let state = types(&[(Some(&long), Some(&long))]);
    let list = declared(&state);
    assert_eq!(list[0].extension.len(), MAX_STRING_BYTES - 1);
    assert!(list[0].extension.chars().skip(1).all(|c| c == 'é'));
    assert_eq!(list[0].name, list[0].extension);
}

#[test]
fn a_file_for_this_plugin_gives_its_preset_and_one_for_another_does_not() {
    let dir = TempDir::new("ids");
    let state = fxp();
    assert_eq!(
        find(&state, &dir.file("a.fxp", FAKE_PRESET)),
        Ok(Some(super::preset_discovery::PresetMatch {
            load_key: None
        }))
    );
    assert_eq!(find(&state, &dir.file("b.fxp", OTHER_PRESET)), Ok(None));
    assert_eq!(find(&state, &dir.file("c.fxp", b"nothing here")), Ok(None));
    assert_eq!(state.discovery_creates.load(Ordering::Relaxed), 3 + 3);
    assert_eq!(
        state.discovery_creates.load(Ordering::Relaxed),
        state.discovery_destroys.load(Ordering::Relaxed)
    );
}

#[test]
fn a_container_with_two_presets_gives_the_load_key_of_this_plugins() {
    let dir = TempDir::new("container");
    let state = fxp();
    let found = find(&state, &dir.file("bank.fxp", CONTAINER_PRESET)).unwrap();
    assert_eq!(found.unwrap().load_key.as_deref(), Some("k2"));
}

#[test]
fn a_file_no_provider_declares_is_never_shown_to_a_provider() {
    let dir = TempDir::new("undeclared");
    let state = fxp();
    assert_eq!(find(&state, &dir.file("kit.sfz", FAKE_PRESET)), Ok(None));
    assert!(state.metadata_calls.lock_ignore_poison().is_empty());
    assert_eq!(
        find(&state, &dir.file("UPPER.FXP", FAKE_PRESET))
            .unwrap()
            .map(|m| m.load_key),
        Some(None),
        "extensions compare without case"
    );
}

#[test]
fn a_provider_that_cannot_read_the_file_gives_its_own_error() {
    let state = fxp();
    let result = find(&state, Path::new("/nonexistent/slimphonic/missing.fxp"));
    assert_eq!(result, Err("cannot read the file".to_string()));
}

#[test]
fn a_plugin_without_a_factory_declares_nothing_and_opens_no_file() {
    let state = Arc::new(FakeState::default());
    let factory = FakeFactory::new(state);
    assert!(factory.discovery_factory().is_null());
    unsafe {
        assert!(declared_file_types(std::ptr::null()).is_empty());
        assert_eq!(
            presets_for(std::ptr::null(), Path::new("a.fxp"), FAKE_PLUGIN_ID),
            Ok(None)
        );
    }
}

/// Measurement, not a gate: what the installed Sforzando does with a file handed to its
/// `clap.preset-load` although no provider names it, headless (no editor, no display).
/// Run: `cargo test --release sforzando_blind_offer -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "needs /usr/lib/clap/sforzando.clap; prints what the plugin does"]
fn sforzando_blind_offer_of_sfz_sf2_and_wav() {
    let path = Path::new("/usr/lib/clap/sforzando.clap");
    if !path.exists() {
        eprintln!("[sforzando] skipping: {} is absent", path.display());
        return;
    }
    let info = plugins_in_file(path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("Sforzando lists a plugin");

    let dir = TempDir::new("sforzando_probe");
    let tone: Vec<f32> = (0..44_100)
        .map(|i| 0.5 * (i as f32 * 440.0 * std::f32::consts::TAU / 44_100.0).sin())
        .collect();
    let wav = dir.0.join("x.wav");
    wav_writer::write_wav_f32(&wav, 1, 44_100, &tone).unwrap();
    let sfz = dir.file("probe.sfz", b"<region> sample=x.wav\n");
    let sf2 = find_sf2();
    if sf2.is_none() {
        eprintln!("[sforzando] no .sf2 on disk: that case is skipped");
    }
    let mut files = vec![("sfz", sfz), ("wav", wav)];
    files.extend(sf2.map(|p| ("sf2", p)));

    for (kind, file) in files {
        let (mut instrument, _) =
            instantiate_instrument(&info, 48_000, 256).expect("Sforzando loads");
        let before_peak = held_note_peak(instrument.as_mut());
        let before_state = clap_main(instrument.as_mut()).save_state();
        let accepted = clap_main(instrument.as_mut()).load_preset(file.to_str().unwrap(), None);
        // Give a background sample load time to land.
        std::thread::sleep(std::time::Duration::from_millis(500));
        let message = clap_main(instrument.as_mut()).take_preset_result();
        let after_state = clap_main(instrument.as_mut()).save_state();
        let after_peak = held_note_peak(instrument.as_mut());
        eprintln!(
            "[sforzando] {kind} ({}): returned {accepted}, on_error/result {message:?}, \
             state changed {} ({:?} -> {:?} bytes), peak before {before_peak:.4}, after {after_peak:.4}",
            file.display(),
            before_state != after_state,
            before_state.as_ref().map(Vec::len),
            after_state.as_ref().map(Vec::len),
        );
    }
}

fn clap_main(instrument: &mut dyn crate::instrument::Instrument) -> &mut ClapMainThread {
    instrument
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|i| i.main_thread_mut())
        .expect("CLAP main-thread half")
}

/// The peak of one note held for about half a second.
fn held_note_peak(instrument: &mut dyn crate::instrument::Instrument) -> f32 {
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        ..Default::default()
    };
    instrument.note_on(60, 100);
    let mut peak = 0.0f32;
    let mut block = vec![0.0f32; 512];
    for _ in 0..94 {
        block.fill(0.0);
        instrument.render(&mut block, 2, 48_000, 1.0, 1.0, &transport);
        peak = block.iter().fold(peak, |p, s| p.max(s.abs()));
    }
    instrument.note_off(60);
    instrument.reset();
    peak
}

/// A SoundFont on this machine, searched four folders deep.
fn find_sf2() -> Option<PathBuf> {
    fn walk(dir: &Path, depth: usize) -> Option<PathBuf> {
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() && depth > 0 {
                if let Some(found) = walk(&path, depth - 1) {
                    return Some(found);
                }
            } else if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("sf2"))
            {
                return Some(path);
            }
        }
        None
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    ["/usr/share/sounds", "/usr/share/soundfonts"]
        .iter()
        .map(PathBuf::from)
        .chain(home)
        .find_map(|root| walk(&root, 4))
}
