//! Live tests against a running JACK server (`SLIMPHONIC_JACK_LIVE=1`, `--ignored`). Our output
//! ports are linked to nothing but a referee client inside the test process: silent.

use std::ffi::{c_void, CString};
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::api::{self, JackApi, JackPort, PORT_IS_INPUT};
use super::client::{Client, ClientKind};
use super::tests::live_enabled;
use super::JackBackend;
use crate::audio_backend::fake::CountingEvents;
use crate::audio_backend::{AudioStream, DuplexBlock, FrameClock, Process, StreamCallbacks};
use crate::platform::rt::{already_realtime, current_thread_id, rttime_limits_now};

/// Writes `(frame + 1) / 2^24` into both channels (exact in f32 for 16 million frames) and
/// remembers the thread it runs on.
struct RampOut {
    tid: Arc<AtomicI32>,
}

impl Process for RampOut {
    fn process(&mut self, block: &mut DuplexBlock<'_>) {
        self.tid.store(current_thread_id(), Ordering::Relaxed);
        for (i, frame) in block
            .output
            .chunks_exact_mut(block.out_channels)
            .enumerate()
        {
            frame.fill((block.first_frame + i as u64 + 1) as f32 / 16_777_216.0);
        }
    }
}

/// A second client with two input ports that records what reaches them.
struct Referee {
    // Dropped (closed) before `state`, which its callback uses.
    client: Option<Client>,
    state: Box<RefereeState>,
}

struct RefereeState {
    api: &'static JackApi,
    ports: [JackPort; 2],
    recording: [Vec<AtomicU32>; 2],
    written: AtomicUsize,
    last_nframes: AtomicU32,
}

extern "C" fn referee_process(nframes: u32, arg: *mut c_void) -> i32 {
    // SAFETY: the state outlives the client (`Referee`'s field order).
    let r = unsafe { &*arg.cast::<RefereeState>() };
    let start = r.written.load(Ordering::Relaxed);
    for (port, rec) in r.ports.iter().zip(&r.recording) {
        // SAFETY: valid for `nframes` samples this cycle.
        let buf = unsafe { (r.api.fns.port_get_buffer)(*port, nframes) }.cast::<f32>();
        if buf.is_null() {
            continue;
        }
        let input = unsafe { std::slice::from_raw_parts(buf, nframes as usize) };
        for (slot, v) in rec.iter().skip(start).zip(input) {
            slot.store(v.to_bits(), Ordering::Relaxed);
        }
    }
    let cap = r.recording[0].len();
    r.written
        .store((start + nframes as usize).min(cap), Ordering::Release);
    r.last_nframes.store(nframes, Ordering::Relaxed);
    0
}

impl Referee {
    fn start(rate: u32) -> Referee {
        let client = Client::open(ClientKind::Probe).expect("referee opens");
        let ports = [
            client.register_port("in_1", PORT_IS_INPUT).expect("port"),
            client.register_port("in_2", PORT_IS_INPUT).expect("port"),
        ];
        let cap = rate as usize * 10;
        let state = Box::new(RefereeState {
            api: client.api(),
            ports,
            recording: std::array::from_fn(|_| (0..cap).map(|_| AtomicU32::new(0)).collect()),
            written: AtomicUsize::new(0),
            last_nframes: AtomicU32::new(0),
        });
        let arg = (&*state as *const RefereeState).cast_mut().cast::<c_void>();
        // SAFETY: the callback has the documented signature; `arg` outlives the client.
        let code = unsafe {
            (client.api().fns.set_process_callback)(client.handle(), referee_process, arg)
        };
        assert_eq!(code, 0);
        client.activate().expect("referee activates");
        Referee {
            client: Some(client),
            state,
        }
    }

    fn client(&self) -> &Client {
        self.client.as_ref().expect("open")
    }

