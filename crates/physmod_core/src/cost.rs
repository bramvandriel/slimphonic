//! The CPU budget (plan 21.1): nanoseconds of audio-thread time per host
//! sample, not grid points. Every voice is priced at note-on from the
//! constants below. Re-measure when the hardware or the inner loops
//! change, and update this table — nothing else holds these numbers.
//!
//! Measured 2026-09-27 by `tests/bench.rs` (`bench_instrument_costs`,
//! `cargo test --release`, whose profile is now the plugin's: opt-level
//! 2, LTO, one codegen unit) on the target machine (Ryzen 7 6800HS, one
//! core) in the **power-saver** profile, cpu0 at 1.4-2.0 GHz around the
//! runs (the minimum of three runs). The 2026-09-26 table was taken at
//! 0.62-0.72 GHz under thermal throttling and read 2-4x higher; this
//! laptop's clock swings 7x with profile and heat, so no static table is
//! right for long — the measured-time governor (plan 26 item 8) is what
//! keeps real time. Raw figures: network 80-89 ns (read off one held
//! voice: an idle instance sleeps); an Eco pluck 58-61 ns per voice, 8
//! low (E1..B1) 61-64 vs 8 high (C6..G6) 52-56 (the guard's energy sum
//! still walks the loop once per 32 samples); a High pluck 110-114 (its
//! second polarisation 52-53); a table bow 72-76 and an elasto-plastic
//! one 364-370 per voice; an extra unison string 59-61; vibrato +24-28 %
//! on 8 voices (unpriced); a sympathetic string 58-61; a background
//! resonator 1.33-1.39 (Wide, Eco); a fretted voice +25-26.
//!
//! Re-measured 2026-10-08 (`balanced`, three runs, the constants below
//! unchanged on purpose: the governor already reads 1.2-1.3 on a High
//! chord, and re-pricing would shrink every preset's polyphony by a
//! quarter): an Eco pluck 79-81 ns per voice (priced 60), a High pluck
//! 150-154 (119), its second polarisation 69-74 (52-53 then), an extra
//! unison string 85 (59-61 then), an elasto-plastic bow 344-345 Eco, 409-413
//! High (priced 315 / 375; 364-370 then), a table bow 98-103 on either tier
//! (77 priced; 72-76 then: the High tier's second polarisation is off for
//! it), a sympathetic string 59-61 (same), a fretted voice +27-33, vibrato
//! +5-7 % on 8 voices, the awake network 248-254 including the mics and
//! the residual FIR (priced 232). So a per-string regression crept in:
//! about +33 % per waveguide polarisation since 2026-09-27 (the pluck, the
//! second polarisation, the unison string and the table bow alike; the
//! elasto-plastic bow, dominated by its own solve, did not move), which the
//! per-string per-sample bookkeeping added since (`ring_dc`, `heard_lean`,
//! the relief, onset detection) is the candidate for; the clock is faster
//! now, not slower. The old "4 table bows (Eco)" line used keys 48-60,
//! which are elasto-plastic bows since the split: the bench now times both
//! bows on keys either side of E4.
//!
//! The budget is 35 % of the period, 7292 ns at 48 kHz (it was 2600 ns,
//! which held the 16 plucked voices of either tier but 5-7 notes of the
//! Concert Grand's three-string High hammers, ~330 ns a note: Bram's
//! play test, chords choked; then 5200, 25 %: `BUDGET_SHARE`).
//!
//! The FDTD figures are the spike's (`examples/spike.rs cost`); FDTD is
//! parked (plan 23) and only the spike uses them.

