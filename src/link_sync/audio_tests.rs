//! Test-only: the Link audio half against the fake session.

use super::audio::{LinkAudio, SessionCell};
use super::*;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::ThreadId;

/// A clock that moves `step` ns per reading.
fn clock(step: u64) -> impl FnMut() -> u64 {
    let mut t = 1_000_000;
    move || {
        t += step;
        t
    }
}

/// One tick on a clock that moves `step` ns per reading; Link evaluates `latency_us` after the
/// tick's first clock reading.
fn go(audio: &LinkAudio, latency_us: i64, step: u64) -> bool {
    go_playing(audio, latency_us, step, None)
}

/// `go` for a block that plays `play` (its first beats), or not.
fn go_playing(audio: &LinkAudio, latency_us: i64, step: u64, play: Option<BlockPlay>) -> bool {
    audio.tick(
        (1_000_000 + step) + (latency_us * 1_000) as u64,
        0,
        || play,
        clock(step),
    )
}

fn installed(fake: &FakeLink) -> LinkAudio {
    let audio = LinkAudio::default();
    audio.set_quantum(4.0);
    audio.enable(Box::new(fake.clone()));
    audio
}

/// A session that notes which thread destroyed it.
struct DropWatch(FakeLink, Arc<Mutex<Option<ThreadId>>>);

impl LinkSession for DropWatch {
    fn enable(&self, on: bool) -> Result<(), LinkError> {
        self.0.enable(on)
    }
    fn set_start_stop_sync(&self, on: bool) -> Result<(), LinkError> {
        self.0.set_start_stop_sync(on)
    }
    fn num_peers(&self) -> usize {
        self.0.num_peers()
    }
    fn audio_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        self.0.audio_tick(request)
    }
    fn app_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        self.0.app_tick(request)
    }
}

impl Drop for DropWatch {
    fn drop(&mut self) {
        *self.1.lock().unwrap() = Some(std::thread::current().id());
    }
}

/// A session whose tick says it is inside and waits to be let out.
struct Gate(FakeLink, mpsc::Sender<()>, mpsc::Receiver<()>);

impl LinkSession for Gate {
    fn enable(&self, on: bool) -> Result<(), LinkError> {
        self.0.enable(on)
    }
    fn set_start_stop_sync(&self, on: bool) -> Result<(), LinkError> {
        self.0.set_start_stop_sync(on)
    }
    fn num_peers(&self) -> usize {
        self.0.num_peers()
    }
    fn audio_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        self.1.send(()).unwrap();
        self.2.recv().unwrap();
        self.0.audio_tick(request)
    }
    fn app_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        self.0.app_tick(request)
    }
}

#[test]
fn the_published_beat_at_a_time_matches_the_session() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    fake.advance_us(1_000_000);
    assert!(go(&audio, 0, 1_000));
    let reading = audio.reading().unwrap();
    assert_eq!(reading.stamp.link_now_us, 1_000_000);
    assert!((reading.stamp.beat - 2.0).abs() < 1e-9);
    assert_eq!(reading.stamp.tempo_bpm, 120.0);
    assert!(reading.our_ns > 0);

    go(&audio, 250_000, 1_000);
    let latent = audio.reading().unwrap();
    assert!(
        (latent.stamp.beat - 2.5).abs() < 1e-9,
        "evaluated at the heard time"
    );
}

#[test]
fn a_request_is_committed_once_and_its_epoch_echoed() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    go(&audio, 0, 1_000);
    assert_eq!(audio.reading().unwrap().epoch, 0);
    audio.request_tempo(90.0);
    go(&audio, 0, 1_000);
    let reading = audio.reading().unwrap();
    assert_eq!((reading.epoch, reading.stamp.tempo_bpm), (1, 90.0));
    go(&audio, 0, 1_000);
    go(&audio, 0, 1_000);
    assert_eq!(fake.ticks(), (4, 1), "one tick carried the request");
    assert_eq!(audio.reading().unwrap().epoch, 1);

    audio.request_tempo(100.0);
    audio.request_playing(true);
    go(&audio, 0, 1_000);
    let reading = audio.reading().unwrap();
    assert_eq!((reading.epoch, reading.stamp.playing), (3, 1));
    assert_eq!(reading.stamp.tempo_bpm, 100.0);
    assert_eq!(
        fake.ticks().1,
        2,
        "two posts before a callback make one commit"
    );
}

