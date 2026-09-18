//! Standalone verification that the built .clap binary is a genuinely
//! valid, loadable CLAP plugin — dlopens the release .so directly and
//! drives it through the raw C ABI (`clap_abi`), completely
//! independent of Slimphonic's own host (`src/clap_host.rs`), which
//! this experimental plugin deliberately never touches.
//!
//! Skips (doesn't panic) if the release binary hasn't been built yet
//! — same "skip gracefully" convention every other bundled plugin's
//! own hosting tests already use.

use clap_abi::*;
use libloading::{Library, Symbol};
use std::ffi::{c_char, CStr, CString};

fn release_so_path() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/release/libslimphonic_portable_gain.so")
}

unsafe extern "C" fn probe_get_extension(
    _host: *const ClapHost,
    _id: *const c_char,
) -> *const std::ffi::c_void {
    std::ptr::null()
}
unsafe extern "C" fn probe_noop(_host: *const ClapHost) {}

#[test]
fn dlopen_finds_a_real_stereo_effect_with_two_params_and_a_gui_extension() {
    let path = release_so_path();
    if !path.exists() {
        eprintln!("skipping: {path:?} not found (run `cargo build --release` first)");
        return;
    }

    unsafe {
        let lib = Library::new(&path).expect("dlopen must succeed on our own freshly-built .so");
        let entry: Symbol<*const ClapPluginEntry> = lib
            .get(b"clap_entry\0")
            .expect("clap_entry symbol must be exported");
        let entry = &**entry;
        assert!((entry.init)(std::ptr::null()));

        let factory_ptr = (entry.get_factory)(CLAP_PLUGIN_FACTORY_ID.as_ptr() as *const c_char);
        assert!(!factory_ptr.is_null(), "expected a clap.plugin-factory");
        let factory = &*(factory_ptr as *const ClapPluginFactory);
        assert_eq!((factory.get_plugin_count)(factory), 1);

        let desc_ptr = (factory.get_plugin_descriptor)(factory, 0);
        assert!(!desc_ptr.is_null());
        let desc = &*desc_ptr;
        let id_str = CStr::from_ptr(desc.id).to_str().unwrap().to_string();
        assert_eq!(id_str, "com.slimphonic.portablegain");

        // A minimal, do-nothing host — just enough for `create_plugin`
        // to succeed; this plugin never calls back into it during
        // creation or the audio-ports/params/gui queries below.
        let host = ClapHost {
            clap_version: CLAP_VERSION,
            host_data: std::ptr::null_mut(),
            name: c"probe".as_ptr(),
            vendor: c"probe".as_ptr(),
            url: c"".as_ptr(),
            version: c"0".as_ptr(),
            get_extension: probe_get_extension,
            request_restart: probe_noop,
            request_process: probe_noop,
            request_callback: probe_noop,
        };

        let plugin_id = CString::new(id_str).unwrap();
        let plugin_ptr = (factory.create_plugin)(factory, &host, plugin_id.as_ptr());
        assert!(
            !plugin_ptr.is_null(),
            "create_plugin must succeed for our own declared id"
        );
        let plugin = &*plugin_ptr;
        assert!((plugin.init)(plugin_ptr));

        // clap.audio-ports: one stereo in, one stereo out.
        let audio_ports_ptr =
            (plugin.get_extension)(plugin_ptr, CLAP_EXT_AUDIO_PORTS.as_ptr() as *const c_char);
        assert!(!audio_ports_ptr.is_null(), "expected clap.audio-ports");
        let audio_ports = &*(audio_ports_ptr as *const ClapPluginAudioPorts);
        assert_eq!((audio_ports.count)(plugin_ptr, true), 1);
        assert_eq!((audio_ports.count)(plugin_ptr, false), 1);

        // clap.params: exactly the two params this plugin declares.
        let params_ptr =
            (plugin.get_extension)(plugin_ptr, CLAP_EXT_PARAMS.as_ptr() as *const c_char);
        assert!(!params_ptr.is_null(), "expected clap.params");
        let params = &*(params_ptr as *const ClapPluginParams);
        assert_eq!((params.count)(plugin_ptr), 2);

        // clap.gui: the whole point of this experiment — confirm the
        // extension is really there and reports X11 embedded support,
        // and correctly rejects floating (out of scope for this pass).
        let gui_ptr = (plugin.get_extension)(plugin_ptr, CLAP_EXT_GUI.as_ptr() as *const c_char);
        assert!(
            !gui_ptr.is_null(),
            "expected clap.gui — the whole point of this experimental plugin"
        );
        let gui = &*(gui_ptr as *const ClapPluginGui);
        assert!(
            (gui.is_api_supported)(
                plugin_ptr,
                CLAP_WINDOW_API_X11.as_ptr() as *const c_char,
                false
            ),
            "expected embedded X11 GUI support"
        );
        assert!(
            !(gui.is_api_supported)(
                plugin_ptr,
                CLAP_WINDOW_API_X11.as_ptr() as *const c_char,
                true
            ),
            "floating windows are out of scope for this experiment"
        );

        // A real audio block: activate, process a driven sine, confirm
        // it comes out changed and finite — the DSP itself, driven
        // through the exact same raw CLAP path a real host would use,
        // not `PluginInstance` directly the way the crate's own unit
        // tests already do.
        assert!((plugin.activate)(plugin_ptr, 48_000.0, 1, 512));
        assert!((plugin.start_processing)(plugin_ptr));

        let n = 512usize;
        let mut in_l: Vec<f32> = (0..n).map(|i| (i as f32 * 0.05).sin() * 0.9).collect();
        let mut in_r = in_l.clone();
        let mut out_l = vec![0.0f32; n];
        let mut out_r = vec![0.0f32; n];
        let mut in_data = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
        let mut out_data = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        let audio_in = ClapAudioBuffer {
            data32: in_data.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let mut audio_out = ClapAudioBuffer {
            data32: out_data.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };

        // Drive the Drive param up first, via a real CLAP_EVENT_PARAM_VALUE
        // event, exactly as a host would — not by reaching into the
        // plugin's own internals.
        let drive_event = ClapEventParamValue {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventParamValue>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id: 0, // PARAM_DRIVE_DB
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: 20.0,
        };
        let events = vec![&drive_event as *const ClapEventParamValue as *const ClapEventHeader];
        let in_events = TestInEvents { events: &events };
        let in_events_vtable = ClapInputEvents {
            ctx: &in_events as *const TestInEvents as *mut std::ffi::c_void,
            size: test_events_size,
            get: test_events_get,
        };
        let process = ClapProcess {
            steady_time: 0,
            frames_count: n as u32,
            transport: std::ptr::null(),
            audio_inputs: &audio_in,
            audio_outputs: &mut audio_out,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: &in_events_vtable,
            out_events: std::ptr::null(),
        };

        let status = (plugin.process)(plugin_ptr, &process);
        assert_eq!(status, 1, "expected CLAP_PROCESS_CONTINUE");

        assert!(
            out_l.iter().chain(out_r.iter()).all(|s| s.is_finite()),
            "processed output must be finite"
        );
        let changed = out_l
            .iter()
            .zip(in_l.iter())
            .any(|(o, i)| (o - i).abs() > 1e-4);
        assert!(
            changed,
            "expected 20dB of Drive to audibly change the signal"
        );

        (plugin.stop_processing)(plugin_ptr);
        (plugin.deactivate)(plugin_ptr);
        (plugin.destroy)(plugin_ptr);
        (entry.deinit)();
    }
}

struct TestInEvents {
    events: *const Vec<*const ClapEventHeader>,
}

unsafe extern "C" fn test_events_size(list: *const ClapInputEvents) -> u32 {
    let ctx = &*((*list).ctx as *const TestInEvents);
    (*ctx.events).len() as u32
}

unsafe extern "C" fn test_events_get(
    list: *const ClapInputEvents,
    index: u32,
) -> *const ClapEventHeader {
    let ctx = &*((*list).ctx as *const TestInEvents);
    (&*ctx.events)[index as usize]
}
