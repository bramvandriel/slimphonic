//! The playable instrument: voices on the waveguide engine (plan 23: the
//! spike's engine C; FDTD stays spike-only) played by a pick, a finger, a
//! hammer or a bow — the physical exciters with both string polarisations on the
//! High tier, the cheap ones without the second polarisation on Eco — all
//! on the cabinet template's two-way main node, the one-way modal body
//! driven by the node's force, each exciter's Mechanics layer and the
//! mics (one, or a pair to left and right, placed on the canvas). What a
//! plugin needs: `activate`, timed note and parameter events, block
//! `process` into two channels.
//!
//! Real-time rules: `activate` allocates everything; nothing after it
//! does (test 13). Deterministic from `activate` (test 8): voice RNGs are
//! seeded from (voice slot, note counter), and the counter restarts on
//! `activate` and on a transport start.
//!
//! Parameters are targets; physical values follow them per 32-sample
//! sub-block (plan 3), and the scheme coefficients are recomputed from
//! those, never interpolated. What a held note takes live: Damping and
//! Brightness (a loss-filter redesign, retuned so the pitch stays),
//! Output, the bow knobs, and pitch: Tuning, the channel
//! bend and vibrato retune the loop through its nut-side fractional read
//! (`WaveguideString::set_pitch_ratio`). Stiffness, the other exciter
//! knobs and Dynamics apply from the next note: the dispersion chain and
//! the exciter are set at note-on, and so is the damper (plan 17B), a pad
//! on each polarisation dropped on note-off unless Sustain holds it.

use crate::background::{self, BackgroundBank};
use crate::body::Body;
use crate::bridge::Template;
use crate::canvas::{self, Outline};
use crate::cost;
use crate::creak::{self, Creak};
use crate::defaults;
use crate::engine::{
    DamperSpec, Engine, EngineConfig, EngineStats, ExciterSpec, NoteError, NoteSpec, StringModel,
    SympatheticSpec, MAX_STRINGS, MAX_SYMPATHETIC, MAX_VOICES,
};
use crate::exciters::bow::FrictionParams;
use crate::exciters::damper::DamperParams;
use crate::exciters::hammer::{HammerParams, HammerRest};
use crate::exciters::plectrum::PlectrumParams;
use crate::fdtd_string::StringParams;
use crate::mechanics::{self, BowNoise, Knock, Scrape, Thump};
use crate::mics::{self, ChannelTargets, Mics, Scene};
use crate::params::{self, kv, sym, ParamValues};
use crate::playability::{self, BowModel};
use crate::rattle::{Rattle, CLINK_LISTEN};
use crate::residual::{self, ResidualKey, ResidualTable};
use crate::sympathetic::{self, Glide};
use crate::units;
use crate::waveguide_string::Termination;
use crate::xorshift::XorShift64Star;

mod governor;
mod sleep;
mod sym_strings;

/// The *Termination* presets (plan 17C): a fingertip (flesh: a soft
/// spring, some mass, lossy) and, fretted, a fret's stiff spring under
/// it. Scaled with each note's string (review R2: one 4 g / 3e5 N/m node
/// for every note put its resonance at 1.4 kHz, under the treble's
/// notes: -60 cents at D6 and the T60 collapsed above A5): the springs in
/// units of the string's own T / L, the node's resonance a fixed multiple
/// of the note, the flesh's loss in units of the string's impedance, so
/// every note sees the same termination relative to itself. Calibrated
/// to the old values at A3 (4 g, 3e5 N/m, 3 kg/s).
const STOP_STIFFNESS_TL: f64 = 285.0;
const FRET_STIFFNESS_TL: f64 = 2_850.0;
const STOP_RESONANCE_F0: f64 = 6.26;
const FLESH_RESISTANCE_R: f64 = 1.25;
/// Where the fret that buzzes sits (a fraction of the string from the
/// bridge): one fret short of the stopping fret at the nut end, 1 -
/// 2^(-1/12) = 5.6 % of the string toward the bridge (review R9: it sat at
/// 0.85, ~2.8 frets). At the default 0.3 mm gap E2 still slaps once at
/// v127 and never at v30 (test 32), as at 0.85.
const BUZZ_POSITION: f64 = 0.944;
/// The note the *Buzz gap* knob's value holds at (E2, test 32's note).
const BUZZ_REFERENCE_HZ: f64 = 82.406_889;
/// *Age* (plan 4.6): the largest unison drift of an excited string and of
/// a sympathetic or background one (cents), how much it dulls and
/// shortens the strings, and the false beats' stiffness jitter (above Age
/// 0.5).
const AGE_DRIFT_CENTS: f64 = 15.0;
const AGE_OTHER_DRIFT_CENTS: f64 = 8.0;
const AGE_DULLING: f64 = 0.4;
const AGE_SHORTENING: f64 = 0.25;
/// The per-string differences of a young unison: pitch (cents), stiffness
/// and strike strength, as the largest share either way.
const MICRO_DETUNE_CENTS: f64 = 0.3;
const MICRO_STIFFNESS: f64 = 0.05;
const MICRO_STRENGTH: f64 = 0.10;
const AGE_JITTER: f64 = 0.2;

