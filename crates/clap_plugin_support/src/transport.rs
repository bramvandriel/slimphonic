//! The host's transport for a block, read once and null-safe: playing or
//! not, the song position in beats, the tempo and its ramp, the loop. The
//! one place a bundled plugin reads `clap_process.transport`, and the one
//! place the beat at a frame inside a block is worked out
//! ([`HostTransport::beat_at`]), tempo ramps and loop wraps included, and the one place a
//! synced LFO's cycles are worked out from it ([`HostTransport::clock`]).

use clap_abi::{
    ClapEventTransport, ClapProcess, CLAP_BEATTIME_FACTOR, CLAP_TRANSPORT_HAS_BEATS_TIMELINE,
    CLAP_TRANSPORT_HAS_TEMPO, CLAP_TRANSPORT_HAS_TIME_SIGNATURE, CLAP_TRANSPORT_IS_LOOP_ACTIVE,
    CLAP_TRANSPORT_IS_PLAYING,
};

/// The lowest tempo [`HostTransport::beat_at`] integrates, so a long ramp
/// down never runs time backwards.
const MIN_TEMPO_BPM: f64 = 1.0;

/// One block's transport (see the top of this file).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HostTransport {
    pub playing: bool,
    /// The song position at the block's first frame, in beats; `None`
    /// without a beat timeline.
    pub song_pos_beats: Option<f64>,
    /// The tempo at the block's first frame; `None` without one, or for a
    /// tempo that is not finite and positive.
    pub tempo_bpm: Option<f64>,
    /// BPM added per frame through the block (a ramp); 0 without a tempo or
    /// for a value that is not finite.
    pub tempo_inc: f64,
    /// The active loop's start and end in beats, `None` without one.
    pub loop_beats: Option<(f64, f64)>,
    /// The meter's bar length in quarter notes (6/8 is 3); `None` without a
    /// time signature or for a zero one.
    pub quarters_per_bar: Option<f64>,
    /// The bar the block's first frame is in; `None` without a beat timeline and a time
    /// signature.
    pub bar: Option<Bar>,
}

/// Where the host's current bar starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    pub start_beats: f64,
    /// The host's count of bars, so a meter change leaves it counting.
    pub number: i32,
}

/// How long one cycle of a synced LFO lasts (`note_values::Length`, which this crate does
/// not depend on).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cycle {
    Quarters(f64),
    /// A multiple of the meter's bar.
    Bars(f64),
}

/// The block's transport; the default (stopped, nothing known) without a
/// process or a transport event.
///
/// # Safety
/// `proc` is null or the `clap_process` the host passed to `process`.
pub unsafe fn host_transport(proc: *const ClapProcess) -> HostTransport {
    let Some(proc) = proc.as_ref() else {
        return HostTransport::default();
    };
    let Some(t) = (proc.transport as *const ClapEventTransport).as_ref() else {
        return HostTransport::default();
    };
    let has = |flag: u32| t.flags & flag != 0;
    let beats = |fixed: i64| fixed as f64 / CLAP_BEATTIME_FACTOR;
    let tempo_bpm =
        (has(CLAP_TRANSPORT_HAS_TEMPO) && t.tempo.is_finite() && t.tempo > 0.0).then_some(t.tempo);
    let loop_beats = (has(CLAP_TRANSPORT_IS_LOOP_ACTIVE) && has(CLAP_TRANSPORT_HAS_BEATS_TIMELINE))
        .then(|| (beats(t.loop_start_beats), beats(t.loop_end_beats)))
        .filter(|(start, end)| end > start);
    let tsig = has(CLAP_TRANSPORT_HAS_TIME_SIGNATURE) && t.tsig_num > 0 && t.tsig_denom > 0;
    HostTransport {
        playing: has(CLAP_TRANSPORT_IS_PLAYING),
        song_pos_beats: has(CLAP_TRANSPORT_HAS_BEATS_TIMELINE).then(|| beats(t.song_pos_beats)),
        tempo_bpm,
        tempo_inc: if tempo_bpm.is_some() && t.tempo_inc.is_finite() {
            t.tempo_inc
        } else {
            0.0
        },
        loop_beats,
        quarters_per_bar: tsig.then(|| f64::from(t.tsig_num) * 4.0 / f64::from(t.tsig_denom)),
        bar: (tsig && has(CLAP_TRANSPORT_HAS_BEATS_TIMELINE)).then(|| Bar {
            start_beats: beats(t.bar_start),
            number: t.bar_number,
        }),
    }
}

