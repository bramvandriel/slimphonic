//! The channel rule (`plugin_channels`), one test per row, plus an ignored benchmark against
//! the per-format loops it replaced.

use crate::plugin_channels::{
    add_pairs_to_stream, add_port_to_stream, port_to_stream, stream_to_port,
};

const FRAMES: usize = 4;

/// `FRAMES` frames of `channels` channels, each sample telling its frame and channel apart.
fn stream(channels: usize) -> Vec<f32> {
    (0..FRAMES * channels)
        .map(|i| (i / channels) as f32 + (i % channels) as f32 / 8.0)
        .collect()
}

/// A port of `channels` channels holding junk, so a test sees what was written.
fn port(channels: usize) -> Vec<Vec<f32>> {
    vec![vec![-7.0; FRAMES]; channels]
}

/// Channel `c` of an interleaved stream.
fn channel(stream: &[f32], channels: usize, c: usize) -> Vec<f32> {
    stream.iter().skip(c).step_by(channels).copied().collect()
}

#[test]
fn a_mono_port_hears_the_mean_of_left_and_right() {
    let input = stream(2);
    let mut mono = port(1);
    stream_to_port(&input, 2, &mut mono, FRAMES);
    let want: Vec<f32> = input.chunks(2).map(|f| (f[0] + f[1]) * 0.5).collect();
    assert_eq!(mono[0], want);
}

#[test]
fn a_mono_port_hears_a_mono_stream_as_it_is() {
    let input = stream(1);
    let mut mono = port(1);
    stream_to_port(&input, 1, &mut mono, FRAMES);
    assert_eq!(mono[0], input);
}

#[test]
fn a_mono_port_hears_only_channels_zero_and_one_of_a_wider_stream() {
    let input = stream(4);
    let mut mono = port(1);
    stream_to_port(&input, 4, &mut mono, FRAMES);
    let want: Vec<f32> = input.chunks(4).map(|f| (f[0] + f[1]) * 0.5).collect();
    assert_eq!(mono[0], want);
}

#[test]
fn a_stereo_port_takes_the_stream_channel_for_channel() {
    let input = stream(2);
    let mut stereo = port(2);
    stream_to_port(&input, 2, &mut stereo, FRAMES);
    assert_eq!(stereo, [channel(&input, 2, 0), channel(&input, 2, 1)]);
}

#[test]
fn a_mono_stream_feeds_both_channels_of_a_stereo_port_from_the_same_frame() {
    let input = stream(1);
    let mut stereo = port(2);
    stream_to_port(&input, 1, &mut stereo, FRAMES);
    assert_eq!(stereo, [input.clone(), input]);
}

#[test]
fn a_four_channel_port_on_a_stereo_stream_gets_left_right_and_silence() {
    let input = stream(2);
    let mut quad = port(4);
    stream_to_port(&input, 2, &mut quad, FRAMES);
    let silence = vec![0.0; FRAMES];
    assert_eq!(
        quad,
        [
            channel(&input, 2, 0),
            channel(&input, 2, 1),
            silence.clone(),
            silence
        ]
    );
}

#[test]
fn a_four_channel_port_on_a_mono_stream_gets_it_twice_and_silence() {
    let input = stream(1);
    let mut quad = port(4);
    stream_to_port(&input, 1, &mut quad, FRAMES);
    let silence = vec![0.0; FRAMES];
    assert_eq!(quad, [input.clone(), input, silence.clone(), silence]);
}

#[test]
fn a_mono_port_out_goes_to_every_stream_channel() {
    let mono = vec![vec![0.25, 0.5, 0.75, 1.0]];
    let mut output = vec![-7.0; FRAMES * 3];
    port_to_stream(&mono, &mut output, 3, FRAMES);
    for c in 0..3 {
        assert_eq!(channel(&output, 3, c), mono[0], "channel {c}");
    }
}

#[test]
fn a_stereo_port_out_goes_channel_for_channel() {
    let stereo = vec![vec![0.25, 0.5, 0.75, 1.0], vec![-1.0, -0.5, 0.0, 0.5]];
    let mut output = vec![-7.0; FRAMES * 2];
    port_to_stream(&stereo, &mut output, 2, FRAMES);
    assert_eq!(
        [channel(&output, 2, 0), channel(&output, 2, 1)],
        [stereo[0].clone(), stereo[1].clone()]
    );
}

#[test]
fn a_mono_instrument_is_panned_the_same_in_clap_and_vst3() {
    // Both formats' instruments end in this one function; hard left leaves the right silent.
    let mono = vec![vec![0.5, -0.25, 1.0, 0.0]];
    let mut output = vec![0.0; 4 * 2];
    add_port_to_stream(&mono, &mut output, 2, 4, (0.75, 0.0));
    assert_eq!(channel(&output, 2, 0), [0.375, -0.1875, 0.75, 0.0]);
    assert_eq!(channel(&output, 2, 1), [0.0; 4]);
}

#[test]
fn a_mono_instrument_at_the_centre_gets_each_sides_own_gain() {
    let mono = vec![vec![0.5, 1.0]];
    let mut output = vec![1.0; 2 * 3];
    add_port_to_stream(&mono, &mut output, 3, 2, (0.5, 0.25));
    assert_eq!(
        channel(&output, 3, 0),
        [1.25, 1.5],
        "added to what the stream held"
    );
    assert_eq!(channel(&output, 3, 1), [1.125, 1.25]);
    assert_eq!(
        channel(&output, 3, 2),
        [1.1875, 1.375],
        "the mean at the mean gain"
    );
}