/// A fixed number in -1..1 for (key, slot, what): Age's per-key drift is
/// the same on every render (plan 4.6: seeded from the note and string,
/// not the note-on counter).
pub fn age_draw(key: i64, slot: usize, what: u64) -> f64 {
    let mut x = (key as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (slot as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ what.wrapping_mul(0x1656_67B1_9E37_79F9);
    x ^= x >> 31;
    x = x.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 29;
    (x >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
}

/// *Bow grip* at 1 raises the bristles' corner by this many f0 at the
/// top of the force window. 3 until phase 4 unit 2's more mobile Rounded
/// node, where 3 f0 tipped the top of the knob into a louder, 11.6-cent
/// flat regime at 0.08 m/s (A3); 2 plays the knob within +2.9 / -0.8
/// cents there.
const BOW_GRIP_SPAN: f64 = 2.0;
/// The bristles' corner stays at or under this fraction of the rate:
/// near Nyquist the discrete bristle spring is stiffer than one time step
/// resolves (its corner no longer the one it was set to). 5 f0 passes it
/// above ~MIDI 107 at 48 kHz, 3 f0 above ~MIDI 115.
const BRISTLE_CORNER_MAX_FRACTION: f64 = 0.4;

/// Output trim (dB) per tier (Eco, High) and exciter (Pick, Finger,
/// Hammer, Bow), so the Init note (A3, v100) of every exciter is as loud
/// as the pick's on the same tier: BS.1770 loudness over its first
/// 400 ms (Bram #13; `tests/loudness.rs`). Eco's pick keeps its -2 dB
/// against High's (it peaked 2 dB hotter). The exciters had been left at
/// whatever level their physics gave: Eco's finger 5.0 LU and bow 4.4 LU
/// under its pick, High's finger 3.3 LU over. Eco's bow stops 0.5 LU
/// short: its loudest v127 stroke (C#6 at 6.5 cm) then peaks -3.5 dBFS,
/// under the single-voice ceiling. High's row also takes back what the
/// horizontal polarisation's share of the board drive added
/// (`engine::HORIZONTAL_RADIATION`, physics review A2), the same on
/// every Shape within 0.1 LU: pick 2.3, finger 2.4, hammer 1.7, bow 0.4
/// LU, so a tier switch keeps the loudness. Eco's hammer gives up 0.4 dB
/// (-0.4 LU re its pick) for the knee: the horizontal node, rung through
/// the node's rotation even on Eco, lifted its loudest v127 note (G3 on
/// Rounded at 17.5 cm) from -6.3 to -5.9 dBFS (`diag_headroom_survey`).
/// The hammers' last terms take back what Brightness's hardness
/// (`brightness_hardness`, x1.3 at the Init 0.6) added: 0.8 and 0.3 LU.
/// Eco's bow gives up 3.6 dB since its Init A3 bows elasto-plastic (the
/// split bow, `bow_model`), 3.6 LU over the table bow there.
const OUTPUT_TRIM_DB: [[f64; 4]; 2] = [
    [
        -2.0,
        -2.0 + 5.0 - 1.2,
        -2.0 + 1.4 - 0.4 - 0.8 + 0.4 + 0.3 - 17.1,
        -2.0 + 3.9 - 3.6,
    ],
    [-2.3, -3.3 - 2.4, -1.1 - 1.7 - 0.3 + 0.4 - 13.8, -1.2 - 0.4],
];
/// High's further trim (dB) per Shape (Upright, Rounded, Violin, Grand),
/// so the Init A3 at v100 is as loud on both tiers on every Shape, not
/// only on Rounded where `OUTPUT_TRIM_DB` was set: the second
/// polarisation and its node lift Violin's Init 1.1 LU more than
/// Rounded's, the open boards' 1.4 LU less (`tests/loudness.rs`'s
/// `diag_shape_levels`).
const HIGH_SHAPE_TRIM_DB: [f64; Template::COUNT] = [-0.5, 0.0, -1.1, -0.5, -0.5];
/// Output trim (dB) per Shape on both tiers: the open boards (Upright,
/// Grand) radiate their low modes through the acoustic short circuit
/// (`body::open_board_radiation`), which took 11.9 and 15.8 LU of the
/// Init A3 with the board's thump, and under 500 Hz follow its
/// acceleration (`body::acceleration_tilt`), 3.6 and 2.2 LU more; this
/// puts the note back at the Init level of the other Shapes (the Upright
/// within 0.1 LU of Rounded's, where it had sat 2 LU under). The
/// Upright's +1 dB since its wolves are held (`body::hold_wolves`): the
/// pair at 229 Hz under the Init A3 was one, and the note now sits 2 LU
/// under Rounded's rather than on that peak. The Violin's +4.4 dB since
/// its A0 and B1 pair were voiced down (`body::VIOLIN_B1_RADIATION`):
/// they carried the Init A3. A gain on the whole output, not the body's
/// trim: lifting the body alone over the strings' directs took back half
/// the evenness (the Three-String Violin's register sd 3.3 -> 4.4 LU).
/// Each Shape also gives back what the direct send's radiativity shelf
/// (`DIRECT_SHELF_DB`) added to the Init A3: -1.6 (-2.2 for the Upright's
/// v127 treble knee), 0, -1.95 and -2.3 dB.
const SHAPE_OUTPUT_TRIM_DB: [f64; Template::COUNT] =
    [17.5 + 1.0 - 2.2, 0.0, 4.4 - 1.95, 18.0 - 2.3, 16.5];

/// The bow's nearest point to the bridge (a fraction of the string), its
/// home (the Init bowing point) and how far above that point's force
/// window a stroke may press anywhere (Bram #10).
const BOW_MIN_BETA: f64 = 0.05;
const BOW_HOME_BETA: f64 = 0.25;
const BOW_FORCE_CEILING: f64 = 3.0;
/// Below this bowing point the bow slows in proportion, on High by the
/// square root of it (see `bow_force_speed`).
const BOW_QUIET_BELOW: f64 = 0.2;
/// The elasto-plastic bow's viscous friction s2 falls from the paper's
/// 0.4 kg/s (`FrictionParams`) as `(EP_S2_SPEED / speed)^EP_S2_SLOPE`
/// above the Init's bow speed, down to `EP_S2_MIN`, and its bristles'
/// corner rises by up to `EP_CORNER_LIFT` f0 as it falls. With the
/// paper's values a faster bow dragged the slip and played flat: the
/// Resonant Cello (0.25 m/s, now on this bow from C2 on Eco) a mean 39
/// cents over C2-B3 at
/// v45-v127 (worst -56), the Init A3 at 0.25 m/s -34. Now a mean 11
/// (worst -20) at periodicity >= 0.95, the Init within +-9 cents at
/// 0.08-0.25 m/s, bend or not. A fixed s2 of 0.05 tuned the Cello as
/// well but put the Init 11-33 cents sharp; a lift of 1.5-3 f0 let v127
/// strokes go aperiodic (0.68). The table bow is untouched.
const EP_S2_SPEED: f64 = 0.08;
const EP_S2_SLOPE: f64 = 3.5;
const EP_S2_MIN: f64 = 0.02;
const EP_CORNER_LIFT: f64 = 1.0;
/// The split bow (`Instrument::bow_model`): both tiers bow elasto-plastic
/// below this and with the table from it up (between D#4 and E4). Eco's
/// split sat between B3 and C4 until round 3: its table bow there spoke
/// in 290-500 ms on the Resonant Cello's C4-D#4 at v100 and stopped
/// sounding (-50 LU, aperiodic) at the faster strokes the bowed presets'
/// velocity shaping asks of a v127 note; the elasto-plastic bow speaks in
/// 20-30 ms there and plays them (+237 ns per such voice, as priced).
const ECO_EP_BOW_BELOW_HZ: f64 = 320.2;
const HIGH_TABLE_BOW_FROM_HZ: f64 = 320.2;
/// Above this the Eco table bow slows as 1/sqrt(f0) (C5; see
/// `bow_force_speed`).
const TABLE_BOW_TREBLE_HZ: f64 = 523.25;
const BOW_QUIET_HIGH: f64 = 0.5;
/// The table bow slows faster than in proportion: its near-bridge stroke
/// grows peakier (brighter) as well as louder, and at the loudness-matched
/// level (Bram #13) proportional slowing put a v127 Eco C6 at 3 cm over
/// -3 dBFS.
const BOW_QUIET_ECO: f64 = 1.5;

/// A background pitch move retunes the bank over this many sub-blocks.
const BG_RETUNE_SUB_BLOCKS: usize = 8;
/// The pedal thump's peak force into the body (N) at the default
/// Mechanics: -30 dB re the Init note (measured, test
/// `the_pedal_thumps_quietly`).
const PEDAL_THUMP_N: f64 = 0.067;
/// Most notes sounding at once (plan 4.1); the engine's other slots hold
/// stolen voices while they fade.
pub const POLYPHONY: usize = 16;
/// A voice this young (s) is a note being played now, not a tail: it is
/// stolen only when every other voice is as young (a chord's notes land
/// within a few ms of each other).
const STEAL_SPARE_S: f64 = 0.15;
/// Parameter smoothing grain (plan 3).
pub const SUB_BLOCK: usize = 32;
/// Timed events one `process` call can hold; more are dropped (counted).
pub const EVENT_CAPACITY: usize = 1024;
/// Physical parameters follow a knob over about this long.
const SMOOTHING_S: f64 = 0.02;
/// The channel bend follows its wheel over about this long.
const BEND_SMOOTHING_S: f64 = 0.005;
/// The pick's or finger's stroke into the second polarisation (plan 19.16,
/// the *Stroke* pill): Rest, toward the soundboard, or Free.
const REST_STROKE_SHARE: f64 = 0.2;
const FREE_STROKE_SHARE: f64 = 0.55;
/// A hammer's share (plan 19.16: 90/10), jittered +-5 % per key.
const HAMMER_SHARE: f64 = 0.1;
const HAMMER_SHARE_JITTER: f64 = 0.05;
/// *Brightness* voices the hammer's felt as well as the string's loss: the
/// hardness times `BRIGHT_HARDNESS_SPAN^(2 b - 1)` above the knob's middle
/// and `DULL_HARDNESS_SPAN^(2 b - 1)` below it. On the string's loss alone
/// the knob never reached the attack (the Grand's C4 at Brightness 0.3 and
/// 1.0: a 502 vs 507 Hz centroid), the felt leaving the bare string 28 dB
/// down at 2 kHz. The top span is the smaller one: x8 put the Grand's C6
/// at v127 on a 7 kHz centroid half a second in, metallic; x4 leaves it
/// bright (C4 v100 at 0.1 s: 326 -> 700 Hz).
const BRIGHT_HARDNESS_SPAN: f64 = 4.0;
const DULL_HARDNESS_SPAN: f64 = 8.0;

fn brightness_hardness(brightness: f64) -> f64 {
    let span = if brightness >= 0.5 {
        BRIGHT_HARDNESS_SPAN
    } else {
        DULL_HARDNESS_SPAN
    };
    span.powf(2.0 * brightness.clamp(0.0, 1.0) - 1.0)
}

/// Above the Brightness knob's middle the fingertip's release
/// (`PlectrumParams::release_cap`) lasts at most `FINGER_RELEASE_PERIODS
/// / (2 b - 1)^2` of the string's period, b the voiced Brightness: the
/// pad's 1.2 ms roll-off outlasted a treble period and left the Concert
/// Harp's centroid near f0 from C4 up (G6 -40 dB in its first 0.2 s)
/// whatever Brightness said. At the Harp's 0.9 0.09 of a period (C5
/// 573 -> 1 kHz); at the Init's 0.6 1.4 periods, only past ~A6, so the
/// finger's voicing law (`defaults::FINGER_DEPTH_SLOPE`, which digs
/// deeper up the neck against the roll-off) still holds there; a cap
/// for every Brightness put the Init's compass 8.7 dB apart.
const FINGER_RELEASE_PERIODS: f64 = 0.055;

fn finger_release_cap(brightness: f64, f0: f64) -> f64 {
    let lean = (2.0 * brightness - 1.0).clamp(0.0, 1.0);
    if lean > 0.0 {
        FINGER_RELEASE_PERIODS / (lean * lean * f0)
    } else {
        f64::INFINITY
    }
}

/// A hammered note's unison by key (`Instrument::strings_at`): one string
/// under E1, two under G#2.
const MONOCHORD_BELOW_KEY: u8 = 28;
const BICHORD_BELOW_KEY: u8 = 44;

/// "Unit excitation": MIDI velocity 100 (plan 4.2).
const REFERENCE_VELOCITY: f64 = 100.0 / 127.0;
/// What the mics' scene is keyed on: Mics, Shape, Size, Holes, the latest
/// note's place, the rattles in play, the mic knobs and the rattles'
/// places.
const MIC_PLACE_LEN: usize = 4 + params::MAX_MICS * params::mic::COUNT;
const MIC_SCENE_LEN: usize = MIC_PLACE_LEN + 3 + 2 * params::MAX_RATTLES;

/// Mechanics sends (plan 4.5: mostly to the mic, a little into the body;
/// the hammer's knock at -12 dB into the body, the scrape lower).
const MECHANICS_TO_MIC: f64 = 2.0;
const SCRAPE_TO_BODY: f64 = 0.25;
const KNOCK_TO_BODY: f64 = 0.5;
/// Scrape peak at Mechanics 1, relative to the pick's release force.
const SCRAPE_FORCE_RATIO: f64 = 0.5;
/// A fingertip's rub is softer and longer than a nail's scrape.
const FINGER_SCRAPE_RATIO: f64 = 0.15;
const FINGER_SCRAPE_S: f64 = 0.008;
/// Knock peak at Mechanics 1, relative to the hammer's peak force. The
/// knock is a 1 ms click: at the 0.05 it had, it sat ~38 dB under the
/// pick's scrape at full Mechanics and the hammer had no Mechanics layer
/// to hear (Bram #3); at 1 it sits ~12 dB under the scrape.
const KNOCK_FORCE_RATIO: f64 = 1.0;
/// The knock is the key and shank stopping: its size follows the strike's
/// momentum over at least this long (s), whatever the felt, or the
/// treble's hard felt, contacting for 0.5-1 ms, knocked twice as loud as
/// the middle over a tone 15 dB weaker (the Old Upright's top octave at
/// v127 peaked over the -6 dBFS knee on its knock). The Init's A3 at
/// v100, where the Mechanics trims are matched (`tests/mechanics_level.
/// rs`), contacts 3.1 ms: its knock is as it was.
const KNOCK_CONTACT_S: f64 = 0.003;
/// ... and the head that knocks is a real one, lighter up the treble:
/// above A4 its mass falls as plan 4.2's (440 / f0)^0.3, not the strings'
/// voicing law's (440 / f0)^-0.1 (`defaults::HAMMER_MASS_SLOPE`): this
/// is the difference.
const KNOCK_TREBLE_SLOPE: f64 = 0.4;
/// The Mechanics layers' trim (dB) per tier (Eco, High) and exciter
/// (Pick, Finger, Hammer, Bow), so the knob sets the same ratio of layer
/// to string on each: the layer alone at its loudest 100 ms against the
/// string's first 400 ms, BS.1770 (Bram #14, `tests/mechanics_level.rs`),
/// matched to the pick's. Before, at Mechanics 0.5, re the string: Eco
/// Pick -21.2, Finger -27.2, Hammer -35.8, Bow -14.8 LU (the hair noise
/// runs all stroke); High Pick -19.4, Finger -33.8, Hammer -36.6, Bow
/// -29.8 LU. High's bow 1 dB less since the mic stopped delaying both
/// paths (it read 2.0 LU over the pick at 0.5, the test's limit). Eco's
/// bow 2.1 dB more since its window's top came down under 314 Hz
/// (`playability`, Bram's play test #5): the Init A3 bows 30 % lighter.
const MECHANICS_TRIM_DB: [[f64; 4]; 2] =
    [[0.0, 6.0, 14.6 + 3.1, -4.3], [0.0, 14.4, 17.2 - 1.5, 9.4]];
/// The bow hair's Mechanics trim follows the bow, not the tier (the split
/// bow): the table bow presses several times harder, so its row is Eco's
/// and the elasto-plastic bow's High's. With the tier's, a table-bowed
/// High note's hair sat 13.7 dB hotter than on Eco and took its
/// periodicity from 0.99 to 0.67-0.89.
fn bow_hair_gain(model: BowModel) -> f64 {
    let tier = usize::from(model == BowModel::ElastoPlastic);
    db_to_gain(MECHANICS_TRIM_DB[tier][ExciterKind::Bow as usize])
}
/// A bowed note's level follows its velocity as heard, not only as
/// bowed: `BOW_HEARD_SPAN_DB` x Dynamics per unit of the velocity's lean
/// from v100 (`NoteSpec::heard`, a gain on what the board and the directs
/// hear). A player's pp to ff spans ~20-25 dB; bow speed, force and
/// contact point gave the presets ~14 (v45 to v127), and could give no
/// more: a slower stroke leaves Helmholtz motion (the elasto-plastic bow
/// under ~0.05 m/s), a faster one leaves the window. v100 is as bowed.
fn bow_heard_db(dynamics: f64, lean: f64) -> f64 {
    BOW_HEARD_SPAN_DB * dynamics * lean
}
const BOW_HEARD_SPAN_DB: f64 = 25.0;
/// Bow-hair noise at Mechanics 1, relative to the bow's normal force at
/// its bow speed of slip.
const BOW_HAIR_RATIO: f64 = 0.02;
/// A hammer's strike speed across the velocity range, 0.2..6 m/s at full
/// Dynamics (plan 4.3), log.
const HAMMER_SPEED_SPAN: f64 = 30.0;
/// The physical hammer's head (High) is held no heavier than what the
/// strings' static spring under it, T / (x (1 - x) L), throws back within
/// `HAMMER_THROW_PERIODS` of the string's period: a mass on that spring
/// turns round in pi sqrt(m x (1 - x) L / T). The strings here are longer
/// than a grand's in the treble (`units::string_length`, L ~ f0^-0.7
/// against a real scale's ~f0^-0.9 there) and each gets the whole head (a
/// real one is shared by its unison), so from about E4 up the head stayed
/// on the strings for more than a period: it rode them and took most of
/// the strike's energy back, and the Concert Grand's register fell ~14 dB
/// over E4-D#5, the tone of its top two octaves weak (the Eco pulse, with no
/// string to ride, never did). A voicer keeps a treble head light for the
/// same reason. At 0.7 the Concert Grand from C4 down plays as before.
/// Returns kg.
fn hammer_mass_cap(string: &StringParams, position: f64, head: &HammerParams) -> f64 {
    let len = units::string_length(string.f0, string.length_a4);
    let x = position.clamp(0.01, 0.99);
    let spring = string.tension / (x * (1.0 - x) * len);
    let turn = HAMMER_THROW_PERIODS / (std::f64::consts::PI * string.f0);
    let cap = (turn * turn * spring).min(head.mass);
    // Only where the strings' spring, not the felt's, holds the head: its
    // ride (turning on the strings alone) outlasting the felt's own
    // contact. Under a soft felt (the Init's: its contact ~1.4x the ride)
    // the felt holds it however light, and a lighter head only struck
    // softer (the Init hammer's C7 -16 dB).
    let ride = std::f64::consts::PI * (head.mass / spring).sqrt();
    let w = ((ride / head.rigid_contact_time() - 1.0) / HAMMER_RIDE_BLEND).clamp(0.0, 1.0);
    head.mass * (cap / head.mass).powf(w)
}
/// How long (string periods) the head may ride the strings.
const HAMMER_THROW_PERIODS: f64 = 0.7;
/// The cap comes in as the ride outlasts the felt's contact by 0 to this
/// share (the Concert Grand's treble: 1.6-1.9x).
const HAMMER_RIDE_BLEND: f64 = 0.5;
/// A head held lighter (`hammer_mass_cap`, by m / cap) comes in faster,
/// by (m / cap)^this: between the same speed (0, which left the treble's
/// tone 5 LU under the register) and the strike's energy kept (0.5, which
/// took single v127 notes 3-4 dB over the -6 dBFS knee).
const HAMMER_HEAD_SPEED: f64 = 0.22;
/// ... and its felt softens toward what keeps its rigid contact time (an
/// exponent on that factor): a lighter, faster head on the same felt
/// shortens the pulse, and at 0 C6 at v127 went metallic (4.3-4.6 kHz
/// centroid over 0.2-0.8 s, 3.6 before); at 1 the treble lost the lift
/// with its brightness.
const HAMMER_FELT_FOLLOWS: f64 = 0.5;
/// A soft strike's felt contact at most this many times its key's v100
/// contact (see `note_spec`): a real pp strike stays on the string about
/// 1.5x as long as an mf one (Askenfelt & Jansson).
const SOFT_CONTACT_SPAN: f64 = 1.3;
/// ... and no longer than this many of its string's periods (unless its
/// v100 strike already is): the string's reflected wave throws a real
/// hammer off within about a period, and a half-sine pulse of 1.5
/// periods nulls the note's fundamental (the Eco pulse has no string to
/// throw it off, so it needs the bound).
const SOFT_CONTACT_PERIODS: f64 = 1.0;
/// The macros' fixed bundles (plan 13): each Key/Vel slider's value per
/// unit of its macro while attached, by pair (`params::kv`). *Dynamics*
/// drives the Vel sliders: a harder note digs deeper with a stiffer pick,
/// strikes with harder felt, bows harder, a little faster and nearer the
/// bridge (and every exciter touches a little nearer it), and rings
/// brighter (Bram's phase-1 note, plan 18: velocity should brighten, not
/// only louden). The bow's lean on force stays inside the pitch-capped
/// window (`bow_force_speed`).
/// Every share stays <= 1, so the sliders never clip below full Dynamics;
/// the pairs' decade spans carry the strength (`params::KEY_VEL_PAIRS`).
/// *Key follow* drives the Key sliders: higher notes die sooner and a
/// little darker.
const DYNAMICS_BUNDLE: [f64; kv::COUNT] = [
    1.0,  // protrusion
    1.0,  // pick stiffness
    0.0,  // hammer mass
    1.0,  // hardness
    1.0,  // bow force
    0.24, // bow speed (0.6 at the pair's old 0.6 decades)
    -0.5, // position (toward the bridge)
    0.0,  // damper mass
    0.0,  // damper position
    0.0,  // damping
    1.0,  // brightness
];
const KEY_FOLLOW_BUNDLE: [f64; kv::COUNT] = [
    0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, // damping
    -0.5, // brightness
];

/// What an attached Key/Vel slider `id` reads with the macros at
/// `dynamics` and `key_follow` (`None` for any other id). Pure, so the
/// plugin's main thread can show the value the audio thread uses.
pub fn macro_share(id: u32, dynamics: f64, key_follow: f64) -> Option<f64> {
    let (pair, vel) = params::key_vel(id)?;
    let share = if vel {
        DYNAMICS_BUNDLE[pair] * dynamics
    } else {
        KEY_FOLLOW_BUNDLE[pair] * key_follow
    };
    Some(share.clamp(-1.0, 1.0))
}

/// The damper pad's Release knob range: the soft end scaled by up to 20x
/// in mass (capped at 10 g) and 20^0.25 in holding force. The lever's
/// cruise speed does not follow Release: a hard landing is a knock the
/// tone path carries to the bridge (measured +5 dB re the note's attack at
/// Release 1), so Release sets how firmly the pad holds, not how it lands.
const DAMPER_SOFT_MASS_KG: f64 = 0.002;
const DAMPER_MAX_MASS_KG: f64 = 0.010;
const DAMPER_LANDING_SPEED: f64 = 0.02;
const DAMPER_RELEASE_SPAN: f64 = 20.0;
/// Strings decay faster the higher they sit: T60 follows (220 Hz / f0)^0.4
/// (the review's (440/f0)^0.4 about the A3 the presets are voiced at, so
/// the Damping knob is the A3's T60 and no preset moves there): a C2 rings
/// 1.6 times, a C6 0.5 times, a C7 0.4 times as long. Key follow only
/// deviates from the law.
const T60_PITCH_EXPONENT: f64 = 0.4;
const T60_PITCH_REF_HZ: f64 = 220.0;

fn pitch_t60(key: u8) -> f64 {
    (T60_PITCH_REF_HZ / units::midi_to_hz(f64::from(key))).powf(T60_PITCH_EXPONENT)
}

/// The phantom partials' gain (N per N^3: the square of the bridge force
/// times its running level, over `PHANTOM_ENV_S`, so the term grows as the
/// cube of how hard the note is struck, 27 dB from v40 to v127 where a
/// square would give 18), and the running mean's pole.
const PHANTOM_GAIN: f64 = 0.0015;
const PHANTOM_ENV_S: f64 = 0.01;
const PHANTOM_DC_A: f64 = 1e-3;

/// Tension modulation: a hard-struck string is stretched while it swings
/// and sounds sharp, settling as the swing dies. Cents per unit of the
/// voice's ringing power (`Engine::voice_ring_power`), the most it may
/// reach, how fast it follows (s), and the smallest pitch change worth a
/// retune.
const GLIDE_CENTS_PER_RING: f64 = 0.115;
const GLIDE_EXPONENT: f64 = 0.7;
const GLIDE_MAX_CENTS: f64 = 12.0;
const GLIDE_EASE_S: f64 = 0.02;
const GLIDE_EVERY: usize = 4;
const GLIDE_FLOOR_CENTS: f64 = 0.03;
const GLIDE_RETUNE_STEP: f64 = 2.3e-6;

/// Body output per unit of the body bank's velocity sum; with it the
/// body reads at unit level. Calibrated on the Init patch at A3, v100
/// (tests/instrument.rs, `init_patch_sits_at_the_init_level`).
const BODY_TO_OUTPUT: f64 = 150.0;
/// Bridge force (N) to the same unit level as the body, before the mic's
/// direct gain (`mics::DIRECT_GAIN_DB`); calibrated the same way.
const FORCE_TO_OUTPUT: f64 = 1.75;
/// Radiativity: a real body radiates the strings' upper partials far more
/// efficiently than its fundamental modes, where the bridge-to-output
/// transfer here was flat at about -14 dB re the fundamental above ~600 Hz
/// (the directs only). The strings' direct send gets this first-order high
/// shelf, `DIRECT_SHELF_DB` above `DIRECT_SHELF_HZ` (review C1); the
/// mechanics layers, which are not string partials, skip it.
const DIRECT_SHELF_DB: f64 = 6.0;
const DIRECT_SHELF_HZ: f64 = 600.0;
/// Overall gain that puts the Init patch's A3 at v100 at -12 dBFS peak
/// before `OUTPUT_HEADROOM_DB`.
const OUTPUT_CALIBRATION: f64 = 0.0666;
/// Headroom (dB) under the output stage's knee, so the soft ceiling is a
/// rarely touched safety net and not part of the normal sound (Bram
/// 2026-10-05: about 9 dB less overall, a quieter Violin only). The
/// loudest single v127 note on any tier, Shape, exciter and position
/// but the Violin's reached +2.7 dBFS before it (Eco Rounded hammer at
/// 17.5 cm, G3; `tests/loudness.rs`'s `diag_headroom_survey`), so this
/// puts every such note at least 0.3 dB under the -6 dBFS knee; the
/// Violin's wolf (+8.1) takes `body::VIOLIN_LEVEL_DB` too. The Init A3
/// at v100 sits at -12 + this dBFS. Only loud chords reach the ceiling.
pub const OUTPUT_HEADROOM_DB: f64 = -9.0;
/// The Init patch's A3 at v100, peak dBFS (plan 18's -12, less the
/// headroom); the level tests hold every exciter and Shape to it (the
/// Violin less its `body::VIOLIN_LEVEL_DB`).
pub const INIT_PEAK_DBFS: f64 = -12.0 + OUTPUT_HEADROOM_DB;

/// The *Exciter* pill: what plays the string.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExciterKind {
    #[default]
    Pick,
    Finger,
    Hammer,
    Bow,
}

impl ExciterKind {
    /// From the *Exciter* parameter's value (`params::EXCITER_LABELS`).
    pub fn from_param(value: f64) -> Self {
        match value.round() as i64 {
            1 => Self::Finger,
            2 => Self::Hammer,
            3 => Self::Bow,
            _ => Self::Pick,
        }
    }

    /// The two knob ids the pane's Play row shows for this exciter.
    pub fn knobs(self) -> [u32; 2] {
        match self {
            Self::Pick => [params::PROTRUSION, params::PICK_STIFFNESS],
            Self::Finger => [params::FINGER_DEPTH, params::FINGER_STIFFNESS],
            Self::Hammer => [params::HARDNESS, params::HAMMER_MASS],
            Self::Bow => [params::BOW_FORCE, params::BOW_SPEED],
        }
    }
}

/// What a note needs beside its `NoteSpec`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NoteExtras {
    pub kind: ExciterKind,
    /// This note's Key/Vel factors on the Brightness and Damping knobs,
    /// so a held note follows the knobs.
    pub brightness_factor: f64,
    pub damping_factor: f64,
    /// The force scale (N) its Mechanics layer is sized from: the pick's
    /// release force, the hammer's peak force, the bow's normal force.
    pub mechanics_force: f64,
    /// A bowed note's Key/Vel factors on the *Bow speed* and *Bow force*
    /// knobs, so a held bow follows the knobs.
    pub bow_speed_factor: f64,
    pub bow_force_factor: f64,
    /// Which bow a bowed note plays (`Instrument::bow_model`), kept so a
    /// held bow follows the knobs in its own force window.
    pub bow_model: BowModel,
    /// The excited-string object the note plays on (Strings voice mode;
    /// 0 in Poly, where it plays them all).
    pub slot: usize,
    /// Where the note sits along the bridge line, from the A4 spot (m,
    /// *Key spread*).
    pub bridge_x: f64,
    /// Its `NoteSpec::heard`: a bow's hair is heard as its strings are.
    pub heard: f64,
}

/// One note's vibrato (plan 17F): the Error knob's per-note deviation of
/// rate, depth and delay (drawn at note-on), its phase and age.
#[derive(Clone, Copy, Debug)]
struct Vibrato {
    phase: f64,
    age: f64,
    rate: f64,
    depth: f64,
    delay: f64,
}

impl Default for Vibrato {
    fn default() -> Self {
        Self {
            phase: 0.0,
            age: 0.0,
            rate: 1.0,
            depth: 1.0,
            delay: 1.0,
        }
    }
}

/// The Error knob at 1 deviates rate, depth and delay by up to this.
const VIB_ERROR_SPAN: f64 = 0.25;

impl Vibrato {
    fn new(error: f64, seed: u64) -> Self {
        let mut rng = XorShift64Star::new(seed);
        let mut deviate = || 1.0 + VIB_ERROR_SPAN * error * rng.next_bipolar();
        Self {
            rate: deviate(),
            depth: deviate(),
            delay: deviate(),
            ..Self::default()
        }
    }

    /// Advances `dt` seconds; the pitch offset (cents) for a vibrato of
    /// `rate` Hz and `depth` cents peak that starts `delay` s after the
    /// note and reaches full depth `attack` s later.
    fn step(&mut self, dt: f64, rate: f64, depth: f64, delay: f64, attack: f64) -> f64 {
        use std::f64::consts::TAU;
        self.age += dt;
        let since = self.age - delay * self.delay;
        let envelope = if since <= 0.0 {
            0.0
        } else if attack <= 0.0 {
            1.0
        } else {
            (since / attack).min(1.0)
        };
        self.phase = (self.phase + TAU * rate * self.rate * dt) % TAU;
        depth * self.depth * envelope * self.phase.sin()
    }
}

/// A fretless fingertip's landing (Bram #4, *Seek*): the note starts
/// `cents` off and slides onto the pitch like a second-order step
/// response with one ~20 % overshoot, settled (2 %) after `settle` s.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Seek {
    pub cents: f64,
    pub settle: f64,
}

