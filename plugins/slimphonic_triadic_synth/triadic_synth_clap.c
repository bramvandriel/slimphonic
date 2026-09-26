/* Triadic Synth (formerly "TriWave") — Slimphonic's built-in
 * 3-oscillator synth, reborn as a real CLAP instrument plugin.
 * Originally the same DSP that used to live hardcoded in src/synth.rs
 * (naive/non-band-limited Saw/Sine/Pyramid/Block oscillators, shared
 * non-linear ADSR), ported faithfully to C — see plans/
 * A.AdditiveSynthUpgradePlan.md for the ongoing overhaul this file is
 * partway through.
 *
 * Its ADSR envelope (`Envelope`/`AdsrValues`/`env_advance`) lives in
 * `../common/adsr.h`, shared with `slimphonic_sampler` — see that
 * header's own comment.
 *
 * Rebuild after editing (or run tools/install_clap_plugins.sh):
 *   gcc -shared -fPIC -O2 -I../../third_party/clap/include -o triadic_synth.clap.tmp triadic_synth_clap.c -lm \
 *     && mv triadic_synth.clap.tmp triadic_synth.clap
 * (built beside it and renamed over it: a running host has the old one
 * mapped, and writing into that file in place crashes it with SIGBUS)
 * (`../common/adsr.h` is picked up automatically via its relative
 * `#include`; the CLAP headers are vendored in third_party/clap).
 */
#include <clap/clap.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../common/adsr.h"

#define MAX_VOICES 16
#define NUM_OSC 3
/* Matches this host's own `effects::MAX_BLOCK_FRAMES` (src/effects.rs)
 * — this plugin is only ever loaded by that one hand-rolled host, which
 * never requests a larger block, so this is a safe (if this project ever
 * changes, still merely defensive, never silently wrong) fixed cap for
 * the per-block LFO buffer (see `plugin_process`) rather than a VLA. */
#define MAX_BLOCK_FRAMES 8192
/* The de facto MIDI default absent an explicit RPN range message --
 * every keyboard and DAW assumes this, so pitch bend "just works" the
 * moment a keyboard sends it, same as on virtually every synth. No
 * configurable range: simple, no new surface area, easy to add later
 * if it turns out to matter (plans/20260924.PitchBendModWheel.md). */
#define PITCH_BEND_RANGE_SEMITONES 2.0
/* How many cycles of extra phase rotation a Mod Amount of 1.0 (100%) can
 * add via FM — see `plugin_process`'s cross-mod section. Not derived
 * from anything physical, just picked to span a useful range from
 * barely-there to quite harsh/clangorous as Amount goes 0..1. */
#define FM_MOD_INDEX 4.0

/* Waveform enum values match src/synth.rs's Waveform::to_u8 exactly, so a
 * saved project's stepped-param integer means the same thing here. */
typedef enum { WAVE_SAW = 0, WAVE_SINE = 1, WAVE_PYRAMID = 2, WAVE_BLOCK = 3, WAVE_SAW_BLOCK = 4, WAVE_NOISE = 5 } Waveform;

/* PolyBLEP: the standard band-limited correction for a naive waveform's
 * unit-height *step* discontinuity (Saw's wrap, Block's two edges) —
 * `t` is phase distance from the discontinuity (wrapped to [0,1)), `dt`
 * the oscillator's own phase increment per sample (`freq/sample_rate`),
 * sizing the correction window to exactly the region a naive edge would
 * otherwise fold aliased energy back into the audible range from. See
 * Valimaki & Huovilainen, "Antialiasing Oscillators in Subtractive
 * Synthesis" (2007) — this is their reference formula, reproduced in
 * essentially every PolyBLEP oscillator implementation. */
static double poly_blep(double t, double dt) {
    if (t < dt) {
        t /= dt;
        return t + t - t * t - 1.0;
    } else if (t > 1.0 - dt) {
        t = (t - 1.0) / dt;
        return t * t + t + t + 1.0;
    }
    return 0.0;
}

/* PolyBLAMP: the same idea as `poly_blep`, but correcting a *corner* (a
 * discontinuous first derivative, unit-slope-jump) rather than a step —
 * used for Pyramid's two corners. Same reference; this is the integral
 * of `poly_blep`. */
static double poly_blamp(double t, double dt) {
    if (t < dt) {
        t = t / dt - 1.0;
        return -1.0 / 3.0 * t * t * t;
    } else if (t > 1.0 - dt) {
        t = (t - 1.0) / dt + 1.0;
        return 1.0 / 3.0 * t * t * t;
    }
    return 0.0;
}

/* `dt` is the oscillator's own phase increment per sample
 * (`freq/sample_rate`) — needed by the PolyBLEP/PolyBLAMP correction
 * terms below. Saw and Pyramid are also phase-shifted internally (via
 * `fmod(p + <offset>, 1.0)`) so their own *zero-crossing*, not a
 * discontinuity/corner, lands at phase 0 — a freshly triggered voice's
 * very first sample is silence rather than a jump straight to the
 * waveform's extreme, avoiding an audible click on a fast/zero attack.
 * Block has no such "neutral" point (it's binary, ±1 throughout) so it
 * isn't shifted, only band-limited. Sine needs neither: a single
 * harmonic can't alias, and it's already 0 at phase 0. */
static float waveform_sample(int waveform, double phase, double dt) {
    double p = fmod(phase, 1.0);
    if (p < 0.0) p += 1.0;
    switch (waveform) {
        case WAVE_SINE:
            return (float)sin(p * 2.0 * M_PI);
        case WAVE_PYRAMID: {
            /* Shifted a quarter-cycle so the *rising* zero-crossing
             * (there are two per cycle; this picks the one matching the
             * shifted Saw's own rising crossing, for a consistent
             * "starts silent, rises" convention across both) lands at
             * phase 0. Corners of the naive triangle (slope ±4 per unit
             * phase) sit at q=0 (a valley: correct upward, smoothing a
             * "V") and q=0.5 (a peak: correct downward, smoothing a
             * "^") in this shifted coordinate. */
            double q = fmod(p + 0.25, 1.0);
            double v = q < 0.5 ? (4.0 * q - 1.0) : (3.0 - 4.0 * q);
            v += 4.0 * dt * (poly_blamp(q, dt) - poly_blamp(fmod(q + 0.5, 1.0), dt));
            return (float)v;
        }
        case WAVE_BLOCK: {
            double v = p < 0.5 ? 1.0 : -1.0;
            v += poly_blep(p, dt);
            v -= poly_blep(fmod(p + 0.5, 1.0), dt);
            return (float)v;
        }
        case WAVE_SAW_BLOCK: {
            /* Ramp up (like Saw's rise) to a brief flat top, then a
             * sharp drop (like Block's edge) down to a flat bottom for
             * the rest of the cycle — a "mix of saw and slightly
             * smoothed block", per the user's own sketch. `RISE_END`/
             * `PLATEAU_END` are fractions of the cycle; only the single
             * genuine discontinuity (the drop at `PLATEAU_END`, a
             * magnitude-2 step exactly like Saw's own wrap) gets a
             * PolyBLEP correction — the rise-to-plateau corner is just a
             * slope change, far gentler and not separately corrected,
             * same treatment Block's own single-edge-at-a-time handling
             * gets. Shifted (like Saw/Pyramid) so the rise's own zero-
             * crossing, not the flat bottom, lands at phase 0. */
            const double RISE_END = 0.4;
            const double PLATEAU_END = 0.5;
            const double ZERO_CROSS = RISE_END * 0.5;
            double q = fmod(p + ZERO_CROSS, 1.0);
            double v;
            if (q < RISE_END) {
                v = -1.0 + 2.0 * (q / RISE_END);
            } else if (q < PLATEAU_END) {
                v = 1.0;
            } else {
                v = -1.0;
            }
            v -= poly_blep(fmod(q - PLATEAU_END + 1.0, 1.0), dt);
            return (float)v;
        }
        case WAVE_NOISE: {
            /* White noise has no periodic structure for PolyBLEP/BLAMP
             * to band-limit and no "phase" in the traditional sense —
             * derived directly from the (still-advancing) phase
             * accumulator's own raw bits via a fast integer hash
             * (splitmix64's finalizer/mixer) rather than a persistent
             * RNG, so no extra per-voice state is needed and every
             * unison voice's independently-detuned phase already
             * naturally decorrelates its own noise from every other
             * voice/oscillator's. */
            uint64_t bits;
            memcpy(&bits, &phase, sizeof(bits));
            bits ^= bits >> 33;
            bits *= 0xff51afd7ed558ccdULL;
            bits ^= bits >> 33;
            bits *= 0xc4ceb9fe1a85ec53ULL;
            bits ^= bits >> 33;
            double unit = (double)(bits >> 11) * (1.0 / 9007199254740992.0); /* [0, 1) */
            return (float)(unit * 2.0 - 1.0);
        }
        case WAVE_SAW:
        default: {
            /* Shifted half a cycle so the rising zero-crossing (not the
             * downward wrap discontinuity) lands at phase 0; the
             * discontinuity itself just moves to q=0's wrap instead. */
            double q = fmod(p + 0.5, 1.0);
            double v = 2.0 * q - 1.0;
            v -= poly_blep(q, dt);
            return (float)v;
        }
    }
}

