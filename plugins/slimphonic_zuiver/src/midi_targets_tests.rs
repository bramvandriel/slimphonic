use crate::midi_targets::{MidiReadout, MidiTargets};
use clap_plugin_support::{HostTransport, NoteEvent, NoteMatch};

const SR: f64 = 48_000.0;
/// Frames in a millisecond.
const MS: usize = 48;
const C: u16 = 1;
const E: u16 = 1 << 4;
const G: u16 = 1 << 7;
/// MIDI On with nothing held, lingering or latched: no target, so nothing is corrected.
const NOTHING: Option<(u16, u16)> = Some((0, 0));

fn playing(tempo: f64) -> HostTransport {
    HostTransport {
        playing: true,
        tempo_bpm: Some(tempo),
        ..HostTransport::default()
    }
}

fn at_pos(pos: f64, tempo: f64) -> HostTransport {
    HostTransport {
        song_pos_beats: Some(pos),
        ..playing(tempo)
    }
}

fn rig(linger: f64) -> MidiTargets {
    let mut m = MidiTargets::new(SR);
    m.set_params(true, linger);
    m.begin_block(&playing(120.0), 0);
    m.end_block();
    m
}

fn on(m: &mut MidiTargets, key: u8) {
    on_ch(m, key, 0);
}

fn on_ch(m: &mut MidiTargets, key: u8, channel: i16) {
    m.event(&NoteEvent::On {
        key,
        channel,
        note_id: None,
        velocity: 1.0,
    });
}

fn off(m: &mut MidiTargets, key: u8) {
    off_ch(m, Some(key), None);
}

fn off_ch(m: &mut MidiTargets, key: Option<u8>, channel: Option<i16>) {
    m.event(&NoteEvent::Off {
        note: NoteMatch {
            key,
            channel,
            note_id: None,
        },
        release_velocity: None,
    });
}

/// One whole block of `frames`, the events applied by `events` first.
fn block(
    m: &mut MidiTargets,
    t: &HostTransport,
    frames: usize,
    events: impl FnOnce(&mut MidiTargets),
) {
    m.begin_block(t, frames);
    events(m);
    m.advance(frames);
    m.end_block();
}

#[test]
fn a_held_chord_is_what_attracts_and_keeps() {
    let mut m = rig(250.0);
    on(&mut m, 60);
    on(&mut m, 64);
    assert_eq!(m.masks_at(0), Some((C | E, C | E)));
}

#[test]
fn octaves_fold_to_one_class_held_until_the_last_octave_is_released() {
    let mut m = rig(0.0);
    on(&mut m, 60);
    on(&mut m, 72);
    off(&mut m, 60);
    assert_eq!(m.masks_at(0), Some((C, C)));
    off(&mut m, 72);
    assert_eq!(m.masks_at(0), NOTHING);
}

#[test]
fn nothing_played_is_no_target_and_midi_off_is_the_notes_set() {
    let mut m = rig(250.0);
    assert_eq!(m.masks_at(0), NOTHING, "empty masks, not the Notes set");
    m.set_params(false, 250.0);
    assert_eq!(m.masks_at(0), None, "None is the Notes set: MIDI Off only");
}

#[test]
fn a_released_note_lingers_for_the_linger_milliseconds() {
    let mut m = rig(250.0);
    on(&mut m, 60);
    off(&mut m, 60);
    m.advance(250 * MS - 100);
    assert_eq!(m.masks_at(0), Some((C, C)), "still lingering");
    m.advance(200);
    assert_eq!(m.masks_at(0), NOTHING, "gone after 250 ms");
}

