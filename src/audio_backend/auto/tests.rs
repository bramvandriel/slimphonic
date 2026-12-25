use super::*;
use crate::audio_backend::fake::{CountingEvents, FakeBackend, FakeDriver, FakeInputBackend};
use crate::audio_backend::FrameClock;
use crate::audio_backend::{Process, StreamEvents, StreamFormat};

/// A backend whose device listing fails, as a missing sound server does.
struct Missing;

impl AudioBackend for Missing {
    fn name(&self) -> &'static str {
        "missing"
    }
    fn devices(&self) -> Result<Vec<DeviceInfo>, String> {
        Err("no server".to_string())
    }
    fn open(
        &mut self,
        _: StreamRequest,
        _: StreamCallbacks,
    ) -> Result<Box<dyn AudioStream>, String> {
        Err("no server".to_string())
    }
    fn startup_buffer(&self) -> Option<u32> {
        None
    }
    fn inputs(&self) -> Option<Arc<dyn AudioInputBackend>> {
        None
    }
}

struct Silent;
impl Process for Silent {
    fn process(&mut self, _: &mut crate::audio_backend::DuplexBlock) {}
}

fn callbacks() -> StreamCallbacks {
    StreamCallbacks {
        make_process: Box::new(|_: &StreamFormat| Box::new(Silent) as Box<dyn Process>),
        events: Arc::new(CountingEvents::default()) as Arc<dyn StreamEvents>,
        clock: Arc::new(FrameClock::default()),
    }
}

fn request() -> StreamRequest {
    StreamRequest {
        sample_rate: 48_000,
        buffer_frames: None,
    }
}

/// Two fakes, the second with inputs so `inputs()` tells them apart.
fn two() -> (AutoBackend, FakeDriver, FakeDriver) {
    let (first, d1) = FakeBackend::new((44_100, 48_000));
    let (second, d2) =
        FakeBackend::with_capture_inputs((44_100, 48_000), FakeInputBackend::new(&[("mic", 1)]));
    (
        AutoBackend::new(
            vec![
                Box::new(first.named("first")),
                Box::new(second.named("second")),
            ],
            None,
        ),
        d1,
        d2,
    )
}

#[test]
fn the_first_candidate_that_opens_is_selected() {
    let (mut auto, d1, d2) = two();
    let _stream = auto.open(request(), callbacks()).unwrap();
    assert!(d1.has_stream() && !d2.has_stream());
    assert!(auto.report().attempts.is_empty());
}

#[test]
fn a_failed_open_of_the_selected_backend_advances_once_and_stays() {
    let (mut auto, d1, d2) = two();
    assert!(auto.inputs().is_none(), "the first has no inputs");
    d1.fail_next_open("busy");
    assert_eq!(auto.open(request(), callbacks()).err().unwrap(), "busy");
    let stream = auto.open(request(), callbacks()).unwrap();
    assert!(d2.has_stream() && !d1.has_stream());
    assert_eq!(d1.requests().len(), 1, "the first is not tried again");
    assert!(auto.inputs().is_some(), "inputs answer for the new one");
    assert_eq!(
        auto.report().attempts,
        vec![("first".into(), "busy".into())]
    );
    drop(stream);
    auto.open(request(), callbacks()).unwrap();
    assert_eq!(d1.requests().len(), 1);
    assert!(auto.devices().is_ok());
}

#[test]
fn retry_preferred_resets_the_selection() {
    let (mut auto, d1, d2) = two();
    d1.fail_next_open("busy");
    let _ = auto.open(request(), callbacks());
    auto.retry_preferred();
    assert!(auto.report().attempts.is_empty());
    let _stream = auto.open(request(), callbacks()).unwrap();
    assert!(d1.has_stream() && !d2.has_stream());
}

#[test]
fn devices_with_the_first_backend_missing_selects_the_second() {
    let (second, d2) = FakeBackend::new((44_100, 48_000));
    let mut auto = AutoBackend::new(vec![Box::new(Missing), Box::new(second)], None);
    assert!(auto.devices().is_ok());
    assert_eq!(auto.name(), "fake");
    let _stream = auto.open(request(), callbacks()).unwrap();
    assert!(d2.has_stream());
}

