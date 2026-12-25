//! The WASAPI capture without a device: blocks are handed to the callback's own code.

use super::*;
use crate::audio_input::{CaptureDevice, InputChannels};

const RATE: u32 = 48_000;

/// `samples` as cpal hands them to the callback.
fn data<T: SizedSample>(samples: &mut [T]) -> cpal::Data {
    // SAFETY: the pointer, length and format are the slice's own; every caller keeps it alive.
    unsafe { cpal::Data::from_parts(samples.as_mut_ptr().cast(), samples.len(), T::FORMAT) }
}

#[test]
fn a_device_at_another_rate_is_refused_naming_both_rates() {
    assert_eq!(rate_refusal("Mic", 48_000, 48_000), None);
    assert_eq!(
        rate_refusal("Mic", 44_100, 48_000).as_deref(),
        Some(
            "Mic runs at 44100 Hz and Slimphonic at 48000 Hz. Set the device to 48000 Hz in \
             Windows, or pick 44100 Hz under Settings > Audio… > Sample Rate."
        )
    );
}

#[test]
fn every_format_a_device_can_run_in_becomes_f32() {
    fn check<T: SizedSample>(mut low_zero_half: [T; 3]) {
        let mut out = vec![9.0];
        to_f32(&data(&mut low_zero_half), &mut out);
        assert_eq!(out, [-1.0, 0.0, 0.5], "{:?}", T::FORMAT);
    }
    check([0u8, 128, 192]);
    check([i16::MIN, 0, 1 << 14]);
    check([-(1 << 23), 0, 1 << 22].map(|v| cpal::I24::new(v).unwrap()));
    check([i32::MIN, 0, 1 << 30]);
    check([i64::MIN, 0, 1 << 62]);
    check([-1.0f32, 0.0, 0.5]);
    check([-1.0f64, 0.0, 0.5]);
}

#[test]
fn blocks_reach_the_taps_on_a_rising_clock_less_the_latency() {
    const FRAMES: u64 = 480;
    let block = Duration::from_millis(10);
    let (device, producer) = CaptureDevice::new(RATE, 2, BLOCK_FRAMES);
    let tap = device.test_tap(InputChannels::Stereo(0, 1), 1 << 14);
    tap.begin_take(0);
    let mut feed = CaptureFeed::new(producer, RATE, 2);
    let start_ns = 1_000_000_000;
    for n in 1..=3 {
        // Handed over 3 ms after its last frame was captured.
        let read_done_ns = start_ns + n * block.as_nanos() as u64;
        feed.block(
            &data(&mut [0.5f32; 2 * FRAMES as usize]),
            read_done_ns,
            block + Duration::from_millis(3),
        );
        let clock = tap.clock();
        assert_eq!(clock.frames_captured, n * FRAMES);
        assert_eq!(clock.frame0_ns, Some(start_ns as i64 - 3_000_000));
    }
    let mut take = [0.0; 1 << 13];
    assert_eq!(tap.pop_take(&mut take), 3 * 2 * FRAMES as usize);
}

#[test]
fn the_latency_is_what_follows_the_block_and_an_invalid_stamp_gives_none() {
    for (since_capture_ms, latency_ms) in [(0, 0), (13, 3), (1_010, 1_000), (1_011, 0)] {
        let latency = latency_ns(Duration::from_millis(since_capture_ms), 480, RATE);
        assert_eq!(latency, latency_ms * 1_000_000, "{since_capture_ms} ms");
    }
}

#[test]
fn only_two_seconds_of_exact_zeros_in_a_row_are_reported() {
    let (device, producer) = CaptureDevice::new(RATE, 1, BLOCK_FRAMES);
    let tap = device.test_tap(InputChannels::Mono(0), 1 << 10);
    let mut feed = CaptureFeed::new(producer, RATE, 1);
    let mut told_after = |blocks: usize, level: f32| {
        for _ in 0..blocks {
            feed.block(&data(&mut [level; BLOCK_FRAMES]), 0, Duration::ZERO);
        }
        tap.take_silence_notice()
    };
    assert!(!told_after(199, 0.0), "10 ms short of two seconds");
    assert!(!told_after(1, 1e-9), "the faintest sound starts it over");
    assert!(!told_after(199, 0.0));
    assert!(told_after(1, 0.0));
}
