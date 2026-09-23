/* Shared non-linear ADSR envelope — the exact DSP every bundled CLAP
 * instrument plugin uses (Sampler, TriadicSynth), previously copy-pasted
 * identically into each plugin's own .c file. Pulled out into one header
 * so the two copies can't quietly drift apart, matching
 * `instrument.rs::envelope_curve`/`Envelope::advance` on the Rust side of
 * the host (the DAW's own bundled-plugin editor UI assumes this exact
 * curve shape — see `ADSR_PARAM_NAMES` in `src/ui/widgets.rs`).
 *
 * Header-only, `static` linkage throughout: each plugin is its own
 * independent translation unit compiled straight to a `.clap` shared
 * object (see each plugin's own "Rebuild after editing" comment), so
 * there's no separate `.c`/`.o` to build or link here — just
 * `#include "../common/adsr.h"` from a plugin's own source file.
 *
 * Usage, per voice:
 *   Envelope env = {0};             // zero-initialized: starts STAGE_IDLE
 *   AdsrValues adsr = {attack_ms, attack_tension, hold_ms, decay_ms,
 *                       decay_tension, sustain, release_ms, release_tension};
 *   env_trigger(&env);              // note-on
 *   float level = env_advance(&env, dt_seconds, &adsr);  // once per sample/block
 *   env_release(&env);              // note-off
 */
#ifndef SLIMPHONY_COMMON_ADSR_H
#define SLIMPHONY_COMMON_ADSR_H

#include <math.h>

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

/* `tension` in [-1, 1] bends the linear ramp `t` (already clamped to
 * [0, 1]) into a power curve: 0 is linear, positive skews it to start
 * slow and finish fast (concave), negative the reverse (convex). Shared
 * by the attack/decay/release stages below, each with their own
 * independent tension.
 *
 * An ease-in/ease-out split of the power-curve family, not a single
 * `t^exponent` with `exponent` allowed below 1 (the previous formula):
 * `exponent` here never drops below 1, and which of `t^k` / `1-(1-t)^k`
 * runs is what picks the "slow start" vs "fast start" half instead.
 * `t^k` (k >= 1) is already well-behaved (zero slope at t=0, finite
 * slope k at t=1) -- that's the positive-tension half, unchanged in
 * effect from before. The old negative-tension half used `t^k` with
 * `k < 1`, whose derivative `k * t^(k-1)` is genuinely infinite at
 * t=0 -- audible/visible as a hard "corner" right at the start of
 * whichever stage carries negative tension (a held note's Attack, the
 * instant Decay begins after the attack peak, the instant Release
 * begins at note-off), reported live as "harsh... creates corners".
 * `1-(1-t)^k` (k >= 1) is its mirror: derivative k (finite) at t=0,
 * easing smoothly to zero slope at t=1 -- the same "start fast, finish
 * slow" shape the old formula was aiming for, minus the singularity.
 * Continuous at tension == 0 either way (k == 1 makes both halves the
 * identity, matching the old formula there too).
 *
 * If this formula ever changes, `crates/resampling/src/lib.rs`'s own
 * `envelope_curve` (the Rust-side copy the Sampler plugin uses, since
 * it can't `#include` a C header) needs the matching edit, or its own
 * test `envelope_curve_matches_adsr_h_formula_across_the_whole_curve`
 * (which transcribes this exact function as its reference) will start
 * failing — that test is what actually enforces the "can't quietly
 * drift apart" guarantee this file's own top-of-file comment claims. */
static float envelope_curve(float t, float tension) {
    float tt = t < 0.0f ? 0.0f : (t > 1.0f ? 1.0f : t);
    float tens = tension < -1.0f ? -1.0f : (tension > 1.0f ? 1.0f : tension);
    float exponent = powf(2.0f, fabsf(tens) * 3.0f);
    if (tens >= 0.0f) {
        return powf(tt, exponent);
    }
    return 1.0f - powf(1.0f - tt, exponent);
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

/* Advances the envelope by `dt` seconds and returns its new level
 * (0..1). Call once per sample (or once per block with `dt` scaled to
 * the block length — every plugin using this so far advances per-block). */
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

#endif /* SLIMPHONY_COMMON_ADSR_H */
