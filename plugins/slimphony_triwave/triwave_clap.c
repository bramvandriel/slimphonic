/* TriWave — Slimphony's built-in 3-oscillator synth, reborn as a real
 * CLAP instrument plugin. Originally the same DSP that used to live
 * hardcoded in src/synth.rs (naive/non-band-limited Saw/Sine/Pyramid/
 * Block oscillators, shared non-linear ADSR), ported faithfully to C —
 * see plans/A.AdditiveSynthUpgradePlan.md for the ongoing overhaul this
 * file is partway through.
 *
 * Its ADSR envelope (`Envelope`/`AdsrValues`/`env_advance`) lives in
 * `../common/adsr.h`, shared with `slimphony_sampler` — see that
 * header's own comment.
 *
 * Rebuild after editing:
 *   gcc -shared -fPIC -O2 -lm -I/path/to/clap/include -o triwave.clap triwave_clap.c
 * (`../common/adsr.h` is picked up automatically via its relative
 * `#include`, no extra `-I` needed).
 */
#include <clap/clap.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../common/adsr.h"

#define MAX_VOICES 16
#define NUM_OSC 3

/* Waveform enum values match src/synth.rs's Waveform::to_u8 exactly, so a
 * saved project's stepped-param integer means the same thing here. */
typedef enum { WAVE_SAW = 0, WAVE_SINE = 1, WAVE_PYRAMID = 2, WAVE_BLOCK = 3 } Waveform;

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
static void pan_gains(double pan, double *gain_l, double *gain_r) {
    double angle = (pan * 0.5 + 0.5) * (M_PI / 2.0);
    *gain_l = cos(angle);
    *gain_r = sin(angle);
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
} Voice;

typedef struct {
    clap_plugin_t plugin;
    const clap_host_t *host;
    Voice voices[MAX_VOICES];
    double sample_rate;

    double osc_waveform[NUM_OSC]; /* stored as a plain double per clap_param convention (stepped) */
    double osc_level[NUM_OSC];
    double osc_coarse[NUM_OSC]; /* semitones, stepped */
    double osc_fine[NUM_OSC];   /* cents */
    double osc_pan[NUM_OSC];    /* -1..+1, see `pan_gains` */
    double osc_unison_voices[NUM_OSC]; /* 1..MAX_UNISON, stepped */
    double osc_unison_detune[NUM_OSC]; /* cents, spread across voices */
    double osc_unison_width[NUM_OSC];  /* 0..100, stereo spread across voices */
    double attack_ms, attack_tension, hold_ms, decay_ms, decay_tension, sustain_v, release_ms, release_tension;
} SynthPlugin;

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
    PARAM_COUNT,
};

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
    for (int i = 0; i < MAX_VOICES; i++) memset(&s->voices[i].env, 0, sizeof(Envelope));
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
 * `params_get_info`/`params_get_value`/`apply_param` so the "3 params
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
            info->max_value = 3.0;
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
            info->max_value = 3000.0;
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
            info->max_value = 5000.0;
            info->default_value = 0.0;
            return true;
        case PARAM_DECAY:
            strncpy(info->name, "Decay", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = 0.0;
            info->max_value = 5000.0;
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
            info->max_value = 5000.0;
            info->default_value = 200.0;
            return true;
        case PARAM_RELEASE_TENSION:
            strncpy(info->name, "Release Tension", CLAP_NAME_SIZE);
            info->flags = CLAP_PARAM_IS_AUTOMATABLE;
            info->min_value = -1.0;
            info->max_value = 1.0;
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
            return false;
        }
    }
}
static bool params_get_value(const clap_plugin_t *plugin, clap_id id, double *out) {
    SynthPlugin *s = (SynthPlugin *)plugin->plugin_data;
    int osc, which;
    if (osc_tune_pan_param_info(id, &osc, &which)) {
        *out = which == 0 ? s->osc_coarse[osc] : which == 1 ? s->osc_fine[osc] : s->osc_pan[osc];
        return true;
    }
    if (osc_unison_param_info(id, &osc, &which)) {
        *out = which == 0 ? s->osc_unison_voices[osc] : which == 1 ? s->osc_unison_detune[osc] : s->osc_unison_width[osc];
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
        default: return false;
    }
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
static void apply_param(SynthPlugin *s, clap_id id, double value) {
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
    }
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
            env_trigger(&voice->env);
        } else if (h->type == CLAP_EVENT_NOTE_OFF) {
            const clap_event_note_t *ev = (const clap_event_note_t *)h;
            for (int v = 0; v < MAX_VOICES; v++) {
                if (s->voices[v].note == (uint8_t)ev->key && s->voices[v].env.stage != STAGE_IDLE) {
                    env_release(&s->voices[v].env);
                }
            }
        }
    }

    AdsrValues adsr = {s->attack_ms, s->attack_tension, s->hold_ms, s->decay_ms, s->decay_tension, s->sustain_v, s->release_ms, s->release_tension};
    float dt = 1.0f / (float)(s->sample_rate > 0.0 ? s->sample_rate : 44100.0);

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

    for (int v = 0; v < MAX_VOICES; v++) {
        Voice *voice = &s->voices[v];
        if (voice->env.stage == STAGE_IDLE) continue;
        double sr = s->sample_rate > 0.0 ? s->sample_rate : 44100.0;
        double freq = note_to_freq(voice->note);
        /* Each oscillator's own base phase increment (Coarse/Fine Tune),
         * before each unison voice's own further detune — computed once
         * per voice, not per sample, same "doesn't change within this
         * call" reasoning as the tables above. */
        double osc_dt[NUM_OSC];
        for (int o = 0; o < NUM_OSC; o++) osc_dt[o] = freq * osc_ratio[o] / sr;
        for (uint32_t f = 0; f < frame_count; f++) {
            if (voice->env.stage == STAGE_IDLE) break;
            float level = env_advance(&voice->env, dt, &adsr);

            float sample_l = 0.0f;
            float sample_r = 0.0f;
            for (int o = 0; o < NUM_OSC; o++) {
                double lvl = s->osc_level[o];
                int n = unison_n[o];
                for (int k = 0; k < n; k++) {
                    double voice_dt = osc_dt[o] * unison_ratio[o][k];
                    if (lvl > 0.0) {
                        float raw = waveform_sample((int)s->osc_waveform[o], voice->phases[o][k], voice_dt);
                        float g = (float)lvl * (float)unison_gain_scale[o];
                        sample_l += raw * g * (float)unison_gain_l[o][k];
                        sample_r += raw * g * (float)unison_gain_r[o][k];
                    }
                    voice->phases[o][k] += voice_dt;
                }
            }

            float amp_l = sample_l * level * voice->velocity;
            float amp_r = sample_r * level * voice->velocity;
            out_l[f] += amp_l;
            out_r[f] += amp_r;
        }
    }

    return CLAP_PROCESS_CONTINUE;
}

static const clap_plugin_descriptor_t descriptor = {
    .clap_version = CLAP_VERSION_INIT,
    .id = "com.slimphony.triwave_synth",
    .name = "TriWave",
    .vendor = "Slimphony",
    .url = "",
    .manual_url = "",
    .support_url = "",
    .version = "1.0.0",
    .description = "Slimphony's built-in 3-oscillator additive synth",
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
    s->attack_ms = 5.0;
    s->attack_tension = 0.0;
    s->hold_ms = 0.0;
    s->decay_ms = 150.0;
    s->decay_tension = 0.0;
    s->sustain_v = 0.7;
    s->release_ms = 200.0;
    s->release_tension = 0.0;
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
