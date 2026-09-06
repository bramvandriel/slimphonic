/* minimal DAW's built-in 3-oscillator additive synth, reborn as a real
 * CLAP instrument plugin — the same DSP that used to live hardcoded in
 * src/synth.rs (naive/non-band-limited Saw/Sine/Pyramid/Block
 * oscillators, shared non-linear ADSR), ported faithfully to C.
 *
 * Rebuild after editing:
 *   gcc -shared -fPIC -O2 -lm -I/path/to/clap/include -o synth.clap synth_clap.c
 */
#include <clap/clap.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define MAX_VOICES 16
#define NUM_OSC 3

/* --- non-linear ADSR, identical math to instrument.rs::envelope_curve /
 * Envelope::advance (see sampler_clap.c for the fuller comment) --- */
typedef enum { STAGE_IDLE, STAGE_ATTACK, STAGE_HOLD, STAGE_DECAY, STAGE_SUSTAIN, STAGE_RELEASE } EnvStage;
typedef struct {
    EnvStage stage;
    float elapsed;
    float level;
    float release_start_level;
} Envelope;
typedef struct {
    double attack_ms, attack_tension, hold_ms, decay_ms, decay_tension, sustain, release_ms, release_tension;
} AdsrValues;

static float envelope_curve(float t, float tension) {
    float tt = t < 0.0f ? 0.0f : (t > 1.0f ? 1.0f : t);
    float tens = tension < -1.0f ? -1.0f : (tension > 1.0f ? 1.0f : tension);
    return powf(tt, powf(2.0f, tens * 3.0f));
}
static void env_trigger(Envelope *e) {
    e->stage = STAGE_ATTACK;
    e->elapsed = 0.0f;
}
static void env_release(Envelope *e) {
    if (e->stage != STAGE_IDLE) {
        e->release_start_level = e->level;
        e->stage = STAGE_RELEASE;
        e->elapsed = 0.0f;
    }
}
static float env_advance(Envelope *e, float dt, const AdsrValues *a) {
    switch (e->stage) {
        case STAGE_IDLE:
            e->level = 0.0f;
            break;
        case STAGE_ATTACK: {
            float attack_s = (float)(a->attack_ms / 1000.0);
            if (attack_s < 0.001f) attack_s = 0.001f;
            e->elapsed += dt;
            float t = e->elapsed / attack_s;
            if (t > 1.0f) t = 1.0f;
            e->level = envelope_curve(t, (float)a->attack_tension);
            if (e->elapsed >= attack_s) {
                e->stage = STAGE_HOLD;
                e->elapsed = 0.0f;
            }
            break;
        }
        case STAGE_HOLD: {
            /* A flat plateau at full level for hold_ms before decay
             * starts -- zero by default, in which case this stage passes
             * through in well under a sample's worth of time. */
            float hold_s = (float)(a->hold_ms / 1000.0);
            e->level = 1.0f;
            e->elapsed += dt;
            if (e->elapsed >= hold_s) {
                e->stage = STAGE_DECAY;
                e->elapsed = 0.0f;
            }
            break;
        }
        case STAGE_DECAY: {
            float decay_s = (float)(a->decay_ms / 1000.0);
            if (decay_s < 0.001f) decay_s = 0.001f;
            float sustain = (float)a->sustain;
            if (sustain < 0.0f) sustain = 0.0f;
            if (sustain > 1.0f) sustain = 1.0f;
            e->elapsed += dt;
            float t = e->elapsed / decay_s;
            if (t > 1.0f) t = 1.0f;
            float shaped = envelope_curve(t, (float)a->decay_tension);
            e->level = 1.0f - shaped * (1.0f - sustain);
            if (e->elapsed >= decay_s) {
                e->stage = STAGE_SUSTAIN;
                e->elapsed = 0.0f;
            }
            break;
        }
        case STAGE_SUSTAIN: {
            float sustain = (float)a->sustain;
            e->level = sustain < 0.0f ? 0.0f : (sustain > 1.0f ? 1.0f : sustain);
            break;
        }
        case STAGE_RELEASE: {
            float release_s = (float)(a->release_ms / 1000.0);
            if (release_s < 0.001f) release_s = 0.001f;
            e->elapsed += dt;
            float t = e->elapsed / release_s;
            if (t > 1.0f) t = 1.0f;
            float shaped = envelope_curve(t, (float)a->release_tension);
            e->level = e->release_start_level * (1.0f - shaped);
            if (e->elapsed >= release_s) {
                e->stage = STAGE_IDLE;
                e->level = 0.0f;
            }
            break;
        }
    }
    return e->level;
}

