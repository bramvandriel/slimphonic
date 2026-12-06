use super::*;

/// A block's pre and post samples land as pairs and read back over
/// the same span, however many blocks came before.
#[test]
fn pre_and_post_read_back_aligned() {
    let tap = SpectrumTap::new(TapLayout::Mono);
    for block in 0..3u32 {
        let pre: Vec<f32> = (0..8).map(|i| (block * 8 + i) as f32).collect();
        let post: Vec<f32> = pre.iter().map(|v| v + 1000.0).collect();
        tap.capture_pre(&pre, 1);
        tap.push_post(&post, 1);
    }
    let mut pre = [0.0f32; 12];
    let mut post = [0.0f32; 12];
    assert_eq!(tap.copy_latest(&mut pre, &mut post), 12);
    for i in 0..12 {
        assert_eq!(pre[i], (12 + i) as f32, "pre[{i}]");
        assert_eq!(post[i], pre[i] + 1000.0, "post[{i}] pairs with pre[{i}]");
    }
}

fn interleaved(frames: usize, channels: usize, value: impl Fn(usize, usize) -> f32) -> Vec<f32> {
    (0..frames)
        .flat_map(|f| (0..channels).map(move |c| (f, c)))
        .map(|(f, c)| value(f, c))
        .collect()
}

/// A Stereo tap has four lanes, so the old "three or more lanes" rule
/// would have written its post R lane with the sidechain.
#[test]
fn capture_sidechain_writes_only_a_sidechain_tap() {
    let tap = SpectrumTap::new(TapLayout::Stereo);
    let block = interleaved(8, 2, |f, c| (f * 2 + c) as f32 + 1.0);
    tap.capture_pre(&block, 2);
    tap.capture_sidechain(Some(&[99.0; 16]), 8, 2);
    tap.push_post(&block, 2);
    assert!(!tap.sidechain_connected());
    let slice = tap.read_since(0, 8);
    let stereo = slice.stereo.unwrap();
    assert_eq!(
        stereo.right,
        (0..8).map(|f| (f * 2 + 2) as f32).collect::<Vec<_>>()
    );
}

/// Mono and Sidechain taps give the mean of all channels as before; a
/// Stereo tap's accessor is `(L + R) / 2`, the same f32 operations on
/// a stereo buffer, and a one-channel buffer reads as itself.
#[test]
fn every_mono_reader_sees_todays_values() {
    let (frames, channels) = (64, 2);
    let block = interleaved(frames, channels, |f, c| {
        (f as f32 * 0.37 + c as f32 * 1.1).sin() * 0.3 + 1e-4
    });
    let old: Vec<f32> = block
        .chunks_exact(channels)
        .map(|fr| fr.iter().sum::<f32>() / channels as f32)
        .collect();
    for layout in [TapLayout::Mono, TapLayout::Sidechain, TapLayout::Stereo] {
        let tap = SpectrumTap::new(layout);
        tap.capture_pre(&block, channels);
        tap.push_post(&block, channels);
        let slice = tap.read_since(0, frames);
        let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&slice.pre), bits(&old), "{layout:?} pre");
        assert_eq!(bits(&slice.post), bits(&old), "{layout:?} post");
    }
    let one: Vec<f32> = (0..frames).map(|f| (f as f32 * 0.21).sin() * 0.7).collect();
    let tap = SpectrumTap::new(TapLayout::Stereo);
    tap.capture_pre(&one, 1);
    tap.push_post(&one, 1);
    let slice = tap.read_since(0, frames);
    assert_eq!(slice.post, one, "a mono buffer fills both lanes");
    assert!(slice.stereo.unwrap().mono_source);
}

/// The mid/side reader gives `(L + R) / 2` and `(L - R) / 2` of what was captured, the
/// mono pair exactly as `copy_latest`, and a mono buffer has no side.
#[test]
fn the_mid_side_reader_matches_the_captured_channels_and_the_mono_reader() {
    let (frames, channels) = (64, 2);
    let pre = interleaved(frames, channels, |f, c| (f as f32 * 0.37 + c as f32).sin());
    let post = interleaved(frames, channels, |f, c| (f as f32 * 0.11 - c as f32).cos());
    let tap = SpectrumTap::new(TapLayout::Stereo);
    tap.capture_pre(&pre, channels);
    tap.push_post(&post, channels);
    let [mut mid_pre, mut mid_post, mut side_pre, mut side_post] = [[0.0f32; 48]; 4];
    let allocs = alloc_counter::thread_alloc_count();
    let n = tap.copy_latest_mid_side(
        Some(&mut mid_pre),
        Some(&mut mid_post),
        Some(&mut side_pre),
        Some(&mut side_post),
    );
    assert_eq!(
        alloc_counter::thread_alloc_count(),
        allocs,
        "a read allocates nothing"
    );
    assert_eq!(n, 48);
    let (mut mono_pre, mut mono_post) = ([0.0f32; 48], [0.0f32; 48]);
    tap.copy_latest(&mut mono_pre, &mut mono_post);
    let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&mid_pre), bits(&mono_pre), "copy_latest is unchanged");
    assert_eq!(bits(&mid_post), bits(&mono_post));
    for i in 0..48 {
        let at = (frames - 48 + i) * channels;
        assert_eq!(side_pre[i], (pre[at] - pre[at + 1]) / 2.0, "pre side {i}");
        assert_eq!(
            side_post[i],
            (post[at] - post[at + 1]) / 2.0,
            "post side {i}"
        );
    }
    let tap = SpectrumTap::new(TapLayout::Stereo);
    let one: Vec<f32> = (0..frames).map(|f| (f as f32 * 0.21).sin()).collect();
    tap.capture_pre(&one, 1);
    tap.push_post(&one, 1);
    tap.copy_latest_mid_side(
        Some(&mut mid_pre),
        Some(&mut mid_post),
        Some(&mut side_pre),
        Some(&mut side_post),
    );
    assert!(side_pre.iter().chain(&side_post).all(|&v| v == 0.0));
}