/// The Seek slide's damping ratio: exp(-pi z / sqrt(1 - z^2)) = 0.2.
const SEEK_DAMPING: f64 = 0.456;
/// A seek settles within this range, drawn per note.
const SEEK_SETTLE_S: (f64, f64) = (0.06, 0.15);
/// Past this the offset is below 1e-6 of where it started: exactly 0.
const SEEK_END_S: f64 = 0.5;

impl Seek {
    /// A note's landing for a Seek knob of `range` cents, from its seed.
    pub fn draw(range: f64, seed: u64) -> Self {
        let mut rng = XorShift64Star::new(seed ^ 0x5eec_5eec);
        let cents = range * rng.next_bipolar();
        let u = 0.5 * (rng.next_bipolar() + 1.0);
        Self {
            cents,
            settle: SEEK_SETTLE_S.0 + u * (SEEK_SETTLE_S.1 - SEEK_SETTLE_S.0),
        }
    }

    /// The offset (cents) `t` s after note-on.
    pub fn offset(&self, t: f64) -> f64 {
        if self.cents == 0.0 || t >= SEEK_END_S {
            return 0.0;
        }
        let a = 4.0 / self.settle;
        let wn = a / SEEK_DAMPING;
        let wd = wn * (1.0 - SEEK_DAMPING * SEEK_DAMPING).sqrt();
        let (s, c) = (wd * t).sin_cos();
        self.cents * (-a * t).exp() * (c + a / wd * s)
    }
}

/// Which sounding notes a note-off or choke addresses (CLAP's rule: each
/// `None` is a wildcard, `-1` on the wire).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoteMatch {
    pub key: Option<u8>,
    pub channel: Option<i16>,
    pub note_id: Option<i32>,
}

impl NoteMatch {
    /// Every note on `key`, whatever its channel and id.
    pub fn key(key: u8) -> Self {
        Self {
            key: Some(key),
            ..Self::default()
        }
    }

    /// Every note.
    pub fn all() -> Self {
        Self::default()
    }

    fn matches(&self, v: &Voice) -> bool {
        v.key.is_some()
            && self.key.is_none_or(|k| v.key == Some(k))
            && self.channel.is_none_or(|c| v.channel == c)
            && self.note_id.is_none_or(|id| v.note_id == Some(id))
    }
}

/// A note that has ended (its voice is free): what the host is told with
/// CLAP's note-end event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteEnd {
    pub key: u8,
    pub channel: i16,
    pub note_id: Option<i32>,
}

/// How many ended notes wait for the wrapper between two blocks.
const NOTE_END_QUEUE: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Event {
    NoteOn {
        key: u8,
        channel: i16,
        note_id: Option<i32>,
        velocity: f64,
    },
    NoteOff(NoteMatch),
    Choke(NoteMatch),
    Param {
        id: u32,
        value: f64,
    },
    Reseed,
    /// Channel pitch bend, -1..1 of the Bend range.
    PitchBend(f64),
    /// Mod wheel, 0..1.
    ModWheel(f64),
    /// The sustain pedal, down or up.
    SustainPedal(bool),
    /// The una corda pedal (CC67), down or up.
    UnaCorda(bool),
}

#[derive(Clone, Copy, Debug)]
struct Timed {
    frame: u32,
    seq: u32,
    event: Event,
}

/// What the plugin shows (plan 12's readouts).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Readouts {
    pub voices: usize,
    /// How many voices of the current patch fit the budget at this host
    /// rate (1..=POLYPHONY): what "n of" means in the panel.
    pub voice_cap: usize,
    pub budget_used_ns: f64,
    pub budget_ns: f64,
    pub engine: EngineStats,
    pub events_dropped: u32,
    /// Stolen voices cut short because every spare slot was still fading
    /// (a pile-up of more than POLYPHONY note-ons within 5 ms).
    pub hard_cuts: u32,
    /// Held voices the governor faded out under a sustained overload.
    pub overload_steals: u32,
    /// The power saver's rungs taken (`Instrument::degrade_once`): a
    /// second polarisation dropped or a unison collapsed, before stealing.
    pub degrades: u32,
    /// Rattle strikes per second (plan 7's readout): a 1 s moving average.
    pub rattle_impacts_per_s: f64,
}

/// Per-voice state the instrument keeps beside the engine's.
#[derive(Clone, Copy, Debug)]
struct Voice {
    key: Option<u8>,
    channel: i16,
    note_id: Option<i32>,
    cost_ns: f64,
    /// Each excited string's nominal parameters at note-on (slot 0 first).
    string: [StringParams; MAX_STRINGS],
    extras: NoteExtras,
    /// Where the exciter plays, as a fraction of the string (the bow's beta).
    position: f64,
    /// The Tuning knob when the note started (its pitch already has it).
    tuning_on: f64,
    vibrato: Vibrato,
    /// The fretless fingertip's landing and the time since note-on.
    seek: Seek,
    age: f64,
    /// The tension-modulation glide now (cents): the energy-following
    /// sharpness of a hard-struck string, eased.
    glide_cents: f64,
    /// The semitones the note plays at, the glide aside (tests).
    base_semitones: f64,
    last_semitones: f64,
    glide_phase: usize,
    /// How long after its note-on the voice is spared when one must give
    /// way (`STEAL_SPARE_S`, plus a bow's attack: still speaking).
    spare_s: f64,
    /// The pitch ratio last handed to the engine.
    ratio: f64,
    /// Released while sustained: its damper drops when the sustain ends.
    damper_pending: bool,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            key: None,
            channel: 0,
            note_id: None,
            cost_ns: 0.0,
            string: [defaults::init_string(220.0); MAX_STRINGS],
            extras: NoteExtras::default(),
            position: 0.1,
            tuning_on: 0.0,
            vibrato: Vibrato::default(),
            seek: Seek::default(),
            age: 0.0,
            glide_cents: 0.0,
            base_semitones: 0.0,
            last_semitones: f64::NAN,
            glide_phase: 0,
            spare_s: STEAL_SPARE_S,
            ratio: 1.0,
            damper_pending: false,
        }
    }
}

pub struct Instrument {
    sample_rate: f64,
    engine: Engine,
    body: Body,
    /// The rattle slots (plan 7): bit s of `rattles_live` is set while
    /// slot s is in play, coupled to the body at the (x, y) in
    /// `rattle_at`.
    rattles: [Rattle; params::MAX_RATTLES],
    rattles_live: u32,
    /// The three templates' outlines (`canvas`): where a sympathetic
    /// string's place lands and, with the mics, where they stand.
    outlines: [Outline; Template::COUNT],
    rattle_at: [(f64, f64); params::MAX_RATTLES],
    /// The body generation the couplings were computed for.
    rattle_generation: u32,
    /// *Strain*'s creak and the (threshold, resonance) it was set with.
    creak: Creak,
    creak_key: Option<(Option<f64>, f64)>,
    /// Rattle strikes counted into the impacts/s readout so far.
    impacts_seen: u32,
    /// The mics (plan 9): the two output channels' chains, what they glide
    /// to, and the scene that was last worked out (the params and the
    /// latest note's place it came from).
    mics: Mics,
    mic_targets: [ChannelTargets; 2],
    mic_scene: Option<[f64; MIC_SCENE_LEN]>,
    mic_placement: Option<mics::Placement>,
    /// The mics were placed again in the last sub-block (the governor
    /// prices it).
    mic_moved: bool,
    /// The directs' gain at the mic (`mics::DIRECT_GAIN_DB`; a test hook
    /// moves it for the direct-share measurements).
    direct_gain: f64,
    scrapes: [Scrape; MAX_VOICES],
    knocks: [Knock; MAX_VOICES],
    /// Bit per voice: its scrape / knock is sounding.
    scraping: u32,
    knocking: u32,
    bow_noise: [BowNoise; MAX_VOICES],
    /// Asleep (plan 26): nothing sounds, `process` writes silence and
    /// skips everything until an event or a parameter wakes it.
    asleep: bool,
    /// The output's peak since the instance woke.
    peak_since_wake: f64,
    /// The measured-time governor (plan 26 item 8): on in the plugin,
    /// off by default so offline renders stay reproducible. `load` is
    /// the EMA of measured / priced time per sample; the budget stealing
    /// and the cap judge by is divided by it.
    governor: bool,
    /// The governor's clock is `govern` alone (tests), not `process`'s
    /// measured time.
    manual_clock: bool,
    /// Every price times this (1; a test hook skews the table).
    price_scale: f64,
    /// Where the split bow splits, Eco and High (Hz; a test hook moves
    /// them).
    bow_split_hz: (f64, f64),
    /// The CPU budget at 48 kHz (`cost::BUDGET_NS_AT_48K`; a test and
    /// bench hook moves it).
    budget_at_48k: f64,
    load: f64,
    govern_skip: bool,
    /// Some bowed voice may be sounding (skips the hair-noise loop).
    bowing: bool,
    /// The Bow knobs as last handed to the held bows.
    bow_knobs: [f64; 2],
    /// Smoothed Tuning knob (st), channel bend (-1..1, and its target)
    /// and mod wheel (0..1): what held notes retune to.
    tuning: f64,
    bend: f64,
    bend_target: f64,
    wheel: f64,
    /// The sustain pedal is down.
    pedal: bool,
    /// Per key: note-offs still due from notes struck again over (their
    /// voices faded at the retrigger).
    owed_offs: [u8; 128],
    /// Bit v: voice v holds a note the host has not been told ended.
    started: u32,
    /// Ended notes not yet taken (`take_note_end`): a fixed ring.
    note_ends: [NoteEnd; NOTE_END_QUEUE],
    note_ends_head: usize,
    note_ends_len: usize,
    /// The una corda pedal is down: a hammer strikes two of three strings.
    una_corda: bool,
    /// Placed sympathetic strings (plan 6.1): each slot's pitch glide and
    /// the spec last handed to the engine.
    sym: [Glide; MAX_SYMPATHETIC],
    sym_applied: [Option<SympatheticSpec>; MAX_SYMPATHETIC],
    /// *Tuned to = Played*: the base pitch (Hz) from the lowest held note,
    /// re-evaluated once `FOLLOW_SETTLE_S` after a note-on or -off.
    follow_base: Option<f64>,
    follow_pending: bool,
    last_note_event: u64,
    /// Samples since `activate`.
    clock: u64,
    /// Times the Played base moved (test 16).
    follow_retunes: u32,
    /// Sympathetic strings re-placed at a new pitch (review R1).
    sym_replacements: u32,
    /// The exciter of the latest note: its output trim applies.
    last_kind: ExciterKind,
    /// The background strings (plan 6.2), the Root they glide to (in
    /// semitones, smoothed) and what they were last tuned with.
    background: BackgroundBank,
    bg_root: f64,
    bg_target: f64,
    bg_rate: f64,
    bg_tuned: Option<(usize, f64, [f64; 7])>,
    bg_decay: Option<[f64; 2]>,
    /// Strings still to retune after the last pitch change, and where the
    /// round-robin retune is (plan 26 item 6: a few per sub-block).
    bg_retune_left: usize,
    bg_cursor: usize,
    /// The Auto-stretch offsets per key (cents) and the stiffness law
    /// they were computed for.
    stretch_table: [f64; background::STRETCH_KEYS],
    stretch_for: Option<(f64, f64)>,
    /// The pedal's thump (plan 19.12).
    thump: Thump,
    /// The strings' direct send's radiativity shelf: its one-pole low
    /// pass (`DIRECT_SHELF_HZ`) and the pole.
    direct_lp: f64,
    direct_lp_a: f64,
    /// Phantom partials (review C7): the term's gain, the bridge force's
    /// running level and the term's running mean.
    phantom_gain: f64,
    /// The tension-modulation glide's strength (1: as shipped).
    glide_scale: f64,
    phantom_env_a: f64,
    phantom_env: f64,
    phantom_dc: f64,
    /// 1 while no bow is sounding (a bow's sustained force would hold the
    /// term on), eased so the switch is no click.
    phantom_gate: f64,
    /// Where the latest note sits along the bridge (m, *Key spread*): the
    /// sympathetic strings' coupling distance follows it.
    last_x: f64,
    /// Set by `reset`: the next sub-block snaps the smoothers first.
    snap_pending: bool,
    /// Note-ons since `activate` or the last transport start: seeds each
    /// note's vibrato error.
    note_counter: u64,
    /// Key/Vel sliders detached from their macro (plan 19.9), by offset
    /// from `params::KEY_VEL`.
    detached: [bool; 2 * kv::COUNT],
    voices: [Voice; MAX_VOICES],
    params: ParamValues,
    /// Smoothed physical values per excited-string slot: log T60 and
    /// Brightness; and the output gain (linear).
    log_t60: [f64; MAX_STRINGS],
    /// Counts parameter writes: the housekeeping that reads parameters
    /// (the loss targets, the output gain, the mics' scene) looks again
    /// only when it moves.
    params_version: u64,
    /// The loss knobs' targets (ln T60, Brightness) per string, read at
    /// `loss_version`.
    loss_targets: ([f64; MAX_STRINGS], [f64; MAX_STRINGS]),
    loss_version: u64,
    /// `log_t60` as a T60 (s), valid until the glide moves it.
    t60_now: [f64; MAX_STRINGS],
    t60_valid: bool,
    /// The output gain target and what it was worked out from.
    gain_for: Option<(u64, usize)>,
    /// What the mics' scene was last built from besides parameters.
    mic_inputs: Option<(u64, f64, u32)>,
    /// What the background's pedal damping was last set for.
    bg_damp_key: Option<(u128, bool, i64, usize, usize)>,
    brightness: [f64; MAX_STRINGS],
    gain: f64,
    /// Output's linear gain, set once per sub-block; `gain` ramps to it.
    gain_target: f64,
    events: Vec<Timed>,
    seq: u32,
    mechanics_counter: u64,
    sub_phase: usize,
    readouts: Readouts,
}

impl Instrument {
    /// An instrument at 48 kHz with the Init patch; call `activate` for
    /// the host's rate.
    pub fn new() -> Self {
        let mut inst = Self::build(48_000.0, ParamValues::default());
        inst.snap_smoothing();
        inst
    }

    fn build(sample_rate: f64, params: ParamValues) -> Self {
        Self {
            sample_rate,
            engine: Engine::new(Self::config_for(sample_rate, &params)),
            body: Body::new(
                sample_rate,
                params::template(&params),
                params::body_shape(&params),
            ),
            rattles: std::array::from_fn(|s| {
                Rattle::new(params::rattle_params(&params, s), sample_rate)
            }),
            rattles_live: 0,
            outlines: canvas::outlines(),
            rattle_at: [(f64::NAN, f64::NAN); params::MAX_RATTLES],
            rattle_generation: 0,
            creak: Creak::new(sample_rate),
            creak_key: None,
            impacts_seen: 0,
            mics: Mics::new(sample_rate),
            mic_targets: [ChannelTargets::default(); 2],
            mic_scene: None,
            mic_placement: None,
            mic_moved: false,
            direct_gain: db_to_gain(mics::DIRECT_GAIN_DB),
            scrapes: [Scrape::new(sample_rate); MAX_VOICES],
            knocks: [Knock::new(sample_rate); MAX_VOICES],
            scraping: 0,
            knocking: 0,
            bow_noise: [BowNoise::new(sample_rate); MAX_VOICES],
            asleep: false,
            peak_since_wake: 0.0,
            governor: false,
            manual_clock: false,
            price_scale: 1.0,
            bow_split_hz: (ECO_EP_BOW_BELOW_HZ, HIGH_TABLE_BOW_FROM_HZ),
            budget_at_48k: cost::BUDGET_NS_AT_48K,
            load: 1.0,
            govern_skip: true,
            bowing: false,
            bow_knobs: [params.get(params::BOW_FORCE), params.get(params::BOW_SPEED)],
            tuning: 0.0,
            bend: 0.0,
            bend_target: 0.0,
            wheel: 0.0,
            pedal: false,
            owed_offs: [0; 128],
            started: 0,
            note_ends: [NoteEnd {
                key: 0,
                channel: 0,
                note_id: None,
            }; NOTE_END_QUEUE],
            note_ends_head: 0,
            note_ends_len: 0,
            una_corda: false,
            sym: [Glide::default(); MAX_SYMPATHETIC],
            sym_applied: [None; MAX_SYMPATHETIC],
            follow_base: None,
            follow_pending: false,
            last_note_event: 0,
            clock: 0,
            follow_retunes: 0,
            sym_replacements: 0,
            last_kind: ExciterKind::from_param(params.get(params::EXCITER)),
            background: BackgroundBank::new(sample_rate),
            bg_root: params.get(params::ROOT).round(),
            bg_target: params.get(params::ROOT).round(),
            bg_rate: 0.0,
            bg_tuned: None,
            bg_decay: None,
            bg_retune_left: 0,
            bg_cursor: 0,
            stretch_table: [0.0; background::STRETCH_KEYS],
            stretch_for: None,
            thump: Thump::new(sample_rate),
            direct_lp: 0.0,
            phantom_gain: PHANTOM_GAIN,
            glide_scale: 1.0,
            phantom_env_a: 1.0 - (-1.0 / (PHANTOM_ENV_S * sample_rate)).exp(),
            phantom_env: 0.0,
            phantom_dc: 0.0,
            phantom_gate: 1.0,
            direct_lp_a: (-2.0 * std::f64::consts::PI * DIRECT_SHELF_HZ / sample_rate).exp(),
            last_x: 0.0,
            // A fresh instance is a reset one: the first block's events
            // land before its first sub-block, which snaps to them.
            snap_pending: true,
            note_counter: 0,
            detached: [false; 2 * kv::COUNT],
            voices: [Voice::default(); MAX_VOICES],
            params,
            log_t60: [0.0; MAX_STRINGS],
            params_version: 0,
            loss_targets: ([0.0; MAX_STRINGS], [0.0; MAX_STRINGS]),
            loss_version: u64::MAX,
            t60_now: [0.0; MAX_STRINGS],
            t60_valid: false,
            gain_for: None,
            mic_inputs: None,
            bg_damp_key: None,
            brightness: [0.0; MAX_STRINGS],
            gain: 0.0,
            gain_target: 0.0,
            events: Vec::with_capacity(EVENT_CAPACITY),
            seq: 0,
            mechanics_counter: 0,
            sub_phase: 0,
            readouts: Readouts {
                budget_ns: cost::budget_ns(cost::BUDGET_NS_AT_48K, sample_rate),
                ..Readouts::default()
            },
        }
    }

