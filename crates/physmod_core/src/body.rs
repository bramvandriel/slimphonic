//! The cabinet's modal body (plan 7): the four shape templates, the
//! continuous parameters that move their modes, and [`Body`], the one-way
//! modal bank the instrument drives with the main node's force.
//!
//! Units and model. Each template is a list of modes (f_i, Q_i, p_i, q_i,
//! kind) authored at the default Size (1.0 m) and Thickness (3 mm). A
//! plate mode's shape is phi_i(x, y) = sin(pi p_i x) sin(pi q_i y) on the
//! unit square; its modal mass is the usual quarter plate mass m = rho A
//! t / 4 with A = 0.45 Size^2 (m^2) and rho that of spruce (kg/m^3). A
//! force F (N) at the bridge point enters mode i as F phi_i(bridge) / m
//! (the bank's `drive`, 1/kg), so the bank's state is modal velocity in
//! m/s and the displacement read at (x, y), sum phi_i(x, y) q_i, is in
//! metres. The radiated signal is a weighted sum of modal velocities:
//! odd-odd modes breathe (a net volume change) and radiate far better
//! than the others. That weight is a voicing rule, not a radiation
//! integral, and it ignores the plate's area on purpose so Size moves the
//! modes without moving the level (a bigger radiator would be ~+12 dB per
//! doubling otherwise).
//!
//! Passivity. The body is one-way: it listens to the main node's force
//! but loads nothing back into the string network, so it can never add
//! energy to the strings; each mode is a damped resonator (radius < 1).
//! Rattles and creak (unit 3) react into the body only.
//!
//! Parameter moves never click: Size, Thickness, Material and Holes are
//! smoothed per sub-block and retune each mode in place (a phasor keeps
//! its state under a new rotation), and a template switch crossfades from
//! the old bank, still driven and ringing, to the new one over 50 ms.

use std::f64::consts::PI;

use crate::bridge::Template;
use crate::canvas;
use crate::mics::SPEED_OF_SOUND;
use crate::modal_bank::{ModalBank, ModeSpec, LISTENERS, MAX_MODES};
use crate::params::MAX_RATTLES;
use crate::rattle::{Rattle, RattleCoupling};
use crate::residual::{self, ResidualFir, ResidualKey, ResidualTable};

/// The Size (plate length, m) and Thickness (m) every template's modes
/// are authored at: the knobs' defaults.
pub const DEFAULT_SIZE_M: f64 = 1.0;
pub const DEFAULT_THICKNESS_M: f64 = 0.003;
/// Spruce, kg/m^3: the modal mass. Material is voicing and leaves it (a
/// denser top would also be a quieter one, and the pad is not a level
/// control).
const WOOD_DENSITY: f64 = 450.0;
/// Plate area per Size^2 (plan 7: A = 0.45 Size^2).
const AREA_PER_SIZE2: f64 = 0.45;
/// Hole end correction: L_eff = t + 1.7 r (a flanged hole, both ends).
const END_CORRECTION: f64 = 1.7;
/// How strongly the top drives the air mode, as a mode shape value: the
/// top's net volume motion under the bridge, of which the air cavity sees
/// about this share (the phase-1 body's value, kept so Init sounds as it
/// did).
const AIR_DRIVE: f64 = 0.6;
/// A bridge-hill mode (Violin) radiates three times a mid-order plate
/// mode's 0.25, at Q 10 (`VIOLIN_HILL_Q`, was 15): a real violin's 2-3 kHz
/// hill radiates within ~10 dB of its A0 and B1 peaks (Bissinger, JASA
/// 2008; Jansson's bridge hill, about an octave wide), and at 0.25 / Q 15
/// the Three-String Violin's sustained 1.4-5.7 kHz sat 9.5-17 dB under
/// its 177 Hz-1.4 kHz from G4 to E5 (now 7.4-14), "darker than real".
const BRIDGE_LISTEN: f64 = 0.75;
const VIOLIN_HILL_Q: f64 = 10.0;
/// The hole-count pill's values (plan 13).
pub const HOLE_COUNTS: [usize; 4] = [1, 2, 3, 6];
/// Upright (no air mode): the holes set how much of the mechanics and
/// direct sends leaks out, -12 dB at one 10 mm hole to 0 dB at six
/// 120 mm (plan 7), log-linear in total hole area between.
const LEAK_MIN_DB: f64 = -12.0;
/// The Upright's directs re `mics::DIRECT_GAIN_DB`: plan 9's -18 dB
/// outside value. With its dense residual at `UPRIGHT_DENSE_LISTEN` the
/// body carries the top (-30.1 dB at -10 dB of directs, -29.4 at -18,
/// -29.0 at -24), so the directs no longer stand in for it.
/// `tests/residual.rs` `diag_direct_share` (Init A3 v100, Eco pick) at
/// -18: worst tok (A3..A5) +2.4 dB, under the 5 dB limit (-20 +3.7, -22
/// +4.9, -24 +5.8); Eco pick / finger / hammer centroids 270 / 101 / 175
/// Hz, still >= 1.4x apart (`the_upright_directs_keep_the_note`). Lower
/// buys no top and only takes the string's own harmonics out of the
/// onset (the pick's centroid 320 Hz at -10, 261 at -22).
pub const UPRIGHT_DIRECT_DB: f64 = -8.0;
const LEAK_AREA_RANGE_M2: (f64, f64) = (PI * 0.005 * 0.005, 6.0 * PI * 0.06 * 0.06);
/// Body trims (dB) that put the Init A3 at v100 at the Init level on each
/// template (Rounded is the reference, 0 dB). Measured by
/// `tests/cabinet.rs` (`every_shape_plays_the_init_note_at_the_init_level`)
/// with no trim: Upright -11.0 dBFS, Rounded -12.2, Violin -18.2 (the
/// violin radiates weakly below its A0 at ~266 Hz, under A3's 220 Hz).
/// They hold for the Init mic pair (plan 29) too: its per-mode nearness
/// weights move each template within 0.5 dB of the others (Upright -21.4,
/// Rounded -20.9, Violin -27.1 dBFS on Eco).
const UPRIGHT_TRIM_DB: f64 = -1.0;
/// The Grand untrimmed played -18.8 dBFS (both tiers; loudness -35.6
/// LUFS, Rounded's -35.8): its 49-89 Hz modes sit under A3 and ring
/// with it, at a higher Q than the Upright's. -2.2 dB put it at the
/// Init level; 0.4 dB more keeps its loudest single v127 note (an Eco
/// bow at its home point on D#6, which the lid's open side brightens)
/// under the output stage's knee (`tests/loudness.rs`).
const GRAND_TRIM_DB: f64 = -2.6;
const VIOLIN_TRIM_DB: f64 = 6.0;
/// The Violin's level against the other templates, on top of its Init
/// trim (Bram 2026-10-05: a quieter Violin only). Its B1- corpus mode at
/// 462 Hz (Q 30) makes a wolf on A#4: a v127 hammer at 17.5 cm there
/// peaked 5.4 dB over the other templates' loudest single note, and this
/// keeps it under the output stage's knee (`tests/loudness.rs`,
/// `single_v127_notes_stay_under_the_knee`). A plain gain on the body,
/// which carries all of the Violin's output but the top octave's direct
/// sound, so not a peak-only trim: the Init A3 at v100 sits 6 dB under
/// the Init level (2.6 LU under Rounded's), a v100 pick or bow over
/// G2..E5 within about 1 LU of the other templates' (2-4 LU over before).
pub const VIOLIN_LEVEL_DB: f64 = -6.0;
/// A template switch crossfades over this long (s).
const TEMPLATE_FADE_S: f64 = 0.05;
/// *Age*'s body half (plan 19.13): at Age 1 every body mode's Q x 0.7
/// (old glue joints and dried, checked wood lose more per cycle) and the
/// plate modes x 0.97 (about half a semitone down: a softer, loosened
/// top), both linear in Age and the same on every render. The air mode
/// keeps its frequency (the cavity and holes don't age); the bridge
/// hill too (the bridge is its own piece).
pub const AGE_Q_LOSS: f64 = 0.3;
pub const AGE_PLATE_DROP: f64 = 0.03;
/// Material's HF shelf corner (plan 7), Hz; kept under 0.4 f_s.
const SHELF_HZ: f64 = 5_000.0;
/// The direct-send leak follows its target over this time constant (s).
const LEAK_SMOOTHING_S: f64 = 0.02;

/// What kind of mode a template entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeKind {
    /// A plate mode: moves with Size, Thickness and Material, shaped by
    /// (p, q).
    Plate,
    /// The Helmholtz air mode: set by the holes and the cavity volume.
    Air,
    /// The Violin's bridge hill: the bridge rocking on its feet, a
    /// resonance of the bridge itself, so the plate's knobs leave it.
    Bridge,
}

/// One authored mode at the default Size and Thickness.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TemplateMode {
    pub freq_hz: f64,
    pub q: f64,
    pub px: u32,
    pub py: u32,
    pub kind: ModeKind,
    /// A plate mode's radiation weight, if authored (`listen`).
    pub radiation: Option<f64>,
}

impl TemplateMode {
    const EMPTY: Self = Self {
        freq_hz: 0.0,
        q: 1.0,
        px: 1,
        py: 1,
        kind: ModeKind::Plate,
        radiation: None,
    };

    /// A plate mode's shape at (x, y) on the unit plate (see
    /// [`TemplateSpec::shape`] for the air and bridge modes).
    pub fn shape(&self, x: f64, y: f64) -> f64 {
        (PI * self.px as f64 * x).sin() * (PI * self.py as f64 * y).sin()
    }

    /// Radiation weight: odd-odd modes breathe, 1 / (p q); the rest 0.3
    /// of that.
    fn listen(&self) -> f64 {
        if let Some(w) = self.radiation {
            return w;
        }
        let (p, q) = (self.px, self.py);
        let breathes = p % 2 == 1 && q % 2 == 1;
        let weight = if breathes { 1.0 } else { 0.3 };
        weight / (p * q) as f64
    }
}

/// The air mode's calibration (plan 7): the template's A0 at the default
/// Size with its own nominal holes fixes the cavity volume V; V then
/// scales with Size^3.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AirCalibration {
    pub a0_hz: f64,
    pub holes: usize,
    pub diameter_m: f64,
    /// The air mode's radiation weight at the nominal holes.
    pub radiation: f64,
}

/// A shape template: its modes, where the bridge drives the plate, its
/// air calibration (none on Upright) and a level trim.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TemplateSpec {
    pub modes: [TemplateMode; MAX_MODES],
    pub count: usize,
    /// Bridge (drive) point on the unit plate.
    pub bridge: (f64, f64),
    pub air: Option<AirCalibration>,
    /// Output trim (dB) that puts the Init A3 at v100 at the same level
    /// on every template (`tests/cabinet.rs`), less the Violin's
    /// `VIOLIN_LEVEL_DB`.
    pub trim_db: f64,
}

impl TemplateSpec {
    pub fn modes(&self) -> &[TemplateMode] {
        &self.modes[..self.count]
    }

    /// Mode `i`'s shape at (x, y): what a force there drives and what the
    /// board's displacement there reads. A plate mode's is its
    /// sin sin shape. The air mode is the top/air pair's lower mode, in
    /// which the top breathes in its (1,1) shape (why the holes' air
    /// mode is driven through the top at all): its shape is the (1,1)
    /// shape scaled so that at the bridge it equals the air mode's drive
    /// value, `AIR_DRIVE` — reciprocity, the same number driving and
    /// reading. The bridge hill is the bridge rocking on its feet and
    /// moves no plate point (0).
    pub fn shape(&self, i: usize, x: f64, y: f64) -> f64 {
        let m = &self.modes[i];
        match m.kind {
            ModeKind::Plate => m.shape(x, y),
            ModeKind::Air => {
                let top = |x: f64, y: f64| (PI * x).sin() * (PI * y).sin();
                AIR_DRIVE * top(x, y) / top(self.bridge.0, self.bridge.1)
            }
            ModeKind::Bridge => 0.0,
        }
    }
}

