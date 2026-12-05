//! The eight functions JACK calls, as one-line `extern "C"` trampolines over safe Rust
//! functions on slices and atomics. Every trampoline runs under `api::guard`: a panic must not
//! unwind into C. A panic anywhere asks for a rebuild through `StreamEvents::shutdown`, which
//! never allocates.

use std::ffi::{c_int, c_void};
use std::io::Write;
use std::sync::atomic::Ordering;

use super::api::{self, jack_latency_range_t, LATENCY_CAPTURE, LATENCY_PLAYBACK};
use super::client::Client;
use super::stream::{AudioSide, ProcessState, Shared, OUT_CHANNELS};
use crate::audio_backend::{frames_to_ns, run_block_caught, BlockTiming, ExtraOutputs};
use crate::effects::MAX_BLOCK_FRAMES;
use crate::platform::rt::current_thread_id;
use crate::rt_priority::enable_flush_denormals;

const PANICKED: &str = "jack callback panicked";

/// Sets all eight callbacks; before `activate`.
pub fn install(client: &Client, state: *mut ProcessState) -> Result<(), String> {
    let f = &client.api().fns;
    let (h, arg) = (client.handle(), state.cast::<c_void>());
    let check = |what: &str, code: c_int| match code {
        0 => Ok(()),
        _ => Err(format!("JACK: could not set the {what} callback ({code})")),
    };
    // SAFETY: each trampoline has the C signature its setter documents; `arg` outlives the
    // client (`JackStream::drop` closes the client first).
    unsafe {
        check("process", (f.set_process_callback)(h, process_cb, arg))?;
        check(
            "buffer size",
            (f.set_buffer_size_callback)(h, buffer_size_cb, arg),
        )?;
        check(
            "sample rate",
            (f.set_sample_rate_callback)(h, sample_rate_cb, arg),
        )?;
        check("xrun", (f.set_xrun_callback)(h, xrun_cb, arg))?;
        (f.on_shutdown)(h, shutdown_cb, arg);
        check("latency", (f.set_latency_callback)(h, latency_cb, arg))?;
        check(
            "port registration",
            (f.set_port_registration_callback)(h, port_registration_cb, arg),
        )?;
        check(
            "freewheel",
            (f.set_freewheel_callback)(h, freewheel_cb, arg),
        )?;
    }
    Ok(())
}

/// Runs `body` on the state behind `arg` under the panic guard; a panic is reported to the
/// engine and answered with 0.
fn with_state(arg: *mut c_void, body: impl FnOnce(&ProcessState) -> c_int) -> c_int {
    if arg.is_null() {
        return 0;
    }
    // SAFETY: `arg` is the pointer `install` was given, alive until the client closed.
    let state = unsafe { &*arg.cast::<ProcessState>() };
    match api::guard(None, || Some(body(state))) {
        Some(code) => code,
        None => {
            state.shared.events.shutdown(PANICKED);
            0
        }
    }
}

extern "C" fn process_cb(nframes: u32, arg: *mut c_void) -> c_int {
    with_state(arg, |s| process_cycle(s, nframes))
}

extern "C" fn buffer_size_cb(nframes: u32, arg: *mut c_void) -> c_int {
    with_state(arg, |s| {
        on_buffer_size(&s.shared, nframes);
        0
    })
}

/// The quantum the server announced (the first value after `activate`; before it, 0).
pub fn on_buffer_size(shared: &Shared, nframes: u32) {
    shared.observed_frames.store(nframes, Ordering::Relaxed);
}

extern "C" fn sample_rate_cb(rate: u32, arg: *mut c_void) -> c_int {
    with_state(arg, |s| {
        on_sample_rate(&s.shared, rate);
        0
    })
}

