//! The reader on synthetic records: attribution, the Status wording and untrusted files.

use super::*;
use crate::platform::signals::{RECORD_MAGIC, RECORD_VERSION};
use crate::plugin_format::PluginFormat;
use test_tmp::TestDir;

pub(super) const OWN: &str = "/home/u/slimphonic/target/release/slimphonic";
const SEGV: i32 = 11;

const MAPS: &str = "\
55a000000000-55a000100000 r-xp 00000000 08:01 1   /home/u/slimphonic/target/release/slimphonic
7f0000100000-7f0000200000 r-xp 00001000 08:01 2   /usr/lib/clap/Vital.clap
7f0000300000-7f0000400000 r-xp 00020000 08:01 3   /usr/lib/x86_64-linux-gnu/libc.so.6
7f0000500000-7f0000600000 r-xp 00000000 08:01 4   /home/u/.vst3/Foo.vst3/Contents/x86_64-linux/Foo.so
7f0000700000-7f0000800000 r-xp 00000000 08:01 5   /home/u/bundled/gate/gate.clap
7f0000900000-7f0000a00000 r-xp 00000000 08:01 6   /opt/other/libodd.so
7f0000d00000-7f0000e00000 r-xp 00000000 08:01 8   /home/u/.ladspa/cmt.so
7f0000b00000-7f0000c00000 rw-p 00000000 08:01 7   /home/u/bundled/gate/gate.clap
7ffc00000000-7ffc00100000 rw-p 00000000 00:00 0   [stack]
";

fn clap_key(id: &str) -> Option<PluginKey> {
    Some(PluginKey::new(PluginFormat::Clap, id))
}

fn vst3_key(id: &str) -> Option<PluginKey> {
    Some(PluginKey::new(PluginFormat::Vst3, id))
}

/// Foo's bundle holds two plugins; the LADSPA file's plugin has no key.
fn known() -> Vec<KnownPlugin> {
    let plugin = |name: &str, path: &str, bundled, key| KnownPlugin {
        name: name.into(),
        path: path.into(),
        bundled,
        key,
    };
    vec![
        plugin(
            "Vital",
            "/usr/lib/clap/Vital.clap",
            false,
            clap_key("audio.vital"),
        ),
        plugin("Foo", "/home/u/.vst3/Foo.vst3", false, vst3_key("f00a")),
        plugin(
            "Foo Mono",
            "/home/u/.vst3/Foo.vst3",
            false,
            vst3_key("f00b"),
        ),
        plugin(
            "Slim Gate",
            "/home/u/bundled/gate/gate.clap",
            true,
            clap_key("org.slimphonic.gate"),
        ),
        plugin("CMT", "/home/u/.ladspa/cmt.so", false, None),
    ]
}

/// A SIGSEGV record file's bytes: the header, the stack words and the maps text.
pub(super) fn record_bytes(instruction: u64, stack: &[u64], maps: &str) -> Vec<u8> {
    signal_record_bytes(SEGV, 1, instruction, stack, maps)
}

/// `record_bytes` with the header's `signal` and `code` (an exit record: `EXIT_RECORD_SIGNAL`
/// and the exit status).
pub(super) fn signal_record_bytes(
    signal: i32,
    code: i32,
    instruction: u64,
    stack: &[u64],
    maps: &str,
) -> Vec<u8> {
    let mut thread = [0u8; 16];
    thread[..15].copy_from_slice(b"sandbox-audio\n\0");
    let header = RecordHeader {
        magic: RECORD_MAGIC,
        version: RECORD_VERSION,
        signal,
        code,
        stack_words: stack.len() as u32,
        fault_address: 0x10,
        instruction,
        stack_pointer: 0x7ffc00000100,
        thread,
    };
    let mut bytes = Vec::new();
    // SAFETY: a `repr(C)` header of integers and bytes with no padding.
    bytes.extend_from_slice(unsafe {
        std::slice::from_raw_parts(std::ptr::from_ref(&header).cast::<u8>(), HEADER_BYTES)
    });
    for word in stack {
        bytes.extend_from_slice(&word.to_ne_bytes());
    }
    bytes.extend_from_slice(maps.as_bytes());
    bytes
}