    /// The cabinet template the Shape pill names (plan 7).
    pub fn template(&self) -> Template {
        params::template(&self.params)
    }

    /// The Init patch's engine configuration at `sample_rate` (tests build
    /// bare engines from it).
    pub fn engine_config(sample_rate: f64) -> EngineConfig {
        Self::config_for(sample_rate, &ParamValues::default())
    }

    fn config_for(sample_rate: f64, p: &ParamValues) -> EngineConfig {
        EngineConfig {
            bridge_mobility: p.get(params::BRIDGE_MOBILITY),
            ..EngineConfig::new(sample_rate, params::template(p))
        }
    }

    /// (Re)builds everything for `sample_rate`: the only call that
    /// allocates. Parameters are kept; sound and the note counter restart
    /// (so a render from here is reproducible, test 8). `_max_block` is
    /// accepted for the plugin API: nothing here is sized by it.
    pub fn activate(&mut self, sample_rate: f64, _max_block: usize) {
        let (governor, manual_clock, price_scale, budget) = (
            self.governor,
            self.manual_clock,
            self.price_scale,
            self.budget_at_48k,
        );
        *self = Self::build(sample_rate.max(8_000.0), self.params);
        self.governor = governor;
        self.manual_clock = manual_clock;
        self.price_scale = price_scale;
        self.budget_at_48k = budget;
        self.readouts.budget_ns = self.budget_ns();
        self.snap_smoothing();
        self.readouts.voice_cap = self.voice_cap();
    }

    /// The output level (dB): the Output knob, the headroom
    /// (`OUTPUT_HEADROOM_DB`) and the trim for the tier and the exciter
    /// of the latest note (`OUTPUT_TRIM_DB`). The latest note's, not the
    /// pill's: switching the pill leaves a held note alone until the next
    /// note starts.
    fn output_db(&self) -> f64 {
        let high = self.high_tier();
        let trim = OUTPUT_TRIM_DB[usize::from(high)][self.last_kind as usize]
            + if high {
                HIGH_SHAPE_TRIM_DB[self.template() as usize]
            } else {
                0.0
            };
        self.params.get(params::OUTPUT)
            + OUTPUT_HEADROOM_DB
            + trim
            + SHAPE_OUTPUT_TRIM_DB[self.template() as usize]
    }

    /// How many excited strings a note plays (the *Strings* choice).
    pub fn string_count(&self) -> usize {
        (self.params.get(params::STRINGS).round() as usize + 1).clamp(1, MAX_STRINGS)
    }

    /// How many excited strings `key` plays in Poly: a hammered note as a
    /// piano strings it, one string (monochords) under E1, two
    /// (bichords) under G#2 and the *Strings* choice from there up, never
    /// more than it; every other exciter the choice on every key (a
    /// 12-string's courses and a bowed section are doubled in the bass
    /// too). Real grands vary by a few keys (a Steinway D's bichords run
    /// to about F2); these take a three-string chord's bass 1-2 strings
    /// lighter, a pedalled C2-E5 chord 2 of its 30 strings.
    pub fn strings_at(&self, key: u8) -> usize {
        let n = self.string_count();
        if self.exciter_kind() != ExciterKind::Hammer {
            return n;
        }
        let piano = if key < MONOCHORD_BELOW_KEY {
            1
        } else if key < BICHORD_BELOW_KEY {
            2
        } else {
            MAX_STRINGS
        };
        n.min(piano)
    }

    /// The *Tier* pill: High (physical exciters, both polarisations) or
    /// Eco.
    pub fn high_tier(&self) -> bool {
        self.params.get(params::QUALITY) >= 0.5
    }

    /// Silences everything and restarts the note counter (a host's
    /// `reset`, a transport start), keeping parameters. Never allocates.
    pub fn reset(&mut self) {
        // The sympathetic strings restart from rest at their current
        // targets on the next sub-block.
        for i in 0..MAX_SYMPATHETIC {
            self.engine.set_sympathetic(i, None);
        }
        self.sym = [Glide::default(); MAX_SYMPATHETIC];
        self.sym_applied = [None; MAX_SYMPATHETIC];
        self.background.reset();
        self.thump = Thump::new(self.sample_rate);
        self.direct_lp = 0.0;
        self.phantom_dc = 0.0;
        self.phantom_env = 0.0;
        self.phantom_gate = 1.0;
        self.engine.reset();
        self.reap_ended_notes();
        self.body.reset();
        for r in self.rattles.iter_mut() {
            r.settle();
        }
        self.creak.reset();
        self.mics.reset();
        self.scrapes = [Scrape::new(self.sample_rate); MAX_VOICES];
        self.knocks = [Knock::new(self.sample_rate); MAX_VOICES];
        self.scraping = 0;
        self.knocking = 0;
        self.asleep = false;
        self.peak_since_wake = 0.0;
        self.bow_noise = [BowNoise::new(self.sample_rate); MAX_VOICES];
        self.voices = [Voice::default(); MAX_VOICES];
        self.events.clear();
        self.mechanics_counter = 0;
        self.note_counter = 0;
        self.sub_phase = 0;
        self.bowing = false;
        self.clock = 0;
        self.last_note_event = 0;
        self.follow_pending = false;
        self.follow_base = None;
        // Played state a fresh instance starts without (review R9).
        self.last_x = 0.0;
        self.pedal = false;
        self.owed_offs = [0; 128];
        self.una_corda = false;
        self.bend_target = 0.0;
        self.wheel = 0.0;
        self.last_kind = self.exciter_kind();
        self.snap_smoothing();
        // The host's warm-up contract: a reset right after a block played
        // with default params may be followed by the project's values as
        // events in the next block; those land before its first sub-block,
        // and the smoothers snap to them instead of gliding from the
        // defaults.
        self.snap_pending = true;
    }

    fn snap_smoothing(&mut self) {
        for s in 0..MAX_STRINGS {
            self.log_t60[s] = params::slot_value(&self.params, params::DAMPING, s).ln();
            self.brightness[s] = params::slot_value(&self.params, params::BRIGHTNESS, s);
        }
        self.gain = db_to_gain(self.output_db());
        self.gain_target = self.gain;
        self.bow_knobs = [
            self.params.get(params::BOW_FORCE),
            self.params.get(params::BOW_SPEED),
        ];
        self.bg_root = self.params.get(params::ROOT).round();
        self.bg_target = self.bg_root;
        self.bg_rate = 0.0;
        self.bg_tuned = None;
        self.bg_decay = None;
        self.t60_valid = false;
        self.gain_for = None;
        self.mic_inputs = None;
        self.bg_damp_key = None;
        self.loss_version = u64::MAX;
        self.tuning = params::tuning(&self.params, 0);
        self.bend = self.bend_target;
        let template = self.template();
        self.engine
            .set_bridge(template, self.params.get(params::BRIDGE_MOBILITY));
        self.engine.land_bridge();
        self.body.set_template(template);
        self.body.set_shape(params::body_shape(&self.params));
        self.update_rattles();
        self.update_mics();
        self.body.snap();
        self.mics.snap(&self.mic_targets);
    }

