//! Tests: Notes, params, state blobs and the sample handoff through the C ABI.
//! The sample handoff (`SamplerSwap` through `Shared::swap`) driven
//! through the real C ABI, with a stub host.

use super::*;
use crate::derive::*;
use crate::sample_swap::LIVE_SWAPS;
use crate::state::*;
use resampling::{anti_alias_cutoff_hz, band_limited_copy};
use sample_asset::SampleAssetChannel;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::Arc;

/// Tests that count `LIVE_SWAPS` run one at a time.
pub(crate) static SERIAL: Mutex<()> = Mutex::new(());

static CALLBACK_REQUESTS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn host_get_extension(_: *const ClapHost, _: *const c_char) -> *const c_void {
    std::ptr::null()
}
unsafe extern "C" fn host_noop(_: *const ClapHost) {}
unsafe extern "C" fn host_request_callback(_: *const ClapHost) {
    CALLBACK_REQUESTS.fetch_add(1, Ordering::Relaxed);
}

fn stub_host() -> Box<ClapHost> {
    Box::new(ClapHost {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: std::ptr::null(),
        vendor: std::ptr::null(),
        url: std::ptr::null(),
        version: std::ptr::null(),
        get_extension: host_get_extension,
        request_restart: host_noop,
        request_process: host_noop,
        request_callback: host_request_callback,
    })
}

/// A created, activated, processing plugin; `destroy` on drop.
struct Plugin {
    ptr: *const ClapPlugin,
    _host: Box<ClapHost>,
}
unsafe impl Send for Plugin {}
unsafe impl Sync for Plugin {}

impl Plugin {
    fn new() -> Self {
        let host = stub_host();
        unsafe {
            let factory = (clap_entry.get_factory)(CLAP_PLUGIN_FACTORY_ID.as_ptr().cast())
                as *const ClapPluginFactory;
            let ptr = ((*factory).create_plugin)(factory, &*host, PLUGIN_ID.as_ptr());
            assert!(!ptr.is_null());
            assert!(((*ptr).init)(ptr));
            assert!(((*ptr).activate)(ptr, 48_000.0, 1, 512));
            assert!(((*ptr).start_processing)(ptr));
            Self { ptr, _host: host }
        }
    }

    /// One block of `frames` with note-ons for `keys` at offset 0;
    /// returns both output channels.
    fn process(&self, frames: usize, keys: &[i16]) -> (Vec<f32>, Vec<f32>) {
        let mut l = vec![0.0f32; frames];
        let mut r = vec![0.0f32; frames];
        self.process_into(&mut l, &mut r, keys);
        (l, r)
    }

    /// `process` into caller-owned buffers (no allocation here).
    fn process_into(&self, l: &mut [f32], r: &mut [f32], keys: &[i16]) {
        let mut notes: [ClapEventNote; 4] =
            std::array::from_fn(|_| note_event(CLAP_EVENT_NOTE_ON, 0));
        let count = keys.len().min(notes.len());
        for (note, &key) in notes.iter_mut().zip(keys) {
            note.key = key;
        }
        self.process_events(l, r, &notes[..count]);
    }

    /// `process` with the given note events (on, off, choke), all at
    /// offset 0. No allocation here.
    fn process_events(&self, l: &mut [f32], r: &mut [f32], notes: &[ClapEventNote]) {
        self.process_events_out(l, r, notes, std::ptr::null());
    }

    /// The note-ends the plugin sent in one block of `notes`, as `(key, note id)`.
    fn note_ends(&self, notes: &[ClapEventNote]) -> Vec<(i16, i32)> {
        unsafe extern "C" fn try_push(
            list: *const ClapOutputEvents,
            header: *const ClapEventHeader,
        ) -> bool {
            let ends = &mut *((*list).ctx as *mut Vec<(i16, i32)>);
            if (*header).event_type == CLAP_EVENT_NOTE_END {
                let ev = &*(header as *const ClapEventNote);
                ends.push((ev.key, ev.note_id));
            }
            true
        }
        let mut ends = Vec::new();
        let out = ClapOutputEvents {
            ctx: &mut ends as *mut Vec<(i16, i32)> as *mut c_void,
            try_push,
        };
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        self.process_events_out(&mut l, &mut r, notes, &out);
        ends
    }

