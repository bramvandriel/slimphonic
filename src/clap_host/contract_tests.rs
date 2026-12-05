//! The outward contract of every bundled CLAP plugin, recorded as text
//! and compared against `testdata/clap_contract/<plugin>.txt`: descriptor,
//! ports, every parameter's info and value/text conversions, latency,
//! tail, which extensions answer, and `clap.state` bytes at defaults and
//! after changing parameters. Projects store plugin parameters by name
//! and automation targets by index, so this is what a refactor of a
//! plugin's CLAP plumbing must not change.
//!
//! Loading goes through the host's own `load_and_activate`, and every
//! plugin and extension callback is called at least once, so a
//! mis-wired function pointer (which compiles fine) fails here.
//!
//! Regenerate after a deliberate change:
//! `SLIMPHONIC_UPDATE_GOLDEN=1 cargo test clap_contract`.

use super::plugin_core::{vec_ostream_write, VecOStream, QUERIED_EXTENSIONS};
use super::*;
use std::fmt::Write as _;

const SAMPLE_RATE: u32 = 48_000;
const BLOCK: usize = 512;

/// Vital at `~/.clap/Vital.clap`, the heaviest third-party plugin hosted
/// here, if installed: tests that use it skip themselves otherwise.
pub(super) fn installed_vital() -> Option<ClapPluginInfo> {
    let path = PathBuf::from(std::env::var_os("HOME")?).join(".clap/Vital.clap");
    if !path.exists() {
        return None;
    }
    plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
}

/// `state` with the contents of every `"samples":"..."` field removed.
/// Vital regenerates its built-in "White Noise" sample per instance, and
/// every load/save cycle shifts that data 4 samples later; the rest of its
/// state round-trips byte for byte.
pub(super) fn mask_vital_samples(state: &[u8]) -> Vec<u8> {
    const KEY: &[u8] = b"\"samples\":\"";
    let mut out = Vec::with_capacity(state.len());
    let mut rest = state;
    while let Some(i) = rest.windows(KEY.len()).position(|w| w == KEY) {
        let start = i + KEY.len();
        out.extend_from_slice(&rest[..start]);
        let end = rest[start..]
            .iter()
            .position(|&b| b == b'"')
            .map_or(rest.len(), |e| start + e);
        rest = &rest[end..];
    }
    out.extend_from_slice(rest);
    out
}

/// Every committed `plugins/*/<target>/*.clap`, in a stable order.
pub(super) fn bundled_plugin_files() -> Vec<PathBuf> {
    let root = crate::plugin_library::bundled_plugins_root();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&root)
        .expect("plugins/ must exist")
        .flatten()
        .filter(|e| e.path().is_dir())
        .flat_map(|dir| {
            std::fs::read_dir(
                dir.path()
                    .join(crate::platform::os::Os::CURRENT.target_folder()),
            )
            .into_iter()
            .flatten()
            .flatten()
        })
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "clap"))
        .collect();
    files.sort();
    files
}

/// The file's first plugin is `<file>.txt`; a further one in the same `.clap` (the Drum
/// Kit's Groovebox) is `<file>-<last part of its id>.txt`.
fn golden_path(clap_file: &std::path::Path, index: usize, plugin_id: &str) -> PathBuf {
    let stem = clap_file.file_stem().unwrap().to_string_lossy().to_string();
    let name = if index == 0 {
        format!("{stem}.txt")
    } else {
        let short = plugin_id.rsplit('.').next().unwrap_or(plugin_id);
        format!("{stem}-{short}.txt")
    };
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("testdata/clap_contract")
        .join(name)
}

unsafe fn ext<T>(plugin_ptr: *const ClapPlugin, id: &[u8]) -> Option<&'static T> {
    let p = ((*plugin_ptr).get_extension)(plugin_ptr, id.as_ptr() as *const c_char);
    (!p.is_null()).then(|| &*(p as *const T))
}

unsafe fn load_state(plugin_ptr: *const ClapPlugin, bytes: &[u8]) -> bool {
    let Some(state) = ext::<ClapPluginState>(plugin_ptr, CLAP_EXT_STATE) else {
        return false;
    };
    let mut reader = SliceIStream {
        data: bytes,
        pos: 0,
    };
    let stream = ClapIStream {
        ctx: &mut reader as *mut SliceIStream as *mut c_void,
        read: slice_istream_read,
    };
    (state.load)(plugin_ptr, &stream)
}