fn verdict(instruction: u64, stack: &[u64]) -> Verdict {
    Record::parse(&record_bytes(instruction, stack, MAPS))
        .expect("a valid record")
        .attribute(&known(), Path::new(OWN))
}

#[test]
fn a_plugin_at_the_instruction_pointer_is_named_with_its_file_offset() {
    let v = verdict(0x7f0000100000 + 0x20, &[0x55a000000040]);
    assert_eq!(
        v.status_line(),
        "Slimphonic crashed last time (SIGSEGV) in Vital (Vital.clap +0x1020), thread sandbox-audio"
    );
}

#[test]
fn libc_at_the_instruction_pointer_with_a_plugin_on_the_stack_is_probably_the_plugin() {
    // 0x1234 is no address; the libc word is system; the first plugin word is the suspect.
    let v = verdict(
        0x7f0000300000 + 0x99,
        &[0x1234, 0x7f0000300010, 0x7f0000500040, 0x55a000000040],
    );
    assert_eq!(
        v.status_line(),
        "Slimphonic crashed last time (SIGSEGV) probably in Foo (Foo.so +0x40, via libc.so.6), thread sandbox-audio"
    );
    assert_eq!(v.frames.len(), 2);
    let block = v.block();
    assert!(
        block.contains("instruction 0x7f0000300099: libc.so.6 +0x20099"),
        "{block}"
    );
    assert!(block.contains("Foo.so +0x40, slimphonic +0x40"), "{block}");
}

#[test]
fn the_own_executable_and_a_bundled_plugin_are_named_as_such() {
    let own = verdict(0x55a000000040, &[]);
    assert!(own
        .status_line()
        .contains("in Slimphonic's own code (slimphonic +0x40)"));
    let gate = verdict(0x7f0000700010, &[]);
    assert!(gate
        .status_line()
        .contains("in Slim Gate (built in) (gate.clap +0x10)"));
}

#[test]
fn an_unknown_file_outside_the_system_is_named_by_its_file_name() {
    let v = verdict(0x7f0000900000 + 8, &[]);
    assert!(
        v.status_line().contains("in libodd.so (libodd.so +0x8)"),
        "{}",
        v.status_line()
    );
}

#[test]
fn data_pages_on_the_stack_are_not_suspects() {
    // 0x7f0000b00010 is a writable page of the gate: not code, so no frame.
    let v = verdict(0x7f0000300000, &[0x7f0000b00010, 0x7ffc00000010]);
    assert!(v.frames.is_empty());
}

#[test]
fn a_crash_nothing_can_place_says_so_and_names_the_signal() {
    let v = verdict(0x10, &[0x1, 0x2, 0x7f0000300010]);
    assert_eq!(
        v.status_line(),
        "Slimphonic crashed last time (SIGSEGV), in code it could not place, thread sandbox-audio"
    );
    assert!(v.block().contains("instruction 0x10: in no mapped file"));
}

