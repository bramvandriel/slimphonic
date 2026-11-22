//! What each of the 88 strings is made of: the resonators' frequencies, decay times and
//! weights, from a caller-supplied tuning. Pure functions of the key, so the bank's tests
//! can state the expected values independently.

/// Strings in the bank: A0 (key 0) to C8 (key 87), the piano's compass.
pub const KEYS: usize = 88;

/// Resonator slots per string (the bank's SIMD lane count): a pair of fundamentals and the
/// second partial; a string below A1 uses two.
pub const LANES: usize = 4;

/// The first key (A1) whose fundamental is a pair of slightly detuned resonators.
pub const PAIR_FROM_KEY: usize = 12;

/// Resonators in the whole bank: 88 fundamentals, 88 second partials, a second fundamental
/// from A1 up.
pub const RESONATORS: usize = KEYS * 2 + (KEYS - PAIR_FROM_KEY);

/// T60 in seconds of a damped string (damper on the string).
pub const DAMPED_T60: f64 = 0.1;

/// Undamped T60 of the lowest and the highest string; the keys between follow a geometric
/// ramp, as real strings' sustain falls steadily with register.
const UNDAMPED_T60_BASS: f64 = 10.0;
const UNDAMPED_T60_TREBLE: f64 = 2.0;

/// The pair's separation in cents at A1 and at C8, linear in the key between.
const PAIR_CENTS_LOW: f64 = 0.25;
const PAIR_CENTS_HIGH: f64 = 1.0;

/// How much faster the second partial dies than its fundamental.
const PARTIAL_T60_MULT: f64 = 0.6;
/// A pair's two members decay at these multiples of the string's T60: the faster one gives
/// the first stage of the two-stage decay, the slower one the tail.
const PAIR_T60_MULTS: [f64; 2] = [0.7, 1.4];

/// Inharmonicity B at A0, A1 ... A7 and C8 (key 0, 12, ... 84, 87): B(f0) = 0.001 (f0 / 440)^0.9,
/// the A4 value and slope Luthier's `background::stretch_table` test uses, so B rises about a
/// hundredfold from bass to treble as in measured pianos.
const B_KEYS: [usize; 9] = [0, 12, 24, 36, 48, 60, 72, 84, 87];
const B_VALUES: [f64; 9] = [
    8.2e-5, 1.5e-4, 2.8e-4, 5.4e-4, 1.0e-3, 1.9e-3, 3.5e-3, 6.5e-3, 7.6e-3,
];

/// One resonator of a string.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaneSpec {
    pub hz: f64,
    /// Multiple of the string's undamped T60 this resonator decays at.
    pub t60_mult: f64,
    /// Share of the string's unit input gain; 0 marks an unused slot.
    pub weight: f64,
}

const UNUSED: LaneSpec = LaneSpec {
    hz: 0.0,
    t60_mult: 1.0,
    weight: 0.0,
};

/// Equal temperament over A0..C8 with A4 at `a4_hz`: the tuning a caller without a stretch
/// passes to `Bank::new`.
pub fn equal_temperament(a4_hz: f32) -> [f32; KEYS] {
    std::array::from_fn(|k| (a4_hz as f64 * 2f64.powf((k as f64 - 48.0) / 12.0)) as f32)
}

/// Inharmonicity B of the string of `key`, log-interpolated over the table.
pub fn inharmonicity(key: usize) -> f64 {
    let key = key.min(KEYS - 1);
    let hi = B_KEYS
        .iter()
        .position(|&k| k >= key)
        .unwrap_or(B_KEYS.len() - 1);
    if B_KEYS[hi] == key || hi == 0 {
        return B_VALUES[hi];
    }
    let t = (key - B_KEYS[hi - 1]) as f64 / (B_KEYS[hi] - B_KEYS[hi - 1]) as f64;
    (B_VALUES[hi - 1].ln() * (1.0 - t) + B_VALUES[hi].ln() * t).exp()
}

/// The second partial of a string at `f0` with inharmonicity `b`: 2 f0 sqrt((1+4B)/(1+B)).
pub fn second_partial_hz(f0: f64, b: f64) -> f64 {
    2.0 * f0 * ((1.0 + 4.0 * b) / (1.0 + b)).sqrt()
}

/// Separation of a pair's two fundamentals in cents (0 below A1: a single resonator).
pub fn pair_separation_cents(key: usize) -> f64 {
    if key < PAIR_FROM_KEY {
        return 0.0;
    }
    let t = (key - PAIR_FROM_KEY) as f64 / (KEYS - 1 - PAIR_FROM_KEY) as f64;
    PAIR_CENTS_LOW + (PAIR_CENTS_HIGH - PAIR_CENTS_LOW) * t
}

/// Undamped T60 in seconds of the string of `key` (before any pair or partial multiple).
pub fn undamped_t60(key: usize) -> f64 {
    let t = key.min(KEYS - 1) as f64 / (KEYS - 1) as f64;
    UNDAMPED_T60_BASS * (UNDAMPED_T60_TREBLE / UNDAMPED_T60_BASS).powf(t)
}

/// T60 between the undamped and the damped one: geometric in the damped amount (0 free,
/// 1 damped), so half a damper is the geometric mean, which is how a half pedal sounds.
pub fn blended_t60(undamped: f64, damped_amount: f64) -> f64 {
    undamped.powf(1.0 - damped_amount) * DAMPED_T60.powf(damped_amount)
}

/// Pan position of `key` in 0 (left) .. 1 (right) after `width` (0 mono .. 1 full spread).
pub fn pan_position(key: usize, width: f64) -> f64 {
    0.5 + (key as f64 / (KEYS - 1) as f64 - 0.5) * width
}

/// The resonators of the string of `key`, its fundamental `f0` in Hz, in slot order: the
/// fundamental (a pair from A1 up), then the second partial, then unused slots.
pub fn string_lanes(key: usize, f0: f64) -> [LaneSpec; LANES] {
    let partial = LaneSpec {
        hz: second_partial_hz(f0, inharmonicity(key)),
        t60_mult: PARTIAL_T60_MULT,
        weight: 1.0,
    };
    if key < PAIR_FROM_KEY {
        let fundamental = LaneSpec {
            hz: f0,
            t60_mult: 1.0,
            weight: 1.0,
        };
        return [fundamental, partial, UNUSED, UNUSED];
    }
    let half = pair_separation_cents(key) / 2400.0;
    let member = |sign: f64, mult: f64| LaneSpec {
        hz: f0 * 2f64.powf(sign * half),
        t60_mult: mult,
        weight: 0.5,
    };
    [
        member(-1.0, PAIR_T60_MULTS[0]),
        member(1.0, PAIR_T60_MULTS[1]),
        partial,
        UNUSED,
    ]
}