/* Equal-power pan law — `pan` is -1 (hard left) .. +1 (hard right), 0
 * center. `gain_l`/`gain_r` both come out at 1/sqrt(2) (~0.707) at
 * center rather than 1.0/1.0, so a centered oscillator's perceived
 * loudness matches a hard-panned one instead of the summed L+R energy
 * jumping as something pans through center — the standard constant-
 * power convention. Called with each oscillator's own `osc_pan[o]`. */
/* Stepped values for the Mod Type param — see `PARAM_MOD1_TYPE`/`PARAM_
 * MOD2_TYPE`. */
typedef enum { MOD_OFF = 0, MOD_FM = 1, MOD_AM = 2, MOD_RM = 3 } ModType;
/* Stepped values for Filter Type — see `PARAM_FILTER_TYPE`. */
typedef enum { FILTER_OFF = 0, FILTER_LP = 1, FILTER_HP = 2, FILTER_BP = 3 } FilterType;

static void pan_gains(double pan, double *gain_l, double *gain_r) {
    double angle = (pan * 0.5 + 0.5) * (M_PI / 2.0);
    *gain_l = cos(angle);
    *gain_r = sin(angle);
}

/* State-variable filter — 2-pole, the "TPT"/trapezoidal-integration
 * topology (Andrew Simper, "Solving the continuous SVF equations using
 * trapezoidal integration and equivalent currents", cytomic.com; the
 * same core Vital/Surge XT and many others use). One core produces
 * LP/HP/BP simultaneously as a byproduct of running it at all, so
 * `filter_type` just picks which combination of the 3 running totals to
 * return rather than needing 3 separate filter implementations.
 * `ic1eq`/`ic2eq` are the filter's own persistent state, one pair per
 * audio channel (see the two separate calls in `plugin_process` for
 * `sample_l`/`sample_r`) since left and right need to filter
 * independently. Coefficients are recomputed fresh on every call —
 * deliberately per-sample, not once per block the way the plan first
 * suggested as a cheap starting point: cheap enough in practice at this
 * synth's polyphony, and it buys fully-smooth envelope/LFO-driven cutoff
 * modulation with no block-rate zipper stepping to begin with, so
 * there's no "if it's audible, revisit this" follow-up needed. */
static float svf_process(int filter_type, float input, double cutoff_hz, double q, double sample_rate, double *ic1eq, double *ic2eq) {
    if (filter_type == FILTER_OFF) return input;
    double g = tan(M_PI * cutoff_hz / sample_rate);
    double k = 1.0 / q;
    double a1 = 1.0 / (1.0 + g * (g + k));
    double a2 = g * a1;
    double a3 = g * a2;
    double v0 = (double)input;
    double v1 = a1 * (*ic1eq) + a2 * (v0 - *ic2eq);
    double v2 = *ic2eq + a2 * (*ic1eq) + a3 * (v0 - *ic2eq);
    *ic1eq = 2.0 * v1 - *ic1eq;
    *ic2eq = 2.0 * v2 - *ic2eq;
    switch (filter_type) {
        case FILTER_HP: return (float)(v0 - k * v1 - v2);
        case FILTER_BP: return (float)v1;
        case FILTER_LP:
        default: return (float)v2;
    }
}

static double note_to_freq(int note) { return 440.0 * pow(2.0, (note - 69) / 12.0); }

/* Matches Unison Voices' own max (see `params_get_info`) — kept in sync
 * deliberately, not given extra headroom, so a stale/out-of-range param
 * value from anywhere can never index past what's actually allocated. */
#define MAX_UNISON 5

typedef struct {
    uint8_t note;
    float velocity;
    double phases[NUM_OSC][MAX_UNISON];
    Envelope env;
    /* Cutoff fade — see `voice_fade_cutoff`. `fade_from_hz` is where the
     * running sweep started (the Fade In start frequency at note-on, the
     * cutoff as it stood at note-off), `fade_elapsed` how many seconds
     * into it the voice is, `fade_releasing` which of the two sweeps
     * (in/out) is running. */
    double fade_from_hz;
    float fade_elapsed;
    int fade_releasing;
    /* State-variable (TPT/"Cytomic") filter integrator state — see
     * `svf_process`. Two state variables are all a 2-pole SVF needs to
     * produce LP/HP/BP simultaneously from one core. */
    double filter_ic1eq[2], filter_ic2eq[2]; /* [0] = left, [1] = right */
} Voice;

enum {
    PARAM_OSC1_WAVE = 0,
    PARAM_OSC1_LEVEL,
    PARAM_OSC2_WAVE,
    PARAM_OSC2_LEVEL,
    PARAM_OSC3_WAVE,
    PARAM_OSC3_LEVEL,
    PARAM_ATTACK,
    PARAM_ATTACK_TENSION,
    PARAM_HOLD,
    PARAM_DECAY,
    PARAM_DECAY_TENSION,
    PARAM_SUSTAIN,
    PARAM_RELEASE,
    PARAM_RELEASE_TENSION,
    /* Appended at the end, one contiguous block of 3 per oscillator —
     * see `osc_tune_pan_param_info`'s own comment for the index math
     * that relies on this exact layout (coarse, fine, pan, coarse, fine,
     * pan, ...). */
    PARAM_OSC1_COARSE,
    PARAM_OSC1_FINE,
    PARAM_OSC1_PAN,
    PARAM_OSC2_COARSE,
    PARAM_OSC2_FINE,
    PARAM_OSC2_PAN,
    PARAM_OSC3_COARSE,
    PARAM_OSC3_FINE,
    PARAM_OSC3_PAN,
    /* Same idea, a second contiguous 3-per-oscillator block — see
     * `osc_unison_param_info`. */
    PARAM_OSC1_UNISON_VOICES,
    PARAM_OSC1_UNISON_DETUNE,
    PARAM_OSC1_UNISON_WIDTH,
    PARAM_OSC2_UNISON_VOICES,
    PARAM_OSC2_UNISON_DETUNE,
    PARAM_OSC2_UNISON_WIDTH,
    PARAM_OSC3_UNISON_VOICES,
    PARAM_OSC3_UNISON_DETUNE,
    PARAM_OSC3_UNISON_WIDTH,
    /* Cross-mod: 3 slots (Type, Amount, Mod Wheel enabled) — see
     * `osc_mod_param_info`. */
    PARAM_MOD1_TYPE,   /* Osc 1 -> Osc 2 */
    PARAM_MOD1_AMOUNT,
    PARAM_MOD1_MODWHEEL,
    PARAM_MOD2_TYPE,   /* Osc 2 -> Osc 3 */
    PARAM_MOD2_AMOUNT,
    PARAM_MOD2_MODWHEEL,
    PARAM_FILTER_TYPE,
    PARAM_FILTER_CUTOFF,
    PARAM_FILTER_RESONANCE,
    PARAM_FILTER_KEYTRACK,
    PARAM_FILTER_FADE_IN_TIME,
    PARAM_FILTER_FADE_IN_AMOUNT,
    PARAM_FILTER_FADE_OUT_TIME,
    PARAM_FILTER_FADE_OUT_AMOUNT,
    PARAM_LFO_RATE,
    PARAM_LFO_PITCH_DEPTH,
    PARAM_LFO_FILTER_DEPTH,
    PARAM_LFO_AMP_DEPTH,
    PARAM_COUNT,
};