#[test]
fn the_linger_length_does_not_follow_the_tempo() {
    // 250 ms is 12000 frames at 60, 120 and 240 BPM alike, also when the tempo changes midway.
    for tempo in [60.0, 120.0, 240.0] {
        let mut m = rig(250.0);
        m.begin_block(&playing(tempo), 0);
        on(&mut m, 60);
        off(&mut m, 60);
        m.advance(250 * MS - 50);
        assert_ne!(m.masks_at(0), NOTHING, "{tempo} BPM too short");
        m.advance(100);
        assert_eq!(m.masks_at(0), NOTHING, "{tempo} BPM too long");
    }
    let mut m = rig(500.0);
    on(&mut m, 60);
    off(&mut m, 60);
    block(&mut m, &playing(120.0), 250 * MS, |_| {});
    m.begin_block(&playing(30.0), 0);
    m.advance(250 * MS - 100);
    assert_ne!(m.masks_at(0), NOTHING);
    m.advance(200);
    assert_eq!(m.masks_at(0), NOTHING);
}

#[test]
fn a_tempo_ramp_does_not_stretch_a_linger() {
    let mut m = rig(250.0);
    let t = HostTransport {
        tempo_inc: -0.001,
        ..playing(120.0)
    };
    m.begin_block(&t, 24_000);
    on(&mut m, 60);
    off(&mut m, 60);
    m.advance(250 * MS - 50);
    assert_ne!(m.masks_at(0), NOTHING);
    m.advance(100);
    assert_eq!(m.masks_at(0), NOTHING);
}

#[test]
fn a_linger_keeps_a_note_but_does_not_attract_while_another_is_held() {
    let mut m = rig(250.0);
    on(&mut m, 60);
    on(&mut m, 64);
    off(&mut m, 64);
    assert_eq!(m.masks_at(0), Some((C, C | E)));
}

#[test]
fn lingering_notes_are_the_target_set_when_nothing_is_held() {
    let mut m = rig(250.0);
    on(&mut m, 60);
    on(&mut m, 67);
    off(&mut m, 60);
    off(&mut m, 67);
    assert_eq!(m.masks_at(0), Some((C | G, C | G)));
}

#[test]
fn each_linger_runs_on_its_own_timer() {
    let mut m = rig(250.0);
    on(&mut m, 60);
    off(&mut m, 60);
    m.advance(125 * MS);
    on(&mut m, 67);
    off(&mut m, 67);
    m.advance(125 * MS + 100);
    assert_eq!(m.masks_at(0), Some((G, G)), "C is over, G has 125 ms left");
}

#[test]
fn a_re_pressed_lingering_note_leaves_the_lingering_set() {
    let mut m = rig(250.0);
    on(&mut m, 60);
    off(&mut m, 60);
    on(&mut m, 64);
    assert_eq!(m.masks_at(0), Some((E, E | C)));
    on(&mut m, 60);
    off(&mut m, 64);
    // C is held again, E lingers from its own release; C's old timer is gone.
    m.advance(250 * MS + 100);
    assert_eq!(m.masks_at(0), Some((C, C)));
    let r = m.readout();
    assert_eq!(r.lingering[0], 0.0);
}

#[test]
fn a_note_on_never_makes_anything_linger() {
    let mut m = rig(1000.0);
    on(&mut m, 60);
    m.advance(3000 * MS);
    on(&mut m, 64);
    assert_eq!(m.readout().lingering, [0.0; 12]);
}

#[test]
fn latch_drops_a_legato_release_at_once() {
    let mut m = rig(2000.0);
    on(&mut m, 60);
    on(&mut m, 64);
    off(&mut m, 64);
    m.advance(60 * MS);
    assert_eq!(m.masks_at(0), Some((C, C)));
    assert_eq!(m.readout().lingering, [0.0; 12], "nothing lingers in Latch");
}

#[test]
fn latch_keeps_the_chord_at_the_last_release_until_the_next_note_on() {
    let mut m = rig(2000.0);
    on(&mut m, 60);
    on(&mut m, 64);
    on(&mut m, 67);
    off(&mut m, 67);
    m.advance(100 * MS);
    off(&mut m, 64);
    off(&mut m, 60);
    m.advance(48_000 * 30);
    assert_eq!(
        m.masks_at(0),
        Some((C | E, C | E)),
        "the chord when the last key went, without the key 100 ms earlier"
    );
    assert_eq!(m.readout().latched, C | E);
    on(&mut m, 62);
    assert_eq!(m.masks_at(0), Some((1 << 2, 1 << 2)), "a new chord");
    assert_eq!(m.readout().latched, 0);
}