/// Sets params through `clap.params.flush`. The plugin is active, so this
/// runs on an audio-role thread (see `run_as_audio_role`).
unsafe fn flush_params(plugin_ptr: *const ClapPlugin, values: &[(u32, f64)]) {
    let Some(params) = ext::<ClapPluginParams>(plugin_ptr, CLAP_EXT_PARAMS) else {
        return;
    };
    let mut events = EventList::default();
    for &(param_id, value) in values {
        events.push(ClapEventParamValue {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventParamValue>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value,
        });
    }
    let in_events = ClapInputEvents {
        ctx: &mut events as *mut EventList as *mut c_void,
        size: events_size,
        get: events_get,
    };
    let out_context = OutputContext::discard();
    let out_events = out_context.events();
    (params.flush)(plugin_ptr, &in_events, &out_events);
}

unsafe fn param_values(plugin_ptr: *const ClapPlugin) -> Vec<(u32, f64)> {
    let Some(params) = ext::<ClapPluginParams>(plugin_ptr, CLAP_EXT_PARAMS) else {
        return Vec::new();
    };
    (0..(params.count)(plugin_ptr))
        .filter_map(|i| {
            let mut info: ClapParamInfo = std::mem::zeroed();
            (params.get_info)(plugin_ptr, i, &mut info).then_some(info.id)
        })
        .map(|id| {
            let mut v = f64::NAN;
            (params.get_value)(plugin_ptr, id, &mut v);
            (id, v)
        })
        .collect()
}

unsafe fn value_text(
    params: &ClapPluginParams,
    plugin_ptr: *const ClapPlugin,
    id: u32,
    v: f64,
) -> String {
    let mut buf = [0 as c_char; 256];
    if (params.value_to_text)(plugin_ptr, id, v, buf.as_mut_ptr(), buf.len() as u32) {
        format!("{:?}", c_char_array_to_string(&buf))
    } else {
        "<refused>".to_string()
    }
}

fn hex_lines(out: &mut String, bytes: &[u8]) {
    for chunk in bytes.chunks(32) {
        let line: String = chunk.iter().map(|b| format!("{b:02x}")).collect();
        let _ = writeln!(out, "    {line}");
    }
}

/// Runs one silent block through `process`, on an audio-role thread; see
/// `process_silent_block`.
fn process_silence(core: &ClapPluginCore) -> i32 {
    let mut ports = unsafe { PortBuffers::query(core.plugin_ptr, BLOCK) };
    crate::audio_role::run_as_audio_role(move || unsafe {
        process_silent_block(core.plugin_ptr, &mut ports, BLOCK)
    })
}

/// Loaded, activated and processing; dropping it tears the plugin down.
fn load(info: &ClapPluginInfo) -> ClapPluginCore {
    unsafe { load_and_activate(&info.path, &info.plugin_id, &info.name, SAMPLE_RATE, BLOCK) }
        .unwrap_or_else(|e| panic!("{}: {e}", info.plugin_id))
}