#[test]
fn the_selection_survives_the_first_backends_return() {
    let (second, d2) = FakeBackend::new((44_100, 48_000));
    let mut auto = AutoBackend::new(vec![Box::new(Missing), Box::new(second)], None);
    auto.devices().unwrap();
    // The first would answer now; the selection stays where it is.
    for _ in 0..3 {
        assert_eq!(auto.name(), "fake");
        assert!(auto.devices().is_ok());
    }
    let _stream = auto.open(request(), callbacks()).unwrap();
    assert!(d2.has_stream());
}

#[test]
fn the_first_cpal_request_stays_512() {
    let (backend, _driver) = FakeBackend::new((44_100, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    assert_eq!(engine.buffer_size_frames, Some(512));
}

#[test]
fn the_engine_opens_on_the_next_candidate_when_the_first_cannot() {
    let (auto, d1, d2) = two();
    d1.fail_next_open("busy");
    let engine = crate::audio::AudioEngine::with_backend(Box::new(auto)).unwrap();
    assert!(d2.has_stream() && !d1.has_stream());
    assert_eq!(engine.backend_report().attempts.len(), 1);
}

#[test]
fn only_pins_the_named_candidate_and_never_falls_back() {
    let (auto, d1, d2) = two();
    let mut auto = auto.with_policy(BackendPolicy::Only("second"));
    let _stream = auto.open(request(), callbacks()).unwrap();
    assert!(d2.has_stream() && !d1.has_stream());
    drop(_stream);
    d2.fail_next_open("busy");
    assert_eq!(auto.open(request(), callbacks()).err().unwrap(), "busy");
    assert_eq!(auto.name(), "second", "the pinned one stays selected");
    assert_eq!(auto.fallback_count(), 0);
    auto.open(request(), callbacks()).unwrap();
    assert!(d1.requests().is_empty(), "the other is never tried");
    assert_eq!(
        auto.set_policy(BackendPolicy::Only("nope")),
        Err("nope is not available".to_string())
    );
    assert_eq!(auto.policy(), BackendPolicy::Only("second"));
}

#[test]
fn auto_walks_auto_order_only() {
    let (auto, d1, d2) = two();
    let mut auto = auto.with_auto_order(vec![0]);
    d1.fail_next_open("busy");
    assert!(auto.open(request(), callbacks()).is_err());
    // The only auto candidate failed: the second is not in the order, so it is not used.
    assert_eq!(auto.name(), "first");
    let _stream = auto.open(request(), callbacks()).unwrap();
    assert!(d1.has_stream() && !d2.has_stream());
    assert_eq!(auto.report().preferred, "first");
}

#[test]
fn set_policy_reselects_on_the_next_open() {
    let (auto, d1, d2) = two();
    let mut auto = auto.with_auto_order(vec![0]);
    let stream = auto.open(request(), callbacks()).unwrap();
    drop(stream);
    auto.set_policy(BackendPolicy::Only("second")).unwrap();
    let stream = auto.open(request(), callbacks()).unwrap();
    assert!(d2.has_stream());
    drop(stream);
    auto.set_policy(BackendPolicy::Auto).unwrap();
    let _stream = auto.open(request(), callbacks()).unwrap();
    assert!(d1.has_stream());
    assert_eq!(auto.name(), "first");
}

#[test]
fn the_fallback_count_counts_each_advance() {
    let (mut auto, d1, _d2) = two();
    assert_eq!(auto.fallback_count(), 0);
    d1.fail_next_open("busy");
    let _ = auto.open(request(), callbacks());
    assert_eq!(auto.fallback_count(), 1);
    // The last candidate failing again advances nowhere.
    auto.retry_preferred();
    let mut auto = auto.with_unavailable("jack", "no libjack".to_string());
    assert_eq!(
        auto.report().attempts[0],
        ("jack".into(), "no libjack".into())
    );
    let _ = auto.open(request(), callbacks()).unwrap();
    // Missing first backend skipped while listing counts too.
    let (second, _d) = FakeBackend::new((44_100, 48_000));
    let auto = AutoBackend::new(vec![Box::new(Missing), Box::new(second)], None);
    auto.devices().unwrap();
    assert_eq!(auto.fallback_count(), 1);
    assert_eq!(
        auto.report().attempts,
        vec![("missing".into(), "no server".into())]
    );
}

#[test]
fn a_failed_switch_returns_to_the_backend_that_was_running() {
    let (mut auto, d1, d2) = two();
    d1.fail_next_open("busy");
    let _ = auto.open(request(), callbacks());
    let stream = auto.open(request(), callbacks()).unwrap();
    drop(stream);
    assert_eq!(auto.name(), "second", "running on the fallback");
    let running = auto.name();
    auto.set_policy(BackendPolicy::Only("first")).unwrap();
    d1.fail_next_open("still busy");
    assert!(auto.open(request(), callbacks()).is_err());
    auto.set_policy(BackendPolicy::Auto).unwrap();
    auto.reselect(running);
    assert_eq!(auto.name(), "second");
    let _stream = auto.open(request(), callbacks()).unwrap();
    assert!(d2.has_stream() && !d1.has_stream());
    assert_eq!(d1.requests().len(), 2, "the first was not tried again");
}

#[test]
fn a_driver_is_opened_only_when_picked_at_its_saved_size() {
    crate::settings::with_temp_config_home(|| {
        crate::settings::save_driver_buffer("Alpha".to_string(), Some(256)).unwrap();
        let pinned = BackendPolicy::Only(BackendId::Driver.name());
        for policy in [BackendPolicy::Auto, pinned] {
            for (installed, picked, plays) in [
                (&["Alpha"][..], None, false),
                (&["Alpha"], Some("Alpha"), true),
                (&["Alpha"], Some("Gone"), false),
                (&[], None, false),
            ] {
                let (auto, driver, system) = FakeBackend::windows(installed, picked);
                let auto = Box::new(auto.with_policy(policy));
                let engine = crate::audio::AudioEngine::with_backend(auto).unwrap();
                assert_eq!(system.has_stream(), !plays, "{policy:?}, {picked:?}");
                let opened: Vec<_> = (driver.requests().iter())
                    .map(|r| (r.sample_rate, r.buffer_frames))
                    .collect();
                let own = if plays { vec![(0, Some(256))] } else { vec![] };
                assert_eq!(opened, own, "{policy:?}, {picked:?}");
                assert_eq!(engine.picked_driver().as_deref(), picked, "kept");
            }
        }
    });
}

#[test]
fn a_refused_pick_keeps_what_played() {
    crate::settings::with_temp_config_home(|| {
        for (old, frames) in [(None, 512), (Some("Alpha"), 1_024)] {
            let (auto, driver, system) = FakeBackend::windows(&["Alpha", "Beta"], old);
            let mut engine = crate::audio::AudioEngine::with_backend(Box::new(auto)).unwrap();
            engine.set_buffer_size(Some(frames)).unwrap();
            driver.fail_next_open("too slow");
            let refused = engine.pick_driver(Some("Beta".to_string()), None);
            let (cpal, again) = (BackendId::Cpal.name(), driver.clone());
            let still = old.unwrap_or(cpal);
            let said = format!("too slow Still playing through {still}.");
            assert_eq!(refused, Err(said));
            assert_eq!(engine.picked_driver().as_deref(), old);
            assert_eq!(engine.running_driver().as_deref(), old);
            assert_eq!(system.has_stream(), old.is_none());
            assert_eq!(engine.buffer_size_frames, Some(frames));
            assert_eq!(engine.driver_fallback(), None);
            if old.is_some() {
                driver.fail_next_open("not at this rate");
                assert!(engine.set_sample_rate(44_100).is_err());
                assert_eq!(engine.sample_rate, 48_000);
                assert_eq!(engine.running_driver().as_deref(), old, "at its old rate");
                system.on_open(move || again.fail_next_open("gone"));
                driver.fail_next_open("too slow");
                let refused = engine.pick_driver(Some("Beta".to_string()), None);
                let said = format!("too slow Fell back to {cpal}: gone");
                assert_eq!(refused, Err(said), "nor does the old one open again");
            }
        }
    });
}

#[test]
fn a_successful_open_clears_that_candidates_stale_attempts() {
    let (mut auto, d1, _d2) = two();
    d1.fail_next_open("busy");
    let _ = auto.open(request(), callbacks());
    assert_eq!(auto.report().attempts.len(), 1);
    auto.set_policy(BackendPolicy::Only("first")).unwrap();
    // A failed attempt recorded after the policy change, then a success on the same backend.
    d1.fail_next_open("busy again");
    assert!(auto.open(request(), callbacks()).is_err());
    assert_eq!(auto.report().attempts.len(), 1);
    let _stream = auto.open(request(), callbacks()).unwrap();
    assert!(auto.report().attempts.is_empty(), "{:?}", auto.report());
}