typedef struct {
    clap_plugin_t plugin;
    const clap_host_t *host;
    Voice voices[MAX_VOICES];
    double sample_rate;
    /* The one LFO's phase (0..1, wraps) — free-running and shared by
     * every voice (not reset per note-on), advanced once per sample in
     * `plugin_process` regardless of how many voices are sounding. */
    double lfo_phase;

    double osc_waveform[NUM_OSC]; /* stored as a plain double per clap_param convention (stepped) */
    double osc_level[NUM_OSC];
    double osc_coarse[NUM_OSC]; /* semitones, stepped */
    double osc_fine[NUM_OSC];   /* cents */
    double osc_pan[NUM_OSC];    /* -1..+1, see `pan_gains` */
    double osc_unison_voices[NUM_OSC]; /* 1..MAX_UNISON, stepped */
    double osc_unison_detune[NUM_OSC]; /* cents, spread across voices */
    double osc_unison_width[NUM_OSC];  /* 0..100, stereo spread across voices */
    /* Cross-modulation: exactly 2 slots, a fixed serial chain (see
     * `osc_mod_param_info`) — index 0 is "Osc 1 -> Osc 2", index 1 is
     * "Osc 2 -> Osc 3". `osc_mod_type` holds a `ModType`, stepped. */
    double osc_mod_type[NUM_OSC - 1];
    double osc_mod_amount[NUM_OSC - 1]; /* 0..1 */
    /* 0/1 stepped bool: when on, this slot's *effective* Amount (used in
     * `plugin_process`'s cross-mod section) is scaled by `mod_wheel`
     * live, 0 at wheel-down muting the modulation regardless of the
     * knob, 1 at wheel-up passing the knob's own value through
     * unchanged. Off (the default) ignores the wheel entirely — nobody's
     * patch changes just from rebuilding this plugin. */
    double osc_mod_wheel_enabled[NUM_OSC - 1];
    double attack_ms, attack_tension, hold_ms, decay_ms, decay_tension, sustain_v, release_ms, release_tension;
    /* Filter — one 2-pole SVF (LP/HP/BP) per voice, coefficients
     * recomputed per sample from `filter_cutoff` swept by the per-voice
     * cutoff fade (`voice_fade_cutoff`) and modulated by
     * `filter_keytrack`/the LFO's own Filter Depth. `filter_type` holds
     * a `FilterType`, stepped. */
    double filter_type;
    double filter_cutoff;   /* Hz */
    double filter_resonance; /* 0..100 */
    double filter_keytrack;   /* 0..100 */
    /* Cutoff fade: on note-on the cutoff sweeps from `fade_target_hz(
     * cutoff, filter_fade_in_amount)` to the set cutoff over
     * `filter_fade_in_ms`; on note-off from wherever it is to
     * `fade_target_hz(cutoff, filter_fade_out_amount)` over
     * `filter_fade_out_ms`. Amounts are -1..+1: negative reaches down
     * towards 0 Hz, positive up towards 22 kHz, 0 is no fade. */
    double filter_fade_in_ms, filter_fade_in_amount, filter_fade_out_ms, filter_fade_out_amount;
    /* LFO */
    double lfo_rate;        /* Hz */
    double lfo_pitch_depth; /* 0..100 -> +-50 cents */
    double lfo_filter_depth; /* 0..100 */
    double lfo_amp_depth;    /* 0..100 */
    /* Raw MIDI, not CLAP params -- set from `CLAP_EVENT_MIDI` in
     * `plugin_process`, never persisted (`clap.state`) and never listed
     * by `params_get_info`, the same way a real hardware synth's pitch
     * wheel/mod wheel aren't "settings." Channel-wide, not per-voice: a
     * pitch/mod wheel move is a single message, not addressed to one
     * note. */
    double pitch_bend; /* -1..+1 (~), 0 centered */
    double mod_wheel;  /* 0..1 */
    /* Every param's value as `double` bits, indexed by id: what
     * `params_get_value` (main thread) reads while `plugin_process`
     * (audio thread) runs. The fields above are the audio thread's own;
     * reading them from the main thread would be a data race. Seeded at
     * creation, then written only by `apply_param`. */
    uint64_t param_mirror[PARAM_COUNT];
} SynthPlugin;

static bool plugin_init(const clap_plugin_t *plugin) {
    (void)plugin;
    return true;
}
static void plugin_destroy(const clap_plugin_t *plugin) { free(plugin->plugin_data); }
static bool plugin_activate(const clap_plugin_t *plugin, double sr, uint32_t minf, uint32_t maxf) {
    SynthPlugin *s = (SynthPlugin *)plugin->plugin_data;
    s->sample_rate = sr;
    (void)minf;
    (void)maxf;
    return true;
}
static void plugin_deactivate(const clap_plugin_t *plugin) { (void)plugin; }
static bool plugin_start_processing(const clap_plugin_t *plugin) {
    (void)plugin;
    return true;
}
static void plugin_stop_processing(const clap_plugin_t *plugin) { (void)plugin; }
static void plugin_reset(const clap_plugin_t *plugin) {
    SynthPlugin *s = (SynthPlugin *)plugin->plugin_data;
    for (int i = 0; i < MAX_VOICES; i++) {
        memset(&s->voices[i].env, 0, sizeof(Envelope));
        s->voices[i].fade_elapsed = 0.0f;
        s->voices[i].fade_releasing = 0;
        memset(s->voices[i].filter_ic1eq, 0, sizeof(s->voices[i].filter_ic1eq));
        memset(s->voices[i].filter_ic2eq, 0, sizeof(s->voices[i].filter_ic2eq));
    }
}

static uint32_t audio_ports_count(const clap_plugin_t *plugin, bool is_input) {
    (void)plugin;
    return is_input ? 0 : 1;
}
static bool audio_ports_get(const clap_plugin_t *plugin, uint32_t index, bool is_input, clap_audio_port_info_t *info) {
    (void)plugin;
    if (is_input || index != 0) return false;
    info->id = 0;
    strncpy(info->name, "Stereo Out", CLAP_NAME_SIZE);
    info->flags = CLAP_AUDIO_PORT_IS_MAIN;
    info->channel_count = 2;
    info->port_type = CLAP_PORT_STEREO;
    info->in_place_pair = CLAP_INVALID_ID;
    return true;
}
static const clap_plugin_audio_ports_t audio_ports_ext = {.count = audio_ports_count, .get = audio_ports_get};

static uint32_t note_ports_count(const clap_plugin_t *plugin, bool is_input) {
    (void)plugin;
    return is_input ? 1 : 0;
}
static bool note_ports_get(const clap_plugin_t *plugin, uint32_t index, bool is_input, clap_note_port_info_t *info) {
    (void)plugin;
    if (!is_input || index != 0) return false;
    info->id = 0;
    info->supported_dialects = CLAP_NOTE_DIALECT_CLAP;
    info->preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
    strncpy(info->name, "Notes In", CLAP_NAME_SIZE);
    return true;
}
static const clap_plugin_note_ports_t note_ports_ext = {.count = note_ports_count, .get = note_ports_get};

/* Coarse/Fine/Pan share one contiguous, 3-per-oscillator block at the
 * end of the param list (see the enum's own comment for why appended,
 * not interleaved with Waveform/Level) — this decodes `index`/`id` into
 * (which oscillator 0..2, which of the 3 within it) once, shared by
 * `params_get_info`/`param_field`/`set_param_field` so the "3 params
 * per osc, in coarse/fine/pan order" layout is only encoded here.
 * Returns `false` (leaving `*osc`/`*which` untouched) for any other id,
 * so a caller can just fall through to its own switch on those. */
static bool osc_tune_pan_param_info(uint32_t index, int *osc, int *which) {
    if (index < PARAM_OSC1_COARSE || index > PARAM_OSC3_PAN) return false;
    uint32_t offset = index - PARAM_OSC1_COARSE;
    *osc = (int)(offset / 3);
    *which = (int)(offset % 3); /* 0 = coarse, 1 = fine, 2 = pan */
    return true;
}