    fn process_events_out(
        &self,
        l: &mut [f32],
        r: &mut [f32],
        notes: &[ClapEventNote],
        out_events: *const ClapOutputEvents,
    ) {
        struct Events<'a>(&'a [ClapEventNote]);
        unsafe extern "C" fn size(list: *const ClapInputEvents) -> u32 {
            let events = &*((*list).ctx as *const Events);
            events.0.len() as u32
        }
        unsafe extern "C" fn get(list: *const ClapInputEvents, i: u32) -> *const ClapEventHeader {
            let events = &*((*list).ctx as *const Events);
            &events.0[i as usize].header
        }
        let events = Events(notes);
        let in_events = ClapInputEvents {
            ctx: &events as *const Events as *mut c_void,
            size,
            get,
        };
        let mut channels = [l.as_mut_ptr(), r.as_mut_ptr()];
        let mut output = ClapAudioBuffer {
            data32: channels.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let process = ClapProcess {
            steady_time: -1,
            frames_count: l.len() as u32,
            transport: std::ptr::null(),
            audio_inputs: std::ptr::null(),
            audio_outputs: &mut output,
            audio_inputs_count: 0,
            audio_outputs_count: 1,
            in_events: &in_events,
            out_events,
        };
        unsafe { ((*self.ptr).process)(self.ptr, &process) };
    }

    /// `state_load` from `bytes`.
    fn load(&self, bytes: &[u8]) -> bool {
        struct Reader<'a>(&'a [u8], usize);
        unsafe extern "C" fn read(s: *const ClapIStream, buf: *mut c_void, n: u64) -> i64 {
            let r = &mut *((*s).ctx as *mut Reader);
            let n = (n as usize).min(r.0.len() - r.1);
            std::ptr::copy_nonoverlapping(r.0[r.1..].as_ptr(), buf as *mut u8, n);
            r.1 += n;
            n as i64
        }
        let mut reader = Reader(bytes, 0);
        let stream = ClapIStream {
            ctx: &mut reader as *mut Reader as *mut c_void,
            read,
        };
        unsafe { state_load(self.ptr, &stream) }
    }

    fn on_main_thread(&self) {
        unsafe { ((*self.ptr).on_main_thread)(self.ptr) };
    }

    /// Sets a param as a param event would: an atomic store.
    fn set_param(&self, id: u32, value: f64) {
        unsafe { super::Plugin::shared_of(self.ptr) }
            .params
            .set_value(id, value);
    }

    fn audio(&self) -> &AudioState {
        unsafe { super::Plugin::audio_of(self.ptr) }
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        unsafe {
            ((*self.ptr).stop_processing)(self.ptr);
            ((*self.ptr).deactivate)(self.ptr);
            ((*self.ptr).destroy)(self.ptr);
        }
    }
}

/// A note event of `event_type` for `key`, at offset 0.
fn note_event(event_type: u16, key: i16) -> ClapEventNote {
    ClapEventNote {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventNote>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type,
            flags: 0,
        },
        note_id: -1,
        port_index: 0,
        channel: 0,
        key,
        velocity: 1.0,
    }
}

/// A note event addressed by key, channel and note id.
fn addressed_note(event_type: u16, key: i16, channel: i16, id: i32) -> ClapEventNote {
    ClapEventNote {
        channel,
        note_id: id,
        ..note_event(event_type, key)
    }
}

/// A plugin holding a long sample with notes 60 and 62 sounding, two
/// voices on key 60 (ids 1 and 2) and one on 62 (id 3).
fn three_voices() -> Plugin {
    let plugin = Plugin::new();
    assert!(plugin.load(&raw_pcm(48_000, 0.5)));
    let on = |key, id| addressed_note(CLAP_EVENT_NOTE_ON, key, 0, id);
    let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    plugin.process_events(&mut l, &mut r, &[on(60, 1), on(60, 2), on(62, 3)]);
    assert_eq!(plugin.audio().voice_pool.active_voice_count(), 3);
    plugin
}

/// Voices released after one more block of `off`.
fn released(plugin: &Plugin, off: &[ClapEventNote]) -> usize {
    let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    plugin.process_events(&mut l, &mut r, off);
    plugin.audio().voice_pool.released_voice_count()
}