    /// The mics follow their knobs, the cabinet and the latest note's
    /// place (per sub-block): the scene is worked out again only when one
    /// of those moved; the body's listeners and the channels' targets
    /// follow it.
    fn update_mics(&mut self) {
        // Nothing the scene is read from moved: it is the one it was.
        let inputs = (self.params_version, self.last_x, self.rattles_live);
        if self.mic_scene.is_some() && self.mic_inputs == Some(inputs) {
            self.mic_moved = false;
            return;
        }
        self.mic_inputs = Some(inputs);
        let p = &self.params;
        // The placement's part first (`MIC_PLACE_LEN`), then what the
        // mics hear.
        let mut key = [0.0; MIC_SCENE_LEN];
        let placing = [
            p.get(params::MICS),
            p.get(params::SHAPE),
            p.get(params::SIZE),
            p.get(params::HOLE_COUNT),
        ];
        let mic_ids = (0..params::MAX_MICS)
            .flat_map(|m| (0..params::mic::COUNT as u32).map(move |o| params::mic_param(m, o)));
        let heard = [self.last_x, self.rattles_live as f64, p.get(params::LID)];
        let rattle_ids = (0..params::MAX_RATTLES).flat_map(|s| {
            [params::rattle::X, params::rattle::Y].map(|o| params::rattle_param(s, o))
        });
        let values = placing
            .into_iter()
            .chain(mic_ids.map(|id| p.get(id)))
            .chain(heard)
            .chain(rattle_ids.map(|id| p.get(id)));
        for (k, v) in key.iter_mut().zip(values) {
            *k = v;
        }
        if self.mic_scene == Some(key) {
            self.mic_moved = false;
            return;
        }
        // The mics themselves moved (their knobs, Mics, Shape, Size,
        // Holes) or only what they hear (a note's place, a rattle).
        self.mic_moved = self
            .mic_scene
            .map(|k| k[..MIC_PLACE_LEN] != key[..MIC_PLACE_LEN])
            != Some(false);
        self.mic_scene = Some(key);
        let outline = self.outlines[self.template() as usize];
        let scene = Scene::from_params(p, &outline, self.last_x, self.rattles_live);
        let placement = match (self.mic_moved, self.mic_placement) {
            (false, Some(placed)) => placed,
            _ => mics::place(&scene),
        };
        self.mic_placement = Some(placement);
        let setup = mics::setup_placed(&scene, &placement);
        if self.mic_moved {
            self.body.set_listeners(setup.listeners, scene.holes);
        }
        self.mic_targets = setup.channels;
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn param(&self, id: u32) -> f64 {
        self.params.get(id)
    }

    pub fn params(&self) -> &ParamValues {
        &self.params
    }

    pub fn readouts(&self) -> Readouts {
        self.readouts
    }

    /// Rattle slot `s` (tests: its strikes, the board it saw).
    #[doc(hidden)]
    pub fn rattle(&self, s: usize) -> &Rattle {
        &self.rattles[s]
    }

    /// The running template's outline (`canvas`).
    pub fn outline(&self) -> &Outline {
        &self.outlines[self.template() as usize]
    }

    /// Which rattle slots are in play (bit s: slot s).
    pub fn rattles_in_play(&self) -> u32 {
        self.rattles_live
    }

    /// The creak's slips so far (tests).
    #[doc(hidden)]
    pub fn creak_slips(&self) -> u32 {
        self.creak.slips()
    }

    /// The creak's low-passed strain (m) now (tests).
    #[doc(hidden)]
    pub fn creak_strain(&self) -> f64 {
        self.creak.strain()
    }

    /// Test hook: the directs' gain at the mic in dB (the direct-share
    /// measurements; `mics::DIRECT_GAIN_DB` otherwise).
    #[doc(hidden)]
    pub fn set_direct_gain_db(&mut self, db: f64) {
        self.direct_gain = db_to_gain(db);
    }

    /// The residual body table (plan 19.17) the knobs ask for, when it is
    /// not the one in use: the plugin's main thread designs it
    /// (`residual::design`) and hands it over (`install_residual`).
    pub fn residual_wanted(&self) -> Option<ResidualKey> {
        let want = residual_key_for(&self.params);
        (self.body.residual_key() != Some(want)).then_some(want)
    }

    /// Whether a residual table can go in now (not while the last swap
    /// still crossfades).
    pub fn can_install_residual(&self) -> bool {
        self.body.can_install_residual()
    }

    /// Puts a residual table in use (it crossfades in over 20 ms); returns
    /// the table it retires, which the caller frees off the audio thread.
    /// Allocation-free.
    pub fn install_residual(&mut self, table: Box<ResidualTable>) -> Option<Box<ResidualTable>> {
        self.body.install_residual(table)
    }

    /// Test hook: runs the residual FIR on `table` at its own length
    /// (allocates; measurements of other designs).
    #[doc(hidden)]
    pub fn replace_residual(&mut self, table: ResidualTable) {
        self.body.replace_residual(table);
    }

    /// Designs and installs the table the knobs ask for, here and now
    /// (allocates: for `activate`-time callers, tests and offline renders).
    pub fn design_residual_now(&mut self) {
        if let Some(key) = self.residual_wanted() {
            let old = self.install_residual(Box::new(residual::design(key, self.sample_rate)));
            drop(old);
        }
    }

    fn push(&mut self, frame: u32, event: Event) {
        if self.events.len() >= EVENT_CAPACITY {
            self.readouts.events_dropped += 1;
            return;
        }
        self.seq = self.seq.wrapping_add(1);
        self.events.push(Timed {
            frame,
            seq: self.seq,
            event,
        });
    }

    /// Queues a note-on for the next `process`, `frame_offset` samples in.
    /// `velocity` is 0..1 (CLAP's scale); 0 is a note-off.
    pub fn note_on(&mut self, key: u8, velocity: f64, frame_offset: u32) {
        self.note_on_with(key, 0, None, velocity, frame_offset);
    }

    /// A note-on carrying CLAP's channel and note id, so a later note-off
    /// or choke can address this note alone (`note_id` `None` = the host
    /// gave none).
    pub fn note_on_with(
        &mut self,
        key: u8,
        channel: i16,
        note_id: Option<i32>,
        velocity: f64,
        frame_offset: u32,
    ) {
        let velocity = if velocity.is_finite() { velocity } else { 0.0 };
        let key = key.min(127);
        if velocity <= 0.0 {
            let m = NoteMatch {
                key: Some(key),
                channel: Some(channel),
                note_id,
            };
            self.note_off_matching(m, frame_offset);
        } else {
            let event = Event::NoteOn {
                key,
                channel,
                note_id,
                velocity: velocity.min(1.0),
            };
            self.push(frame_offset, event);
        }
    }

    /// Releases every note on `key`.
    pub fn note_off(&mut self, key: u8, frame_offset: u32) {
        self.note_off_matching(NoteMatch::key(key.min(127)), frame_offset);
    }

    /// Releases the notes `m` addresses.
    pub fn note_off_matching(&mut self, m: NoteMatch, frame_offset: u32) {
        self.push(frame_offset, Event::NoteOff(m));
    }

    /// Stops the notes `m` addresses at once (CLAP's note-choke): they
    /// fade out over the steal fade instead of ringing on.
    pub fn choke(&mut self, m: NoteMatch, frame_offset: u32) {
        self.push(frame_offset, Event::Choke(m));
    }

    /// Releases every note (MIDI all-notes-off).
    pub fn all_notes_off(&mut self, frame_offset: u32) {
        self.note_off_matching(NoteMatch::all(), frame_offset);
    }

    /// The host's transport started: the note seeds restart, so a bounce
    /// from the same position renders the same noise twice (plan 3, test
    /// 8). Sounding notes are left alone.
    pub fn transport_started(&mut self, frame_offset: u32) {
        self.push(frame_offset, Event::Reseed);
    }

    /// Sets a parameter from the start of the next `process`.
    pub fn set_param(&mut self, id: u32, value: f64) {
        self.set_param_at(id, value, 0);
    }

    /// Sets a parameter `frame_offset` samples into the next `process`.
    pub fn set_param_at(&mut self, id: u32, value: f64, frame_offset: u32) {
        self.push(frame_offset, Event::Param { id, value });
    }

    /// Sets a parameter now, outside `process` (state load, tests).
    pub fn set_param_now(&mut self, id: u32, value: f64) {
        self.params.set(id, value);
        self.params_version += 1;
        self.wake();
    }

    /// A Key/Vel slider's effective value: its own when detached, its
    /// macro's bundle share otherwise (plan 19.9).
    pub fn key_vel_value(&self, id: u32) -> f64 {
        if params::key_vel(id).is_none() {
            return 0.0;
        }
        if self.detached[(id - params::KEY_VEL) as usize] {
            return self.params.get(id);
        }
        let p = &self.params;
        macro_share(id, p.get(params::DYNAMICS), p.get(params::KEY_FOLLOW)).unwrap_or(0.0)
    }

    /// Detaches a Key/Vel slider from its macro (its own value counts from
    /// now on) or reattaches it. Ignored for any other id.
    pub fn set_key_vel_detached(&mut self, id: u32, detached: bool) {
        if params::key_vel(id).is_some() {
            self.detached[(id - params::KEY_VEL) as usize] = detached;
        }
    }

    pub fn key_vel_detached(&self, id: u32) -> bool {
        params::key_vel(id).is_some() && self.detached[(id - params::KEY_VEL) as usize]
    }

    /// Pair `pair`'s factor for a key and velocity (plan 17E, log-domain):
    /// 10^(D (s_key x_key + s_vel x_vel)), x_key the distance from C4 in
    /// units of four octaves, x_vel from velocity 100 in units of the
    /// 1..127 span, so +-100 % never drives a value to zero.
    fn key_vel_factor(&self, pair: usize, key: u8, velocity: f64) -> f64 {
        let x_key = (key as f64 - 60.0) / 48.0;
        let x_vel = (velocity * 127.0 - 100.0) / 126.0;
        let slider = |vel: bool| {
            let id = params::KEY_VEL + 2 * pair as u32 + u32::from(vel);
            self.key_vel_value(id)
        };
        let decades = params::KEY_VEL_PAIRS[pair].1;
        10f64.powf(decades * (slider(false) * x_key + slider(true) * x_vel))
    }

    /// `key`'s Brightness as at v100 (its Key lean and Age), which voices
    /// the hammer's felt and the fingertip's release: velocity already
    /// hardens a strike (the felt's law, the Hardness and Brightness Vel
    /// sliders), and leaning these on it too doubled the top's
    /// brightening into a metallic v127.
    fn voiced_brightness(&self, key: u8) -> f64 {
        self.params.get(params::BRIGHTNESS)
            * self.key_vel_factor(kv::BRIGHTNESS, key, REFERENCE_VELOCITY)
            * self.age_brightness()
    }

    /// A position knob (cm on the A4 string) as a fraction of `string`,
    /// by its *Fix. Pos* pin (plan 17D): Absolute keeps the distance and
    /// clamps it to 0.05..0.45 of the string (a pinned 6 cm would be half
    /// of a C7 string); Relative keeps its fraction of the A4 string.
    fn position_on(&self, cm_id: u32, factor: f64, string: &StringParams) -> f64 {
        let metres = self.params.get(cm_id) * 0.01 * factor;
        if self.params.get(cm_id + 1) >= 0.5 {
            (metres / string.length()).clamp(0.05, 0.45)
        } else {
            (metres / string.length_a4).clamp(0.02, 0.5)
        }
    }

    /// What one key at one velocity plays with the current knobs (also
    /// the voicing test's probe).
    pub fn note_spec(&self, key: u8, velocity: f64) -> (NoteSpec, NoteExtras) {
        let p = &self.params;
        let kind = self.exciter_kind();
        let f0 = units::midi_to_hz(key as f64 + params::tuning(p, 0) + self.stretch(key as f64))
            .max(units::MIN_F0_HZ);
        let (wound_b, _) = self.winding(key);
        let dynamics = p.get(params::DYNAMICS);
        let strength = velocity.clamp(0.0, 1.0);
        let lean = strength - REFERENCE_VELOCITY;
        let factor = |pair: usize| self.key_vel_factor(pair, key, strength);
        // The note's own leans on Damping and Brightness: Key/Vel, a wound
        // string, Age's dead strings. Held notes keep them (`NoteExtras`).
        let (_, wound_t60) = self.winding(key);
        let damping_factor = factor(kv::DAMPING) * wound_t60 * self.age_t60() * pitch_t60(key);
        let brightness_factor = factor(kv::BRIGHTNESS) * self.age_brightness();
        let string = StringParams {
            f0,
            tension: defaults::TENSION_N,
            length_a4: defaults::LENGTH_A4_M,
            stiffness: units::stiffness_at(
                f0,
                params::stiffness_from_knob(p.get(params::STIFFNESS)),
                self.template().stiffness_slope(),
            ) * wound_b,
            t60: p.get(params::DAMPING) * damping_factor,
            brightness: (p.get(params::BRIGHTNESS) * brightness_factor).clamp(0.0, 1.0),
            bend_range: defaults::BEND_RANGE_ST,
        };
        let mut position = self.position_on(
            params::POSITION + 2 * kind as u32,
            factor(kv::POSITION),
            &string,
        );
        if kind == ExciterKind::Bow {
            // Near the bridge Schelleng's window runs away (F_min ~ 1 /
            // beta^2): at 1 cm the table bow asked 700-950 N and a treble
            // note peaked at -0.4 dBFS (Bram #10).
            position = position.max(BOW_MIN_BETA);
        }
        let (mut bow_speed_factor, mut bow_force_factor) = (1.0, 1.0);
        let mut heard = 1.0;
        let (exciter, share, mechanics_force) = match kind {
            ExciterKind::Pick | ExciterKind::Finger => {
                let finger = kind == ExciterKind::Finger;
                let (depth_id, stiffness_id, slope) = if finger {
                    (
                        params::FINGER_DEPTH,
                        params::FINGER_STIFFNESS,
                        defaults::FINGER_DEPTH_SLOPE,
                    )
                } else {
                    (
                        params::PROTRUSION,
                        params::PICK_STIFFNESS,
                        defaults::PROTRUSION_SLOPE,
                    )
                };
                // The voicing law (plan 4.2), then the Key/Vel pairs: how
                // deep the pick digs, and how stiff it is, follow the key
                // and the velocity.
                let mut pick = PlectrumParams {
                    protrusion: p.get(depth_id)
                        * 1e-3
                        * (440.0 / f0).powf(slope)
                        * factor(kv::PROTRUSION),
                    stiffness: p.get(stiffness_id) * factor(kv::PICK_STIFFNESS),
                    hand_velocity: 0.1 * 10f64.powf(strength),
                    finger,
                    release_cap: f64::INFINITY,
                };
                if finger {
                    pick.release_cap = finger_release_cap(self.voiced_brightness(key), f0);
                }
                if !finger {
                    pick.protrusion *= defaults::release_compensation(f0, pick.release_time());
                }
                let share = if p.get(params::STROKE) >= 0.5 {
                    FREE_STROKE_SHARE
                } else {
                    REST_STROKE_SHARE
                };
                let ratio = if finger {
                    FINGER_SCRAPE_RATIO
                } else {
                    SCRAPE_FORCE_RATIO
                };
                // The nail's or the fingertip's rub is a sliding noise: it
                // goes with how fast the hand slides off the string, not
                // only with the force it slips at, which barely follows
                // the velocity (Bram's play test #4: "pick and finger
                // sounds are always loud": the layer grew 12 dB from v20
                // to v127, the string 15-19). Above v100 it stays as it
                // was, never louder.
                let slide = (pick.hand_velocity / (0.1 * 10f64.powf(REFERENCE_VELOCITY))).min(1.0);
                (
                    ExciterSpec::Plectrum(pick),
                    share,
                    ratio * pick.release_force() * slide,
                )
            }
            ExciterKind::Hammer => {
                // The voicing law (plan 4.2) and the Key/Vel pairs on mass
                // and hardness; Dynamics spreads the strike speed (0.2..6
                // m/s at full) around v100's.
                let mut hammer = HammerParams {
                    mass: p.get(params::HAMMER_MASS)
                        * 1e-3
                        * (440.0 / f0).powf(defaults::HAMMER_MASS_SLOPE)
                        * factor(kv::HAMMER_MASS),
                    velocity: defaults::HAMMER_SPEED_V100 * HAMMER_SPEED_SPAN.powf(dynamics * lean),
                    force_at_1mm: p.get(params::HARDNESS)
                        * (f0 / 440.0).powf(defaults::HAMMER_HARDNESS_SLOPE)
                        * factor(kv::HARDNESS),
                    felt: p.get(params::FELT),
                    rest: match p.get(params::REST).round() as i64 {
                        1 => HammerRest::Dulcimer {
                            period: p.get(params::BOUNCE) * 1e-3,
                        },
                        _ => HammerRest::Piano,
                    },
                };
                // The knock (the key and shank) follows the strike as
                // played, before the felt is stiffened below.
                let knock = KNOCK_FORCE_RATIO
                    * hammer.peak_force()
                    * (hammer.rigid_contact_time() / KNOCK_CONTACT_S).min(1.0)
                    * (440.0 / f0).min(1.0).powf(KNOCK_TREBLE_SLOPE);
                // The physical head (High) no heavier than the strings
                // under it throw back within most of a period
                // (`hammer_mass_cap`), a little faster and on a little
                // softer felt for it.
                let (mut faster, mut soften) = (1.0, 1.0);
                if self.high_tier() {
                    // The head as it strikes at v100, its felt as voiced.
                    let head = HammerParams {
                        velocity: defaults::HAMMER_SPEED_V100,
                        force_at_1mm: p.get(params::HARDNESS)
                            * (f0 / 440.0).powf(defaults::HAMMER_HARDNESS_SLOPE)
                            * self.key_vel_factor(kv::HARDNESS, key, REFERENCE_VELOCITY)
                            * brightness_hardness(self.voiced_brightness(key)),
                        ..hammer
                    };
                    let cap = hammer_mass_cap(&string, position, &head);
                    if hammer.mass > cap {
                        let lighter = cap / hammer.mass;
                        faster = lighter.powf(-HAMMER_HEAD_SPEED);
                        // t ~ (m / K)^(1 / (a + 1)) v^((1 - a) / (a + 1)):
                        // K x lighter x faster^(1 - a) keeps it.
                        soften =
                            (lighter * faster.powf(1.0 - hammer.alpha())).powf(HAMMER_FELT_FOLLOWS);
                        hammer.mass = cap;
                        hammer.velocity *= faster;
                        hammer.force_at_1mm *= soften;
                    }
                }
                // A soft strike stays in contact at most SOFT_CONTACT_SPAN
                // times as long as this key's v100 strike, and no more
                // than about a period: the slower and softer (Dynamics'
                // Hardness lean) a strike, the longer the felt hugs the
                // string, and the Old Upright's C4 from v80 down held it
                // 1.3 periods, its fundamental 9 dB under v100's and the
                // board's knock on top (Bram's play test #3: "the hammer
                // always sounds very loud, soft or hard"). The felt is
                // made just stiff enough to hold the bound; v100 and up
                // are untouched.
                let v100 = HammerParams {
                    velocity: defaults::HAMMER_SPEED_V100 * faster,
                    force_at_1mm: p.get(params::HARDNESS)
                        * (f0 / 440.0).powf(defaults::HAMMER_HARDNESS_SLOPE)
                        * self.key_vel_factor(kv::HARDNESS, key, REFERENCE_VELOCITY)
                        * soften,
                    ..hammer
                };
                let v100_contact = v100.rigid_contact_time();
                let limit = (SOFT_CONTACT_SPAN * v100_contact)
                    .min(v100_contact.max(SOFT_CONTACT_PERIODS / f0));
                let contact = hammer.rigid_contact_time();
                if contact > limit {
                    hammer.force_at_1mm *= (contact / limit).powf(hammer.alpha() + 1.0);
                }
                hammer.force_at_1mm *= brightness_hardness(self.voiced_brightness(key));
                // Per-key jitter of the 90/10 split, fixed for a key.
                let jitter = ((key as u32).wrapping_mul(2_654_435_761) >> 16) as f64 / 65_536.0;
                let share = HAMMER_SHARE * (1.0 + HAMMER_SHARE_JITTER * (2.0 * jitter - 1.0));
                (ExciterSpec::Hammer(hammer), share, knock)
            }
            ExciterKind::Bow => {
                // The Key/Vel pairs lean the bow speed and force; the
                // Schelleng-relative force follows the speed, so every
                // velocity plays inside the window.
                bow_speed_factor = factor(kv::BOW_SPEED);
                bow_force_factor = factor(kv::BOW_FORCE);
                heard = db_to_gain(bow_heard_db(dynamics, lean));
                let model = self.bow_model(string.f0);
                if lean < 0.0 && model == BowModel::ElastoPlastic {
                    // A softer elasto-plastic stroke is never pressed
                    // harder for its speed than the knob sets: its slower
                    // bow already narrows the window, and pressed at its
                    // top the Resonant Cello's C#2 at v45 sat in a weak,
                    // raucous motion for 0.7 s before it spoke (its Bow
                    // force vel -0.2 is there to lighten the hard strokes).
                    // The table bow keeps its lean: lighter there, its
                    // soft strokes at the split ran 1.4x the
                    // elasto-plastic bow's centroid.
                    bow_force_factor = bow_force_factor.min(1.0);
                }
                let (force, speed) = self.bow_force_speed(
                    model,
                    &string,
                    position,
                    bow_speed_factor,
                    bow_force_factor,
                );
                let friction = self.bow_friction(model, &string, position, speed, force);
                let attack = p.get(params::BOW_ATTACK) * 1e-3;
                (
                    match model {
                        BowModel::ElastoPlastic => ExciterSpec::Bow {
                            force,
                            speed,
                            friction,
                            attack,
                        },
                        BowModel::Table => ExciterSpec::TableBow {
                            force,
                            speed,
                            friction,
                            attack,
                        },
                    },
                    0.0,
                    force,
                )
            }
        };
        // Eco (plan 23): the same knobs drive the cheap exciters, on
        // strings without their second polarisation. The bow is already
        // the key's (`bow_model`).
        let high = self.high_tier();
        let exciter = match exciter {
            ExciterSpec::Plectrum(pick) if !high => ExciterSpec::RaisedCosinePluck(pick),
            ExciterSpec::Hammer(hammer) if !high => ExciterSpec::CommutedHammer(hammer),
            other => other,
        };
        let damper = self.damper_spec(
            &string,
            factor(kv::DAMPER_MASS),
            factor(kv::DAMPER_POSITION),
        );
        // Strings 2 and 3 (plan 19.11): their own String row, the Unison
        // detune spread (and +-3 % strength) on top, and the
        // una corda pedal leaves a hammer's third string unstruck.
        let strings_mode = self.strings_mode();
        let slot = if strings_mode {
            self.string_for(key)
        } else {
            0
        };
        let n = if strings_mode {
            1
        } else {
            self.strings_at(key)
        };
        let (mut detune_cents, mut strength) =
            defaults::unison_spread(n, p.get(params::UNISON_DETUNE));
        // Age's unison drift (plan 4.6), fixed per key and string.
        let age = p.get(params::AGE);
        if age > 0.0 {
            for (s, d) in detune_cents.iter_mut().enumerate().take(n) {
                *d += AGE_DRIFT_CENTS * age * age_draw(key as i64, s, 1);
            }
        }
        let secondary_stiffness =
            1.0 + AGE_JITTER * ((age - 0.5) / 0.5).clamp(0.0, 1.0) * age_draw(key as i64, 0, 2);
        if self.una_corda && kind == ExciterKind::Hammer && n == MAX_STRINGS {
            strength[MAX_STRINGS - 1] = 0.0;
        }
        let mut overrides = [None; MAX_STRINGS];
        for (s, o) in overrides.iter_mut().enumerate().take(n).skip(1) {
            let pitch = key as f64 + params::tuning(p, s);
            *o = Some(self.slot_string(s, pitch, key, damping_factor, brightness_factor));
        }
        // No two real strings are alike: each extra unison string differs a
        // little from the first, fixed per key and string, so the partials'
        // beats decohere instead of nulling to nothing (review C5).
        for s in 1..n {
            if let Some(o) = overrides[s].as_mut() {
                o.f0 *= 2f64.powf(MICRO_DETUNE_CENTS * age_draw(key as i64, s, 3) / 1200.0);
                o.stiffness *= 1.0 + MICRO_STIFFNESS * age_draw(key as i64, s, 4);
            }
            strength[s] *= 1.0 + MICRO_STRENGTH * age_draw(key as i64, s, 5);
        }
        if slot > 0 {
            // Stopped on that string: its own string, at the key's pitch.
            let pitch = key as f64 + params::tuning(p, 0);
            overrides[0] =
                Some(self.slot_string(slot, pitch, key, damping_factor, brightness_factor));
        }
        let spec = NoteSpec {
            model: StringModel::Waveguide,
            string,
            strings: n,
            detune_cents,
            strength,
            overrides,
            exciter,
            position,
            secondary_share: share,
            // A table-bowed High note (the split bow) as Eco's: its second
            // polarisation changed nothing measured (its share is 0).
            secondary: high && !matches!(exciter, ExciterSpec::TableBow { .. }),
            damper: Some(damper),
            termination: self.termination(&string),
            buzz: self.buzz(&string),
            secondary_stiffness,
            heard,
        };
        let extras = NoteExtras {
            kind,
            bow_model: self.bow_model(string.f0),
            brightness_factor,
            damping_factor,
            mechanics_force,
            bow_speed_factor,
            bow_force_factor,
            slot,
            bridge_x: (key as f64 - 69.0) * p.get(params::KEY_SPREAD) * 0.01,
            heard,
        };
        (spec, extras)
    }

    /// Excited-string slot `s`'s string for `key`: its own Tuning,
    /// Stiffness, Damping and Brightness, with the note's Key/Vel factors.
    fn slot_string(
        &self,
        s: usize,
        pitch: f64,
        key: u8,
        damping_factor: f64,
        brightness_factor: f64,
    ) -> StringParams {
        let p = &self.params;
        let get = |base: u32| params::slot_value(p, base, s);
        let f0 = units::midi_to_hz(pitch + self.stretch(pitch)).max(units::MIN_F0_HZ);
        let (wound_b, _) = self.winding(key);
        StringParams {
            f0,
            tension: defaults::TENSION_N,
            length_a4: defaults::LENGTH_A4_M,
            stiffness: units::stiffness_at(
                f0,
                params::stiffness_from_knob(get(params::STIFFNESS)),
                self.template().stiffness_slope(),
            ) * wound_b,
            t60: get(params::DAMPING) * damping_factor,
            brightness: (get(params::BRIGHTNESS) * brightness_factor).clamp(0.0, 1.0),
            bend_range: defaults::BEND_RANGE_ST,
        }
    }

    /// A bow's normal force (N) and speed (m/s) on `string`, bowed at
    /// `beta`, from the Bow knobs: speed = the knob times the note's
    /// Key/Vel factor and the voicing law, force the Schelleng-relative
    /// knob's point in the window at that speed (the table bow's window on
    /// Eco) times its own Key/Vel factor.
    fn bow_force_speed(
        &self,
        model: BowModel,
        string: &StringParams,
        beta: f64,
        speed_factor: f64,
        force_factor: f64,
    ) -> (f64, f64) {
        let ep = model == BowModel::ElastoPlastic;
        // Voicing law (plan 4.2): the bridge force of Helmholtz motion goes
        // as R_s v_b / beta, and R_s = T / (2 L f0) falls as f0^-0.3 on
        // this scale, so the bow speeds up by the same law across the keys.
        let mut voicing = (string.f0 / 440.0).powf(defaults::BOW_SPEED_SLOPE);
        if !ep && string.f0 > TABLE_BOW_TREBLE_HZ {
            // The table bow's treble is mostly direct sound, which #3 raised
            // 8 dB: above C5 it slows as 1/sqrt(f0), so one v127 voice
            // stays under -3 dBFS anywhere on the string (checkpoint
            // review: Eco C7 bowed 5 cm from the bridge peaked -0.6 dBFS).
            voicing *= (TABLE_BOW_TREBLE_HZ / string.f0).sqrt();
        }
        // Helmholtz motion's amplitude goes as v_b / beta, so a player
        // bowing near the bridge slows the bow down; this one does it for
        // them, keeping sul ponticello at about the same level (Bram #10).
        // The elasto-plastic bow slows by the square root only: below 4-5
        // cm its bass leaves Helmholtz motion anyway (Schelleng's window
        // closes), slowing it fully moved that edge further out on C3/A3,
        // and not slowing it let C6 strokes rise +10 dB (+8 this way).
        let quieting = if ep { BOW_QUIET_HIGH } else { BOW_QUIET_ECO };
        let ponticello = (beta / BOW_QUIET_BELOW).min(1.0).powf(quieting);
        let speed = (self.params.get(params::BOW_SPEED) * speed_factor * voicing * ponticello)
            .clamp(0.02, 1.0);
        let r_s = string.wave_impedance();
        let knob = self.params.get(params::BOW_FORCE);
        let f0 = string.f0;
        let force =
            playability::schelleng_force_at(model, self.template(), knob, beta, r_s, speed, f0);
        // The Key/Vel lean moves the force inside the window, never out of
        // it: every velocity still plays, in tune.
        let (lo, hi) = playability::force_window_at(model, self.template(), beta, r_s, speed, f0);
        // And whatever the bowing point, never more than 3x the window's top
        // at the instrument's own bowing point (Bram #10).
        let (_, top) =
            playability::force_window_at(model, self.template(), BOW_HOME_BETA, r_s, speed, f0);
        (
            (force * force_factor)
                .clamp(lo, hi)
                .min(BOW_FORCE_CEILING * top),
            speed,
        )
    }

    /// Test hook (after `activate`): the split bow's Eco and High split
    /// points (Hz; 0 or infinity plays one bow everywhere).
    #[doc(hidden)]
    pub fn set_bow_split_hz(&mut self, eco: f64, high: f64) {
        self.bow_split_hz = (eco, high);
    }

    /// Which bow plays a note at `f0`: the elasto-plastic bow below E4 (the
    /// Eco table bow started there in octave / multiple-slip motion for
    /// 200-300 ms, C3 v127's 2nd partial 18 dB over f0, where the
    /// elasto-plastic bow speaks in 10-40 ms), the table bow from E4 up,
    /// where on the Resonant Cello it turned aperiodic or fell silent
    /// (E4 v100's autocorrelation 0.38, G4 v127 and from A#4 v100 -63 dB
    /// of noise) and the table bow stays periodic (>= 0.96 to C7).
    pub fn bow_model(&self, f0: f64) -> BowModel {
        let ep = if self.high_tier() {
            f0 < self.bow_split_hz.1
        } else {
            f0 < self.bow_split_hz.0
        };
        if ep {
            BowModel::ElastoPlastic
        } else {
            BowModel::Table
        }
    }

    /// The bow's friction for a stroke at `force` and `speed` (phase-3
    /// queue item 6): with *Bow grip* up the bristles' corner rises with
    /// the force's place in its window, from 3 f0 (4 on the
    /// elasto-plastic bow, `EP_CORNER_LIFT`) at the bottom to 2 f0 more
    /// at the top, so a harder bow is less compliant — brighter and
    /// less flat — while a soft one keeps the corner that plays in tune.
    /// Measured at grip 1 (A3, phase 4 unit 2's node): the knob's whole
    /// travel within +2.9 / -0.8 cents at 0.08 m/s (-8.3 at grip 0), at
    /// most 19.7 cents flat at 0.165 m/s (45.2). Off by
    /// default: at the instrument's bowing point it moves test 7's
    /// out-of-mask power by up to +12 dB on single notes (MIDI 69, 70, 75,
    /// 78) though the octave's mean improves 1.5 dB.
    fn bow_friction(
        &self,
        model: BowModel,
        string: &StringParams,
        beta: f64,
        speed: f64,
        force: f64,
    ) -> FrictionParams {
        let (lo, hi) = playability::force_window_at(
            model,
            self.template(),
            beta,
            string.wave_impedance(),
            speed,
            string.f0,
        );
        let place = ((force / lo).ln() / (hi / lo).ln()).clamp(0.0, 1.0);
        let base = FrictionParams::default();
        let (lift, s2) = match model {
            BowModel::ElastoPlastic => {
                let s2 = (base.s2 * (EP_S2_SPEED / speed.max(1e-3)).powf(EP_S2_SLOPE))
                    .clamp(EP_S2_MIN, base.s2);
                // The lift comes in as s2 goes, so a bow at or under the
                // Init speed keeps its calibrated friction exactly.
                let eased = (base.s2 - s2) / (base.s2 - EP_S2_MIN);
                (EP_CORNER_LIFT * eased, s2)
            }
            BowModel::Table => (0.0, base.s2),
        };
        let corner =
            base.bristle_corner + lift + BOW_GRIP_SPAN * self.params.get(params::BOW_GRIP) * place;
        FrictionParams {
            bristle_corner: corner.min(BRISTLE_CORNER_MAX_FRACTION * self.sample_rate / string.f0),
            s2,
            ..base
        }
    }

    /// The damper a new note gets (plan 17B, 13): *Release* scales the
    /// pad's mass up to a cap and how firmly the holding spring presses it
    /// (how fast the note stops), not the landing, which stays a faint
    /// touch; its Key/Vel pairs the mass and the position.
    fn damper_spec(
        &self,
        string: &StringParams,
        mass_factor: f64,
        position_factor: f64,
    ) -> DamperSpec {
        let p = &self.params;
        let hardness = DAMPER_RELEASE_SPAN.powf(p.get(params::RELEASE));
        DamperSpec {
            params: DamperParams {
                mass: (DAMPER_SOFT_MASS_KG * hardness * mass_factor).min(DAMPER_MAX_MASS_KG),
                speed: DAMPER_LANDING_SPEED,
                stiffness: p.get(params::DAMPER_STIFFNESS),
                damping: p.get(params::DAMPER_DAMPING),
                hold: hardness.powf(0.25),
            },
            position: self.position_on(params::DAMPER_POSITION, position_factor, string),
        }
    }

    /// The *Exciter* pill's current choice.
    pub fn exciter_kind(&self) -> ExciterKind {
        ExciterKind::from_param(self.params.get(params::EXCITER))
    }

    fn live_voices(&self) -> impl Iterator<Item = usize> + '_ {
        (0..MAX_VOICES).filter(|&v| self.engine.voice_active(v) && !self.engine.voice_fading(v))
    }

