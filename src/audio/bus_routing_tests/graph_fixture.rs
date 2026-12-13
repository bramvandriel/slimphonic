//! A seeded random track graph for the golden digests of the mix: 4-12
//! tracks with buses (fan-in, fan-out, some routing cycles), muted tracks,
//! sidechain sources, volume automation, a MIDI route and stem taps, built
//! from test instruments and effects only. The digests pin today's output
//! bit for bit, so a later change to how the graph is rendered can prove it
//! changed nothing. Nothing here may use the wall clock, a `HashMap`'s
//! order or a libm function (`sin` differs between machines).

use super::sync_latency_tests::{latency_slot, slot_of};
use super::*;
use crate::effects::Effect;
use crate::instrument::TransportInfo;
use crate::note_log::{TapEvent, TapKind};

/// xorshift64*: small, seedable, the same on every machine.
pub(super) struct Rng(u64);

impl Rng {
    pub(super) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03 | 1)
    }

    pub(super) fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11
    }

    pub(super) fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    pub(super) fn chance(&mut self, num: u64, den: u64) -> bool {
        self.below(den) < num
    }
}

/// FNV-1a, 64 bit, over the bytes of each sample's bits.
pub(super) struct Fnv(pub(super) u64);

impl Fnv {
    pub(super) fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    pub(super) fn push_u32(&mut self, v: u32) {
        for byte in v.to_le_bytes() {
            self.0 = (self.0 ^ byte as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    pub(super) fn push_f32(&mut self, v: f32) {
        self.push_u32(v.to_bits());
    }
}

fn noise(k: usize, salt: u32) -> f32 {
    let mut x = (k as u32).wrapping_mul(2_654_435_761).wrapping_add(salt);
    x ^= x >> 15;
    x = x.wrapping_mul(2_246_822_519);
    x ^= x >> 13;
    (x >> 8) as f32 / 16_777_216.0 - 0.5
}

fn saw_l(k: usize) -> f32 {
    (k % 64) as f32 / 64.0 - 0.5
}
fn saw_r(k: usize) -> f32 {
    (k % 48) as f32 / 48.0 - 0.5
}
fn tri_l(k: usize) -> f32 {
    ((k % 96) as f32 - 48.0).abs() / 48.0 - 0.5
}
fn tri_r(k: usize) -> f32 {
    ((k % 80) as f32 - 40.0).abs() / 40.0 - 0.5
}
fn noise_l(k: usize) -> f32 {
    noise(k, 1)
}
fn noise_r(k: usize) -> f32 {
    noise(k, 2)
}
fn square_l(k: usize) -> f32 {
    if k % 50 < 25 {
        0.4
    } else {
        -0.4
    }
}
fn square_r(k: usize) -> f32 {
    if k % 70 < 35 {
        0.3
    } else {
        -0.3
    }
}

/// A left and a right signal, by frame index.
type Signal = (fn(usize) -> f32, fn(usize) -> f32);

const SIGNALS: [Signal; 4] = [
    (saw_l, saw_r),
    (tri_l, tri_r),
    (noise_l, noise_r),
    (square_l, square_r),
];

/// Like `StereoSignalInstrument`, but sounds on every output channel (left
/// signal on the even ones), so a mono or quad render has a signal too.
struct EveryChannelInstrument {
    left: fn(usize) -> f32,
    right: fn(usize) -> f32,
}
impl Instrument for EveryChannelInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        _transport: &TransportInfo,
    ) {
        for (k, frame) in output.chunks_mut(out_channels).enumerate() {
            for (c, sample) in frame.iter_mut().enumerate() {
                *sample += if c % 2 == 0 {
                    (self.left)(k) * gain_l
                } else {
                    (self.right)(k) * gain_r
                };
            }
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Adds half of its sidechain to its audio.
struct SidechainMixEffect;
impl Effect for SidechainMixEffect {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn process_with_sidechain(
        &mut self,
        buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        _channels: usize,
        _sample_rate: u32,
    ) {
        if let Some(tap) = sidechain.filter(|tap| tap.len() == buffer.len()) {
            for (out, key) in buffer.iter_mut().zip(tap) {
                *out += key * 0.5;
            }
        }
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A one-sample click on every channel at each note-on it is sent.
pub(super) struct NoteClickEffect {
    pub(super) pending: Vec<u32>,
}
impl Effect for NoteClickEffect {
    fn process(&mut self, buffer: &mut [f32], channels: usize, _sample_rate: u32) {
        for offset in self.pending.drain(..) {
            if let Some(frame) = buffer.chunks_exact_mut(channels).nth(offset as usize) {
                for sample in frame {
                    *sample += 1.0;
                }
            }
        }
    }
    fn set_notes(&mut self, notes: &[TapEvent]) {
        self.pending.clear();
        self.pending.extend(
            notes
                .iter()
                .filter(|e| matches!(e.kind, TapKind::NoteOn))
                .map(|e| e.offset_frames),
        );
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A harness holding one seed's graph, with stem taps on some tracks.
pub(super) struct Fixture {
    pub(super) harness: MixHarness,
    /// The tracks with a stem tap.
    pub(super) stem_ids: Vec<u64>,
}

/// Builds seed `seed`'s graph for `channels` output channels.
pub(super) fn build(seed: u64, channels: usize) -> Fixture {
    let mut rng = Rng::new(seed);
    let n = 4 + rng.below(9) as usize;
    let buses = (1 + rng.below(3) as usize).min(n - 2);
    let sources = n - buses;
    let tracks: Vec<Arc<TrackHandle>> = (0..n)
        .map(|i| {
            let track = TrackHandle::new(i as u64 + 1);
            track.set_output_gain(40.0 + rng.below(61) as f32);
            track.set_pan(20.0 + rng.below(61) as f32);
            // The first source always sounds.
            track.set_muted(i != 0 && rng.chance(1, 6));
            if i < sources {
                let (left, right) = SIGNALS[rng.below(4) as usize];
                let instrument: Box<dyn Instrument> = if rng.chance(1, 2) {
                    Box::new(StereoSignalInstrument { left, right })
                } else {
                    Box::new(EveryChannelInstrument { left, right })
                };
                track.set_instrument(Some(instrument));
            }
            track
        })
        .collect();

    // Routes: a source feeds one bus or two (fan-out) and maybe Master; a
    // bus feeds the next one (fan-in downstream) and maybe Master.
    for (i, track) in tracks.iter().enumerate() {
        let mut targets: Vec<usize> = Vec::new();
        if i < sources {
            targets.push(sources + rng.below(buses as u64) as usize);
            if rng.chance(1, 3) {
                let other = sources + rng.below(buses as u64) as usize;
                if !targets.contains(&other) {
                    targets.push(other);
                }
            }
        } else if i + 1 < n && rng.chance(1, 2) {
            targets.push(i + 1);
        }
        let mut to_master = rng.chance(1, 2) || targets.is_empty();
        if i == n - 1 && rng.chance(1, 3) {
            // A cycle: the last bus feeds back into an earlier track.
            let back = if buses >= 2 { sources } else { 0 };
            targets.push(back);
            to_master = true;
        }
        let routes = targets
            .iter()
            .map(|&j| (tracks[j].clone(), 30.0 + rng.below(71) as f32))
            .collect();
        track.set_route_targets(routes);
        track.set_routes_to_master(to_master);
    }

    // The MIDI route: one source plays notes, one other track's click effect
    // takes them.
    let note_source = rng.below(sources as u64) as usize;
    let click_receiver = (note_source + 1 + rng.below(n as u64 - 1) as usize) % n;
    let notes: Vec<PlacedMidiNote> = (0..3 + rng.below(3))
        .map(|_| PlacedMidiNote {
            note: 48 + rng.below(24) as u8,
            start_beat: rng.below(900) as f32 / 24_000.0,
            length_beats: 200.0 / 24_000.0,
            velocity: 60 + rng.below(60) as u8,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        })
        .collect();
    tracks[note_source].set_midi_notes(notes);
    tracks[note_source].set_note_listeners(1);

    // Inserts, in a random order per track.
    let mut sidechain_users = 0;
    for (i, track) in tracks.iter().enumerate() {
        let mut slots = Vec::new();
        if rng.chance(1, 3) {
            slots.push(latency_slot([64, 256, 480, 1000][rng.below(4) as usize]));
        }
        if rng.chance(1, 3) {
            let slot = slot_of(Box::new(SidechainMixEffect), 0, Vec::new());
            let key = (i + 1 + rng.below(n as u64 - 1) as usize) % n;
            slot.set_live(crate::effects::SlotInput::Sidechain, Some(key as u64 + 1));
            slots.push(slot);
            sidechain_users += 1;
        }
        if i == click_receiver {
            let slot = slot_of(
                Box::new(NoteClickEffect {
                    pending: Vec::with_capacity(64),
                }),
                0,
                Vec::new(),
            );
            slot.set_live(
                crate::effects::SlotInput::Midi,
                Some(note_source as u64 + 1),
            );
            slots.push(slot);
        }
        if rng.chance(1, 2) {
            slots.reverse();
        }
        track.effects.edit(|chain| chain.extend(slots));
    }
    // Every graph has one sidechain, so the ordering edges are always there.
    if sidechain_users == 0 {
        let slot = slot_of(Box::new(SidechainMixEffect), 0, Vec::new());
        slot.set_live(
            crate::effects::SlotInput::Sidechain,
            Some(((n - 1) % n) as u64 + 1),
        );
        tracks[0].effects.edit(|chain| chain.push(slot));
    }

    let mut automation = Vec::new();
    for i in 0..n {
        if rng.chance(1, 3) {
            automation.push(volume_automation(i as u64 + 1, 30.0 + rng.below(61) as f32));
        }
    }
    let mut stem_ids: Vec<u64> = Vec::new();
    for i in 0..n {
        if rng.chance(1, 2) {
            stem_ids.push(i as u64 + 1);
        }
    }
    if stem_ids.is_empty() {
        stem_ids.push(1);
    }
    // Every third seed also runs a through-Master pass for one stem.
    let through_master =
        (seed.is_multiple_of(3)).then(|| stem_ids[rng.below(stem_ids.len() as u64) as usize]);

    let harness = MixHarness::with_channels(tracks, channels);
    harness.automation_tracks.publish(automation);
    harness.song_end_beats.set(8.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render.enter_with_taps(&stem_ids, 8192 * channels);
    if let Some(id) = through_master {
        harness.render.set_through_master_for_test(id);
    }
    Fixture { harness, stem_ids }
}

impl Fixture {
    /// Renders `blocks` blocks of `frames` frames, feeding every output
    /// sample and every stem sample into `digest`.
    pub(super) fn run(&self, frames: usize, blocks: usize, digest: &mut Fnv) {
        for _ in 0..blocks {
            for sample in self.harness.render_frames(frames) {
                digest.push_f32(sample);
            }
            for &id in &self.stem_ids {
                let tap = self.harness.render.tap_samples(id);
                digest.push_u32(tap.len() as u32);
                for sample in tap {
                    digest.push_f32(sample);
                }
            }
            self.harness.render.clear_taps_for_test();
        }
    }
}

const SEEDS: u64 = 50;
const BLOCKS: usize = 16;
/// (block frames, output channels) -> digest of all `SEEDS` seeds, recorded
/// from the engine; a change here means the mix is no longer bit-identical.
/// Re-recorded when a track that had not rendered this block (a sidechain
/// cycle the fixture builds, a muted source) began to read as silence
/// instead of its last block; the mono rows again when a mono output began to be
/// latency-compensated (the stereo and four-channel rows did not move); all rows when a
/// receiver's own sound began to wait for audible late input.
const GOLDEN: [(usize, usize, u64); 9] = [
    (64, 1, 0x8db6a609db2fd6ad),
    (64, 2, 0x1ebc470b76142feb),
    (64, 4, 0xeadae6384fc116f9),
    (256, 1, 0xff99ba5196422897),
    (256, 2, 0xf283003b2b456bdb),
    (256, 4, 0xad7cf0fb2d57ab3d),
    (3000, 1, 0xd207b5aab2a77733),
    (3000, 2, 0xcc3fd623afa116b1),
    (3000, 4, 0x726beaae3d8ebba3),
];

/// Blocks per seed: 16, but long blocks get fewer so a debug build stays
/// quick (the notes all sit in the first 900 frames).
fn blocks_for(frames: usize) -> usize {
    if frames >= 3000 {
        2
    } else {
        BLOCKS
    }
}

/// One configuration's digest over all seeds.
fn digest_all_seeds(frames: usize, channels: usize) -> u64 {
    let mut digest = Fnv::new();
    for seed in 0..SEEDS {
        build(seed, channels).run(frames, blocks_for(frames), &mut digest);
    }
    digest.0
}

#[test]
fn golden_digests_match() {
    // The nine configurations are independent: run them side by side.
    let actual: Vec<u64> = std::thread::scope(|scope| {
        let jobs: Vec<_> = GOLDEN
            .iter()
            .map(|&(frames, channels, _)| scope.spawn(move || digest_all_seeds(frames, channels)))
            .collect();
        jobs.into_iter().map(|job| job.join().unwrap()).collect()
    });
    let mismatches: Vec<String> = GOLDEN
        .iter()
        .zip(&actual)
        .filter(|((_, _, expected), digest)| expected != *digest)
        .map(|((frames, channels, expected), digest)| {
            format!("    ({frames}, {channels}, {digest:#018x}), // was {expected:#018x}")
        })
        .collect();
    assert!(
        mismatches.is_empty(),
        "the mix changed; digests now:\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn the_same_seed_builds_the_same_digest_twice() {
    let digest = |seed| {
        let mut d = Fnv::new();
        build(seed, 2).run(256, BLOCKS, &mut d);
        d.0
    };
    assert_eq!(digest(7), digest(7));
    assert_ne!(digest(7), digest(8));
}

#[test]
fn graph_buffer_miss_stays_zero_over_the_fixture() {
    let mut digest = Fnv::new();
    for seed in 0..SEEDS {
        let fixture = build(seed, 2);
        fixture.run(256, BLOCKS, &mut digest);
        assert_eq!(
            counter(&fixture.harness, "graph_buffer_miss"),
            0,
            "seed {seed}"
        );
    }
}