/// A Windows record reads the same on every host, whatever the case the loader spelled a path in.
#[test]
fn a_windows_record_names_the_cause_and_the_plugin_or_library() {
    const MODULES: &str = "\
7ff600000000-7ff600100000 r-xp 00000000 00:00 0 C:\\Program Files\\Slimphonic\\slimphonic.exe
7ffa00100000-7ffa00200000 r-xp 00000000 00:00 0 C:\\Program Files\\Common Files\\CLAP\\Vital.clap
7ffa00300000-7ffa00400000 r-xp 00000000 00:00 0 C:\\WINDOWS\\SYSTEM32\\ntdll.dll
";
    const VITAL: u64 = 0x7ffa00100020;
    const NTDLL: u64 = 0x7ffa00300010;
    let known = [KnownPlugin {
        name: "Vital".into(),
        path: r"c:\program files\common files/clap\vital.clap".into(),
        bundled: false,
        key: None,
    }];
    let own = Path::new(r"c:\Program Files\Slimphonic\Slimphonic.exe");
    let in_vital = " in Vital (Vital.clap +0x20)";
    let probably = " probably in Vital (Vital.clap +0x20, via ntdll.dll)";
    let own_code = " in Slimphonic's own code (slimphonic.exe +0x40)";
    let nowhere = ", in code it could not place";
    for (code, cause, instruction, stack, place) in [
        (0xC0000005u32, "access violation", VITAL, vec![], in_vital),
        (
            0xC0000005,
            "access violation",
            NTDLL,
            vec![0x1234, NTDLL, VITAL],
            probably,
        ),
        (0xC000001D, "illegal instruction", 0x10, vec![], nowhere),
        (
            0xC00000FD,
            "stack overflow",
            0x7ff600000040,
            vec![],
            own_code,
        ),
        (0xC0000094, "division by zero", NTDLL, vec![NTDLL], nowhere),
        (0xC000008E, "floating-point error", VITAL, vec![], in_vital),
        (0xC0000006, "in-page error", VITAL, vec![], in_vital),
        (0xC0000409, "exception 0xC0000409", VITAL, vec![], in_vital),
    ] {
        let signal = EXCEPTION_RECORD_SIGNAL;
        let bytes = signal_record_bytes(signal, code as i32, instruction, &stack, MODULES);
        let verdict = Record::parse(&bytes).unwrap().attribute(&known, own);
        assert_eq!(
            verdict.status_line(),
            format!("Slimphonic crashed last time ({cause}){place}, thread sandbox-audio")
        );
    }
}

#[test]
fn crash_protection_is_named_only_where_the_sandbox_exists() {
    let (line, _) = report(0x7f0000100000 + 0x20, &[]);
    let named = line.contains("Crash protection");
    assert_eq!(named, crate::plugin_sandbox::AVAILABLE, "{line}");
}

#[test]
fn a_record_claiming_more_than_it_holds_is_refused() {
    let mut bytes = record_bytes(0, &[1, 2, 3], "");
    bytes.truncate(HEADER_BYTES + 8);
    assert!(Record::parse(&bytes).is_none());
    assert!(Record::parse(&bytes[..10]).is_none());
    assert!(
        Record::parse(b"not a record at all, just text, long enough to hold a header ......")
            .is_none()
    );
}

#[test]
fn bad_files_give_a_warning_and_are_deleted_and_good_ones_are_reported_once() {
    let dir = TestDir::new("reader");
    let good = record_bytes(0x55a000000040, &[], MAPS);
    std::fs::write(dir.join("1.crash"), &good).unwrap();
    std::fs::write(dir.join("2.crash"), &good[..HEADER_BYTES - 5]).unwrap();
    std::fs::write(dir.join("3.crash"), b"").unwrap();
    std::fs::write(dir.join("4.crash"), vec![0xff; 4096]).unwrap();
    std::fs::write(dir.join("notes.txt"), "keep").unwrap();
    let mut prefs = prefs();
    let lines = report_directory(dir.path(), &known(), Path::new(OWN), &mut prefs, &mut None);
    assert_eq!(lines.len(), 4);
    assert!(lines[0].contains("in Slimphonic's own code"), "{lines:?}");
    assert!(
        lines[1..]
            .iter()
            .all(|l| l == "A crash record could not be read"),
        "{lines:?}"
    );
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(left, ["notes.txt"]);
    let again = report_directory(dir.path(), &known(), Path::new(OWN), &mut prefs, &mut None);
    assert!(again.is_empty());
}