/// Plate-law frequencies f ~ p^2 / a^2 + q^2 / b^2, sorted, with (p, q).
fn plate_law(a: f64, b: f64, max_p: u32, max_q: u32) -> Vec<(f64, u32, u32)> {
    let mut modes: Vec<(f64, u32, u32)> = (1..=max_p)
        .flat_map(|p| (1..=max_q).map(move |q| (p, q)))
        .map(|(p, q)| {
            let (pf, qf) = (p as f64, q as f64);
            (pf * pf / (a * a) + qf * qf / (b * b), p, q)
        })
        .collect();
    modes.sort_by(|x, y| x.0.total_cmp(&y.0));
    modes
}

/// Builds a spec from authored modes (they fill the first slots).
fn spec_from(
    authored: &[TemplateMode],
    bridge: (f64, f64),
    air: Option<AirCalibration>,
    trim_db: f64,
) -> TemplateSpec {
    let mut modes = [TemplateMode::EMPTY; MAX_MODES];
    for (slot, m) in modes.iter_mut().zip(authored) {
        *slot = *m;
    }
    TemplateSpec {
        modes,
        count: authored.len().min(MAX_MODES),
        bridge,
        air,
        trim_db,
    }
}

fn plate(freq_hz: f64, q: f64, px: u32, py: u32) -> TemplateMode {
    TemplateMode {
        freq_hz,
        q,
        px,
        py,
        kind: ModeKind::Plate,
        radiation: None,
    }
}

/// *Rounded* (grand / guitar), the phase-1 body kept as it was: the
/// research file's guitar signature modes as authored — air 110 Hz, the
/// top (1,1) at 190 Hz, the cross dipole (2,1) at 300 Hz, the long dipole
/// (1,2) at 400 Hz (a braced top is not a plain rectangular plate, whose
/// law would put those two at 400 and 550 Hz) — and above them a dense
/// set on the plate law of a 0.5 x 0.38 top, scaled so its (2,2) lands at
/// 600 Hz, from 450 Hz up. The bridge sits just off the centre line (x
/// 0.45, y 0.3) so the dipoles are excited, weakly.
///
/// The air and (1,1) modes ring at Q 12 and 15, not the 20-25 of the
/// dense set: every onset's net impulse rings them, the same two pitches
/// under every note, and at the higher Q that wooden "tok" rang ~50 ms
/// and out-shouted an A4's own fundamental by 4-12 dB in its first
/// 150 ms, so every exciter sounded like a hammer on a box (Bram #3,
/// `tests/exciter_character.rs`).
fn rounded() -> TemplateSpec {
    const AIR_Q: f64 = 12.0;
    const TOP_Q: f64 = 15.0;
    const SIGNATURE: [(f64, u32, u32); 3] = [(190.0, 1, 1), (300.0, 2, 1), (400.0, 1, 2)];
    let law = plate_law(0.5, 0.38, 8, 8);
    let scale = 600.0 / (4.0 / 0.25 + 4.0 / (0.38 * 0.38));
    let dense = law
        .into_iter()
        .filter(|&(_, p, q)| p + q > 3)
        .map(|(f, p, q)| (scale * f, p, q))
        .filter(|&(f, _, _)| f > 450.0);
    let mut modes = vec![TemplateMode {
        freq_hz: 110.0,
        q: AIR_Q,
        px: 1,
        py: 1,
        kind: ModeKind::Air,
        radiation: None,
    }];
    for (i, (f, p, q)) in SIGNATURE
        .into_iter()
        .chain(dense)
        .take(MAX_MODES - 1)
        .enumerate()
    {
        // Q falls from ~25 at the bottom to ~15 in the dense set.
        let q_factor = if i == 0 {
            TOP_Q
        } else {
            25.0 - 10.0 * (i as f64 / (MAX_MODES - 2) as f64)
        };
        modes.push(plate(f, q_factor, p, q));
    }
    spec_from(
        &modes,
        canvas::bridge_point(Template::Rounded),
        Some(AirCalibration {
            a0_hz: 110.0,
            holes: 1,
            diameter_m: 0.1,
            radiation: 1.0,
        }),
        0.0,
    )
}

/// *Upright* (a square ribbed soundboard): a dense plate set from 60 Hz,
/// Q 15 falling to 8, no air mode (plan 7). A ribbed board is strongly
/// orthotropic (spruce along the grain ~10-20x stiffer than across, ribs
/// across the grain), which a rectangular plate law reproduces with an
/// effective aspect ratio: 0.25 is the aspect whose mode count gives the
/// plan's ~22 Hz average spacing below 1 kHz, (1,1) scaled to 60 Hz. The
/// bridge drives the board left of centre (x 0.35), where the long bass
/// bridge sits, so the low modes are weighted toward the bass side.
fn upright() -> TemplateSpec {
    const ASPECT: f64 = 0.25;
    let law = plate_law(1.0, ASPECT, 24, 6);
    let scale = 60.0 / law[0].0;
    let n = MAX_MODES as f64 - 1.0;
    let modes: Vec<TemplateMode> = law
        .into_iter()
        .take(MAX_MODES)
        .enumerate()
        .map(|(i, (f, p, q))| plate(scale * f, 15.0 - 7.0 * i as f64 / n, p, q))
        .collect();
    spec_from(
        &modes,
        canvas::bridge_point(Template::Upright),
        None,
        UPRIGHT_TRIM_DB,
    )
}

/// *Grand* (a concert grand's ribbed, crowned board, ~2.2 x 1.5 m, ~9 mm
/// spruce): no air mode (the case is open below, so the space under the
/// board is no Helmholtz cavity; a weak, low-Q one isn't worth a slot of
/// the 32), the measured lowest modes, then a plate law at the board's
/// modal density.
///
/// Research (2026-10-05). A concert grand's board, strung and cased, is
/// reported ringing first at about 49, 67 and 89 Hz (a secondary
/// summary of a grand-soundboard modal analysis; the primary source was
/// not reachable, so these are a voicing anchor inside the usual 45-110
/// Hz for a grand's first few modes, not a citation). Ege, Boutillon &
/// David (JSV 2013, arXiv 1212.2323): a piano board's modes below ~1 kHz
/// are ~22 Hz apart (22.3 Hz on Suzuki's 1986 baby grand), with modal
/// loss factors of 1-3 % (Q ~ 30-100) for the board alone; strung,
/// coupled to the strings and loaded by radiation the installed board
/// rings shorter. Q 20 at the bottom falling to 10 at the explicit set's
/// top keeps a struck note's board ring under a second at 49 Hz (2.2 Q /
/// f), as the Upright's 15 does at 60 Hz.
///
/// The law. A ribbed board's low modes are its long half-waves (the
/// ribs stiffen it across): with a rectangle 0.373 wide per 1 long (q
/// along the length), the law's (1,1), (1,2) put 49 and 67 Hz exactly,
/// its (1,3) at 97 Hz (measured 89, kept as authored) and its density
/// below 1 kHz at ~24 Hz per mode, the measured spacing. The bridge sits
/// on the long bridge's tenor stretch (`canvas::bridge_point`).
fn grand() -> TemplateSpec {
    const SIGNATURE: [(f64, u32, u32); 3] = [(49.0, 1, 1), (67.0, 1, 2), (89.0, 1, 3)];
    let law = dense_law(Template::Grand, 20_000.0);
    let n = MAX_MODES as f64 - 1.0;
    let modes: Vec<TemplateMode> = SIGNATURE
        .into_iter()
        .chain(law)
        .take(MAX_MODES)
        .enumerate()
        .map(|(i, (f, p, q))| plate(f, GRAND_Q.0 - (GRAND_Q.0 - GRAND_Q.1) * i as f64 / n, p, q))
        .collect();
    spec_from(
        &modes,
        canvas::bridge_point(Template::Grand),
        None,
        GRAND_TRIM_DB,
    )
}
/// *Harp* (a concert harp's soundboard, ~1.6 m long, 0.1-0.4 m wide,
/// 2-3 mm spruce, strung along its centre line): no air mode (a few back
/// holes, open to the room), and a dense set from a plate law of the
/// board's mean aspect, 0.16 wide per length: its first mode at about
/// 98 Hz and the (1, q) half-waves across the narrow width 7 to 30 Hz
/// apart up to 340 Hz, then the lengthwise ones: denser than the Grand's
/// 22 Hz. Voicing from the geometry, not a measured modal analysis.
fn harp() -> TemplateSpec {
    let n = MAX_MODES as f64 - 1.0;
    let modes: Vec<TemplateMode> = dense_law(Template::Harp, 20_000.0)
        .into_iter()
        .take(MAX_MODES)
        .enumerate()
        .map(|(i, (f, p, q))| plate(f, HARP_Q.0 - (HARP_Q.0 - HARP_Q.1) * i as f64 / n, p, q))
        .collect();
    spec_from(
        &modes,
        canvas::bridge_point(Template::Harp),
        None,
        HARP_TRIM_DB,
    )
}
/// The Harp's mean aspect, its first mode (Hz), and its Q, bottom to top
/// (a light board rings a little longer than the Grand's), the residual's.
const HARP_ASPECT: f64 = 0.16;
const HARP_FIRST_HZ: f64 = 98.0;
const HARP_Q: (f64, f64) = (25.0, 10.0);
const HARP_RESIDUAL_Q: f64 = 6.0;
/// The Harp untrimmed against the Init level (calibrated by
/// `tests/cabinet.rs`).
const HARP_TRIM_DB: f64 = 0.0;

/// The Grand's rectangle (width per length) and its Q, bottom to top.
const GRAND_ASPECT: f64 = 0.373;
const GRAND_Q: (f64, f64) = (20.0, 10.0);
/// The Grand's residual rings at Q 6, not its explicit set's top 10: its
/// explicit modes end at 771 Hz, so the residual carries everything from
/// 1 kHz up (-5.9 dBA of the Init pick's output), and at Q 10 the
/// residual's 14 ms decay cap shortened its 1-1.6 kHz modes audibly
/// (`tests/residual.rs`, `the_residual_cut_is_inaudible`: -32.7 dBA re
/// the output). At Q 6 the cap binds under ~1 kHz only, and the top sits
/// ~4 dB under Q 10's, about the Upright's (above 2 kHz on the Init A3).
const GRAND_RESIDUAL_Q: f64 = 6.0;