/* Waveform enum values match src/synth.rs's Waveform::to_u8 exactly, so a
 * saved project's stepped-param integer means the same thing here. */
typedef enum { WAVE_SAW = 0, WAVE_SINE = 1, WAVE_PYRAMID = 2, WAVE_BLOCK = 3 } Waveform;

static float waveform_sample(int waveform, double phase) {
    double p = fmod(phase, 1.0);
    if (p < 0.0) p += 1.0;
    switch (waveform) {
        case WAVE_SINE:
            return (float)sin(p * 2.0 * M_PI);
        case WAVE_PYRAMID: {
            double t = p < 0.5 ? p * 2.0 : 2.0 - p * 2.0;
            return (float)(t * 2.0 - 1.0);
        }
        case WAVE_BLOCK:
            return p < 0.5 ? 1.0f : -1.0f;
        case WAVE_SAW:
        default:
            return (float)(2.0 * p - 1.0);
    }
}

static double note_to_freq(int note) { return 440.0 * pow(2.0, (note - 69) / 12.0); }

typedef struct {
    uint8_t note;
    float velocity;
    double phases[NUM_OSC];
    Envelope env;
} Voice;

typedef struct {
    clap_plugin_t plugin;
    const clap_host_t *host;
    Voice voices[MAX_VOICES];
    double sample_rate;

    double osc_waveform[NUM_OSC]; /* stored as a plain double per clap_param convention (stepped) */
    double osc_level[NUM_OSC];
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
        default:
            return false;
    }
}
static bool params_get_value(const clap_plugin_t *plugin, clap_id id, double *out) {
    SynthPlugin *s = (SynthPlugin *)plugin->plugin_data;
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
            voice->phases[0] = voice->phases[1] = voice->phases[2] = 0.0;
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

    for (int v = 0; v < MAX_VOICES; v++) {
        Voice *voice = &s->voices[v];
        if (voice->env.stage == STAGE_IDLE) continue;
        double freq = note_to_freq(voice->note);
        for (uint32_t f = 0; f < frame_count; f++) {
            if (voice->env.stage == STAGE_IDLE) break;
            float level = env_advance(&voice->env, dt, &adsr);

            float sample = 0.0f;
            for (int o = 0; o < NUM_OSC; o++) {
                double lvl = s->osc_level[o];
                if (lvl > 0.0) {
                    sample += waveform_sample((int)s->osc_waveform[o], voice->phases[o]) * (float)lvl;
                }
                voice->phases[o] += freq / (s->sample_rate > 0.0 ? s->sample_rate : 44100.0);
            }

            float amp = sample * level * voice->velocity;
            out_l[f] += amp;
            out_r[f] += amp;
        }
    }

    return CLAP_PROCESS_CONTINUE;
}

static const clap_plugin_descriptor_t descriptor = {
    .clap_version = CLAP_VERSION_INIT,
    .id = "com.minimaldaw.additive_synth",
    .name = "Additive Synth",
    .vendor = "minimal DAW",
    .url = "",
    .manual_url = "",
    .support_url = "",
    .version = "1.0.0",
    .description = "minimal DAW's built-in 3-oscillator additive synth",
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
