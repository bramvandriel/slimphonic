//! The backend on a fake driver behind a real vtable: no driver is loaded, nothing sounds.

use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void};
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, AtomicPtr, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Barrier, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::api::*;
use super::driver_thread::{Barred, HiddenWindow, Limits};
use super::stream::{convert, DriverStream, Trial};
use super::{DriverBackend, InstalledDriver};
use crate::audio_backend::fake::{CountingEvents, Recorder, RecordingProcess};
use crate::audio_backend::{
    AudioBackend, AudioStream, DuplexBlock, Process, StreamCallbacks, StreamRequest,
};
use crate::lock::LockIgnorePoison;

const FRAMES: usize = 64;

/// Two outputs of `FRAMES` samples, at most four bytes each.
type Memory = [[[u8; 4 * FRAMES]; 2]; 2];

/// The object behind the interface pointer; the driver thread's reference is one `Arc` count.
#[repr(C)]
struct Fake {
    vtable: *const Vtable,
    sample_type: Long,
    rate: Mutex<f64>,
    /// The buffer size it was given.
    frames: AtomicU32,
    memory: UnsafeCell<Memory>,
    callbacks: AtomicPtr<Callbacks>,
    ready_calls: AtomicU32,
    /// `stop` waits for it: a test that holds it has a hung driver.
    stopping: Mutex<()>,
    preferred: AtomicI32,
    /// The rate it calls back at by itself; 0: only when a test makes it.
    pace: AtomicU32,
    /// Counts the stops: `play` ends when it moves.
    run: AtomicU32,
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
    start,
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
unsafe extern "system" fn start(this: This) -> AsioError {
    if unsafe { fake(this) }.pace.load(SeqCst) > 0 {
        unsafe { Arc::increment_strong_count(this.cast::<Fake>()) };
        let fake = unsafe { Arc::from_raw(this.cast::<Fake>()) };
        std::thread::spawn(move || fake.play());
    }
    OK
}
unsafe extern "system" fn stop(this: This) -> AsioError {
    unsafe { fake(this) }.run.fetch_add(1, SeqCst);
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
    this: This,
    min: *mut Long,
    max: *mut Long,
    preferred: *mut Long,
    step: *mut Long,
) -> AsioError {
    let own = unsafe { fake(this) }.preferred.load(SeqCst);
    unsafe { (*min, *max, *preferred, *step) = (16, FRAMES as Long, own, -1) };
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
    frames: Long,
    callbacks: *const Callbacks,
) -> AsioError {
    let fake = unsafe { fake(this) };
    let memory = fake.memory.get().cast::<[[u8; 4 * FRAMES]; 2]>();
    for channel in 0..count as usize {
        let first = unsafe { memory.add(channel) }.cast::<[u8; 4 * FRAMES]>();
        unsafe { (*infos.add(channel)).halves = [first.cast(), first.add(1).cast()] };
    }
    fake.frames.store(frames as u32, SeqCst);
    fake.callbacks.store(callbacks.cast_mut(), SeqCst);
    OK
}
unsafe extern "system" fn output_ready(this: This) -> AsioError {
    unsafe { fake(this) }.ready_calls.fetch_add(1, SeqCst);
    OK
}

impl Fake {
    fn new(sample_type: Long, rate: f64) -> Arc<Self> {
        Arc::new(Self {
            vtable: &VTABLE,
            sample_type,
            rate: Mutex::new(rate),
            frames: AtomicU32::new(0),
            memory: UnsafeCell::new([[[0; 4 * FRAMES]; 2]; 2]),
            callbacks: AtomicPtr::new(null_mut()),
            ready_calls: AtomicU32::new(0),
            stopping: Mutex::new(()),
            preferred: AtomicI32::new(FRAMES as Long),
            pace: AtomicU32::new(0),
            run: AtomicU32::new(0),
        })
    }

    fn instance(self: &Arc<Self>) -> Instance {
        Instance {
            ptr: Arc::into_raw(self.clone()).cast_mut().cast(),
            window: HiddenWindow(null_mut()),
        }
    }

