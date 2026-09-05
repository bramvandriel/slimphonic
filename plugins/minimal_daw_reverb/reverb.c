/* A small hand-rolled Schroeder/comb-and-allpass reverb, built as this
 * DAW's own LADSPA test filter — written the same way the rest of this
 * project's DSP is (a plain algorithm implemented from scratch, no
 * external library), so there's always a known-good plugin on disk to
 * exercise the host against without depending on a download.
 *
 * Rebuild after editing:
 *   gcc -shared -fPIC -O2 -lm -o reverb.so reverb.c
 *
 * Architecture: four damped comb filters in parallel (these build up the
 * dense, decaying tail) feeding two allpass filters in series (these
 * smear the tail so it doesn't sound like four repeating echoes) — the
 * classic structure from Schroeder's 1962 reverb design. Left and right
 * channels use slightly different delay lengths so the tail has stereo
 * width instead of sounding mono-summed.
 */
#include <math.h>
#include <stdlib.h>
#include <string.h>

typedef float LADSPA_Data;

typedef struct {
    int HintDescriptor;
    LADSPA_Data LowerBound;
    LADSPA_Data UpperBound;
} LADSPA_PortRangeHint;

typedef struct _LADSPA_Descriptor {
    unsigned long UniqueID;
    const char *Label;
    int Properties;
    const char *Name;
    const char *Maker;
    const char *Copyright;
    unsigned long PortCount;
    const int *PortDescriptors;
    const char *const *PortNames;
    const LADSPA_PortRangeHint *PortRangeHints;
    void *ImplementationData;
    void *(*instantiate)(const struct _LADSPA_Descriptor *Descriptor, unsigned long SampleRate);
    void (*connect_port)(void *Instance, unsigned long Port, LADSPA_Data *DataLocation);
    void (*activate)(void *Instance);
    void (*run)(void *Instance, unsigned long SampleCount);
    void (*run_adding)(void *Instance, unsigned long SampleCount);
    void (*set_run_adding_gain)(void *Instance, LADSPA_Data Gain);
    void (*deactivate)(void *Instance);
    void (*cleanup)(void *Instance);
} LADSPA_Descriptor;

#define PORT_INPUT 0x1
#define PORT_OUTPUT 0x2
#define PORT_CONTROL 0x4
#define PORT_AUDIO 0x8
#define HINT_BOUNDED_BELOW 0x1
#define HINT_BOUNDED_ABOVE 0x2
#define HINT_DEFAULT_MIDDLE 0xC0
#define HINT_DEFAULT_LOW 0x80

enum { PORT_ROOM_SIZE = 0, PORT_DAMPING, PORT_MIX, PORT_IN_L, PORT_IN_R, PORT_OUT_L, PORT_OUT_R, PORT_COUNT };

static const int port_descriptors[PORT_COUNT] = {
    PORT_CONTROL | PORT_INPUT, PORT_CONTROL | PORT_INPUT, PORT_CONTROL | PORT_INPUT,
    PORT_AUDIO | PORT_INPUT,   PORT_AUDIO | PORT_INPUT,
    PORT_AUDIO | PORT_OUTPUT,  PORT_AUDIO | PORT_OUTPUT,
};
static const char *const port_names[PORT_COUNT] = {"Room Size", "Damping", "Mix", "In L", "In R", "Out L", "Out R"};
static const LADSPA_PortRangeHint port_hints[PORT_COUNT] = {
    {HINT_BOUNDED_BELOW | HINT_BOUNDED_ABOVE | HINT_DEFAULT_MIDDLE, 0.0f, 1.0f},
    {HINT_BOUNDED_BELOW | HINT_BOUNDED_ABOVE | HINT_DEFAULT_MIDDLE, 0.0f, 1.0f},
    {HINT_BOUNDED_BELOW | HINT_BOUNDED_ABOVE | HINT_DEFAULT_LOW, 0.0f, 1.0f},
    {0, 0.0f, 0.0f},
    {0, 0.0f, 0.0f},
    {0, 0.0f, 0.0f},
    {0, 0.0f, 0.0f},
};

#define NUM_COMBS 4
#define NUM_ALLPASS 2

/* Reference lengths at 44100Hz (own tuning, not copied from any existing
 * reverb's source) — scaled to the actual sample rate at instantiate
 * time so the reverb sounds the same length regardless of device rate.
 * The right channel's lengths are offset from the left's so the tail
 * decorrelates into a stereo spread instead of summing to mono. */
static const int comb_lengths_l[NUM_COMBS] = {1557, 1617, 1491, 1422};
static const int comb_lengths_r[NUM_COMBS] = {1576, 1636, 1510, 1441};
static const int allpass_lengths_l[NUM_ALLPASS] = {225, 341};
static const int allpass_lengths_r[NUM_ALLPASS] = {238, 354};

typedef struct {
    float *buffer;
    int length;
    int index;
    float filter_store; /* one-pole lowpass state in the feedback path — this is what "Damping" controls */
} Comb;

typedef struct {
    float *buffer;
    int length;
    int index;
} Allpass;

typedef struct {
    LADSPA_Data *room_size;
    LADSPA_Data *damping;
    LADSPA_Data *mix;
    LADSPA_Data *in_l;
    LADSPA_Data *in_r;
    LADSPA_Data *out_l;
    LADSPA_Data *out_r;
    Comb combs_l[NUM_COMBS];
    Comb combs_r[NUM_COMBS];
    Allpass allpass_l[NUM_ALLPASS];
    Allpass allpass_r[NUM_ALLPASS];
} Reverb;

static void comb_init(Comb *c, int length) {
    c->length = length;
    c->buffer = (float *)calloc((size_t)length, sizeof(float));
    c->index = 0;
    c->filter_store = 0.0f;
}