/// An output left `None` is not read: the others still come back whole.
#[test]
fn the_mid_side_reader_skips_outputs_it_is_not_given() {
    let tap = SpectrumTap::new(TapLayout::Stereo);
    let block = interleaved(64, 2, |f, c| (f as f32 * 0.3 + c as f32).sin());
    tap.capture_pre(&block, 2);
    tap.push_post(&block, 2);
    let mut post = [0.0f32; 16];
    assert_eq!(
        tap.copy_latest_mid_side(None, Some(&mut post), None, None),
        16
    );
    assert!(post.iter().any(|&v| v != 0.0));
    let mut side = [0.0f32; 16];
    assert_eq!(
        tap.copy_latest_mid_side(None, Some(&mut post), None, Some(&mut side)),
        16
    );
    assert!(side.iter().any(|&v| v != 0.0));
}

/// The capture loop and the transfer allocate nothing on the audio side.
#[test]
fn a_stereo_capture_allocates_nothing() {
    let tap = SpectrumTap::new(TapLayout::Stereo);
    let block = vec![0.25f32; 512 * 2];
    let before = alloc_counter::thread_alloc_count();
    for _ in 0..4 {
        tap.capture_pre(&block, 2);
        tap.capture_sidechain(None, 512, 2);
        tap.push_post(&block, 2);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), before);
}

/// Cost of the audio-side capture per 512-frame block, panel closed (the
/// transfer ring full: nothing drains it) and open (drained every block).
/// `cargo test --release spectrum_tap_bench -- --ignored --nocapture`
#[test]
#[ignore = "benchmark"]
fn spectrum_tap_bench_four_lanes() {
    let block = vec![0.25f32; 512 * 2];
    for (name, open) in [("closed", false), ("open", true)] {
        let tap = SpectrumTap::new(TapLayout::Stereo);
        let start = std::time::Instant::now();
        let n = 20_000;
        for _ in 0..n {
            tap.capture_pre(&block, 2);
            tap.push_post(&block, 2);
            if open {
                tap.read_since(0, 0);
            }
        }
        println!(
            "stereo tap, panel {name}: {:.0} ns per block",
            start.elapsed().as_nanos() as f64 / n as f64
        );
    }
}

/// `read_since` stamps the newest frame with the audio side's own
/// `frames_pushed`, and returns only the frames after `since`.
#[test]
fn frames_carry_the_audio_threads_stamp() {
    let tap = SpectrumTap::new(TapLayout::Sidechain);
    let block: Vec<f32> = (0..64).map(|i| i as f32).collect();
    tap.capture_pre(&block, 1);
    tap.push_post(&block, 1);
    assert_eq!(tap.frames_pushed(), 64);
    tap.capture_pre(&block, 1);
    tap.push_post(&block, 1);
    assert_eq!(tap.frames_pushed(), 128);
    let all = tap.read_since(0, 1000);
    assert_eq!((all.pre.len(), all.newest_stamp), (128, 128));
    let newest = tap.read_since(100, 1000);
    assert_eq!((newest.post.len(), newest.newest_stamp), (28, 128));
    assert_eq!(newest.post[0], 36.0, "frame 101 is block 2's 37th");
    assert!(tap.read_since(128, 1000).pre.is_empty());
}

/// Blocks the full transfer ring refuses still count in the stamp, so
/// the frames after the gap keep their true stamps, and the frames
/// before it are not offered as one run with them.
#[test]
fn a_refused_block_shows_as_a_gap_in_the_stamps() {
    let tap = SpectrumTap::new(TapLayout::Mono);
    let block = vec![1.0f32; 512];
    let blocks = SPECTRUM_TRANSFER_PAIRS / 512 + 3;
    for _ in 0..blocks {
        tap.capture_pre(&block, 1);
        tap.push_post(&block, 1);
    }
    assert_eq!(tap.frames_pushed(), (blocks * 512) as u64);
    let slice = tap.read_since(0, 100_000);
    assert_eq!(slice.newest_stamp, (blocks * 512) as u64);
    assert!(
        slice.pre.is_empty(),
        "the run across the gap is not offered"
    );
    let after = vec![2.0f32; 100];
    tap.capture_pre(&after, 1);
    tap.push_post(&after, 1);
    let slice = tap.read_since(0, 100_000);
    assert_eq!(slice.newest_stamp, (blocks * 512 + 100) as u64);
    assert_eq!(slice.post, after);
}
