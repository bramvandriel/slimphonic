//! The backend on a fake driver behind a real vtable: no driver is loaded, nothing sounds.

use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void};
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::api::*;
use super::driver_thread::{Barred, HiddenWindow, Limits};
use super::stream::{convert, DriverStream};
use crate::audio_backend::fake::{CountingEvents, Recorder, RecordingProcess};
use crate::audio_backend::{AudioStream, DuplexBlock, Process, StreamCallbacks, StreamRequest};
use crate::lock::LockIgnorePoison;

const FRAMES: usize = 64;

/// Two outputs of `FRAMES` samples, at most four bytes each.
type Memory = [[[u8; 4 * FRAMES]; 2]; 2];

/// The object behind the interface pointer; the driver thread's reference is one `Arc` count.
#[repr(C)]
struct Fake {
    vtable: *const Vtable,
    sample_type: Long,
    /// Both half-buffers at one address, as FL Studio's driver has them.
    one_address: bool,
    rate: Mutex<f64>,
    memory: UnsafeCell<Memory>,
    callbacks: AtomicPtr<Callbacks>,
    ready_calls: AtomicU32,
    /// `stop` waits for it: a test that holds it has a hung driver.
    stopping: Mutex<()>,
}

// SAFETY: `memory` is written by the callback a test runs on its own thread; `vtable` is a static.
unsafe impl Send for Fake {}
unsafe impl Sync for Fake {}

static VTABLE: Vtable = Vtable {
    query_interface: 0,
    add_ref: 0,
    release,
    init,
    get_driver_name: 0,
    get_driver_version: 0,
    get_error_message,
    start: ok,
    stop,
    get_channels,
    get_latencies,
    get_buffer_size,
    can_sample_rate,
    get_sample_rate,
    set_sample_rate,
    get_clock_sources: 0,
    set_clock_source: 0,
    get_sample_position: 0,
    get_channel_info,
    create_buffers,
    dispose_buffers: ok,
    control_panel: 0,
    future: 0,
    output_ready,
};

unsafe fn fake<'a>(this: This) -> &'a Fake {
    unsafe { &*this.cast::<Fake>() }
}

unsafe extern "system" fn release(this: This) -> u32 {
    drop(unsafe { Arc::from_raw(this.cast::<Fake>()) });
    0
}
unsafe extern "system" fn init(_: This, _: *mut c_void) -> Long {
    1
}
unsafe extern "system" fn get_error_message(_: This, _: *mut c_char) {}
unsafe extern "system" fn ok(_: This) -> AsioError {
    OK
}
unsafe extern "system" fn stop(this: This) -> AsioError {
    drop(unsafe { fake(this) }.stopping.lock_ignore_poison());
    OK
}
unsafe extern "system" fn get_channels(_: This, ins: *mut Long, outs: *mut Long) -> AsioError {
    unsafe { (*ins, *outs) = (2, 4) };
    OK
}
unsafe extern "system" fn get_latencies(_: This, ins: *mut Long, outs: *mut Long) -> AsioError {
    unsafe { (*ins, *outs) = (0, 480) };
    OK
}
unsafe extern "system" fn get_buffer_size(
    _: This,
    min: *mut Long,
    max: *mut Long,
    preferred: *mut Long,
    step: *mut Long,
) -> AsioError {
    unsafe { (*min, *max, *preferred, *step) = (16, FRAMES as Long, FRAMES as Long, -1) };
    OK
}
unsafe extern "system" fn can_sample_rate(_: This, rate: f64) -> AsioError {
    if rate == 44_100.0 || rate == 48_000.0 {
        OK
    } else {
        -995
    }
}
unsafe extern "system" fn get_sample_rate(this: This, rate: *mut f64) -> AsioError {
    unsafe { *rate = *fake(this).rate.lock_ignore_poison() };
    OK
}
unsafe extern "system" fn set_sample_rate(this: This, rate: f64) -> AsioError {
    *unsafe { fake(this) }.rate.lock_ignore_poison() = rate;
    OK
}
unsafe extern "system" fn get_channel_info(this: This, info: *mut ChannelInfo) -> AsioError {
    unsafe { (*info).sample_type = fake(this).sample_type };
    OK
}
unsafe extern "system" fn create_buffers(
    this: This,
    infos: *mut BufferInfo,
    count: Long,
    _frames: Long,
    callbacks: *const Callbacks,
) -> AsioError {
    let fake = unsafe { fake(this) };
    let memory = fake.memory.get().cast::<[[u8; 4 * FRAMES]; 2]>();
    for channel in 0..count as usize {
        let first = unsafe { memory.add(channel) }.cast::<[u8; 4 * FRAMES]>();
        let second = unsafe { first.add(usize::from(!fake.one_address)) };
        unsafe { (*infos.add(channel)).halves = [first.cast(), second.cast()] };
    }
    fake.callbacks.store(callbacks.cast_mut(), SeqCst);
    OK
}
unsafe extern "system" fn output_ready(this: This) -> AsioError {
    unsafe { fake(this) }.ready_calls.fetch_add(1, SeqCst);
    OK
}