#[test]
fn a_key_let_go_in_latch_stays_a_target_for_50_ms_while_others_are_held() {
    let mut m = rig(2000.0);
    for key in [60, 64, 67] {
        on(&mut m, key);
    }
    off(&mut m, 67);
    assert_eq!(m.masks_at(0), Some((C | E, C | E | G)));
    m.advance(60 * MS);
    assert_eq!(m.masks_at(0), Some((C | E, C | E)));
}

#[test]
fn a_chord_latched_before_does_not_join_the_next_one() {
    let mut m = rig(2000.0);
    on(&mut m, 60);
    on(&mut m, 64);
    off_ch(&mut m, None, None);
    m.advance(10 * MS);
    on(&mut m, 67);
    m.advance(10 * MS);
    off(&mut m, 67);
    assert_eq!(m.masks_at(0), Some((G, G)));
}

#[test]
fn latch_keeps_a_chord_whose_keys_come_up_within_50_ms() {
    let mut m = rig(2000.0);
    for key in [60, 64, 67] {
        on(&mut m, key);
    }
    for key in [67, 64, 60] {
        off(&mut m, key);
        m.advance(10 * MS);
    }
    assert_eq!(m.masks_at(0), Some((C | E | G, C | E | G)));
}

#[test]
fn latch_keeps_every_note_of_a_chord_released_together() {
    let mut m = rig(2000.0);
    on(&mut m, 60);
    on(&mut m, 64);
    off_ch(&mut m, None, None);
    assert_eq!(m.masks_at(0), Some((C | E, C | E)));
}

#[test]
fn leaving_latch_ends_the_latched_chord() {
    let mut m = rig(2000.0);
    on(&mut m, 60);
    off(&mut m, 60);
    m.set_params(true, 250.0);
    assert_eq!(m.masks_at(0), NOTHING);
}

#[test]
fn a_stop_clears_lingering_and_latched_notes() {
    for linger in [250.0, 2000.0] {
        let mut m = rig(linger);
        block(&mut m, &playing(120.0), 512, |m| {
            on(m, 60);
            off(m, 60);
        });
        assert_ne!(m.masks_at(0), NOTHING, "linger {linger}");
        let stopped = HostTransport {
            playing: false,
            ..playing(120.0)
        };
        block(&mut m, &stopped, 512, |_| {});
        assert_eq!(m.masks_at(0), NOTHING, "linger {linger}");
    }
}

#[test]
fn the_note_offs_a_stop_sends_start_no_linger_and_no_latch() {
    for linger in [250.0, 2000.0] {
        let mut m = rig(linger);
        block(&mut m, &playing(120.0), 512, |m| on(m, 60));
        let stopped = HostTransport {
            playing: false,
            ..playing(120.0)
        };
        block(&mut m, &stopped, 512, |m| off(m, 60));
        assert_eq!(m.masks_at(0), NOTHING, "linger {linger}");
        assert_eq!(m.readout().latched, 0);
    }
}

#[test]
fn a_start_clears_what_a_chord_played_while_stopped_left() {
    let mut m = rig(250.0);
    let stopped = HostTransport {
        playing: false,
        ..playing(120.0)
    };
    block(&mut m, &stopped, 512, |_| {});
    on(&mut m, 60);
    off(&mut m, 60);
    block(&mut m, &stopped, 512, |_| {});
    assert_ne!(m.masks_at(0), NOTHING, "a chord lingers while stopped");
    block(&mut m, &playing(120.0), 512, |_| {});
    assert_eq!(m.masks_at(0), NOTHING);
}

