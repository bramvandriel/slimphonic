//! A path's bands: `BandSet` (an `EqBand` per band per channel), the Channel
//! fade, the mid/side encode and the band events fed to `biquad`.

use crate::*;
use biquad::{EqBand, ParamEvent, ParamEventKind};

/// How long a Channel change takes to fade the band to bypass, and again to
/// fade it in at the new Channel (a band switches Channel exactly at bypass).
pub(crate) const CHANNEL_FADE_MS: f64 = 5.0;

/// One band's Channel and its fade: `channel` is what it filters now, `target`
/// what the stored Channel asks for. While they differ the band fades to bypass
/// (`pos` counts down to 0), switches there, and fades in (`pos` counts up to
/// the path's `fade_len`); `pos == fade_len` and no difference is steady.
#[derive(Clone, Copy)]
pub(crate) struct ChannelFade {
    pub(crate) channel: Channel,
    pub(crate) target: Channel,
    pub(crate) pos: usize,
}

/// A fade's wet weight over a piece: `pos / fade_len` at the piece's first frame,
/// moving one frame's step per frame (down while fading out, up while fading in).
#[derive(Clone, Copy)]
struct Ramp {
    pos: usize,
    up: bool,
    len: usize,
}

impl Ramp {
    fn at(&self, i: usize) -> f32 {
        let pos = if self.up { self.pos + i } else { self.pos - i };
        pos as f32 / self.len as f32
    }
}

/// One path's bands: an `EqBand` per band per channel (independent state,
/// shared targets), all at one rate. Plain arrays, so rebuilding in place
/// never allocates. A Mid or Side band filters one lane with one of its two
/// instances and leaves the other idle, so a switch rebuilds both.
pub(crate) struct BandSet {
    l: [EqBand; BAND_COUNT],
    r: [EqBand; BAND_COUNT],
    rate: f64,
    /// `CHANNEL_FADE_MS` in this path's frames: each path counts its own.
    fade_len: usize,
    fades: [ChannelFade; BAND_COUNT],
    /// Whether this path has rendered a frame since it was last built or reset:
    /// until it has, a Channel the stored one differs from is taken at once,
    /// where a fade would blend a state nobody has heard.
    rendered: bool,
    /// A fading band's input, to blend its output with.
    band_in_l: Vec<f32>,
    band_in_r: Vec<f32>,
}

impl BandSet {
    /// Built at `activate`; `max_frames` is the longest slice this path renders.
    pub(crate) fn new(shared: &Shared, rate: f64, max_frames: usize) -> Self {
        let fade_len = ((CHANNEL_FADE_MS / 1000.0 * rate) as usize).max(1);
        let mut set = Self {
            l: std::array::from_fn(|i| shared.build_band(i, rate)),
            r: std::array::from_fn(|i| shared.build_band(i, rate)),
            rate,
            fade_len,
            rendered: false,
            fades: [ChannelFade {
                channel: Channel::Stereo,
                target: Channel::Stereo,
                pos: fade_len,
            }; BAND_COUNT],
            band_in_l: vec![0.0; max_frames],
            band_in_r: vec![0.0; max_frames],
        };
        set.rebuild(shared);
        set
    }

    /// Band `band` rebuilt from its atomics, both instances current, with
    /// fresh state and no fade, at the stored Channel.
    fn rebuild_band(&mut self, shared: &Shared, band: usize) {
        self.l[band] = shared.build_band(band, self.rate);
        self.r[band] = shared.build_band(band, self.rate);
        let channel = Channel::from_param_value(shared.band_params[band].channel.get());
        self.fades[band] = ChannelFade {
            channel,
            target: channel,
            pos: self.fade_len,
        };
    }

    /// Every band rebuilt from its atomics, with fresh state.
    pub(crate) fn rebuild(&mut self, shared: &Shared) {
        self.rendered = false;
        for band in 0..BAND_COUNT {
            self.rebuild_band(shared, band);
        }
    }

    /// Band `band` after a Type, Slope or Channel change (or a re-apply): its
    /// kind and stages and the Channel it fades towards. An Off band has nothing
    /// to do: switched on, it is rebuilt from the atomics (what its events
    /// missed meanwhile) and fades in from bypass; on a path that has rendered
    /// nothing yet it is rebuilt at its stored Channel, no fade.
    pub(crate) fn apply_band(
        &mut self,
        shared: &Shared,
        band: usize,
        (band_type, stages): (BandType, usize),
        was_off: bool,
    ) {
        let BandType::Filter(kind) = band_type else {
            return;
        };
        if !self.rendered || was_off {
            self.rebuild_band(shared, band);
            if self.rendered {
                self.fades[band].pos = 0;
            }
            return;
        }
        for bands in [&mut self.l, &mut self.r] {
            bands[band].set_kind(kind);
            bands[band].set_stage_count(stages);
        }
        self.fades[band].target = Channel::from_param_value(shared.band_params[band].channel.get());
    }

    /// Clears every band's state and ends every fade at the stored Channel.
    pub(crate) fn reset(&mut self, shared: &Shared) {
        self.rendered = false;
        for band in 0..BAND_COUNT {
            let stored = Channel::from_param_value(shared.band_params[band].channel.get());
            if self.fades[band].channel == stored {
                self.l[band].reset();
                self.r[band].reset();
                self.fades[band].target = stored;
                self.fades[band].pos = self.fade_len;
            } else {
                self.rebuild_band(shared, band);
            }
        }
    }