/* Same idea as `osc_tune_pan_param_info`, for the Unison Voices/Detune/
 * Width block right after it. */
static bool osc_unison_param_info(uint32_t index, int *osc, int *which) {
    if (index < PARAM_OSC1_UNISON_VOICES || index > PARAM_OSC3_UNISON_WIDTH) return false;
    uint32_t offset = index - PARAM_OSC1_UNISON_VOICES;
    *osc = (int)(offset / 3);
    *which = (int)(offset % 3); /* 0 = voices, 1 = detune, 2 = width */
    return true;
}

/* Same idea again, for the 3-slot cross-mod block (Type, Amount, Mod
 * Wheel enabled) x (1->2, 2->3). `*slot` is 0 for "Osc 1 -> Osc 2", 1
 * for "Osc 2 -> Osc 3". */
static bool osc_mod_param_info(uint32_t index, int *slot, int *which) {
    if (index < PARAM_MOD1_TYPE || index > PARAM_MOD2_MODWHEEL) return false;
    uint32_t offset = index - PARAM_MOD1_TYPE;
    *slot = (int)(offset / 3);
    *which = (int)(offset % 3); /* 0 = type, 1 = amount, 2 = mod wheel enabled */
    return true;
}

static uint32_t params_count(const clap_plugin_t *plugin) {
    (void)plugin;
    return PARAM_COUNT;
}
static bool params_get_info(const clap_plugin_t *plugin, uint32_t index, clap_param_info_t *info) {
    (void)plugin;
    memset(info, 0, sizeof(*info));
    info->id = index;
    switch (index) {
        case PARAM_OSC1_WAVE:
        case PARAM_OSC2_WAVE:
        case PARAM_OSC3_WAVE:
            snprintf(info->name, CLAP_NAME_SIZE, "Osc %d Waveform", (int)(index / 2) + 1);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
            info->min_value = 0.0;
            info->max_value = 5.0;
            info->default_value = 0.0;
            return true;
        case PARAM_OSC1_LEVEL:
        case PARAM_OSC2_LEVEL:
        case PARAM_OSC3_LEVEL:
            snprintf(info->name, CLAP_NAME_SIZE, "Osc %d Level", (int)(index / 2) + 1);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            info->max_value = 1.0;
            info->default_value = (index == PARAM_OSC1_LEVEL) ? 1.0 : 0.0;
            return true;
        case PARAM_ATTACK:
            strncpy(info->name, "Attack", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            // Attack/Decay/Release top out at 32s, Hold at 4s -- the
            // AHDSR knob cluster's own reference ceilings (see the host's
            // `widgets::ADSR_TIME_CURVE_EXPONENT` doc comment), not an
            // arbitrary round number: the shared knob widget's drag curve
            // is tuned against these specific maxima.
            info->max_value = 32000.0;
            info->default_value = 5.0;
            return true;
        case PARAM_ATTACK_TENSION:
            strncpy(info->name, "Attack Tension", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = -1.0;
            info->max_value = 1.0;
            info->default_value = 0.0;
            return true;
        case PARAM_HOLD:
            strncpy(info->name, "Hold", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            info->max_value = 4000.0;
            info->default_value = 0.0;
            return true;
        case PARAM_DECAY:
            strncpy(info->name, "Decay", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            info->max_value = 32000.0;
            info->default_value = 150.0;
            return true;
        case PARAM_DECAY_TENSION:
            strncpy(info->name, "Decay Tension", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = -1.0;
            info->max_value = 1.0;
            info->default_value = 0.0;
            return true;
        case PARAM_SUSTAIN:
            strncpy(info->name, "Sustain", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            info->max_value = 1.0;
            info->default_value = 0.7;
            return true;
        case PARAM_RELEASE:
            strncpy(info->name, "Release", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            info->max_value = 32000.0;
            info->default_value = 200.0;
            return true;
        case PARAM_RELEASE_TENSION:
            strncpy(info->name, "Release Tension", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = -1.0;
            info->max_value = 1.0;
            info->default_value = 0.0;
            return true;
        case PARAM_FILTER_TYPE:
            strncpy(info->name, "Filter Type", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
            info->min_value = 0.0;
            info->max_value = 3.0;
            info->default_value = (double)FILTER_OFF;
            return true;
        case PARAM_FILTER_CUTOFF:
            strncpy(info->name, "Filter Cutoff", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 20.0;
            info->max_value = 20000.0;
            info->default_value = 20000.0;
            return true;
        case PARAM_FILTER_RESONANCE:
            strncpy(info->name, "Filter Resonance", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            info->max_value = 100.0;
            info->default_value = 0.0;
            return true;
        case PARAM_FILTER_KEYTRACK:
            strncpy(info->name, "Filter Keytrack", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            info->max_value = 100.0;
            info->default_value = 0.0;
            return true;
        case PARAM_FILTER_FADE_IN_TIME:
        case PARAM_FILTER_FADE_OUT_TIME:
            strncpy(info->name, index == PARAM_FILTER_FADE_IN_TIME ? "Filter Fade In Time" : "Filter Fade Out Time", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            // Same 32s ceiling as Attack above: the host draws these with
            // the attack knob's own drag curve.
            info->max_value = 32000.0;
            info->default_value = 200.0;
            return true;
        case PARAM_FILTER_FADE_IN_AMOUNT:
        case PARAM_FILTER_FADE_OUT_AMOUNT:
            strncpy(info->name, index == PARAM_FILTER_FADE_IN_AMOUNT ? "Filter Fade In Amount" : "Filter Fade Out Amount", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = -1.0;
            info->max_value = 1.0;
            info->default_value = 0.0;
            return true;
        case PARAM_LFO_RATE:
            strncpy(info->name, "LFO Rate", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.05;
            info->max_value = 20.0;
            info->default_value = 2.0;
            return true;
        case PARAM_LFO_PITCH_DEPTH:
            strncpy(info->name, "LFO Pitch Depth", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            info->max_value = 100.0;
            info->default_value = 0.0;
            return true;
        case PARAM_LFO_FILTER_DEPTH:
            strncpy(info->name, "LFO Filter Depth", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            info->max_value = 100.0;
            info->default_value = 0.0;
            return true;
        case PARAM_LFO_AMP_DEPTH:
            strncpy(info->name, "LFO Amp Depth", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            info->max_value = 100.0;
            info->default_value = 0.0;
            return true;
        default: {
            int osc, which;
            if (osc_tune_pan_param_info(index, &osc, &which)) {
                if (which == 0) {
                    snprintf(info->name, CLAP_NAME_SIZE, "Osc %d Coarse", osc + 1);
                    info->flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                    info->min_value = -24.0;
                    info->max_value = 24.0;
                } else if (which == 1) {
                    snprintf(info->name, CLAP_NAME_SIZE, "Osc %d Fine", osc + 1);
                    info->flags = CLAP_PARAM_IS_AUTOMATABLE;
                    info->min_value = -100.0;
                    info->max_value = 100.0;
                } else {
                    snprintf(info->name, CLAP_NAME_SIZE, "Osc %d Pan", osc + 1);
                    info->flags = CLAP_PARAM_IS_AUTOMATABLE;
                    info->min_value = -1.0;
                    info->max_value = 1.0;
                }
                info->default_value = 0.0;
                return true;
            }
            if (osc_unison_param_info(index, &osc, &which)) {
                if (which == 0) {
                    snprintf(info->name, CLAP_NAME_SIZE, "Osc %d Unison Voices", osc + 1);
                    info->flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                    info->min_value = 1.0;
                    info->max_value = (double)MAX_UNISON;
                    info->default_value = 1.0;
                } else if (which == 1) {
                    snprintf(info->name, CLAP_NAME_SIZE, "Osc %d Unison Detune", osc + 1);
                    info->flags = CLAP_PARAM_IS_AUTOMATABLE;
                    info->min_value = 0.0;
                    info->max_value = 50.0;
                    info->default_value = 7.0;
                } else {
                    snprintf(info->name, CLAP_NAME_SIZE, "Osc %d Unison Width", osc + 1);
                    info->flags = CLAP_PARAM_IS_AUTOMATABLE;
                    info->min_value = 0.0;
                    info->max_value = 100.0;
                    info->default_value = 70.0;
                }
                return true;
            }
            int slot;
            if (osc_mod_param_info(index, &slot, &which)) {
                const char *target = slot == 0 ? "Osc 1 -> Osc 2" : "Osc 2 -> Osc 3";
                if (which == 0) {
                    snprintf(info->name, CLAP_NAME_SIZE, "Mod %s Type", target);
                    info->flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                    info->min_value = 0.0;
                    info->max_value = 3.0;
                    info->default_value = (double)MOD_OFF;
                } else if (which == 1) {
                    snprintf(info->name, CLAP_NAME_SIZE, "Mod %s Amount", target);
                    info->flags = CLAP_PARAM_IS_AUTOMATABLE;
                    info->min_value = 0.0;
                    info->max_value = 1.0;
                    info->default_value = 0.0;
                } else {
                    snprintf(info->name, CLAP_NAME_SIZE, "Mod %s Mod Wheel", target);
                    info->flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                    info->min_value = 0.0;
                    info->max_value = 1.0;
                    info->default_value = 0.0;
                }
                return true;
            }
            return false;
        }
    }
}
/* Relaxed is enough: each param is one independent value, and a reader
 * only needs some value the audio thread really applied. The bits go
 * through `memcpy` because `__atomic_*_n` takes integers, not `double`. */
static void param_mirror_store(SynthPlugin *s, clap_id id, double value) {
    uint64_t bits;
    memcpy(&bits, &value, sizeof bits);
    __atomic_store_n(&s->param_mirror[id], bits, __ATOMIC_RELAXED);
}
static double param_mirror_load(const SynthPlugin *s, clap_id id) {
    uint64_t bits = __atomic_load_n(&s->param_mirror[id], __ATOMIC_RELAXED);
    double value;
    memcpy(&value, &bits, sizeof value);
    return value;
}

/* Reads a param's field. Only from the thread that owns the fields: the
 * audio thread, or the main thread before the instance is shared
 * (`factory_create_plugin` seeding the mirror). */
static bool param_field(const SynthPlugin *s, clap_id id, double *out) {
    int osc, which;
    if (osc_tune_pan_param_info(id, &osc, &which)) {
        *out = which == 0 ? s->osc_coarse[osc] : which == 1 ? s->osc_fine[osc] : s->osc_pan[osc];
        return true;
    }
    if (osc_unison_param_info(id, &osc, &which)) {
        *out = which == 0 ? s->osc_unison_voices[osc] : which == 1 ? s->osc_unison_detune[osc] : s->osc_unison_width[osc];
        return true;
    }
    int slot;
    if (osc_mod_param_info(id, &slot, &which)) {
        *out = which == 0 ? s->osc_mod_type[slot] : which == 1 ? s->osc_mod_amount[slot] : s->osc_mod_wheel_enabled[slot];
        return true;
    }
    switch (id) {
        case PARAM_OSC1_WAVE: *out = s->osc_waveform[0]; return true;
        case PARAM_OSC2_WAVE: *out = s->osc_waveform[1]; return true;
        case PARAM_OSC3_WAVE: *out = s->osc_waveform[2]; return true;
        case PARAM_OSC1_LEVEL: *out = s->osc_level[0]; return true;
        case PARAM_OSC2_LEVEL: *out = s->osc_level[1]; return true;
        case PARAM_OSC3_LEVEL: *out = s->osc_level[2]; return true;
        case PARAM_ATTACK: *out = s->attack_ms; return true;
        case PARAM_ATTACK_TENSION: *out = s->attack_tension; return true;
        case PARAM_HOLD: *out = s->hold_ms; return true;
        case PARAM_DECAY: *out = s->decay_ms; return true;
        case PARAM_DECAY_TENSION: *out = s->decay_tension; return true;
        case PARAM_SUSTAIN: *out = s->sustain_v; return true;
        case PARAM_RELEASE: *out = s->release_ms; return true;
        case PARAM_RELEASE_TENSION: *out = s->release_tension; return true;
        case PARAM_FILTER_TYPE: *out = s->filter_type; return true;
        case PARAM_FILTER_CUTOFF: *out = s->filter_cutoff; return true;
        case PARAM_FILTER_RESONANCE: *out = s->filter_resonance; return true;
        case PARAM_FILTER_KEYTRACK: *out = s->filter_keytrack; return true;
        case PARAM_FILTER_FADE_IN_TIME: *out = s->filter_fade_in_ms; return true;
        case PARAM_FILTER_FADE_IN_AMOUNT: *out = s->filter_fade_in_amount; return true;
        case PARAM_FILTER_FADE_OUT_TIME: *out = s->filter_fade_out_ms; return true;
        case PARAM_FILTER_FADE_OUT_AMOUNT: *out = s->filter_fade_out_amount; return true;
        case PARAM_LFO_RATE: *out = s->lfo_rate; return true;
        case PARAM_LFO_PITCH_DEPTH: *out = s->lfo_pitch_depth; return true;
        case PARAM_LFO_FILTER_DEPTH: *out = s->lfo_filter_depth; return true;
        case PARAM_LFO_AMP_DEPTH: *out = s->lfo_amp_depth; return true;
        default: return false;
    }
}
/* `[main-thread]`, possibly during `plugin_process`: the mirror only. */
static bool params_get_value(const clap_plugin_t *plugin, clap_id id, double *out) {
    const SynthPlugin *s = (const SynthPlugin *)plugin->plugin_data;
    if (id >= PARAM_COUNT) return false;
    *out = param_mirror_load(s, id);
    return true;
}
static bool params_value_to_text(const clap_plugin_t *plugin, clap_id id, double value, char *buf, uint32_t cap) {
    (void)plugin;
    (void)id;
    snprintf(buf, cap, "%.2f", value);
    return true;
}
static bool params_text_to_value(const clap_plugin_t *plugin, clap_id id, const char *text, double *out) {
    (void)plugin;
    (void)id;
    *out = atof(text);
    return true;
}
static void set_param_field(SynthPlugin *s, clap_id id, double value) {
    int osc, which;
    if (osc_tune_pan_param_info(id, &osc, &which)) {
        if (which == 0) s->osc_coarse[osc] = value;
        else if (which == 1) s->osc_fine[osc] = value;
        else s->osc_pan[osc] = value;
        return;
    }
    if (osc_unison_param_info(id, &osc, &which)) {
        if (which == 0) s->osc_unison_voices[osc] = value;
        else if (which == 1) s->osc_unison_detune[osc] = value;
        else s->osc_unison_width[osc] = value;
        return;
    }
    int slot;
    if (osc_mod_param_info(id, &slot, &which)) {
        if (which == 0) s->osc_mod_type[slot] = value;
        else if (which == 1) s->osc_mod_amount[slot] = value;
        else s->osc_mod_wheel_enabled[slot] = value;
        return;
    }
    switch (id) {
        case PARAM_OSC1_WAVE: s->osc_waveform[0] = value; break;
        case PARAM_OSC2_WAVE: s->osc_waveform[1] = value; break;
        case PARAM_OSC3_WAVE: s->osc_waveform[2] = value; break;
        case PARAM_OSC1_LEVEL: s->osc_level[0] = value; break;
        case PARAM_OSC2_LEVEL: s->osc_level[1] = value; break;
        case PARAM_OSC3_LEVEL: s->osc_level[2] = value; break;
        case PARAM_ATTACK: s->attack_ms = value; break;
        case PARAM_ATTACK_TENSION: s->attack_tension = value; break;
        case PARAM_HOLD: s->hold_ms = value; break;
        case PARAM_DECAY: s->decay_ms = value; break;
        case PARAM_DECAY_TENSION: s->decay_tension = value; break;
        case PARAM_SUSTAIN: s->sustain_v = value; break;
        case PARAM_RELEASE: s->release_ms = value; break;
        case PARAM_RELEASE_TENSION: s->release_tension = value; break;
        case PARAM_FILTER_TYPE: s->filter_type = value; break;
        case PARAM_FILTER_CUTOFF: s->filter_cutoff = value; break;
        case PARAM_FILTER_RESONANCE: s->filter_resonance = value; break;
        case PARAM_FILTER_KEYTRACK: s->filter_keytrack = value; break;
        case PARAM_FILTER_FADE_IN_TIME: s->filter_fade_in_ms = value; break;
        case PARAM_FILTER_FADE_IN_AMOUNT: s->filter_fade_in_amount = value; break;
        case PARAM_FILTER_FADE_OUT_TIME: s->filter_fade_out_ms = value; break;
        case PARAM_FILTER_FADE_OUT_AMOUNT: s->filter_fade_out_amount = value; break;
        case PARAM_LFO_RATE: s->lfo_rate = value; break;
        case PARAM_LFO_PITCH_DEPTH: s->lfo_pitch_depth = value; break;
        case PARAM_LFO_FILTER_DEPTH: s->lfo_filter_depth = value; break;
        case PARAM_LFO_AMP_DEPTH: s->lfo_amp_depth = value; break;
    }
}
/* The one writer of a param: the field the DSP reads, then its mirror.
 * Runs on the audio thread (`plugin_process`, `params_flush` while
 * active) or on the main thread while inactive (`params_flush`). */
static void apply_param(SynthPlugin *s, clap_id id, double value) {
    if (id >= PARAM_COUNT) return;
    set_param_field(s, id, value);
    param_mirror_store(s, id, value);
}
static void params_flush(const clap_plugin_t *plugin, const clap_input_events_t *in, const clap_output_events_t *out) {
    (void)out;
    SynthPlugin *s = (SynthPlugin *)plugin->plugin_data;
    uint32_t n = in->size(in);
    for (uint32_t i = 0; i < n; i++) {
        const clap_event_header_t *h = in->get(in, i);
        if (h->type == CLAP_EVENT_PARAM_VALUE) {
            const clap_event_param_value_t *ev = (const clap_event_param_value_t *)h;
            apply_param(s, ev->param_id, ev->value);
        }
    }
}
static const clap_plugin_params_t params_ext = {
    .count = params_count,
    .get_info = params_get_info,
    .get_value = params_get_value,
    .value_to_text = params_value_to_text,
    .text_to_value = params_text_to_value,
    .flush = params_flush,
};

static const void *plugin_get_extension(const clap_plugin_t *plugin, const char *id) {
    (void)plugin;
    if (strcmp(id, CLAP_EXT_AUDIO_PORTS) == 0) return &audio_ports_ext;
    if (strcmp(id, CLAP_EXT_NOTE_PORTS) == 0) return &note_ports_ext;
    if (strcmp(id, CLAP_EXT_PARAMS) == 0) return &params_ext;
    return NULL;
}
static void plugin_on_main_thread(const clap_plugin_t *plugin) { (void)plugin; }

/* The far ends a Fade In/Out Amount can reach: "0 Hz" is really the
 * filter's own 20 Hz floor (a geometric sweep can't start at 0), 22 kHz
 * is the top of hearing. */
#define FADE_RANGE_BOTTOM_HZ 20.0
#define FADE_RANGE_TOP_HZ 22000.0

/* Where a fade `amount` (-1..+1) points relative to `cutoff`: negative
 * amounts reach down towards 0 Hz, positive ones up towards 22 kHz, as
 * that fraction of the room left in that direction, so -100%/+100% is
 * always the range's own end and 0% is the set cutoff itself. */
static double fade_target_hz(double cutoff, double amount) {
    double hz = amount < 0.0 ? cutoff + amount * cutoff : cutoff + amount * (FADE_RANGE_TOP_HZ - cutoff);
    if (hz < FADE_RANGE_BOTTOM_HZ) hz = FADE_RANGE_BOTTOM_HZ;
    if (hz > FADE_RANGE_TOP_HZ) hz = FADE_RANGE_TOP_HZ;
    return hz;
}

/* The cutoff the voice's running fade is at right now. A note-on sweep
 * goes from `fade_from_hz` (the Fade In start, fixed at note-on) to the
 * *live* set cutoff over Fade In Time; a note-off sweep from
 * `fade_from_hz` (wherever the cutoff was at release) to the live Fade
 * Out target over Fade Out Time -- live, so a Cutoff knob moved during
 * a held note is still followed once the fade has landed. Progress is
 * linear in time (the amp Attack knob without its tension) and the
 * sweep is geometric in Hz, i.e. equal octaves per second, which is how
 * a filter sweep is heard; a linear-Hz sweep down from 22 kHz would
 * spend most of its time inaudibly up top. */
static double fade_current_hz(const Voice *voice, const SynthPlugin *s) {
    double to = voice->fade_releasing ? fade_target_hz(s->filter_cutoff, s->filter_fade_out_amount) : s->filter_cutoff;
    double ms = voice->fade_releasing ? s->filter_fade_out_ms : s->filter_fade_in_ms;
    double progress = ms > 0.0 ? (double)voice->fade_elapsed * 1000.0 / ms : 1.0;
    if (progress > 1.0) progress = 1.0;
    return voice->fade_from_hz * pow(to / voice->fade_from_hz, progress);
}

/* `fade_current_hz`, then advances the fade by one sample. */
static double voice_fade_cutoff(Voice *voice, const SynthPlugin *s, float dt) {
    double hz = fade_current_hz(voice, s);
    voice->fade_elapsed += dt;
    return hz;
}

static clap_process_status plugin_process(const clap_plugin_t *plugin, const clap_process_t *process) {
    SynthPlugin *s = (SynthPlugin *)plugin->plugin_data;
    if (process->audio_outputs_count == 0) return CLAP_PROCESS_CONTINUE;
    float *out_l = process->audio_outputs[0].data32[0];
    float *out_r = process->audio_outputs[0].data32[1];
    uint32_t frame_count = process->frames_count;
    memset(out_l, 0, frame_count * sizeof(float));
    memset(out_r, 0, frame_count * sizeof(float));

    uint32_t n = process->in_events->size(process->in_events);
    for (uint32_t i = 0; i < n; i++) {
        const clap_event_header_t *h = process->in_events->get(process->in_events, i);
        if (h->type == CLAP_EVENT_PARAM_VALUE) {
            const clap_event_param_value_t *ev = (const clap_event_param_value_t *)h;
            apply_param(s, ev->param_id, ev->value);
        } else if (h->type == CLAP_EVENT_NOTE_ON) {
            const clap_event_note_t *ev = (const clap_event_note_t *)h;
            int idx = -1;
            for (int v = 0; v < MAX_VOICES; v++) {
                if (s->voices[v].env.stage == STAGE_IDLE) {
                    idx = v;
                    break;
                }
            }
            if (idx < 0) idx = 0;
            Voice *voice = &s->voices[idx];
            voice->note = (uint8_t)ev->key;
            voice->velocity = (float)ev->velocity;
            memset(voice->phases, 0, sizeof(voice->phases));
            memset(voice->filter_ic1eq, 0, sizeof(voice->filter_ic1eq));
            memset(voice->filter_ic2eq, 0, sizeof(voice->filter_ic2eq));
            env_trigger(&voice->env);
            voice->fade_from_hz = fade_target_hz(s->filter_cutoff, s->filter_fade_in_amount);
            voice->fade_elapsed = 0.0f;
            voice->fade_releasing = 0;
        } else if (h->type == CLAP_EVENT_NOTE_OFF) {
            const clap_event_note_t *ev = (const clap_event_note_t *)h;
            for (int v = 0; v < MAX_VOICES; v++) {
                if (s->voices[v].note == (uint8_t)ev->key && s->voices[v].env.stage != STAGE_IDLE) {
                    Voice *voice = &s->voices[v];
                    env_release(&voice->env);
                    /* The fade-out starts from wherever the cutoff is
                     * right now, mid-fade-in or not. */
                    if (!voice->fade_releasing) {
                        voice->fade_from_hz = fade_current_hz(voice, s);
                        voice->fade_elapsed = 0.0f;
                        voice->fade_releasing = 1;
                    }
                }
            }
        } else if (h->type == CLAP_EVENT_MIDI) {
            /* Raw MIDI passthrough -- the host already forwards pitch
             * bend/CC generically to any plugin that reads this event
             * type (plans/20260924.PitchBendModWheel.md); this plugin
             * didn't ask for it before now. Channel-wide state, not
             * per-voice: neither message is addressed to one note. */
            const clap_event_midi_t *ev = (const clap_event_midi_t *)h;
            uint8_t status = ev->data[0] & 0xF0;
            if (status == 0xE0) {
                /* 14-bit pitch bend, LSB then MSB, centered at 8192. */
                int raw14 = ((int)ev->data[2] << 7) | (int)ev->data[1];
                s->pitch_bend = ((double)raw14 - 8192.0) / 8192.0;
            } else if (status == 0xB0 && ev->data[1] == 1) {
                /* CC 1 specifically -- the mod wheel; any other CC
                 * number is ignored (simple, not a generic CC-learn
                 * system). */
                s->mod_wheel = (double)ev->data[2] / 127.0;
            }
        }
    }

    AdsrValues adsr = {s->attack_ms, s->attack_tension, s->hold_ms, s->decay_ms, s->decay_tension, s->sustain_v, s->release_ms, s->release_tension};
    double sr = s->sample_rate > 0.0 ? s->sample_rate : 44100.0;
    float dt = 1.0f / (float)sr;

    /* The one LFO is free-running and shared by every voice — advanced
     * exactly once per actual output sample here, in its own pass over
     * the block, rather than inside the (possibly-multi-voice) loop
     * below where it would otherwise get advanced once per *voice* per
     * sample and run too fast under polyphony. Every voice below just
     * reads this same precomputed value back out per frame. */
    uint32_t lfo_frames = frame_count > MAX_BLOCK_FRAMES ? MAX_BLOCK_FRAMES : frame_count;
    double lfo_buf[MAX_BLOCK_FRAMES];
    for (uint32_t f = 0; f < lfo_frames; f++) {
        lfo_buf[f] = sin(s->lfo_phase * 2.0 * M_PI);
        s->lfo_phase += s->lfo_rate / sr;
        if (s->lfo_phase >= 1.0) s->lfo_phase -= 1.0;
    }

    /* Coarse/Fine and Unison Voices/Detune/Width only change on a param
     * event, not per-frame or per-voice, so everything derived purely
     * from them (frequency ratios, unison pan/gain) is computed once per
     * `process()` call here rather than repeated per sample below. */
    double osc_ratio[NUM_OSC];
    int unison_n[NUM_OSC];
    double unison_gain_scale[NUM_OSC];
    /* Voice `k` of `n`: detune (cents) = Detune * (2k/(n-1) - 1), pan =
     * Width * (2k/(n-1) - 1) — spread symmetrically either side of
     * center, 0 at the middle voice for an odd `n`. A single voice (the
     * default, "unison off") always reduces to exactly the oscillator's
     * own Coarse/Fine/Pan with no detune spread and no loudness penalty. */
    double unison_ratio[NUM_OSC][MAX_UNISON];
    double unison_gain_l[NUM_OSC][MAX_UNISON];
    double unison_gain_r[NUM_OSC][MAX_UNISON];
    for (int o = 0; o < NUM_OSC; o++) {
        osc_ratio[o] = pow(2.0, (s->osc_coarse[o] + s->osc_fine[o] / 100.0) / 12.0);

        int n = (int)s->osc_unison_voices[o];
        if (n < 1) n = 1;
        if (n > MAX_UNISON) n = MAX_UNISON;
        unison_n[o] = n;
        unison_gain_scale[o] = 1.0 / sqrt((double)n);
        double detune = s->osc_unison_detune[o];
        double width = s->osc_unison_width[o];
        for (int k = 0; k < n; k++) {
            double spread = (n > 1) ? (2.0 * k / (double)(n - 1) - 1.0) : 0.0;
            double voice_cents = detune * spread;
            double voice_pan = (n > 1) ? width / 100.0 * spread : s->osc_pan[o];
            unison_ratio[o][k] = pow(2.0, voice_cents / 1200.0);
            pan_gains(voice_pan, &unison_gain_l[o][k], &unison_gain_r[o][k]);
        }
    }

    /* Cross-mod: 2 fixed slots, Osc 1 -> Osc 2 -> Osc 3 (confirmed
     * direction — Osc 1 is never a modulation *target*, Osc 3 is never a
     * *source*). `mod_type_of[o]`/`mod_amount_of[o]` is the slot feeding
     * *into* oscillator `o` (meaningless, never read, for o = 0). */
    int mod_type_into[NUM_OSC] = {MOD_OFF, (int)s->osc_mod_type[0], (int)s->osc_mod_type[1]};
    /* Each slot's own Amount knob, live-scaled by the mod wheel when
     * that slot's own toggle is on -- wheel at 0 mutes the modulation
     * regardless of the knob, wheel at max passes the knob's value
     * through unchanged. Off (the default) uses the knob as-is. */
    double mod_amount_into[NUM_OSC] = {
        0.0,
        s->osc_mod_wheel_enabled[0] >= 0.5 ? s->osc_mod_amount[0] * s->mod_wheel : s->osc_mod_amount[0],
        s->osc_mod_wheel_enabled[1] >= 0.5 ? s->osc_mod_amount[1] * s->mod_wheel : s->osc_mod_amount[1],
    };

    int filter_type = (int)s->filter_type;
    double filter_q = 0.5 + (s->filter_resonance / 100.0) * (8.0 - 0.5);
    double filter_keytrack_amt = s->filter_keytrack / 100.0;
    double lfo_filter_octaves_at_full = (s->lfo_filter_depth / 100.0) * 2.0; /* 100% -> +-2 octaves */
    double lfo_pitch_semitones_at_full = (s->lfo_pitch_depth / 100.0) * (50.0 / 100.0); /* 100% -> +-50 cents */
    double lfo_amp_depth_frac = s->lfo_amp_depth / 100.0;

    for (int v = 0; v < MAX_VOICES; v++) {
        Voice *voice = &s->voices[v];
        if (voice->env.stage == STAGE_IDLE) continue;
        double freq = note_to_freq(voice->note);
        /* Each oscillator's own base phase increment (Coarse/Fine Tune),
         * before each unison voice's own further detune and the LFO's
         * own (per-sample) vibrato — computed once per voice, not per
         * sample, same "doesn't change within this call" reasoning as
         * the tables above; vibrato is folded in per-sample below since
         * it, unlike Coarse/Fine, genuinely changes every sample. */
        double osc_dt[NUM_OSC];
        for (int o = 0; o < NUM_OSC; o++) osc_dt[o] = freq * osc_ratio[o] / sr;
        double keytrack_ratio = pow(2.0, ((double)voice->note - 60.0) / 12.0 * filter_keytrack_amt);

        for (uint32_t f = 0; f < frame_count; f++) {
            if (voice->env.stage == STAGE_IDLE) break;
            float level = env_advance(&voice->env, dt, &adsr);
            double lfo_value = f < lfo_frames ? lfo_buf[f] : 0.0;

            /* Vibrato and pitch bend: one shared ratio applied to every
             * oscillator (and every one of their unison voices) alike,
             * on top of each one's own Coarse/Fine/unison-detune ratio.
             * Combined additively in the exponent (semitones) before
             * the single pow() -- exact, since multiplying two ratios
             * is the same as adding their own semitone offsets first. */
            double vibrato_ratio = pow(2.0, (lfo_value * lfo_pitch_semitones_at_full + s->pitch_bend * PITCH_BEND_RANGE_SEMITONES) / 12.0);

            float sample_l = 0.0f;
            float sample_r = 0.0f;
            /* Raw (mono, pre-Level, pre-pan) sum of each oscillator's
             * own unison voices — the tap the *next* oscillator's cross-
             * mod slot reads, kept separate from the panned stereo mix
             * below so Phase 2's unison stereo width is untouched
             * whether or not cross-mod is even engaged (see the Phase 3
             * commit message). */
            float osc_raw[NUM_OSC];
            for (int o = 0; o < NUM_OSC; o++) {
                double lvl = s->osc_level[o];
                int n = unison_n[o];

                double phase_mod = 0.0;
                double am_rm_scale = 1.0;
                if (mod_type_into[o] == MOD_FM) {
                    phase_mod = FM_MOD_INDEX * mod_amount_into[o] * osc_raw[o - 1];
                } else if (mod_type_into[o] == MOD_AM) {
                    am_rm_scale = 1.0 + osc_raw[o - 1] * mod_amount_into[o];
                } else if (mod_type_into[o] == MOD_RM) {
                    am_rm_scale = osc_raw[o - 1] * mod_amount_into[o];
                }

                float mono_sum = 0.0f;
                for (int k = 0; k < n; k++) {
                    double voice_dt = osc_dt[o] * unison_ratio[o][k] * vibrato_ratio;
                    float raw = waveform_sample((int)s->osc_waveform[o], voice->phases[o][k] + phase_mod, voice_dt) * (float)am_rm_scale;
                    mono_sum += raw * (float)unison_gain_scale[o];
                    if (lvl > 0.0) {
                        float g = (float)lvl * (float)unison_gain_scale[o];
                        sample_l += raw * g * (float)unison_gain_l[o][k];
                        sample_r += raw * g * (float)unison_gain_r[o][k];
                    }
                    voice->phases[o][k] += voice_dt;
                }
                osc_raw[o] = mono_sum;
            }

            if (filter_type != FILTER_OFF) {
                double cutoff_hz = voice_fade_cutoff(voice, s, dt) * keytrack_ratio * pow(2.0, lfo_value * lfo_filter_octaves_at_full);
                if (cutoff_hz < 20.0) cutoff_hz = 20.0;
                if (cutoff_hz > sr * 0.49) cutoff_hz = sr * 0.49;
                sample_l = svf_process(filter_type, sample_l, cutoff_hz, filter_q, sr, &voice->filter_ic1eq[0], &voice->filter_ic2eq[0]);
                sample_r = svf_process(filter_type, sample_r, cutoff_hz, filter_q, sr, &voice->filter_ic1eq[1], &voice->filter_ic2eq[1]);
            }

            /* Tremolo: 1.0 (no change) at LFO peak, down to `1 -
             * lfo_amp_depth_frac` at LFO trough — 0 depth is always a
             * flat 1.0 regardless of LFO phase. */
            double lfo_unipolar = lfo_value * 0.5 + 0.5;
            float amp_mod = (float)(1.0 - lfo_amp_depth_frac * (1.0 - lfo_unipolar));

            float amp_l = sample_l * level * voice->velocity * amp_mod;
            float amp_r = sample_r * level * voice->velocity * amp_mod;
            out_l[f] += amp_l;
            out_r[f] += amp_r;
        }
    }

    /* -6dB output trim: summing several unison voices (or several
     * oscillators/octaves at once) clips the master bus far too easily
     * at this plugin's own raw level — the user's own explicit call for
     * more headroom, applied once here at the very end of this block's
     * generation rather than as a per-voice scale, so it's exactly
     * equivalent to trimming the finished mix. */
    const float output_trim = 0.5011872336272722f; /* 10^(-6/20) */
    for (uint32_t f = 0; f < frame_count; f++) {
        out_l[f] *= output_trim;
        out_r[f] *= output_trim;
    }

    return CLAP_PROCESS_CONTINUE;
}

static const clap_plugin_descriptor_t descriptor = {
    .clap_version = CLAP_VERSION_INIT,
    /* Deliberately unchanged from the old "TriWave" name (see this
     * file's own top-of-file doc comment) — a plugin's own id is
     * an internal, stable identifier a saved project's routing can
     * reference, not something that should move just because the
     * display name did; changing it would make this plugin silently
     * "go missing" in any project that already placed one. */
    .id = "com.slimphonic.triwave_synth",
    .name = "Slim Triadic Synth",
    .vendor = "Slimphonic",
    .url = "",
    .manual_url = "",
    .support_url = "",
    .version = "1.0.0",
    .description = "Slimphonic's built-in 3-oscillator additive synth",
    .features = (const char *[]){CLAP_PLUGIN_FEATURE_INSTRUMENT, NULL},
};

static const clap_plugin_t plugin_template = {
    .desc = &descriptor,
    .plugin_data = NULL,
    .init = plugin_init,
    .destroy = plugin_destroy,
    .activate = plugin_activate,
    .deactivate = plugin_deactivate,
    .start_processing = plugin_start_processing,
    .stop_processing = plugin_stop_processing,
    .reset = plugin_reset,
    .process = plugin_process,
    .get_extension = plugin_get_extension,
    .on_main_thread = plugin_on_main_thread,
};

static uint32_t factory_get_plugin_count(const clap_plugin_factory_t *factory) {
    (void)factory;
    return 1;
}
static const clap_plugin_descriptor_t *factory_get_plugin_descriptor(const clap_plugin_factory_t *factory, uint32_t index) {
    (void)factory;
    return index == 0 ? &descriptor : NULL;
}
static const clap_plugin_t *factory_create_plugin(const clap_plugin_factory_t *factory, const clap_host_t *host, const char *plugin_id) {
    (void)factory;
    if (strcmp(plugin_id, descriptor.id) != 0) return NULL;
    SynthPlugin *s = (SynthPlugin *)calloc(1, sizeof(SynthPlugin));
    s->plugin = plugin_template;
    s->plugin.plugin_data = s;
    s->host = host;
    s->osc_waveform[0] = s->osc_waveform[1] = s->osc_waveform[2] = WAVE_SAW;
    s->osc_level[0] = 1.0;
    s->osc_level[1] = 0.0;
    s->osc_level[2] = 0.0;
    /* Coarse/Fine/Pan all default to 0 (same pitch as written, centered)
     * — `calloc` above already zeroes them; explicit for clarity. Unison
     * defaults to a single voice (i.e. off) at each param's own default
     * detune/width, so turning voices up from 1 immediately sounds
     * right without also having to dial in a detune/width from zero. */
    for (int o = 0; o < NUM_OSC; o++) {
        s->osc_coarse[o] = 0.0;
        s->osc_fine[o] = 0.0;
        s->osc_pan[o] = 0.0;
        s->osc_unison_voices[o] = 1.0;
        s->osc_unison_detune[o] = 7.0;
        s->osc_unison_width[o] = 70.0;
    }
    /* Both cross-mod slots off by default — engaging one is an explicit
     * choice, not something a freshly loaded instance should already be
     * doing. */
    for (int m = 0; m < NUM_OSC - 1; m++) {
        s->osc_mod_type[m] = (double)MOD_OFF;
        s->osc_mod_amount[m] = 0.0;
    }
    s->attack_ms = 5.0;
    s->attack_tension = 0.0;
    s->hold_ms = 0.0;
    s->decay_ms = 150.0;
    s->decay_tension = 0.0;
    s->sustain_v = 0.7;
    s->release_ms = 200.0;
    s->release_tension = 0.0;
    /* Filter off (fully open) by default -- a freshly loaded instance
     * should sound identical to before the filter existed. */
    s->filter_type = (double)FILTER_OFF;
    s->filter_cutoff = 20000.0;
    s->filter_resonance = 0.0;
    s->filter_keytrack = 0.0;
    /* Fade amounts at 0 = no sweep; the times are nonzero so turning an
     * amount knob is immediately audible without also dialing a time. */
    s->filter_fade_in_ms = 200.0;
    s->filter_fade_in_amount = 0.0;
    s->filter_fade_out_ms = 200.0;
    s->filter_fade_out_amount = 0.0;
    s->lfo_phase = 0.0;
    s->lfo_rate = 2.0;
    s->lfo_pitch_depth = 0.0;
    s->lfo_filter_depth = 0.0;
    s->lfo_amp_depth = 0.0;
    for (clap_id id = 0; id < PARAM_COUNT; id++) {
        double value = 0.0;
        param_field(s, id, &value);
        param_mirror_store(s, id, value);
    }
    return &s->plugin;
}
static const clap_plugin_factory_t plugin_factory = {
    .get_plugin_count = factory_get_plugin_count,
    .get_plugin_descriptor = factory_get_plugin_descriptor,
    .create_plugin = factory_create_plugin,
};

static bool entry_init(const char *plugin_path) {
    (void)plugin_path;
    return true;
}
static void entry_deinit(void) {}
static const void *entry_get_factory(const char *factory_id) {
    if (strcmp(factory_id, CLAP_PLUGIN_FACTORY_ID) == 0) return &plugin_factory;
    return NULL;
}

CLAP_EXPORT const clap_plugin_entry_t clap_entry = {
    .clap_version = CLAP_VERSION_INIT,
    .init = entry_init,
    .deinit = entry_deinit,
    .get_factory = entry_get_factory,
};