impl Fake {
    fn new(sample_type: Long, rate: f64, one_address: bool) -> Arc<Self> {
        Arc::new(Self {
            vtable: &VTABLE,
            sample_type,
            one_address,
            rate: Mutex::new(rate),
            memory: UnsafeCell::new([[[0; 4 * FRAMES]; 2]; 2]),
            callbacks: AtomicPtr::new(null_mut()),
            ready_calls: AtomicU32::new(0),
            stopping: Mutex::new(()),
        })
    }

    fn healthy() -> Arc<Self> {
        Self::new(19, 48_000.0, false)
    }

    fn callbacks(&self) -> &Callbacks {
        unsafe { &*self.callbacks.load(SeqCst) }
    }

    /// The driver asks for one block, the plain way.
    fn switch(&self, half: usize) {
        let call = self.callbacks().buffer_switch;
        unsafe { call(half as Long, 0) };
    }

    /// The same with time info, at sample `position`.
    fn switch_at(&self, half: usize, position: u32) {
        let call = self.callbacks().buffer_switch_time_info;
        let mut time: Time = unsafe { std::mem::zeroed() };
        time.time_info.flags = SAMPLE_POSITION_VALID;
        time.time_info.sample_position = HiLo {
            hi: 0,
            lo: position,
        };
        unsafe { call(&mut time, half as Long, 0) };
    }

    fn message(&self, selector: Long) -> Long {
        let call = self.callbacks().asio_message;
        unsafe { call(selector, 0, null_mut(), null_mut()) }
    }

    fn fill(&self, byte: u8) {
        unsafe { *self.memory.get() = [[[byte; 4 * FRAMES]; 2]; 2] };
    }

    /// Whether every byte of the half is `sample`'s, on both outputs.
    fn holds(&self, half: usize, sample: f32) -> bool {
        let memory = unsafe { &*self.memory.get() };
        memory.iter().all(|output| {
            let samples = output[half].as_chunks::<4>().0;
            samples.iter().all(|s| *s == sample.to_le_bytes())
        })
    }
}

/// A process that runs a closure on every block.
struct Each<F>(F);