#[test]
fn a_callback_that_finds_the_session_busy_skips_link() {
    let fake = FakeLink::new(120.0);
    let audio = Arc::new(installed(&fake));
    // (the session is replaced by a gated one before any tick)
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    audio.enable(Box::new(Gate(fake.clone(), entered_tx, release_rx)));
    let first = {
        let audio = audio.clone();
        std::thread::spawn(move || go(&audio, 0, 1_000))
    };
    entered_rx.recv().unwrap();
    assert!(!go(&audio, 0, 1_000), "the second caller skips");
    release_tx.send(()).unwrap();
    assert!(first.join().unwrap());
    assert_eq!(fake.ticks().0, 1, "exactly one tick ran");
}

#[test]
fn the_owner_claim_refuses_a_second_holder() {
    let cell = SessionCell::new(Box::new(FakeLink::new(120.0)), 1);
    let nested = cell.with(|_| cell.with(|_| ()));
    assert_eq!(nested, Some(None), "inside the claim, a second claim fails");
    assert!(
        cell.with(|_| ()).is_some(),
        "and the claim is released after"
    );
}

#[test]
fn disabling_destroys_the_session_only_after_the_callback_installed_none() {
    let fake = FakeLink::new(120.0);
    let audio = LinkAudio::default();
    let dropped = Arc::new(Mutex::new(None));
    audio.enable(Box::new(DropWatch(fake.clone(), dropped.clone())));
    go(&audio, 0, 1_000);

    assert!(!audio.disable(true), "a callback runs: wait for it");
    assert!(!audio.collect(false));
    assert!(dropped.lock().unwrap().is_none());
    let before = fake.ticks().0;
    assert!(!go(&audio, 0, 1_000), "this callback installs None");
    assert_eq!(fake.ticks().0, before, "and makes no tick");
    assert!(dropped.lock().unwrap().is_none(), "not on the audio thread");
    assert!(audio.collect(false));
    assert_eq!(*dropped.lock().unwrap(), Some(std::thread::current().id()));
}

#[test]
fn a_disable_while_no_callback_runs_is_destroyed_once_collect_is_told_so_and_a_late_callback_is_harmless(
) {
    let fake = FakeLink::new(120.0);
    let audio = LinkAudio::default();
    let dropped = Arc::new(Mutex::new(None));
    audio.enable(Box::new(DropWatch(fake.clone(), dropped.clone())));
    go(&audio, 0, 1_000);

    // The device stalled: `has_stream` was true, so the destroy was left to the callback.
    assert!(!audio.disable(true));
    assert!(!audio.collect(false), "a callback may still run: wait");
    assert!(dropped.lock().unwrap().is_none());
    audio.collect(true);
    assert_eq!(
        *dropped.lock().unwrap(),
        Some(std::thread::current().id()),
        "no callback runs: destroyed here, through the claim"
    );
    // The callback comes back: nothing to tick, it installs `None` and the disable completes.
    let before = fake.ticks().0;
    assert!(!go(&audio, 0, 1_000));
    assert_eq!(fake.ticks().0, before);
    assert!(audio.collect(false));
}

#[test]
fn a_running_callback_thread_never_drops_the_session() {
    let audio = Arc::new(LinkAudio::default());
    let dropped = Arc::new(Mutex::new(None));
    audio.enable(Box::new(DropWatch(FakeLink::new(120.0), dropped.clone())));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let callback = {
        let (audio, stop) = (audio.clone(), stop.clone());
        std::thread::spawn(move || {
            go(&audio, 0, 1_000);
            let _ = started_tx.send(());
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                go(&audio, 0, 1_000);
            }
            std::thread::current().id()
        })
    };
    // A loaded machine may not schedule the thread for a while; disable only once it ran.
    started_rx.recv().expect("the callback thread runs");
    audio.disable(true);
    let start = std::time::Instant::now();
    while !audio.collect(false) {
        assert!(start.elapsed().as_secs() < 60, "the callback installs None");
        std::thread::yield_now();
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let callback_id = callback.join().unwrap();
    let dropped_on = dropped.lock().unwrap().unwrap();
    assert_eq!(dropped_on, std::thread::current().id());
    assert_ne!(dropped_on, callback_id);
}