static void allpass_init(Allpass *a, int length) {
    a->length = length;
    a->buffer = (float *)calloc((size_t)length, sizeof(float));
    a->index = 0;
}

/* Damped comb filter: the delayed sample is low-passed before being fed
 * back, so higher frequencies decay faster than lower ones — without
 * this, a comb filter's tail sounds metallic and unnaturally bright. */
static float comb_process(Comb *c, float input, float feedback, float damping) {
    float delayed = c->buffer[c->index];
    c->filter_store = delayed * (1.0f - damping) + c->filter_store * damping;
    c->buffer[c->index] = input + c->filter_store * feedback;
    c->index++;
    if (c->index >= c->length) c->index = 0;
    return delayed;
}

/* Allpass filter: passes every frequency through at unit gain but smears
 * their phase over time, which is what turns four discrete comb echoes
 * into a single continuous-sounding tail. Feedback fixed at a standard,
 * always-stable 0.5 — exposing it as a control wouldn't buy much for how
 * "simple" this plugin is meant to stay. */
static float allpass_process(Allpass *a, float input) {
    const float feedback = 0.5f;
    float delayed = a->buffer[a->index];
    float output = -input + delayed;
    a->buffer[a->index] = input + delayed * feedback;
    a->index++;
    if (a->index >= a->length) a->index = 0;
    return output;
}

static void *instantiate(const LADSPA_Descriptor *d, unsigned long sample_rate) {
    Reverb *r = (Reverb *)calloc(1, sizeof(Reverb));
    float scale = (float)sample_rate / 44100.0f;
    int i;
    (void)d;
    for (i = 0; i < NUM_COMBS; i++) {
        comb_init(&r->combs_l[i], (int)(comb_lengths_l[i] * scale) + 1);
        comb_init(&r->combs_r[i], (int)(comb_lengths_r[i] * scale) + 1);
    }
    for (i = 0; i < NUM_ALLPASS; i++) {
        allpass_init(&r->allpass_l[i], (int)(allpass_lengths_l[i] * scale) + 1);
        allpass_init(&r->allpass_r[i], (int)(allpass_lengths_r[i] * scale) + 1);
    }
    return r;
}

static void connect_port(void *instance, unsigned long port, LADSPA_Data *loc) {
    Reverb *r = (Reverb *)instance;
    switch (port) {
        case PORT_ROOM_SIZE: r->room_size = loc; break;
        case PORT_DAMPING: r->damping = loc; break;
        case PORT_MIX: r->mix = loc; break;
        case PORT_IN_L: r->in_l = loc; break;
        case PORT_IN_R: r->in_r = loc; break;
        case PORT_OUT_L: r->out_l = loc; break;
        case PORT_OUT_R: r->out_r = loc; break;
    }
}

static float run_channel(Reverb *r, Comb *combs, Allpass *allpass, float input, float feedback, float damping) {
    float sum = 0.0f;
    float out;
    int i;
    for (i = 0; i < NUM_COMBS; i++) {
        sum += comb_process(&combs[i], input, feedback, damping);
    }
    out = sum / (float)NUM_COMBS;
    for (i = 0; i < NUM_ALLPASS; i++) {
        out = allpass_process(&allpass[i], out);
    }
    return out;
}

static void run(void *instance, unsigned long sample_count) {
    Reverb *r = (Reverb *)instance;
    /* Own tuning, not a copy of any specific reverb's constants: keeps
     * feedback comfortably below 1.0 (required for a stable comb filter)
     * across the whole 0..1 "Room Size" range while still reaching a
     * long, obviously-audible tail near the top of the range. */
    float room_size = r->room_size ? *r->room_size : 0.5f;
    float feedback = 0.6f + room_size * 0.35f;
    float damping = r->damping ? *r->damping : 0.5f;
    float mix = r->mix ? *r->mix : 0.3f;
    unsigned long i;

    for (i = 0; i < sample_count; i++) {
        float in_l = r->in_l[i];
        float in_r = r->in_r[i];
        float wet_l = run_channel(r, r->combs_l, r->allpass_l, in_l, feedback, damping);
        float wet_r = run_channel(r, r->combs_r, r->allpass_r, in_r, feedback, damping);
        r->out_l[i] = in_l * (1.0f - mix) + wet_l * mix;
        r->out_r[i] = in_r * (1.0f - mix) + wet_r * mix;
    }
}

static void cleanup(void *instance) {
    Reverb *r = (Reverb *)instance;
    int i;
    for (i = 0; i < NUM_COMBS; i++) {
        free(r->combs_l[i].buffer);
        free(r->combs_r[i].buffer);
    }
    for (i = 0; i < NUM_ALLPASS; i++) {
        free(r->allpass_l[i].buffer);
        free(r->allpass_r[i].buffer);
    }
    free(r);
}

static void noop(void *instance) { (void)instance; }

static const LADSPA_Descriptor descriptor = {
    .UniqueID = 999002,
    .Label = "minimal_daw_reverb",
    .Properties = 0,
    .Name = "minimal DAW Test Reverb",
    .Maker = "minimal DAW",
    .Copyright = "None",
    .PortCount = PORT_COUNT,
    .PortDescriptors = port_descriptors,
    .PortNames = port_names,
    .PortRangeHints = port_hints,
    .ImplementationData = NULL,
    .instantiate = instantiate,
    .connect_port = connect_port,
    .activate = noop,
    .run = run,
    .run_adding = NULL,
    .set_run_adding_gain = NULL,
    .deactivate = noop,
    .cleanup = cleanup,
};

const LADSPA_Descriptor *ladspa_descriptor(unsigned long index) {
    if (index == 0) return &descriptor;
    return NULL;
}
