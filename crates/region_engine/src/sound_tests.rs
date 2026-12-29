use xorshift::XorShift64Star;

use crate::{Frames, LoopMode, Playback, Sound, SoundData};

const RATE: u32 = 1000;

fn sound(frames: (u64, u64), loop_mode: LoopMode, lp: (u64, u64), fade: f32) -> Sound {
    Sound {
        index: 0,
        frames: frames.0..frames.1,
        loop_mode,
        loop_frames: lp.0..lp.1,
        loop_crossfade: fade,
    }
}

/// The plain reader: one frame of one channel at a time, every question asked
/// anew.
struct Reader {
    samples: Vec<f32>,
    channels: i64,
    start: i64,
    end: i64,
    looped: Option<(i64, i64, i64)>,
    sustain: bool,
    /// Frames played, never wrapped.
    played: i64,
    /// `played` and the frame it stood at when the loop was left.
    left: Option<(i64, i64)>,
}

impl Reader {
    fn new(sound: &Sound, samples: Vec<f32>, channels: i64) -> Self {
        let len = samples.len() as i64 / channels;
        let clamp = |frame: u64| frame.min(len as u64) as i64;
        let end = clamp(sound.frames.end);
        let start = clamp(sound.frames.start).min(end);
        let from = clamp(sound.loop_frames.start);
        let to = clamp(sound.loop_frames.end).min(end);
        let loops = matches!(sound.loop_mode, LoopMode::Continuous | LoopMode::Sustain);
        let fade = (f64::from(sound.loop_crossfade) * f64::from(RATE)).round() as i64;
        Reader {
            samples,
            channels,
            start,
            end,
            looped: (loops && to - from >= 2 && to > start)
                .then(|| (from, to, fade.clamp(0, from.min(to - from)))),
            sustain: sound.loop_mode == LoopMode::Sustain,
            played: start,
            left: None,
        }
    }

    /// The frame the playhead stands at.
    fn position(&self) -> i64 {
        match (self.looped, self.left) {
            (_, Some((when, at))) => at + self.played - when,
            (Some((from, to, _)), None) if self.played >= to => {
                from + (self.played - from) % (to - from)
            }
            _ => self.played,
        }
    }

    fn advance(&mut self, by: i64, released: bool) {
        let before = self.played;
        self.played += by;
        if let Some((from, to, fade)) = self.looped {
            let at = self.position();
            let lap = |p: i64| if p >= to { (p - from) / (to - from) } else { 0 };
            let jumped = lap(self.played) > lap(before);
            if released && self.sustain && self.left.is_none() && (jumped || at < to - fade) {
                self.left = Some((self.played, at));
            }
        }
    }

    /// What is heard at frame `at`, in the playhead's own numbering.
    fn frame(&self, at: i64, channel: i64) -> f32 {
        let data = |frame: i64| self.samples[(frame * self.channels + channel) as usize];
        let wrapped = self
            .looped
            .is_some_and(|(_, to, _)| self.left.map_or(self.played, |(when, _)| when) >= to);
        let looped = match (self.looped, self.left) {
            (Some((from, ..)), Some(_)) if !(wrapped && at < from) => None,
            (looped, _) => looped,
        };
        let Some((from, to, fade)) = looped else {
            let first = if wrapped { 0 } else { self.start };
            // Past the end the last frame holds.
            return if at >= first && at < self.end {
                data(at)
            } else if at >= self.end && self.end > self.start {
                data(self.end - 1)
            } else {
                0.0
            };
        };
        // The same frame, counted without wraps.
        let unwrapped = at + self.played - self.position();
        let frame = if wrapped || unwrapped >= to {
            from + (unwrapped - from).rem_euclid(to - from)
        } else if unwrapped >= self.start {
            unwrapped
        } else {
            return 0.0;
        };
        if frame < to - fade {
            return data(frame);
        }
        let t = (frame - (to - fade)) as f32 / fade as f32 * std::f32::consts::PI;
        let later = (1.0 + t.cos()) / 2.0;
        data(frame) * later + data(frame - (to - from)) * (1.0 - later)
    }
}

