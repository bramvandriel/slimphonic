//! A minimal in-process CLAP host for the bundled plugins' own tests: it
//! drives a plugin through its real C ABI (`clap_entry`, factory,
//! `process`, `clap.params`, `clap.state`, `clap.latency`) from one or
//! more threads, the way the app's host does. A dev-dependency only.
//! The host also offers `clap.voice-info`, whose `changed` calls it
//! counts per instance, noting any made off the main thread, and
//! `clap.mini-curve-display/3` ([`TEST_CURVE_HINTS`] for a gain response,
//! [`TEST_TIME_SERIES_HINTS`] for a time series;
//! `changed` counted the same way, `set_dynamic` recorded). An instance made
//! with [`TestPlugin::with_host_swing`] is also offered `com.slimphonic.swing`,
//! the song's swing a test sets ([`TestPlugin::set_host_swing`]).
//!
//! [`process_while_loading_states`] is the shared concurrency test every
//! bundled plugin runs: `process` on one thread while another thread keeps
//! saving and loading state and reading params and latency, as CLAP allows
//! for `[main-thread]` calls. [`assert_process_never_allocates`] is the
//! shared allocation test.

use clap_abi::*;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

/// How often any test plugin called `host.request_callback`.
pub static CALLBACK_REQUESTS: AtomicUsize = AtomicUsize::new(0);

/// What one instance's host saw, reached through `host_data`.
struct HostLog {
    /// The thread that created the instance: the main thread.
    main_thread: ThreadId,
    callback_requests: AtomicUsize,
    restart_requests: AtomicUsize,
    voice_info_changed: AtomicUsize,
    voice_info_changed_off_main: AtomicUsize,
    note_names_changed: AtomicUsize,
    note_names_changed_off_main: AtomicUsize,
    curve_changed: AtomicUsize,
    curve_changed_off_main: AtomicUsize,
    /// `set_dynamic`'s last value: 0 never called, 1 static, 2 dynamic.
    curve_dynamic: std::sync::atomic::AtomicU8,
    /// Whether `get_extension` offers `com.slimphonic.swing`.
    offers_swing: bool,
    /// The swing it answers: amount and feel as `f32` bits, high and low half.
    swing: AtomicU64,
}

fn swing_bits(swing: ClapSwing) -> u64 {
    (u64::from(swing.amount.to_bits()) << 32) | u64::from(swing.feel_ms.to_bits())
}

/// # Safety
/// `host` must be a `TestPlugin`'s host.
unsafe fn host_log<'a>(host: *const ClapHost) -> &'a HostLog {
    &*((*host).host_data as *const HostLog)
}

unsafe extern "C" fn host_voice_info_changed(host: *const ClapHost) {
    let log = host_log(host);
    log.voice_info_changed.fetch_add(1, Ordering::Relaxed);
    if std::thread::current().id() != log.main_thread {
        log.voice_info_changed_off_main
            .fetch_add(1, Ordering::Relaxed);
    }
}

static HOST_VOICE_INFO: ClapHostVoiceInfo = ClapHostVoiceInfo {
    changed: host_voice_info_changed,
};

unsafe extern "C" fn host_note_names_changed(host: *const ClapHost) {
    let log = host_log(host);
    log.note_names_changed.fetch_add(1, Ordering::Relaxed);
    if std::thread::current().id() != log.main_thread {
        log.note_names_changed_off_main
            .fetch_add(1, Ordering::Relaxed);
    }
}

static HOST_NOTE_NAME: ClapHostNoteName = ClapHostNoteName {
    changed: host_note_names_changed,
};

/// The axis ranges the test host answers for a gain response: a narrower dB range than the app's, so a test sees
/// the plugin honour the host's.
pub const TEST_CURVE_HINTS: ClapMiniCurveDisplayCurveHints = ClapMiniCurveDisplayCurveHints {
    x_min: 20.0,
    x_max: 20_000.0,
    y_min: -12.0,
    y_max: 12.0,
};

/// The axis ranges the test host answers for a time series: one window
/// across and linear gain up to 2, so unity sits halfway (the app's goes
/// up to 1), and a test sees the plugin honour the host's.
pub const TEST_TIME_SERIES_HINTS: ClapMiniCurveDisplayCurveHints = ClapMiniCurveDisplayCurveHints {
    x_min: 0.0,
    x_max: 1.0,
    y_min: 0.0,
    y_max: 2.0,
};

unsafe extern "C" fn host_curve_get_hints(
    _: *const ClapHost,
    kind: u32,
    hints: *mut ClapMiniCurveDisplayCurveHints,
) -> bool {
    if hints.is_null() {
        return false;
    }
    *hints = match i32::try_from(kind) {
        Ok(CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE) => TEST_CURVE_HINTS,
        Ok(CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES) => TEST_TIME_SERIES_HINTS,
        _ => return false,
    };
    true
}

unsafe extern "C" fn host_curve_set_dynamic(host: *const ClapHost, dynamic: bool) {
    host_log(host)
        .curve_dynamic
        .store(1 + u8::from(dynamic), Ordering::Relaxed);
}

unsafe extern "C" fn host_curve_changed(host: *const ClapHost, _flags: u32) {
    let log = host_log(host);
    log.curve_changed.fetch_add(1, Ordering::Relaxed);
    if std::thread::current().id() != log.main_thread {
        log.curve_changed_off_main.fetch_add(1, Ordering::Relaxed);
    }
}

static HOST_MINI_CURVE: ClapHostMiniCurveDisplay = ClapHostMiniCurveDisplay {
    get_hints: host_curve_get_hints,
    set_dynamic: host_curve_set_dynamic,
    changed: host_curve_changed,
};

unsafe extern "C" fn host_swing_get(host: *const ClapHost, out: *mut ClapSwing) -> bool {
    if out.is_null() {
        return false;
    }
    let bits = host_log(host).swing.load(Ordering::Relaxed);
    *out = ClapSwing {
        amount: f32::from_bits((bits >> 32) as u32),
        feel_ms: f32::from_bits(bits as u32),
    };
    true
}

static HOST_SWING: ClapHostSwing = ClapHostSwing {
    get: host_swing_get,
};

unsafe extern "C" fn host_get_extension(host: *const ClapHost, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return std::ptr::null();
    }
    let id = CStr::from_ptr(id).to_bytes_with_nul();
    if id == CLAP_EXT_VOICE_INFO {
        &HOST_VOICE_INFO as *const ClapHostVoiceInfo as *const c_void
    } else if id == CLAP_EXT_NOTE_NAME {
        &HOST_NOTE_NAME as *const ClapHostNoteName as *const c_void
    } else if id == CLAP_EXT_MINI_CURVE_DISPLAY {
        &HOST_MINI_CURVE as *const ClapHostMiniCurveDisplay as *const c_void
    } else if id == CLAP_EXT_SWING && host_log(host).offers_swing {
        &HOST_SWING as *const ClapHostSwing as *const c_void
    } else {
        std::ptr::null()
    }
}
unsafe extern "C" fn host_noop(_: *const ClapHost) {}
unsafe extern "C" fn host_request_callback(host: *const ClapHost) {
    CALLBACK_REQUESTS.fetch_add(1, Ordering::Relaxed);
    host_log(host)
        .callback_requests
        .fetch_add(1, Ordering::Relaxed);
}

unsafe extern "C" fn host_request_restart(host: *const ClapHost) {
    host_log(host)
        .restart_requests
        .fetch_add(1, Ordering::Relaxed);
}

/// A created, activated and processing plugin instance; `destroy`s itself
/// on drop. Every method is a thin wrapper over one ABI call, so tests
/// can call main-thread and audio-thread entry points from different
/// threads at once, as a real host may.
pub struct TestPlugin {
    ptr: *const ClapPlugin,
    _host: Box<ClapHost>,
    /// `_host.host_data`; dropped after the plugin is destroyed.
    log: Box<HostLog>,
    /// The tempo field of the transport each block carries, as `f64`
    /// bits; `TRANSPORT_OFF` sends no transport at all.
    transport_tempo: AtomicU64,
    /// With a transport: its song position in beats and tempo ramp (BPM
    /// per frame), as `f64` bits; `TRANSPORT_OFF` for the position sends
    /// no beat timeline.
    transport_pos: AtomicU64,
    transport_inc: AtomicU64,
    /// The bar the next blocks are in, `(bar_start beats, bar_number, tsig_num, tsig_denom)`;
    /// a `tsig_num` of 0 sends no time signature.
    transport_bar: Mutex<(f64, i32, u16, u16)>,
    /// The `steady_time` of the next block; -1 is "none".
    steady_time: AtomicI64,
}

/// `transport_tempo`'s "no transport" (a NaN pattern no caller sets).
const TRANSPORT_OFF: u64 = u64::MAX;

// The plugin's own thread-safety rules are what the tests check; the
// wrapper only carries the pointers.
unsafe impl Send for TestPlugin {}
unsafe impl Sync for TestPlugin {}