/// *Violin*: the signature modes as the research file lists them — A0
/// ~275 Hz (air), CBR ~407 (a centre-bout rotation, a (2,1)-like shape
/// and a poor radiator), B1- ~462 and B1+ ~551 (the two corpus bending
/// modes, top- and back-dominated (1,1) shapes, both strong radiators),
/// C4 ~700 (odd-odd, (1,3)); a dense set on the plate law of a 0.36 x
/// 0.2 top from 800 Hz; and the three-mode bridge hill around 2.3 kHz
/// (the bridge's own rocking, overlapping at `VIOLIN_HILL_Q` into one broad lift).
/// Q 15-30 (plan 7). Bridge at the body's middle, on the bass-bar side
/// (x 0.45, y 0.4). Default holes: two f-holes, 55 mm equivalent each.
/// The B1 pair and A0 are voiced down (`VIOLIN_B1_Q`,
/// `VIOLIN_B1_RADIATION`, `VIOLIN_A0_RADIATION`).
fn violin() -> TemplateSpec {
    let air = TemplateMode {
        freq_hz: 275.0,
        q: 15.0,
        px: 1,
        py: 1,
        kind: ModeKind::Air,
        radiation: None,
    };
    let mut signature = [
        plate(407.0, 25.0, 2, 1),
        plate(462.0, VIOLIN_B1_Q, 1, 1),
        plate(551.0, VIOLIN_B1_Q, 1, 1),
        plate(700.0, 25.0, 1, 3),
    ];
    signature[1].radiation = Some(VIOLIN_B1_RADIATION);
    signature[2].radiation = Some(VIOLIN_B1_RADIATION);
    let hill = [2_100.0, 2_350.0, 2_600.0].map(|f| TemplateMode {
        freq_hz: f,
        q: VIOLIN_HILL_Q,
        px: 1,
        py: 1,
        kind: ModeKind::Bridge,
        radiation: None,
    });
    let dense_count = MAX_MODES - 1 - signature.len() - hill.len();
    let law = plate_law(0.36, 0.2, 10, 10);
    // The law's (2,2) at 1.1 kHz puts the set's first modes just above C4.
    let scale = 1_100.0 / (4.0 / (0.36 * 0.36) + 4.0 / 0.04);
    let dense: Vec<(f64, u32, u32)> = law
        .into_iter()
        .map(|(f, p, q)| (scale * f, p, q))
        .filter(|&(f, _, _)| f > 800.0)
        .take(dense_count)
        .collect();
    let mut modes = vec![air];
    modes.extend(signature);
    let span = (dense.len().max(2) - 1) as f64;
    modes.extend(
        dense
            .iter()
            .enumerate()
            .map(|(i, &(f, p, q))| plate(f, 30.0 - 15.0 * i as f64 / span, p, q)),
    );
    modes.extend(hill);
    spec_from(
        &modes,
        canvas::bridge_point(Template::Violin),
        Some(AirCalibration {
            a0_hz: 275.0,
            holes: 2,
            diameter_m: 0.055,
            radiation: VIOLIN_A0_RADIATION,
        }),
        VIOLIN_TRIM_DB + VIOLIN_LEVEL_DB,
    )
}

/// The Violin's corpus bending pair B1-/B1+: Q 18 (plan 7 authored 30)
/// and a radiation weight of 0.4 against the (1,1) rule's 1; and its A0,
/// 0.5 of the holes' weight. As authored the pair rang 25-40 dB over every
/// mode above 800 Hz and A0 6 dB over the pair's neighbours, and a bowed
/// note whose fundamental or octave met one of them stood out: the
/// Three-String Violin's (Size 0.9) C5 and D#5 +14-15 LU over the mean,
/// D#4 +11, the top two octaves 5 under; the Resonant Cello's (Size 1.8)
/// G#3 and B3 +14 (register sd 5.4 / 5.0 LU, range 22 / 20 dB). A real
/// violin's radiativity (Bissinger, JASA 2008: the B1 peaks, A0 and the
/// 2-3 kHz bridge hill within ~10 dB of each other over 0.2-4 kHz) and its
/// note-to-note spread (a few dB, the A0 and B1 notes the strong ones)
/// ask for less; installed, coupled to its strings and loaded by
/// radiation, a body's modes ring at lower Q than the free plates' 30-50.
/// Size, Thickness, Material, Holes and the bow didn't move these: they
/// moved which notes met the modes, not how far the modes stood out.
const VIOLIN_B1_Q: f64 = 18.0;
const VIOLIN_B1_RADIATION: f64 = 0.4;
const VIOLIN_A0_RADIATION: f64 = 0.5;

/// A template's plate law as its constructor above authors it (the
/// rectangle a x b, the Hz scale, which law modes its dense set keeps),
/// how many of those dense modes are explicit, and the Q its explicit set
/// ends on: what the residual body FIR (`residual.rs`, plan 19.17)
/// continues from.
struct DenseLaw {
    a: f64,
    b: f64,
    scale: f64,
    explicit: usize,
    q_top: f64,
    keep: fn(f64, u32, u32) -> bool,
    /// The residual modes' radiation weight: `None` keeps the explicit
    /// modes' 1 / (p q) rule, `Some(w)` radiates every one at w.
    listen: Option<f64>,
}

/// The Upright's (and the Grand's: the same kind of ribbed board, its
/// explicit set as short) dense modes radiate at this constant weight, not by the
/// explicit modes' 1 / (p q) rule (Bram 2026-10-05: more top from the
/// Upright body). That rule is the picture below a plate's coincidence
/// frequency, where a high-order mode's cells cancel each other's
/// radiation and only its edges radiate, so efficiency falls with order.
/// Above coincidence (bending waves faster than sound; ~4 kHz for 3 mm
/// spruce, f_c ~ 1 / t) every mode radiates with an efficiency near 1
/// whatever its order, and just below it edge and corner radiation
/// already keeps high orders far above 1 / (p q). 0.5, half the
/// breathing (1, 1) mode's weight, is the band's average as a flat
/// weight: a ramp to 1 at f_c (Thickness-tracked) measured nearly the
/// same mix (top -28.9 dB at -18 dB directs, pick centroid 268 Hz) but
/// held the residual's centroid where Size x2 put it (x1.03: f_c ignores
/// Size), so the Size knob stopped moving the body's top; flat it moves
/// x1.89 (residual.rs test 36). Voicing, not a derived number. Measured on the Init A3
/// pick, Eco (`tests/residual.rs`): the residual adds +25.5 dB above 4
/// kHz to the bare body (+3.9 by the rule), and the mix's 2-16 kHz re
/// 125-500 Hz ("top") goes from -35.5 to -30.1 dB with the same directs,
/// -29.4 at `UPRIGHT_DIRECT_DB`; 0.3 gave -33.8 there, 1.0 gave -23.2
/// with the pick's centroid at 350 Hz (303 before), brighter than the
/// directs ever made it. The Rounded and Violin keep the rule: with 0.5
/// their mix top moved +0.3 and -0.1 dB (their explicit sets reach 3.5
/// and 5 kHz, the residual adds little there), and the Rounded's tok is
/// already at +3.8 dB with the shipped directs, so a brighter body would
/// buy no lower direct share there.
const UPRIGHT_DENSE_LISTEN: f64 = 0.5;

fn dense_law_of(template: Template) -> DenseLaw {
    match template {
        Template::Upright => DenseLaw {
            a: 1.0,
            b: 0.25,
            scale: 60.0 / (1.0 + 1.0 / (0.25 * 0.25)),
            explicit: MAX_MODES,
            q_top: 8.0,
            keep: |_, _, _| true,
            listen: Some(UPRIGHT_DENSE_LISTEN),
        },
        Template::Rounded => DenseLaw {
            a: 0.5,
            b: 0.38,
            scale: 600.0 / (4.0 / 0.25 + 4.0 / (0.38 * 0.38)),
            explicit: MAX_MODES - 4,
            q_top: 15.0,
            keep: |f, p, q| p + q > 3 && f > 450.0,
            listen: None,
        },
        Template::Violin => DenseLaw {
            a: 0.36,
            b: 0.2,
            scale: 1_100.0 / (4.0 / (0.36 * 0.36) + 4.0 / 0.04),
            explicit: MAX_MODES - 8,
            q_top: 15.0,
            keep: |f, _, _| f > 800.0,
            listen: None,
        },
        // The signature modes are the law's three lowest (1, q).
        // A long (1) narrow (HARP_ASPECT) board: its first mode at 98 Hz,
        // the half-waves along its length ~7 Hz apart at the bottom.
        Template::Harp => DenseLaw {
            a: 1.0,
            b: HARP_ASPECT,
            scale: HARP_FIRST_HZ / (1.0 + 1.0 / (HARP_ASPECT * HARP_ASPECT)),
            explicit: MAX_MODES,
            q_top: HARP_RESIDUAL_Q,
            // The strings drive the board along its centre line: the
            // modes odd across its width, which reach 1 kHz in 30.
            keep: |_, _, q| q % 2 == 1,
            listen: Some(UPRIGHT_DENSE_LISTEN),
        },
        Template::Grand => DenseLaw {
            a: GRAND_ASPECT,
            b: 1.0,
            scale: 49.0 / (1.0 / (GRAND_ASPECT * GRAND_ASPECT) + 1.0),
            explicit: MAX_MODES - 3,
            q_top: GRAND_RESIDUAL_Q,
            keep: |_, p, q| !(p == 1 && q <= 3),
            listen: Some(UPRIGHT_DENSE_LISTEN),
        },
    }
}

/// Every mode of `template`'s dense plate law up to `max_hz` (at the
/// default Size and Thickness), sorted, as (Hz, p, q): the explicit dense
/// modes first (the template's own list), then the residual's. Allocates.
pub fn dense_law(template: Template, max_hz: f64) -> Vec<(f64, u32, u32)> {
    let law = dense_law_of(template);
    // p^2 / a^2 <= max / scale bounds p (and q likewise).
    let reach = (max_hz / law.scale).max(0.0).sqrt();
    let (max_p, max_q) = ((law.a * reach) as u32, (law.b * reach) as u32);
    plate_law(law.a, law.b, max_p.max(1), max_q.max(1))
        .into_iter()
        .map(|(f, p, q)| (law.scale * f, p, q))
        .filter(|&(f, p, q)| f <= max_hz && (law.keep)(f, p, q))
        .collect()
}

/// The residual's modes (plan 19.17): `template`'s dense law past its
/// explicit set, under `shape` exactly as `modes_for` runs the explicit
/// plate modes (Size, Thickness and Material move them; phi at the bridge
/// over the modal mass drives them; the same radiation weight, or the
/// template's dense one, `DenseLaw::listen`), running
/// up to `top_hz`, at most `max_modes` of them. Their Q continues the
/// explicit set's top Q, capped so each decays 60 dB within `t60_max_s`
/// (the FIR's length must hold it), then scaled by Material.
pub fn residual_modes(
    template: Template,
    shape: &Shape,
    top_hz: f64,
    t60_max_s: f64,
    max_modes: usize,
) -> Vec<ModeSpec> {
    let law = dense_law_of(template);
    let spec = template_spec(template);
    let norm = level_norm(&spec, shape);
    let mass = shape.modal_mass();
    let mat = material(shape.material);
    let plate = plate_factor(shape);
    let (bx, by) = spec.bridge;
    dense_law(template, top_hz / plate)
        .into_iter()
        .skip(law.explicit)
        .take(max_modes)
        .map(|(f, p, q)| {
            let m = TemplateMode {
                freq_hz: f,
                q: law.q_top,
                px: p,
                py: q,
                kind: ModeKind::Plate,
                radiation: None,
            };
            let running = f * plate;
            // A mode decays 60 dB in 6.91 Q / (pi f) = 2.2 Q / f seconds.
            let q_fit = running * t60_max_s / (6.907_755 / PI);
            ModeSpec {
                freq_hz: running,
                q: law.q_top.min(q_fit) * mat.q * shape.age_q(),
                drive: m.shape(bx, by) / mass,
                listen: law.listen.unwrap_or_else(|| m.listen()) * norm,
            }
        })
        .collect()
}

/// How far `shape` moves the plate modes from their authored frequencies:
/// (L0 / L)^2 x t / t0 x the Material factor (plan 7) x Age's drop.
pub fn plate_factor(shape: &Shape) -> f64 {
    (DEFAULT_SIZE_M / shape.size_m).powi(2) * shape.thickness_m / DEFAULT_THICKNESS_M
        * material(shape.material).freq
        * (1.0 - AGE_PLATE_DROP * shape.age)
}

/// A template's spec (allocates: build once, outside the audio path).
pub fn template_spec(template: Template) -> TemplateSpec {
    match template {
        Template::Upright => upright(),
        Template::Rounded => rounded(),
        Template::Violin => violin(),
        Template::Grand => grand(),
        Template::Harp => harp(),
    }
}