/// A NaN or infinite value must not reach a parameter (a NaN polyphony
/// once meant no voices at all).
#[test]
fn a_nan_param_value_is_ignored() {
    use clap_test_host::{param_event, TestPlugin};
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let before = plugin.get_value(PARAM_POLYPHONY).unwrap();
    let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    let events = [
        param_event(0, PARAM_POLYPHONY, f64::NAN),
        param_event(1, PARAM_POLYPHONY, f64::INFINITY),
    ];
    plugin.process_params(None, &mut l, &mut r, &events);
    assert_eq!(plugin.get_value(PARAM_POLYPHONY), Some(before));
}

#[test]
fn a_wildcard_note_off_releases_every_voice_of_that_key() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = three_voices();
    // Channel and note id are wildcards: both voices of key 60 release.
    let off = addressed_note(CLAP_EVENT_NOTE_OFF, 60, -1, -1);
    assert_eq!(released(&plugin, &[off]), 2, "both voices of key 60");
}

#[test]
fn a_note_off_with_a_note_id_releases_only_that_voice() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = three_voices();
    let off = addressed_note(CLAP_EVENT_NOTE_OFF, 60, -1, 2);
    assert_eq!(released(&plugin, &[off]), 1);
}

#[test]
fn a_wildcard_key_note_off_releases_every_voice() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = three_voices();
    let off = addressed_note(CLAP_EVENT_NOTE_OFF, -1, -1, -1);
    assert_eq!(released(&plugin, &[off]), 3);
}

#[test]
fn a_midi_note_on_and_off_play_and_release_a_voice() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    use clap_test_host::{EventList, TestPlugin, TimedEvent};
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    let voices = || {
        unsafe { super::Plugin::audio_of(plugin.ptr()) }
            .voice_pool
            .active_voice_count()
    };
    let released = || {
        unsafe { super::Plugin::audio_of(plugin.ptr()) }
            .voice_pool
            .released_voice_count()
    };
    plugin.process_events(
        None,
        &mut l,
        &mut r,
        &EventList::new(&[TimedEvent::Midi(0, 0x90, 64, 100)]),
    );
    assert_eq!((voices(), released()), (1, 0));
    plugin.process_events(
        None,
        &mut l,
        &mut r,
        &EventList::new(&[TimedEvent::Midi(0, 0x80, 64, 0)]),
    );
    assert_eq!(released(), 1);
}

/// A choke removes its voices at once and tells the host each note ended.
#[test]
fn a_choke_ends_its_voices_and_reports_note_end() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = three_voices();
    let choke = addressed_note(CLAP_EVENT_NOTE_CHOKE, 60, -1, -1);
    let mut ends = plugin.note_ends(&[choke]);
    ends.sort();
    assert_eq!(ends, vec![(60, 1), (60, 2)]);
    assert_eq!(
        plugin.audio().voice_pool.active_voice_count(),
        1,
        "key 62 plays on"
    );
    let all = addressed_note(CLAP_EVENT_NOTE_CHOKE, -1, -1, -1);
    assert_eq!(plugin.note_ends(&[all]), vec![(62, 3)]);
    assert_eq!(plugin.audio().voice_pool.active_voice_count(), 0);
}