#[test]
fn the_report_details_name_the_library_that_crashed_and_no_path_user_or_song() {
    let maps = "\
7f0000100000-7f0000200000 r-xp 00000000 08:01 2   /home/secretuser/.clap/Foo.clap
7f0000300000-7f0000400000 rw-p 00000000 08:01 3   /home/secretuser/Songs/MySong/take.wav
";
    for (instruction, says) in [
        (0x7f0000100040, "SIGSEGV in Foo.clap, "),
        (0x7f0000300040, "SIGSEGV in unplaced code, "),
    ] {
        crate::settings::with_temp_config_home(|| {
            let dir = TestDir::new("details");
            std::fs::write(dir.join("1.crash"), record_bytes(instruction, &[], maps)).unwrap();
            let mut app = crate::SlimphonicApp::for_test();
            // A backend we have no name for, named after a device.
            let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((44_100, 96_000));
            let backend = backend.named("secretuser Scarlett (hw:2)");
            let engine = crate::audio::AudioEngine::with_backend(Box::new(backend));
            app.audio = Some(engine.expect("the fake device opens"));
            let (own, mut prefs) = (Path::new(OWN), prefs());
            let last = &mut app.dialogs.last_crash;
            report_directory(dir.path(), &[], own, &mut prefs, last);
            let details = app.about_details();
            assert!(
                details.contains(&format!("last crash: {says}")),
                "{details}"
            );
            assert!(details.contains(", other "), "{details}");
            for secret in [
                "secretuser",
                "Scarlett",
                "/home",
                "MySong",
                "take.wav",
                "sandbox-audio",
            ] {
                assert!(!details.contains(secret), "{secret}: {details}");
            }
        });
    }
}

#[test]
fn the_newest_crash_record_is_the_one_summed_up() {
    let dir = TestDir::new("newest");
    // The first by name is the newer one.
    for (file, instruction, age) in [("1.crash", 0x7f0000100040, 0), ("2.crash", 0x10, 3600)] {
        let path = dir.join(file);
        std::fs::write(&path, record_bytes(instruction, &[], MAPS)).unwrap();
        let written = SystemTime::now() - std::time::Duration::from_secs(age);
        let handle = std::fs::File::options().write(true).open(&path).unwrap();
        handle.set_modified(written).unwrap();
    }
    let mut last = None;
    crate::settings::with_temp_config_home(|| {
        report_directory(
            dir.path(),
            &known(),
            Path::new(OWN),
            &mut prefs(),
            &mut last,
        );
    });
    let last = last.expect("a summary");
    assert!(last.starts_with("SIGSEGV in Vital.clap, "), "{last}");
}

pub(super) fn prefs() -> PluginPrefs {
    let mut warnings = crate::load_safety::LoadWarnings::default();
    PluginPrefs::from_catalog(&crate::web_catalog::manifest::Catalog::embedded(
        &mut warnings,
    ))
}

/// One record whose instruction is `instruction` and whose stack is `stack`, reported into
/// fresh prefs under a temp settings folder: the Status line and the keys that came out
/// sandboxed (in memory and in the saved file).
fn report(instruction: u64, stack: &[u64]) -> (String, Vec<String>) {
    report_bytes(
        &format!("auto_on_{instruction:x}"),
        record_bytes(instruction, stack, MAPS),
    )
}

/// `report` of an exit record with status 0 and `stack`.
fn report_exit(tag: &str, stack: &[u64]) -> (String, Vec<String>) {
    report_bytes(
        tag,
        signal_record_bytes(EXIT_RECORD_SIGNAL, 0, 0, stack, MAPS),
    )
}

fn report_bytes(tag: &str, bytes: Vec<u8>) -> (String, Vec<String>) {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new(tag);
        std::fs::write(dir.join("1.crash"), bytes).unwrap();
        let mut prefs = prefs();
        let known = known();
        let own = Path::new(OWN);
        let mut lines = report_directory(dir.path(), &known, own, &mut prefs, &mut None);
        assert_eq!(lines.len(), 1);
        let on: Vec<String> = known
            .iter()
            .filter_map(|k| k.key.clone())
            .filter(|k| prefs.sandboxed(k))
            .map(|k| k.to_string())
            .collect();
        let mut saved = crate::settings::load_plugin_prefs().sandboxed;
        saved.sort();
        assert_eq!(saved, on, "what is on is what was saved");
        (lines.remove(0), on)
    })
}

// Crash protection needs the host child (`plugin_sandbox::AVAILABLE`).
#[cfg(target_os = "linux")]
#[test]
fn a_crash_in_a_third_party_plugin_turns_its_crash_protection_on_and_says_so() {
    let (line, on) = report(0x7f0000100000 + 0x20, &[]);
    assert_eq!(on, ["clap:audio.vital"]);
    assert_eq!(
        line,
        "Slimphonic crashed last time (SIGSEGV) in Vital (Vital.clap +0x1020), thread \
         sandbox-audio. It now runs with Crash protection (sandbox); untick it on its Generic tab."
    );
}