#[test]
fn disabling_with_no_callback_destroys_the_session_at_once() {
    let fake = FakeLink::new(120.0);
    let audio = LinkAudio::default();
    let dropped = Arc::new(Mutex::new(None));
    audio.enable(Box::new(DropWatch(fake.clone(), dropped.clone())));
    assert!(audio.disable(false));
    assert_eq!(*dropped.lock().unwrap(), Some(std::thread::current().id()));
    assert!(!go(&audio, 0, 1_000));
    assert_eq!(fake.ticks().0, 0);
}

#[test]
fn a_second_enable_after_a_disable_is_installed() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    go(&audio, 0, 1_000);
    audio.disable(true);
    go(&audio, 0, 1_000);
    audio.enable(Box::new(fake.clone()));
    go(&audio, 0, 1_000);
    audio.collect(false);
    assert!(go(&audio, 0, 1_000), "the new session ticks");
}

#[test]
fn a_tick_allocates_nothing() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    go(&audio, 0, 1_000);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
        alloc_counter::thread_realloc_count(),
    );
    let mut now = clock(1_000);
    for i in 0..1000 {
        if i % 100 == 0 {
            audio.request_tempo(100.0 + f64::from(i));
        }
        assert!(audio.tick(10_000_000_000, 0, || None, &mut now));
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
        alloc_counter::thread_realloc_count(),
    );
    assert_eq!(before, after);
}

#[test]
fn a_clock_gap_over_fifty_microseconds_drops_the_stamp() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    assert!(go(&audio, 0, 10_000), "a 10 us gap is kept");
    let kept = audio.reading().unwrap();
    fake.advance_us(1_000);
    assert!(!go(&audio, 0, 60_000), "a 60 us gap is dropped");
    assert_eq!(audio.reading().unwrap(), kept, "the old stamp stands");
    assert_eq!(fake.ticks().0, 2, "the tick itself ran");
}

#[test]
fn a_request_applied_in_a_dropped_tick_is_echoed_by_the_next_stamp() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    audio.request_tempo(80.0);
    assert!(!go(&audio, 0, 60_000));
    assert!(go(&audio, 0, 1_000));
    assert_eq!(audio.reading().unwrap().epoch, 1);
    assert_eq!(fake.ticks().1, 1, "applied once");
}

#[test]
fn with_link_off_the_callback_makes_no_tick() {
    let fake = FakeLink::new(120.0);
    let audio = LinkAudio::default();
    for _ in 0..10 {
        assert!(!go(&audio, 0, 1_000));
    }
    audio.enable(Box::new(fake.clone()));
    audio.disable(false);
    for _ in 0..10 {
        assert!(!go(&audio, 0, 1_000));
    }
    assert_eq!(fake.ticks(), (0, 0));
    assert!(audio.reading().is_none());
}

/// A session that fails or panics on its first tick, then behaves.
struct Flaky(FakeLink, std::cell::Cell<u8>, bool);

impl LinkSession for Flaky {
    fn enable(&self, on: bool) -> Result<(), LinkError> {
        self.0.enable(on)
    }
    fn set_start_stop_sync(&self, on: bool) -> Result<(), LinkError> {
        self.0.set_start_stop_sync(on)
    }
    fn num_peers(&self) -> usize {
        self.0.num_peers()
    }
    fn audio_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        if self.1.get() == 0 {
            self.1.set(1);
            if self.2 {
                panic!("Link tick panicked");
            }
            return Err(LinkError("first tick fails"));
        }
        self.0.audio_tick(request)
    }
    fn app_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        self.0.app_tick(request)
    }
}

#[test]
fn the_whole_tick_runs_inside_the_owner_claim() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    go(&audio, 0, 1_000);
    let cell = audio.cell().unwrap();
    let free_reads = std::cell::RefCell::new(Vec::new());
    let mut t = 5_000_000;
    let reads = audio.tick(
        0,
        0,
        || None,
        || {
            t += 1_000;
            free_reads.borrow_mut().push(cell.with(|_| ()).is_some());
            t
        },
    );
    assert!(reads);
    assert_eq!(
        *free_reads.borrow(),
        [false, false],
        "both clock reads hold the claim"
    );
}