/// Stereo white-ish noise as raw PCM, `frames` long.
fn noise_pcm(frames: u32) -> Vec<u8> {
    let mut bytes = CLAP_SAMPLER_SAMPLE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&frames.to_le_bytes());
    let mut seed = 0x1234_5678u32;
    for _ in 0..frames * 2 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let v = ((seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * 0.5;
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes
}

/// Processes silent blocks (sleeping between them, so the worker
/// runs) until `done` holds or 2 s pass.
fn process_until(plugin: &Plugin, keys: &[i16], done: impl Fn(&AudioState) -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_into(&mut l, &mut r, keys);
    while std::time::Instant::now() < deadline {
        if done(plugin.audio()) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
        plugin.process_into(&mut l, &mut r, &[]);
    }
    done(plugin.audio())
}

/// The raw-PCM `state_load` format: frame count, then stereo `value`s.
pub(crate) fn raw_pcm(frames: u32, value: f32) -> Vec<u8> {
    let mut bytes = CLAP_SAMPLER_SAMPLE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&frames.to_le_bytes());
    for _ in 0..frames * 2 {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

/// A full `clap.state` blob that names `path`, with default params and a default table.
pub(crate) fn state_with_path(path: &str) -> Vec<u8> {
    let params = Params::new();
    let values: Vec<f64> = (0..PARAM_COUNT)
        .map(|id| params.value(id).unwrap())
        .collect();
    state_blob(
        &values,
        path,
        &sample_asset::SliceTable::default().to_bytes(),
    )
}

/// A `clap.state` blob of the current version from its three parts.
pub(crate) fn state_blob(values: &[f64], path: &str, table: &[u8]) -> Vec<u8> {
    let mut bytes = STATE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&STATE_VERSION.to_le_bytes());
    for v in values {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.extend_from_slice(&(path.len() as u32).to_le_bytes());
    bytes.extend_from_slice(path.as_bytes());
    bytes.extend_from_slice(&(table.len() as u32).to_le_bytes());
    bytes.extend_from_slice(table);
    bytes
}

/// A mono 16-bit WAV of `frames` samples at `value`.
pub(crate) fn write_wav(path: &std::path::Path, frames: u32, value: i16) {
    let data_len = frames * 2;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&(48_000u32 * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for _ in 0..frames {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    std::fs::write(path, bytes).unwrap();
}

/// One thread renders (with notes) for ~2 s while another keeps loading
/// samples (raw PCM and by path), reading every param and servicing
/// `on_main_thread`, as CLAP allows. Output stays finite, the last load
/// wins, and no `SamplerSwap` leaks.
#[test]
fn loading_while_processing_is_safe_and_the_last_load_wins() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let live_before = LIVE_SWAPS.load(Ordering::Relaxed);
    let dir = test_tmp::TestDir::new("slim_sampler_handoff");
    let wav_a = dir.join("a.wav");
    let wav_b = dir.join("b.wav");
    write_wav(&wav_a, 3_000, 8_000);
    write_wav(&wav_b, 5_000, -8_000);

    let plugin = Arc::new(Plugin::new());
    let stop = Arc::new(AtomicBool::new(false));
    let audio = {
        let (plugin, stop) = (plugin.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut blocks = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let key = 48 + (blocks % 36) as i16;
                let keys: &[i16] = if blocks.is_multiple_of(8) {
                    &[key]
                } else {
                    &[]
                };
                let (l, r) = plugin.process(256, keys);
                assert!(l.iter().chain(&r).all(|s| s.is_finite()));
                if blocks.is_multiple_of(97) {
                    unsafe { ((*plugin.ptr).reset)(plugin.ptr) };
                }
                blocks += 1;
            }
            blocks
        })
    };

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut loads = 0u32;
    let mut value = 0.0f32;
    while std::time::Instant::now() < deadline {
        loads += 1;
        match loads % 3 {
            0 => assert!(plugin.load(&state_with_path(wav_a.to_str().unwrap()))),
            1 => assert!(plugin.load(&state_with_path(wav_b.to_str().unwrap()))),
            _ => {
                value = loads as f32 / 1_000_000.0;
                assert!(plugin.load(&raw_pcm(1_000 + loads % 500, value)));
            }
        }
        for id in 0..PARAM_COUNT {
            let mut out = 0.0;
            unsafe {
                assert!((PARAMS_EXT.get_value)(plugin.ptr, id, &mut out));
            }
        }
        plugin.on_main_thread();
    }
    // End on a known raw-PCM load, then let the audio side install it.
    let final_frames = 777;
    let final_value = 0.25f32;
    assert!(plugin.load(&raw_pcm(final_frames, final_value)));
    std::thread::sleep(std::time::Duration::from_millis(50));
    stop.store(true, Ordering::Relaxed);
    let blocks = audio.join().unwrap();
    plugin.on_main_thread();
    plugin.process(256, &[]);
    plugin.on_main_thread();

    assert!(
        blocks > 100,
        "the audio thread really ran ({blocks} blocks)"
    );
    assert!(
        loads > 10,
        "the main thread really loaded ({loads} loads, last {value})"
    );
    let asset = &plugin.audio().asset;
    assert_eq!(
        asset.frame_count(),
        final_frames as usize,
        "the last load won"
    );
    assert_eq!(&asset.raw_data()[..2], &[final_value, final_value]);

    drop(plugin);
    assert_eq!(
        LIVE_SWAPS.load(Ordering::Relaxed),
        live_before,
        "no SamplerSwap leaked"
    );
}

/// Installing a new sample in `process`, and `reset`, neither allocate
/// nor free on the processing thread.
#[test]
fn a_swap_install_and_a_reset_neither_allocate_nor_free() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::new();
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_into(&mut l, &mut r, &[60]);
    assert!(plugin.load(&raw_pcm(2_000, 0.5)));
    let requests_before = CALLBACK_REQUESTS.load(Ordering::Relaxed);

    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    plugin.process_into(&mut l, &mut r, &[]); // installs the swap
    unsafe { ((*plugin.ptr).reset)(plugin.ptr) };
    plugin.process_into(&mut l, &mut r, &[]);
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
    assert_eq!(alloc_counter::thread_free_count(), frees, "frees");

    assert_eq!(
        plugin.audio().asset.frame_count(),
        2_000,
        "the new sample is installed"
    );
    assert!(
        CALLBACK_REQUESTS.load(Ordering::Relaxed) > requests_before,
        "asked to collect"
    );
    plugin.on_main_thread();
}

