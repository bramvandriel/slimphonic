//! Level meters and the metronome: per-channel VU readings, clicks, count-in and the master chain.

use super::*;

/// `level_l_dbfs`/`level_r_dbfs` feed the Mixer's Pan/Gain VU meters
/// (see their own doc comment) and must read each channel
/// independently, not one combined peak: a hard-panned track should
/// leave the opposite channel reading genuine silence.
#[test]
fn post_fader_metering_is_split_by_channel() {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_pan(0.0); // hard left
    let harness = MixHarness::new(vec![track.clone()]);
    harness.render_block(); // let the fader/pan ramp settle
    harness.render_block();
    assert!(
        track.level_l_dbfs() > -1.0,
        "hard-left pan should read loud on the left channel, got {}",
        track.level_l_dbfs()
    );
    assert_eq!(
        track.level_r_dbfs(),
        f32::NEG_INFINITY,
        "hard-left pan should leave the right channel silent, got {}",
        track.level_r_dbfs()
    );

    track.set_pan(100.0); // hard right
    harness.render_block();
    harness.render_block();
    assert_eq!(
        track.level_l_dbfs(),
        f32::NEG_INFINITY,
        "hard-right pan should leave the left channel silent, got {}",
        track.level_l_dbfs()
    );
    assert!(
        track.level_r_dbfs() > -1.0,
        "hard-right pan should read loud on the right channel, got {}",
        track.level_r_dbfs()
    );
}

/// `master_level_l_dbfs`/`master_level_r_dbfs` feed the Mixer's
/// Master Pan/Gain VU discs the same way the per-track ones do --
/// same split-by-channel guarantee, this time driven by Master's own
/// Pan knob rather than a track's.
#[test]
fn master_post_clip_metering_is_split_by_channel() {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    // Centered track pan: both channels reach Master with equal
    // content, so Master's own hard pan below is what creates the
    // left/right difference this test checks.
    track.set_pan(crate::DEFAULT_PAN);
    let harness = MixHarness::new(vec![track]);
    harness.master_pan.set(0f32); // hard left
    harness.render_block(); // let the master-pan ramp settle
    harness.render_block();
    let left = harness.master_level_l_dbfs.get();
    let right = harness.master_level_r_dbfs.get();
    // -10dB, not 0dB: the centered track pan's own equal-power law
    // already costs the surviving channel ~-3dB before Master's hard
    // pan (which, being fully to one side, costs it nothing further)
    // -- well clear of both silence and of a tight 0dB bound.
    assert!(
        left > -10.0,
        "hard-left master pan should read loud on the left channel, got {left}"
    );
    assert_eq!(
        right,
        f32::NEG_INFINITY,
        "hard-left master pan should leave the right channel silent, got {right}"
    );

    harness.master_pan.set(100f32); // hard right
    harness.render_block();
    harness.render_block();
    let left2 = harness.master_level_l_dbfs.get();
    let right2 = harness.master_level_r_dbfs.get();
    assert_eq!(
        left2,
        f32::NEG_INFINITY,
        "hard-right master pan should leave the left channel silent, got {left2}"
    );
    assert!(
        right2 > -10.0,
        "hard-right master pan should read loud on the right channel, got {right2}"
    );
}

/// A constant track at `gain` output gain, centred, through a fresh harness.
fn constant_master(gain: f32) -> (Arc<TrackHandle>, MixHarness) {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_input_gain(100.0);
    track.set_output_gain(gain);
    track.set_pan(crate::DEFAULT_PAN);
    let harness = MixHarness::new(vec![track.clone()]);
    (track, harness)
}

#[test]
fn the_master_peak_hold_keeps_the_loudest_block_over_many_and_reading_it_empties_it() {
    let (track, harness) = constant_master(100.0);
    let mut loudest = 0.0f32;
    for block in 0..40 {
        // Loud once, in the middle; quieter before and after.
        track.set_output_gain(if block == 20 { 100.0 } else { 30.0 });
        let output = harness.render_block();
        loudest = loudest.max(crate::metering::linear_peak(&output));
    }
    let held = harness.take_master_peak_hold_dbfs();
    assert_eq!(held, decibel::gain_to_db(loudest));
    assert!(
        held > harness.master_level_dbfs.get() + 1.0,
        "the hold is the loud block's {held}, not the latest block's meter"
    );
    assert_eq!(
        harness.take_master_peak_hold_dbfs(),
        f32::NEG_INFINITY,
        "emptied"
    );
    harness.render_block();
    assert_eq!(
        harness.take_master_peak_hold_dbfs(),
        harness.master_level_dbfs.get(),
        "after emptying it holds only what played since"
    );
}