/// The Material pad's voicing (plan 7: **voicing, not physics**): a Q
/// multiplier, a plate-frequency factor (~sqrt(E / rho) ratios) and an HF
/// shelf (dB above 5 kHz), bilinear between the four corners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub q: f64,
    pub freq: f64,
    pub shelf_db: f64,
}

/// Corners: Spruce (0, 0), Cedar (1, 0), Maple (0, 1), Mahogany (1, 1).
const MATERIALS: [Material; 4] = [
    Material {
        q: 1.0,
        freq: 1.0,
        shelf_db: 1.0,
    },
    Material {
        q: 0.8,
        freq: 0.95,
        shelf_db: -1.5,
    },
    Material {
        q: 0.85,
        freq: 0.8,
        shelf_db: 0.0,
    },
    Material {
        q: 0.7,
        freq: 0.85,
        shelf_db: -3.0,
    },
];

/// The Material pad at (x, y), each in 0..1.
pub fn material(pad: [f64; 2]) -> Material {
    let (x, y) = (pad[0].clamp(0.0, 1.0), pad[1].clamp(0.0, 1.0));
    let w = [(1.0 - x) * (1.0 - y), x * (1.0 - y), (1.0 - x) * y, x * y];
    let mix = |f: fn(&Material) -> f64| MATERIALS.iter().zip(w).map(|(m, w)| w * f(m)).sum();
    Material {
        q: mix(|m| m.q),
        freq: mix(|m| m.freq),
        shelf_db: mix(|m| m.shelf_db),
    }
}

/// The body's continuous parameters, in SI units. Holes are carried as
/// total area and total perimeter (what the physics uses), so a hole-count
/// change is as smooth as a diameter change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub size_m: f64,
    pub thickness_m: f64,
    /// The Material pad, (x, y) in 0..1.
    pub material: [f64; 2],
    /// Total hole area (m^2) and perimeter (m).
    pub hole_area_m2: f64,
    pub hole_perimeter_m: f64,
    /// The *Age* knob, 0..1 (`AGE_Q_LOSS`, `AGE_PLATE_DROP`).
    pub age: f64,
}

impl Shape {
    /// `holes` round holes of `diameter_m` each.
    pub fn new(
        size_m: f64,
        thickness_m: f64,
        material: [f64; 2],
        holes: usize,
        diameter_m: f64,
    ) -> Self {
        let n = holes.max(1) as f64;
        Self {
            size_m,
            thickness_m,
            material,
            hole_area_m2: n * PI * diameter_m * diameter_m / 4.0,
            hole_perimeter_m: n * PI * diameter_m,
            age: 0.0,
        }
    }

    /// This shape at *Age* `age` (0..1).
    pub fn with_age(self, age: f64) -> Self {
        Self {
            age: age.clamp(0.0, 1.0),
            ..self
        }
    }

    /// What Age leaves of every body mode's Q (1 at Age 0, exactly).
    pub fn age_q(&self) -> f64 {
        1.0 - AGE_Q_LOSS * self.age
    }

    /// Radius of one hole (m): r = 2 S / P for any number of equal holes.
    fn hole_radius(&self) -> f64 {
        2.0 * self.hole_area_m2 / self.hole_perimeter_m.max(1e-9)
    }

    /// Modal mass (kg): rho A t / 4.
    pub fn modal_mass(&self) -> f64 {
        WOOD_DENSITY * AREA_PER_SIZE2 * self.size_m * self.size_m * self.thickness_m / 4.0
    }

    /// The hole's effective neck length (m), L_eff = t + 1.7 r.
    fn neck_length(&self) -> f64 {
        self.thickness_m + END_CORRECTION * self.hole_radius()
    }
}

impl Default for Shape {
    /// The Init body: 1 m, 3 mm, Spruce, one 100 mm hole.
    fn default() -> Self {
        Self::new(DEFAULT_SIZE_M, DEFAULT_THICKNESS_M, [0.0, 0.0], 1, 0.1)
    }
}

/// The air mode's frequency (Hz) on `spec` with `shape`, if it has one:
/// f = (c / 2 pi) sqrt(S / (V L_eff)), with V calibrated so the template's
/// nominal holes at the default Size give its A0, then V ~ Size^3.
pub fn air_frequency(spec: &TemplateSpec, shape: &Shape) -> Option<f64> {
    let cal = spec.air?;
    let nominal = Shape::new(
        DEFAULT_SIZE_M,
        DEFAULT_THICKNESS_M,
        [0.0, 0.0],
        cal.holes,
        cal.diameter_m,
    );
    let k0 = 2.0 * PI * cal.a0_hz / SPEED_OF_SOUND;
    let v0 = nominal.hole_area_m2 / (nominal.neck_length() * k0 * k0);
    let v = v0 * (shape.size_m / DEFAULT_SIZE_M).powi(3);
    Some(SPEED_OF_SOUND / (2.0 * PI) * (shape.hole_area_m2 / (v * shape.neck_length())).sqrt())
}

/// The air mode's radiation weight: total hole perimeter re the
/// template's nominal holes (plan 7, after MIT's hole-radiation note).
fn air_listen(spec: &TemplateSpec, shape: &Shape) -> f64 {
    spec.air.map_or(0.0, |cal| {
        cal.radiation * shape.hole_perimeter_m / (cal.holes as f64 * PI * cal.diameter_m)
    })
}

/// The mechanics/direct sends' gain through the case (linear), on top of
/// `mics::DIRECT_GAIN_DB`: on Upright its `UPRIGHT_DIRECT_DB` times the
/// leak through the holes; on Grand `UPRIGHT_DIRECT_DB` alone (its dense
/// residual carries the top as the Upright's does, and its case is open:
/// the lid shapes what leaves it, `radiation_toward`); 1 elsewhere (the
/// air mode is the holes' voice there).
pub fn direct_leak(template: Template, shape: &Shape) -> f64 {
    match template {
        Template::Upright => {}
        Template::Grand | Template::Harp => return db_to_gain(UPRIGHT_DIRECT_DB),
        Template::Rounded | Template::Violin => return 1.0,
    }
    let (lo, hi) = LEAK_AREA_RANGE_M2;
    let t = ((shape.hole_area_m2 / lo).ln() / (hi / lo).ln()).clamp(0.0, 1.0);
    10f64.powf((UPRIGHT_DIRECT_DB + LEAK_MIN_DB * (1.0 - t)) / 20.0)
}

/// How the body radiates toward a point around it, re a bare board's
/// radiation there: a level and a high shelf above [`LID_CORNER_HZ`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Radiation {
    /// Linear, on everything the point hears.
    pub level: f64,
    /// The shelf's gain (dB).
    pub top_db: f64,
}

/// The Grand's lid, a property of its body (Bram: not of the mic). The
/// lid is hinged on the spine (the bass side, -x) and props up toward
/// the bentside (+x). Above a few hundred Hz it is large against the
/// wavelength (a concert grand's lid is ~1.5 x 2.7 m; 0.7 m is 500 Hz),
/// so it acts as a reflector there and lower it doesn't:
///
/// - Open, toward the bentside the board's top and the lid's image
///   add: a few dB more top (the high-mid "projection" a hall hears);
///   behind it, on the spine side, the lid shades the board: the upper
///   harmonics as much as ~10 dB under the open side's (Bork, "Grand
///   piano and upright piano: differences in sound and radiation", IOA;
///   Sound On Sound's "Recording Real Pianos": strong directivity 15-35
///   degrees up toward the open side, up to 10 dB less above and below
///   it). Front and tail sit between, on the shelf's 0 dB.
/// - Closed, the top leaves only through the rim's gap and the lid's
///   wood: darker and a little quieter everywhere, the same all round
///   (so a mic pair either side sounds alike again).
/// - The half stick lies between (the opening is linear in the knob).
///
/// The canvas is a top view with no height, so the lid is a function of
/// the direction the point lies in from the centre: `side` = its x
/// share, +1 the bentside, -1 the spine. A mic inside the case (`inside`
/// = the mics' w_in, 1 deep inside) is under the lid, not in its
/// pattern, so the lid fades out there. An image source (the lid's
/// reflection as a delayed copy) is left out: its delay depends on the
/// mic's height, which the canvas doesn't have, and a guessed delay
/// would comb every note the same way.
///
/// Other templates: unity (no lid).
pub fn radiation_toward(template: Template, lid: f64, pos: (f64, f64), inside: f64) -> Radiation {
    if template != Template::Grand {
        return Radiation {
            level: 1.0,
            top_db: 0.0,
        };
    }
    let lid = lid.clamp(0.0, 1.0);
    let r = pos.0.hypot(pos.1);
    let side = if r > 1e-9 { pos.0 / r } else { 0.0 };
    let open = LID_OPEN_LIFT_DB * side.max(0.0) - LID_SHADOW_DB * (-side).max(0.0);
    let outside = 1.0 - inside.clamp(0.0, 1.0);
    Radiation {
        level: db_to_gain(outside * (1.0 - lid) * LID_CLOSED_LEVEL_DB),
        top_db: outside * (lid * open + (1.0 - lid) * LID_CLOSED_TOP_DB),
    }
}
/// The lid's shelf corner (Hz): where it starts to reflect and shade.
pub const LID_CORNER_HZ: f64 = 500.0;
/// Full stick: the open side's lift and the spine side's shade (dB, top).
pub const LID_OPEN_LIFT_DB: f64 = 4.0;
pub const LID_SHADOW_DB: f64 = 10.0;
/// Closed: the top everywhere (dB), and the level.
pub const LID_CLOSED_TOP_DB: f64 = -6.0;
pub const LID_CLOSED_LEVEL_DB: f64 = -1.5;

/// An open board (no cavity behind it: Upright, Grand) radiates poorly
/// below its acoustic short circuit, where the air pushed from one face
/// flows round the edge into the other's suction: a dipole, whose
/// pressure goes as the board's velocity times omega^2, so a mode's
/// radiation weight (a velocity weight) falls 12 dB per octave under
/// c / (2 L), L the side of a square of the board's area. Without it the lowest plate
/// modes (Grand 49-89 Hz, Upright 60 Hz at Size 1) took most of the
/// output: every onset's net impulse rang them, and a soft note sat up to
/// 15 dB under the board's thump (Bram's play test: "the hammer always
/// sounds very loud").
pub fn open_board_radiation(spec: &TemplateSpec, freq_hz: f64, size_m: f64) -> f64 {
    if spec.air.is_some() {
        return 1.0;
    }
    let r = freq_hz * 2.0 * (AREA_PER_SIZE2.sqrt() * size_m).max(0.05) / SPEED_OF_SOUND;
    let r2 = r * r;
    r2 / (1.0 + r2 * r2).sqrt()
}

/// Under [`ACCELERATION_CORNER_HZ`] an open board's pressure follows its
/// acceleration rather than its velocity (a small radiator's), 6 dB per
/// octave more: without it the Grand's 49-125 Hz modes sat ~60 dB over its
/// 1 kHz ones and every strike rang them (C6's centroid 266 Hz). A
/// voicing on top of `level_norm` (applied after it, so Size still moves
/// the modes rather than the level, and the residual above 1 kHz keeps its
/// level). Only on the open boards: on the closed bodies, whose air mode
/// carries the bass, it cost 1-2.5 dB and moved no centroid more than 3 %
/// (Cello C3, Harp, Tango; the Violin's modes sit above the corner).
pub fn acceleration_tilt(spec: &TemplateSpec, freq_hz: f64) -> f64 {
    if spec.air.is_some() {
        return 1.0;
    }
    (freq_hz / ACCELERATION_CORNER_HZ).min(1.0)
}