#[test]
fn a_steady_playing_block_clears_nothing() {
    let mut m = rig(500.0);
    block(&mut m, &at_pos(0.0, 120.0), 512, |m| {
        on(m, 60);
        off(m, 60);
    });
    let beats = |frames: f64| frames * 120.0 / (60.0 * SR);
    block(&mut m, &at_pos(beats(512.0), 120.0), 512, |_| {});
    assert_ne!(m.masks_at(0), NOTHING);
}

/// Two playing blocks: the second starts at `second`, the first at 0 and 512 frames long.
fn seek_to(second: f64, lp: Option<(f64, f64)>, first_frames: usize) -> bool {
    let mut m = rig(1000.0);
    let t = |pos: f64| HostTransport {
        loop_beats: lp,
        ..at_pos(pos, 120.0)
    };
    let start = lp.map_or(0.0, |(_, end)| end - 0.5);
    block(&mut m, &t(start), first_frames, |m| {
        on(m, 60);
        off(m, 60);
    });
    block(&mut m, &t(second), 512, |_| {});
    m.masks_at(0) == NOTHING
}

#[test]
fn a_seek_clears_and_the_expected_advance_does_not() {
    let beats = |frames: f64| frames * 120.0 / (60.0 * SR);
    // The first block starts at 0 (no loop), 512 frames.
    assert!(!seek_to(beats(512.0), None, 512), "the expected advance");
    assert!(
        !seek_to(beats(512.0) + 0.03, None, 512),
        "inside the tolerance"
    );
    assert!(
        !seek_to(beats(512.0) - 0.03, None, 512),
        "inside the tolerance, behind"
    );
    assert!(seek_to(beats(512.0) + 0.2, None, 512), "forward");
    assert!(seek_to(40.0, None, 512), "far forward");
    assert!(seek_to(-3.0, None, 512), "a negative position");
}

#[test]
fn without_a_beat_timeline_nothing_is_a_seek() {
    let mut m = rig(1000.0);
    block(&mut m, &playing(120.0), 512, |m| {
        on(m, 60);
        off(m, 60);
    });
    block(&mut m, &playing(120.0), 512, |_| {});
    assert_ne!(m.masks_at(0), NOTHING);
}

#[test]
fn a_loop_wrap_clears_nothing() {
    let lp = Some((0.0, 8.0));
    let t = |pos: f64| HostTransport {
        loop_beats: lp,
        ..at_pos(pos, 120.0)
    };
    // 24000 frames at 120 BPM is one beat: from 7.5 it wraps to 0.5.
    let mut m = rig(1000.0);
    block(&mut m, &t(7.5), 24_000, |m| {
        on(m, 60);
        off(m, 60);
    });
    block(&mut m, &t(0.5), 512, |_| {});
    assert_ne!(m.masks_at(0), NOTHING, "the wrap");
    // A host that wraps early lands on the loop start: still no clear.
    let mut m = rig(1000.0);
    block(&mut m, &t(7.0), 512, |m| {
        on(m, 60);
        off(m, 60);
    });
    block(&mut m, &t(0.0), 512, |_| {});
    assert_ne!(
        m.masks_at(0),
        NOTHING,
        "a backward jump onto the loop start"
    );
    // A jump to the middle of the loop is a seek.
    let mut m = rig(1000.0);
    block(&mut m, &t(7.0), 512, |m| {
        on(m, 60);
        off(m, 60);
    });
    block(&mut m, &t(3.0), 512, |_| {});
    assert_eq!(m.masks_at(0), NOTHING, "a seek inside the loop");
}

#[test]
fn midi_off_is_the_notes_set_and_clears_lingering_and_latched() {
    let mut m = rig(250.0);
    on(&mut m, 60);
    off(&mut m, 60);
    m.set_params(false, 250.0);
    assert_eq!(m.masks_at(0), None);
    on(&mut m, 64);
    assert_eq!(m.masks_at(0), None, "a held note is ignored too");
    assert_eq!(m.readout(), MidiReadout::default());
    m.set_params(true, 250.0);
    assert_eq!(
        m.masks_at(0),
        Some((E, E)),
        "held while Off, so held now; C is gone"
    );
    off(&mut m, 64);
    m.set_params(false, 250.0);
    off(&mut m, 64);
    m.set_params(true, 250.0);
    assert_eq!(m.masks_at(0), NOTHING);
}