#[test]
fn a_quiet_block_after_a_loud_one_lowers_the_block_meter_but_not_the_hold() {
    let (track, harness) = constant_master(100.0);
    harness.render_block();
    harness.render_block();
    let loud = harness.master_level_dbfs.get();
    track.set_output_gain(20.0);
    // The first block ramps down from the loud gain; the second is quiet throughout.
    harness.render_block();
    harness.render_block();
    let quiet = harness.master_level_dbfs.get();
    assert!(
        quiet < loud - 6.0,
        "the block meter drops: {quiet} after {loud}"
    );
    assert_eq!(harness.take_master_peak_hold_dbfs(), loud);
}

#[test]
fn metronome_click_decays_to_near_silence_by_its_own_end() {
    let mut click = Metronome::new();
    click.trigger(false, 48_000);
    assert_eq!(click.remaining, click.total);
    let mut peak = 0.0f32;
    let mut last = 0.0f32;
    for _ in 0..click.total {
        last = click.next_sample(48_000);
        peak = peak.max(last.abs());
    }
    // A sine starting at phase 0 begins at a zero-crossing, not a
    // peak (no discontinuous jump at onset) -- the real amplitude
    // check is that it reaches close to full scale early on (a touch
    // under, since the decay is already acting during the ramp-up to
    // the sine's own first peak), then decays from there.
    assert!(
        peak > 0.8 * METRONOME_GAIN,
        "expected the click to reach close to its full gain, got peak {peak}"
    );
    assert!(
        last.abs() < 0.05,
        "expected the click to have decayed to near-silence by its own end, got {last}"
    );
    assert_eq!(click.remaining, 0, "the click must report itself finished");
    assert_eq!(click.next_sample(48_000), 0.0, "silent once finished");
}

#[test]
fn metronome_accent_and_regular_beats_use_different_frequencies() {
    let mut click = Metronome::new();
    click.trigger(true, 48_000);
    assert_eq!(click.freq_hz, METRONOME_ACCENT_HZ);
    click.trigger(false, 48_000);
    assert_eq!(click.freq_hz, METRONOME_REGULAR_HZ);
    assert_ne!(METRONOME_ACCENT_HZ, METRONOME_REGULAR_HZ);
}

#[test]
fn metronome_stays_silent_while_playing_if_not_enabled() {
    let harness = MixHarness::new(Vec::new());
    harness.playing.store(true, Ordering::Relaxed);
    harness.metronome_enabled.store(false, Ordering::Relaxed);
    let output = harness.render_block();
    assert!(
        output.iter().all(|&s| s == 0.0),
        "no click should sound with the metronome toggle off"
    );
}

#[test]
fn metronome_clicks_on_the_downbeat_when_enabled_and_playing() {
    let harness = MixHarness::new(Vec::new());
    harness.playing.store(true, Ordering::Relaxed);
    harness.metronome_enabled.store(true, Ordering::Relaxed);
    // The playhead starts at sample 0, exactly the downbeat: the very
    // first block must contain an audible click.
    let output = harness.render_block();
    assert!(
        output.iter().any(|&s| s.abs() > 0.05),
        "expected an audible click right at the downbeat"
    );
}

