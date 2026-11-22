use crate::manifest::LoopPoints;
use crate::source::LoopedI16;
use resampling::{cubic_interpolate, PlaybackSource};

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

fn ramp(frames: usize) -> Vec<i16> {
    (0..frames)
        .map(|i| ((i * 977) % 20_000) as i16 - 10_000)
        .collect()
}

fn looped(start: u64, end: u64) -> Option<LoopPoints> {
    Some(LoopPoints {
        start,
        end,
        seam_mismatch: 0.5,
    })
}

#[test]
fn a_note_without_a_loop_reads_silence_past_its_end_and_before_its_start() {
    let data = ramp(100);
    let source = LoopedI16::new(&data, 1, 0, None);
    assert_eq!(source.len(), 100);
    assert_ne!(source.read(99, None), 0.0);
    assert_eq!(source.read(100, None), 0.0);
    assert_eq!(source.read(5_000, None), 0.0);
    assert_eq!(source.read(-1, None), 0.0);
}

#[test]
fn a_looped_note_never_ends_and_wraps_into_its_loop() {
    let data = ramp(100);
    let source = LoopedI16::new(&data, 1, 0, looped(30, 100));
    assert_eq!(source.len(), i64::MAX as usize);
    assert_eq!(source.read(100, None), source.read(30, None));
    assert_eq!(source.read(100 + 70 * 5 + 12, None), source.read(42, None));
    assert_eq!(source.read(-3, None), 0.0);
}

#[test]
fn a_source_reads_its_own_channel_of_interleaved_data() {
    let data: Vec<i16> = (0..20).map(|i| i as i16 * 100).collect();
    let left = LoopedI16::new(&data, 2, 0, None);
    let right = LoopedI16::new(&data, 2, 1, None);
    assert_eq!(left.len(), 10);
    assert_eq!(left.read(3, None), 600.0 / 32768.0);
    assert_eq!(right.read(3, None), 700.0 / 32768.0);
}

#[test]
fn cubic_reads_across_the_wrap_equal_reads_of_the_same_signal_unrolled() {
    let data = ramp(1000);
    let (start, end) = (250usize, 1000usize);
    let source = LoopedI16::new(&data, 1, 0, looped(start as u64, end as u64));
    let unrolled: Vec<f32> = (0..end + 3 * (end - start))
        .map(|i| {
            let frame = if i < end {
                i
            } else {
                start + (i - start) % (end - start)
            };
            f32::from(data[frame]) / 32768.0
        })
        .collect();
    let mut pos = (end - 6) as f64;
    while pos < (end + 2 * (end - start)) as f64 {
        let a = cubic_interpolate(&source, pos, None);
        let b = cubic_interpolate(unrolled.as_slice(), pos, None);
        assert!((a - b).abs() <= 1.0 / 32768.0, "at {pos}: {a} vs {b}");
        pos += 0.37;
    }
}

#[test]
fn a_read_allocates_nothing() {
    let data = ramp(1000);
    let source = LoopedI16::new(&data, 1, 0, looped(100, 900));
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    let mut sum = 0.0f32;
    let mut pos = 800.0f64;
    for _ in 0..4096 {
        sum += cubic_interpolate(&source, pos, None);
        pos += 1.0594;
    }
    assert_eq!(events(), before);
    assert!(sum.is_finite());
}