/// A rate other than the stream's, announced for the first time, asks for one rebuild (a
/// forced change arrives as several callbacks, J0 finding 4). The reason is written into a
/// stack buffer: no allocation.
pub fn on_sample_rate(shared: &Shared, rate: u32) {
    let previous = shared.announced_rate.swap(rate, Ordering::Relaxed);
    if rate == shared.sample_rate || rate == previous {
        return;
    }
    const PREFIX: &[u8] = b"JACK changed the sample rate to ";
    let mut text = [0u8; PREFIX.len() + 10];
    text[..PREFIX.len()].copy_from_slice(PREFIX);
    let mut digits = [0u8; 10];
    let (mut n, mut rest) = (digits.len(), rate);
    loop {
        n -= 1;
        digits[n] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    let len = PREFIX.len() + digits.len() - n;
    text[PREFIX.len()..len].copy_from_slice(&digits[n..]);
    // Ascii by construction.
    shared
        .events
        .reset_requested(std::str::from_utf8(&text[..len]).unwrap_or(PREFIX_FALLBACK));
}

const PREFIX_FALLBACK: &str = "JACK changed the sample rate";

extern "C" fn xrun_cb(arg: *mut c_void) -> c_int {
    with_state(arg, |s| {
        s.shared.events.xrun();
        0
    })
}

extern "C" fn shutdown_cb(arg: *mut c_void) {
    with_state(arg, |s| {
        on_shutdown(&s.shared, SERVER_GONE);
        0
    });
}

const SERVER_GONE: &str = "the JACK server shut down";

/// The server is gone: no callback runs again. Rebuild with `reason`.
pub fn on_shutdown(shared: &Shared, reason: &str) {
    shared.dead.store(true, Ordering::Release);
    shared.events.shutdown(reason);
}

extern "C" fn latency_cb(mode: c_int, arg: *mut c_void) {
    with_state(arg, |s| {
        if mode == LATENCY_PLAYBACK {
            let mut range = jack_latency_range_t::default();
            // SAFETY: our own port, a valid out-pointer.
            unsafe { (s.api.fns.port_get_latency_range)(s.ports[0], LATENCY_PLAYBACK, &mut range) };
            s.shared
                .output_latency_frames
                .store(range.max, Ordering::Relaxed);
            s.shared.events.latency_changed();
        } else if mode == LATENCY_CAPTURE {
            s.inputs.refresh_latencies(s.api);
        }
        0
    });
}

extern "C" fn port_registration_cb(_port: u32, _registered: c_int, arg: *mut c_void) {
    with_state(arg, |s| {
        s.inputs.note_ports_changed();
        0
    });
}

extern "C" fn freewheel_cb(starting: c_int, arg: *mut c_void) {
    with_state(arg, |s| {
        on_freewheel(&s.shared, starting != 0);
        0
    });
}

/// The server entered or left freewheel mode; the engine pauses its timing fit meanwhile.
pub fn on_freewheel(shared: &Shared, on: bool) {
    shared.freewheeling.store(on, Ordering::Relaxed);
    shared.events.freewheel(on);
}

/// One cycle on the process thread: the port buffers, the deadline, then `render_cycle`.
fn process_cycle(state: &ProcessState, nframes: u32) -> c_int {
    let callback_ns = crate::live_events::now_ns();
    // SAFETY: this is the process callback.
    let audio = unsafe { state.audio() };
    if !audio.tid_sent {
        let _ = audio.tid_tx.try_send(current_thread_id());
        audio.tid_sent = true;
        enable_flush_denormals();
    }
    let fns = &state.api.fns;
    // SAFETY: valid for this cycle only, so asked for again every cycle.
    let (left, right) = unsafe {
        (
            (fns.port_get_buffer)(state.ports[0], nframes).cast::<f32>(),
            (fns.port_get_buffer)(state.ports[1], nframes).cast::<f32>(),
        )
    };
    if left.is_null() || right.is_null() {
        return 0;
    }
    let deadline_ns = fns.get_cycle_times.and_then(|get| {
        let (mut frames, mut current, mut next, mut period) = (0u32, 0u64, 0u64, 0f32);
        // SAFETY: valid out-pointers; called from the process thread.
        let status = unsafe {
            get(
                state.client,
                &mut frames,
                &mut current,
                &mut next,
                &mut period,
            )
        };
        deadline_from_cycle_times(status, next)
    });
    // SAFETY: JACK guarantees `nframes` samples in each port buffer for this cycle, and the
    // two ports have separate buffers.
    let (left, right) = unsafe {
        (
            std::slice::from_raw_parts_mut(left, nframes as usize),
            std::slice::from_raw_parts_mut(right, nframes as usize),
        )
    };
    // The inputs first, from this cycle's buffers, so a monitor adds no latency and every
    // device's frame 0 is the engine's.
    let capture_start_ns = crate::live_events::now_ns();
    state.inputs.feed(
        nframes as usize,
        state.shared.clock.frames(),
        // SAFETY: valid for this cycle only, asked for again every cycle.
        &|port| {
            unsafe { (fns.port_get_buffer)(port, nframes) }
                .cast::<f32>()
                .cast_const()
        },
        &|| state.shared.events.input_feed_missed(),
    );
    let capture_ns = crate::live_events::now_ns().saturating_sub(capture_start_ns);
    state.outputs.begin_cycle();
    let extra = state.outputs.extra_outputs(nframes as usize, &|port| {
        // SAFETY: valid for this cycle only, asked for again every cycle.
        unsafe { (fns.port_get_buffer)(port, nframes) }.cast::<f32>()
    });
    render_cycle(
        audio,
        &state.shared,
        left,
        right,
        extra,
        CycleTiming::new(callback_ns, deadline_ns, capture_ns),
    );
    state.outputs.end_cycle();
    0
}

/// The next process cycle's start, from `jack_get_cycle_times`' status and `next_usecs`
/// (`CLOCK_MONOTONIC` microseconds), in the nanoseconds of `platform::clock::now_ns`.
pub fn deadline_from_cycle_times(status: c_int, next_usecs: u64) -> Option<u64> {
    (status == 0 && next_usecs != 0).then(|| next_usecs.saturating_mul(1000))
}

/// The output latency the block is told, from the latency callback's frames.
pub fn output_latency_ns(frames: u32, sample_rate: u32) -> u64 {
    frames_to_ns(u64::from(frames), sample_rate).max(0) as u64
}

/// What the cycle itself knows about its timing; the rest of a block's timing is `Shared`'s.
#[derive(Clone, Copy)]
pub struct CycleTiming {
    callback_ns: u64,
    deadline_ns: Option<u64>,
    capture_ns: u64,
}

impl CycleTiming {
    pub fn new(callback_ns: u64, deadline_ns: Option<u64>, capture_ns: u64) -> Self {
        Self {
            callback_ns,
            deadline_ns,
            capture_ns,
        }
    }
}

/// Renders one block into the two port buffers (`left.len()` frames), `extra` being the
/// zeroed extra output buffers. A quantum past `MAX_BLOCK_FRAMES` is refused with silence, the
/// first time (once per stream) with a stream error that names it, and the frame clock still
/// advances so the watchdog sees a live callback instead of rebuilding into the same quantum; an
/// oversized cycle during a running take leaves that take one cycle long. A panic in the
/// engine's block becomes silence and a rebuild request. No allocation.
pub fn render_cycle(
    audio: &mut AudioSide,
    shared: &Shared,
    left: &mut [f32],
    right: &mut [f32],
    extra: ExtraOutputs<'_>,
    timing: CycleTiming,
) {
    let frames = left.len().min(right.len());
    if frames > MAX_BLOCK_FRAMES {
        left.fill(0.0);
        right.fill(0.0);
        if shared.refused_blocks.fetch_add(1, Ordering::Relaxed) == 0 {
            // A stack buffer: this is the audio thread.
            let mut text = [0u8; 120];
            let mut cursor = std::io::Cursor::new(&mut text[..]);
            let _ = write!(
                cursor,
                "JACK's buffer of {frames} frames is larger than Slimphonic supports \
                 ({MAX_BLOCK_FRAMES})."
            );
            let len = cursor.position() as usize;
            shared
                .events
                .stream_error(std::str::from_utf8(&text[..len]).unwrap_or_default());
        }
        shared.clock.advance(frames);
        return;
    }
    let CycleTiming {
        callback_ns,
        deadline_ns,
        capture_ns,
    } = timing;
    let timing = BlockTiming {
        callback_ns,
        output_latency_ns: output_latency_ns(
            shared.output_latency_frames.load(Ordering::Relaxed),
            shared.sample_rate,
        ),
        device_buffer_frames: shared.observed_frames.load(Ordering::Relaxed),
        deadline_ns,
        capture_ns,
    };
    let AudioSide {
        process,
        interleaved,
        ..
    } = audio;
    let block = &mut interleaved[..frames * OUT_CHANNELS];
    let rendered = run_block_caught(
        &mut **process,
        &shared.clock,
        block,
        OUT_CHANNELS,
        shared.sample_rate,
        timing,
        extra,
    );
    if !rendered {
        left.fill(0.0);
        right.fill(0.0);
        shared.events.shutdown(PANICKED);
        return;
    }
    deinterleave(block, left, right);
}

/// Splits interleaved stereo into the two port buffers.
pub fn deinterleave(interleaved: &[f32], left: &mut [f32], right: &mut [f32]) {
    let (pairs, _) = interleaved.as_chunks::<OUT_CHANNELS>();
    for ((pair, l), r) in pairs.iter().zip(left.iter_mut()).zip(right.iter_mut()) {
        *l = pair[0];
        *r = pair[1];
    }
}