/// Where an open board's radiation turns from acceleration to velocity
/// (Hz; `acceleration_tilt`).
pub const ACCELERATION_CORNER_HZ: f64 = 500.0;

/// Every mode of `spec` under `shape`, as the bank runs them: Size and
/// Thickness move the modes, not the level (`level_norm`).
pub fn modes_for(spec: &TemplateSpec, shape: &Shape) -> [ModeSpec; MAX_MODES] {
    modes_with_norm(spec, shape, level_norm(spec, shape))
}

/// [`modes_for`] at a level gain already worked out (`level_norm`).
fn modes_with_norm(spec: &TemplateSpec, shape: &Shape, norm: f64) -> [ModeSpec; MAX_MODES] {
    let mut modes = raw_modes(spec, shape);
    for (m, t) in modes.iter_mut().zip(spec.modes()) {
        m.listen *= norm;
        if t.kind == ModeKind::Plate {
            m.listen *= acceleration_tilt(spec, m.freq_hz);
        }
    }
    if spec.air.is_none() {
        hold_wolves(&mut modes[..spec.count], spec.modes());
    }
    modes
}

/// How far (dB) an open board's plate mode may ring over its neighbours
/// (`hold_wolves`).
pub const WOLF_LIMIT_DB: f64 = 15.0;

/// Holds each plate mode's radiated peak, |drive x listen| Q / omega (its
/// degenerate twins within 1 % summed: they ring as one), to at most
/// `WOLF_LIMIT_DB` over the mean (dB) of the other plate modes within an
/// octave either side, by its radiation weight. The ideal rectangle's law
/// can put a strongly driven, strongly radiating pair right under a note:
/// the Old Upright's 312 Hz pair at Size 1.2 sat 15-20 dB over its
/// neighbours, and its D#4 and E4 played 4-5 dB over the notes around
/// them, a single v127 note 5 dB over the -6 dBFS knee. A real board's
/// ribs and crown split and spread such a pair. Only on the open boards
/// (as `acceleration_tilt`); configure time, no allocation (the body
/// retunes on the audio thread).
fn hold_wolves(modes: &mut [ModeSpec], kinds: &[TemplateMode]) {
    let n = modes.len().min(MAX_MODES);
    let plate = |i: usize| kinds[i].kind == ModeKind::Plate;
    let twin = |a: f64, b: f64| (a / b - 1.0).abs() < 0.01;
    let mut peak_db = [0.0f64; MAX_MODES];
    for i in (0..n).filter(|&i| plate(i)) {
        let f = modes[i].freq_hz;
        let (mut sum, mut q, mut count) = (0.0, 0.0, 0.0);
        for j in (0..n).filter(|&j| plate(j) && twin(modes[j].freq_hz, f)) {
            sum += modes[j].drive * modes[j].listen;
            q += modes[j].q;
            count += 1.0;
        }
        let peak = sum.abs() * q / count / (2.0 * PI * f);
        peak_db[i] = 20.0 * peak.max(1e-30).log10();
    }
    let mut gain = [1.0f64; MAX_MODES];
    for i in (0..n).filter(|&i| plate(i)) {
        let f = modes[i].freq_hz;
        let (mut sum, mut count) = (0.0, 0.0);
        for j in (0..n).filter(|&j| plate(j)) {
            let r = modes[j].freq_hz / f;
            if !twin(modes[j].freq_hz, f) && (0.5..=2.0).contains(&r) {
                sum += peak_db[j];
                count += 1.0;
            }
        }
        if count > 0.0 {
            let over = peak_db[i] - sum / count - WOLF_LIMIT_DB;
            if over > 0.0 {
                gain[i] = 10f64.powf(-over / 20.0);
            }
        }
    }
    for (m, g) in modes.iter_mut().zip(gain) {
        m.listen *= g;
    }
}

/// The band `level_norm` weighs the body's response over (Hz): where the
/// notes' fundamentals and their strong partials sit.
const LEVEL_BAND_HZ: (f64, f64) = (80.0, 4_000.0);
const LEVEL_POINTS: usize = 24;
const LEVEL_Q: f64 = 4.0;

/// The radiated velocity per bridge force of `modes`, RMS over
/// `LEVEL_BAND_HZ` x `scale` (log-spaced points).
fn band_response(modes: &[ModeSpec], scale: f64) -> f64 {
    let (lo, hi) = (LEVEL_BAND_HZ.0 * scale, LEVEL_BAND_HZ.1 * scale);
    let mut sum = 0.0;
    for k in 0..LEVEL_POINTS {
        let f = lo * (hi / lo).powf((k as f64 + 0.5) / LEVEL_POINTS as f64);
        let w = 2.0 * PI * f;
        let (mut re, mut im) = (0.0, 0.0);
        for m in modes {
            let wi = 2.0 * PI * m.freq_hz;
            // Velocity over force of a resonator: j w / (wi^2 - w^2 + j w wi / Q),
            // its Q held to LEVEL_Q: the band's level, not where a sharp
            // peak happens to fall between the points (a Size glide would
            // zipper with it).
            let (a, b) = (wi * wi - w * w, w * wi / m.q.clamp(0.5, LEVEL_Q));
            let g = m.drive * m.listen * w / (a * a + b * b);
            re += g * b;
            im += g * a;
        }
        sum += re * re + im * im;
    }
    (sum / LEVEL_POINTS as f64).sqrt()
}

/// Size and Thickness move a body's modes, not its level (Bram's play
/// test #8): a bigger or thicker board is heavier, so its mobility above
/// its modes falls, and a bigger one's modes slide under the notes; a
/// smaller one's climb into them. Over Size 0.5-2.7 and Thickness 3-9 mm
/// the Init A3 moved 10-21 dB per template (the Concert Grand's 2.7 m,
/// 9 mm board sat 10 dB under Size 1, the Upright's 0.5 m one 10 dB
/// over). This gain puts `shape`'s response over the notes' band
/// (`band_response`) back at the same body's at the default Size and
/// Thickness (Material, Age and holes as they are): half read at the
/// notes' fixed frequencies and half at frequencies moved with the modes,
/// because the explicit modes alone thin out under a big board's notes
/// (the residual's dense modes take over there) and the fixed reading
/// alone over-lifts it. The Init A3 now stays within 5-6.5 dB per
/// template over that range (`tests/bughunt.rs` `diag_body_level`).
pub fn level_norm(spec: &TemplateSpec, shape: &Shape) -> f64 {
    let reference = reference_of(shape);
    if *shape == reference {
        return 1.0;
    }
    level_norm_against(spec, shape, reference_response(spec, &reference))
}

/// `shape` at the default Size and Thickness: what the level is put back to.
fn reference_of(shape: &Shape) -> Shape {
    Shape {
        size_m: DEFAULT_SIZE_M,
        thickness_m: DEFAULT_THICKNESS_M,
        ..*shape
    }
}

/// The reference body's response over the notes' band (it moves with the
/// template, Material, Age and holes, not Size or Thickness).
fn reference_response(spec: &TemplateSpec, reference: &Shape) -> f64 {
    band_response(&raw_modes(spec, reference)[..spec.count], 1.0)
}

fn level_norm_against(spec: &TemplateSpec, shape: &Shape, want: f64) -> f64 {
    let reference = reference_of(shape);
    let count = spec.count;
    let modes = raw_modes(spec, shape);
    let fixed = band_response(&modes[..count], 1.0);
    let moved = band_response(
        &modes[..count],
        plate_factor(shape) / plate_factor(&reference),
    );
    if fixed > 0.0 && moved > 0.0 && want.is_finite() {
        (want / (fixed * moved).sqrt()).clamp(0.05, 20.0)
    } else {
        1.0
    }
}

fn raw_modes(spec: &TemplateSpec, shape: &Shape) -> [ModeSpec; MAX_MODES] {
    let mass = shape.modal_mass();
    let mat = material(shape.material);
    // Plan 7: plate modes x (L0 / L)^2 (Size), x t / t0 (Thickness), x
    // the Material factor. With the modal mass ~ L^2 t, a mode's velocity
    // mobility at resonance, 2 Q phi / (m omega), is then Size-invariant
    // and falls as (t0 / t)^2 — the plan's Thickness law, by construction.
    let plate = plate_factor(shape);
    let aged = shape.age_q();
    let default_mass = Shape::default().modal_mass();
    let (bx, by) = spec.bridge;
    let mut out = [ModeSpec {
        freq_hz: 0.0,
        q: 1.0,
        drive: 0.0,
        listen: 0.0,
    }; MAX_MODES];
    for (o, m) in out.iter_mut().zip(spec.modes()) {
        *o = match m.kind {
            ModeKind::Plate => ModeSpec {
                freq_hz: m.freq_hz * plate,
                q: m.q * mat.q * aged,
                drive: m.shape(bx, by) / mass,
                listen: m.listen() * open_board_radiation(spec, m.freq_hz * plate, shape.size_m),
            },
            ModeKind::Air => ModeSpec {
                freq_hz: air_frequency(spec, shape).unwrap_or(m.freq_hz),
                q: m.q * aged,
                drive: AIR_DRIVE / mass,
                listen: air_listen(spec, shape),
            },
            // The bridge's own mass is fixed: the default plate's modal
            // mass stands for it, so Size leaves the hill's level alone.
            ModeKind::Bridge => ModeSpec {
                freq_hz: m.freq_hz,
                q: m.q * mat.q * aged,
                drive: 1.0 / default_mass,
                listen: BRIDGE_LISTEN,
            },
        };
    }
    out
}

/// A mic as the body's modes hear it (plan 9): where it stands (canvas
/// units, `canvas`) and how far that is from the centre (Size units).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Listener {
    pub pos: (f64, f64),
    pub centre: f64,
}

/// Plan 9's nearness law: a source at `d` (Size units) from a mic weighs
/// 1 / (1 + d / 0.25), here re a source at the body's centre (`centre`
/// from the mic), so the breathing (1, 1) mode, whose antinode is the
/// centre, keeps its level wherever the mic stands, a mode whose antinode
/// is nearer than the centre is louder and a farther one quieter; far
/// away every mode tends to 1.
pub fn locality(centre: f64, d: f64) -> f64 {
    (1.0 + centre / MODE_REACH) / (1.0 + d / MODE_REACH)
}
/// Plan 9's 0.25 Size.
const MODE_REACH: f64 = 0.25;

/// How listener `l` hears each mode of `spec` (`template`'s) with `holes`
/// holes: the nearness law (`locality`) to the mode's nearest antinode,
/// times the phase the listener hears the mode with
/// (`canvas::mode_phase`), so two mics either side of a dipole hear it in
/// opposite phase (a stereo pair's width); the air mode radiates from the
/// nearest hole and the bridge hill from the bridge, both in phase.
pub fn listener_weights(
    spec: &TemplateSpec,
    template: Template,
    l: &Listener,
    holes: usize,
) -> [f32; MAX_MODES] {
    let plate = canvas::canvas_to_plate(template, l.pos);
    let (hole_list, hole_count) = canvas::holes(template, holes);
    let bridge = canvas::plate_to_canvas(template, spec.bridge);
    let dist = |p: (f64, f64)| (p.0 - l.pos.0).hypot(p.1 - l.pos.1);
    let mut w = [0.0f32; MAX_MODES];
    for (i, m) in spec.modes().iter().enumerate() {
        let (d, sign) = match m.kind {
            ModeKind::Plate => {
                let a = canvas::nearest_antinode(m.px, m.py, plate);
                (
                    dist(canvas::plate_to_canvas(template, a)),
                    canvas::mode_phase(m.px, m.py, plate),
                )
            }
            ModeKind::Air => (
                hole_list[..hole_count.max(1)]
                    .iter()
                    .map(|&h| dist(canvas::plate_to_canvas(template, h)))
                    .fold(f64::INFINITY, f64::min),
                1.0,
            ),
            ModeKind::Bridge => (dist(bridge), 1.0),
        };
        w[i] = (sign * locality(l.centre, d)) as f32;
    }
    w
}