#[test]
fn a_callback_that_fails_the_claim_writes_nothing_and_keeps_the_epoch() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    go(&audio, 0, 1_000);
    let before = audio.reading().unwrap();
    audio.request_tempo(70.0);
    let cell = audio.cell().unwrap();
    let ticked = cell.with(|_| go(&audio, 0, 1_000)).unwrap();
    assert!(!ticked);
    assert_eq!(audio.reading().unwrap(), before);
    assert_eq!(fake.ticks().0, 1);
}

#[test]
fn a_request_that_met_a_held_claim_is_applied_once_by_the_next_tick() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    go(&audio, 0, 1_000);
    audio.request_tempo(70.0);
    let cell = audio.cell().unwrap();
    assert!(!cell.with(|_| go(&audio, 0, 1_000)).unwrap());
    assert!(go(&audio, 0, 1_000));
    let reading = audio.reading().unwrap();
    assert_eq!((reading.epoch, reading.stamp.tempo_bpm), (1, 70.0));
    go(&audio, 0, 1_000);
    assert_eq!(fake.ticks().1, 1, "applied once");
}

#[test]
fn a_tick_that_errs_keeps_the_request_for_the_next_one() {
    let fake = FakeLink::new(120.0);
    let audio = LinkAudio::default();
    audio.set_quantum(4.0);
    audio.enable(Box::new(Flaky(fake.clone(), Default::default(), false)));
    audio.request_tempo(70.0);
    assert!(!go(&audio, 0, 1_000));
    assert!(go(&audio, 0, 1_000));
    let reading = audio.reading().unwrap();
    assert_eq!((reading.epoch, reading.stamp.tempo_bpm), (1, 70.0));
    assert_eq!(fake.ticks().1, 1);
}

#[test]
fn a_panic_in_the_tick_releases_the_claim_and_keeps_the_request() {
    let fake = FakeLink::new(120.0);
    let audio = LinkAudio::default();
    audio.set_quantum(4.0);
    audio.enable(Box::new(Flaky(fake.clone(), Default::default(), true)));
    audio.request_tempo(70.0);
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| go(&audio, 0, 1_000)));
    assert!(caught.is_err());
    assert!(
        audio.cell().unwrap().with(|_| ()).is_some(),
        "the claim is free again"
    );
    assert!(go(&audio, 0, 1_000));
    assert_eq!(audio.reading().unwrap().stamp.tempo_bpm, 70.0);
}

#[test]
fn an_enable_a_stalled_callback_left_unraised_is_picked_up_after_collect() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    go(&audio, 0, 1_000);
    audio.disable(true);
    go(&audio, 0, 1_000); // installs None, active goes down
    audio.enable(Box::new(fake.clone()));
    audio.clear_active(); // the old callback's late store
    assert!(
        !go(&audio, 0, 1_000),
        "a callback now never looks at the offer"
    );
    assert!(!audio.collect(false), "a session is published again");
    go(&audio, 0, 1_000); // installs B
    assert!(
        go(&audio, 0, 1_000),
        "the next callback ticks the new session"
    );
}

#[test]
fn there_is_no_reading_before_the_first_tick_or_right_after_a_re_enable() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    assert!(audio.reading().is_none(), "before the first tick");
    go(&audio, 0, 1_000);
    assert!(audio.reading().is_some());
    audio.disable(true);
    assert!(audio.reading().is_none(), "disabled");
    go(&audio, 0, 1_000);
    audio.enable(Box::new(fake.clone()));
    assert!(audio.reading().is_none(), "the old session's stamp is gone");
    go(&audio, 0, 1_000);
    go(&audio, 0, 1_000);
    assert!(audio.reading().is_some(), "the new session ticked");
}

#[test]
fn the_request_latency_is_what_is_left_of_the_heard_time_after_the_time_spent() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    // Heard 10 ms after the first clock read (1_001_000 ns): at_us - link_now_us is 10 ms.
    assert!(audio.tick(1_001_000 + 10_000_000, 0, || None, clock(1_000)));
    let stamp = audio.reading().unwrap().stamp;
    assert_eq!(stamp.at_us - stamp.link_now_us, 10_000);
    // The same heard instant read 4 ms later leaves 6 ms.
    assert!(audio.tick(1_001_000 + 10_000_000, 0, || None, {
        let mut t = 1_001_000 + 4_000_000 - 1_000;
        move || {
            t += 1_000;
            t
        }
    }));
    let stamp = audio.reading().unwrap().stamp;
    assert_eq!(stamp.at_us - stamp.link_now_us, 6_000);
}