/// Phase 3's main proof. 200 blocks with a new, rising note each block
/// (C4..C7, above the root key, so the cubic path keeps needing new
/// band-limited copies), Normalize toggled on and off, a Choke and a
/// polyphony change, while the worker builds in the background:
/// `process` neither allocates nor frees, and the worker's builds
/// really are installed along the way.
#[test]
fn rising_notes_toggles_choke_and_polyphony_neither_allocate_nor_free() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::new();
    // The band-limited copies belong to the Cubic path.
    plugin.set_param(PARAM_INTERP_QUALITY, 1.0);
    assert!(plugin.load(&noise_pcm(48_000 * 4)));
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_into(&mut l, &mut r, &[60]); // installs the sample
    plugin.on_main_thread();
    let installed_before = INSTALLED_BUILDS.load(Ordering::Relaxed);

    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    for block in 0..200u32 {
        match block {
            50 => plugin.set_param(PARAM_NORMALIZE_MODE, 1.0),
            100 => plugin.set_param(PARAM_NORMALIZE_MODE, 0.0),
            150 => plugin.set_param(PARAM_POLYPHONY, 8.0),
            _ => {}
        }
        let key = 60 + (block % 37) as i16;
        if block == 120 {
            let choke = note_event(CLAP_EVENT_NOTE_CHOKE, -1);
            plugin.process_events(
                &mut l,
                &mut r,
                &[note_event(CLAP_EVENT_NOTE_ON, key), choke],
            );
        } else {
            plugin.process_into(&mut l, &mut r, &[key]);
        }
        assert!(l.iter().chain(r.iter()).all(|s| s.is_finite()));
        // Real time between blocks, so the worker's builds arrive.
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let allocs = alloc_counter::thread_alloc_count() - allocs;
    let frees = alloc_counter::thread_free_count() - frees;
    assert_eq!((allocs, frees), (0, 0), "(allocations, frees) in process");
    let installed = INSTALLED_BUILDS.load(Ordering::Relaxed) - installed_before;
    assert!(
        installed >= 3,
        "the worker's builds were installed ({installed})"
    );
    assert_eq!(plugin.audio().voice_pool.active_limit(), 8);
    plugin.on_main_thread();
}