    /// The voice to give up for a new note: a note still starting
    /// (`Voice::spare_s`: `STEAL_SPARE_S`, and a bow's attack) only if nothing else sounds, then released ones
    /// before held ones; among those the quietest now, the oldest on a tie
    /// (Bram's play test: the oldest went first, so a held chord's notes
    /// went before a pedalled tail struck later, and a pedalled bass note
    /// before a fainter treble one).
    fn steal_candidate(&self) -> Option<usize> {
        self.first_to_give(|_| true)
    }

    /// The first live voice `pick` accepts in the order voices give way
    /// (`steal_candidate`'s).
    fn first_to_give(&self, pick: impl Fn(usize) -> bool) -> Option<usize> {
        self.live_voices().filter(|&v| pick(v)).min_by(|&a, &b| {
            let key = |v: usize| {
                (
                    self.voices[v].age < self.voices[v].spare_s,
                    !self.engine.voice_released(v),
                )
            };
            key(a)
                .cmp(&key(b))
                .then(
                    self.engine
                        .voice_ring_power(a)
                        .total_cmp(&self.engine.voice_ring_power(b)),
                )
                .then(self.engine.voice_age(a).cmp(&self.engine.voice_age(b)))
        })
    }

    /// Background strings and resonators per string for the current
    /// *Resonance* (`background::MAX_MODES` on either tier).
    fn background_layout(&self) -> (usize, usize) {
        let r = [0, 12, 48][(self.params.get(params::BG_RANGE).round() as usize).min(2)];
        let strings = if r == 0 { 0 } else { 2 * r + 1 };
        (strings, background::MAX_MODES)
    }

    /// B at A4 (the Stiffness knob) and the slope across the compass.
    fn stiffness_law(&self) -> (f64, f64) {
        (
            params::stiffness_from_knob(self.params.get(params::STIFFNESS)),
            self.template().stiffness_slope(),
        )
    }

    /// Strings voice mode (plan 19.13).
    pub fn strings_mode(&self) -> bool {
        self.params.get(params::VOICE_MODE) >= 0.5
    }

    /// Which excited string plays `key` in Strings mode: the one with the
    /// highest open pitch at or below it (the lowest when none is), open
    /// at the Root for the first and the Root plus its Tuning for the rest.
    pub fn string_for(&self, key: u8) -> usize {
        let root = self.params.get(params::ROOT).round();
        let open = |s: usize| {
            if s == 0 {
                root
            } else {
                root + params::tuning(&self.params, s)
            }
        };
        let n = self.string_count();
        let k = key as f64;
        (0..n)
            .filter(|&s| open(s) <= k + 1e-9)
            .max_by(|&a, &b| open(a).total_cmp(&open(b)).then(b.cmp(&a)))
            .unwrap_or_else(|| {
                (0..n)
                    .min_by(|&a, &b| open(a).total_cmp(&open(b)))
                    .unwrap_or(0)
            })
    }

    /// Whether excited string `slot`'s note is being played (Strings mode).
    fn slot_played(&self, slot: usize) -> bool {
        (0..MAX_VOICES).any(|v| {
            self.voices[v].key.is_some()
                && self.voices[v].extras.slot == slot
                && self.engine.voice_active(v)
                && !self.engine.voice_fading(v)
                && !self.engine.voice_released(v)
        })
    }

    /// Age's dead strings (plan 4.6): T60 and Brightness factors.
    fn age_t60(&self) -> f64 {
        1.0 - AGE_SHORTENING * self.params.get(params::AGE)
    }

    fn age_brightness(&self) -> f64 {
        1.0 - AGE_DULLING * self.params.get(params::AGE)
    }

    /// Age's drift of sympathetic or background string `which` (a ratio).
    fn age_other_drift(&self, which: i64, salt: u64) -> f64 {
        let age = self.params.get(params::AGE);
        if age <= 0.0 {
            return 1.0;
        }
        let cents = AGE_OTHER_DRIFT_CENTS * age * age_draw(which, 0, salt);
        2f64.powf(cents / 1200.0)
    }

    /// The nut's termination node for the *Termination* pill (plan 17C).
    fn termination(&self, string: &StringParams) -> Option<Termination> {
        let p = &self.params;
        let fret = match p.get(params::TERMINATION).round() as i64 {
            1 => 0.0,
            2 => FRET_STIFFNESS_TL * p.get(params::FRET_STIFFNESS),
            _ => return None,
        };
        let per_metre = string.tension / string.length();
        let stiffness = (STOP_STIFFNESS_TL * p.get(params::STOP_STIFFNESS) + fret) * per_metre;
        // The flesh's mass puts the finger's own resonance (on its spring)
        // this many times above the note; the Stop mass knob scales it.
        let flesh = STOP_STIFFNESS_TL * per_metre;
        let omega = 2.0 * std::f64::consts::PI * STOP_RESONANCE_F0 * string.f0;
        Some(Termination {
            mass: flesh / (omega * omega) * p.get(params::STOP_MASS),
            stiffness,
            resistance: FLESH_RESISTANCE_R * string.wave_impedance(),
        })
    }

    /// The fret-buzz barrier (Fretted only) for `string`: position and gap
    /// (m). The knob is the gap from E2 up; below E2 it grows with the
    /// vibrating length (checkpoint review #9): a string swings in
    /// proportion to its length for the same relative excursion, so a
    /// fixed 0.3 mm left every note below ~MIDI 30 resting on the fret at
    /// v100 (180-340 slaps a second, +72..+105 cents). Not shrunk above
    /// E2: a shorter treble gap made A3 and E5 buzz at every touch.
    fn buzz(&self, string: &StringParams) -> Option<(f64, f64)> {
        (self.params.get(params::TERMINATION).round() as i64 == 2).then(|| {
            let scale = units::string_length(string.f0, string.length_a4)
                / units::string_length(BUZZ_REFERENCE_HZ, string.length_a4).max(1e-9);
            (
                BUZZ_POSITION,
                self.params.get(params::BUZZ) * 1e-3 * scale.max(1.0),
            )
        })
    }

    /// The Auto-stretch offset (semitones) at `key`, 0 when it is off.
    fn stretch(&self, key: f64) -> f64 {
        if self.params.get(params::AUTO_STRETCH) < 0.5 {
            return 0.0;
        }
        let law = self.stiffness_law();
        let i = key.round() as i64 - background::STRETCH_LOW_KEY;
        match usize::try_from(i) {
            Ok(i) if i < background::STRETCH_KEYS && self.stretch_for == Some(law) => {
                self.stretch_table[i] / 100.0
            }
            // Outside `process` before the table caught up (a probe).
            _ => background::stretch_cents(key, law.0, law.1) / 100.0,
        }
    }

    /// Recomputes the stretch table when the stiffness law moved.
    fn refresh_stretch(&mut self) {
        let law = self.stiffness_law();
        if self.params.get(params::AUTO_STRETCH) >= 0.5 && self.stretch_for != Some(law) {
            background::stretch_table(law.0, law.1, &mut self.stretch_table);
            self.stretch_for = Some(law);
        }
    }

    /// A wound string's (plan 19.5) stiffness and T60 factors at `key`.
    fn winding(&self, key: u8) -> (f64, f64) {
        if self
            .template()
            .wound_below()
            .is_some_and(|below| (key as f64) < below)
        {
            (0.3, 1.0 / 1.3)
        } else {
            (1.0, 1.0)
        }
    }

    /// Tunes, damps and glides the background strings (per sub-block).
    /// Background slot j's pitch (Hz): the key j - CENTRE semitones from
    /// the gliding Root, tempered (stretched) blended toward its just
    /// ratio, with Age's drift.
    fn bg_pitch(&self, j: usize) -> f64 {
        let p = &self.params;
        let tuning = params::tuning(p, 0);
        let root = self.bg_root;
        let root_hz = units::midi_to_hz(root + tuning + self.stretch(root));
        let i = j as f64 - background::CENTRE as f64;
        let key = root + i;
        let tempered = units::midi_to_hz(key + tuning + self.stretch(key));
        let steps = i.round() as i64;
        let (n, d) = params::JUST_RATIOS[steps.rem_euclid(12) as usize];
        let just = root_hz * n as f64 / d as f64 * 2f64.powi(steps.div_euclid(12) as i32);
        tempered
            * (just / tempered).powf(params::just_blend(p))
            * self.age_other_drift(key.round() as i64, 4)
    }

    fn update_background(&mut self) {
        let (strings, modes) = self.background_layout();
        let p = &self.params;
        let target = p.get(params::ROOT).round();
        let glide = sympathetic::GLIDE_S * self.sample_rate / SUB_BLOCK as f64;
        if target != self.bg_target {
            // A Root change glides the whole bank over 30 ms.
            self.bg_target = target;
            self.bg_rate = (target - self.bg_root).abs() / glide.max(1.0);
        }
        if self.bg_root != target {
            let step = self.bg_rate.max(1e-6);
            self.bg_root += (target - self.bg_root).clamp(-step, step);
        }
        let decay = [p.get(params::BG_DAMPING), p.get(params::BG_BRIGHTNESS)];
        let amount = p.get(params::BG_AMOUNT);
        // The pitch key only: decay and amount no longer retune (plan 26
        // item 6), and Age's drift is in it (plan 25's R3 found it missing).
        let knobs = [
            params::just_blend(p),
            params::tuning(p, 0),
            p.get(params::BG_STIFFNESS),
            p.get(params::AUTO_STRETCH),
            p.get(params::STIFFNESS),
            p.get(params::AGE),
            // The Shape's stiffness slope moves the stretch.
            p.get(params::SHAPE),
        ];
        let tuned = (strings * 8 + modes, self.bg_root, knobs);
        let lo = background::CENTRE - strings / 2;
        let new_layout = self.background.set_layout(lo, strings, modes);
        if new_layout || self.bg_decay != Some(decay) {
            self.bg_decay = Some(decay);
            self.background.set_decay(decay[0], decay[1]);
        }
        self.background.set_amount(amount);
        if self.bg_tuned != Some(tuned) {
            self.bg_tuned = Some(tuned);
            self.bg_retune_left = strings;
            self.bg_cursor %= strings.max(1);
        }
        if self.bg_retune_left > 0 {
            // A new layout tunes at once; a pitch move (a Root glide, a
            // Tuning sweep) retunes an eighth of the strings per sub-block,
            // round robin, so each follows within ~5 ms.
            let batch = if new_layout {
                strings
            } else {
                strings.div_ceil(BG_RETUNE_SUB_BLOCKS)
            };
            let b = params::stiffness_from_knob(self.params.get(params::BG_STIFFNESS));
            for _ in 0..batch.min(self.bg_retune_left) {
                let j = lo + self.bg_cursor;
                let f = self.bg_pitch(j);
                self.background.retune(j, f, b);
                self.bg_cursor = (self.bg_cursor + 1) % strings;
                self.bg_retune_left -= 1;
            }
        }
        self.background.advance_fades(SUB_BLOCK);
        self.background.finish_retune();
        // Pedal (plan 19.12): down, everything rings; up, a string rings
        // only while its key is held, or above F6.
        let mut held = [false; 128];
        for v in 0..MAX_VOICES {
            if let Some(key) = self.voices[v].key {
                if self.engine.voice_active(v) && !self.engine.voice_released(v) {
                    held[key as usize] = true;
                }
            }
        }
        let sustaining = self.sustaining();
        let low = self.bg_root.round() as i64 - (strings / 2) as i64;
        let mut held_bits = 0u128;
        for (k, h) in held.iter().enumerate() {
            held_bits |= u128::from(*h) << k;
        }
        let damp_key = (held_bits, sustaining, low, strings, lo);
        if !new_layout && self.bg_damp_key == Some(damp_key) {
            return;
        }
        self.bg_damp_key = Some(damp_key);
        for j in 0..strings {
            let key = low + j as i64;
            let free = sustaining
                || (0..128).contains(&key) && held[key as usize]
                || key as f64 > background::UNDAMPED_ABOVE;
            self.background.set_damped(lo + j, !free);
        }
    }

