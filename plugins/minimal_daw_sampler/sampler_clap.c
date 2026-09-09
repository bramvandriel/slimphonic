/* minimal DAW's built-in Sampler, reborn as a real CLAP instrument plugin —
 * this is the same DSP that used to live hardcoded in src/sampler.rs
 * (16-voice polyphonic, pitch-shifted one-shot playback via linear
 * interpolation, root note C5/72, non-linear ADSR via a power-curve
 * tension), ported faithfully to C so it can be hosted the exact same way
 * as any third-party CLAP plugin — no special-cased instrument code left
 * in the DAW itself.
 *
 * The loaded sample is delivered via the standard `clap.state` extension
 * rather than a custom mechanism: the host calls `state->load()` with a
 * small private blob format (frame count, then interleaved stereo f32
 * samples) whenever a `.wav` is dropped on the channel or a project
 * loads. `state->save()` mirrors it back out, though the host doesn't
 * currently call it (it keeps its own `samples/` copy and reloads from
 * there instead).
 *
 * Its ADSR envelope (`Envelope`/`AdsrValues`/`env_advance`) lives in
 * `../common/adsr.h`, shared with `minimal_daw_synth` — see that header's
 * own comment.
 *
 * Rebuild after editing:
 *   gcc -shared -fPIC -O2 -lm -I/path/to/clap/include -o sampler.clap sampler_clap.c
 * (the official CLAP headers are all that's needed to include; no library
 * to link against beyond libm — `../common/adsr.h` is picked up
 * automatically via its relative `#include`, no extra `-I` needed).
 */
#include <clap/clap.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../common/adsr.h"

#define MAX_VOICES 16
#define ROOT_NOTE 72 /* C5, matching the DAW's "C4 = middle C = 60" convention */

typedef struct {
    uint8_t note;
    float velocity;
    double phase;
    double rate;
    Envelope env;
} Voice;

typedef struct {
    clap_plugin_t plugin;
    const clap_host_t *host;
    Voice voices[MAX_VOICES];

    float *sample; /* interleaved stereo, owned, malloc'd */
    uint32_t sample_frames;
    double sample_rate; /* set once in activate(); process() doesn't receive it directly */

    /* Param storage — connect_port-style: the host writes directly into
     * these via CLAP_EVENT_PARAM_VALUE, we just read the latest value. */
    double attack_ms, attack_tension, hold_ms, decay_ms, decay_tension, sustain_v, release_ms, release_tension;
    /* Fraction (0..1) of the loaded sample's own length that the *next*
     * note-on should start playback from — set by the host right before
     * a note-on event for a sample clip that's trimmed and/or being
     * caught up on mid-playback (see minimal_daw's `audio.rs`, which
     * sets this via `ClapInstrument::set_param_by_name("Start Offset",
     * ...)`), left at 0 for an ordinary note-on. Read once, at the
     * moment of note-on, into that voice's own phase — later changes
     * don't retroactively move a voice already playing. */
    double start_offset;
} SamplerPlugin;

enum {
    PARAM_ATTACK = 0,
    PARAM_ATTACK_TENSION,
    PARAM_HOLD,
    PARAM_DECAY,
    PARAM_DECAY_TENSION,
    PARAM_SUSTAIN,
    PARAM_RELEASE,
    PARAM_RELEASE_TENSION,
    /* Appended at the end deliberately — every param's `id` is just its
     * index (see `params_get_info`), so inserting anywhere earlier would
     * renumber every param after it. minimal_daw itself round-trips
     * saved projects by param *name*, not id, so this host in particular
     * wouldn't break either way — but keeping ids stable is still the
     * generally-expected CLAP convention (a real host might automate by
     * id), and it costs nothing to just append here. */
    PARAM_START_OFFSET,
    PARAM_COUNT,
};

static double note_to_rate(int note, int root_note) { return pow(2.0, (note - root_note) / 12.0); }