#[test]
fn filling_a_buffer_reads_what_a_frame_by_frame_reader_reads() {
    let mut rng = XorShift64Star::new(5);
    let mut looped_cases = 0;
    for case in 0..2000 {
        let len = 1 + rng.next_below(120);
        let channels = 1 + rng.next_below(2) as usize;
        let ints: Vec<i16> = (0..len as usize * channels)
            .map(|_| rng.next_u64() as i16)
            .collect();
        let floats: Vec<f32> = ints.iter().map(|&x| f32::from(x) / 32768.0).collect();
        let frames = if rng.next_below(2) == 0 {
            Frames::Int(ints.into())
        } else {
            Frames::Float(floats.clone().into())
        };
        let data = SoundData::new(frames, channels, RATE).unwrap();

        let any = |rng: &mut XorShift64Star| u64::from(rng.next_below(len + 20));
        let region = if rng.next_below(3) == 0 {
            (any(&mut rng), any(&mut rng))
        } else {
            (u64::from(rng.next_below(len / 2 + 1)), u64::from(len))
        };
        let lp = if rng.next_below(4) == 0 {
            (any(&mut rng), any(&mut rng))
        } else {
            let from = rng.next_below(len);
            let to = from + rng.next_below(len - from + 1);
            (u64::from(from), u64::from(to))
        };
        let mode = [
            LoopMode::NoLoop,
            LoopMode::OneShot,
            LoopMode::Continuous,
            LoopMode::Sustain,
        ][rng.next_below(4) as usize];
        let fade = rng.next_below(3) as f32 * rng.next_below(30) as f32 / RATE as f32;
        let sound = sound(region, mode, lp, fade);

        let playback = Playback::new(&sound, &data);
        let mut reader = Reader::new(&sound, floats, channels as i64);
        looped_cases += usize::from(reader.looped.is_some());
        let mut head = playback.playhead();
        let mut released = false;
        for step in 0..40 {
            assert_eq!(head.position, reader.position() as f64, "{case}/{step}");
            let before = rng.next_below(9) as usize;
            let from = reader.position() - before as i64;
            let wanted = 1 + rng.next_below(40) as usize;
            let (mut left, mut right) = ([9.0; 40], [9.0; 40]);
            playback.fill(
                &data,
                &head,
                before,
                &mut left[..wanted],
                &mut right[..wanted],
            );
            for k in 0..40 {
                let expect = |channel: i64| {
                    if k >= wanted {
                        9.0
                    } else if channel < channels as i64 {
                        reader.frame(from + k as i64, channel)
                    } else {
                        0.0
                    }
                };
                let what = format!("{case}/{step}/{k} {sound:?} from {from} released {released}");
                assert!((left[k] - expect(0)).abs() < 1e-6, "left {what}");
                assert!((right[k] - expect(1)).abs() < 1e-6, "right {what}");
            }
            let by = i64::from(rng.next_below(17));
            released |= rng.next_below(12) == 0;
            head.position += by as f64;
            reader.advance(by, released);
            playback.wrap(&mut head, released);
            let looping = reader.looped.is_some() && reader.left.is_none();
            assert_eq!(
                playback.ended(&head),
                !looping && reader.position() >= reader.end,
                "{case}/{step}"
            );
        }
    }
    assert!(looped_cases > 300, "{looped_cases}");
}

#[test]
fn a_crossfaded_loop_has_no_step_larger_than_the_sounds_own() {
    // A loop of six and three quarter periods: a plain one jumps at its seam.
    let wave: Vec<f32> = (0..1000)
        .map(|i| (i as f32 * std::f32::consts::TAU / 50.0).sin())
        .collect();
    let largest = |x: &[f32]| {
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    };
    let own = largest(&wave);
    let data = SoundData::new(Frames::Float(wave.into()), 1, RATE).unwrap();
    let step_of = |fade: f32| {
        let sound = sound((0, 1000), LoopMode::Continuous, (200, 537), fade);
        let playback = Playback::new(&sound, &data);
        let mut out = vec![0.0; 2000];
        playback.fill(&data, &playback.playhead(), 0, &mut out, &mut []);
        largest(&out)
    };
    assert!(step_of(0.0) > 4.0 * own, "{}", step_of(0.0));
    assert!(step_of(0.1) < 1.5 * own, "{} {own}", step_of(0.1));
}

#[test]
fn nonsense_loop_points_and_data_are_harmless() {
    for channels in [0, 3] {
        assert!(SoundData::new(Frames::Int(Box::new([0; 12])), channels, RATE).is_none());
    }
    // Five samples of a stereo sound: two whole frames.
    let data = SoundData::new(Frames::Int(Box::new([16_384; 5])), 2, RATE).unwrap();
    assert_eq!((data.len(), data.bytes()), (2, 10));
    let points = [(0, u64::MAX), (u64::MAX, u64::MAX), (u64::MAX, 0), (1, 1)];
    for region in points {
        for lp in points {
            for fade in [f32::NAN, f32::INFINITY, -1.0, 1e30] {
                let sound = sound(region, LoopMode::Continuous, lp, fade);
                let playback = Playback::new(&sound, &data);
                let inf = f64::INFINITY;
                for position in [1e12, 1e300, inf, -1e300, -inf, f64::NAN] {
                    let mut head = playback.playhead();
                    head.position = position;
                    playback.wrap(&mut head, false);
                    let (mut left, mut right) = ([0.0; 8], [0.0; 8]);
                    playback.fill(&data, &head, 4, &mut left, &mut right);
                    assert!(left.iter().chain(&right).all(|x| x.is_finite()));
                }
            }
        }
    }
}

#[test]
fn reading_a_sound_neither_allocates_nor_frees() {
    let data = SoundData::new(Frames::Int(vec![1; 400].into()), 2, RATE).unwrap();
    let sound = sound((0, 200), LoopMode::Sustain, (50, 150), 0.02);
    let count = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = count();
    let playback = Playback::new(&sound, &data);
    let mut head = playback.playhead();
    let (mut left, mut right) = ([0.0; 40], [0.0; 40]);
    for step in 0..40 {
        playback.fill(&data, &head, 4, &mut left, &mut right);
        head.position += 16.0;
        playback.wrap(&mut head, step > 30);
    }
    assert_eq!(count(), before);
}
