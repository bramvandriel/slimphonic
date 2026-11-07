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