impl<F: FnMut(&mut DuplexBlock<'_>) + Send + 'static> Process for Each<F> {
    fn process(&mut self, block: &mut DuplexBlock<'_>) {
        (self.0)(block);
    }
}

struct Rig {
    stream: DriverStream,
    events: Arc<CountingEvents>,
    barred: Barred,
    /// Dropped last. The callback slots are the process's: one open stream at a time.
    _alone: MutexGuard<'static, ()>,
}

fn open(fake: &Arc<Fake>, rate: u32, process: Box<dyn Process>) -> Result<Rig, String> {
    static ALONE: Mutex<()> = Mutex::new(());
    let alone = ALONE.lock_ignore_poison();
    let events = Arc::new(CountingEvents::default());
    let barred = Barred::default();
    let stream = open_stream(fake, rate, process, events.clone(), barred.clone())?;
    Ok(Rig {
        stream,
        events,
        barred,
        _alone: alone,
    })
}

fn open_stream(
    fake: &Arc<Fake>,
    rate: u32,
    process: Box<dyn Process>,
    events: Arc<CountingEvents>,
    barred: Barred,
) -> Result<DriverStream, String> {
    let object = fake.clone();
    DriverStream::open(
        "Fake",
        move || {
            Ok(Instance {
                ptr: Arc::into_raw(object).cast_mut().cast(),
                window: HiddenWindow(null_mut()),
            })
        },
        Limits {
            init: Duration::from_secs(5),
            command: Duration::from_millis(200),
        },
        barred,
        StreamRequest {
            sample_rate: rate,
            buffer_frames: None,
        },
        StreamCallbacks {
            make_process: Box::new(move |_| process),
            events,
            clock: Default::default(),
        },
    )
}

fn recording() -> (Box<dyn Process>, Arc<Recorder>) {
    let recorder = Arc::new(Recorder::default());
    (Box::new(RecordingProcess(recorder.clone())), recorder)
}

#[test]
fn the_layouts_are_the_headers() {
    let sizes = [
        (size_of::<BufferInfo>(), 24),
        (offset_of!(BufferInfo, halves), 8),
        (size_of::<ChannelInfo>(), 52),
        (offset_of!(ChannelInfo, name), 20),
        (size_of::<Callbacks>(), 32),
        (size_of::<TimeInfo>(), 48),
        (offset_of!(TimeInfo, sample_position), 16),
        (offset_of!(TimeInfo, flags), 32),
        (offset_of!(Time, time_info), 16),
        (offset_of!(Vtable, init), 3 * 8),
        (offset_of!(Vtable, create_buffers), 19 * 8),
        (offset_of!(Vtable, output_ready), 23 * 8),
    ];
    for (row, (found, expected)) in sizes.into_iter().enumerate() {
        assert_eq!(found, expected, "row {row}");
    }
}

#[test]
fn samples_are_converted_little_endian_and_clipped_at_full_scale() {
    let samples = [0.0, 1.0, -1.0, 2.0, -2.0, 0.5];
    let max24 = [0xff, 0xff, 0x7f];
    let min24 = [0x01, 0x00, 0x80];
    let floats = [0.0f32, 1.0, -1.0, 1.0, -1.0, 0.5];
    let table = [
        (
            SampleType::Int16,
            [0i16, 32_767, -32_767, 32_767, -32_767, 16_384]
                .map(i16::to_le_bytes)
                .concat(),
        ),
        (
            SampleType::Int24,
            [[0; 3], max24, min24, max24, min24, [0x00, 0x00, 0x40]].concat(),
        ),
        (
            SampleType::Int32,
            [0, i32::MAX, -i32::MAX, i32::MAX, -i32::MAX, 1 << 30]
                .map(i32::to_le_bytes)
                .concat(),
        ),
        (SampleType::Float32, floats.map(f32::to_le_bytes).concat()),
    ];
    for (to, expected) in table {
        let mut out = vec![9; samples.len() * to.bytes()];
        convert(samples.iter(), to, &mut out);
        assert_eq!(out, expected, "{to:?}");
    }
}

#[test]
fn a_buffer_size_is_taken_only_when_the_driver_allows_it() {
    let sizes = |step| BufferSizes {
        min: 64,
        max: 1_000,
        preferred: 200,
        step,
    };
    for (step, allowed, refused) in [
        (8, vec![64, 72, 200], vec![63, 68, 1_008]),
        (-1, vec![64, 512], vec![32, 200, 1_024]),
        (0, vec![64, 200, 1_000], vec![128, 0]),
    ] {
        for (frames, expected) in [(allowed, true), (refused, false)] {
            for n in frames {
                assert_eq!(sizes(step).allows(n), expected, "step {step}, {n} frames");
            }
        }
    }
}

#[test]
fn every_block_reaches_the_half_the_driver_names_without_allocating() {
    for one_address in [false, true] {
        let fake = Fake::new(19, 48_000.0, one_address);
        let (process, recorder) = recording();
        let mut rig = open(&fake, 48_000, process).unwrap();
        fake.fill(9);
        rig.stream.start().unwrap();
        let second = usize::from(!one_address);
        assert!(fake.holds(0, 0.0) && fake.holds(second, 0.0), "silent");
        assert_eq!(rig.stream.observed_block_frames(), None);
        // The first callback raises its thread, the one place that may allocate.
        fake.switch(0);
        assert!(fake.holds(0, 0.25));
        assert!(one_address || fake.holds(1, 0.0), "the other half waits");
        let before = alloc_counter::thread_alloc_count();
        fake.switch(1);
        fake.switch_at(0, 0);
        assert_eq!(alloc_counter::thread_alloc_count(), before);
        assert!(fake.holds(second, 0.25));
        assert_eq!(recorder.blocks.load(SeqCst), 3);
        // One call asked whether the driver wants it, then one a block.
        assert_eq!(fake.ready_calls.load(SeqCst), 4);
        assert_eq!(rig.stream.observed_block_frames(), Some(FRAMES as u32));
    }
}

#[test]
fn a_panic_in_the_engines_block_gives_silence_and_asks_for_a_rebuild() {
    let fake = Fake::healthy();
    let process = Each(|block: &mut DuplexBlock<'_>| {
        block.output.fill(0.5);
        panic!("a test panic");
    });
    let mut rig = open(&fake, 48_000, Box::new(process)).unwrap();
    rig.stream.start().unwrap();
    fake.fill(9);
    fake.switch(0);
    assert!(fake.holds(0, 0.0));
    assert_eq!(rig.events.rebuilds.load(SeqCst), 1);
}