/// How strongly listener weights `w` hear the residual (plan 19.17): the
/// dense modes it continues sit among the explicit set's top, so it
/// takes their mean nearness weight, the `RESIDUAL_NEIGHBOURS` highest
/// plate modes' (unsigned: the residual is diffuse). Without it a close
/// mic lifted the explicit modes over the Upright's residual top, which
/// carries that template's highs (-2.5 dB of "top", `tests/residual.rs`).
pub fn residual_weight(spec: &TemplateSpec, w: &[f32; MAX_MODES]) -> f64 {
    let mut top = [(0.0f64, 0.0f64); RESIDUAL_NEIGHBOURS];
    for (m, w) in spec.modes().iter().zip(w) {
        if m.kind != ModeKind::Plate {
            continue;
        }
        // Keep the highest RESIDUAL_NEIGHBOURS by frequency.
        let lowest = (0..RESIDUAL_NEIGHBOURS)
            .min_by(|&a, &b| top[a].0.total_cmp(&top[b].0))
            .unwrap_or(0);
        if m.freq_hz > top[lowest].0 {
            top[lowest] = (m.freq_hz, w.abs() as f64);
        }
    }
    let (sum, n) = top
        .iter()
        .filter(|t| t.0 > 0.0)
        .fold((0.0, 0usize), |(s, n), t| (s + t.1, n + 1));
    if n == 0 {
        1.0
    } else {
        sum / n as f64
    }
}
const RESIDUAL_NEIGHBOURS: usize = 8;

/// One sample of the body as the two listeners hear it.
#[derive(Clone, Copy, Debug, Default)]
pub struct BodyOut {
    /// The radiated body signal per listener (weighted modal velocity,
    /// m/s, trimmed per template and shelved).
    pub radiated: [f64; LISTENERS],
    /// Each rattle's clink (its parts' velocities, m/s); 0 out of play.
    pub clinks: [f64; MAX_RATTLES],
}

/// The instrument's body: one template's bank, the previous template's
/// while a switch crossfades, the Material shelf and the Upright's leak.
pub struct Body {
    sample_rate: f64,
    specs: [TemplateSpec; Template::COUNT],
    template: Template,
    /// A template asked for while a switch is still fading: it starts
    /// when that fade ends.
    pending: Option<Template>,
    bank: ModalBank,
    old: ModalBank,
    trim: f64,
    old_trim: f64,
    fade_left: u32,
    fade_len: u32,
    target: Shape,
    current: Shape,
    /// The level gain (`level_norm`) at the target, and the one the bank
    /// runs with: gliding to it with the shape, so a glide works the norm
    /// out once per knob move (not once per sub-block). The bank retunes
    /// every sub-block still: a coarser step audibly stairs a fast Size
    /// sweep (3.4 dB in the 1-2 kHz octave at every fourth).
    norm_target: f64,
    norm_current: f64,
    /// The reference response `norm_target` is read against, with the
    /// template and reference shape it was computed for.
    reference_cache: Option<(usize, Shape, f64)>,
    /// Counts retunes: whatever reads the bank's modes (the rattles'
    /// couplings) refreshes when it moves.
    generation: u32,
    shelf_a: f64,
    shelf_lp: [f64; LISTENERS],
    shelf_gain: f64,
    leak: f64,
    leak_target: f64,
    leak_rate: f64,
    /// The running template's mode shapes at its bridge point.
    bridge_shape: [f32; MAX_MODES],
    /// The running bank's static compliance at the bridge (m/N).
    bridge_compliance: f64,
    /// The dense residual above the explicit modes (plan 19.17); its
    /// tables come from the main thread (`install_residual`).
    residual: ResidualFir,
    /// The mics as the modes hear them (none: every mode at weight 1, a
    /// bare body's radiation), the hole count their air mode radiates
    /// from, and the per-mode weights: gliding (`weights`) to the
    /// `weights_target` the running template asks for.
    listeners: Option<[Listener; LISTENERS]>,
    holes: usize,
    weights: [[f32; MAX_MODES]; LISTENERS],
    weights_target: [[f32; MAX_MODES]; LISTENERS],
    /// The residual's weight per listener (`residual_weight`), gliding
    /// with the modes'.
    residual_weights: [f64; LISTENERS],
    residual_weights_target: [f64; LISTENERS],
}

fn index(template: Template) -> usize {
    template as usize
}

impl Body {
    /// Allocates every template; nothing after this allocates.
    pub fn new(sample_rate: f64, template: Template, shape: Shape) -> Self {
        let specs = Template::ALL.map(template_spec);
        let spec = &specs[index(template)];
        let modes = modes_for(spec, &shape);
        let bank = ModalBank::new(&modes[..spec.count], sample_rate);
        let corner = SHELF_HZ.min(0.4 * sample_rate);
        let mut body = Self {
            sample_rate,
            template,
            pending: None,
            old: bank.clone(),
            bank,
            trim: db_to_gain(spec.trim_db),
            old_trim: 0.0,
            fade_left: 0,
            fade_len: ((TEMPLATE_FADE_S * sample_rate) as u32).max(1),
            target: shape,
            current: shape,
            norm_target: 1.0,
            norm_current: 1.0,
            reference_cache: None,
            generation: 0,
            shelf_a: (-2.0 * PI * corner / sample_rate).exp(),
            shelf_lp: [0.0; LISTENERS],
            shelf_gain: 1.0,
            leak: 1.0,
            leak_target: 1.0,
            leak_rate: 1.0 / (LEAK_SMOOTHING_S * sample_rate),
            bridge_shape: [0.0; MAX_MODES],
            bridge_compliance: 0.0,
            residual: ResidualFir::new(
                sample_rate,
                residual::design(ResidualKey::new(template, &shape), sample_rate),
            ),
            specs,
            listeners: None,
            holes: 1,
            weights: [[1.0; MAX_MODES]; LISTENERS],
            weights_target: [[1.0; MAX_MODES]; LISTENERS],
            residual_weights: [1.0; LISTENERS],
            residual_weights_target: [1.0; LISTENERS],
        };
        body.snap();
        body
    }

    pub fn template(&self) -> Template {
        self.template
    }

    pub fn spec(&self) -> &TemplateSpec {
        &self.specs[index(self.template)]
    }

    /// Asks for `template`: it crossfades in from the next sub-block (or
    /// after the switch still fading).
    pub fn set_template(&mut self, template: Template) {
        // `template` is the one sounding (or fading in): asking for it
        // again cancels whatever was queued behind it.
        self.pending = (template != self.template).then_some(template);
    }

    /// The shape the knobs ask for; the body glides to it per sub-block.
    pub fn set_shape(&mut self, shape: Shape) {
        if shape != self.target {
            self.target = shape;
            self.refresh_norm();
        }
    }

    /// Works out the level gain at the target for the running template,
    /// reading the reference body's response from the cache.
    fn refresh_norm(&mut self) {
        let template = index(self.template);
        let spec = &self.specs[template];
        let reference = reference_of(&self.target);
        self.norm_target = if self.target == reference {
            1.0
        } else {
            let want = match self.reference_cache {
                Some((t, shape, want)) if t == template && shape == reference => want,
                _ => {
                    let want = reference_response(spec, &reference);
                    self.reference_cache = Some((template, reference, want));
                    want
                }
            };
            level_norm_against(spec, &self.target, want)
        };
    }

    /// The shape the bank is tuned to now.
    pub fn shape(&self) -> Shape {
        self.current
    }

    /// Jumps to the targets (nothing is sounding to glide under: activate,
    /// reset, waking from sleep).
    pub fn snap(&mut self) {
        if let Some(t) = self.pending.take() {
            self.template = t;
        }
        self.fade_left = 0;
        self.current = self.target;
        self.refresh_norm();
        self.norm_current = self.norm_target;
        let spec = self.specs[index(self.template)];
        self.trim = db_to_gain(spec.trim_db);
        self.bank.reset();
        self.bank.set_count(spec.count);
        self.retune();
        self.old.reset();
        self.residual.reset();
        self.leak = self.leak_target;
        self.shelf_lp = [0.0; LISTENERS];
        self.aim_listeners();
        self.weights = self.weights_target;
        self.residual_weights = self.residual_weights_target;
        self.bank.set_weights(&self.weights);
    }

    /// Where the mics stand (plan 9) and how many holes there are: the
    /// per-mode weights glide to what they ask for (`sub_block`).
    pub fn set_listeners(&mut self, listeners: [Listener; LISTENERS], holes: usize) {
        if (Some(listeners), holes) != (self.listeners, self.holes) {
            self.listeners = Some(listeners);
            self.holes = holes;
            self.aim_listeners();
        }
    }

    /// The running template's weights for the listeners.
    fn aim_listeners(&mut self) {
        let spec = &self.specs[index(self.template)];
        self.weights_target = match &self.listeners {
            Some(listeners) => {
                listeners.map(|l| listener_weights(spec, self.template, &l, self.holes))
            }
            None => [[1.0; MAX_MODES]; LISTENERS],
        };
        self.residual_weights_target = match self.listeners {
            Some(_) => self.weights_target.map(|w| residual_weight(spec, &w)),
            None => [1.0; LISTENERS],
        };
    }

    /// Listener `l`'s per-mode weights now (tests).
    pub fn listener_weights_now(&self, l: usize) -> [f32; MAX_MODES] {
        self.weights[l]
    }

    /// The residual table the knobs ask for: the Shape asked for (a
    /// pending switch's) at the target shape.
    pub fn residual_wanted(&self) -> ResidualKey {
        ResidualKey::new(self.pending.unwrap_or(self.template), &self.target)
    }

    /// The residual table in use.
    pub fn residual_key(&self) -> Option<ResidualKey> {
        self.residual.key()
    }

    /// The residual's (tables running, taps each): `cost.rs` prices them.
    pub fn residual_load(&self) -> (usize, usize) {
        self.residual.load()
    }

    /// Whether a new residual table can go in now (not mid-crossfade).
    pub fn can_install_residual(&self) -> bool {
        self.residual.can_install()
    }

    /// Puts a residual table designed off the audio thread in use (it
    /// crossfades in); returns the one it retires, to be freed off the
    /// audio thread too.
    pub fn install_residual(&mut self, table: Box<ResidualTable>) -> Option<Box<ResidualTable>> {
        self.residual.install(table)
    }

    /// Replaces the residual FIR with one running `table` at its own
    /// length (allocates: measurements of other lengths only).
    #[doc(hidden)]
    pub fn replace_residual(&mut self, table: ResidualTable) {
        self.residual = ResidualFir::new(self.sample_rate, table);
    }