// Crash protection needs the host child (`plugin_sandbox::AVAILABLE`).
#[cfg(target_os = "linux")]
#[test]
fn a_crash_in_a_file_holding_several_plugins_protects_them_all() {
    let (line, on) = report(0x7f0000500000 + 0x40, &[]);
    assert_eq!(on, ["vst3:f00a", "vst3:f00b"]);
    assert!(
        line.ends_with(
            "It and the other plugin in its file now run with Crash protection (sandbox); \
             untick it on their Generic tabs."
        ),
        "{line}"
    );
}

// Crash protection needs the host child (`plugin_sandbox::AVAILABLE`).
#[cfg(target_os = "linux")]
#[test]
fn a_probable_culprit_found_on_the_stack_is_protected_too_and_the_line_keeps_probably() {
    let (line, on) = report(0x7f0000300000 + 0x99, &[0x7f0000300010, 0x7f0000500040]);
    assert_eq!(on, ["vst3:f00a", "vst3:f00b"]);
    assert!(
        line.starts_with(
            "Slimphonic crashed last time (SIGSEGV) probably in Foo (Foo.so +0x40, via libc.so.6)"
        ),
        "{line}"
    );
    assert!(
        line.contains("now run with Crash protection (sandbox)"),
        "{line}"
    );
}

#[test]
fn a_crash_in_a_bundled_plugin_our_own_code_or_an_unknown_file_changes_no_pref() {
    for (instruction, says) in [
        (0x7f0000700010, "in Slim Gate (built in) (gate.clap +0x10)"),
        (0x55a000000040, "in Slimphonic's own code"),
        (0x7f0000900008, "in libodd.so"),
        (0x10, "in code it could not place"),
    ] {
        let (line, on) = report(instruction, &[]);
        assert!(on.is_empty(), "{line}");
        assert!(line.contains(says), "{line}");
        assert!(!line.contains("Crash protection"), "{line}");
    }
}

// Crash protection needs the host child (`plugin_sandbox::AVAILABLE`).
#[cfg(target_os = "linux")]
#[test]
fn a_crash_in_a_ladspa_plugin_changes_no_pref_and_says_protection_is_not_available() {
    let (line, on) = report(0x7f0000d00000 + 0x8, &[]);
    assert!(on.is_empty());
    assert_eq!(
        line,
        "Slimphonic crashed last time (SIGSEGV) in CMT (cmt.so +0x8), thread sandbox-audio. \
         Crash protection (sandbox) cannot be turned on for a LADSPA plugin."
    );
}

// Stack words for the exit records below: our own hook, libc's exit path, the caller.
const OWN_HOOK: u64 = 0x55a000000040;
const LIBC: u64 = 0x7f0000300010;
const FOO: u64 = 0x7f0000500040;
const OWN_CALLER: u64 = 0x55a000000080;

// Crash protection needs the host child (`plugin_sandbox::AVAILABLE`).
#[cfg(target_os = "linux")]
#[test]
fn an_exit_record_names_the_plugin_that_called_exit_and_turns_its_crash_protection_on() {
    let (line, on) = report_exit("exit_plugin", &[OWN_HOOK, LIBC, FOO, OWN_CALLER]);
    assert_eq!(on, ["vst3:f00a", "vst3:f00b"]);
    assert_eq!(
        line,
        "Slimphonic was closed last time by an exit call in Foo (Foo.so +0x40), thread \
         sandbox-audio. It and the other plugin in its file now run with Crash protection \
         (sandbox); untick it on their Generic tabs."
    );
}

#[test]
fn an_exit_record_called_from_our_own_code_is_own_code_and_protects_nothing() {
    let (line, on) = report_exit("exit_own", &[OWN_HOOK, LIBC, OWN_CALLER]);
    assert!(on.is_empty(), "{line}");
    assert_eq!(
        line,
        "Slimphonic was closed last time by an exit call in Slimphonic's own code \
         (slimphonic +0x80), thread sandbox-audio"
    );
}