#[test]
fn a_stereo_instrument_adds_left_and_right_by_their_gains_and_ignores_extra_channels() {
    let three = vec![vec![1.0, 0.5], vec![-1.0, 0.5], vec![9.0, 9.0]];
    let mut output = vec![0.0; 2 * 2];
    add_port_to_stream(&three, &mut output, 2, 2, (0.5, 1.0));
    assert_eq!(output, [0.5, -1.0, 0.25, 0.5]);
    let mut again = vec![0.0; 2 * 2];
    add_pairs_to_stream(
        [(1.0, -1.0), (0.5, 0.5)].into_iter(),
        &mut again,
        2,
        (0.5, 1.0),
    );
    assert_eq!(again, output, "the pair form is the same rule");
}

#[test]
fn a_mono_instrument_on_a_mono_stream_adds_only_its_left_gain() {
    let mut output = vec![1.0; 2];
    add_port_to_stream(&[vec![0.5, 1.0]], &mut output, 1, 2, (0.5, 0.25));
    assert_eq!(output, [1.25, 1.5]);
}

#[test]
fn a_stereo_port_out_into_a_mono_stream_is_the_mean_of_left_and_right() {
    let stereo = vec![vec![0.25, 0.5, 0.75, 1.0], vec![-1.0, -0.5, 0.0, 0.5]];
    let mut output = vec![-7.0; FRAMES];
    port_to_stream(&stereo, &mut output, 1, FRAMES);
    assert_eq!(output, [-0.375, 0.0, 0.375, 0.75]);
}

#[test]
fn stream_channels_past_the_port_get_the_mean_of_its_left_and_right() {
    let three = vec![
        vec![0.25, 0.5, 0.75, 1.0],
        vec![-1.0, -0.5, 0.0, 0.5],
        vec![9.0, 9.0, 9.0, 9.0],
    ];
    let mut output = vec![-7.0; FRAMES * 4];
    port_to_stream(&three, &mut output, 4, FRAMES);
    assert_eq!(
        channel(&output, 4, 2),
        three[2],
        "the port's own third channel"
    );
    assert_eq!(
        channel(&output, 4, 3),
        [-0.375, 0.0, 0.375, 0.75],
        "past the port: the mean"
    );
}

#[test]
fn a_port_with_no_channels_leaves_the_stream_untouched() {
    let input = stream(2);
    let mut output = input.clone();
    port_to_stream(&[], &mut output, 2, FRAMES);
    assert_eq!(output, input);
}

/// The CLAP and LADSPA loops `plugin_channels` replaced (VST3's differed only off stereo), kept
/// here as the benchmark's baseline.
fn old_stream_to_port(buffer: &[f32], channels: usize, port: &mut [Vec<f32>], frames: usize) {
    let n_in = port.len();
    for (slot, buf) in port.iter_mut().enumerate() {
        for (frame, sample) in buf.iter_mut().enumerate().take(frames) {
            let base = frame * channels;
            *sample = if n_in >= 2 {
                if slot == 0 {
                    buffer[base]
                } else {
                    *buffer.get(base + 1).unwrap_or(&buffer[base])
                }
            } else {
                (0..channels).map(|c| buffer[base + c]).sum::<f32>() / channels as f32
            };
        }
    }
}

fn old_port_to_stream(port: &[Vec<f32>], buffer: &mut [f32], channels: usize, frames: usize) {
    for frame in 0..frames {
        let base = frame * channels;
        if port.len() >= 2 {
            buffer[base] = port[0][frame];
            if channels >= 2 {
                buffer[base + 1] = port[1][frame];
            }
            for c in 2..channels {
                buffer[base + c] = (port[0][frame] + port[1][frame]) * 0.5;
            }
        } else {
            for c in 0..channels {
                buffer[base + c] = port[0][frame];
            }
        }
    }
}

/// Old against new in one process, batch by batch, on a stereo stream (every bundled plugin's
/// case) and a mono port: `cargo test --release bench_channel_mapping -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_channel_mapping() {
    use std::hint::black_box;
    use std::time::Instant;
    const BLOCK: usize = 256;
    const BLOCKS: usize = 20_000;
    const BATCHES: usize = 9;
    let input: Vec<f32> = (0..BLOCK * 2).map(|i| (i as f32 * 0.01).sin()).collect();
    let mut output = vec![0.0f32; BLOCK * 2];
    type In = fn(&[f32], usize, &mut [Vec<f32>], usize);
    type Out = fn(&[Vec<f32>], &mut [f32], usize, usize);
    let mut time = |width: usize, into: In, out_of: Out| {
        let mut port = vec![vec![0.0f32; BLOCK]; width];
        let start = Instant::now();
        for _ in 0..BLOCKS {
            into(black_box(&input), 2, &mut port, BLOCK);
            out_of(black_box(&port), &mut output, 2, BLOCK);
            black_box(&mut output);
        }
        start.elapsed().as_nanos() as f64 / BLOCKS as f64
    };
    for width in [2, 1] {
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for _ in 0..BATCHES {
            old.push(time(width, old_stream_to_port, old_port_to_stream));
            new.push(time(width, stream_to_port, port_to_stream));
        }
        let median = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        println!(
            "[bench] {width}-channel port, stereo stream, {BLOCK} frames in and out: old {:.0} ns, new {:.0} ns",
            median(&mut old),
            median(&mut new)
        );
    }
}
