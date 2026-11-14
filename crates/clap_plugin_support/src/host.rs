//! Calls a plugin makes into its host, null-safe (a unit test's plugin
//! has no host).

use clap_abi::{
    ClapHost, ClapHostStatePaths, ClapHostSwing, ClapProcess, ClapSwing, CLAP_EXT_STATE_PATHS,
    CLAP_EXT_SWING,
};
use std::ffi::c_char;

/// Asks the host to call the plugin's `on_main_thread` soon
/// (`clap_host.request_callback`, `[thread-safe]`: fine from `process`).
/// Nothing without a host.
///
/// # Safety
/// `host` is null or the host the plugin was created with, which outlives
/// the plugin.
pub unsafe fn request_callback(host: *const ClapHost) {
    if !host.is_null() {
        ((*host).request_callback)(host);
    }
}

/// The song tempo in BPM from the block's transport event: `None` without a
/// transport, without the tempo flag, or for a tempo that is not finite
/// and positive.
///
/// # Safety
/// `proc` is null or the `clap_process` the host passed to `process`.
pub unsafe fn transport_tempo(proc: *const ClapProcess) -> Option<f64> {
    crate::transport::host_transport(proc).tempo_bpm
}

/// The host's extension `id` (a NUL-terminated id, as `clap_abi`'s
/// `CLAP_EXT_*` constants are) as `T`; `None` without a host or if the
/// host doesn't offer it. CLAP allows `get_extension` from `init` on.
///
/// # Safety
/// As for [`request_callback`], and `T` must be the struct the host
/// answers `id` with. The reference lives as long as the host, so it may
/// be kept for the plugin's lifetime, never beyond.
pub unsafe fn host_extension<T>(host: *const ClapHost, id: &[u8]) -> Option<&'static T> {
    debug_assert_eq!(id.last(), Some(&0), "a NUL-terminated id");
    if host.is_null() {
        return None;
    }
    let ext = ((*host).get_extension)(host, id.as_ptr() as *const c_char) as *const T;
    ext.as_ref()
}

/// The host's `com.slimphonic.swing` (the song's swing), looked up once, from `init` on and
/// never per block: a host may do work for an id it does not offer. `None` without a host
/// or in one that offers no swing (another host, or the app's sandbox child).
///
/// # Safety
/// As for [`request_callback`].
pub unsafe fn swing_ext(host: *const ClapHost) -> Option<&'static ClapHostSwing> {
    host_extension(host, CLAP_EXT_SWING)
}

/// The song's swing through `ext` from [`swing_ext`]; straight without the extension or
/// when the host has none to give. `[thread-safe]`, allocates nothing: from `process`, once
/// per block.
///
/// # Safety
/// As for [`request_callback`], with `ext` looked up on that same host.
pub unsafe fn host_swing(host: *const ClapHost, ext: Option<&ClapHostSwing>) -> ClapSwing {
    let mut swing = ClapSwing::STRAIGHT;
    match ext {
        Some(ext) if !host.is_null() && (ext.get)(host, &mut swing) => swing,
        _ => ClapSwing::STRAIGHT,
    }
}

/// One of `ClapHostStatePaths`' two calls.
type MapPath = unsafe extern "C" fn(*const ClapHost, *const u8, u32, *mut u8, u32) -> u32;

/// The longest mapped path taken from a host: far above any real one.
const MAX_MAPPED_PATH: usize = 1 << 20;

/// What the host's `com.slimphonic.state-paths` call `pick` makes of `path`; `path` itself
/// without a host, without the extension, or when the host leaves it as it is.
///
/// # Safety
/// As for [`request_callback`].
unsafe fn map_state_path(
    host: *const ClapHost,
    path: &str,
    pick: fn(&ClapHostStatePaths) -> MapPath,
) -> String {
    let Some(ext) = host_extension::<ClapHostStatePaths>(host, CLAP_EXT_STATE_PATHS) else {
        return path.to_string();
    };
    let Ok(len) = u32::try_from(path.len()) else {
        return path.to_string();
    };
    let call = pick(ext);
    let mut out = vec![0u8; 1024];
    let mut n = call(host, path.as_ptr(), len, out.as_mut_ptr(), out.len() as u32) as usize;
    if n > out.len() && n <= MAX_MAPPED_PATH {
        out = vec![0u8; n];
        n = call(host, path.as_ptr(), len, out.as_mut_ptr(), out.len() as u32) as usize;
    }
    if n == 0 || n > out.len() {
        return path.to_string();
    }
    out.truncate(n);
    String::from_utf8(out).unwrap_or_else(|_| path.to_string())
}