impl TestPlugin {
    /// Creates `plugin_id` from `entry`, then `init`, `activate(48 kHz)`
    /// and `start_processing`.
    pub fn new(entry: &ClapPluginEntry, plugin_id: &CStr) -> Self {
        Self::create(entry, plugin_id, None)
    }

    /// As [`Self::new`], its host offering `com.slimphonic.swing`, answering `swing` until
    /// [`Self::set_host_swing`] changes it.
    pub fn with_host_swing(entry: &ClapPluginEntry, plugin_id: &CStr, swing: ClapSwing) -> Self {
        Self::create(entry, plugin_id, Some(swing))
    }

    /// The swing the host answers from now on (an instance made by [`Self::with_host_swing`]).
    pub fn set_host_swing(&self, swing: ClapSwing) {
        self.log.swing.store(swing_bits(swing), Ordering::Relaxed);
    }

    fn create(entry: &ClapPluginEntry, plugin_id: &CStr, swing: Option<ClapSwing>) -> Self {
        let log = Box::new(HostLog {
            main_thread: std::thread::current().id(),
            callback_requests: AtomicUsize::new(0),
            restart_requests: AtomicUsize::new(0),
            voice_info_changed: AtomicUsize::new(0),
            voice_info_changed_off_main: AtomicUsize::new(0),
            note_names_changed: AtomicUsize::new(0),
            note_names_changed_off_main: AtomicUsize::new(0),
            curve_changed: AtomicUsize::new(0),
            curve_changed_off_main: AtomicUsize::new(0),
            curve_dynamic: Default::default(),
            offers_swing: swing.is_some(),
            swing: AtomicU64::new(swing_bits(swing.unwrap_or(ClapSwing::STRAIGHT))),
        });
        let host = Box::new(ClapHost {
            clap_version: CLAP_VERSION,
            host_data: &*log as *const HostLog as *mut c_void,
            name: c"clap_test_host".as_ptr(),
            vendor: c"Slimphonic".as_ptr(),
            url: c"".as_ptr(),
            version: c"0".as_ptr(),
            get_extension: host_get_extension,
            request_restart: host_request_restart,
            request_process: host_noop,
            request_callback: host_request_callback,
        });
        unsafe {
            let factory = (entry.get_factory)(CLAP_PLUGIN_FACTORY_ID.as_ptr() as *const c_char)
                as *const ClapPluginFactory;
            assert!(!factory.is_null(), "no plugin factory");
            let ptr = ((*factory).create_plugin)(factory, &*host, plugin_id.as_ptr());
            assert!(!ptr.is_null(), "create_plugin failed");
            assert!(((*ptr).init)(ptr), "init failed");
            assert!(((*ptr).activate)(ptr, 48_000.0, 1, 8192), "activate failed");
            assert!(((*ptr).start_processing)(ptr), "start_processing failed");
            Self {
                ptr,
                _host: host,
                log,
                transport_tempo: AtomicU64::new(TRANSPORT_OFF),
                transport_pos: AtomicU64::new(TRANSPORT_OFF),
                transport_inc: AtomicU64::new(0f64.to_bits()),
                transport_bar: Mutex::new((0.0, 0, 0, 4)),
                steady_time: AtomicI64::new(-1),
            }
        }
    }

    /// How often this instance called `host.request_callback`.
    pub fn callback_requests(&self) -> usize {
        self.log.callback_requests.load(Ordering::Relaxed)
    }

    /// How often this instance called `host.request_restart` (the test
    /// host only counts it).
    pub fn restart_requests(&self) -> usize {
        self.log.restart_requests.load(Ordering::Relaxed)
    }

    /// How often this instance called the host's `clap.note-name` `changed`, and how many of
    /// those calls came from a thread other than the one that created it (`[main-thread]`).
    pub fn note_names_changed(&self) -> (usize, usize) {
        (
            self.log.note_names_changed.load(Ordering::Relaxed),
            self.log.note_names_changed_off_main.load(Ordering::Relaxed),
        )
    }

    /// How often this instance called the host's `clap.voice-info`
    /// `changed`, and how many of those calls came from a thread other
    /// than the one that created it (a spec violation: `[main-thread]`).
    pub fn voice_info_changed(&self) -> (usize, usize) {
        (
            self.log.voice_info_changed.load(Ordering::Relaxed),
            self.log.voice_info_changed_off_main.load(Ordering::Relaxed),
        )
    }

    /// How often this instance called the host's `clap.mini-curve-display`
    /// `changed`, and how many of those came off the main thread (a spec
    /// violation: `[main-thread]`).
    pub fn curve_changed(&self) -> (usize, usize) {
        (
            self.log.curve_changed.load(Ordering::Relaxed),
            self.log.curve_changed_off_main.load(Ordering::Relaxed),
        )
    }

    /// What the plugin last told the host's `set_dynamic`, if anything.
    pub fn curve_dynamic(&self) -> Option<bool> {
        match self.log.curve_dynamic.load(Ordering::Relaxed) {
            0 => None,
            v => Some(v == 2),
        }
    }

    /// `clap.voice-info.get`, if the plugin implements it.
    pub fn voice_info(&self) -> Option<ClapVoiceInfo> {
        unsafe {
            let ext = self.extension::<ClapPluginVoiceInfo>(CLAP_EXT_VOICE_INFO)?;
            let mut info = ClapVoiceInfo::default();
            (ext.get)(self.ptr, &mut info).then_some(info)
        }
    }

    /// The raw plugin pointer, for plugin-specific calls.
    pub fn ptr(&self) -> *const ClapPlugin {
        self.ptr
    }

    /// The plugin's extension `id` as `T`, for plugin-specific calls.
    ///
    /// # Safety
    /// `T` must be the struct the plugin returns for `id`.
    pub unsafe fn extension<T>(&self, id: &[u8]) -> Option<&T> {
        let p = ((*self.ptr).get_extension)(self.ptr, id.as_ptr() as *const c_char);
        (!p.is_null()).then(|| &*(p as *const T))
    }