static bool plugin_init(const clap_plugin_t *plugin) {
    (void)plugin;
    return true;
}
static void plugin_destroy(const clap_plugin_t *plugin) {
    SamplerPlugin *s = (SamplerPlugin *)plugin->plugin_data;
    free(s->sample);
    free(s);
}
static bool plugin_activate(const clap_plugin_t *plugin, double sr, uint32_t minf, uint32_t maxf) {
    SamplerPlugin *s = (SamplerPlugin *)plugin->plugin_data;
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
    SamplerPlugin *s = (SamplerPlugin *)plugin->plugin_data;
    for (int i = 0; i < MAX_VOICES; i++) {
        memset(&s->voices[i].env, 0, sizeof(Envelope));
    }
}

/* --- clap.audio-ports: one stereo output, no input --- */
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

/* --- clap.note-ports: one note input --- */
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

/* --- clap.params --- */
static uint32_t params_count(const clap_plugin_t *plugin) {
    (void)plugin;
    return PARAM_COUNT;
}
static bool params_get_info(const clap_plugin_t *plugin, uint32_t index, clap_param_info_t *info) {
    (void)plugin;
    memset(info, 0, sizeof(*info));
    info->flags = CLAP_PARAM_IS_AUTOMATABLE;
    info->id = index;
    switch (index) {
        case PARAM_ATTACK:
            strncpy(info->name, "Attack", CLAP_NAME_SIZE);
            info->min_value = 0.0;
            info->max_value = 3000.0;
            info->default_value = 5.0;
            return true;
        case PARAM_ATTACK_TENSION:
            strncpy(info->name, "Attack Tension", CLAP_NAME_SIZE);
            info->min_value = -1.0;
            info->max_value = 1.0;
            info->default_value = 0.0;
            return true;
        case PARAM_HOLD:
            strncpy(info->name, "Hold", CLAP_NAME_SIZE);
            info->min_value = 0.0;
            info->max_value = 5000.0;
            info->default_value = 0.0;
            return true;
        case PARAM_DECAY:
            strncpy(info->name, "Decay", CLAP_NAME_SIZE);
            info->min_value = 0.0;
            info->max_value = 5000.0;
            info->default_value = 150.0;
            return true;
        case PARAM_DECAY_TENSION:
            strncpy(info->name, "Decay Tension", CLAP_NAME_SIZE);
            info->min_value = -1.0;
            info->max_value = 1.0;
            info->default_value = 0.0;
            return true;
        case PARAM_SUSTAIN:
            strncpy(info->name, "Sustain", CLAP_NAME_SIZE);
            info->min_value = 0.0;
            info->max_value = 1.0;
            info->default_value = 0.7;
            return true;
        case PARAM_RELEASE:
            strncpy(info->name, "Release", CLAP_NAME_SIZE);
            info->min_value = 0.0;
            info->max_value = 5000.0;
            info->default_value = 200.0;
            return true;
        case PARAM_RELEASE_TENSION:
            strncpy(info->name, "Release Tension", CLAP_NAME_SIZE);
            info->min_value = -1.0;
            info->max_value = 1.0;
            info->default_value = 0.0;
            return true;
        case PARAM_START_OFFSET:
            strncpy(info->name, "Start Offset", CLAP_NAME_SIZE);
            info->min_value = 0.0;
            info->max_value = 1.0;
            info->default_value = 0.0;
            return true;
        default:
            return false;
    }
}
static bool params_get_value(const clap_plugin_t *plugin, clap_id id, double *out) {
    SamplerPlugin *s = (SamplerPlugin *)plugin->plugin_data;
    switch (id) {
        case PARAM_ATTACK: *out = s->attack_ms; return true;
        case PARAM_ATTACK_TENSION: *out = s->attack_tension; return true;
        case PARAM_HOLD: *out = s->hold_ms; return true;
        case PARAM_DECAY: *out = s->decay_ms; return true;
        case PARAM_DECAY_TENSION: *out = s->decay_tension; return true;
        case PARAM_SUSTAIN: *out = s->sustain_v; return true;
        case PARAM_RELEASE: *out = s->release_ms; return true;
        case PARAM_RELEASE_TENSION: *out = s->release_tension; return true;
        case PARAM_START_OFFSET: *out = s->start_offset; return true;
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
static void apply_param(SamplerPlugin *s, clap_id id, double value) {
    switch (id) {
        case PARAM_ATTACK: s->attack_ms = value; break;
        case PARAM_ATTACK_TENSION: s->attack_tension = value; break;
        case PARAM_HOLD: s->hold_ms = value; break;
        case PARAM_DECAY: s->decay_ms = value; break;
        case PARAM_DECAY_TENSION: s->decay_tension = value; break;
        case PARAM_SUSTAIN: s->sustain_v = value; break;
        case PARAM_RELEASE: s->release_ms = value; break;
        case PARAM_RELEASE_TENSION: s->release_tension = value; break;
        case PARAM_START_OFFSET: s->start_offset = value; break;
    }
}
static void params_flush(const clap_plugin_t *plugin, const clap_input_events_t *in, const clap_output_events_t *out) {
    (void)out;
    SamplerPlugin *s = (SamplerPlugin *)plugin->plugin_data;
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

/* --- clap.state: load/save the sample as a small private blob:
 * [uint32_t frame_count][frame_count * 2 float32, interleaved L/R] --- */
static bool state_save(const clap_plugin_t *plugin, const clap_ostream_t *stream) {
    SamplerPlugin *s = (SamplerPlugin *)plugin->plugin_data;
    uint32_t frames = s->sample ? s->sample_frames : 0;
    if (stream->write(stream, &frames, sizeof(frames)) != (int64_t)sizeof(frames)) return false;
    if (frames == 0) return true;
    uint64_t total = (uint64_t)frames * 2 * sizeof(float);
    uint64_t written = 0;
    const char *bytes = (const char *)s->sample;
    while (written < total) {
        int64_t n = stream->write(stream, bytes + written, total - written);
        if (n <= 0) return false;
        written += (uint64_t)n;
    }
    return true;
}
static bool read_exact(const clap_istream_t *stream, void *buf, uint64_t size) {
    uint64_t got = 0;
    char *bytes = (char *)buf;
    while (got < size) {
        int64_t n = stream->read(stream, bytes + got, size - got);
        if (n <= 0) return false;
        got += (uint64_t)n;
    }
    return true;
}
static bool state_load(const clap_plugin_t *plugin, const clap_istream_t *stream) {
    SamplerPlugin *s = (SamplerPlugin *)plugin->plugin_data;
    uint32_t frames = 0;
    if (!read_exact(stream, &frames, sizeof(frames))) return false;
    free(s->sample);
    s->sample = NULL;
    s->sample_frames = 0;
    if (frames == 0) return true;
    size_t total = (size_t)frames * 2 * sizeof(float);
    float *buf = (float *)malloc(total);
    if (!buf) return false;
    if (!read_exact(stream, buf, total)) {
        free(buf);
        return false;
    }
    s->sample = buf;
    s->sample_frames = frames;
    return true;
}
static const clap_plugin_state_t state_ext = {.save = state_save, .load = state_load};

static const void *plugin_get_extension(const clap_plugin_t *plugin, const char *id) {
    (void)plugin;
    if (strcmp(id, CLAP_EXT_AUDIO_PORTS) == 0) return &audio_ports_ext;
    if (strcmp(id, CLAP_EXT_NOTE_PORTS) == 0) return &note_ports_ext;
    if (strcmp(id, CLAP_EXT_PARAMS) == 0) return &params_ext;
    if (strcmp(id, CLAP_EXT_STATE) == 0) return &state_ext;
    return NULL;
}
static void plugin_on_main_thread(const clap_plugin_t *plugin) { (void)plugin; }

static clap_process_status plugin_process(const clap_plugin_t *plugin, const clap_process_t *process) {
    SamplerPlugin *s = (SamplerPlugin *)plugin->plugin_data;
    if (process->audio_outputs_count == 0) return CLAP_PROCESS_CONTINUE;
    float *out_l = process->audio_outputs[0].data32[0];
    float *out_r = process->audio_outputs[0].data32[1];
    uint32_t frame_count = process->frames_count;
    memset(out_l, 0, frame_count * sizeof(float));
    memset(out_r, 0, frame_count * sizeof(float));

    /* Apply param/note events. Every event carries time==0 (this host only
     * triggers at block granularity), so simple in-order application is
     * fine — a sample-accurate host would need to split the block at each
     * event's `time` instead. */
    uint32_t n = process->in_events->size(process->in_events);
    for (uint32_t i = 0; i < n; i++) {
        const clap_event_header_t *h = process->in_events->get(process->in_events, i);
        if (h->type == CLAP_EVENT_PARAM_VALUE) {
            const clap_event_param_value_t *ev = (const clap_event_param_value_t *)h;
            apply_param(s, ev->param_id, ev->value);
        } else if (h->type == CLAP_EVENT_NOTE_ON) {
            const clap_event_note_t *ev = (const clap_event_note_t *)h;
            /* Steal voice 0 if nothing is idle — same policy as the
             * original Rust sampler. */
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
            /* `start_offset` (0..1, see its own field comment) lets a
             * sample-clip playback trigger start partway into the
             * sample instead of always at frame 0 — the host sets it via
             * a param-value event immediately before this note-on and
             * resets it to 0 for an ordinary trigger. Clamped defensively
             * even though the host's own param range is already 0..1. */
            double off = s->start_offset;
            if (off < 0.0) off = 0.0;
            if (off > 1.0) off = 1.0;
            voice->phase = off * (double)s->sample_frames;
            voice->rate = note_to_rate(ev->key, ROOT_NOTE);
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
        if (!s->sample || s->sample_frames == 0) {
            voice->env.stage = STAGE_IDLE;
            continue;
        }
        for (uint32_t f = 0; f < frame_count; f++) {
            if (voice->env.stage == STAGE_IDLE) break;
            float level = env_advance(&voice->env, dt, &adsr);

            uint32_t idx0 = (uint32_t)voice->phase;
            if (idx0 + 1 >= s->sample_frames) {
                voice->env.stage = STAGE_IDLE;
                break;
            }
            uint32_t idx1 = idx0 + 1;
            float frac = (float)(voice->phase - (double)idx0);
            float l0 = s->sample[idx0 * 2];
            float r0 = s->sample[idx0 * 2 + 1];
            float l1 = s->sample[idx1 * 2];
            float r1 = s->sample[idx1 * 2 + 1];
            float l = l0 + (l1 - l0) * frac;
            float r = r0 + (r1 - r0) * frac;

            float amp = level * voice->velocity;
            out_l[f] += l * amp;
            out_r[f] += r * amp;

            voice->phase += voice->rate;
        }
    }

    return CLAP_PROCESS_CONTINUE;
}

static const clap_plugin_descriptor_t descriptor = {
    .clap_version = CLAP_VERSION_INIT,
    .id = "com.minimaldaw.sampler",
    .name = "Sampler",
    .vendor = "minimal DAW",
    .url = "",
    .manual_url = "",
    .support_url = "",
    .version = "1.0.0",
    .description = "minimal DAW's built-in one-shot sampler",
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
    SamplerPlugin *s = (SamplerPlugin *)calloc(1, sizeof(SamplerPlugin));
    s->plugin = plugin_template;
    s->plugin.plugin_data = s;
    s->host = host;
    s->attack_ms = 5.0;
    s->attack_tension = 0.0;
    s->hold_ms = 0.0;
    s->decay_ms = 150.0;
    s->decay_tension = 0.0;
    s->sustain_v = 0.7;
    s->release_ms = 200.0;
    s->release_tension = 0.0;
    s->start_offset = 0.0; /* `calloc` above already zeroes this; explicit for clarity */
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