impl HostTransport {
    /// The song position `frame` frames into the block, in beats: the
    /// block's position plus the beats the (ramping) tempo covers, wrapped
    /// back into the loop when the block crosses its end. `fallback_bpm`
    /// stands in for a missing tempo; without a beat timeline the count
    /// starts at 0.
    pub fn beat_at(&self, frame: f64, sample_rate: f64, fallback_bpm: f64) -> f64 {
        let start = self.song_pos_beats.unwrap_or(0.0);
        let tempo = self.tempo_bpm.unwrap_or(fallback_bpm);
        // The tempo at frame i is tempo + inc·i; the beats over frames
        // 0..f are their sum, (tempo·f + inc·f(f − 1)/2) / (60·sr), with the
        // ramp stopped where it would fall under the floor.
        let inc = self.tempo_inc;
        let f = if inc < 0.0 {
            frame.min(((tempo - MIN_TEMPO_BPM) / -inc).max(0.0))
        } else {
            frame
        };
        let ramped = tempo * f + inc * f * (f - 1.0).max(0.0) * 0.5;
        let held = (frame - f) * MIN_TEMPO_BPM;
        let beat = start + (ramped + held) / (60.0 * sample_rate);
        match self.loop_beats {
            Some((loop_start, loop_end)) if start < loop_end && beat >= loop_end => {
                loop_start + (beat - loop_end) % (loop_end - loop_start)
            }
            _ => beat,
        }
    }

    /// A synced LFO's cycles `frame` frames into the block. A bar cycle counts the host's bars
    /// and the position inside the bar, so it starts at phase 0 on every bar line whatever the
    /// meter did before; without bar data (and for note values) it counts from the song's
    /// start.
    pub fn cycles_at(&self, frame: f64, sample_rate: f64, fallback_bpm: f64, cycle: Cycle) -> f64 {
        let beat = self.beat_at(frame, sample_rate, fallback_bpm);
        match (cycle, self.bar, self.quarters_per_bar) {
            (Cycle::Quarters(quarters), ..) => beat / quarters,
            (Cycle::Bars(n), Some(bar), Some(per_bar)) => {
                (f64::from(bar.number) + (beat - bar.start_beats) / per_bar) / n
            }
            (Cycle::Bars(n), _, per_bar) => beat / (n * per_bar.unwrap_or(4.0)),
        }
    }