/// The budget: this share of the host's sample period (at 48 kHz 7.3 of
/// the 20.8 us a sample lasts), the same share at every rate. Fixed, not
/// a control (plan 27 #8): the governor divides it by the measured load,
/// so on a slow clock or a patch this table underprices fewer voices
/// fit, whatever the table says. It was 25 %: on power-saver the load
/// reads up to 3x and a pedalled 10-note Concert Grand chord (13-15 % of
/// the period, measured) shed its notes. 35 %, not more: one instance
/// then leaves two thirds of the period to the host, the other tracks
/// and the OS's jitter even at the governor's full budget, and the
/// measured-time governor still guards the real clock.
pub const BUDGET_SHARE: f64 = 0.35;
pub const BUDGET_NS_AT_48K: f64 = BUDGET_SHARE * 1e9 / 48_000.0;
/// One FDTD grid point, per sample.
pub const FDTD_POINT_NS: f64 = 1.3;
/// One waveguide polarisation (lines, loss, dispersion and tuning filters,
/// its junctions and port), per sample, before its loop's length ...
pub const WAVEGUIDE_STRING_NS: f64 = 54.0;
/// A retuned string (the tension glide, vibrato, a bend) reads its loop
/// through a fractional delay: measured +8.3 ns per polarisation on 16
/// held Grand notes (+16 % at 5.5 us a sample, balanced profile) while the
/// glide lasts, a note's first second or two; priced at half.
pub const GLIDE_NS: f64 = 4.0;
/// ... plus this per sample of its loop (fs / f0).
pub const LOOP_NS_PER_SAMPLE: f64 = 0.007;
/// The second polarisation, per excited string: one more waveguide.
pub const SECONDARY_NS: f64 = WAVEGUIDE_STRING_NS;
/// The elasto-plastic bow solve, per bowed string.
pub const BOW_NS: f64 = 255.0;
/// A hammer or pick collision solve, only while in contact (a few ms per
/// note), so not part of a voice's price.
pub const CONTACT_NS: f64 = 65.0;
/// A termination node (Fingered, Fretted) on both polarisations and the
/// fret's barrier, per string.
pub const TERMINATION_NS: f64 = 26.0;
/// The instance's fixed network with no voice sounding: main-node solve,
/// body bank, mic, voice bookkeeping (the residual body FIR apart, below).
/// Re-measured 2026-10-05 after the f32 banks (`bench_instrument_costs`,
/// balanced profile, three runs, cpu ~1.1-3.3 GHz; plucks read 59 ns a
/// voice, as the table): 190-191 ns awake, 108 of it without the
/// residual (was 85).
pub const NETWORK_NS: f64 = 110.0;
/// A placed sympathetic string: its waveguide plus its node's solve and
/// segment (plan 6.1), always running while placed.
pub const SYMPATHETIC_NS: f64 = 60.0;
/// One background resonator (plan 6.2), per sample. Re-measured with the
/// network above after the f32 banks: 0.96 ns (Wide, 291 resonators) to
/// 1.15 (Near, 75); was 1.36.
pub const BACKGROUND_MODE_NS: f64 = 1.1;
/// Retuning one background resonator (a Root glide, a Tuning or
/// Pure-Tempered move: plan 26 item 6), its string's pitch included:
/// 22.6 ns measured for the resonator (`bench_background_retune`) plus
/// its share of the string's powf.
pub const BACKGROUND_RETUNE_NS: f64 = 40.0;

/// Retuning the body's 32 modes (a Size, Thickness, Material or Holes
/// glide: once per 32-sample sub-block while it moves), and one more body
/// bank per sample while a Shape switch crossfades. Measured 2026-09-27 by
/// `tests/bench.rs` (`bench_body`), power-saver profile, the fastest of
/// four runs (cpu0 ~1.1 GHz; the others read 2.4-2.7x slower as the clock
/// fell): retune 1503 ns, a whole body tick (bank, shelf, leak) 41.8 ns.
/// Re-measured 2026-10-08 on `balanced` after the body began to cache its
/// reference response and work the level gain out once per knob move: the
/// retune 8603 ns before, 4290 after (the old 1503 had gone stale as
/// `level_norm`, `hold_wolves` and the open boards' radiation joined it).
/// Unit 6 re-measures the table in one process.
pub const BODY_RETUNE_NS: f64 = 4_300.0;
pub const BODY_BANK_NS: f64 = 42.0;
/// One rattle in play, per sample: its displacement readout, the board
/// contact's solve, and, unless it is parked on its rest (`Rattle::
/// is_parked`), the rest contact's solve (a powf) and its clink. Measured
/// by `tests/bench.rs` (`bench_cabinet`, balanced, 2026-10-05): a rattle
/// the board can't reach 52 ns unparked and 23 parked, a striking one
/// 36 ns (mostly in flight, off its rest), against a bare body tick of
/// 137 ns in that run (the residual FIR included). The physics review
/// measured 54 ns per resting rattle where this table said 33: priced at
/// that, so they err expensive.
pub const RATTLE_NS: f64 = 54.0;
/// A parked rattle (the same bench: 23 of the unparked 52 ns, scaled to
/// `RATTLE_NS`).
pub const RATTLE_PARKED_NS: f64 = 24.0;
/// The creak per sample (its strain follower, stick-slip and resonance;
/// its input is the bridge force times a compliance cached per retune):
/// 32 ns in the same bench run.
pub const CREAK_NS: f64 = 35.0;
/// The residual body FIR (plan 19.17) per sample while awake: a fixed
/// part (the per-sample head taps and bookkeeping) plus a part per tap of
/// the once-per-block tail (1024 taps at 48 kHz; twice both while a new
/// table crossfades in). Fitted to `tests/bench.rs` (`bench_residual`,
/// 2026-10-05, balanced profile): 82.5 ns per sample at 48 kHz, 124.5 at
/// 96 kHz, 212 at 192 kHz.
pub const RESIDUAL_NS: f64 = 39.0;
pub const RESIDUAL_TAP_NS: f64 = 0.042;