    fn start_note(&mut self, key: u8, channel: i16, note_id: Option<i32>, velocity: f64) {
        // One string per key: re-plucking a sounding key stops it first.
        for v in 0..MAX_VOICES {
            if self.voices[v].key == Some(key) && self.engine.voice_active(v) {
                if !self.engine.voice_released(v) {
                    // Its note-off is still to come: it must not release
                    // this new note (`release`).
                    let owed = &mut self.owed_offs[key as usize & 127];
                    *owed = owed.saturating_add(1).min(4);
                }
                self.engine.fade_voice(v);
            }
        }
        self.reap_ended_notes();
        let (mut spec, extras) = self.note_spec(key, velocity);
        if self.strings_mode() {
            // A new note on a busy string: the old one is damped, as a
            // re-fretted string is.
            for v in 0..MAX_VOICES {
                if self.voices[v].key.is_some()
                    && self.voices[v].extras.slot == extras.slot
                    && self.engine.voice_active(v)
                    && !self.engine.voice_released(v)
                {
                    self.engine.note_off(v);
                    self.engine.press_damper(v);
                }
            }
        }
        self.last_x = extras.bridge_x;
        let mut price = self.price_at(key);
        let budget = self.effective_budget();
        // The power saver's ladder before any note is stolen: the others'
        // second polarisations, their unisons collapsed to one string,
        // then this note's own second polarisation.
        while self.live_voices().count() > 0 && self.budget_used() + price > budget {
            if !self.degrade_once() {
                break;
            }
        }
        if spec.secondary && self.live_voices().count() > 0 && self.budget_used() + price > budget {
            spec.secondary = false;
            price = self.price_shaped(key, spec.strings, Some(false));
        }
        // A new note takes the budget's room from at most one voice: when
        // the clock can't hold even that, it is admitted over budget and
        // the governor sheds per block (`govern`), instead of this loop
        // emptying a chord to make room for its last note.
        let mut budget_steals = 0;
        while self.live_voices().count() >= POLYPHONY
            || (self.live_voices().count() > 0
                && budget_steals < 1
                && self.budget_used() + price > budget)
        {
            budget_steals += 1;
            match self.steal_candidate() {
                Some(v) => self.engine.fade_voice(v),
                None => break,
            }
        }
        let voice = match self.engine.note_on(&spec) {
            Ok(v) => v,
            Err(NoteError::NoFreeVoice) => {
                // Every spare slot is still fading: cut the oldest short.
                let oldest = (0..MAX_VOICES)
                    .filter(|&v| self.engine.voice_fading(v))
                    .min_by_key(|&v| self.engine.voice_age(v));
                let Some(oldest) = oldest else { return };
                self.engine.kill_voice(oldest);
                self.readouts.hard_cuts += 1;
                self.reap_ended_notes();
                match self.engine.note_on(&spec) {
                    Ok(v) => v,
                    Err(_) => return,
                }
            }
            Err(NoteError::Invalid) => return,
        };
        self.note_counter += 1;
        self.started |= 1 << voice;
        let seed = (voice as u64) << 40 | self.note_counter;
        self.voices[voice] = Voice {
            key: Some(key),
            channel,
            note_id,
            cost_ns: price,
            string: std::array::from_fn(|s| spec.overrides[s].unwrap_or(spec.string)),
            extras,
            position: spec.position,
            damper_pending: false,
            tuning_on: params::tuning(&self.params, 0),
            vibrato: Vibrato::new(self.params.get(params::VIB_ERROR), seed),
            seek: if self.params.get(params::TERMINATION).round() as i64 == 1 {
                Seek::draw(self.params.get(params::SEEK), seed)
            } else {
                Seek::default()
            },
            age: 0.0,
            glide_cents: 0.0,
            base_semitones: 0.0,
            last_semitones: f64::NAN,
            glide_phase: 0,
            spare_s: STEAL_SPARE_S
                + if extras.kind == ExciterKind::Bow {
                    self.params.get(params::BOW_ATTACK) * 1e-3
                } else {
                    0.0
                },
            ratio: 1.0,
        };
        self.bowing |= extras.kind == ExciterKind::Bow;
        if extras.kind != self.last_kind {
            self.last_kind = extras.kind;
            if self.live_voices().count() <= 1 {
                // Nothing else sounds: the new trim applies at once.
                self.gain_target = db_to_gain(self.output_db());
                self.gain = self.gain_target;
            }
        }
        // Starts on the pitch held notes are at now (a bend in progress).
        self.retune(voice, 0.0);
    }

    /// The pitch ratio a held voice plays at, `dt` seconds on: the Tuning
    /// knob's move since its note-on, the channel bend, a fretless
    /// finger's slide onto the pitch and its vibrato (plan 17F: mod-wheel
    /// scaled depth).
    fn retune(&mut self, v: usize, dt: f64) {
        let p = &self.params;
        let wheel_share = p.get(params::VIB_MOD);
        let depth = p.get(params::VIB_DEPTH) * (1.0 - wheel_share + wheel_share * self.wheel);
        let (rate, delay, attack) = (
            p.get(params::VIB_RATE),
            p.get(params::VIB_DELAY),
            p.get(params::VIB_ATTACK),
        );
        let range = params::BEND_RANGE_SEMITONES[(p.get(params::BEND_RANGE).round() as usize)
            .min(params::BEND_RANGE_SEMITONES.len() - 1)];
        let bend = self.bend * range;
        // A string stretched by a hard strike sounds sharp and settles as
        // its swing dies: the rise follows the ringing energy (tension
        // modulation, Bank & Sujbert's longitudinal coupling). It moves
        // slowly, so it is looked at every `GLIDE_EVERY` sub-blocks: each
        // retune walks every string of the voice.
        let swing = self.engine.voice_ring_power(v);
        let glide_scale = self.glide_scale;
        let voice = &mut self.voices[v];
        let vibrato = voice.vibrato.step(dt, rate, depth, delay, attack);
        voice.age += dt;
        voice.glide_phase = (voice.glide_phase + 1) % GLIDE_EVERY;
        if voice.glide_phase == 0 {
            let target = (glide_scale * GLIDE_CENTS_PER_RING * swing.powf(GLIDE_EXPONENT))
                .min(GLIDE_MAX_CENTS);
            let ease = 1.0 - (-dt * GLIDE_EVERY as f64 / GLIDE_EASE_S).exp();
            voice.glide_cents += (target - voice.glide_cents) * ease;
            // Spent: back to exactly in tune (a retuned string reads its
            // loop through a fractional delay, which costs).
            if voice.glide_cents < GLIDE_FLOOR_CENTS && target < GLIDE_FLOOR_CENTS {
                voice.glide_cents = 0.0;
            }
        }
        let cents = vibrato + voice.seek.offset(voice.age);
        voice.base_semitones = self.tuning - voice.tuning_on + bend + cents / 100.0;
        let semitones = voice.base_semitones + voice.glide_cents / 100.0;
        // The same pitch as the last look needs no power.
        if semitones == voice.last_semitones {
            return;
        }
        voice.last_semitones = semitones;
        let ratio = 2f64.powf(semitones / 12.0);
        // 0.004 ct of change: the glide's tail is not worth a retune.
        if (ratio / voice.ratio - 1.0).abs() > GLIDE_RETUNE_STEP {
            voice.ratio = ratio;
            self.engine.set_voice_pitch(v, ratio);
        }
    }

    /// Channel pitch bend, -1..1 of the Bend range, `frame_offset`
    /// samples into the next `process`.
    pub fn pitch_bend(&mut self, value: f64, frame_offset: u32) {
        if value.is_finite() {
            self.push(frame_offset, Event::PitchBend(value.clamp(-1.0, 1.0)));
        }
    }

    /// Mod wheel (CC1), 0..1: scales the vibrato depth by the *Vib mod
    /// wheel* share.
    pub fn mod_wheel(&mut self, value: f64, frame_offset: u32) {
        if value.is_finite() {
            self.push(frame_offset, Event::ModWheel(value.clamp(0.0, 1.0)));
        }
    }

    /// Queues a note end for every voice that stopped since the last look
    /// (a retired, stolen, choked or killed one). Called before a voice
    /// slot can be reused and at the end of each block.
    fn reap_ended_notes(&mut self) {
        let mut bits = self.started;
        while bits != 0 {
            let v = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if self.engine.voice_active(v) {
                continue;
            }
            self.started &= !(1 << v);
            if self.note_ends_len < NOTE_END_QUEUE {
                let voice = &self.voices[v];
                let at = (self.note_ends_head + self.note_ends_len) % NOTE_END_QUEUE;
                self.note_ends[at] = NoteEnd {
                    key: voice.key.unwrap_or(0),
                    channel: voice.channel,
                    note_id: voice.note_id,
                };
                self.note_ends_len += 1;
            }
        }
    }

    /// The oldest ended note not yet taken, if any.
    pub fn peek_note_end(&self) -> Option<NoteEnd> {
        (self.note_ends_len > 0).then(|| self.note_ends[self.note_ends_head])
    }

    /// Drops the note `peek_note_end` showed (the host took the event).
    pub fn pop_note_end(&mut self) {
        if self.note_ends_len > 0 {
            self.note_ends_head = (self.note_ends_head + 1) % NOTE_END_QUEUE;
            self.note_ends_len -= 1;
        }
    }

    /// The oldest ended note, removed.
    pub fn take_note_end(&mut self) -> Option<NoteEnd> {
        let end = self.peek_note_end();
        self.pop_note_end();
        end
    }

    fn release(&mut self, m: NoteMatch) {
        let sustaining = self.sustaining();
        // One MIDI note-off answers one note-on: with a key and channel but
        // no id, it goes to the note that was struck again over (its voice
        // faded out at the retrigger) before it reaches the new one, so a
        // clip and a live key on one pitch keep the later note ringing.
        let one_only = m.key.is_some() && m.channel.is_some() && m.note_id.is_none();
        if let (true, Some(key)) = (one_only, m.key) {
            let owed = &mut self.owed_offs[key as usize & 127];
            if *owed > 0 {
                *owed -= 1;
                return;
            }
        } else if let Some(key) = m.key {
            self.owed_offs[key as usize & 127] = 0;
        } else {
            self.owed_offs = [0; 128];
        }
        for v in 0..MAX_VOICES {
            if m.matches(&self.voices[v])
                && self.engine.voice_active(v)
                && !self.engine.voice_released(v)
            {
                self.engine.note_off(v);
                if sustaining {
                    self.voices[v].damper_pending = true;
                } else {
                    self.engine.press_damper(v);
                }
                if one_only {
                    break;
                }
            }
        }
    }

    /// The Sustain pill or the pedal holds the dampers up.
    fn sustaining(&self) -> bool {
        self.pedal || self.params.get(params::SUSTAIN) >= 0.5
    }

    /// The sustain pedal (CC64) `frame_offset` samples into the next
    /// `process`: down, released notes keep ringing; up, their dampers
    /// drop.
    pub fn sustain_pedal(&mut self, down: bool, frame_offset: u32) {
        self.push(frame_offset, Event::SustainPedal(down));
    }

    /// The pedal's thump (plan 19.12): -30 dB re the Init note at the
    /// default Mechanics, scaled with the Mechanics knob.
    fn pedal_thump(&mut self) {
        let amount = self.params.get(params::MECHANICS) / 0.25;
        if amount > 0.0 {
            self.mechanics_counter += 1;
            self.thump
                .trigger(PEDAL_THUMP_N * amount, self.mechanics_counter);
        }
    }

    /// A note started or stopped: *Tuned to = Played* looks again once the
    /// chord has settled.
    fn note_event(&mut self) {
        self.follow_pending = true;
        self.last_note_event = self.clock;
    }

    /// The una corda pedal (CC67): while down, a three-string hammer note
    /// strikes strings 1 and 2 only (plan 19.12); the third rings through
    /// the bridge.
    pub fn una_corda(&mut self, down: bool, frame_offset: u32) {
        self.push(frame_offset, Event::UnaCorda(down));
    }

    fn choke_voices(&mut self, m: NoteMatch) {
        for v in 0..MAX_VOICES {
            if m.matches(&self.voices[v]) && self.engine.voice_active(v) {
                self.engine.fade_voice(v);
            }
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::NoteOn {
                key,
                channel,
                note_id,
                velocity,
            } => {
                self.start_note(key, channel, note_id, velocity);
                self.note_event();
            }
            Event::NoteOff(m) => {
                self.release(m);
                self.note_event();
            }
            Event::Choke(m) => self.choke_voices(m),
            Event::Param { id, value } => {
                self.params.set(id, value);
                self.params_version += 1;
            }
            Event::Reseed => {
                self.engine.reseed();
                self.creak.reseed();
                self.mechanics_counter = 0;
                self.note_counter = 0;
            }
            Event::PitchBend(value) => self.bend_target = value,
            Event::ModWheel(value) => self.wheel = value,
            Event::SustainPedal(down) => {
                if down != self.pedal {
                    self.pedal_thump();
                    // Released notes count as held while it is down: the
                    // Played base may move (review R9).
                    self.note_event();
                }
                self.pedal = down;
            }
            Event::UnaCorda(down) => self.una_corda = down,
        }
    }

    /// Moves the physical values one sub-block toward their knobs and
    /// pushes the changes into the held voices.
    fn sub_block(&mut self) {
        let step = (SUB_BLOCK as f64 / (SMOOTHING_S * self.sample_rate)).min(1.0);
        let follow = |current: &mut f64, target: f64| {
            let before = *current;
            *current += (target - *current) * step;
            // 1e-4 (0.01 % of a T60, 0.01 cent): a knob touch settles in
            // ~0.18 s, not ~0.4 s of per-sub-block retunes (plan 26).
            if (*current - target).abs() < 1e-4 {
                *current = target;
            }
            *current != before
        };
        let mut loss_moved = false;
        if self.loss_version != self.params_version {
            self.loss_version = self.params_version;
            for s in 0..MAX_STRINGS {
                self.loss_targets.0[s] = params::slot_value(&self.params, params::DAMPING, s).ln();
                self.loss_targets.1[s] = params::slot_value(&self.params, params::BRIGHTNESS, s);
            }
        }
        for s in 0..MAX_STRINGS {
            loss_moved |= follow(&mut self.log_t60[s], self.loss_targets.0[s]);
            loss_moved |= follow(&mut self.brightness[s], self.loss_targets.1[s]);
        }
        follow(&mut self.tuning, params::tuning(&self.params, 0));
        // A bend glides faster than a knob: a wheel is played.
        let bend_step = (SUB_BLOCK as f64 / (BEND_SMOOTHING_S * self.sample_rate)).min(1.0);
        self.bend += (self.bend_target - self.bend) * bend_step;
        if (self.bend - self.bend_target).abs() < 1e-9 {
            self.bend = self.bend_target;
        }
        let gain_for = (self.params_version, self.last_kind as usize);
        if self.gain_for != Some(gain_for) {
            self.gain_for = Some(gain_for);
            self.gain_target = db_to_gain(self.output_db());
        }
        if loss_moved || !self.t60_valid {
            self.t60_now = self.log_t60.map(f64::exp);
            self.t60_valid = true;
        }
        let t60 = self.t60_now;
        // Held bows follow their knobs (the bow ramps each change over
        // 10 ms itself).
        let bow_knobs = [
            self.params.get(params::BOW_FORCE),
            self.params.get(params::BOW_SPEED),
        ];
        let bow_moved = bow_knobs != self.bow_knobs;
        self.bow_knobs = bow_knobs;
        self.refresh_stretch();
        self.update_sympathetic();
        self.update_background();
        self.update_cabinet(step);
        self.bowing = false;
        let sustaining = self.sustaining();
        for v in 0..MAX_VOICES {
            if !self.engine.voice_active(v) || self.engine.voice_fading(v) {
                continue;
            }
            self.retune(v, SUB_BLOCK as f64 / self.sample_rate);
            if self.voices[v].damper_pending && !sustaining {
                self.voices[v].damper_pending = false;
                self.engine.press_damper(v);
            }
            if self.voices[v].extras.kind == ExciterKind::Bow {
                self.bowing = true;
                if bow_moved {
                    let voice = self.voices[v];
                    let (force, speed) = self.bow_force_speed(
                        voice.extras.bow_model,
                        &voice.string[0],
                        voice.position,
                        voice.extras.bow_speed_factor,
                        voice.extras.bow_force_factor,
                    );
                    self.voices[v].extras.mechanics_force = force;
                    self.engine.set_bow(v, force, speed);
                }
            }
            if loss_moved {
                let voice = &self.voices[v];
                let extras = voice.extras;
                // In Strings mode the note's one string is its slot's.
                let knob = |s: usize| if s == 0 { extras.slot } else { s };
                let p: [StringParams; MAX_STRINGS] = std::array::from_fn(|s| StringParams {
                    t60: t60[knob(s)] * extras.damping_factor,
                    brightness: (self.brightness[knob(s)] * extras.brightness_factor)
                        .clamp(0.0, 1.0),
                    ..voice.string[s]
                });
                self.engine.set_voice_string(v, &p);
            }
        }
    }

