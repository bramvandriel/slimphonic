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