/// The worker's band-limited copies are exactly what the old
/// synchronous path built (`band_limited_copy` over the edit-applied
/// asset), at the cutoff the fastest voice needs, rounded down to the
/// 1/6-octave grid.
#[test]
fn the_worker_builds_the_same_band_limited_copy_the_synchronous_path_did() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::new();
    // The band-limited copies belong to the Cubic path.
    plugin.set_param(PARAM_INTERP_QUALITY, 1.0);
    assert!(plugin.load(&noise_pcm(24_000)));
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_into(&mut l, &mut r, &[]);
    // An octave above the root key: ratio 2.
    let key = DEFAULT_ROOT_KEY as i16 + 12;
    assert!(
        process_until(&plugin, &[key], |a| a
            .derived
            .as_ref()
            .is_some_and(|d| d.band.is_some())),
        "the worker delivered band-limited copies"
    );
    let audio = plugin.audio();
    let derived = audio.derived.as_ref().unwrap();
    let band = derived.band.as_ref().unwrap();
    let exact = anti_alias_cutoff_hz(2.0, 48_000.0);
    assert_eq!(band.cutoff_hz, quantize_cutoff_down(exact));
    assert!(band.cutoff_hz <= exact);
    let rate = derived.asset.sample_rate as f32;
    for (channel, copy) in [(0, &band.left), (1, &band.right)] {
        let reference = band_limited_copy(
            &SampleAssetChannel {
                asset: &derived.asset,
                channel,
            },
            band.cutoff_hz,
            rate,
        );
        let worker = copy.raw_data();
        assert_eq!(worker.len(), reference.len());
        let max_diff = worker
            .iter()
            .zip(&reference)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(max_diff <= 1e-6, "channel {channel}: max diff {max_diff}");
    }
    plugin.on_main_thread();
}

/// `destroy` stops and joins the instance's worker thread.
#[test]
fn destroying_the_plugin_joins_its_worker() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let before = LIVE_WORKERS.load(Ordering::Relaxed);
    let plugin = Plugin::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while LIVE_WORKERS.load(Ordering::Relaxed) == before && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(
        LIVE_WORKERS.load(Ordering::Relaxed),
        before + 1,
        "the worker started"
    );
    drop(plugin);
    assert_eq!(
        LIVE_WORKERS.load(Ordering::Relaxed),
        before,
        "destroy joined it"
    );
}

/// A Sampler holding a second of stereo noise, installed by one
/// `process`.
fn sampler_with_noise() -> clap_test_host::TestPlugin {
    let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(plugin.load(&noise_pcm(48_000)));
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process(None, &mut l, &mut r, &[]);
    // SAFETY: nothing else processes this instance while it's read here.
    let audio = unsafe { super::Plugin::audio_of(plugin.ptr()) };
    assert_eq!(audio.asset.frame_count(), 48_000, "installed");
    plugin
}

/// A note-on at frame 100 is silent before it and sounds from it.
#[test]
fn a_note_starts_on_its_own_frame() {
    use clap_test_host::TimedEvent::On;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler_with_noise();
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_timed(None, &mut l, &mut r, &[On(100, 60, 1.0)]);
    assert!(
        l[..100].iter().chain(&r[..100]).all(|&s| s == 0.0),
        "silent before frame 100"
    );
    assert!(
        l[100..].iter().any(|s| s.abs() > 0.001),
        "sounds from frame 100"
    );
}

/// Stereo PCM of `frames` frames, `value_at(i)` on both channels.
pub(crate) fn shaped_pcm(frames: u32, value_at: impl Fn(u32) -> f32) -> Vec<u8> {
    let mut bytes = CLAP_SAMPLER_SAMPLE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&frames.to_le_bytes());
    for i in 0..frames {
        for _ in 0..2 {
            bytes.extend_from_slice(&value_at(i).to_le_bytes());
        }
    }
    bytes
}

/// A Sampler holding `pcm`, installed, with `params` applied by a
/// silent block.
fn sampler_with_pcm(pcm: &[u8], params: &[(u32, f64)]) -> clap_test_host::TestPlugin {
    let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(plugin.load(pcm));
    plugin.flush_values(params);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process(None, &mut l, &mut r, &[]);
    plugin.process(None, &mut l, &mut r, &[]);
    plugin
}

/// Start Delay holds the whole note back, its attack included: the
/// delayed render is the plain one a delay later, frame for frame.
#[test]
fn start_delay_plays_the_same_note_later() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pcm = shaped_pcm(2000, |i| ((i as f32) * 0.05).sin() * 0.5);
    let render = |delay_ms: f64| {
        let plugin = sampler_with_pcm(&pcm, &[(PARAM_START_DELAY, delay_ms)]);
        let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
        plugin.process(None, &mut l, &mut r, &[60]);
        l
    };
    let plain = render(0.0);
    // 2 ms at the test host's 48 kHz.
    let delayed = render(2.0);
    assert!(delayed[..96].iter().all(|s| *s == 0.0));
    assert_eq!(&delayed[96..], &plain[..512 - 96]);
}

