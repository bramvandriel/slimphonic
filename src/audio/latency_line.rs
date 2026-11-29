//! What keeps an effect slot's latency in the chain while the slot is bypassed. The line is
//! fed the slot's input every block; a dry slot plays that input back `latency` frames late,
//! so switching a slot (or its whole chain) off or on never moves the audio behind it, and the
//! compensation sums can count every slot all the time.

use super::stereo_delay::StereoDelay;
use crate::effects::MAX_BLOCK_FRAMES;

/// The crossfade between the plugin and the line, both ways.
const BYPASS_FADE_SECS: f32 = 0.003;

/// Where the slot is between running and dry. The line is fed in every phase.
#[derive(Clone, Copy)]
enum Phase {
    /// The plugin's output is the slot's output.
    Running,
    /// The plugin still runs while the output moves to (or back from) the line.
    Fading { weight: f32, to_line: bool },
    /// The plugin is not called; the output is the line's.
    Bypassed,
    /// The plugin runs on live input again, its first `latency` frames not yet the current
    /// audio; the output stays the line's for that many more frames.
    Refilling(u32),
}

pub(crate) struct LatencyLine {
    delay: StereoDelay,
    latency: usize,
    phase: Phase,
}

impl LatencyLine {
    /// A line for a slot of `latency` frames; none for a slot without latency, which has
    /// nothing to keep. Main thread: it allocates.
    pub(crate) fn for_latency(latency: u32) -> Option<Self> {
        (latency > 0).then(|| Self {
            delay: StereoDelay::with_capacity(latency as usize + MAX_BLOCK_FRAMES),
            latency: latency as usize,
            phase: Phase::Running,
        })
    }

    /// Empties the history, for a render that starts from nothing; `dry` is whether the slot
    /// is bypassed then.
    pub(crate) fn clear(&mut self, dry: bool) {
        self.delay.reset();
        self.phase = if dry { Phase::Bypassed } else { Phase::Running };
    }

    /// Audio thread, once per block before anything else: moves the phase by whether the slot
    /// is to be dry; returns whether the plugin runs this block.
    pub(crate) fn begin(&mut self, dry: bool) -> bool {
        self.phase = match (self.phase, dry) {
            (Phase::Running, true) => Phase::Fading {
                weight: 0.0,
                to_line: true,
            },
            (Phase::Fading { weight, .. }, _) => Phase::Fading {
                weight,
                to_line: dry,
            },
            (Phase::Bypassed, false) => Phase::Refilling(self.latency as u32),
            (Phase::Refilling(_), true) => Phase::Bypassed,
            (phase, _) => phase,
        };
        !matches!(self.phase, Phase::Bypassed)
    }

    /// The plugin's lock was missed: this block plays the line, and the plugin refills when it
    /// is back, as after a bypass.
    pub(crate) fn missed(&mut self) {
        self.phase = Phase::Bypassed;
    }

    /// Records the slot's input (`buffer` before the plugin touches it).
    pub(crate) fn feed(&mut self, buffer: &[f32], channels: usize) {
        self.delay.feed(buffer, channels);
    }

    /// After the plugin ran (or in its place): `buffer` becomes the plugin's output, the line's
    /// delayed input, or the crossfade between them.
    pub(crate) fn finish(&mut self, buffer: &mut [f32], channels: usize, sample_rate: u32) {
        if channels == 0 || matches!(self.phase, Phase::Running) {
            return;
        }
        let step = 1.0 / (sample_rate as f32 * BYPASS_FADE_SECS).max(1.0);
        let frames = buffer.len() / channels;
        let blend = |plugin: f32, line: f32, weight: f32| {
            if weight >= 1.0 {
                line
            } else {
                plugin + (line - plugin) * weight
            }
        };
        for (f, frame) in buffer.chunks_exact_mut(channels).enumerate() {
            let weight = self.next_weight(step);
            if weight <= 0.0 {
                continue;
            }
            // The line holds the whole block already: this frame's delayed input is
            // `latency` frames before it, `frames - f - 1` writes back from the newest.
            let (left, right) = self.delay.tap(self.latency + frames - f);
            frame[0] = blend(frame[0], left, weight);
            if channels >= 2 {
                frame[1] = blend(frame[1], right, weight);
            }
        }
    }

    /// How much of the line the next frame plays; moves the phase on.
    fn next_weight(&mut self, step: f32) -> f32 {
        match self.phase {
            Phase::Running => 0.0,
            Phase::Bypassed => 1.0,
            Phase::Refilling(left) => {
                self.phase = match left {
                    0 | 1 => Phase::Fading {
                        weight: 1.0,
                        to_line: false,
                    },
                    _ => Phase::Refilling(left - 1),
                };
                1.0
            }
            Phase::Fading { weight, to_line } => {
                let weight = if to_line {
                    (weight + step).min(1.0)
                } else {
                    (weight - step).max(0.0)
                };
                self.phase = match (to_line, weight) {
                    (true, w) if w >= 1.0 => Phase::Bypassed,
                    (false, w) if w <= 0.0 => Phase::Running,
                    _ => Phase::Fading { weight, to_line },
                };
                weight
            }
        }
    }
}