    /// One sub-block: starts a pending template switch, glides the shape
    /// `step` of the way to its target (in log for Size, Thickness and the
    /// holes) and retunes the bank if it moved.
    pub fn sub_block(&mut self, step: f64) {
        if self.fade_left == 0 {
            if let Some(t) = self.pending.take() {
                self.start_template(t);
            }
        }
        let before = self.current;
        let log_follow = |c: &mut f64, t: f64| {
            if *c == t {
                return;
            }
            let next = (c.ln() + (t.ln() - c.ln()) * step).exp();
            *c = if (next / t - 1.0).abs() < 1e-4 {
                t
            } else {
                next
            };
        };
        let lin_follow = |c: &mut f64, t: f64| {
            let next = *c + (t - *c) * step;
            *c = if (next - t).abs() < 1e-4 { t } else { next };
        };
        let (c, t) = (&mut self.current, self.target);
        log_follow(&mut c.size_m, t.size_m);
        log_follow(&mut c.thickness_m, t.thickness_m);
        log_follow(&mut c.hole_area_m2, t.hole_area_m2);
        log_follow(&mut c.hole_perimeter_m, t.hole_perimeter_m);
        lin_follow(&mut c.material[0], t.material[0]);
        lin_follow(&mut c.material[1], t.material[1]);
        lin_follow(&mut c.age, t.age);
        if self.current != before {
            if self.current == self.target {
                self.norm_current = self.norm_target;
                self.retune();
            } else {
                self.norm_current += (self.norm_target - self.norm_current) * step;
                self.retune();
            }
        }
        if self.weights != self.weights_target {
            let step = step as f32;
            for (w, t) in self.weights.iter_mut().zip(&self.weights_target) {
                for (w, t) in w.iter_mut().zip(t) {
                    let next = *w + (t - *w) * step;
                    *w = if (next - t).abs() < 1e-4 { *t } else { next };
                }
            }
            self.bank.set_weights(&self.weights);
        }
        for (w, t) in self
            .residual_weights
            .iter_mut()
            .zip(self.residual_weights_target)
        {
            let next = *w + (t - *w) * step;
            *w = if (next - t).abs() < 1e-4 { t } else { next };
        }
    }

    /// How many times the bank has retuned (see the field).
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Still gliding toward the knobs (it retunes every sub-block until
    /// it lands).
    pub fn is_moving(&self) -> bool {
        self.current != self.target
    }

    fn start_template(&mut self, template: Template) {
        std::mem::swap(&mut self.old, &mut self.bank);
        self.old_trim = self.trim;
        self.template = template;
        let spec = self.specs[index(template)];
        self.trim = db_to_gain(spec.trim_db);
        self.bank.reset();
        self.bank.set_count(spec.count);
        self.refresh_norm();
        self.norm_current = self.norm_target;
        self.retune();
        // The incoming bank starts from rest: its weights jump.
        self.aim_listeners();
        self.weights = self.weights_target;
        self.bank.set_weights(&self.weights);
        self.fade_left = self.fade_len;
    }

    /// Retunes the running bank to the current shape, in place.
    fn retune(&mut self) {
        let spec = &self.specs[index(self.template)];
        let modes = modes_with_norm(spec, &self.current, self.norm_current);
        for (i, m) in modes[..spec.count].iter().enumerate() {
            self.bank.set_mode(i, m);
        }
        let (bx, by) = spec.bridge;
        self.bridge_shape = [0.0; MAX_MODES];
        for (i, s) in self.bridge_shape.iter_mut().enumerate().take(spec.count) {
            *s = spec.shape(i, bx, by) as f32;
        }
        self.bridge_compliance = self.bank.static_compliance(&self.bridge_shape);
        self.shelf_gain = db_to_gain(material(self.current.material).shelf_db);
        self.leak_target = direct_leak(self.template, &self.current);
        self.generation = self.generation.wrapping_add(1);
    }

    /// One sample: the force (N) at the bridge in, the radiated body
    /// signal out (the bank's weighted modal velocity, m/s, trimmed per
    /// template and shelved).
    #[inline]
    pub fn tick(&mut self, force: f64) -> f64 {
        self.tick_with(force, &mut []).0
    }

    /// [`Body::tick`] with `rattles` against the board: each is solved
    /// against the bank's free next displacement at its point, and its
    /// contact force lands in the bank in the same sample
    /// (`ModalBank::add_impulse_after_tick`). Returns the radiated body
    /// signal and the rattles' clinks (their parts' velocities, m/s,
    /// summed). During a Shape crossfade the rattles sit on the incoming
    /// body only (the outgoing one is fading out).
    #[inline]
    pub fn tick_with(&mut self, force: f64, rattles: &mut [Rattle]) -> (f64, f64) {
        let out = self.tick_masked(force, rattles, u32::MAX);
        (out.radiated[0], out.clinks.iter().sum())
    }

    /// [`Body::tick_with`] for the rattles whose bit is set in `mask`
    /// (bit i: `rattles[i]`), heard by both listeners, each rattle's clink
    /// apart (the mics place them).
    #[inline]
    pub fn tick_masked(&mut self, force: f64, rattles: &mut [Rattle], mask: u32) -> BodyOut {
        let mut own = self.bank.tick2(force);
        let mut out = BodyOut::default();
        for (i, r) in rattles.iter_mut().enumerate().take(MAX_RATTLES) {
            if mask & (1 << i) == 0 {
                continue;
            }
            let w_free = self.bank.displacement(&r.coupling.shape);
            let (f, c) = r.step(w_free);
            if f != 0.0 {
                // The board is pushed down at the rattle's point.
                let heard = self
                    .bank
                    .add_impulse_after_tick2(&r.coupling.impulse_per_newton, -f as f32);
                own[0] += heard[0];
                own[1] += heard[1];
            }
            out.clinks[i] = c;
        }
        let mut y = [self.trim * own[0], self.trim * own[1]];
        if self.fade_left > 0 {
            // Raised cosine: the old bank from 1 to 0 over the fade.
            let w = 0.5 - 0.5 * (PI * self.fade_left as f64 / self.fade_len as f64).cos();
            let old = self.old.tick2(force);
            for (y, old) in y.iter_mut().zip(old) {
                *y = (1.0 - w) * *y + w * self.old_trim * old;
            }
            self.fade_left -= 1;
            if self.fade_left == 0 {
                self.old.reset();
            }
        }
        // The dense residual, already at its template's level: diffuse,
        // so it crossfades on its own table swap, not the bank's; both
        // listeners hear the same one.
        let residual = self.residual.tick(force);
        self.leak += (self.leak_target - self.leak) * self.leak_rate;
        // First-order shelf: y = LP + g (y - LP), corner 5 kHz.
        for (((y, lp), radiated), rw) in y
            .iter()
            .zip(self.shelf_lp.iter_mut())
            .zip(out.radiated.iter_mut())
            .zip(self.residual_weights)
        {
            let y = y + rw * residual;
            *lp = self.shelf_a * *lp + (1.0 - self.shelf_a) * y;
            *radiated = *lp + self.shelf_gain * (y - *lp);
        }
        out
    }

    /// How a rattle at (x, y) on the unit plate meets the running modes:
    /// its mode shapes, the velocity impulse per newton pushing the board
    /// down there (k phi_i g_i / m, with the clamp's mute gain g_i, as the
    /// bridge's own drive has), and the board's compliance there.
    pub fn coupling_at(&self, x: f64, y: f64) -> RattleCoupling {
        let spec = &self.specs[index(self.template)];
        let k = 1.0 / self.sample_rate;
        let mass = self.current.modal_mass();
        let mut c = RattleCoupling::default();
        for i in 0..spec.count {
            let phi = spec.shape(i, x, y);
            let gain = self.bank.running(i).1;
            c.shape[i] = phi as f32;
            c.impulse_per_newton[i] = (k * phi * gain / mass) as f32;
        }
        c.compliance = self.bank.point_response(&c.shape, &c.impulse_per_newton);
        c
    }

    /// The board's displacement at the bridge point (m).
    #[inline]
    pub fn bridge_displacement(&self) -> f64 {
        self.bank.displacement(&self.bridge_shape)
    }

    /// The board's static compliance at the bridge (m/N): how far a
    /// slow load there bends it (what the creak's strain is made of).
    #[inline]
    pub fn bridge_compliance(&self) -> f64 {
        self.bridge_compliance
    }

    /// The mechanics/direct sends' gain through the case (`direct_leak`,
    /// linear, per sample smoothed): below 1 only on Upright.
    pub fn direct_leak(&self) -> f64 {
        self.leak
    }

    /// Whether a template crossfade is running.
    pub fn is_fading(&self) -> bool {
        self.fade_left > 0
    }

    /// The running bank (tests, displacement readouts).
    pub fn bank(&self) -> &ModalBank {
        &self.bank
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn reset(&mut self) {
        self.snap();
    }

    pub fn flush_denormals(&mut self) {
        self.bank.flush_denormals();
        self.old.flush_denormals();
        for lp in self.shelf_lp.iter_mut() {
            if lp.abs() < 1e-30 {
                *lp = 0.0;
            }
        }
    }
}

fn db_to_gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    /// A glide lands on exactly the modes a body built at the target has:
    /// the level gain, worked out once at the target, is the one
    /// `level_norm` gives, and the last retune is at the landing.
    #[test]
    fn a_landed_glide_has_the_modes_of_its_target() {
        for template in Template::ALL {
            let mut body = Body::new(FS, template, Shape::default());
            let target = Shape::new(1.7, 0.006, [0.4, 0.7], 2, 0.04).with_age(0.3);
            body.set_shape(target);
            let mut steps = 0;
            while body.is_moving() {
                body.sub_block(0.05);
                steps += 1;
                assert!(steps < 10_000);
            }
            let spec = &body.specs[index(template)];
            assert_eq!(body.norm_current, level_norm(spec, &target), "{template:?}");
            let landed = modes_with_norm(spec, &body.current, body.norm_current);
            let direct = modes_for(spec, &target);
            assert!(landed == direct, "{template:?}");
        }
    }

    fn plate_freqs(spec: &TemplateSpec, shape: &Shape) -> Vec<f64> {
        let modes = modes_for(spec, shape);
        spec.modes()
            .iter()
            .zip(modes)
            .filter(|(m, _)| m.kind == ModeKind::Plate)
            .map(|(_, s)| s.freq_hz)
            .collect()
    }

    #[test]
    fn templates_carry_their_signature_modes() {
        let r = template_spec(Template::Rounded);
        assert_eq!(r.count, MAX_MODES);
        assert_eq!(r.modes[0].kind, ModeKind::Air);
        assert_eq!(r.modes[0].freq_hz, 110.0);
        assert_eq!(r.modes[1].freq_hz, 190.0);
        let u = template_spec(Template::Upright);
        assert!(u.air.is_none());
        assert!(u.modes().iter().all(|m| m.kind == ModeKind::Plate));
        assert!((u.modes[0].freq_hz - 60.0).abs() < 1e-9);
        let below_1k = u.modes().iter().filter(|m| m.freq_hz < 1_000.0).count();
        let spacing = (u.modes[below_1k - 1].freq_hz - 60.0) / (below_1k - 1) as f64;
        println!("Upright: {below_1k} modes below 1 kHz, mean spacing {spacing:.1} Hz");
        assert!((15.0..=30.0).contains(&spacing), "{spacing}");
        let v = template_spec(Template::Violin);
        let f: Vec<f64> = v.modes().iter().map(|m| m.freq_hz).collect();
        for sig in [275.0, 407.0, 462.0, 551.0, 700.0] {
            assert!(f.contains(&sig), "{sig}");
        }
        let hill = v
            .modes()
            .iter()
            .filter(|m| m.kind == ModeKind::Bridge)
            .count();
        assert_eq!(hill, 3);
        let g = template_spec(Template::Grand);
        assert!(g.air.is_none());
        assert!(g.modes().iter().all(|m| m.kind == ModeKind::Plate));
        assert_eq!(g.count, MAX_MODES);
        for spec in [&r, &u, &v, &g] {
            assert!(spec.modes().iter().all(|m| m.freq_hz > 0.0 && m.q >= 8.0));
        }
    }

    /// At its defaults each template's air mode sits on its A0 (Rounded
    /// exactly; Violin with the Init's one 100 mm hole instead of its two
    /// 55 mm f-holes within 4 %).
    #[test]
    fn the_default_holes_hit_the_templates_a0() {
        let init = Shape::default();
        let r = air_frequency(&template_spec(Template::Rounded), &init).unwrap();
        assert!((r - 110.0).abs() < 1e-9, "{r}");
        let v = air_frequency(&template_spec(Template::Violin), &init).unwrap();
        println!("Violin A0 with the Init hole: {v:.1} Hz");
        assert!((v / 275.0 - 1.0).abs() < 0.04, "{v}");
        let f_holes = Shape::new(1.0, 0.003, [0.0; 2], 2, 0.055);
        let v = air_frequency(&template_spec(Template::Violin), &f_holes).unwrap();
        assert!((v - 275.0).abs() < 1e-9);
    }

    /// Test 12 (plan 11): Size x2 quarters the plate modes; doubling the
    /// hole count or the hole diameter raises f_air by sqrt(2) (the
    /// latter within the end correction's thickness term, 1 %); Thickness
    /// x2 doubles the plate modes, quarters their mobility and leaves the
    /// air mode within the neck-length term (2 %); every running mode
    /// stays within [20 Hz, 0.45 f_s] over the whole Size range.
    #[test]
    fn test_12_cabinet_maths() {
        for template in Template::ALL {
            let spec = template_spec(template);
            let base = Shape::default();
            let big = Shape {
                size_m: 2.0,
                ..base
            };
            for (a, b) in plate_freqs(&spec, &base)
                .iter()
                .zip(plate_freqs(&spec, &big))
            {
                assert!((a / b - 4.0).abs() < 1e-9, "{template:?}: {a} vs {b}");
            }
            let thick = Shape {
                thickness_m: 0.006,
                ..base
            };
            let (m0, m1) = (modes_for(&spec, &base), modes_for(&spec, &thick));
            for (i, m) in spec.modes().iter().enumerate() {
                if m.kind != ModeKind::Plate {
                    continue;
                }
                assert!((m1[i].freq_hz / m0[i].freq_hz - 2.0).abs() < 1e-9);
                // Velocity mobility at resonance: 2 Q drive / omega.
                let mobility = |s: &ModeSpec| s.q * s.drive / s.freq_hz;
                if m0[i].drive.abs() > 1e-9 {
                    let ratio = mobility(&m0[i]) / mobility(&m1[i]);
                    assert!((ratio - 4.0).abs() < 1e-9, "{template:?} mode {i}: {ratio}");
                }
            }
            if let Some(f) = air_frequency(&spec, &base) {
                let t = air_frequency(&spec, &thick).unwrap();
                assert!((t / f - 1.0).abs() < 0.02, "thickness moved the air mode");
                let count = Shape::new(1.0, 0.003, [0.0; 2], 2, 0.1);
                let wide = Shape::new(1.0, 0.003, [0.0; 2], 1, 0.2);
                let c = air_frequency(&spec, &count).unwrap() / f;
                let w = air_frequency(&spec, &wide).unwrap() / f;
                println!("{template:?}: holes x2 -> f_air x{c:.4}, diameter x2 -> x{w:.4}");
                assert!((c / 2f64.sqrt() - 1.0).abs() < 1e-9);
                assert!((w / 2f64.sqrt() - 1.0).abs() < 0.01);
            }
            for fs in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
                for size in [0.3, 0.5, 1.0, 2.0, 3.0] {
                    for thickness in [0.0015, 0.003, 0.012] {
                        let shape = Shape {
                            size_m: size,
                            thickness_m: thickness,
                            ..base
                        };
                        let modes = modes_for(&spec, &shape);
                        let bank = ModalBank::new(&modes[..spec.count], fs);
                        for (i, mode) in modes.iter().enumerate().take(bank.modes()) {
                            let (f, gain) = bank.running(i);
                            assert!((20.0..=0.45 * fs).contains(&f), "{f}");
                            let nominal = mode.freq_hz;
                            if !(20.0..=0.45 * fs).contains(&nominal) {
                                assert!(gain < 1.0, "{nominal} Hz not muted");
                            }
                        }
                    }
                }
            }
        }
    }