#[test]
fn the_envelope_falls_linearly_by_default() {
    let params = Params::new();
    assert_eq!(params.envelope_params().fall, resampling::Fall::Linear);
    params.set_value(PARAM_ENVELOPE_CURVE, 1.0);
    assert_eq!(params.envelope_params().fall, resampling::Fall::Exponential);
}

/// Silence for the first half of a 2000-frame sample, sound after: a
/// note from Play Start 0.5 sounds in the first block, one from 0 does not.
#[test]
fn a_note_starts_at_play_start() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pcm = shaped_pcm(2000, |i| if i < 1000 { 0.0 } else { 0.5 });
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let plain = sampler_with_pcm(&pcm, &[]);
    plain.process(None, &mut l, &mut r, &[60]);
    assert!(l.iter().all(|s| s.abs() < 1e-6), "silent from the start");
    let moved = sampler_with_pcm(&pcm, &[(PARAM_PLAY_START, 0.5)]);
    moved.process(None, &mut l, &mut r, &[60]);
    assert!(l.iter().any(|s| s.abs() > 0.01), "sounds from Play Start");
}

/// A 2000-frame constant sample with Play End 0.5 sounds for about 1000
/// frames and then goes silent.
#[test]
fn a_one_shot_ends_at_play_end() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pcm = shaped_pcm(2000, |_| 0.5);
    let plugin = sampler_with_pcm(&pcm, &[(PARAM_PLAY_END, 0.5)]);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let mut rendered = Vec::new();
    plugin.process(None, &mut l, &mut r, &[60]);
    rendered.extend_from_slice(&l);
    for _ in 0..7 {
        plugin.process(None, &mut l, &mut r, &[]);
        rendered.extend_from_slice(&l);
    }
    assert!(rendered[200..900].iter().all(|s| s.abs() > 0.01), "sounds");
    assert!(
        rendered[1100..].iter().all(|s| s.abs() < 1e-6),
        "silent after Play End"
    );
}

#[test]
fn the_loop_is_clamped_into_the_play_region() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler_with_pcm(
        &raw_pcm(1000, 0.1),
        &[
            (PARAM_PLAY_START, 0.2),
            (PARAM_PLAY_END, 0.6),
            (PARAM_LOOP_MODE, 1.0),
            (PARAM_LOOP_START, 0.0),
            (PARAM_LOOP_END, 1.0),
        ],
    );
    // SAFETY: nothing else processes this instance while it's read here.
    let (audio, params) = unsafe {
        (
            super::Plugin::audio_of(plugin.ptr()),
            &super::Plugin::shared_of(plugin.ptr()).params,
        )
    };
    let ls = audio.loop_settings(params);
    assert_eq!((ls.start, ls.end, ls.play_end), (200, 600, 600));
}

#[test]
fn a_v1_blob_is_refused_and_leaves_the_instance_untouched() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
    plugin.flush_values(&[(PARAM_ATTACK, 0.5)]);
    let params = Params::new();
    let mut bytes = STATE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&1u32.to_le_bytes());
    for id in 0..PARAM_COUNT - 1 {
        let v = if id == PARAM_ATTACK {
            9.0
        } else {
            params.value(id).unwrap()
        };
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.extend_from_slice(&0u32.to_le_bytes());
    assert!(!plugin.load(&bytes));
    assert_eq!(plugin.get_value(PARAM_ATTACK), Some(0.5));
}

#[test]
fn a_v2_blob_is_refused() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
    plugin.flush_values(&[(PARAM_ATTACK, 0.5)]);
    let params = Params::new();
    let mut bytes = STATE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&2u32.to_le_bytes());
    for id in 0..PARAM_STRETCH {
        let v = if id == PARAM_ATTACK {
            9.0
        } else {
            params.value(id).unwrap()
        };
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.extend_from_slice(&0u32.to_le_bytes());
    assert!(!plugin.load(&bytes));
    assert_eq!(plugin.get_value(PARAM_ATTACK), Some(0.5));
}