#[test]
fn dropped_stamps_are_counted() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    go(&audio, 0, 1_000);
    assert_eq!(audio.dropped_stamps(), 0);
    go(&audio, 0, 60_000);
    go(&audio, 0, 60_000);
    assert_eq!(audio.dropped_stamps(), 2);
}

#[test]
fn a_disable_a_stalled_callback_prevented_is_finished_by_collect() {
    let fake = FakeLink::new(120.0);
    let audio = LinkAudio::default();
    let dropped = Arc::new(Mutex::new(None));
    audio.enable(Box::new(DropWatch(fake, dropped.clone())));
    let cell = audio.cell().unwrap();
    let stuck = cell.with(|_| {
        assert!(!audio.disable(false), "the claim is held");
        assert!(!audio.collect(false), "still held");
    });
    assert!(stuck.is_some());
    assert!(dropped.lock().unwrap().is_none());
    drop(cell);
    assert!(audio.collect(false), "the claim is free: destroyed now");
    assert_eq!(*dropped.lock().unwrap(), Some(std::thread::current().id()));
}

#[test]
fn an_align_is_filled_from_the_block_applied_once_and_its_pair_arrives_with_its_number() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    fake.advance_us(3_000_000);
    let seq = audio.request_align();
    let block = BlockPlay {
        song_beat: 6.25,
        beats_played: 1.5,
    };
    assert!(go_playing(&audio, 0, 1_000, Some(block)));
    let reading = audio.reading().unwrap();
    assert_eq!(reading.align.seq, seq);
    assert_eq!(reading.align.link_beat, 6.25);
    assert_eq!(reading.align.beats_played, 1.5);
    assert!(
        (reading.stamp.beat - 6.25).abs() < 1e-9,
        "alone, Link's beat at the heard instant is the song's"
    );
    // Not taken again, and the pair stays until the next align.
    go_playing(
        &audio,
        0,
        1_000,
        Some(BlockPlay {
            song_beat: 9.0,
            beats_played: 4.0,
        }),
    );
    assert_eq!(fake.ticks().1, 1, "one tick carried the align");
    assert_eq!(audio.reading().unwrap().align, reading.align);
}

#[test]
fn an_align_met_by_a_block_that_does_not_play_is_put_back_and_taken_by_the_next_that_does() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    let seq = audio.request_align();
    audio.request_tempo(90.0);
    go(&audio, 0, 1_000);
    assert_eq!(audio.reading().unwrap().align.seq, 0, "nothing was aligned");
    assert_eq!(audio.reading().unwrap().stamp.tempo_bpm, 90.0);
    audio.request_tempo(80.0);
    go(&audio, 0, 1_000);
    assert!(
        audio.app_tick(clock(1_000)),
        "the GUI's tick has no block either"
    );
    assert_eq!(audio.reading().unwrap().align.seq, 0);
    assert_eq!(audio.reading().unwrap().stamp.tempo_bpm, 80.0);
    go_playing(
        &audio,
        0,
        1_000,
        Some(BlockPlay {
            song_beat: 3.0,
            beats_played: 0.0,
        }),
    );
    let reading = audio.reading().unwrap();
    assert_eq!(reading.align.seq, seq);
    assert!((reading.stamp.beat - 3.0).abs() < 1e-9);
}

#[test]
fn the_block_is_asked_only_when_an_align_is_taken_and_after_the_flag() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    let asked = std::cell::Cell::new(0);
    let tick = |audio: &LinkAudio| {
        audio.tick(
            1_001_000,
            0,
            || {
                asked.set(asked.get() + 1);
                Some(BlockPlay {
                    song_beat: 1.0,
                    beats_played: 0.0,
                })
            },
            clock(1_000),
        )
    };
    tick(&audio);
    assert_eq!(asked.get(), 0, "no align, no question");
    audio.request_tempo(100.0);
    tick(&audio);
    assert_eq!(asked.get(), 0);
    audio.request_align();
    tick(&audio);
    assert_eq!(asked.get(), 1);
}