#[test]
fn a_late_an_overlapping_and_a_stateless_call_are_harmless() {
    let fake = Fake::healthy();
    let (inner, blocks) = (Arc::downgrade(&fake), Arc::new(AtomicU32::new(0)));
    let counted = blocks.clone();
    let process = Each(move |_: &mut DuplexBlock<'_>| {
        counted.fetch_add(1, SeqCst);
        // The driver calls again before its last call has returned.
        inner.upgrade().unwrap().switch(1);
    });
    let mut rig = open(&fake, 48_000, Box::new(process)).unwrap();
    assert_eq!(fake.message(2), 2, "asked before any start");
    rig.stream.start().unwrap();
    fake.switch(0);
    assert_eq!(blocks.load(SeqCst), 1);
    assert_eq!(rig.stream.state().overlaps.load(SeqCst), 1);
    rig.stream.stop().unwrap();
    fake.switch(0);
    assert_eq!(blocks.load(SeqCst), 1, "stopped");
    assert_eq!(fake.message(3), 1);
    assert_eq!(rig.events.rebuilds.load(SeqCst), 0);
    rig.stream.start().unwrap();
    fake.switch(0);
    assert_eq!(blocks.load(SeqCst), 2, "started again");
    // Closing the stream releases the driver: only this test still holds it.
    drop(rig);
    assert_eq!(Arc::strong_count(&fake), 1);
}

#[test]
fn a_driver_that_hangs_in_stop_is_given_up_within_the_limit() {
    let fake = Fake::healthy();
    let (process, recorder) = recording();
    let mut rig = open(&fake, 48_000, process).unwrap();
    rig.stream.start().unwrap();
    let hang = fake.stopping.lock_ignore_poison();
    let begun = Instant::now();
    assert_eq!(rig.stream.stop().unwrap_err(), "Fake stopped responding.");
    assert!(rig.barred.contains("Fake"));
    fake.switch(0);
    assert_eq!(recorder.blocks.load(SeqCst), 0, "it no longer plays");
    let (events, barred) = (rig.events.clone(), rig.barred.clone());
    drop(rig);
    assert!(begun.elapsed() < Duration::from_secs(2), "one limit only");
    // The state is leaked, not freed: the hung driver may still use it.
    assert_eq!(Arc::strong_count(&recorder), 2);
    let again = open_stream(&fake, 48_000, recording().0, events, barred);
    assert!(again.is_err(), "not tried again in this run");
    drop(hang);
}

#[test]
fn the_rate_is_the_request_the_drivers_own_or_48000() {
    for (reported, asked, granted) in [
        (0.0, 0, 48_000),
        (0.0, 44_100, 44_100),
        (0.0, 96_000, 48_000),
        (44_100.0, 0, 44_100),
        (44_100.0, 48_000, 48_000),
        (44_100.0, 96_000, 44_100),
    ] {
        let fake = Fake::new(18, reported, false);
        let rig = open(&fake, asked, recording().0).unwrap();
        let format = rig.stream.format();
        assert_eq!(format.sample_rate, granted, "{reported}, asked {asked}");
        assert_eq!(*fake.rate.lock_ignore_poison(), f64::from(granted));
        assert_eq!(format.rates, [44_100, 48_000]);
    }
}

#[test]
fn an_unsupported_sample_type_fails_the_open_naming_its_number() {
    let fake = Fake::new(25, 48_000.0, false);
    let error = open(&fake, 48_000, recording().0).err().unwrap();
    let expected = "Fake uses a sample format Slimphonic cannot play (type 25).";
    assert_eq!(error, expected);
    assert_eq!(Arc::strong_count(&fake), 1, "released");
}

#[test]
fn a_drivers_messages_ask_for_a_rebuild_or_count_a_gap() {
    let fake = Fake::healthy();
    let mut rig = open(&fake, 48_000, recording().0).unwrap();
    rig.stream.start().unwrap();
    let rate_changed = |rate| {
        let call = fake.callbacks().sample_rate_did_change;
        unsafe { call(rate) };
    };
    let frames = FRAMES as u32;
    let steps: [(&str, &dyn Fn(), u64, u64); 9] = [
        ("reset", &|| assert_eq!(fake.message(3), 1), 1, 0),
        ("buffer size", &|| assert_eq!(fake.message(4), 1), 1, 0),
        ("another rate", &|| rate_changed(44_100.0), 1, 0),
        ("the running rate", &|| rate_changed(48_000.0), 0, 0),
        ("a lost clock", &|| rate_changed(0.0), 0, 0),
        ("resync", &|| assert_eq!(fake.message(5), 1), 0, 1),
        ("overload", &|| assert_eq!(fake.message(15), 1), 0, 1),
        ("the next block", &|| fake.switch_at(0, 0), 0, 0),
        ("a jump", &|| fake.switch_at(1, 9 * frames), 0, 1),
    ];
    let counts = || {
        let e = &rig.events;
        (e.rebuilds.load(SeqCst), e.xruns.load(SeqCst))
    };
    for (what, act, rebuilds, xruns) in steps {
        let before = counts();
        act();
        let after = counts();
        assert_eq!(
            (after.0 - before.0, after.1 - before.1),
            (rebuilds, xruns),
            "{what}"
        );
    }
}