#[test]
fn a_v3_blob_is_refused() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
    plugin.flush_values(&[(PARAM_ATTACK, 0.5)]);
    let params = Params::new();
    let mut bytes = STATE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&3u32.to_le_bytes());
    for id in 0..PARAM_KEYS_KEEP_TEMPO {
        let v = if id == PARAM_ATTACK {
            9.0
        } else {
            params.value(id).unwrap()
        };
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.extend_from_slice(&0u32.to_le_bytes());
    assert!(!plugin.load(&bytes));
    assert_eq!(plugin.get_value(PARAM_ATTACK), Some(0.5));
}

#[test]
fn state_round_trips_every_param_and_the_path() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_tmp::TestDir::new("slimphonic_sampler_rt");
    let wav = dir.join("a.wav");
    write_wav(&wav, 480, 1000);
    let path = wav.to_str().unwrap();
    let first = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
    let values: Vec<(u32, f64)> = PARAM_SPECS
        .iter()
        .enumerate()
        .map(|(id, spec)| {
            let (min, max) = (spec.min, spec.max);
            let mut v = min + (max - min) * 0.37;
            if spec.flags & CLAP_PARAM_IS_STEPPED != 0 {
                v = v.round();
            }
            (id as u32, v)
        })
        .collect();
    assert_eq!(values.len(), 36, "every param is round-tripped");
    first.flush_values(&values);
    let blob = state_with_path_and_values(path, &first);
    let second = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(second.load(&blob));
    for &(id, _) in &values {
        assert_eq!(second.get_value(id), first.get_value(id), "param {id}");
    }
    assert_eq!(second.save(), Some(blob), "the path and the table survive");
}

/// `plugin`'s own params, with `path` as the sample and a default table.
fn state_with_path_and_values(path: &str, plugin: &clap_test_host::TestPlugin) -> Vec<u8> {
    let values: Vec<f64> = (0..PARAM_COUNT)
        .map(|id| plugin.get_value(id).unwrap())
        .collect();
    state_blob(
        &values,
        path,
        &sample_asset::SliceTable::default().to_bytes(),
    )
}

/// A release mid-block renders exactly as if the block had been split
/// at its frame: the same audio, bit for bit.
#[test]
fn a_mid_block_release_matches_a_block_split_at_its_frame() {
    use clap_test_host::TimedEvent::{Off, On};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (whole, split) =
        clap_test_host::whole_and_split(sampler_with_noise, &[On(0, 57, 0.8)], &[Off(70, 57)]);
    assert_eq!(whole, split);
}

/// The same with a param change: it lands on its own frame too.
#[test]
fn mid_block_events_match_a_block_split_at_their_frames() {
    use clap_test_host::TimedEvent::{Off, On, Param};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (whole, split) = clap_test_host::whole_and_split(
        sampler_with_noise,
        &[On(0, 57, 0.8)],
        &[Off(70, 57), Param(190, PARAM_OUTPUT_GAIN, -6.0)],
    );
    assert_eq!(whole, split);
}

/// A level change at frame 100 leaves the 100 frames before it as they were and turns the rest
/// down from its frame, not from the block's start.
#[test]
fn a_parameter_change_mid_block_lands_at_its_frame() {
    use clap_test_host::TimedEvent::{On, Param};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let play = |events: &[clap_test_host::TimedEvent]| {
        let plugin = sampler_with_noise();
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_timed(None, &mut l, &mut r, events);
        (l, r)
    };
    let plain = play(&[On(0, 57, 0.8)]);
    let turned = play(&[On(0, 57, 0.8), Param(100, PARAM_OUTPUT_GAIN, -12.0)]);
    assert_eq!(plain.0[..100], turned.0[..100]);
    assert!(plain.0[..100].iter().any(|s| s.abs() > 0.001));
    let gain = 10f32.powf(-12.0 / 20.0);
    assert!(
        (100..256).all(|i| (turned.0[i] - plain.0[i] * gain).abs() < 1e-4),
        "12 dB down from frame 100"
    );
}