    /// The line of [`Self::cycles_at`] for the `len` frames from block frame `start`, as the
    /// cycles at `start` and the mean cycles per frame over them. The loop is left out of the
    /// rate (a wrap inside the segment is the next segment's start), so a tempo ramp stays
    /// inside it.
    pub fn clock(
        &self,
        start: usize,
        len: usize,
        sample_rate: f64,
        fallback_bpm: f64,
        cycle: Cycle,
    ) -> (f64, f64) {
        let straight = HostTransport {
            loop_beats: None,
            ..*self
        };
        let at = |t: &HostTransport, frame: usize| {
            t.cycles_at(frame as f64, sample_rate, fallback_bpm, cycle)
        };
        (
            at(self, start),
            (at(&straight, start + len) - at(&straight, start)) / len as f64,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap_abi::{ClapEventHeader, CLAP_EVENT_TRANSPORT};
    use std::ffi::c_void;

    fn transport(flags: u32, pos: f64, tempo: f64, inc: f64, lp: (f64, f64)) -> ClapEventTransport {
        let fixed = |b: f64| (b * CLAP_BEATTIME_FACTOR) as i64;
        ClapEventTransport {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventTransport>() as u32,
                time: 0,
                space_id: 0,
                event_type: CLAP_EVENT_TRANSPORT,
                flags: 0,
            },
            flags,
            song_pos_beats: fixed(pos),
            song_pos_seconds: 0,
            tempo,
            tempo_inc: inc,
            loop_start_beats: fixed(lp.0),
            loop_end_beats: fixed(lp.1),
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: 0,
            bar_number: 0,
            tsig_num: 4,
            tsig_denom: 4,
        }
    }

    fn read(t: &ClapEventTransport) -> HostTransport {
        let proc = ClapProcess {
            steady_time: -1,
            frames_count: 0,
            transport: t as *const _ as *const c_void,
            audio_inputs: std::ptr::null(),
            audio_outputs: std::ptr::null_mut(),
            audio_inputs_count: 0,
            audio_outputs_count: 0,
            in_events: std::ptr::null(),
            out_events: std::ptr::null(),
        };
        unsafe { host_transport(&proc) }
    }

    const ALL: u32 =
        CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_BEATS_TIMELINE | CLAP_TRANSPORT_IS_PLAYING;

    #[test]
    fn no_transport_gives_stopped_and_none() {
        let none = unsafe { host_transport(std::ptr::null()) };
        assert_eq!(none, HostTransport::default());
        assert!(!none.playing && none.song_pos_beats.is_none() && none.tempo_bpm.is_none());
        // Counting from 0 at the fallback tempo: 120 BPM is 2 beats a second.
        assert!((none.beat_at(48_000.0, 48_000.0, 120.0) - 2.0).abs() < 1e-12);
    }

    #[test]
    fn the_meter_reads_as_quarters_per_bar_only_with_its_flag() {
        let mut t = transport(ALL, 0.0, 120.0, 0.0, (0.0, 0.0));
        assert_eq!(read(&t).quarters_per_bar, None);
        t.flags |= CLAP_TRANSPORT_HAS_TIME_SIGNATURE;
        assert_eq!(read(&t).quarters_per_bar, Some(4.0));
        (t.tsig_num, t.tsig_denom) = (6, 8);
        assert_eq!(read(&t).quarters_per_bar, Some(3.0));
        t.tsig_denom = 0;
        assert_eq!(read(&t).quarters_per_bar, None);
    }

    /// 4/4 for one bar (beats 0..4), then 3/4 (bar 1 from beat 4): a one-bar cycle starts each
    /// bar at 0, where counting quarters from the song's start would be off by a third.
    #[test]
    fn a_bar_cycle_restarts_on_the_bar_line_after_a_meter_change() {
        let sr = 48_000.0;
        let mut t = transport(
            ALL | CLAP_TRANSPORT_HAS_TIME_SIGNATURE,
            7.0,
            120.0,
            0.0,
            (0.0, 0.0),
        );
        (t.tsig_num, t.bar_start, t.bar_number) = (3, (7.0 * CLAP_BEATTIME_FACTOR) as i64, 2);
        let t = read(&t);
        assert_eq!(t.bar.map(|b| (b.start_beats, b.number)), Some((7.0, 2)));
        // Bar 2 starts at beat 7 (4 + 3): the cycle is whole there and 0.5 a beat and a half on.
        let cycles = |frame| t.cycles_at(frame, sr, 120.0, Cycle::Bars(1.0));
        assert_eq!(cycles(0.0), 2.0);
        assert!((cycles(36_000.0) - 2.5).abs() < 1e-9);
        // Two bars to a cycle: the host's bar count decides which half it is.
        assert_eq!(t.cycles_at(0.0, sr, 120.0, Cycle::Bars(2.0)), 1.0);
        // A note value counts quarters from the start.
        assert_eq!(t.cycles_at(0.0, sr, 120.0, Cycle::Quarters(0.5)), 14.0);
        let (at, per_frame) = t.clock(0, 48_000, sr, 120.0, Cycle::Bars(1.0));
        assert_eq!(at, 2.0);
        assert!((per_frame * 48_000.0 - 2.0 / 3.0).abs() < 1e-9);
        // Without bar data it falls back to the song's start and the meter's length.
        let plain = HostTransport { bar: None, ..t };
        assert!((plain.cycles_at(0.0, sr, 120.0, Cycle::Bars(1.0)) - 7.0 / 3.0).abs() < 1e-12);
    }

    #[test]
    fn no_beats_flag_gives_no_position() {
        let t = read(&transport(
            CLAP_TRANSPORT_HAS_TEMPO,
            7.0,
            90.0,
            0.0,
            (0.0, 0.0),
        ));
        assert_eq!(t.song_pos_beats, None);
        assert_eq!(t.tempo_bpm, Some(90.0));
        assert_eq!(t.loop_beats, None);
    }

    #[test]
    fn non_finite_tempo_inc_reads_zero() {
        for inc in [f64::NAN, f64::INFINITY] {
            assert_eq!(
                read(&transport(ALL, 0.0, 120.0, inc, (0.0, 0.0))).tempo_inc,
                0.0
            );
        }
        // No tempo, no ramp.
        assert_eq!(
            read(&transport(0, 0.0, 120.0, 0.5, (0.0, 0.0))).tempo_inc,
            0.0
        );
    }

    /// The beat under a ramp is the sum of the per-frame tempos, as a
    /// frame-by-frame count gives it.
    #[test]
    fn beat_at_follows_a_ramp_in_closed_form() {
        let sr = 48_000.0;
        let t = read(&transport(ALL, 3.5, 100.0, 0.001, (0.0, 0.0)));
        let mut counted = 3.5;
        for i in 0..1024 {
            counted += (100.0 + 0.001 * i as f64) / (60.0 * sr);
        }
        assert!((t.beat_at(1024.0, sr, 120.0) - counted).abs() < 1e-9);
        assert_eq!(t.beat_at(0.0, sr, 120.0), 3.5);
        // A ramp down stops at the floor, never running time back.
        let down = read(&transport(ALL, 0.0, 2.0, -0.01, (0.0, 0.0)));
        let (a, b) = (
            down.beat_at(1000.0, sr, 120.0),
            down.beat_at(2000.0, sr, 120.0),
        );
        assert!(b > a, "{a} then {b}");
    }

    #[test]
    fn beat_at_wraps_at_the_loop_end() {
        let sr = 48_000.0;
        let flags = ALL | CLAP_TRANSPORT_IS_LOOP_ACTIVE;
        // 120 BPM from beat 7.9 in a loop of beats 4..8: 0.25 beats later
        // it is 0.15 past the end, so 4.15.
        let t = read(&transport(flags, 7.9, 120.0, 0.0, (4.0, 8.0)));
        assert_eq!(t.loop_beats, Some((4.0, 8.0)));
        assert!((t.beat_at(6000.0, sr, 120.0) - 4.15).abs() < 1e-9);
        // Before the end it is the plain position.
        assert!((t.beat_at(1200.0, sr, 120.0) - 7.95).abs() < 1e-9);
        // A block starting past the loop's end is not pulled back in.
        let past = read(&transport(flags, 9.0, 120.0, 0.0, (4.0, 8.0)));
        assert!((past.beat_at(0.0, sr, 120.0) - 9.0).abs() < 1e-12);
    }
}