    /// One block: `input` (stereo, may be empty for an instrument) into
    /// `out_l`/`out_r`, with note-ons for `keys` at offset 0. Returns the
    /// plugin's status. Allocates nothing itself.
    pub fn process(
        &self,
        input: Option<(&[f32], &[f32])>,
        out_l: &mut [f32],
        out_r: &mut [f32],
        keys: &[i16],
    ) -> i32 {
        let note = |key: i16| ClapEventNote {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventNote>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_NOTE_ON,
                flags: 0,
            },
            note_id: -1,
            port_index: 0,
            channel: 0,
            key,
            velocity: 1.0,
        };
        let mut notes = [note(0), note(0), note(0), note(0)];
        let count = keys.len().min(notes.len());
        for (note, &key) in notes.iter_mut().zip(keys) {
            note.key = key;
        }
        let events = NoteList(&notes[..count]);
        let in_events = ClapInputEvents {
            ctx: &events as *const NoteList as *mut c_void,
            size: note_list_size,
            get: note_list_get,
        };
        self.process_with(input, out_l, out_r, &in_events, &discard_out_events())
    }

    /// One block like [`TestPlugin::process`], with `events` (time-ordered,
    /// see [`param_event`]) as its input events instead of note-ons.
    /// Allocates nothing itself.
    pub fn process_params(
        &self,
        input: Option<(&[f32], &[f32])>,
        out_l: &mut [f32],
        out_r: &mut [f32],
        events: &[ClapEventParamValue],
    ) -> i32 {
        let list = ParamList(events);
        let in_events = ClapInputEvents {
            ctx: &list as *const ParamList as *mut c_void,
            size: param_list_size,
            get: param_list_get,
        };
        self.process_with(input, out_l, out_r, &in_events, &discard_out_events())
    }

    /// One block like [`TestPlugin::process`], with `events` (at most
    /// [`MAX_TIMED_EVENTS`], time-ordered) as its input events, each on its
    /// own frame. Allocates nothing itself.
    pub fn process_timed(
        &self,
        input: Option<(&[f32], &[f32])>,
        out_l: &mut [f32],
        out_r: &mut [f32],
        events: &[TimedEvent],
    ) -> i32 {
        assert!(events.len() <= MAX_TIMED_EVENTS, "too many events");
        let stored: [Option<StoredEvent>; MAX_TIMED_EVENTS] =
            std::array::from_fn(|i| events.get(i).map(StoredEvent::from));
        let headers: [*const ClapEventHeader; MAX_TIMED_EVENTS] = std::array::from_fn(|i| {
            stored[i]
                .as_ref()
                .map_or(std::ptr::null(), StoredEvent::header)
        });
        self.process_headers(input, out_l, out_r, &headers[..events.len()])
    }

    /// One block like [`TestPlugin::process_timed`] with any number of
    /// events, built up front in an [`EventList`]. Allocates nothing itself.
    pub fn process_events(
        &self,
        input: Option<(&[f32], &[f32])>,
        out_l: &mut [f32],
        out_r: &mut [f32],
        events: &EventList,
    ) -> i32 {
        self.process_headers(input, out_l, out_r, &events.headers)
    }

    /// One block of `events` like [`TestPlugin::process_events`], returning the
    /// `(key, note id)` of every `CLAP_EVENT_NOTE_END` the plugin sent.
    pub fn note_ends(
        &self,
        out_l: &mut [f32],
        out_r: &mut [f32],
        events: &EventList,
    ) -> Vec<(i16, i32)> {
        unsafe extern "C" fn collect(
            list: *const ClapOutputEvents,
            header: *const ClapEventHeader,
        ) -> bool {
            if (*header).event_type == CLAP_EVENT_NOTE_END {
                let ends = &mut *((*list).ctx as *mut Vec<(i16, i32)>);
                let note = &*(header as *const ClapEventNote);
                ends.push((note.key, note.note_id));
            }
            true
        }
        let mut ends = Vec::new();
        let out = ClapOutputEvents {
            ctx: &mut ends as *mut Vec<(i16, i32)> as *mut c_void,
            try_push: collect,
        };
        let list = HeaderList(&events.headers);
        let in_events = ClapInputEvents {
            ctx: &list as *const HeaderList as *mut c_void,
            size: header_list_size,
            get: header_list_get,
        };
        self.process_with(None, out_l, out_r, &in_events, &out);
        ends
    }

    /// `frames` of audio in blocks of `block` frames, `first` arriving at
    /// the start of the first block and nothing after.
    pub fn render(&self, first: &[TimedEvent], frames: usize, block: usize) -> StereoBlock {
        let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
        while out_l.len() < frames {
            let n = block.min(frames - out_l.len());
            let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
            let events = EventList::new(if out_l.is_empty() { first } else { &[] });
            self.process_events(None, &mut l, &mut r, &events);
            out_l.extend_from_slice(&l);
            out_r.extend_from_slice(&r);
        }
        (out_l, out_r)
    }

    fn process_headers(
        &self,
        input: Option<(&[f32], &[f32])>,
        out_l: &mut [f32],
        out_r: &mut [f32],
        headers: &[*const ClapEventHeader],
    ) -> i32 {
        let list = HeaderList(headers);
        let in_events = ClapInputEvents {
            ctx: &list as *const HeaderList as *mut c_void,
            size: header_list_size,
            get: header_list_get,
        };
        self.process_with(input, out_l, out_r, &in_events, &discard_out_events())
    }

    fn process_with(
        &self,
        input: Option<(&[f32], &[f32])>,
        out_l: &mut [f32],
        out_r: &mut [f32],
        in_events: &ClapInputEvents,
        out_events: &ClapOutputEvents,
    ) -> i32 {
        let frames = out_l.len().min(out_r.len());
        let mut in_channels = [std::ptr::null_mut::<f32>(); 2];
        let input_buffer = input.map(|(l, r)| {
            in_channels = [l.as_ptr() as *mut f32, r.as_ptr() as *mut f32];
            ClapAudioBuffer {
                data32: in_channels.as_mut_ptr(),
                data64: std::ptr::null_mut(),
                channel_count: 2,
                latency: 0,
                constant_mask: 0,
            }
        });
        let mut out_channels = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        let mut output = ClapAudioBuffer {
            data32: out_channels.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let bar = *self.transport_bar.lock().unwrap();
        let tempo_bits = self.transport_tempo.load(Ordering::Relaxed);
        let pos_bits = self.transport_pos.load(Ordering::Relaxed);
        let beats = if pos_bits == TRANSPORT_OFF {
            0
        } else {
            CLAP_TRANSPORT_HAS_BEATS_TIMELINE
        };
        let transport = ClapEventTransport {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventTransport>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_TRANSPORT,
                flags: 0,
            },
            flags: CLAP_TRANSPORT_HAS_TEMPO
                | CLAP_TRANSPORT_IS_PLAYING
                | beats
                | if bar.2 > 0 {
                    CLAP_TRANSPORT_HAS_TIME_SIGNATURE
                } else {
                    0
                },
            song_pos_beats: if pos_bits == TRANSPORT_OFF {
                0
            } else {
                (f64::from_bits(pos_bits) * CLAP_BEATTIME_FACTOR) as i64
            },
            song_pos_seconds: 0,
            tempo: f64::from_bits(tempo_bits),
            tempo_inc: f64::from_bits(self.transport_inc.load(Ordering::Relaxed)),
            loop_start_beats: 0,
            loop_end_beats: 0,
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: (bar.0 * CLAP_BEATTIME_FACTOR) as i64,
            bar_number: bar.1,
            tsig_num: bar.2,
            tsig_denom: bar.3,
        };
        let process = ClapProcess {
            steady_time: self.steady_time.load(Ordering::Relaxed),
            frames_count: frames as u32,
            transport: if tempo_bits == TRANSPORT_OFF {
                std::ptr::null()
            } else {
                &transport as *const ClapEventTransport as *const _
            },
            audio_inputs: input_buffer
                .as_ref()
                .map_or(std::ptr::null(), |b| b as *const ClapAudioBuffer),
            audio_outputs: &mut output,
            audio_inputs_count: input_buffer.is_some() as u32,
            audio_outputs_count: 1,
            in_events,
            out_events,
        };
        unsafe { ((*self.ptr).process)(self.ptr, &process) }
    }

    /// From the next block on, `process` carries a transport event with
    /// the tempo flag and this tempo (any value, a 0 or a negative one
    /// included); `None` sends no transport again.
    pub fn set_transport_tempo(&self, tempo: Option<f64>) {
        let bits = tempo.map_or(TRANSPORT_OFF, f64::to_bits);
        self.transport_tempo.store(bits, Ordering::Relaxed);
        self.transport_pos.store(TRANSPORT_OFF, Ordering::Relaxed);
        self.transport_inc.store(0f64.to_bits(), Ordering::Relaxed);
    }

    /// From the next block on, `process` carries a playing transport at
    /// song position `song_pos_beats` (with the beat-timeline flag), `tempo`
    /// BPM, ramping by `tempo_inc` BPM per frame: a test that follows a
    /// ramp sets each block's own.
    pub fn set_transport(&self, song_pos_beats: f64, tempo: f64, tempo_inc: f64) {
        self.transport_tempo
            .store(tempo.to_bits(), Ordering::Relaxed);
        self.transport_pos
            .store(song_pos_beats.to_bits(), Ordering::Relaxed);
        self.transport_inc
            .store(tempo_inc.to_bits(), Ordering::Relaxed);
    }

    /// From the next block on, a transport carries the time signature `num`/`denom` (the flag
    /// set) and the bar the block starts in: its `start_beats` and the host's `number`.
    /// `num` 0 takes the time signature away again.
    pub fn set_transport_bar(&self, start_beats: f64, number: i32, num: u16, denom: u16) {
        *self.transport_bar.lock().unwrap() = (start_beats, number, num, denom);
    }

    /// From the next block on, `process` carries this `steady_time` (the
    /// host's running sample count; -1 none), so a test can leave gaps in it.
    pub fn set_steady_time(&self, steady_time: i64) {
        self.steady_time.store(steady_time, Ordering::Relaxed);
    }

    /// `(id, min, max)` of every parameter.
    pub fn params(&self) -> Vec<(u32, f64, f64)> {
        unsafe {
            let Some(ext) = self.extension::<ClapPluginParams>(CLAP_EXT_PARAMS) else {
                return Vec::new();
            };
            (0..(ext.count)(self.ptr))
                .filter_map(|i| {
                    let mut info: ClapParamInfo = std::mem::zeroed();
                    (ext.get_info)(self.ptr, i, &mut info).then_some((
                        info.id,
                        info.min_value,
                        info.max_value,
                    ))
                })
                .collect()
        }
    }

    /// The name of parameter `id`.
    pub fn param_name(&self, id: u32) -> Option<String> {
        unsafe {
            let ext = self.extension::<ClapPluginParams>(CLAP_EXT_PARAMS)?;
            (0..(ext.count)(self.ptr)).find_map(|i| {
                let mut info: ClapParamInfo = std::mem::zeroed();
                ((ext.get_info)(self.ptr, i, &mut info) && info.id == id).then(|| {
                    CStr::from_ptr(info.name.as_ptr())
                        .to_string_lossy()
                        .into_owned()
                })
            })
        }
    }

    /// The id of every stepped parameter.
    pub fn stepped_params(&self) -> Vec<u32> {
        unsafe {
            let Some(ext) = self.extension::<ClapPluginParams>(CLAP_EXT_PARAMS) else {
                return Vec::new();
            };
            (0..(ext.count)(self.ptr))
                .filter_map(|i| {
                    let mut info: ClapParamInfo = std::mem::zeroed();
                    ((ext.get_info)(self.ptr, i, &mut info)
                        && info.flags & CLAP_PARAM_IS_STEPPED != 0)
                        .then_some(info.id)
                })
                .collect()
        }
    }

    pub fn get_value(&self, id: u32) -> Option<f64> {
        unsafe {
            let ext = self.extension::<ClapPluginParams>(CLAP_EXT_PARAMS)?;
            let mut value = 0.0;
            (ext.get_value)(self.ptr, id, &mut value).then_some(value)
        }
    }

    /// Sets params through `clap.params.flush`. Per the spec that's a
    /// main-thread call only while inactive; while active it belongs to
    /// the processing thread, between `process` calls, never alongside one.
    pub fn flush_values(&self, values: &[(u32, f64)]) {
        let events: Vec<ClapEventParamValue> = values
            .iter()
            .map(|&(id, value)| param_event(0, id, value))
            .collect();
        self.flush_events(&events);
    }

    /// [`Self::flush_values`] with the events already built, so a flush that allocates is the
    /// plugin's.
    pub fn flush_events(&self, events: &[ClapEventParamValue]) {
        unsafe {
            let Some(ext) = self.extension::<ClapPluginParams>(CLAP_EXT_PARAMS) else {
                return;
            };
            let list = ParamList(events);
            let in_events = ClapInputEvents {
                ctx: &list as *const ParamList as *mut c_void,
                size: param_list_size,
                get: param_list_get,
            };
            (ext.flush)(self.ptr, &in_events, &discard_out_events());
        }
    }

    pub fn save(&self) -> Option<Vec<u8>> {
        unsafe {
            let ext = self.extension::<ClapPluginState>(CLAP_EXT_STATE)?;
            let mut bytes: Vec<u8> = Vec::new();
            let stream = ClapOStream {
                ctx: &mut bytes as *mut Vec<u8> as *mut c_void,
                write: vec_write,
            };
            (ext.save)(self.ptr, &stream).then_some(bytes)
        }
    }

    pub fn load(&self, bytes: &[u8]) -> bool {
        unsafe {
            let Some(ext) = self.extension::<ClapPluginState>(CLAP_EXT_STATE) else {
                return false;
            };
            let mut reader = Reader(bytes, 0);
            let stream = ClapIStream {
                ctx: &mut reader as *mut Reader as *mut c_void,
                read: reader_read,
            };
            (ext.load)(self.ptr, &stream)
        }
    }

    pub fn latency(&self) -> Option<u32> {
        unsafe {
            let ext = self.extension::<ClapPluginLatency>(CLAP_EXT_LATENCY)?;
            Some((ext.get)(self.ptr))
        }
    }

    pub fn reset(&self) {
        unsafe { ((*self.ptr).reset)(self.ptr) }
    }

    pub fn on_main_thread(&self) {
        unsafe { ((*self.ptr).on_main_thread)(self.ptr) }
    }

    /// The restart a plugin asked for: off, then on again at 48 kHz.
    pub fn restart(&self) {
        unsafe {
            ((*self.ptr).stop_processing)(self.ptr);
            ((*self.ptr).deactivate)(self.ptr);
            assert!(((*self.ptr).activate)(self.ptr, 48_000.0, 1, 4096));
            assert!(((*self.ptr).start_processing)(self.ptr));
        }
    }
}