    /// The cabinet follows its knobs (per sub-block): the bridge nodes
    /// glide to the Shape's node at the Bridge mobility, the body glides
    /// to the knobs' shape (`step` of the way) and crossfades on a Shape
    /// change.
    fn update_cabinet(&mut self, step: f64) {
        let template = self.template();
        self.engine
            .set_bridge(template, self.params.get(params::BRIDGE_MOBILITY));
        self.body.set_template(template);
        self.body.set_shape(params::body_shape(&self.params));
        self.body.sub_block(step);
        self.update_rattles();
        self.update_mics();
        self.mics.sub_block(&self.mic_targets, SUB_BLOCK);
        let key = (
            creak::threshold(
                self.params.get(params::STRAIN),
                self.params.get(params::AGE),
            ),
            creak::creak_hz(self.body.shape().size_m),
        );
        if self.creak_key != Some(key) {
            self.creak_key = Some(key);
            self.creak.set(key.0, key.1);
        }
    }

    /// The rattle slots follow their knobs (per sub-block): the slots in
    /// play take new knobs (`Rattle::retune`) and recouple to the body
    /// when it retuned or they moved; a slot leaving play is set back on
    /// its rest, so it rejoins silent.
    fn update_rattles(&mut self) {
        let mut live = 0u32;
        for s in 0..params::MAX_RATTLES {
            let was = self.rattles_live & (1 << s) != 0;
            if !params::rattle_on(&self.params, s) {
                if was {
                    self.rattles[s].settle();
                    self.rattle_at[s] = (f64::NAN, f64::NAN);
                }
                continue;
            }
            live |= 1 << s;
            let p = params::rattle_params(&self.params, s);
            if *self.rattles[s].params() != p {
                self.rattles[s].retune(p);
            }
            if self.rattle_generation != self.body.generation() || self.rattle_at[s] != (p.x, p.y) {
                self.rattles[s].coupling = self.body.coupling_at(p.x, p.y);
                self.rattle_at[s] = (p.x, p.y);
            }
            if !was {
                // Joining under a ringing board: never inside it.
                let w = self
                    .body
                    .bank()
                    .displacement(&self.rattles[s].coupling.shape);
                self.rattles[s].place_over(w);
            }
        }
        self.rattles_live = live;
        self.rattle_generation = self.body.generation();
    }

    /// Renders `min(out_l.len(), out_r.len())` samples of every event
    /// queued since the last call, in frame order: mic 1 left and mic 2
    /// right, or one mic on both (plan 9).
    pub fn process(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let len = out_l.len().min(out_r.len());
        if self.asleep {
            if self.events.is_empty() {
                out_l[..len].fill(0.0);
                out_r[..len].fill(0.0);
                self.clock += len as u64;
                self.readouts.voice_cap = self.voice_cap();
                self.readouts.budget_ns = self.budget_ns();
                return;
            }
            self.wake();
        }
        let started = (self.governor && !self.manual_clock).then(std::time::Instant::now);
        let mut block_peak = 0.0f64;
        // Unstable sort never allocates; seq makes the order total.
        self.events.sort_unstable_by_key(|e| (e.frame, e.seq));
        let mut next = 0;
        for i in 0..len {
            while next < self.events.len() && self.events[next].frame as usize <= i {
                self.apply(self.events[next].event);
                next += 1;
            }
            if self.sub_phase == 0 {
                if self.snap_pending {
                    self.snap_pending = false;
                    self.snap_smoothing();
                }
                self.sub_block();
            }
            self.sub_phase = (self.sub_phase + 1) % SUB_BLOCK;
            let [l, r] = self.tick();
            block_peak = block_peak.max(l.abs()).max(r.abs());
            self.clock += 1;
            out_l[i] = l as f32;
            out_r[i] = r as f32;
        }
        // Events past the block's end (a host bug) land at its end.
        while next < self.events.len() {
            self.apply(self.events[next].event);
            next += 1;
        }
        self.events.clear();
        self.engine.end_block();
        self.reap_ended_notes();
        self.body.flush_denormals();
        self.background.flush_denormals();
        self.mics.flush_denormals();
        if self.direct_lp.abs() < 1e-30 {
            self.direct_lp = 0.0;
        }
        // Impacts/s: this block's new strikes as a rate, averaged over ~1 s.
        let impacts: u32 = self.rattles.iter().map(|r| r.impacts()).sum();
        let fresh = impacts.wrapping_sub(self.impacts_seen) as f64;
        self.impacts_seen = impacts;
        if len > 0 {
            let seconds = len as f64 / self.sample_rate;
            let a = 1.0 - (-seconds).exp();
            let rate = &mut self.readouts.rattle_impacts_per_s;
            *rate += a * (fresh / seconds - *rate);
        }
        self.readouts.voices = self.live_voices().count();
        self.readouts.voice_cap = self.voice_cap();
        if let Some(started) = started {
            // The first block after waking runs cold (caches): skip it.
            if !std::mem::take(&mut self.govern_skip) && len > 0 {
                let ns = started.elapsed().as_nanos() as f64 / len as f64;
                self.govern(ns, len);
            }
        }
        // The bar shows the load, fading voices included, as measured;
        // stealing judges live voices only (a fading one frees itself
        // within 5 ms, and counting it there made each note-on steal one
        // more).
        self.readouts.budget_used_ns = (self.budget_used() + self.fading_ns()) * self.load;
        self.readouts.budget_ns = self.budget_ns();
        self.readouts.engine = self.engine.stats();
        self.maybe_sleep(block_peak);
    }

    fn tick(&mut self) -> [f64; 2] {
        let step = self.engine.step();
        let onsets = self.engine.onsets();
        if onsets != 0 {
            self.trigger_mechanics(onsets);
        }
        let mut scrape = 0.0;
        let mut bits = self.scraping;
        while bits != 0 {
            let v = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            scrape += self.scrapes[v].tick();
            if !self.scrapes[v].is_active() {
                self.scraping &= !(1 << v);
            }
        }
        let mut knock = 0.0;
        let mut bits = self.knocking;
        while bits != 0 {
            let v = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            knock += self.knocks[v].tick();
            if !self.knocks[v].is_active() {
                self.knocking &= !(1 << v);
            }
        }
        let hair = self.bow_hair();
        let into_body = SCRAPE_TO_BODY * (scrape + hair) + KNOCK_TO_BODY * knock;
        // The sympathetic strings' nodes drive the soundboard where they
        // sit, beside the main node.
        // Without the hammers' push on the bridge (`engine::strike_relief`).
        let board_force = step.board_force() - step.strike_relief + step.heard_lean;
        let resonance = self.background.tick(board_force - step.static_force);
        let thump = self.thump.tick();
        let bridge_force = board_force + step.sympathetic_force + resonance;
        // Strain: the joint is loaded by the strings' pull on the bridge,
        // bent through the board's static compliance there, and pushes
        // into the board at that point. Fed from the string side, not
        // the board's motion: the board also carries the creak's own
        // force, and reading it back closed a loop whose gain passed 1
        // (a thin Violin top creaked on its own 35 s after release).
        // The strings never hear the one-way body, so nothing loops.
        let creak = if self.creak.is_on() {
            self.creak
                .tick(self.body.bridge_compliance() * (bridge_force - step.static_force))
        } else {
            0.0
        };
        // Phantom partials: a loud note stretches its strings, and the
        // bridge feels the stretch's square: lines at the sums and
        // differences of the partials (Bank & Sujbert), absent from a
        // soft note. Into the board only (the strings never hear it), with
        // its running mean taken off so it holds no DC.
        let ac = bridge_force - step.static_force;
        self.phantom_env += (ac.abs() - self.phantom_env) * self.phantom_env_a;
        self.phantom_gate += (f64::from(u8::from(!self.bowing)) - self.phantom_gate) * 1e-3;
        let phantom_raw = self.phantom_gain * self.phantom_gate * ac * ac * self.phantom_env;
        self.phantom_dc += (phantom_raw - self.phantom_dc) * PHANTOM_DC_A;
        let phantom = phantom_raw - self.phantom_dc;
        let mut out = self.body.tick_masked(
            bridge_force + into_body + thump + creak + phantom,
            &mut self.rattles,
            self.rattles_live,
        );
        let body = out.radiated.map(|r| BODY_TO_OUTPUT * r);
        for c in out.clinks.iter_mut() {
            *c *= BODY_TO_OUTPUT * CLINK_LISTEN;
        }
        let wide = FORCE_TO_OUTPUT * bridge_force;
        self.direct_lp = self.direct_lp_a * self.direct_lp + (1.0 - self.direct_lp_a) * wide;
        let shelved = self.direct_lp + db_to_gain(DIRECT_SHELF_DB) * (wide - self.direct_lp);
        let direct = self.direct_gain * shelved;
        let mechanics =
            self.direct_gain * FORCE_TO_OUTPUT * MECHANICS_TO_MIC * (scrape + knock + hair);
        // On Upright the holes decide how much of the direct and
        // mechanics sound leaks out of the case (plan 7), to a mic
        // outside it.
        let heard = self.mics.tick(
            body,
            &out.clinks,
            self.rattles_live,
            direct,
            mechanics,
            self.body.direct_leak(),
        );
        // Output follows its knob per sample (a gain, not a coefficient),
        // toward the target the sub-block set.
        self.gain += (self.gain_target - self.gain) / (SMOOTHING_S * self.sample_rate);
        let g = OUTPUT_CALIBRATION * self.gain;
        heard.map(|y| soft_ceiling(g * y))
    }

    /// The bows' hair noise this sample (plan 4.5): each bow on its
    /// string makes band noise whose level follows how fast the string
    /// slides under it, |v_bow - v_string| relative to the bow's speed
    /// (loud in slip, near silent in stick), times its normal force.
    fn bow_hair(&mut self) -> f64 {
        let amount = self.params.get(params::MECHANICS);
        if amount <= 0.0 || !self.bowing {
            return 0.0;
        }
        let speed = self.params.get(params::BOW_SPEED);
        let mut hair = 0.0;
        for v in 0..MAX_VOICES {
            let extras = self.voices[v].extras;
            if extras.kind != ExciterKind::Bow
                || !self.engine.voice_active(v)
                || self.engine.exciter_force(v) == 0.0
            {
                continue;
            }
            let slide = self.engine.bow_relative_velocity(v).unwrap_or(0.0).abs()
                / (speed * extras.bow_speed_factor).max(1e-3);
            let gain = bow_hair_gain(extras.bow_model);
            let level = amount
                * gain
                * BOW_HAIR_RATIO
                * extras.mechanics_force
                * extras.heard
                * slide.min(2.0);
            hair += self.bow_noise[v].tick(level);
        }
        hair
    }

    /// Test hook: the tension-modulation glide's strength, 1 as shipped.
    #[doc(hidden)]
    pub fn set_glide_scale(&mut self, scale: f64) {
        self.glide_scale = scale;
    }

    /// Test hook: voice `v`'s ringing power now.
    #[doc(hidden)]
    pub fn ring_power_of_voice(&self, v: usize) -> f64 {
        self.engine.voice_ring_power(v)
    }

    /// Test hook: the phantom partials' gain now.
    #[doc(hidden)]
    pub fn phantom_gain_now(&self) -> f64 {
        self.phantom_gain
    }

    /// Test hook: the phantom partials' gain.
    #[doc(hidden)]
    pub fn set_phantom_gain(&mut self, gain: f64) {
        self.phantom_gain = gain;
    }

    /// The pitch ratio the sounding note on `key` plays at, the tension
    /// glide aside (tests).
    #[doc(hidden)]
    pub fn held_pitch_ratio(&self, key: u8) -> Option<f64> {
        (0..MAX_VOICES)
            .find(|&v| self.voices[v].key == Some(key) && self.engine.voice_active(v))
            .map(|v| 2f64.powf(self.voices[v].base_semitones / 12.0))
    }

    /// The Mechanics layer's gain for `kind` on this tier
    /// (`MECHANICS_TRIM_DB`; a bow's hair follows its model instead,
    /// `bow_hair_gain`).
    fn mechanics_gain(&self, kind: ExciterKind) -> f64 {
        db_to_gain(MECHANICS_TRIM_DB[usize::from(self.high_tier())][kind as usize])
    }

    /// Fires each voice's Mechanics layer at the moment its exciter
    /// touched the string: a scrape for a pick or finger, a knock for
    /// each hammer contact (a dulcimer's bounces knock too).
    fn trigger_mechanics(&mut self, onsets: u32) {
        let amount = self.params.get(params::MECHANICS);
        if amount <= 0.0 {
            return;
        }
        for v in 0..MAX_VOICES {
            if onsets & (1 << v) == 0 {
                continue;
            }
            let extras = self.voices[v].extras;
            let peak = amount * self.mechanics_gain(extras.kind) * extras.mechanics_force;
            self.mechanics_counter += 1;
            let seed = (v as u64) << 40 | self.mechanics_counter;
            match extras.kind {
                ExciterKind::Pick => {
                    let length = mechanics::scrape_length(self.params.get(params::PICK_STIFFNESS));
                    self.scrapes[v].trigger(peak, length, seed);
                    self.scraping |= 1 << v;
                }
                ExciterKind::Finger => {
                    self.scrapes[v].trigger(peak, FINGER_SCRAPE_S, seed);
                    self.scraping |= 1 << v;
                }
                ExciterKind::Hammer => {
                    self.knocks[v].trigger(peak, seed);
                    self.knocking |= 1 << v;
                }
                ExciterKind::Bow => self.bow_noise[v].restart(seed),
            }
        }
    }

    /// Slaps against the fret so far, over every sounding voice (tests).
    #[doc(hidden)]
    pub fn buzz_contacts(&self) -> u32 {
        (0..MAX_VOICES)
            .filter(|&v| self.engine.voice_active(v))
            .map(|v| self.engine.buzz_contacts(v))
            .sum()
    }

    /// Test hook: a finite, unaccounted force on a sounding voice (trips
    /// its energy guard).
    #[doc(hidden)]
    pub fn kick_a_voice(&mut self, force: f64) {
        let first = self.live_voices().next();
        if let Some(v) = first {
            self.engine.kick_voice(v, force);
        }
    }

    /// Test hook: poisons a sounding voice with a NaN (exercises the
    /// guards through the instrument path).
    #[doc(hidden)]
    pub fn corrupt_a_voice(&mut self) {
        let first = self.live_voices().next();
        if let Some(v) = first {
            self.engine.corrupt_voice(v);
        }
    }
}

impl Default for Instrument {
    fn default() -> Self {
        Self::new()
    }
}

/// The residual body table the parameter values `p` ask for: what a
/// plugin's main thread designs from its own copy of the values.
pub fn residual_key_for(p: &ParamValues) -> ResidualKey {
    ResidualKey::new(params::template(p), &params::body_shape(p))
}

pub fn db_to_gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// The output stage's knee and ceiling (plan 27.10, Bram's "decide with
/// the cabinet levels"; phase 4 unit 2). Measured before it: the loudest
/// single v127 notes reach +6.6 dBFS (Eco Violin hammer mid-string),
/// +4.1 (High Violin pick), +1.1 (Eco Upright finger), and a 6-note v127
/// chord +7.6 dBFS, while the Init A3 at v100 sits at -12. A velocity
/// shave would cost every loud note up to 7.6 dB (the pick's v127 A3
/// from -8.5 to about -16 dBFS) and still let chords through; this stage
/// leaves everything under -6 dBFS bit for bit and bounds the rest.
pub const OUTPUT_KNEE_DB: f64 = -6.0;
pub const OUTPUT_CEILING_DB: f64 = -1.0;

/// Identity below the knee, then a tanh from the knee toward the ceiling
/// with slope 1 at the knee (continuous value and slope, so no kink):
/// |y| < ceiling for any input. Memoryless, so it adds harmonics only
/// while a peak is over the knee (the master bus's oversampled clipper
/// sits behind it anyway); anything quieter is untouched.
pub fn soft_ceiling(x: f64) -> f64 {
    // db_to_gain of the knee and the ceiling, as literals: this runs per
    // sample (`output_stage_levels` checks them).
    const KNEE: f64 = 0.501_187_233_627_272_2;
    const CEILING: f64 = 0.891_250_938_133_745_6;
    let a = x.abs();
    if a <= KNEE {
        return x;
    }
    let room = CEILING - KNEE;
    (KNEE + room * ((a - KNEE) / room).tanh()).copysign(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_stage_levels() {
        let knee = db_to_gain(OUTPUT_KNEE_DB);
        let ceiling = db_to_gain(OUTPUT_CEILING_DB);
        assert!((soft_ceiling(knee) - knee).abs() < 1e-15);
        assert_eq!(soft_ceiling(0.3), 0.3);
        assert_eq!(soft_ceiling(-0.5), -0.5);
        // Slope 1 at the knee, monotonic, bounded by the ceiling.
        let d = (soft_ceiling(knee + 1e-7) - soft_ceiling(knee)) / 1e-7;
        assert!((d - 1.0).abs() < 1e-5, "{d}");
        let mut last = 0.0;
        for i in 1..300 {
            let y = soft_ceiling(i as f64 * 0.01);
            assert!(y > last && y < ceiling);
            last = y;
        }
        assert_eq!(soft_ceiling(-4.0), -soft_ceiling(4.0));
        assert!(soft_ceiling(1e6) <= ceiling);
    }

    /// The split bow is priced per key: C3 bows elasto-plastic on both
    /// tiers, C5 with the table (and on High without its second
    /// polarisation), so C3 costs at least the two bows' difference more.
    #[test]
    fn the_split_bow_is_priced_per_key() {
        let mut inst = Instrument::new();
        inst.set_param_now(params::EXCITER, 3.0);
        inst.activate(48_000.0, 256);
        for q in [0.0, 1.0] {
            inst.set_param_now(params::QUALITY, q);
            assert_eq!(
                inst.bow_model(units::midi_to_hz(48.0)),
                BowModel::ElastoPlastic
            );
            assert_eq!(inst.bow_model(units::midi_to_hz(72.0)), BowModel::Table);
            let (c3, c5) = (inst.price_at(48), inst.price_at(72));
            assert!(
                c3 - c5 >= cost::BOW_NS - cost::TABLE_BOW_NS,
                "tier {q}: {c3} vs {c5}"
            );
        }
    }
}