    fn connect_from(&self, source: &str, channel: usize) {
        let from = CString::new(format!("{source}:out_{}", channel + 1)).unwrap();
        let to = CString::new(format!("{}:in_{}", self.client().name(), channel + 1)).unwrap();
        // The server learns of a new port a moment after the call that made it.
        let mut code = -1;
        for _ in 0..100 {
            // SAFETY: both strings outlive the call.
            code = unsafe {
                (self.client().api().fns.connect)(
                    self.client().handle(),
                    from.as_ptr(),
                    to.as_ptr(),
                )
            };
            if code == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(code, 0, "connect {from:?} -> {to:?}");
    }

    fn recorded(&self, channel: usize, n: usize) -> Vec<f32> {
        self.state.recording[channel][..n]
            .iter()
            .map(|v| f32::from_bits(v.load(Ordering::Relaxed)))
            .collect()
    }
}

impl Drop for Referee {
    fn drop(&mut self) {
        drop(self.client.take());
    }
}

fn open_ramp(
    backend: &mut JackBackend,
    events: Arc<CountingEvents>,
    clock: Arc<FrameClock>,
    tid: Arc<AtomicI32>,
) -> super::stream::JackStream {
    backend
        .open_jack(
            StreamCallbacks {
                make_process: Box::new(move |_| Box::new(RampOut { tid })),
                events,
                clock,
            },
            None,
        )
        .expect("opens")
}

#[test]
#[ignore = "needs a JACK server; SLIMPHONIC_JACK_LIVE=1"]
fn live_sound_out_reaches_a_referee_client_bit_for_bit() {
    if !live_enabled() {
        return;
    }
    crate::rt_priority::allow_realtime_in_this_test_run();
    crate::platform::rt::init_process_limits();
    let mut backend = JackBackend::new(ClientKind::Smoke, false).expect("starts");
    let events = Arc::new(CountingEvents::default());
    let clock = Arc::new(FrameClock::default());
    let tid = Arc::new(AtomicI32::new(0));
    let mut stream = open_ramp(&mut backend, events.clone(), clock.clone(), tid.clone());
    let rate = stream.format().sample_rate;
    let referee = Referee::start(rate);
    // pipewire-jack links only the ports of an active client (EINVAL before); the ramp then
    // starts a few cycles in, which the continuity check below allows for.
    stream.start().expect("starts");
    for channel in 0..2 {
        referee.connect_from(&stream.client_name(), channel);
    }
    std::thread::sleep(Duration::from_secs(5));

    let n = referee.state.written.load(Ordering::Acquire);
    let (left, right) = (referee.recorded(0, n), referee.recorded(1, n));
    let first = left.iter().position(|v| *v != 0.0).expect("sound arrived");
    let k0 = (left[first] * 16_777_216.0) as u64;
    for (k, (l, r)) in left[first..].iter().zip(&right[first..]).enumerate() {
        let want = (k0 + k as u64) as f32 / 16_777_216.0;
        assert_eq!(l.to_bits(), want.to_bits(), "left gap or repeat at {k}");
        assert_eq!(r.to_bits(), want.to_bits(), "right differs at {k}");
    }
    assert!(
        n - first > rate as usize * 3,
        "only {} frames heard",
        n - first
    );

    let quantum = referee.state.last_nframes.load(Ordering::Relaxed);
    assert_eq!(stream.observed_block_frames(), Some(quantum));
    let xruns = events.xruns.load(Ordering::Relaxed);
    assert_eq!(xruns, 0);
    let outcome = already_realtime(tid.load(Ordering::Relaxed)).expect("the callback is real-time");
    let priority = outcome.priority().expect("a priority");
    assert!(priority <= 20, "priority {priority}");
    let (soft, hard) = rttime_limits_now().expect("limits readable");
    assert!(soft < hard, "RLIMIT_RTTIME soft {soft} hard {hard}");
    println!(
        "[jack live] quantum {quantum} rate {rate} first ramp frame {k0} policy {} priority {priority} hint {:?} rttime {soft}/{hard} us xruns={xruns}",
        outcome.describe(),
        stream.worker_context().kind,
    );
    stream.stop().expect("stops");
}

#[test]
#[ignore = "needs a JACK server; SLIMPHONIC_JACK_LIVE=1"]
fn live_an_unlinked_client_gets_cycles() {
    if !live_enabled() {
        return;
    }
    let mut backend = JackBackend::new(ClientKind::Smoke, false).expect("starts");
    let clock = Arc::new(FrameClock::default());
    let mut stream = open_ramp(
        &mut backend,
        Arc::new(CountingEvents::default()),
        clock.clone(),
        Arc::new(AtomicI32::new(0)),
    );
    let rate = stream.format().sample_rate as u64;
    stream.start().expect("starts");
    std::thread::sleep(Duration::from_secs(2));
    let frames = clock.frames();
    println!("[jack live] unlinked: {frames} frames in 2 s at {rate} Hz");
    assert!(
        (rate * 18 / 10..=rate * 22 / 10).contains(&frames),
        "{frames} frames"
    );
}

/// Writes silence only.
struct Zeros;

impl Process for Zeros {
    fn process(&mut self, block: &mut DuplexBlock<'_>) {
        block.output.fill(0.0);
    }
}

fn open_zeros(backend: &mut JackBackend) -> super::stream::JackStream {
    backend
        .open_jack(
            StreamCallbacks {
                make_process: Box::new(|_| Box::new(Zeros)),
                events: Arc::new(CountingEvents::default()),
                clock: Arc::new(FrameClock::default()),
            },
            None,
        )
        .expect("opens")
}

/// Our ports' links, per port, as text.
fn links_of(stream: &super::stream::JackStream) -> Vec<Vec<String>> {
    let st = stream.state();
    st.ports
        .iter()
        .map(|p| {
            let mut v: Vec<String> = api::connections_of(st.api, st.client, *p)
                .iter()
                .map(|n| String::from_utf8_lossy(n).into_owned())
                .collect();
            v.sort();
            v
        })
        .collect()
}

fn disconnect_all(stream: &super::stream::JackStream) {
    let st = stream.state();
    for p in &st.ports {
        let ours = api::port_full_name(st.api, *p);
        for other in api::connections_of(st.api, st.client, *p) {
            api::disconnect(st.api, st.client, &ours, &other);
        }
    }
}

#[test]
#[ignore = "needs a JACK server; SLIMPHONIC_JACK_LIVE=1"]
fn live_auto_connect_links_the_default_sink_silently() {
    if !live_enabled() {
        return;
    }
    let mut backend = JackBackend::new(ClientKind::Smoke, true).expect("starts");
    let mut stream = open_zeros(&mut backend);
    stream.start().expect("starts");
    let first = links_of(&stream);
    println!(
        "[jack live] auto-connect: out_1 -> {:?}, out_2 -> {:?}",
        first[0], first[1]
    );
    assert!(
        first.iter().all(|l| l.len() == 1),
        "one sink port each: {first:?}"
    );
    assert_ne!(first[0], first[1]);
    stream.stop().expect("stops");
    drop(stream);

    let mut again = open_zeros(&mut backend);
    again.start().expect("restarts");
    let second = links_of(&again);
    println!("[jack live] after the rebuild: {second:?}");
    assert_eq!(first, second, "the snapshot brings the same links back");
    disconnect_all(&again);
    println!("[jack live] after disconnect: {:?}", links_of(&again));
    assert!(links_of(&again).iter().all(Vec::is_empty));
    again.stop().expect("stops");
}

#[test]
#[ignore = "needs a JACK server; SLIMPHONIC_JACK_LIVE=1"]
fn live_a_user_route_survives_a_rebuild() {
    if !live_enabled() {
        return;
    }
    let mut backend = JackBackend::new(ClientKind::Smoke, true).expect("starts");
    let mut stream = open_zeros(&mut backend);
    let referee = Referee::start(stream.format().sample_rate);
    stream.start().expect("starts");
    // The user moves out_1 from the sink to the referee.
    let (sink, ours) = {
        let st = stream.state();
        (
            links_of(&stream)[0].clone(),
            api::port_full_name(st.api, st.ports[0]),
        )
    };
    for s in &sink {
        let st = stream.state();
        api::disconnect(st.api, st.client, &ours, s.as_bytes());
    }
    referee.connect_from(&stream.client_name(), 0);
    // Another client's link reaches our view a moment later.
    let mut before = links_of(&stream);
    for _ in 0..100 {
        if !before[0].is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        before = links_of(&stream);
    }
    assert!(
        !before[0].is_empty(),
        "the referee link is seen: {before:?}"
    );
    println!(
        "[jack live] user route: out_1 -> {:?}, out_2 -> {:?}",
        before[0], before[1]
    );
    stream.stop().expect("stops");
    drop(stream);

    let mut again = open_zeros(&mut backend);
    again.start().expect("restarts");
    let after = links_of(&again);
    println!(
        "[jack live] after the rebuild: out_1 -> {:?}, out_2 -> {:?}",
        after[0], after[1]
    );
    assert_eq!(before, after);
    assert!(
        after[0].iter().all(|n| n.contains("in_1")),
        "no sink link on out_1"
    );
    disconnect_all(&again);
    println!("[jack live] after disconnect: {:?}", links_of(&again));
    again.stop().expect("stops");
}

/// Polls until the stream's observed quantum is `want` (the buffer-size callback confirms an
/// asynchronous request); the last value read otherwise.
fn wait_for_quantum(stream: &super::stream::JackStream, want: Option<u32>) -> Option<u32> {
    for _ in 0..60 {
        if stream.observed_block_frames() == want {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    stream.observed_block_frames()
}

/// Forces the server's quantum for about two seconds in all: every other client on the
/// server (a running Slimphonic on ALSA included) sees it change and change back. Silent: no
/// link. The quantum is read from our own buffer-size callback, before and after on a
/// reopened stream (a client that never activates reads a stale size; `pw-top` would need a
/// process spawn, which only `tools.rs` may do).
#[test]
#[ignore = "needs a JACK server; SLIMPHONIC_JACK_LIVE=1; changes the server's quantum for ~2 s"]
fn live_a_buffer_request_changes_the_running_quantum_and_reverts_on_close() {
    if !live_enabled() {
        return;
    }
    let mut backend = JackBackend::new(ClientKind::Smoke, false).expect("starts");
    let mut stream = open_zeros(&mut backend);
    stream.start().expect("starts");
    let before = (0..60).find_map(|_| {
        std::thread::sleep(Duration::from_millis(50));
        stream.observed_block_frames()
    });
    println!("[jack live] quantum before: {before:?}");
    assert!(before.is_some_and(|n| n != 256 && n != 2048), "{before:?}");

    assert_eq!(stream.request_buffer_frames(Some(256)), Ok(true));
    assert_eq!(wait_for_quantum(&stream, Some(256)), Some(256));
    println!(
        "[jack live] after a request of 256: {:?}",
        stream.observed_block_frames()
    );
    assert_eq!(stream.request_buffer_frames(Some(2048)), Ok(true));
    assert_eq!(wait_for_quantum(&stream, Some(2048)), Some(2048));
    println!(
        "[jack live] after a request of 2048: {:?}",
        stream.observed_block_frames()
    );
    stream.stop().expect("stops");
    drop(stream);

    let mut again = open_zeros(&mut backend);
    again.start().expect("restarts");
    let after = (0..60).find_map(|_| {
        std::thread::sleep(Duration::from_millis(50));
        again.observed_block_frames()
    });
    println!("[jack live] quantum after the close and a reopen: {after:?}");
    assert_eq!(after, before, "the force reverts on close");
    again.stop().expect("stops");
}

#[test]
#[ignore = "needs a JACK server; SLIMPHONIC_JACK_LIVE=1"]
fn live_workers_join_at_the_callbacks_priority() {
    use crate::audio_backend::worker_context::{CallbackPriorityState, WorkerContext};
    if !live_enabled() {
        return;
    }
    crate::rt_priority::allow_realtime_in_this_test_run();
    crate::platform::rt::init_process_limits();
    let mut backend = JackBackend::new(ClientKind::Smoke, false).expect("starts");
    let mut stream = open_ramp(
        &mut backend,
        Arc::new(CountingEvents::default()),
        Arc::new(FrameClock::default()),
        Arc::new(AtomicI32::new(0)),
    );
    stream.start().expect("starts");
    let priority = stream.callback_priority().expect("JACK waits for it");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while priority.state() == CallbackPriorityState::Pending {
        assert!(
            std::time::Instant::now() < deadline,
            "the priority never settled"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let CallbackPriorityState::Known(callback) = priority.state() else {
        panic!("the callback is not real-time: {:?}", priority.state());
    };
    println!("[jack live] callback priority {callback}");
    let pool = crate::clap_host::global_thread_pool();
    pool.set_wanted_realtime(2);
    pool.set_worker_context(WorkerContext::new(
        crate::audio_backend::worker_context::next_generation(),
        stream.worker_context().kind,
    ));
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let workers = loop {
        let workers = crate::rt_priority::pool_worker_priorities();
        if workers.len() >= 2 && workers.iter().all(|p| *p == callback as i32) {
            break workers;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "workers {workers:?} never matched the callback's {callback}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    println!("[jack live] worker priorities {workers:?} callback {callback}");
    pool.set_wanted_realtime(0);
    stream.stop().expect("stops");
}

#[test]
#[ignore = "needs a JACK server; SLIMPHONIC_JACK_LIVE=1"]
fn jack_extra_output_port_appears_and_links() {
    if !live_enabled() {
        return;
    }
    // No auto-connect: the only link is to the referee client, so nothing is audible.
    let mut backend = JackBackend::new(ClientKind::Smoke, false).expect("starts");
    let mut stream = open_zeros(&mut backend);
    let referee = Referee::start(stream.format().sample_rate);
    stream.start().expect("starts");
    let target = format!("{}:in_1", referee.client().name());
    let ours = format!("{}:Out 3_4", stream.client_name());
    let exists = |stream: &super::stream::JackStream, name: &str| {
        let st = stream.state();
        api::port_exists(st.api, st.client, name)
    };
    stream
        .set_extra_outputs(&[crate::audio_backend::ExtraOutput {
            slot: 5,
            name: "Out 3/4".to_string(),
            links: vec![target.clone()],
        }])
        .expect("registers and links");
    assert!(exists(&stream, &ours), "{ours} is on the server");
    let st = stream.state();
    let port = st.api.fns.port_by_name;
    let c_ours = CString::new(ours.clone()).unwrap();
    // SAFETY: the client is open and the string outlives the call.
    let handle = unsafe { port(st.client, c_ours.as_ptr()) };
    let links: Vec<String> = api::connections_of(st.api, st.client, handle)
        .iter()
        .map(|n| String::from_utf8_lossy(n).into_owned())
        .collect();
    println!("[jack live] {ours} -> {links:?}");
    assert_eq!(links, vec![target]);
    stream.set_extra_outputs(&[]).expect("removes");
    // The server learns of a removal a moment after the call, as it does of a new port.
    let mut gone = false;
    for _ in 0..40 {
        gone = !exists(&stream, &ours);
        if gone {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(gone, "{ours} is gone");
    stream.stop().expect("stops");
}