impl Drop for TestPlugin {
    fn drop(&mut self) {
        unsafe {
            ((*self.ptr).stop_processing)(self.ptr);
            ((*self.ptr).deactivate)(self.ptr);
            ((*self.ptr).destroy)(self.ptr);
        }
    }
}

/// The most events one [`TestPlugin::process_timed`] block takes.
pub const MAX_TIMED_EVENTS: usize = 16;

/// One input event for [`TestPlugin::process_timed`], each with its frame.
#[derive(Clone, Copy, Debug)]
pub enum TimedEvent {
    /// `(frame, key, velocity 0..1)`.
    On(u32, i16, f64),
    /// `(frame, key)`.
    Off(u32, i16),
    /// `(frame, key)`: a `CLAP_EVENT_NOTE_CHOKE`.
    Choke(u32, i16),
    /// `(frame, status, data1, data2)`: a raw 3-byte MIDI message (a CC,
    /// a pitch bend).
    Midi(u32, u8, u8, u8),
    /// `(frame, param id, value)`.
    Param(u32, u32, f64),
    /// `(frame, key, expression id, value)`: a `CLAP_EVENT_NOTE_EXPRESSION` with note id
    /// -1, as the app sends one right after its note-on.
    Expression(u32, i16, i32, f64),
}

impl TimedEvent {
    /// The frame this event is on.
    pub fn frame(&self) -> u32 {
        match *self {
            Self::On(t, ..)
            | Self::Off(t, _)
            | Self::Choke(t, _)
            | Self::Midi(t, ..)
            | Self::Param(t, ..)
            | Self::Expression(t, ..) => t,
        }
    }

    /// This event moved to frame `time`.
    pub fn at(self, time: u32) -> Self {
        match self {
            Self::On(_, key, velocity) => Self::On(time, key, velocity),
            Self::Off(_, key) => Self::Off(time, key),
            Self::Choke(_, key) => Self::Choke(time, key),
            Self::Midi(_, status, data1, data2) => Self::Midi(time, status, data1, data2),
            Self::Param(_, id, value) => Self::Param(time, id, value),
            Self::Expression(_, key, id, value) => Self::Expression(time, key, id, value),
        }
    }
}

struct HeaderList<'a>(&'a [*const ClapEventHeader]);
unsafe extern "C" fn header_list_size(list: *const ClapInputEvents) -> u32 {
    let list = &*((*list).ctx as *const HeaderList);
    list.0.len() as u32
}
unsafe extern "C" fn header_list_get(
    list: *const ClapInputEvents,
    i: u32,
) -> *const ClapEventHeader {
    let list = &*((*list).ctx as *const HeaderList);
    list.0[i as usize]
}

/// One [`TimedEvent`] as the ABI struct the plugin reads.
enum StoredEvent {
    Note(ClapEventNote),
    Midi(ClapEventMidi),
    Param(ClapEventParamValue),
    Expression(ClapEventNoteExpression),
}

impl StoredEvent {
    fn header(&self) -> *const ClapEventHeader {
        // Every event struct starts with its header.
        match self {
            Self::Note(e) => &e.header,
            Self::Midi(e) => &e.header,
            Self::Param(e) => &e.header,
            Self::Expression(e) => &e.header,
        }
    }
}

impl From<&TimedEvent> for StoredEvent {
    fn from(event: &TimedEvent) -> Self {
        let header = |size: usize, event_type: u16, time: u32| ClapEventHeader {
            size: size as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type,
            flags: 0,
        };
        let note = |event_type: u16, time: u32, key: i16, velocity: f64| {
            Self::Note(ClapEventNote {
                header: header(std::mem::size_of::<ClapEventNote>(), event_type, time),
                note_id: -1,
                port_index: 0,
                channel: 0,
                key,
                velocity,
            })
        };
        match *event {
            TimedEvent::On(time, key, velocity) => note(CLAP_EVENT_NOTE_ON, time, key, velocity),
            TimedEvent::Off(time, key) => note(CLAP_EVENT_NOTE_OFF, time, key, 0.0),
            TimedEvent::Choke(time, key) => note(CLAP_EVENT_NOTE_CHOKE, time, key, 0.0),
            TimedEvent::Midi(time, status, data1, data2) => Self::Midi(ClapEventMidi {
                header: header(std::mem::size_of::<ClapEventMidi>(), CLAP_EVENT_MIDI, time),
                port_index: 0,
                data: [status, data1, data2],
            }),
            TimedEvent::Param(time, id, value) => Self::Param(param_event(time, id, value)),
            TimedEvent::Expression(time, key, expression_id, value) => {
                Self::Expression(ClapEventNoteExpression {
                    header: header(
                        std::mem::size_of::<ClapEventNoteExpression>(),
                        CLAP_EVENT_NOTE_EXPRESSION,
                        time,
                    ),
                    expression_id,
                    note_id: -1,
                    port_index: 0,
                    channel: 0,
                    key,
                    value,
                })
            }
        }
    }
}

/// Any number of time-ordered events for [`TestPlugin::process_events`],
/// built before the block so that processing it allocates nothing.
pub struct EventList {
    _events: Vec<StoredEvent>,
    headers: Vec<*const ClapEventHeader>,
}

impl EventList {
    pub fn new(events: &[TimedEvent]) -> Self {
        let events: Vec<StoredEvent> = events.iter().map(StoredEvent::from).collect();
        // The Vec's heap buffer does not move with the list.
        let headers = events.iter().map(StoredEvent::header).collect();
        Self {
            _events: events,
            headers,
        }
    }
}

/// A `CLAP_EVENT_PARAM_VALUE` for param `id` at frame `time`.
pub fn param_event(time: u32, id: u32, value: f64) -> ClapEventParamValue {
    ClapEventParamValue {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventParamValue>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id: id,
        cookie: std::ptr::null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    }
}