    /// Runs every band that isn't Off over `l`/`r` in place. `events` are
    /// the ones landing on the first frame (a segment's own). A band whose
    /// Channel is changing is cut where its fade reaches bypass and again where
    /// it reaches full weight; only the first piece gets the events.
    pub(crate) fn process(
        &mut self,
        shared: &Shared,
        l: &mut [f32],
        r: &mut [f32],
        band_types: &[BandType; BAND_COUNT],
        events: &[clap_plugin_support::ParamEvent],
    ) {
        for (band, band_type) in band_types.iter().enumerate() {
            if *band_type == BandType::Off {
                continue;
            }
            let (mut start, mut events) = (0, events);
            while start < l.len() {
                let fade = self.fades[band];
                let switching = fade.channel != fade.target;
                // A piece ends where its fade does (to bypass, or to full weight), so
                // no frame past a fade is blended: the cuts never show in the bits.
                let end = match (switching, fade.pos < self.fade_len) {
                    (true, _) => start + fade.pos,
                    (false, true) => start + self.fade_len - fade.pos,
                    (false, false) => l.len(),
                }
                .min(l.len());
                if end > start {
                    let steady = !switching && fade.pos == self.fade_len;
                    let ramp = (!steady).then_some(Ramp {
                        pos: fade.pos,
                        up: !switching,
                        len: self.fade_len,
                    });
                    self.render_band(
                        band,
                        fade.channel,
                        (&mut l[start..end], &mut r[start..end]),
                        events,
                        ramp,
                    );
                    events = &[];
                }
                let fade = &mut self.fades[band];
                let moved = end - start;
                fade.pos = if switching {
                    fade.pos - moved
                } else {
                    (fade.pos + moved).min(self.fade_len)
                };
                if switching && fade.pos == 0 {
                    // Both instances: the idle one missed every event.
                    let target = fade.target;
                    self.rebuild_band(shared, band);
                    self.fades[band] = ChannelFade {
                        channel: target,
                        target,
                        pos: 0,
                    };
                }
                start = end;
            }
        }
        self.rendered |= !l.is_empty();
    }

    /// One band over a piece at `channel`: Stereo filters left and right, Mid
    /// and Side encode (mid = (L + R) / 2, side = (L - R) / 2), filter that
    /// lane and decode. With a `ramp` the output is blended with the input,
    /// `in + w * (band - in)`.
    fn render_band(
        &mut self,
        band: usize,
        channel: Channel,
        (l, r): (&mut [f32], &mut [f32]),
        events: &[clap_plugin_support::ParamEvent],
        ramp: Option<Ramp>,
    ) {
        let n = l.len();
        if ramp.is_some() {
            self.band_in_l[..n].copy_from_slice(l);
            self.band_in_r[..n].copy_from_slice(r);
        }
        let band_events = || band_events(events, band);
        match channel {
            Channel::Stereo => {
                biquad::process_block_events(&mut self.l[band], l, band_events());
                biquad::process_block_events(&mut self.r[band], r, band_events());
            }
            Channel::Mid | Channel::Side => {
                encode_mid_side(l, r);
                if channel == Channel::Mid {
                    biquad::process_block_events(&mut self.l[band], l, band_events());
                } else {
                    biquad::process_block_events(&mut self.r[band], r, band_events());
                }
                decode_mid_side(l, r);
            }
        }
        if let Some(ramp) = ramp {
            blend((l, r), (&self.band_in_l[..n], &self.band_in_r[..n]), |i| {
                ramp.at(i)
            });
        }
    }
}

/// `out` moved towards itself from `from`: `from + w(i) * (out - from)` per
/// frame, so w = 1 leaves `out` and w = 0 gives `from`. The Channel fade and the
/// path crossfade are both this.
pub(crate) fn blend(
    (out_l, out_r): (&mut [f32], &mut [f32]),
    (from_l, from_r): (&[f32], &[f32]),
    weight: impl Fn(usize) -> f32,
) {
    for i in 0..out_l.len() {
        let w = weight(i);
        out_l[i] = from_l[i] + w * (out_l[i] - from_l[i]);
        out_r[i] = from_r[i] + w * (out_r[i] - from_r[i]);
    }
}

/// Left and right to mid and side, in place.
pub(crate) fn encode_mid_side(l: &mut [f32], r: &mut [f32]) {
    for (l, r) in l.iter_mut().zip(r.iter_mut()) {
        (*l, *r) = stereo::mid_side::encode(*l, *r);
    }
}

/// Mid and side back to left and right, in place.
pub(crate) fn decode_mid_side(m: &mut [f32], s: &mut [f32]) {
    for (m, s) in m.iter_mut().zip(s.iter_mut()) {
        (*m, *s) = stereo::mid_side::decode(*m, *s);
    }
}

// DSP: applying events + coefficient refresh

/// The Freq/Gain/Q events of `band` in `events`, all on the first frame (a
/// segment starts where its events land; Type and Slope have no glide).
fn band_events(
    events: &[clap_plugin_support::ParamEvent],
    band: usize,
) -> impl Iterator<Item = ParamEvent> + '_ {
    events
        .iter()
        .filter_map(move |&(_, id, value)| match locate(id)? {
            Param::Band { band: b, .. } if b == band => decode_band_event(id, 0, value),
            _ => None,
        })
}

/// A CLAP param event as a `biquad::ParamEvent` if it targets Freq/Gain/Q
/// (Type and Slope have no glide and are handled separately).
fn decode_band_event(param_id: u32, sample_offset: usize, value: f64) -> Option<ParamEvent> {
    let Some(Param::Band { slot, .. }) = locate(param_id) else {
        return None;
    };
    let kind = match slot {
        SLOT_FREQ => ParamEventKind::Freq,
        SLOT_GAIN => ParamEventKind::Gain,
        SLOT_Q => ParamEventKind::Q,
        _ => return None,
    };
    Some(ParamEvent {
        sample_offset,
        kind,
        value: value as f32,
    })
}