#[test]
fn an_exit_record_with_only_system_code_past_libc_is_code_it_could_not_place() {
    let (line, on) = report_exit("exit_system", &[OWN_HOOK, LIBC, LIBC + 8]);
    assert!(on.is_empty(), "{line}");
    assert_eq!(
        line,
        "Slimphonic was closed last time by an exit call, in code it could not place, thread \
         sandbox-audio"
    );
}

#[test]
fn a_plugin_installed_under_usr_lib_is_not_taken_for_libcs_exit_path() {
    // Vital lives under /usr/lib/clap: a known plugin, so the skip runs on to the real libc.
    let (line, _) = report_exit(
        "exit_vital",
        &[OWN_HOOK, 0x7f0000100020, OWN_CALLER, LIBC, FOO],
    );
    assert!(
        line.contains("by an exit call in Foo (Foo.so +0x40)"),
        "{line}"
    );
}

#[test]
fn a_crash_record_with_an_exit_records_stack_is_attributed_as_before() {
    let v = verdict(0x10, &[OWN_HOOK, LIBC, FOO, OWN_CALLER]);
    assert_eq!(
        v.status_line(),
        "Slimphonic crashed last time (SIGSEGV) probably in Slimphonic's own code (slimphonic \
         +0x40), thread sandbox-audio"
    );
}

#[test]
fn the_log_block_of_an_exit_record_says_exit_record_and_gives_the_status() {
    let v = Record::parse(&signal_record_bytes(
        EXIT_RECORD_SIGNAL,
        3,
        0,
        &[OWN_HOOK, LIBC, FOO],
        MAPS,
    ))
    .expect("a valid record")
    .attribute(&known(), Path::new(OWN));
    let block = v.block();
    assert!(
        block.starts_with("[slimphonic] exit record from an earlier run: exit status 3\n"),
        "{block}"
    );
    assert!(!block.contains("instruction"), "{block}");
    assert!(
        block.contains("stack past libc's exit path, outside the system libraries: Foo.so +0x40"),
        "{block}"
    );
    assert!(
        block.contains("verdict: Slimphonic was closed last time by an exit call in Foo"),
        "{block}"
    );
}

/// The real app on the fake backend: an instance loaded before the crash is reported runs in
/// process, the next load of that plugin (as a reopened project's would) runs in a host child.
// Crash protection needs the host child (`plugin_sandbox::AVAILABLE`).
#[cfg(target_os = "linux")]
#[test]
fn after_a_reported_crash_the_next_load_of_that_plugin_is_sandboxed() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = crate::plugin_sandbox::Rig::new("crash_auto_on");
        let source = rig.slot().source.clone();
        let key = source.key().expect("a keyed plugin");
        rig.app
            .web_catalog
            .prefs
            .set_sandboxed(&key, false)
            .unwrap();
        rig.add_instance();
        assert!(!rig.slots()[1].sandboxed(), "the pref is off");

        let scanned: Vec<AnyPluginInfo> = crate::clap_host::plugins_in_file(source.path())
            .expect("the copy scans")
            .into_iter()
            .map(|info| AnyPluginInfo::from_arc(std::sync::Arc::new(info)))
            .collect();
        let known = known_plugins(&scanned);
        let maps = format!(
            "7f0000100000-7f0000200000 r-xp 00000000 08:01 2   {}\n",
            source.path().display()
        );
        let dir = TestDir::new("auto_on_rig");
        std::fs::write(
            dir.join("1.crash"),
            record_bytes(0x7f0000100040, &[], &maps),
        )
        .unwrap();
        let lines = report_directory(
            dir.path(),
            &known,
            Path::new(OWN),
            &mut rig.app.web_catalog.prefs,
            &mut None,
        );
        assert_eq!(
            lines,
            [format!(
                "Slimphonic crashed last time (SIGSEGV) in {} (test_probe.clap +0x40), thread \
                 sandbox-audio. It now runs with Crash protection (sandbox); untick it on its \
                 Generic tab.",
                scanned[0].name()
            )]
        );
        rig.add_instance();
        assert!(
            rig.slots()[2].sandboxed(),
            "the next load runs in a host child"
        );
    });
}