struct NoteList<'a>(&'a [ClapEventNote]);
unsafe extern "C" fn note_list_size(list: *const ClapInputEvents) -> u32 {
    let list = &*((*list).ctx as *const NoteList);
    list.0.len() as u32
}
unsafe extern "C" fn note_list_get(list: *const ClapInputEvents, i: u32) -> *const ClapEventHeader {
    let list = &*((*list).ctx as *const NoteList);
    &list.0[i as usize].header
}

struct ParamList<'a>(&'a [ClapEventParamValue]);
unsafe extern "C" fn param_list_size(list: *const ClapInputEvents) -> u32 {
    let list = &*((*list).ctx as *const ParamList);
    list.0.len() as u32
}
unsafe extern "C" fn param_list_get(
    list: *const ClapInputEvents,
    i: u32,
) -> *const ClapEventHeader {
    let list = &*((*list).ctx as *const ParamList);
    &list.0[i as usize].header
}

unsafe extern "C" fn discard_try_push(
    _: *const ClapOutputEvents,
    _: *const ClapEventHeader,
) -> bool {
    true
}
/// An output-event list that accepts and drops everything.
fn discard_out_events() -> ClapOutputEvents {
    ClapOutputEvents {
        ctx: std::ptr::null_mut(),
        try_push: discard_try_push,
    }
}

unsafe extern "C" fn vec_write(stream: *const ClapOStream, buf: *const c_void, n: u64) -> i64 {
    let bytes = &mut *((*stream).ctx as *mut Vec<u8>);
    bytes.extend_from_slice(std::slice::from_raw_parts(buf as *const u8, n as usize));
    n as i64
}

struct Reader<'a>(&'a [u8], usize);
unsafe extern "C" fn reader_read(stream: *const ClapIStream, buf: *mut c_void, n: u64) -> i64 {
    let r = &mut *((*stream).ctx as *mut Reader);
    let n = (n as usize).min(r.0.len() - r.1);
    std::ptr::copy_nonoverlapping(r.0[r.1..].as_ptr(), buf as *mut u8, n);
    r.1 += n;
    n as i64
}

/// Both channels of one block.
pub type StereoBlock = (Vec<f32>, Vec<f32>);

/// The shared sample-accuracy check for an instrument: on a fresh `new()`
/// plugin, a block of `setup` events, then one 256-frame block of `events`
/// (time-ordered, on distinct frames) rendered whole; and on another, the
/// same with that block split at its events' frames, each piece starting
/// with its own event. Returns both renders of the block: a plugin that
/// puts every event on its own frame makes them bit-identical. Any number
/// of events.
pub fn whole_and_split(
    new: impl Fn() -> TestPlugin,
    setup: &[TimedEvent],
    events: &[TimedEvent],
) -> (StereoBlock, StereoBlock) {
    const BLOCK: usize = 256;
    let frame = |event: &TimedEvent| event.frame() as usize;
    let render = |split: bool| {
        let plugin = new();
        let run = |l: &mut [f32], r: &mut [f32], events: &[TimedEvent]| {
            plugin.process_events(None, l, r, &EventList::new(events));
        };
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        run(&mut l, &mut r, setup);
        if !split {
            run(&mut l, &mut r, events);
            return (l, r);
        }
        let first = events.first().map_or(BLOCK, frame);
        run(&mut l[..first], &mut r[..first], &[]);
        for (i, event) in events.iter().enumerate() {
            let (from, to) = (frame(event), events.get(i + 1).map_or(BLOCK, frame));
            run(&mut l[from..to], &mut r[from..to], &[event.at(0)]);
        }
        (l, r)
    };
    (render(false), render(true))
}

/// The shared allocation test: once warmed up, `process` neither
/// allocates nor frees on the processing thread, over blocks of noise
/// input (an effect) or note-ons (an instrument) in which every parameter
/// moves mid-block, alternating between its default and 70 % of its
/// range, a `params.flush` between blocks and a `reset` now and then. An
/// instrument also gets blocks of note-offs, a choke, a mod-wheel CC and a
/// pitch bend. After a block of 70 % events every stepped parameter reads back
/// a whole number in its range: the event loop stored it through `apply_value`,
/// not the raw `set_value`. Then every stepped parameter visits each of its
/// steps and returns, since a choice may build its state when it is picked.
///
/// The calling test binary must install `alloc_counter::CountingAllocator`
/// as its global allocator; this checks that it counts.
pub fn assert_process_never_allocates(
    entry: &ClapPluginEntry,
    plugin_id: &CStr,
    is_instrument: bool,
) {
    assert_process_never_allocates_with_tempo(entry, plugin_id, is_instrument, None);
}

/// [`assert_process_never_allocates`] with every block carrying a transport
/// at `tempo` BPM (see [`TestPlugin::set_transport_tempo`]) for a plugin
/// that reads the song tempo.
pub fn assert_process_never_allocates_with_tempo(
    entry: &ClapPluginEntry,
    plugin_id: &CStr,
    is_instrument: bool,
    tempo: Option<f64>,
) {
    const BLOCK: usize = 256;
    let before = alloc_counter::thread_alloc_count();
    drop(std::hint::black_box(Box::new(0u64)));
    assert!(
        alloc_counter::thread_alloc_count() > before,
        "install alloc_counter::CountingAllocator as the test binary's global allocator"
    );

    let plugin = TestPlugin::new(entry, plugin_id);
    plugin.set_transport_tempo(tempo);
    let params = plugin.params();
    let defaults: Vec<f64> = params
        .iter()
        .map(|&(id, _, _)| plugin.get_value(id).expect("get_value"))
        .collect();
    // Each param's change on its own frame, spread over the block, in
    // time order.
    let at = |i: usize| (i * BLOCK / params.len().max(1)) as u32;
    let to_defaults: Vec<ClapEventParamValue> = params
        .iter()
        .zip(&defaults)
        .enumerate()
        .map(|(i, (&(id, _, _), &value))| param_event(at(i), id, value))
        .collect();
    let to_moved: Vec<ClapEventParamValue> = params
        .iter()
        .enumerate()
        .map(|(i, &(id, min, max))| param_event(at(i), id, min + (max - min) * 0.7))
        .collect();
    let stepped: Vec<(u32, f64, f64)> = plugin
        .stepped_params()
        .into_iter()
        .filter_map(|id| params.iter().copied().find(|p| p.0 == id))
        .collect();
    let widest = stepped
        .iter()
        .map(|&(_, min, max)| (max - min) as usize)
        .max()
        .unwrap_or(0);
    // Block `k` has every stepped parameter on its step `k`, wrapping.
    let to_steps: Vec<Vec<ClapEventParamValue>> = (0..=widest + 1)
        .map(|k| {
            let step = |&(id, min, max): &(u32, f64, f64)| {
                (id, min + (k % ((max - min) as usize + 1)) as f64)
            };
            stepped
                .iter()
                .map(step)
                .enumerate()
                .map(|(i, (id, value))| param_event(at(i), id, value))
                .collect()
        })
        .collect();
    let mut seed = 0x9e37_79b9u32;
    let input: Vec<f32> = (0..BLOCK)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32 - 0.5) * 1.5
        })
        .collect();
    let input = (!is_instrument).then_some((input.as_slice(), input.as_slice()));
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut block = |n: usize| {
        if is_instrument && n.is_multiple_of(4) {
            plugin.process(input, &mut l, &mut r, &[48, 55, 60, 64]);
        } else if is_instrument && n % 4 == 1 {
            let events = [
                TimedEvent::Midi(10, 0xB0, 1, 90),
                TimedEvent::Midi(20, 0xE0, 0, 100),
                TimedEvent::Off(30, 48),
                TimedEvent::Choke(40, 55),
                TimedEvent::Off(50, 60),
                TimedEvent::Midi(60, 0xE0, 0, 64),
            ];
            plugin.process_timed(input, &mut l, &mut r, &events);
        } else {
            let events = if n.is_multiple_of(2) {
                &to_defaults
            } else {
                &to_moved
            };
            plugin.process_params(input, &mut l, &mut r, events);
            if !n.is_multiple_of(2) {
                for &(id, min, max) in &stepped {
                    let value = plugin.get_value(id).expect("get_value");
                    assert!(
                        value.fract() == 0.0 && (min..=max).contains(&value),
                        "stepped parameter {id} reads {value} after 70 % of its range: \
                         the event loop must store through `apply_value`"
                    );
                }
            }
        }
        assert!(
            l.iter().chain(&r).all(|s| s.is_finite()),
            "non-finite output in block {n}"
        );
        if n % 7 == 3 {
            plugin.flush_events(if n.is_multiple_of(2) {
                &to_defaults
            } else {
                &to_moved
            });
        }
        if n % 29 == 28 {
            plugin.reset();
        }
    };
    for n in 0..32 {
        block(n);
    }
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    for n in 32..96 {
        block(n);
    }
    for events in &to_steps {
        plugin.process_params(input, &mut l, &mut r, events);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
    assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
}