    /// Calls back at `pace` until the next stop.
    fn play(&self) {
        let (begun, run) = (Instant::now(), self.run.load(SeqCst));
        let blocks_a_second = f64::from(self.pace.load(SeqCst)) / FRAMES as f64;
        let mut blocks = 0;
        while self.run.load(SeqCst) == run {
            while f64::from(blocks) < begun.elapsed().as_secs_f64() * blocks_a_second {
                self.switch(blocks as usize & 1);
                blocks += 1;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn healthy() -> Arc<Self> {
        Self::new(19, 48_000.0)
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

    fn message(&self, selector: Long, value: Long) -> Long {
        let call = self.callbacks().asio_message;
        unsafe { call(selector, value, null_mut(), null_mut()) }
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

/// The rate and the buffer size asked for.
type Asked = (u32, Option<u32>);

static ALONE: Mutex<()> = Mutex::new(());

const LIMITS: Limits = Limits {
    init: Duration::from_secs(5),
    command: Duration::from_millis(200),
};

fn open(fake: &Arc<Fake>, asked: Asked, process: Box<dyn Process>) -> Result<Rig, String> {
    let alone = ALONE.lock_ignore_poison();
    let events = Arc::new(CountingEvents::default());
    let barred = Barred::default();
    let stream = open_stream(fake, asked, process, events.clone(), barred.clone())?;
    Ok(Rig {
        stream,
        events,
        barred,
        _alone: alone,
    })
}

fn open_stream(
    fake: &Arc<Fake>,
    (sample_rate, buffer_frames): Asked,
    process: Box<dyn Process>,
    events: Arc<CountingEvents>,
    barred: Barred,
) -> Result<DriverStream, String> {
    let object = fake.clone();
    DriverStream::open(
        "Fake",
        move || Ok(object.instance()),
        LIMITS,
        barred,
        StreamRequest {
            sample_rate,
            buffer_frames,
        },
        None,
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

/// What `backend` grants for 48 kHz and `frames`: the rate and the size.
fn grant(backend: &mut DriverBackend, frames: u32) -> Result<(u32, Option<u32>), String> {
    let request = StreamRequest {
        sample_rate: 48_000,
        buffer_frames: Some(frames),
    };
    let callbacks = StreamCallbacks {
        make_process: Box::new(|_| recording().0),
        events: Arc::new(CountingEvents::default()),
        clock: Default::default(),
    };
    let stream = backend.open(request, callbacks)?;
    let size = stream.taken_buffer_frames(Some(frames));
    Ok((stream.format().sample_rate, size))
}

/// The backend with `fake` picked.
fn backend(fake: &Arc<Fake>) -> DriverBackend {
    let (name, class_id, object) = ("Fake".to_string(), String::new(), fake.clone());
    let create = Arc::new(move |_: &str| Ok(object.instance()));
    let installed = vec![InstalledDriver { name, class_id }];
    DriverBackend::new(installed, create, LIMITS, Some("Fake".to_string()))
}

#[test]
fn a_trial_measures_the_rate_once_enough_callbacks_came() {
    let (pair, single) = (|n: u64| n / 2 * 2, |n: u64| n);
    // Callbacks of `frames` at `real` Hz, in pairs or one by one.
    for (what, frames, real, burst, expected) in [
        ("healthy", 512, 48_000, single as fn(u64) -> u64, 48_000),
        ("a quarter slow", 512, 36_000, single, 36_000),
        ("in bursts", 512, 48_000, pair, 48_000),
        ("large buffers", 4_096, 48_000, single, 48_000),
    ] {
        let mut trial = Trial::default();
        let mut measured = (0..).map(|n| {
            let at = burst(n) * u64::from(frames) * 1_000_000_000 / real;
            (n, at, trial.callback(at, frames))
        });
        let (n, at, rate) = measured.find(|(.., rate)| rate.is_some()).unwrap();
        let off = u64::from(rate.unwrap()).abs_diff(expected);
        assert!(off < expected / 40, "{what}: {rate:?}");
        let enough = 500_000_000..1_300_000_000;
        assert!(n >= 12 && enough.contains(&at), "{what}: {n}, {at} ns");
    }
}

#[test]
fn a_driver_is_tried_before_it_plays_and_not_again_until_it_was_lost() {
    let _alone = ALONE.lock_ignore_poison();
    let fake = Fake::healthy();
    let mut backend = backend(&fake);
    let silent = "Fake never started playing and cannot be used.";
    assert_eq!(grant(&mut backend, 64).unwrap_err(), silent);
    fake.pace.store(36_000, SeqCst);
    let slow = grant(&mut backend, 64).unwrap_err();
    let ending = "Hz, not the 48000 Hz it reports, and cannot be used.";
    assert!(slow.starts_with("Fake runs at 3") && slow.ends_with(ending));
    fake.pace.store(48_000, SeqCst);
    assert_eq!(grant(&mut backend, 64), Ok((48_000, Some(64))));
    fake.pace.store(0, SeqCst);
    assert!(grant(&mut backend, 64).is_ok(), "known good");
    backend.give_up_driver("lost");
    assert_eq!(grant(&mut backend, 64).unwrap_err(), silent);
    backend.pick_driver(Some("Gone".to_string()));
    let gone = "Gone could not be opened (not installed).";
    assert_eq!(grant(&mut backend, 64).unwrap_err(), gone);
}

#[test]
fn after_its_own_reset_a_driver_keeps_the_size_unless_its_own_changed() {
    let _alone = ALONE.lock_ignore_poison();
    for (preferred, size) in [(64, 32), (16, 16)] {
        let fake = Fake::healthy();
        let mut backend = backend(&fake);
        for run in [(48_000, 32), (44_100, size)] {
            backend
                .passed
                .push(("Fake".to_string(), run.0, Some(run.1)));
        }
        assert_eq!(grant(&mut backend, 32), Ok((48_000, Some(32))));
        fake.preferred.store(preferred, SeqCst);
        *fake.rate.lock_ignore_poison() = 44_100.0;
        backend.follow_driver();
        let after = grant(&mut backend, 32);
        assert_eq!(after, Ok((44_100, Some(size))), "preferred {preferred}");
    }
}

#[test]
fn a_buffer_size_becomes_the_nearest_the_driver_allows() {
    let sizes = |step| BufferSizes {
        min: 64,
        max: 1_000,
        preferred: 200,
        step,
    };
    for (step, asked, given) in [
        (8, [63, 68, 200, 2_048], [64, 72, 200, 1_000]),
        (-1, [32, 96, 210, 1_024], [64, 128, 200, 512]),
        (0, [0, 128, 132, 1_000], [64, 64, 200, 1_000]),
    ] {
        assert_eq!(asked.map(|n| sizes(step).snap(n)), given, "step {step}");
    }
    let (max, any) = (Long::MAX, 5_000_000);
    assert_eq!(BufferSizes { max, ..sizes(1) }.snap(any), any);
}

#[test]
fn every_block_reaches_the_half_the_driver_names_without_allocating() {
    let fake = Fake::healthy();
    let (process, recorder) = recording();
    let mut rig = open(&fake, (48_000, None), process).unwrap();
    fake.fill(9);
    rig.stream.start().unwrap();
    assert!(fake.holds(0, 0.0) && fake.holds(1, 0.0), "silent");
    assert_eq!(rig.stream.observed_block_frames(), None);
    // The first callback raises its thread, the one place that may allocate.
    fake.switch(0);
    assert!(fake.holds(0, 0.25) && fake.holds(1, 0.0));
    let before = alloc_counter::thread_alloc_count();
    fake.switch(1);
    fake.switch_at(0, 0);
    assert_eq!(alloc_counter::thread_alloc_count(), before);
    assert!(fake.holds(1, 0.25));
    assert_eq!(recorder.blocks.load(SeqCst), 3);
    // One call asked whether the driver wants it, then one a block.
    assert_eq!(fake.ready_calls.load(SeqCst), 4);
    assert_eq!(rig.stream.observed_block_frames(), Some(FRAMES as u32));
}

#[test]
fn a_panic_in_the_engines_block_gives_silence_and_asks_for_a_rebuild() {
    let fake = Fake::healthy();
    let process = Each(|block: &mut DuplexBlock<'_>| {
        block.output.fill(0.5);
        panic!("a test panic");
    });
    let mut rig = open(&fake, (48_000, None), Box::new(process)).unwrap();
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
    let mut rig = open(&fake, (48_000, None), Box::new(process)).unwrap();
    assert_eq!(fake.message(2, 0), 2, "asked before any start");
    rig.stream.start().unwrap();
    fake.switch(0);
    assert_eq!(blocks.load(SeqCst), 1);
    assert_eq!(rig.events.xruns.load(SeqCst), 1, "a skipped block");
    rig.stream.stop().unwrap();
    fake.switch(0);
    assert_eq!(blocks.load(SeqCst), 1, "stopped");
    assert_eq!(fake.message(3, 0), 1);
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
    let mut rig = open(&fake, (48_000, None), process).unwrap();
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
    let again = open_stream(&fake, (48_000, None), recording().0, events, barred);
    assert!(again.is_err(), "not tried again in this run");
    drop(hang);
}

#[test]
fn a_driver_is_not_released_while_a_callback_is_inside() {
    let (fake, gate) = (Fake::healthy(), Arc::new(Barrier::new(2)));
    let inner = gate.clone();
    let process = Each(move |_: &mut DuplexBlock<'_>| {
        inner.wait();
        inner.wait();
    });
    let mut rig = open(&fake, (48_000, None), Box::new(process)).unwrap();
    rig.stream.start().unwrap();
    // Time for the abandoned thread to do it wrong, then to notice that the callback is out.
    let settle = || std::thread::sleep(Duration::from_millis(100));
    let while_inside = std::thread::scope(|scope| {
        scope.spawn(|| fake.switch(0));
        gate.wait();
        drop(rig);
        settle();
        let count = Arc::strong_count(&fake);
        gate.wait();
        count
    });
    settle();
    assert_eq!((while_inside, Arc::strong_count(&fake)), (2, 1));
}

#[test]
fn the_rate_and_size_are_the_request_or_the_drivers_own() {
    for (reported, asked, granted, size, frames) in [
        (0.0, 0, 48_000, None, 64),
        (0.0, 44_100, 44_100, Some(32), 32),
        (0.0, 96_000, 48_000, Some(48), 64),
        (44_100.0, 0, 44_100, None, 64),
        (44_100.0, 48_000, 48_000, None, 64),
        (44_100.0, 96_000, 44_100, None, 64),
    ] {
        let fake = Fake::new(18, reported);
        let rig = open(&fake, (asked, size), recording().0).unwrap();
        assert_eq!(fake.frames.load(SeqCst), frames, "asked {size:?}");
        let format = rig.stream.format();
        assert_eq!(format.sample_rate, granted, "{reported}, asked {asked}");
        assert_eq!(*fake.rate.lock_ignore_poison(), f64::from(granted));
        assert_eq!(format.rates, [44_100, 48_000]);
    }
}

#[test]
fn an_unsupported_sample_type_fails_the_open_naming_its_number() {
    let fake = Fake::new(25, 48_000.0);
    let error = open(&fake, (48_000, None), recording().0).err().unwrap();
    let expected = "Fake uses a sample format Slimphonic cannot play (type 25).";
    assert_eq!(error, expected);
    assert_eq!(Arc::strong_count(&fake), 1, "released");
}

#[test]
fn a_drivers_messages_ask_for_a_rebuild_or_count_a_gap() {
    let fake = Fake::healthy();
    let mut rig = open(&fake, (48_000, None), recording().0).unwrap();
    rig.stream.start().unwrap();
    let rate_changed = |rate| {
        let call = fake.callbacks().sample_rate_did_change;
        unsafe { call(rate) };
    };
    let frames = FRAMES as u32;
    let supported: Vec<_> = (0..20).filter(|&s| fake.message(1, s) == 1).collect();
    assert_eq!(supported, [2, 3, 4, 5, 6, 7, 15]);
    let steps: [(&str, &dyn Fn(), u64, u64); 9] = [
        ("reset", &|| assert_eq!(fake.message(3, 0), 1), 1, 0),
        ("buffer size", &|| assert_eq!(fake.message(4, 0), 1), 1, 0),
        ("another rate", &|| rate_changed(44_100.0), 1, 0),
        ("the running rate", &|| rate_changed(48_000.0), 0, 0),
        ("a lost clock", &|| rate_changed(0.0), 0, 0),
        ("resync", &|| assert_eq!(fake.message(5, 0), 1), 0, 1),
        ("overload", &|| assert_eq!(fake.message(15, 0), 1), 0, 1),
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
