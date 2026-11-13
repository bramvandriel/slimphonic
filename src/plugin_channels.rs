//! The one channel mapping between a track's interleaved stream and a plugin port's
//! channels, for every format (CLAP, LADSPA, VST3), a main input, a sidechain and a main
//! output alike. Plain loops over preallocated slices: these run on the audio thread.
//!
//! | Port | Into the plugin | Out of the plugin |
//! |---|---|---|
//! | 1 channel | the mean of the stream's channels 0 and 1 | to every stream channel |
//! | 2 or more | channel c from stream channel c; a mono stream feeds both 0 and 1; channels the stream lacks are silent | channel c to stream channel c; a mono stream gets the mean of 0 and 1; stream channels the port lacks get it too |
//!
//! The mean is over channels 0 and 1 only, both ways, so a mono port hears what a stereo one
//! does (a stream wider than stereo exists only on a device with no stereo format, where cpal
//! opens its own count), and so the sandbox's stereo wire carries everything a mono or stereo
//! port hears: a sandboxed plugin hears what it would in-process.

/// Writes `frames` frames of `stream` (interleaved, `channels` wide) into the port's
/// channels by the rule above; a stream shorter than `frames` fills what it has.
#[inline]
pub fn stream_to_port(stream: &[f32], channels: usize, port: &mut [Vec<f32>], frames: usize) {
    if channels == 0 {
        return;
    }
    let frames = frames.min(stream.len() / channels);
    let stream = &stream[..frames * channels];
    match port {
        [] => {}
        [mono] => {
            for (out, frame) in mono.iter_mut().zip(stream.chunks_exact(channels)) {
                *out = match frame {
                    [left, right, ..] => (left + right) * 0.5,
                    _ => frame[0],
                };
            }
        }
        _ => {
            for (c, out) in port.iter_mut().enumerate() {
                let source = if c < channels {
                    Some(c)
                } else {
                    (c == 1 && channels == 1).then_some(0)
                };
                match source {
                    Some(source) => {
                        for (out, frame) in out.iter_mut().zip(stream.chunks_exact(channels)) {
                            *out = frame[source];
                        }
                    }
                    None => out.iter_mut().take(frames).for_each(|s| *s = 0.0),
                }
            }
        }
    }
}

/// Writes `frames` frames of the port's channels into `stream` (interleaved, `channels`
/// wide) by the rule above, replacing what it held.
#[inline]
pub fn port_to_stream(port: &[Vec<f32>], stream: &mut [f32], channels: usize, frames: usize) {
    if channels == 0 {
        return;
    }
    let frames = frames.min(stream.len() / channels);
    let stream = &mut stream[..frames * channels];
    match port {
        [] => {}
        [mono] => {
            for (frame, &value) in stream.chunks_exact_mut(channels).zip(mono) {
                frame.fill(value);
            }
        }
        [left, right, rest @ ..] => {
            let pairs = left.iter().zip(right);
            for (i, (frame, (&l, &r))) in stream.chunks_exact_mut(channels).zip(pairs).enumerate() {
                let mid = (l + r) * 0.5;
                let [first, second, extra @ ..] = frame else {
                    frame[0] = mid;
                    continue;
                };
                *first = l;
                *second = r;
                for (c, out) in extra.iter_mut().enumerate() {
                    *out = rest.get(c).map_or(mid, |channel| channel[i]);
                }
            }
        }
    }
}