/// From inside `clap.state` save: the path to store for the file at `path` (the host may
/// copy the file into its project and name the copy). `path` itself without a host that
/// offers `com.slimphonic.state-paths`.
///
/// # Safety
/// As for [`request_callback`]; main thread.
pub unsafe fn abstract_state_path(host: *const ClapHost, path: &str) -> String {
    map_state_path(host, path, |ext| ext.abstract_path)
}

/// From inside `clap.state` load: the file a stored path names. `stored` itself without a
/// host that offers `com.slimphonic.state-paths`.
///
/// # Safety
/// As for [`request_callback`]; main thread.
pub unsafe fn absolute_state_path(host: *const ClapHost, stored: &str) -> String {
    map_state_path(host, stored, |ext| ext.absolute_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap_abi::{ClapHostLatency, CLAP_EXT_LATENCY, CLAP_VERSION};
    use std::ffi::{c_void, CStr};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CALLBACKS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn latency_changed(_: *const ClapHost) {}
    static LATENCY: ClapHostLatency = ClapHostLatency {
        changed: latency_changed,
    };
    unsafe extern "C" fn get_extension(_: *const ClapHost, id: *const c_char) -> *const c_void {
        if CStr::from_ptr(id).to_bytes_with_nul() == CLAP_EXT_LATENCY {
            &LATENCY as *const ClapHostLatency as *const c_void
        } else {
            std::ptr::null()
        }
    }
    unsafe extern "C" fn noop(_: *const ClapHost) {}
    unsafe extern "C" fn count_callback(_: *const ClapHost) {
        CALLBACKS.fetch_add(1, Ordering::Relaxed);
    }

    fn process_with_transport(transport: *const c_void) -> clap_abi::ClapProcess {
        clap_abi::ClapProcess {
            steady_time: -1,
            frames_count: 0,
            transport,
            audio_inputs: std::ptr::null(),
            audio_outputs: std::ptr::null_mut(),
            audio_inputs_count: 0,
            audio_outputs_count: 0,
            in_events: std::ptr::null(),
            out_events: std::ptr::null(),
        }
    }

    /// Only a transport that carries a finite, positive tempo gives one.
    #[test]
    fn transport_tempo_needs_the_flag_and_a_positive_finite_tempo() {
        use clap_abi::{
            ClapEventHeader, ClapEventTransport, CLAP_EVENT_TRANSPORT, CLAP_TRANSPORT_HAS_TEMPO,
        };
        let transport = |flags: u32, tempo: f64| ClapEventTransport {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventTransport>() as u32,
                time: 0,
                space_id: 0,
                event_type: CLAP_EVENT_TRANSPORT,
                flags,
            },
            flags,
            song_pos_beats: 0,
            song_pos_seconds: 0,
            tempo,
            tempo_inc: 0.0,
            loop_start_beats: 0,
            loop_end_beats: 0,
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: 0,
            bar_number: 0,
            tsig_num: 4,
            tsig_denom: 4,
        };
        let tempo_of = |t: &ClapEventTransport| unsafe {
            transport_tempo(&process_with_transport(t as *const _ as *const c_void))
        };
        unsafe {
            assert_eq!(transport_tempo(std::ptr::null()), None);
            assert_eq!(
                transport_tempo(&process_with_transport(std::ptr::null())),
                None
            );
        }
        assert_eq!(
            tempo_of(&transport(CLAP_TRANSPORT_HAS_TEMPO, 123.5)),
            Some(123.5)
        );
        assert_eq!(tempo_of(&transport(0, 123.5)), None);
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(tempo_of(&transport(CLAP_TRANSPORT_HAS_TEMPO, bad)), None);
        }
    }

    /// Without a host both are no-ops; with one, `request_callback` reaches
    /// it and `host_extension` answers what it offers, `None` otherwise.
    #[test]
    fn host_calls_are_null_safe_and_reach_the_host() {
        unsafe {
            request_callback(std::ptr::null());
            assert!(
                host_extension::<ClapHostLatency>(std::ptr::null(), CLAP_EXT_LATENCY).is_none()
            );
        }
        let host = ClapHost {
            clap_version: CLAP_VERSION,
            host_data: std::ptr::null_mut(),
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension,
            request_restart: noop,
            request_process: noop,
            request_callback: count_callback,
        };
        unsafe {
            request_callback(&host);
            assert_eq!(CALLBACKS.load(Ordering::Relaxed), 1);
            let latency = host_extension::<ClapHostLatency>(&host, CLAP_EXT_LATENCY);
            assert!(std::ptr::eq(latency.unwrap(), &LATENCY));
            assert!(host_extension::<ClapHostLatency>(&host, b"clap.nope\0").is_none());
        }
    }

    /// Maps "kick.wav" to a name longer than the first buffer, "/x/" to "rel", anything
    /// else to nothing.
    unsafe extern "C" fn map(
        _: *const ClapHost,
        path: *const u8,
        len: u32,
        out: *mut u8,
        capacity: u32,
    ) -> u32 {
        let path = std::str::from_utf8(std::slice::from_raw_parts(path, len as usize)).unwrap();
        let answer = match path {
            "kick.wav" => format!("samples/{}.wav", "k".repeat(2000)),
            "/x/" => "rel".to_string(),
            _ => return 0,
        };
        let n = answer.len().min(capacity as usize);
        std::ptr::copy_nonoverlapping(answer.as_ptr(), out, n);
        answer.len() as u32
    }
    static STATE_PATHS: ClapHostStatePaths = ClapHostStatePaths {
        abstract_path: map,
        absolute_path: map,
    };
    unsafe extern "C" fn paths_extension(_: *const ClapHost, id: *const c_char) -> *const c_void {
        if CStr::from_ptr(id).to_bytes_with_nul() == CLAP_EXT_STATE_PATHS {
            &STATE_PATHS as *const ClapHostStatePaths as *const c_void
        } else {
            std::ptr::null()
        }
    }

    /// Without the extension a path stays as it is; with it, the host's answer, however
    /// long, or the path when the host leaves it.
    #[test]
    fn state_paths_map_through_the_host_or_stay() {
        unsafe {
            assert_eq!(
                abstract_state_path(std::ptr::null(), "kick.wav"),
                "kick.wav"
            );
        }
        let host = ClapHost {
            clap_version: CLAP_VERSION,
            host_data: std::ptr::null_mut(),
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension: paths_extension,
            request_restart: noop,
            request_process: noop,
            request_callback: noop,
        };
        unsafe {
            let long = abstract_state_path(&host, "kick.wav");
            assert_eq!(long.len(), "samples/.wav".len() + 2000);
            assert!(long.starts_with("samples/kkk"));
            assert_eq!(absolute_state_path(&host, "/x/"), "rel");
            assert_eq!(absolute_state_path(&host, "other.wav"), "other.wav");
        }
    }

    static SWING_AMOUNT: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn swing_get(_: *const ClapHost, out: *mut ClapSwing) -> bool {
        let amount = SWING_AMOUNT.load(Ordering::Relaxed);
        if amount == 0 {
            return false;
        }
        *out = ClapSwing {
            amount: amount as f32,
            feel_ms: -4.5,
        };
        true
    }
    static SWING: ClapHostSwing = ClapHostSwing { get: swing_get };
    unsafe extern "C" fn swing_extension(_: *const ClapHost, id: *const c_char) -> *const c_void {
        if CStr::from_ptr(id).to_bytes_with_nul() == CLAP_EXT_SWING {
            &SWING as *const ClapHostSwing as *const c_void
        } else {
            std::ptr::null()
        }
    }

    /// The host's swing as it is now, read through the extension looked up once; straight
    /// without a host, without the extension (another host, a sandbox child) or when the
    /// host has none to give.
    #[test]
    fn the_swing_is_the_hosts_and_straight_where_the_host_has_none() {
        let host_with = |get_extension| ClapHost {
            clap_version: CLAP_VERSION,
            host_data: std::ptr::null_mut(),
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension,
            request_restart: noop,
            request_process: noop,
            request_callback: noop,
        };
        let (offering, other) = (host_with(swing_extension), host_with(get_extension));
        unsafe {
            assert!(swing_ext(std::ptr::null()).is_none());
            assert_eq!(host_swing(std::ptr::null(), None), ClapSwing::STRAIGHT);
            assert!(swing_ext(&other).is_none());
            assert_eq!(host_swing(&other, swing_ext(&other)), ClapSwing::STRAIGHT);
            let ext = swing_ext(&offering);
            assert!(ext.is_some());
            assert_eq!(
                host_swing(&offering, ext),
                ClapSwing::STRAIGHT,
                "none to give"
            );
            SWING_AMOUNT.store(66, Ordering::Relaxed);
            assert_eq!(
                host_swing(&offering, ext),
                ClapSwing {
                    amount: 66.0,
                    feel_ms: -4.5
                }
            );
            SWING_AMOUNT.store(71, Ordering::Relaxed);
            assert_eq!(host_swing(&offering, ext).amount, 71.0, "the host's change");
        }
    }
}