#[test]
fn count_in_clicks_without_advancing_the_playhead_or_flipping_playing() {
    let harness = MixHarness::new(Vec::new());
    // `AudioEngine::start_count_in`'s own arithmetic, inlined: one
    // 4/4 bar at 120 BPM, 48kHz.
    harness.time_sig_num.store(4, Ordering::Relaxed);
    harness.publish_tempo(120f32);
    let bar_samples = crate::time::frame_at_beat(4.0, 120.0, 48_000.0) as u32;
    harness
        .count_in_target_samples
        .store(bar_samples, Ordering::Relaxed);

    let mut heard_a_click = false;
    let mut blocks_rendered = 0;
    while harness.count_in_target_samples.load(Ordering::Relaxed) > 0 {
        let output = harness.render_block();
        if output.iter().any(|&s| s.abs() > 0.05) {
            heard_a_click = true;
        }
        assert!(
                !harness.playing.load(Ordering::Relaxed),
                "a count-in must never flip `playing` itself -- only the GUI does, once it sees `take_count_in_finished`"
            );
        assert_eq!(
            harness.playhead_samples.load(Ordering::Relaxed),
            0,
            "the playhead must not advance during a count-in"
        );
        blocks_rendered += 1;
        assert!(blocks_rendered < 1000, "count-in never finished");
    }
    assert!(
        heard_a_click,
        "expected at least one audible click during the count-in"
    );
    assert!(
        harness.count_in_finished.load(Ordering::Relaxed),
        "the finished flag must be set once the bar completes"
    );
}

/// Renders a two-bar count-in block by block, returning each block's peak.
fn count_in_block_peaks(harness: &MixHarness) -> Vec<f32> {
    harness.time_sig_num.store(4, Ordering::Relaxed);
    harness.publish_tempo(120f32);
    let bar_samples = crate::time::frame_at_beat(4.0, 120.0, 48_000.0) as u32;
    harness
        .count_in_target_samples
        .store(bar_samples * 2, Ordering::Relaxed);
    harness.count_in_bars.store(2, Ordering::Relaxed);
    let mut peaks = Vec::new();
    while harness.count_in_target_samples.load(Ordering::Relaxed) > 0 {
        let output = harness.render_block();
        peaks.push(output.iter().fold(0.0f32, |p, s| p.max(s.abs())));
        assert!(peaks.len() < 2000, "count-in never finished");
    }
    peaks
}

#[test]
fn a_count_in_clicks_every_beat_with_the_metronome_off_and_the_song_starts_silent() {
    let harness = MixHarness::new(Vec::new());
    harness.metronome_enabled.store(false, Ordering::Relaxed);
    let peaks = count_in_block_peaks(&harness);
    // Count audible runs of blocks: one per click, 4 beats x 2 bars.
    let mut clicks = 0;
    let mut in_click = false;
    for &p in &peaks {
        let loud = p > 0.05;
        if loud && !in_click {
            clicks += 1;
        }
        in_click = loud;
    }
    assert_eq!(clicks, 8, "a click on every beat of both bars");
    // The song starts where the count-in ended: no click on its downbeat.
    harness.playing.store(true, Ordering::Relaxed);
    let output = harness.render_block();
    assert!(
        output.iter().all(|&s| s == 0.0),
        "metronome off: the song's first downbeat carries no click"
    );
}

#[test]
fn a_count_in_with_the_metronome_on_is_followed_by_the_playing_click() {
    let harness = MixHarness::new(Vec::new());
    harness.metronome_enabled.store(true, Ordering::Relaxed);
    count_in_block_peaks(&harness);
    harness.playing.store(true, Ordering::Relaxed);
    let output = harness.render_block();
    assert!(
        output.iter().any(|&s| s.abs() > 0.05),
        "metronome on: the click goes on at the song's downbeat"
    );
}