/// `process` with `count` parameter events in one block (far past what our
/// host sends, spread over the block in time order, every param in turn)
/// allocates and frees nothing once warmed up: the plugin's event list is
/// built with its capacity and drops the rest. Needs the counting allocator
/// as [`assert_process_never_allocates`] does.
pub fn assert_dense_param_events_never_allocate(
    entry: &ClapPluginEntry,
    plugin_id: &CStr,
    is_instrument: bool,
    count: usize,
) {
    const BLOCK: usize = 256;
    let plugin = TestPlugin::new(entry, plugin_id);
    let params = plugin.params();
    assert!(
        !params.is_empty(),
        "a plugin without params has no dense block"
    );
    let events: Vec<ClapEventParamValue> = (0..count)
        .map(|i| {
            let (id, min, max) = params[i % params.len()];
            let t = (i % 7) as f64 / 7.0;
            param_event((i * BLOCK / count) as u32, id, min + (max - min) * t)
        })
        .collect();
    let input: Vec<f32> = (0..BLOCK)
        .map(|i| ((i % 17) as f32 / 17.0 - 0.5) * 0.8)
        .collect();
    let input = (!is_instrument).then_some((input.as_slice(), input.as_slice()));
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    for _ in 0..4 {
        plugin.process_params(input, &mut l, &mut r, &events);
    }
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    for n in 0..8 {
        plugin.process_params(input, &mut l, &mut r, &events);
        assert!(
            l.iter().chain(&r).all(|s| s.is_finite()),
            "non-finite output in block {n}"
        );
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
    assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
}

/// The shared parameter-timing test for an effect: a step of param `id` to
/// `value` at frame 700 of a 1024-frame block lands on that frame. The
/// block with the event must equal, bit for bit, the same input rendered as
/// two blocks split at frame 700 with the event at the start of the second;
/// equal to a run without the event before frame 700 (not applied at frame
/// 0); and different after it (the param is audible on this input).
pub fn assert_param_step_lands_on_its_frame(
    new: impl Fn() -> TestPlugin,
    id: u32,
    value: f64,
    input: &[f32],
) {
    const AT: usize = 700;
    assert!(input.len() > AT);
    let frames = input.len();
    let run = |events: &[ClapEventParamValue], split: bool| {
        let plugin = new();
        let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
        if split {
            let (a, b) = (&input[..AT], &input[AT..]);
            let (l1, l2) = l.split_at_mut(AT);
            let (r1, r2) = r.split_at_mut(AT);
            plugin.process_params(Some((a, a)), l1, r1, &[]);
            plugin.process_params(Some((b, b)), l2, r2, &[param_event(0, id, value)]);
        } else {
            plugin.process_params(Some((input, input)), &mut l, &mut r, events);
        }
        l
    };
    let stepped = run(&[param_event(AT as u32, id, value)], false);
    let split = run(&[], true);
    let untouched = run(&[], false);
    assert_eq!(stepped, split, "a step at frame {AT} equals a split block");
    assert_eq!(stepped[..AT], untouched[..AT], "nothing changes before it");
    assert_ne!(
        stepped[AT..],
        untouched[AT..],
        "the step is audible after it"
    );
}

/// [`assert_param_step_lands_on_its_frame`] on the standard 1024-frame
/// pseudo-noise input, fed to both channels of a fresh plugin each run.
pub fn assert_param_step_lands_on_its_frame_in_noise(
    entry: &ClapPluginEntry,
    plugin_id: &CStr,
    id: u32,
    value: f64,
) {
    let input: Vec<f32> = (0..1024u32)
        .map(|i| (((i * 7919) % 211) as f32 / 211.0 - 0.5) * 0.8)
        .collect();
    assert_param_step_lands_on_its_frame(|| TestPlugin::new(entry, plugin_id), id, value, &input);
}

/// What a repeatability check leaves out: `(plugin id, parameter name, why)`; an empty name is
/// the whole plugin.
type LeftOut = [(&'static CStr, &'static str, &'static str)];

/// What [`assert_reset_renders_as_fresh`] leaves out.
const RESET_LEFT_OUT: &LeftOut = &[
    (c"com.slimphonic.arpeggiatore", "", NO_AUDIO),
    (
        c"com.slimphonic.sampler",
        "Mode",
        "Slicer with every other knob moved sounds on none of the keys played",
    ),
    (c"com.slimphonic.parametric-eq", "Band 1 Freq", LATCHES_2X),
    (c"com.slimphonic.parametric-eq", "Band 2 Freq", LATCHES_2X),
    (c"com.slimphonic.parametric-eq", "Band 3 Freq", LATCHES_2X),
    (c"com.slimphonic.parametric-eq", "Band 4 Freq", LATCHES_2X),
    (c"com.slimphonic.parametric-eq", "Band 5 Freq", LATCHES_2X),
    (c"com.slimphonic.parametric-eq", "Band 6 Freq", LATCHES_2X),
    // Off by default at 20 kHz.
    (c"com.slimphonic.parametric-eq", "Band 7 Type", LATCHES_2X),
    (
        c"com.slimphonic.luthier",
        "",
        "differs from frame 2, by up to 0.08, after its velocity and key rows moved; on hold",
    ),
    (
        c"com.slimphonic.winds",
        "Instrument",
        "a new instrument's sounds load in the background, by design",
    ),
];

/// What [`assert_block_size_independent`] leaves out.
const BLOCK_SIZE_LEFT_OUT: &LeftOut = &[
    (c"com.slimphonic.arpeggiatore", "", NO_AUDIO),
    (c"com.slimphonic.sampler", "Interpolation", REBUILD),
    (c"com.slimphonic.sampler", "Reverse", REBUILD),
    (c"com.slimphonic.sampler", "Remove DC Offset", REBUILD),
    (c"com.slimphonic.sampler", "Normalize", REBUILD),
    // The tempo here is not the sample's, so the switch asks for a stretch.
    (c"com.slimphonic.sampler", "Stretch", REBUILD),
    (
        c"com.slimphonic.luthier",
        "",
        "its velocity and key rows differ by block size, by up to 0.08 from frame 2; on hold",
    ),
];

const NO_AUDIO: &str = "it puts out notes, not audio; its own tests compare them";
const LATCHES_2X: &str =
    "it turns 2x on, whose latency is then held until the next activation, by design";
const REBUILD: &str = "the sample is rebuilt for it, which lands at the next block, by design";

/// `moves` without the parameters `table` leaves out; none when it leaves the plugin out.
fn moves_but(plugin: &TestPlugin, table: &LeftOut, plugin_id: &CStr) -> Vec<(u32, f64, f64)> {
    let mut moves = moves(plugin);
    for (_, name, why) in table.iter().filter(|(id, ..)| *id == plugin_id) {
        eprintln!("left out, {plugin_id:?} {name}: {why}");
        if name.is_empty() {
            return Vec::new();
        }
        moves.retain(|m| plugin.param_name(m.0).as_deref() != Some(*name));
    }
    moves
}

fn left_out(table: &LeftOut, plugin_id: &CStr) -> bool {
    table
        .iter()
        .any(|(id, name, _)| *id == plugin_id && name.is_empty())
}

/// Frames the two repeatability checks render: a second, or a quarter of it for a plugin whose
/// checks took over 15 s with that.
fn run_frames(plugin_id: &CStr) -> usize {
    if plugin_id == c"com.slimphonic.soundfont" {
        12_000
    } else {
        48_000
    }
}
/// The largest block a plugin is activated for.
const MAX_BLOCK: usize = 8192;

/// What the repeatability checks feed a plugin: a noisy sine whose level steps, from well over
/// full scale down to nearly nothing, the two channels apart (an effect), or a chord and a later note
/// (an instrument), in blocks of `sizes`, cycled, with `events` (frames counted from the start)
/// added.
fn run(
    plugin: &TestPlugin,
    instrument: bool,
    events: &[TimedEvent],
    sizes: &[usize],
    frames: usize,
) -> StereoBlock {
    let mut seed = 0x9e37_79b9u32;
    let mut signal = |i: usize, hz: f32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let noise = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
        let sine = (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin();
        let peak = [1.9, 0.0005, 0.4, 0.05][(i / 5000) % 4];
        (0.8 * sine + 0.2 * noise) * peak
    };
    let (in_l, in_r): StereoBlock = (0..frames)
        // Off any note of the scale, so a pitch corrector has something to correct.
        .map(|i| (signal(i, 229.0), signal(i, 343.0)))
        .unzip();
    let mut all = events.to_vec();
    if instrument {
        use TimedEvent::{Off, On};
        all.extend([On(0, 36, 0.9), On(0, 60, 0.8), On(0, 64, 0.7)]);
        all.extend([Off(3000, 60), On(3500, 67, 0.9)]);
        all.sort_by_key(TimedEvent::frame);
    }
    let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
    let mut at = 0;
    for &size in sizes.iter().cycle() {
        let n = size.min(frames - at);
        let block: Vec<TimedEvent> = all
            .iter()
            .filter(|e| (at..at + n).contains(&(e.frame() as usize)))
            .map(|e| e.at(e.frame() - at as u32))
            .collect();
        let input = (!instrument).then(|| (&in_l[at..at + n], &in_r[at..at + n]));
        // A host with a tempo says where in the song each block starts.
        let tempo = plugin.transport_tempo.load(Ordering::Relaxed);
        if tempo != TRANSPORT_OFF {
            let tempo = f64::from_bits(tempo);
            plugin.set_transport(at as f64 * tempo / (60.0 * 48_000.0), tempo, 0.0);
        }
        let events = EventList::new(&block);
        plugin.process_events(input, &mut l[at..at + n], &mut r[at..at + n], &events);
        at += n;
        if at == frames {
            break;
        }
    }
    (l, r)
}

/// `(id, value now, a value far from it)` of every parameter.
fn moves(plugin: &TestPlugin) -> Vec<(u32, f64, f64)> {
    let stepped = plugin.stepped_params();
    plugin
        .params()
        .into_iter()
        .map(|(id, min, max)| {
            let now = plugin.get_value(id).expect("get_value");
            let at = |t: f64| {
                let value = min + (max - min) * t;
                if stepped.contains(&id) {
                    value.round()
                } else {
                    value
                }
            };
            let far = if (at(0.7) - now).abs() > (max - min) * 0.1 {
                at(0.7)
            } else {
                at(0.2)
            };
            (id, now, far)
        })
        .collect()
}

/// The first frame where two renders differ and the largest difference.
fn difference(a: &StereoBlock, b: &StereoBlock) -> Option<(usize, f32)> {
    let pairs = || a.0.iter().zip(&b.0).chain(a.1.iter().zip(&b.1));
    let first = (0..a.0.len())
        .find(|&i| a.0[i].to_bits() != b.0[i].to_bits() || a.1[i].to_bits() != b.1[i].to_bits())?;
    Some((first, pairs().fold(0.0, |m, (x, y)| m.max((x - y).abs()))))
}

fn assert_audible(render: &StereoBlock) {
    assert!(
        render.0.iter().chain(&render.1).any(|s| s.abs() > 1e-4),
        "silent, so the check proves nothing: give it a `new` that loads something"
    );
}

/// The shared reset test: a plugin that has played at its start values and then with every
/// parameter moved renders, once reset, what a fresh one renders, bit for bit: with the parameters
/// still moved (what they switch on keeps nothing), and set back (no glide is left on its way).
/// `new` makes the plugin, with whatever it needs loaded to sound.
pub fn assert_reset_renders_as_fresh(
    new: impl Fn() -> TestPlugin,
    plugin_id: &CStr,
    instrument: bool,
) {
    if left_out(RESET_LEFT_OUT, plugin_id) {
        return;
    }
    let frames = run_frames(plugin_id);
    let render = |plugin: &TestPlugin| run(plugin, instrument, &[], &[512], frames);
    let fresh = render(&new());
    assert_audible(&fresh);
    let used = new();
    let params = moves_but(&used, RESET_LEFT_OUT, plugin_id);
    // As a host does: the values, then the main-thread callback the plugin may have asked for.
    let set = |plugin: &TestPlugin, values: &[(u32, f64)]| {
        plugin.flush_values(values);
        plugin.on_main_thread();
    };
    let moved: Vec<(u32, f64)> = params.iter().map(|&(id, _, far)| (id, far)).collect();
    let back: Vec<(u32, f64)> = params.iter().map(|&(id, now, _)| (id, now)).collect();
    let fresh_moved = new();
    set(&fresh_moved, &moved);
    fresh_moved.reset();
    let fresh_moved = render(&fresh_moved);
    assert_audible(&fresh_moved);

    render(&used);
    set(&used, &moved);
    render(&used);
    used.on_main_thread();
    for (values, fresh, how) in [(&moved, &fresh_moved, "moved"), (&back, &fresh, "set back")] {
        set(&used, values);
        used.reset();
        let again = render(&used);
        if let Some((frame, max)) = difference(fresh, &again) {
            panic!(
                "reset, parameters {how}: differs from fresh from frame {frame}, by up to {max}"
            );
        }
    }
}

/// The tempo the block-size test gives a plugin that reads one: every frame is then an exact
/// binary fraction of a beat, so the song position rounds alike however blocks are cut.
const EXACT_TEMPO: f64 = 175.78125;

/// The shared block-size test: with each parameter in turn moving mid-render (and back), one
/// whole block and uneven small ones give the same bits. `new` as for
/// [`assert_reset_renders_as_fresh`].
pub fn assert_block_size_independent(
    new: impl Fn() -> TestPlugin,
    plugin_id: &CStr,
    instrument: bool,
) {
    if left_out(BLOCK_SIZE_LEFT_OUT, plugin_id) {
        return;
    }
    let mut failed = Vec::new();
    let moves = moves_but(&new(), BLOCK_SIZE_LEFT_OUT, plugin_id);
    let frames = run_frames(plugin_id);
    let new = || {
        let plugin = new();
        if plugin.transport_tempo.load(Ordering::Relaxed) != TRANSPORT_OFF {
            plugin.set_transport_tempo(Some(EXACT_TEMPO));
        }
        plugin
    };
    for (i, (id, now, far)) in moves.into_iter().enumerate() {
        let events = [
            TimedEvent::Param(1000, id, far),
            TimedEvent::Param(frames as u32 / 2 + 1, id, now),
        ];
        let plugin = new();
        let whole = run(&plugin, instrument, &events, &[MAX_BLOCK], frames);
        if i == 0 {
            assert_audible(&whole);
        }
        let sizes = [1, 53, 64, 700, 256, 3];
        let split = run(&new(), instrument, &events, &sizes, frames);
        if let Some((frame, max)) = difference(&whole, &split) {
            let name = plugin.param_name(id).unwrap_or_default();
            failed.push(format!("{name} ({id}): from frame {frame}, by up to {max}"));
        }
    }
    assert!(
        failed.is_empty(),
        "the block size changes the output:\n{}",
        failed.join("\n")
    );
}

/// The standard tests every bundled plugin has, as `#[test]` functions
/// (call it inside the plugin's test module, once per crate):
/// `every_parameter_text_round_trips`, `process_neither_allocates_nor_frees`,
/// `process_with_5000_param_events_allocates_nothing`,
/// `process_runs_safely_while_state_is_loaded_and_read`,
/// `a_reset_renders_as_a_fresh_instance`, `the_output_does_not_depend_on_the_block_size`,
/// and for an effect
/// `a_param_step_lands_on_its_own_frame`. The test binary needs the
/// `alloc_counter::CountingAllocator` global allocator, and the plugin crate
/// `clap_plugin_support` as a dependency.
///
/// `entry` is `&clap_entry`, `id` the plugin id `&CStr`, `instrument` whether
/// it is fed notes (true) or noise (false). Optional, in this order: `shared`
/// (the `PluginParams` type; leave it out when the plugin's text test has its
/// own extra checks), `tempo` (BPM carried by every block, for a plugin that
/// reads the song tempo), `step` (`(param id, value)`: the parameter an
/// effect steps at frame 700, audible on noise; an instrument leaves it out), `new` (a
/// `fn() -> TestPlugin` with what it needs loaded, for an instrument that is silent without).
#[macro_export]
macro_rules! standard_plugin_tests {
    (
        entry: $entry:expr, id: $id:expr, instrument: $instrument:expr
        $(, shared: $shared:ty)?
        $(, tempo: $tempo:expr)?
        $(, step: ($step_id:expr, $step_value:expr))?
        $(, new: $new:expr)?
        $(,)?
    ) => {
        /// The plugin the repeatability tests play.
        fn repeatable() -> $crate::TestPlugin {
            let new: fn() -> $crate::TestPlugin = || $crate::TestPlugin::new($entry, $id);
            $(let new: fn() -> $crate::TestPlugin = $new;)?
            let plugin = new();
            $(plugin.set_transport_tempo(Some($tempo));)?
            plugin
        }

        #[test]
        fn a_reset_renders_as_a_fresh_instance() {
            $crate::assert_reset_renders_as_fresh(repeatable, $id, $instrument);
        }

        #[test]
        fn the_output_does_not_depend_on_the_block_size() {
            $crate::assert_block_size_independent(repeatable, $id, $instrument);
        }

        $(
            #[test]
            fn every_parameter_text_round_trips() {
                ::clap_plugin_support::assert_param_text_round_trips::<$shared>();
            }
        )?

        #[test]
        fn process_neither_allocates_nor_frees() {
            $crate::assert_process_never_allocates_with_tempo(
                $entry,
                $id,
                $instrument,
                None $(.or(Some($tempo)))?,
            );
        }

        #[test]
        fn process_with_5000_param_events_allocates_nothing() {
            $crate::assert_dense_param_events_never_allocate($entry, $id, $instrument, 5000);
        }

        #[test]
        fn process_runs_safely_while_state_is_loaded_and_read() {
            $crate::process_while_loading_states(
                $entry,
                $id,
                $instrument,
                ::std::time::Duration::from_secs(1),
            );
        }

        $(
            #[test]
            fn a_param_step_lands_on_its_own_frame() {
                $crate::assert_param_step_lands_on_its_frame_in_noise(
                    $entry,
                    $id,
                    $step_id,
                    $step_value,
                );
            }
        )?
    };
}

/// The shared concurrency test. One thread runs `process` (a decaying
/// noise input for an effect, a note every few blocks for an instrument,
/// a `reset` now and then) until `TARGET_BLOCKS` blocks and `TARGET_LOADS`
/// loads are done or `duration` has passed, whichever comes first (and
/// on until at least `MIN_BLOCKS` blocks and `MIN_LOADS` loads, whatever
/// the CPU speed), asserting every output sample is finite. Meanwhile this thread alternates between two states — the
/// defaults, and every parameter moved to 70 % of its range — loaded with
/// `state_load` (or, for a plugin without `clap.state`, applied with
/// `params.flush`), while also saving, reading every param and the
/// latency, and servicing `on_main_thread`. At the end the plugin's state
/// (its `state_save`, or every param value) must equal the last state
/// loaded. The plugin is active throughout, so that `params.flush`
/// fallback is requested from this thread but runs on the process thread
/// between blocks, as the spec requires.
pub fn process_while_loading_states(
    entry: &ClapPluginEntry,
    plugin_id: &CStr,
    is_instrument: bool,
    duration: Duration,
) {
    process_while_main_thread_runs(entry, plugin_id, is_instrument, duration, |_, _| {});
}

/// The work after which a run ends early, before its `duration`: a
/// bundled effect does this in about a tenth of a second.
const TARGET_BLOCKS: u64 = 2_000;
const TARGET_LOADS: u32 = 2_000;
/// The least work [`process_while_main_thread_runs_normalized`] waits for
/// on each thread, past its `duration`, before it counts as a real run.
const MIN_BLOCKS: u64 = 50;
const MIN_LOADS: u32 = 10;
/// Only a hang trips this: the run normally ends by its `duration`.
const HANG_GUARD: Duration = Duration::from_secs(30);

/// [`process_while_loading_states`], plus `extra(plugin, round)` on the
/// main thread every round, between the state loads: a plugin's own
/// main-thread entry points (a Drum Kit pad load, a Sampler sample load).
/// The final state check still holds, because the last call is a full
/// state load.
pub fn process_while_main_thread_runs(
    entry: &ClapPluginEntry,
    plugin_id: &CStr,
    is_instrument: bool,
    duration: Duration,
    extra: impl Fn(&TestPlugin, u32),
) {
    process_while_main_thread_runs_normalized(
        entry,
        plugin_id,
        is_instrument,
        duration,
        |state| state.to_vec(),
        extra,
    );
}

/// [`process_while_main_thread_runs`], with the final state check made on
/// `normalize(state)`: for a third-party plugin whose state carries data
/// that legitimately changes across a load (Vital's embedded sample).
pub fn process_while_main_thread_runs_normalized(
    entry: &ClapPluginEntry,
    plugin_id: &CStr,
    is_instrument: bool,
    duration: Duration,
    normalize: impl Fn(&[u8]) -> Vec<u8>,
    extra: impl Fn(&TestPlugin, u32),
) {
    let plugin = Arc::new(TestPlugin::new(entry, plugin_id));
    let params = plugin.params();
    let defaults: Vec<(u32, f64)> = params
        .iter()
        .map(|&(id, _, _)| (id, plugin.get_value(id).expect("get_value")))
        .collect();
    let moved: Vec<(u32, f64)> = params
        .iter()
        .map(|&(id, min, max)| (id, min + (max - min) * 0.7))
        .collect();
    let default_state = plugin.save();
    // No process thread exists yet, so this thread is the one processing.
    plugin.flush_values(&moved);
    let moved_state = plugin.save();
    if let (Some(a), Some(b)) = (&default_state, &moved_state) {
        assert_ne!(a, b, "moving every param must change the state");
    }

    // The `params.flush` fallback: request `n << 1 | moved_wanted` here,
    // and the process thread flushes that set between blocks and
    // acknowledges `n`.
    let flush_request = Arc::new(AtomicU64::new(0));
    let flush_ack = Arc::new(AtomicU64::new(0));
    let mut flush_seq = 0u64;
    let mut load = |moved_wanted: bool| match (&default_state, &moved_state) {
        (Some(a), Some(b)) => assert!(plugin.load(if moved_wanted { b } else { a }), "state_load"),
        _ => {
            flush_seq += 1;
            flush_request.store(flush_seq << 1 | moved_wanted as u64, Ordering::Release);
        }
    };

    let stop = Arc::new(AtomicBool::new(false));
    let blocks_done = Arc::new(AtomicU64::new(0));
    let audio = {
        let (plugin, stop, blocks_done) = (plugin.clone(), stop.clone(), blocks_done.clone());
        let (flush_request, flush_ack) = (flush_request.clone(), flush_ack.clone());
        let (defaults, moved) = (defaults.clone(), moved.clone());
        std::thread::spawn(move || {
            let (mut in_l, mut in_r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
            let (mut out_l, mut out_r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
            let mut seed = 0x1234_5678u32;
            let mut blocks = 0u64;
            let mut flushed = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let request = flush_request.load(Ordering::Acquire);
                if request >> 1 > flushed {
                    flushed = request >> 1;
                    plugin.flush_values(if request & 1 == 1 { &moved } else { &defaults });
                    flush_ack.store(flushed, Ordering::Release);
                }
                for (l, r) in in_l.iter_mut().zip(in_r.iter_mut()) {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    *l = (seed as f32 / u32::MAX as f32 - 0.5) * 1.5;
                    *r = -*l * 0.5;
                }
                let keys: &[i16] = if is_instrument && blocks.is_multiple_of(5) {
                    &[60]
                } else {
                    &[]
                };
                let input = (!is_instrument).then_some((in_l.as_slice(), in_r.as_slice()));
                plugin.process(input, &mut out_l, &mut out_r, keys);
                assert!(
                    out_l.iter().chain(&out_r).all(|s| s.is_finite()),
                    "non-finite output in block {blocks}"
                );
                if blocks % 97 == 96 {
                    plugin.reset();
                }
                blocks += 1;
                blocks_done.store(blocks, Ordering::Relaxed);
            }
            blocks
        })
    };

    // Run until the target work is done or `duration` is up, then on
    // until both threads have done enough work to prove anything: on a
    // loaded machine (a full parallel test run) a fixed window alone can
    // end before they have.
    let started = Instant::now();
    let min_until = started + duration;
    let mut loads = 0u32;
    while (Instant::now() < min_until
        && (blocks_done.load(Ordering::Relaxed) < TARGET_BLOCKS || loads < TARGET_LOADS))
        || blocks_done.load(Ordering::Relaxed) < MIN_BLOCKS
        || loads < MIN_LOADS
    {
        assert!(
            started.elapsed() < HANG_GUARD,
            "no progress in {HANG_GUARD:?}: {} blocks, {loads} loads",
            blocks_done.load(Ordering::Relaxed)
        );
        load(loads.is_multiple_of(2));
        loads += 1;
        let _ = plugin.save();
        for &(id, _, _) in &params {
            assert!(plugin.get_value(id).is_some(), "get_value({id})");
        }
        let _ = plugin.latency();
        extra(&plugin, loads);
        plugin.on_main_thread();
    }
    load(true);
    let waiting_since = Instant::now();
    while flush_ack.load(Ordering::Acquire) < flush_seq {
        assert!(
            waiting_since.elapsed() < HANG_GUARD,
            "the process thread never flushed the last params"
        );
        std::thread::yield_now();
    }
    stop.store(true, Ordering::Relaxed);
    let blocks = audio.join().expect("the process thread panicked");
    plugin.on_main_thread();

    assert!(
        blocks >= MIN_BLOCKS,
        "the process thread really ran ({blocks} blocks)"
    );
    assert!(
        loads >= MIN_LOADS,
        "the main thread really loaded ({loads} loads)"
    );
    match &moved_state {
        Some(moved_state) => assert!(
            normalize(&plugin.save().expect("save")) == normalize(moved_state),
            "the final state is the last one loaded"
        ),
        None => {
            for &(id, value) in &moved {
                let now = plugin.get_value(id).expect("get_value");
                assert!(
                    (now - value).abs() < 1e-3,
                    "param {id} is {now}, the last value set was {value}"
                );
            }
        }
    }
}