/// A session that posts one more align in the middle of the tick, as the GUI does when it
/// seeks between the callback's flag swap and its read of the align number.
struct PostsMidTick(FakeLink, Arc<LinkAudio>, bool);

impl LinkSession for PostsMidTick {
    fn enable(&self, on: bool) -> Result<(), LinkError> {
        self.0.enable(on)
    }
    fn set_start_stop_sync(&self, on: bool) -> Result<(), LinkError> {
        self.0.set_start_stop_sync(on)
    }
    fn num_peers(&self) -> usize {
        self.0.num_peers()
    }
    fn audio_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        if !std::mem::replace(&mut self.2, true) {
            self.1.request_align();
        }
        self.0.audio_tick(request)
    }
    fn app_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        self.0.app_tick(request)
    }
}

#[test]
fn an_align_posted_mid_tick_is_published_under_the_newer_number_and_applied_again_next_tick() {
    let fake = FakeLink::new(120.0);
    let audio = Arc::new(LinkAudio::default());
    audio.set_quantum(4.0);
    audio.enable(Box::new(PostsMidTick(fake.clone(), audio.clone(), false)));
    audio.request_align();
    let first = BlockPlay {
        song_beat: 1.0,
        beats_played: 0.5,
    };
    let second = BlockPlay {
        song_beat: 9.0,
        beats_played: 1.0,
    };
    go_playing(&audio, 0, 1_000, Some(first));
    let a = audio.reading().unwrap().align;
    assert_eq!(
        (a.seq, a.link_beat),
        (2, 1.0),
        "the first pair under the second number"
    );
    go_playing(&audio, 0, 1_000, Some(second));
    let b = audio.reading().unwrap().align;
    assert_eq!((b.seq, b.link_beat, b.beats_played), (2, 9.0, 1.0));
    assert_ne!(
        a, b,
        "one number, two pairs: the reader must compare the pair"
    );
}

/// One tick of a block that does not play, with a callback period of 5 ms.
fn go_stopped_with_period(audio: &LinkAudio) -> bool {
    audio.tick(1_001_000, 5_000_000, || None, clock(1_000))
}

#[test]
fn a_launch_is_applied_once_by_a_block_that_does_not_play_under_its_number_and_margin() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    let seq = audio.request_launch(7.5);
    assert!(go_stopped_with_period(&audio));
    let reading = audio.reading().unwrap();
    assert_eq!(reading.align.seq, seq);
    assert_eq!(reading.align.link_beat, 7.5);
    assert_eq!(reading.align.beats_played, 0.0);
    // Evaluated two periods and 20 ms after the block is heard.
    assert_eq!(reading.stamp.at_us - reading.stamp.link_now_us, 30_000);
    go_stopped_with_period(&audio);
    assert_eq!(fake.ticks().1, 1, "one tick carried the launch");
    assert_eq!(audio.reading().unwrap().align, reading.align);
}

#[test]
fn a_launch_and_a_tempo_request_in_one_tick_both_go_out() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    audio.request_tempo(90.0);
    let seq = audio.request_launch(3.0);
    go_stopped_with_period(&audio);
    let reading = audio.reading().unwrap();
    assert_eq!(reading.stamp.tempo_bpm, 90.0);
    assert_eq!(reading.align.seq, seq);
    assert_eq!(fake.ticks().1, 1);
}

#[test]
fn a_launch_overtaken_by_a_plain_align_leaves_the_newer_one_in_force() {
    let fake = FakeLink::new(120.0);
    let audio = installed(&fake);
    audio.request_launch(7.5);
    let seq = audio.request_align();
    go_stopped_with_period(&audio);
    assert_eq!(
        audio.reading().unwrap().align.seq,
        0,
        "the align waits for a playing block"
    );
    go_playing(
        &audio,
        0,
        1_000,
        Some(BlockPlay {
            song_beat: 2.0,
            beats_played: 0.5,
        }),
    );
    let align = audio.reading().unwrap().align;
    assert_eq!(
        (align.seq, align.link_beat, align.beats_played),
        (seq, 2.0, 0.5)
    );
}