/// The whole contract of one plugin as text, calling every callback.
fn contract(info: &ClapPluginInfo) -> String {
    let mut out = String::new();
    let core = load(info);
    let p = core.plugin_ptr;
    unsafe {
        let desc = &*(*p).desc;
        let _ = writeln!(out, "id {}", c_str_to_string(desc.id));
        let _ = writeln!(out, "name {}", c_str_to_string(desc.name));
        let mut features = Vec::new();
        let mut f = desc.features;
        while !f.is_null() && !(*f).is_null() {
            features.push(c_str_to_string(*f));
            f = f.add(1);
        }
        let _ = writeln!(out, "features {}", features.join(", "));

        let answered: Vec<String> = QUERIED_EXTENSIONS
            .iter()
            .filter(|id| !((*p).get_extension)(p, id.as_ptr() as *const c_char).is_null())
            .map(|id| String::from_utf8_lossy(&id[..id.len() - 1]).to_string())
            .collect();
        let _ = writeln!(out, "extensions {}", answered.join(", "));
        let unknown = b"com.slimphonic.no-such-extension\0";
        assert!(
            ((*p).get_extension)(p, unknown.as_ptr() as *const c_char).is_null(),
            "an unknown extension id must return null"
        );

        if let Some(ports) = ext::<ClapPluginAudioPorts>(p, CLAP_EXT_AUDIO_PORTS) {
            for is_input in [true, false] {
                let n = (ports.count)(p, is_input);
                let dir = if is_input { "in" } else { "out" };
                let _ = writeln!(out, "audio_ports {dir} {n}");
                for i in 0..n {
                    let mut info: ClapAudioPortInfo = std::mem::zeroed();
                    assert!((ports.get)(p, i, is_input, &mut info));
                    let port_type = if info.port_type.is_null() {
                        String::new()
                    } else {
                        c_str_to_string(info.port_type)
                    };
                    let _ = writeln!(
                        out,
                        "  id={} name={:?} flags={} channels={} type={:?} in_place={}",
                        info.id,
                        c_char_array_to_string(&info.name),
                        info.flags,
                        info.channel_count,
                        port_type,
                        info.in_place_pair
                    );
                }
            }
        }
        if let Some(ports) = ext::<ClapPluginNotePorts>(p, CLAP_EXT_NOTE_PORTS) {
            for is_input in [true, false] {
                let n = (ports.count)(p, is_input);
                let dir = if is_input { "in" } else { "out" };
                let _ = writeln!(out, "note_ports {dir} {n}");
                for i in 0..n {
                    let mut info: ClapNotePortInfo = std::mem::zeroed();
                    assert!((ports.get)(p, i, is_input, &mut info));
                    let _ = writeln!(
                        out,
                        "  id={} dialects={} preferred={} name={:?}",
                        info.id,
                        info.supported_dialects,
                        info.preferred_dialect,
                        c_char_array_to_string(&info.name)
                    );
                }
            }
        }
        if let Some(latency) = ext::<ClapPluginLatency>(p, CLAP_EXT_LATENCY) {
            let _ = writeln!(out, "latency {}", (latency.get)(p));
        }
        if let Some(tail) = ext::<ClapPluginTail>(p, CLAP_EXT_TAIL) {
            let _ = writeln!(out, "tail {}", (tail.get)(p));
        }

        let mut first_last: Vec<(u32, f64)> = Vec::new();
        if let Some(params) = ext::<ClapPluginParams>(p, CLAP_EXT_PARAMS) {
            let n = (params.count)(p);
            let _ = writeln!(out, "params {n}");
            for i in 0..n {
                let mut info: ClapParamInfo = std::mem::zeroed();
                assert!((params.get_info)(p, i, &mut info), "get_info({i})");
                let mut value = f64::NAN;
                let has_value = (params.get_value)(p, info.id, &mut value);
                let _ = writeln!(
                    out,
                    "  #{i} id={} name={:?} module={:?} min={:?} max={:?} default={:?} flags={:#x} value={}",
                    info.id,
                    c_char_array_to_string(&info.name),
                    c_char_array_to_string(&info.module),
                    info.min_value,
                    info.max_value,
                    info.default_value,
                    info.flags,
                    if has_value { format!("{value:?}") } else { "<refused>".into() },
                );
                let texts: Vec<String> = [info.min_value, info.default_value, info.max_value]
                    .iter()
                    .map(|&v| value_text(params, p, info.id, v))
                    .collect();
                let _ = writeln!(out, "     text min/default/max: {}", texts.join(" / "));
                let mut buf = [0 as c_char; 256];
                let parsed = if (params.value_to_text)(
                    p,
                    info.id,
                    info.default_value,
                    buf.as_mut_ptr(),
                    256,
                ) {
                    let mut back = f64::NAN;
                    if (params.text_to_value)(p, info.id, buf.as_ptr(), &mut back) {
                        format!("{back:?}")
                    } else {
                        "<refused>".into()
                    }
                } else {
                    "<no text>".into()
                };
                let _ = writeln!(out, "     text_to_value(text(default)) = {parsed}");
                if i == 0 {
                    first_last.push((info.id, info.min_value));
                }
                if i == n - 1 && n > 1 {
                    first_last.push((info.id, info.max_value));
                }
            }
        }

        if let Some(bytes) = core.save_state() {
            let _ = writeln!(out, "state_default {} bytes", bytes.len());
            hex_lines(&mut out, &bytes);
        }
        let core_ref = &core;
        let values = &first_last;
        crate::audio_role::run_as_audio_role(move || flush_params(core_ref.plugin_ptr, values));
        let changed_values = param_values(p);
        if let Some(bytes) = core.save_state() {
            let _ = writeln!(out, "state_after_first_min_last_max {} bytes", bytes.len());
            hex_lines(&mut out, &bytes);
            // The saved state must round-trip into a fresh instance.
            let fresh = load(info);
            assert!(
                load_state(fresh.plugin_ptr, &bytes),
                "{}: state load",
                info.plugin_id
            );
            assert_eq!(
                param_values(fresh.plugin_ptr),
                changed_values,
                "{}: reloaded state must restore every param",
                info.plugin_id
            );
            drop(fresh);
        }

        let status = process_silence(&core);
        let _ = writeln!(out, "process(silence) {status}");
        crate::audio_role::run_as_audio_role(move || {
            ((*core_ref.plugin_ptr).reset)(core_ref.plugin_ptr)
        });
        ((*p).on_main_thread)(p);
        let status = process_silence(&core);
        let _ = writeln!(out, "process(silence) after reset {status}");
        drop(core);
    }
    out
}