/// The mics (plan 9, 29) per sample, on top of `NETWORK_NS` (which
/// held the phase-1 mic, a few ns): both output chains (gains, case
/// leak, the hole and proximity shelves, the delay line's Lagrange read,
/// the far low-pass, DC blockers, clinks) and the body bank's second
/// listener. Measured by `tests/bench.rs` (`bench_mics`, balanced
/// profile, 2026-10-05, three runs): chains 30.0-33.4 ns, the bank heard
/// by two listeners 45.7-46.6 ns against 37.8-38.3 for one.
pub const MICS_NS: f64 = 40.0;
/// While a mic moves (a drag, automation, a Mics, Shape, Size or Holes
/// change): placed again and both listeners' per-mode weights worked out,
/// once per sub-block. 5.0-5.1 us in the same bench, so 156 ns a sample
/// while it lasts. A note landing at a new place along the bridge only
/// reworks the gains (unpriced, as the other sub-block work).
pub const MIC_MOVE_NS: f64 = 5_000.0;

/// A budget given at 48 kHz, per host sample at `sample_rate` (the same
/// share of a core at any rate: fewer nanoseconds per sample as the rate
/// rises).
pub fn budget_ns(budget_at_48k: f64, sample_rate: f64) -> f64 {
    budget_at_48k * 48_000.0 / sample_rate.max(1.0)
}

/// The Eco tier's table bow, per bowed string.
pub const TABLE_BOW_NS: f64 = 18.0;

/// Which bow, for pricing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bowing {
    None,
    Table,
    ElastoPlastic,
}

/// What one voice's strings are, for pricing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceShape {
    /// Excited strings (1..3).
    pub strings: usize,
    /// FDTD grid points in total (0: waveguide strings).
    pub fdtd_points: usize,
    /// Samples per period of the note (fs / f0): the loop's length.
    pub loop_samples: f64,
    pub bowing: Bowing,
    /// Second polarisations (the High tier).
    pub secondary: bool,
    /// A termination node at the nut.
    pub terminated: bool,
}

/// What one voice costs per host sample.
pub fn voice_ns(v: &VoiceShape) -> f64 {
    let strings = v.strings as f64;
    let polarisation =
        WAVEGUIDE_STRING_NS + GLIDE_NS + LOOP_NS_PER_SAMPLE * v.loop_samples.max(0.0);
    let string_cost = if v.fdtd_points > 0 {
        v.fdtd_points as f64 * FDTD_POINT_NS
    } else {
        strings * polarisation
    };
    let bow = strings
        * match v.bowing {
            Bowing::None => 0.0,
            Bowing::Table => TABLE_BOW_NS,
            Bowing::ElastoPlastic => BOW_NS,
        };
    // The first string of a unison only (`Engine::note_on`).
    let second = if v.secondary { polarisation } else { 0.0 };
    let termination = if v.terminated {
        strings * TERMINATION_NS
    } else {
        0.0
    };
    string_cost + second + bow + termination
}