/// Scales everything by `gain`, standing in for a Limiter pulling a loud mix
/// down by 12 dB.
struct DuckingEffect {
    gain: f32,
}
impl crate::effects::Effect for DuckingEffect {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        buffer.iter_mut().for_each(|s| *s *= self.gain);
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn master_slot(
    effect: Box<dyn crate::effects::Effect>,
    latency: u32,
) -> Arc<crate::effects::EffectSlot> {
    let slot = crate::effects::EffectSlot::new(
        "Master test".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        Vec::new(),
        effect,
        None,
    );
    slot.latency.store(latency, Ordering::Relaxed);
    slot
}

fn peak_dbfs(output: &[f32]) -> f32 {
    let peak = output.iter().fold(0.0f32, |p, s| p.max(s.abs()));
    20.0 * peak.log10()
}

#[test]
fn the_metronome_peaks_at_minus_six_dbfs_with_and_without_a_master_limiter() {
    for ducked in [false, true] {
        let harness = MixHarness::new(Vec::new());
        if ducked {
            harness
                .master_effects
                .edit(|slots| slots.push(master_slot(Box::new(DuckingEffect { gain: 0.25 }), 0)));
        }
        harness.playing.store(true, Ordering::Relaxed);
        harness.metronome_enabled.store(true, Ordering::Relaxed);
        let peak = peak_dbfs(&harness.render_frames(2048));
        assert!(
            (peak + 6.0).abs() < 0.1,
            "click peak {peak} dBFS (master chain ducking: {ducked})"
        );
    }
}

#[test]
fn the_metronome_click_lands_with_the_music_whatever_the_master_chain_latency() {
    for latency in [0u32, 480] {
        let onset = |metronome: bool| {
            let track = impulse_track(1, 0);
            let harness = MixHarness::new(vec![track.clone()]);
            if latency > 0 {
                harness.master_effects.edit(|slots| {
                    let delay = LatencyEffect {
                        history: std::iter::repeat_n(0.0, 2 * latency as usize).collect(),
                    };
                    slots.push(master_slot(Box::new(delay), latency))
                });
            }
            harness.playing.store(true, Ordering::Relaxed);
            harness
                .metronome_enabled
                .store(metronome, Ordering::Relaxed);
            track.set_muted(metronome);
            let output = harness.render_frames(2048);
            output
                .chunks(2)
                .position(|f| f[0].abs() > 1e-6)
                .expect("something sounds")
        };
        let music = onset(false);
        let click = onset(true);
        assert!(
            music.abs_diff(click) <= 48,
            "master latency {latency}: impulse at {music}, click at {click}"
        );
    }
}

/// What the Master meter tests play: a 1 kHz tone or uncorrelated low-passed noise, the same on
/// both channels' level but not their samples, written without the track's gains so the amplitude
/// is the one the test names.
struct SignalInstrument {
    noise: bool,
    amplitude: f32,
    frame: u64,
    rng: [u32; 2],
    low: [f32; 2],
}
impl SignalInstrument {
    fn new(noise: bool, amplitude: f32) -> Self {
        Self {
            noise,
            amplitude,
            frame: 0,
            rng: [0x1234_5678, 0x9e37_79b9],
            low: [0.0; 2],
        }
    }
}
impl Instrument for SignalInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        sample_rate: u32,
        _gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        for frame in output.chunks_mut(out_channels) {
            for (ch, s) in frame.iter_mut().take(2).enumerate() {
                let v = if self.noise {
                    let r = &mut self.rng[ch];
                    *r ^= *r << 13;
                    *r ^= *r >> 17;
                    *r ^= *r << 5;
                    let white = (*r as f32 / u32::MAX as f32) * 2.0 - 1.0;
                    self.low[ch] += 0.1 * (white - self.low[ch]);
                    self.low[ch] * 3.0
                } else {
                    let phase = 2.0 * std::f64::consts::PI * 1000.0 * self.frame as f64
                        / sample_rate as f64;
                    phase.sin() as f32
                };
                *s += v * self.amplitude;
            }
            self.frame += 1;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A centred, full-gain track (the centre pan costs the signal 3 dB) playing `instrument`.
fn signal_track(instrument: SignalInstrument) -> Arc<TrackHandle> {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(instrument)));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_pan(crate::DEFAULT_PAN);
    track
}

/// Renders `blocks` blocks of `frames` frames, returning all the output.
fn render_many(harness: &MixHarness, frames: usize, blocks: usize) -> Vec<f32> {
    (0..blocks)
        .flat_map(|_| harness.render_frames(frames))
        .collect()
}

/// The short-term LUFS the Export's meter reads over `output`.
fn short_term_of(output: &[f32], channels: usize, sample_rate: u32) -> f32 {
    let mut meter = loudness::LoudnessMeter::new(sample_rate, channels);
    meter.push_interleaved(output);
    meter.short_term_lufs() as f32
}

#[test]
fn the_master_lufs_equals_the_loudness_meters_short_term() {
    // 44100 and 48000 divide by ten; 22050 and 11025 do not (a 100 ms
    // sub-block is 2205 and 1102.5 frames), so the boundary rule is the test.
    for rate in [48_000, 44_100, 22_050, 11_025] {
        for noise in [false, true] {
            for frames in [32, 333, 8192] {
                let track = signal_track(SignalInstrument::new(noise, 0.1));
                let harness = MixHarness::with_rate(vec![track], rate);
                let output = render_many(&harness, frames, rate as usize * 4 / frames + 1);
                let expected = short_term_of(&output, 2, rate);
                let read = harness.master_level_lufs.get();
                assert!(
                    (read - expected).abs() < 0.1,
                    "{rate} Hz, noise {noise}, {frames}-frame blocks: the Master reads {read}, \
                     the Export's meter {expected}"
                );
            }
        }
    }
}