#[test]
fn clap_contract_matches_golden_for_every_bundled_plugin() {
    let update = std::env::var_os("SLIMPHONIC_UPDATE_GOLDEN").is_some();
    let files = bundled_plugin_files();
    assert!(
        files.len() >= 13,
        "expected every bundled .clap, found {files:?}"
    );
    let mut mismatches = Vec::new();
    for file in files {
        for (index, info) in plugins_in_file(&file)
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            let actual = contract(info);
            let golden = golden_path(&file, index, &info.plugin_id);
            if update {
                std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
                std::fs::write(&golden, &actual).unwrap();
                continue;
            }
            let expected = std::fs::read_to_string(&golden).unwrap_or_default();
            if expected != actual {
                let first_diff = expected
                    .lines()
                    .zip(actual.lines())
                    .position(|(e, a)| e != a)
                    .unwrap_or(expected.lines().count().min(actual.lines().count()));
                mismatches.push(format!(
                    "{}: differs from {} at line {}\n  expected: {:?}\n  actual:   {:?}",
                    info.plugin_id,
                    golden.display(),
                    first_diff + 1,
                    expected.lines().nth(first_diff),
                    actual.lines().nth(first_diff),
                ));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "{}\n(regenerate after a deliberate change: SLIMPHONIC_UPDATE_GOLDEN=1 cargo test clap_contract)",
        mismatches.join("\n")
    );
}

/// A 20-byte gesture event between 8-byte-aligned ones must not misalign what follows:
/// a plugin reads `f64` fields through a typed pointer.
#[test]
fn every_event_pointer_is_eight_aligned_after_mixed_pushes() {
    let header = |size: usize, event_type| ClapEventHeader {
        size: size as u32,
        time: 0,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        event_type,
        flags: 0,
    };
    let mut events = EventList::with_capacity(8);
    for _ in 0..4 {
        events.push(ClapEventParamGesture {
            header: header(
                std::mem::size_of::<ClapEventParamGesture>(),
                CLAP_EVENT_PARAM_GESTURE_BEGIN,
            ),
            param_id: 1,
        });
        events.push(ClapEventParamValue {
            header: header(
                std::mem::size_of::<ClapEventParamValue>(),
                CLAP_EVENT_PARAM_VALUE,
            ),
            param_id: 1,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: 0.5,
        });
    }
    let list = ClapInputEvents {
        ctx: &mut events as *mut EventList as *mut c_void,
        size: events_size,
        get: events_get,
    };
    let count = unsafe { events_size(&list) };
    assert_eq!(count, 8);
    for i in 0..count {
        let at = unsafe { events_get(&list, i) };
        assert_eq!(at as usize % 8, 0, "event {i}");
    }
}

#[test]
fn a_state_stream_write_refuses_null_and_oversized_input() {
    let mut sink = VecOStream(Vec::new());
    let stream = ClapOStream {
        ctx: &mut sink as *mut VecOStream as *mut c_void,
        write: vec_ostream_write,
    };
    unsafe {
        assert_eq!(vec_ostream_write(&stream, std::ptr::null(), 4), -1);
        assert_eq!(vec_ostream_write(&stream, std::ptr::null(), 0), 0);
        let big = crate::plugin_source::MAX_PLUGIN_STATE_BYTES as u64 + 1;
        assert_eq!(vec_ostream_write(&stream, [1u8].as_ptr().cast(), big), -1);
        assert_eq!(vec_ostream_write(&stream, [1u8, 2].as_ptr().cast(), 2), 2);
    }
    assert_eq!(sink.0, [1, 2]);
}

#[test]
fn a_state_read_with_a_null_buffer_answers_minus_one() {
    let mut reader = SliceIStream {
        data: &[1, 2, 3],
        pos: 0,
    };
    let stream = ClapIStream {
        ctx: &mut reader as *mut SliceIStream as *mut c_void,
        read: slice_istream_read,
    };
    let mut out = [0u8; 2];
    unsafe {
        assert_eq!(slice_istream_read(&stream, std::ptr::null_mut(), 2), -1);
        assert_eq!(
            slice_istream_read(std::ptr::null(), out.as_mut_ptr().cast(), 2),
            -1
        );
        let no_ctx = ClapIStream {
            ctx: std::ptr::null_mut(),
            read: slice_istream_read,
        };
        assert_eq!(slice_istream_read(&no_ctx, out.as_mut_ptr().cast(), 2), -1);
        assert_eq!(slice_istream_read(&stream, out.as_mut_ptr().cast(), 2), 2);
    }
    assert_eq!(out, [1, 2]);
}

/// Every `CLAP_EXT_*` the host passes to a plugin's `get_extension` is listed in
/// `QUERIED_EXTENSIONS`, so the goldens record whether a bundled plugin answers it (a plugin
/// that loses `clap.render` fails here). Host-side offers (`host_ext*`) are not queries.
#[test]
fn every_extension_the_host_queries_is_in_the_contract_list() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/clap_host");
    let core = std::fs::read_to_string(dir.join("plugin_core.rs")).unwrap();
    let start = core
        .find("pub(super) const QUERIED_EXTENSIONS")
        .expect("the list");
    let listed_text = &core[start..start + core[start..].find("];").unwrap() + 2];
    let names = |text: &str| -> Vec<String> {
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|w| w.starts_with("CLAP_EXT_"))
            .map(str::to_string)
            .collect()
    };
    let listed = names(listed_text);
    assert!(listed.len() >= 22, "the list was not read: {listed:?}");
    let mut missing = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap().flatten() {
        let path = entry.path();
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.extension().is_none_or(|x| x != "rs")
            || file.starts_with("host_ext")
            || crate::source_audit::is_test_module_file(&path)
        {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let text = text.replace(listed_text, "");
        for (line, code) in crate::source_audit::production_lines(&text) {
            for name in names(code) {
                if !listed.contains(&name) {
                    missing.push(format!("{file}:{line} {name}"));
                }
            }
        }
    }
    assert!(missing.is_empty(), "not in QUERIED_EXTENSIONS: {missing:?}");
}