#[test]
fn a_release_while_midi_is_off_starts_no_linger() {
    let mut m = rig(250.0);
    m.set_params(false, 250.0);
    on(&mut m, 60);
    off(&mut m, 60);
    m.set_params(true, 250.0);
    assert_eq!(m.masks_at(0), NOTHING);
}

#[test]
fn a_note_off_matches_by_key_and_channel() {
    let mut m = rig(0.0);
    on_ch(&mut m, 60, 0);
    on_ch(&mut m, 60, 1);
    off_ch(&mut m, Some(60), Some(0));
    assert_eq!(m.masks_at(0), Some((C, C)), "channel 1 still holds the key");
    off_ch(&mut m, Some(60), Some(2));
    assert_eq!(
        m.masks_at(0),
        Some((C, C)),
        "another channel's off does nothing"
    );
    off_ch(&mut m, Some(60), Some(1));
    assert_eq!(m.masks_at(0), NOTHING);
}

#[test]
fn a_choke_ends_the_note_and_a_wildcard_off_ends_all() {
    let mut m = rig(0.0);
    on(&mut m, 60);
    on(&mut m, 64);
    m.event(&NoteEvent::Choke(NoteMatch {
        key: Some(60),
        channel: None,
        note_id: None,
    }));
    assert_eq!(m.masks_at(0), Some((E, E)));
    off_ch(&mut m, None, None);
    assert_eq!(m.masks_at(0), NOTHING);
}

#[test]
fn a_repeated_note_on_is_one_note() {
    let mut m = rig(0.0);
    on(&mut m, 60);
    on(&mut m, 60);
    off(&mut m, 60);
    assert_eq!(m.masks_at(0), NOTHING);
}

#[test]
fn the_readout_shares_fall_from_one_to_zero_over_the_linger() {
    let mut m = rig(500.0);
    on(&mut m, 60);
    off(&mut m, 60);
    assert!((m.readout().lingering[0] - 1.0).abs() < 1e-6);
    m.advance(12_000);
    assert!((m.readout().lingering[0] - 0.5).abs() < 1e-3);
    m.advance(12_000);
    assert_eq!(m.readout().lingering[0], 0.0);
    let mut m = rig(250.0);
    on(&mut m, 60);
    on(&mut m, 64);
    assert_eq!(m.readout().held, C | E);
}

#[test]
fn hostile_input_stays_sane() {
    let mut m = rig(250.0);
    let mut seed = 1u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed >> 8
    };
    for i in 0..10_000 {
        let key = (next() % 200) as u8;
        let channel = (next() % 40) as i16 - 5;
        if i % 3 == 0 {
            off_ch(&mut m, Some(key), (next() % 2 == 0).then_some(channel));
        } else {
            on_ch(&mut m, key, channel);
        }
    }
    for tempo in [f64::NAN, 0.0, -5.0, f64::INFINITY, 1e12] {
        let t = HostTransport {
            tempo_bpm: Some(tempo),
            tempo_inc: f64::NAN,
            song_pos_beats: Some(-4.0),
            ..playing(120.0)
        };
        block(&mut m, &t, 4096, |_| {});
        assert!(m.frame() > 0);
        if let Some((attract, keep)) = m.masks_at(1_000_000) {
            assert!(attract & !0xFFF == 0 && keep & !0xFFF == 0 && attract & !keep == 0);
        }
    }
    off_ch(&mut m, None, None);
    assert_eq!(m.readout().held, 0);
}

#[test]
fn a_reset_forgets_held_notes_lingering_and_the_transport() {
    let mut m = rig(250.0);
    on(&mut m, 60);
    on(&mut m, 64);
    off(&mut m, 64);
    m.reset();
    assert_eq!(m.masks_at(0), NOTHING);
    assert_eq!(m.frame(), 0);
    assert_eq!(m.readout().held, 0);
}