/// A track playing a sample clip of a 0.1 tone at 1 kHz whose first frame of each of the first 30
/// blocks is `bad`. No plugin is in the way: the clip player hands the bad samples to the
/// Master meter as a buffer built by hand would (a file's own are silenced when decoded).
fn track_playing_clip_with(bad: Option<f32>) -> MixHarness {
    use super::clip_player_tests::{input, schedule_at, track_with};
    let mut samples: Vec<f32> = (0..120_000)
        .flat_map(|n| {
            let tone = (2.0 * std::f32::consts::PI * 1000.0 * n as f32 / 48_000.0).sin() * 0.1;
            [tone, tone]
        })
        .collect();
    if let Some(bad) = bad {
        for block in 0..30 {
            samples[block * 256 * 2] = bad;
        }
    }
    let buffer = Arc::new(AudioBuffer {
        samples,
        frames: 120_000,
    });
    // 120 BPM: 2 beats a second, so 5 beats hold the 2.5 s of the buffer.
    let clips = [(input(1, 0.0, 5.0, &buffer), buffer)];
    let harness = MixHarness::new(vec![track_with(schedule_at(120.0, true, &clips))]);
    harness.song_end_beats.set(32.0);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

#[test]
fn the_master_meter_recovers_after_inf_and_nan() {
    let clean = track_playing_clip_with(None);
    render_many(&clean, 256, 430);
    assert!(clean.master_level_lufs.get() > -40.0, "the clip sounds");
    for bad in [f32::INFINITY, f32::NAN] {
        let harness = track_playing_clip_with(Some(bad));
        render_many(&harness, 256, 30);
        assert!(harness.master_level_dbfs.get().is_finite(), "{bad}");
        assert!(harness.master_level_lufs.get().is_finite(), "{bad}");
        render_many(&harness, 256, 400);
        for (name, read, expected) in [
            (
                "LUFS",
                harness.master_level_lufs.get(),
                clean.master_level_lufs.get(),
            ),
            (
                "dB(A)",
                harness.master_level_dba.get(),
                clean.master_level_dba.get(),
            ),
        ] {
            assert!(
                read.is_finite() && (read - expected).abs() < 0.1,
                "{name} after the {bad} glitch {read}, clean {expected}"
            );
        }
    }
}

#[test]
fn the_metronome_does_not_move_the_master_meter() {
    let read = |metronome: bool| {
        let harness = MixHarness::new(vec![signal_track(SignalInstrument::new(false, 0.1))]);
        harness.playing.store(true, Ordering::Relaxed);
        harness
            .metronome_enabled
            .store(metronome, Ordering::Relaxed);
        let output = render_many(&harness, 512, 100);
        let click = output.iter().any(|s| s.abs() > 0.2);
        (
            click,
            harness.master_level_lufs.get(),
            harness.master_level_dba.get(),
            harness.master_level_dbfs.get(),
        )
    };
    let (click_on, lufs_on, dba_on, peak_on) = read(true);
    let (click_off, lufs_off, dba_off, peak_off) = read(false);
    assert!(click_on && !click_off, "the click sounds only when on");
    assert_eq!(lufs_on, lufs_off);
    assert_eq!(dba_on, dba_off);
    assert_eq!(peak_on, peak_off);
}

#[test]
fn a_plus_3_dbfs_peak_shows_plus_3_while_the_output_is_clipped() {
    let harness = MixHarness::new(vec![signal_track(SignalInstrument::new(false, 2.0))]);
    let output = render_many(&harness, 512, 20);
    let shown = harness.master_level_dbfs.get();
    assert!((shown - 3.0).abs() < 0.1, "the chart's peak reads {shown}");
    let out_peak = crate::metering::linear_peak(&output);
    assert!(out_peak <= 1.0, "the output is clipped, peak {out_peak}");
    assert!(
        harness.master_level_l_dbfs.get() <= 0.01,
        "the knob VUs stay post-clip"
    );
}

#[test]
fn the_master_lufs_falls_when_the_signal_ends() {
    let track = signal_track(SignalInstrument::new(false, 0.1));
    let harness = MixHarness::new(vec![track.clone()]);
    render_many(&harness, 256, 700);
    let playing = harness.master_level_lufs.get();
    assert!((playing + 23.0).abs() < 0.5, "{playing}");
    track.set_muted(true);
    render_many(&harness, 256, 700);
    assert_eq!(harness.master_level_lufs.get(), f32::NEG_INFINITY);
}

#[test]
fn a_mono_output_is_not_doubled() {
    let harness =
        MixHarness::with_channels(vec![signal_track(SignalInstrument::new(false, 0.1))], 1);
    let output = render_many(&harness, 256, 700);
    let expected = short_term_of(&output, 1, 48_000);
    let read = harness.master_level_lufs.get();
    assert!(
        (read - expected).abs() < 0.1,
        "mono reads {read}, one channel is {expected}"
    );
}

/// The engine fixture's instrument writes two channels, so a wider Master is driven by hand.
#[test]
fn a_master_with_more_than_two_outputs_shows_a_peak_on_any_channel() {
    let mut meter = crate::metering::LevelMeter::new(4, 48_000);
    let block: Vec<f32> = (0..4800)
        .flat_map(|i| {
            let v = 0.1 * (i as f32 * 0.13).sin();
            [v, v, 0.0, if i == 2000 { 1.5 } else { 0.0 }]
        })
        .collect();
    assert_eq!(
        meter.push(&block, 4),
        1.5,
        "an over on the fourth channel shows"
    );
    // Loudness reads the first pair only: the same pair on two channels agrees.
    let pair: Vec<f32> = block.chunks(4).flat_map(|f| [f[0], f[1]]).collect();
    let mut stereo = crate::metering::LevelMeter::new(2, 48_000);
    stereo.push(&pair, 2);
    assert_eq!(meter.short_term_lufs(), stereo.short_term_lufs());
}

#[test]
fn the_master_meter_allocates_nothing() {
    let harness = MixHarness::new(vec![signal_track(SignalInstrument::new(true, 0.2))]);
    let mut scratch = BlockScratch::new(333);
    for _ in 0..8 {
        harness.render_into(&mut scratch);
    }
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for _ in 0..200 {
        harness.render_into(&mut scratch);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after);
    assert!(harness.master_level_lufs.get().is_finite());
}

/// FNV-1a over the samples' bits.
fn hash_bits(samples: &[f32]) -> u64 {
    samples.iter().fold(0xcbf2_9ce4_8422_2325, |h, s| {
        (h ^ s.to_bits() as u64).wrapping_mul(0x100_0000_01b3)
    })
}

#[test]
fn a_centred_master_pan_with_the_click_renders_its_pinned_bits() {
    let harness = MixHarness::new(vec![signal_track(SignalInstrument::new(true, 0.3))]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.metronome_enabled.store(true, Ordering::Relaxed);
    let output = render_many(&harness, 4096, 8);
    assert!(output.iter().any(|s| s.abs() > 0.2), "the click is in it");
    // A golden pin of the live mix, recorded on the code before the click moved after the pan:
    // still valid because a centred pan multiplies by exactly 1.0.
    // Per system: the click's `sin` and `exp` (`metronome.rs`) come from the C maths library,
    // whose last bits differ between glibc and the MSVC runtime (pinned on Windows 2026-12-22).
    let pinned = if cfg!(windows) {
        12_061_667_745_141_989_588
    } else {
        13_044_187_164_775_604_861
    };
    assert_eq!(hash_bits(&output), pinned);
}

#[test]
fn the_click_is_not_panned_by_the_master() {
    let harness = MixHarness::new(Vec::new());
    harness.master_pan.set(0.0);
    harness.playing.store(true, Ordering::Relaxed);
    harness.metronome_enabled.store(true, Ordering::Relaxed);
    let output = render_many(&harness, 512, 4);
    let peak = |ch: usize| {
        output
            .iter()
            .skip(ch)
            .step_by(2)
            .fold(0.0f32, |m, s| m.max(s.abs()))
    };
    assert!(peak(0) > 0.2);
    assert_eq!(peak(0), peak(1), "the click is centred whatever the pan");
}

/// A Browser preview of `frames` frames of `value`, at `gain_db`.
fn play_preview(harness: &MixHarness, value: f32, frames: usize, gain_db: f32) {
    harness.preview.set_gain_db(gain_db);
    harness.preview.play(Arc::new(AudioBuffer {
        samples: vec![value; frames * 2],
        frames,
    }));
}

#[test]
fn a_preview_does_not_move_the_meter_point_readings() {
    let readings = |preview: bool| {
        let (_track, harness) = constant_master(100.0);
        if preview {
            play_preview(&harness, 0.9, 4096, 0.0);
        }
        for _ in 0..4 {
            harness.render_block();
        }
        (
            harness.master_level_dbfs.get(),
            harness.master_level_lufs.get(),
        )
    };
    assert_eq!(readings(true), readings(false));
}

#[test]
fn a_preview_is_heard_without_the_master_chains_delay() {
    let harness = MixHarness::new(Vec::new());
    harness
        .master_effects
        .edit(|slots| slots.push(latency_slot(4097)));
    play_preview(&harness, 0.5, 4096, 0.0);
    let output = harness.render_frames(64);
    assert!((output[0] - 0.5).abs() < 1e-5, "first sample {}", output[0]);
}

#[test]
fn a_preview_skips_the_master_effects() {
    let harness = MixHarness::new(Vec::new());
    harness
        .master_effects
        .edit(|slots| slots.push(master_slot(Box::new(DuckingEffect { gain: 0.25 }), 0)));
    play_preview(&harness, 0.5, 4096, -6.0);
    let want = 0.5 * decibel::db_to_gain(-6.0);
    let output = harness.render_frames(256);
    assert!(
        output.iter().all(|s| (s - want).abs() < 1e-5),
        "{:?}",
        &output[..4]
    );
}

#[test]
fn a_render_is_bit_identical_with_a_preview_playing() {
    let blocks = |preview: bool| {
        let (_track, harness) = constant_master(30.0);
        harness.render.enter_with_taps(&[], 64);
        if preview {
            play_preview(&harness, 0.9, 4096, 0.0);
        }
        harness.render_frames(512)
    };
    assert_eq!(blocks(true), blocks(false));
}

#[test]
fn the_preview_gain_scales_the_preview_and_nothing_else() {
    let mixed = |preview: Option<f32>| {
        let (_track, harness) = constant_master(10.0);
        harness.playing.store(true, Ordering::Relaxed);
        harness.metronome_enabled.store(true, Ordering::Relaxed);
        if let Some(db) = preview {
            play_preview(&harness, 0.25, 4096, db);
        }
        harness.render_frames(512)
    };
    let without = mixed(None);
    for db in [-24.0, 0.0] {
        let with = mixed(Some(db));
        let want = 0.25 * decibel::db_to_gain(db);
        for (i, (a, b)) in with.iter().zip(&without).enumerate() {
            assert!(
                (a - b - want).abs() < 1e-4,
                "{db} dB, sample {i}: {}",
                a - b
            );
        }
    }
}

#[test]
fn the_preview_gain_ramps_without_a_step() {
    let harness = MixHarness::new(Vec::new());
    play_preview(&harness, 0.5, 8192, 0.0);
    let steady = harness.render_frames(256);
    harness.preview.set_gain_db(-24.0);
    let ramped = harness.render_frames(256);
    let lowest = 0.5 * decibel::db_to_gain(-24.0);
    let max_step = (0.5 - lowest) / 256.0 * 1.01;
    let left: Vec<f32> = std::iter::once(steady[steady.len() - 2])
        .chain(ramped.chunks(2).map(|f| f[0]))
        .collect();
    assert!(
        left.windows(2).all(|w| (w[0] - w[1]).abs() <= max_step),
        "no step larger than {max_step}"
    );
    assert!(
        *left.last().unwrap() < lowest + 2.0 * max_step,
        "the block ends at the new gain"
    );
}

#[test]
fn a_preview_still_passes_the_final_clip_stage() {
    let (_track, harness) = constant_master(100.0);
    play_preview(&harness, 1.0, 4096, 0.0);
    let output = harness.render_frames(512);
    assert!(output.iter().all(|s| s.abs() <= 1.001), "over the ceiling");
}
