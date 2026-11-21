//! The Link tick inside `EngineProcess::process`: one per callback, none without a heard time.

use super::*;
use crate::link_sync::FakeLink;

fn callbacks(shared: &Arc<EngineShared>, n: usize) {
    let format = StreamFormat {
        sample_rate: 48_000,
        out_channels: 2,
        rates: vec![48_000],
        rate_fixed_by_server: false,
    };
    let mut process = EngineProcess::new(shared.clone(), &format);
    let mut output = vec![0.0f32; 256 * 2];
    for i in 0..n {
        let mut block = DuplexBlock {
            output: &mut output,
            out_channels: 2,
            frames: 256,
            sample_rate: 48_000,
            first_frame: i as u64 * 256,
            callback_ns: 1_000_000 + i as u64 * 5_333_333,
            output_latency_ns: 10_000_000,
            device_buffer_frames: 256,
            deadline_ns: None,
            capture_ns: 0,
            extra_outputs: crate::audio_backend::ExtraOutputs::empty(),
        };
        crate::lock::as_audio_thread(|| process.process(&mut block));
    }
}

fn shared_with_link(fake: &FakeLink) -> Arc<EngineShared> {
    let shared = Arc::new(EngineShared::new(1));
    shared.link.set_quantum(4.0);
    shared.link.enable(Box::new(fake.clone()));
    shared
}

#[test]
fn each_callback_makes_one_link_tick_at_the_heard_time() {
    let fake = FakeLink::new(120.0);
    let shared = shared_with_link(&fake);
    callbacks(&shared, 5);
    assert_eq!(fake.ticks().0, 5);
    // 10 ms of output latency: the reading is evaluated 10 ms ahead of Link's clock.
    let stamp = shared.link.reading().unwrap().stamp;
    assert_eq!(stamp.at_us - stamp.link_now_us, 10_000);
}

#[test]
fn a_render_and_a_freewheeling_callback_make_no_link_tick() {
    use crate::audio_backend::StreamEvents;
    let fake = FakeLink::new(120.0);
    let shared = shared_with_link(&fake);
    shared.freewheel(true);
    callbacks(&shared, 3);
    assert_eq!(fake.ticks().0, 0, "freewheeling");
    shared.freewheel(false);
    shared.render.enter_with_taps(&[], 64);
    callbacks(&shared, 3);
    assert_eq!(fake.ticks().0, 0, "rendering");
}

#[test]
fn with_link_off_a_callback_makes_no_link_tick() {
    let shared = Arc::new(EngineShared::new(1));
    callbacks(&shared, 3);
    assert!(shared.link.reading().is_some_and(|r| r.epoch == 0));
}