/// A control's stable id is the plugin's own `clap_id`, unique, the same after a reload, and
/// the two lookups invert each other.
#[test]
fn every_bundled_plugins_controls_carry_its_clap_param_ids() {
    use crate::effects::{index_of_stable_id, stable_id_at};
    let mut seen = 0;
    for file in bundled_plugin_files() {
        for info in plugins_in_file(&file).unwrap_or_default() {
            let ids_of = || {
                let mut core = load(&info);
                let (_, controls) = unsafe { enumerate_params(&mut core) };
                let wanted: Vec<Option<u32>> = core.param_ids.iter().map(|&i| Some(i)).collect();
                (controls, wanted)
            };
            let (controls, wanted) = ids_of();
            let ids: Vec<Option<u32>> = controls.iter().map(|c| c.stable_id).collect();
            assert_eq!(ids, wanted, "{}", info.plugin_id);
            let mut unique: Vec<_> = ids.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(unique.len(), ids.len(), "{} repeats an id", info.plugin_id);
            for (index, id) in ids.iter().enumerate() {
                assert_eq!(index_of_stable_id(&controls, id.unwrap()), Some(index));
                assert_eq!(stable_id_at(&controls, index), *id);
            }
            let again: Vec<Option<u32>> = ids_of().0.iter().map(|c| c.stable_id).collect();
            assert_eq!(again, ids, "{} after a reload", info.plugin_id);
            seen += 1;
        }
    }
    assert!(seen >= 13, "only {seen} plugins checked");
}