    /// The dense law the residual continues from starts with each
    /// template's own explicit dense modes, in order, and the residual
    /// starts above them.
    #[test]
    fn the_dense_law_continues_the_explicit_set() {
        for template in Template::ALL {
            let spec = template_spec(template);
            let explicit: Vec<(f64, u32, u32)> = spec
                .modes()
                .iter()
                .filter(|m| m.kind == ModeKind::Plate)
                .map(|m| (m.freq_hz, m.px, m.py))
                .filter(|&(f, p, q)| {
                    !(template == Template::Rounded && f < 450.0 && p + q <= 3)
                        && !(template == Template::Violin && f <= 800.0)
                        && !(template == Template::Grand && p == 1 && q <= 3)
                })
                .collect();
            let law = dense_law(template, 20_000.0);
            for (a, b) in explicit.iter().zip(&law) {
                assert_eq!((a.1, a.2), (b.1, b.2), "{template:?}");
                assert!((a.0 / b.0 - 1.0).abs() < 1e-12, "{template:?}");
            }
            let top = explicit.iter().map(|m| m.0).fold(0.0, f64::max);
            let first = residual_modes(template, &Shape::default(), 20_000.0, 0.014, 4_000);
            let low = first.iter().map(|m| m.freq_hz).fold(f64::MAX, f64::min);
            println!(
                "{template:?}: explicit plate modes to {top:.0} Hz, residual {} modes from {low:.0} Hz",
                first.len()
            );
            assert!(low >= top, "{template:?}: {low} under {top}");
        }
    }

    #[test]
    fn material_corners_and_leak() {
        let m = material([1.0, 1.0]);
        assert_eq!((m.q, m.freq, m.shelf_db), (0.7, 0.85, -3.0));
        let m = material([0.5, 0.0]);
        assert!((m.q - 0.9).abs() < 1e-12);
        let small = Shape::new(1.0, 0.003, [0.0; 2], 1, 0.01);
        let large = Shape::new(1.0, 0.003, [0.0; 2], 6, 0.12);
        let db = |s: &Shape| 20.0 * direct_leak(Template::Upright, s).log10();
        assert!((db(&small) + 12.0 - UPRIGHT_DIRECT_DB).abs() < 1e-9);
        assert!((db(&large) - UPRIGHT_DIRECT_DB).abs() < 1e-9);
        assert_eq!(direct_leak(Template::Rounded, &small), 1.0);
    }

    /// The Grand's board as the research gives it (`grand`): no air mode,
    /// its three lowest modes in 45-110 Hz (49, 67, 89), the explicit set
    /// ~15-30 Hz apart below 1 kHz, Q 20 falling to 10; and the running
    /// bank rings its lowest mode at 49 Hz.
    #[test]
    fn the_grand_has_a_concert_grands_board() {
        let g = template_spec(Template::Grand);
        assert!(g.air.is_none());
        let mut f: Vec<f64> = g.modes().iter().map(|m| m.freq_hz).collect();
        f.sort_by(f64::total_cmp);
        assert!(f[..3].iter().all(|f| (45.0..=110.0).contains(f)), "{f:?}");
        let below = f.iter().filter(|&&f| f < 1_000.0).count();
        let spacing = (f[below - 1] - f[0]) / (below - 1) as f64;
        println!(
            "Grand: modes {:.0}..{:.0} Hz, {below} below 1 kHz, {spacing:.1} Hz apart",
            f[0],
            f[f.len() - 1]
        );
        assert!((15.0..=30.0).contains(&spacing), "{spacing}");
        let q: Vec<f64> = g.modes().iter().map(|m| m.q).collect();
        assert_eq!(q[0], 20.0);
        assert!((q[q.len() - 1] - 10.0).abs() < 1e-9);
        // The Upright's lowest is 60 Hz: the Grand's sits below it.
        assert!(f[0] < template_spec(Template::Upright).modes[0].freq_hz);
        let modes = modes_for(&g, &Shape::default());
        let mut bank = ModalBank::new(&modes[..g.count], FS);
        let mut out = vec![bank.tick(FS) as f32];
        out.extend((1..96_000).map(|_| bank.tick(0.0) as f32));
        let peak = crate::analysis::peak_frequency(&out, FS, 49.0, 0.1);
        assert!((peak / 49.0 - 1.0).abs() < 0.02, "{peak}");
    }

    /// Switching to and from the Grand under a ringing body crossfades
    /// like every other switch: no sample step larger than 3x the
    /// signal's own before the switches.
    #[test]
    fn switching_to_and_from_the_grand_crossfades() {
        for other in [Template::Upright, Template::Rounded, Template::Violin] {
            let mut body = Body::new(FS, other, Shape::default());
            let mut out = Vec::new();
            let mut phase = 0.0f64;
            for n in 0..24_000 {
                if n % 32 == 0 {
                    if n == 4_800 {
                        body.set_template(Template::Grand);
                    }
                    if n == 9_600 {
                        body.set_template(other);
                    }
                    body.sub_block(0.03);
                }
                phase += 2.0 * PI * 220.0 / FS;
                out.push(body.tick(phase.sin()));
            }
            assert_eq!(body.template(), other);
            let steps: Vec<f64> = out.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
            let before = steps[2_400..4_800].iter().cloned().fold(0.0, f64::max);
            let during = steps[4_800..14_400].iter().cloned().fold(0.0, f64::max);
            println!("{other:?} <-> Grand: largest step {before:.3e} -> {during:.3e}");
            assert!(during < 3.0 * before, "{other:?}: {before} -> {during}");
        }
    }

    /// The air mode rings where its formula puts it: a body driven only
    /// through its air mode (every other mode's drive zeroed) peaks at
    /// f_air, and moves with the holes.
    #[test]
    fn the_air_mode_rings_at_its_frequency() {
        for (template, holes, d) in [
            (Template::Rounded, 1, 0.1),
            (Template::Rounded, 2, 0.1),
            (Template::Violin, 1, 0.1),
            (Template::Violin, 6, 0.03),
        ] {
            let spec = template_spec(template);
            let shape = Shape::new(1.0, 0.003, [0.0; 2], holes, d);
            let mut modes = modes_for(&spec, &shape);
            for (m, t) in modes.iter_mut().zip(spec.modes()) {
                if t.kind != ModeKind::Air {
                    m.drive = 0.0;
                }
            }
            let mut bank = ModalBank::new(&modes[..spec.count], FS);
            let mut out = vec![bank.tick(FS) as f32];
            out.extend((1..48_000).map(|_| bank.tick(0.0) as f32));
            let expect = air_frequency(&spec, &shape).unwrap();
            let f = crate::analysis::peak_frequency(&out, FS, expect, 0.2);
            println!("{template:?} {holes} x {d} m: air mode at {f:.1} Hz (formula {expect:.1})");
            assert!((f / expect - 1.0).abs() < 0.01, "{f} vs {expect}");
        }
    }

    /// A template switch under a ringing body crossfades: no sample step
    /// larger than the signal's own motion.
    #[test]
    fn a_template_switch_crossfades() {
        let mut body = Body::new(FS, Template::Rounded, Shape::default());
        let mut out = Vec::new();
        let mut phase = 0.0f64;
        for n in 0..24_000 {
            if n % 32 == 0 {
                if n == 4_800 {
                    body.set_template(Template::Violin);
                }
                if n == 5_984 {
                    body.set_template(Template::Upright);
                }
                body.sub_block(0.03);
            }
            phase += 2.0 * PI * 220.0 / FS;
            out.push(body.tick(phase.sin()));
        }
        assert_eq!(body.template(), Template::Upright);
        let steps: Vec<f64> = out.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
        let before = steps[2_400..4_800].iter().cloned().fold(0.0, f64::max);
        let during = steps[4_800..12_000].iter().cloned().fold(0.0, f64::max);
        println!("largest step before {before:.3e}, during the switches {during:.3e}");
        assert!(during < 3.0 * before, "{before} -> {during}");
    }
}
