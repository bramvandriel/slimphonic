//! V4, the VST3 bus model: what a plugin declares (`negotiate`), which of
//! it the host switches on (`activate_buses`), and the preallocated
//! `BusBuffers` every block hands `process` one real `AudioBusBuffers` per
//! declared bus from, so a plugin that reads `inputs[n]` for every bus it
//! declared never meets a null or a short list (StyleGuideAndTips
//! section 12).
//!
//! Main in/out (bus 0) are real audio; an effect's sidechain is its
//! second input when that is an aux bus, fed from the slot's sidechain
//! source like CLAP's port; every other bus is switched off and gets
//! silence (inputs, re-zeroed each block: a plugin may write into them) or
//! scratch (outputs). Buffers are sized at load, or by a restart after
//! `kIoChanged` (`restart.rs`, handed over through its mailbox), on the main
//! thread, never in `process`.

use super::*;

/// At most this many audio buses of a direction, and this many channels
/// per bus; a plugin declaring more is refused at load (untrusted counts).
/// 64 buses, the CLAP host's `MAX_AUDIO_PORTS`: a multi-output instrument
/// declares many output buses.
pub(super) const MAX_BUSES: usize = 64;
pub(super) const MAX_CHANNELS: usize = 32;

/// What the host settled on for one plugin, after `setBusArrangements`
/// (accepted or not) and the activations.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct BusPlan {
    /// Channels of every declared audio input / output bus, as the plugin
    /// reports them after negotiation.
    pub(super) inputs: Vec<u32>,
    pub(super) outputs: Vec<u32>,
    /// Channels (1 or 2) of the active main input an effect gets audio
    /// on; 0 for an instrument or an input the host can't feed.
    pub(super) main_in: u32,
    /// Channels (1 or 2) of the active sidechain input (bus 1, aux), or 0.
    pub(super) sidechain: u32,
    /// 1 or 2: a mono output is duplicated to both channels. 0 only for a
    /// MIDI effect with no audio output (`BusKind::MidiEffect`).
    pub(super) main_out: u32,
    /// Declared event bus counts.
    pub(super) event_in: u32,
    pub(super) event_out: u32,
    /// Whether the plugin accepted our `setBusArrangements`.
    pub(super) arrangement_accepted: bool,
    /// Event input 0 is switched on (`activate_buses`).
    pub(super) event_in_on: bool,
    /// Event output 0 is switched on: a MIDI effect's only (`activate_buses`).
    pub(super) event_out_on: bool,
}

impl BusPlan {
    /// Whether the input bus of `kind` gets fed: an effect's main audio
    /// input, or an instrument's event input.
    pub(super) fn has_input(&self, kind: BusKind) -> bool {
        match kind {
            BusKind::Audio => self.main_in > 0,
            BusKind::Event | BusKind::MidiEffect => self.event_in_on,
        }
    }

    /// A stereo effect with no other buses: the plan hand-built cores in
    /// tests use.
    #[cfg(test)]
    pub(super) fn stereo_effect() -> Self {
        BusPlan {
            inputs: vec![2],
            outputs: vec![2],
            main_in: 2,
            main_out: 2,
            ..Default::default()
        }
    }
}

fn popcount_channels(arrangement: u64) -> u32 {
    arrangement.count_ones()
}

/// The arrangement the host asks for a bus of `channels` (mono, stereo, or
/// that many unnamed speakers).
fn arrangement_for(channels: u32) -> u64 {
    match channels {
        1 => SPEAKER_ARR_MONO,
        2 => SPEAKER_ARR_STEREO,
        n => (1u64 << n.min(63)) - 1,
    }
}

struct Declared {
    channels: u32,
    bus_type: i32,
}

unsafe fn declared_buses(
    component_obj: *mut c_void,
    media: i32,
    direction: i32,
) -> Result<Vec<Declared>, String> {
    let vtbl = &*(*(component_obj as *const *const IComponentVtbl));
    let count = (vtbl.get_bus_count)(component_obj, media, direction);
    if count < 0 || count as usize > MAX_BUSES {
        return Err(format!(
            "plugin declares {count} buses (the limit is {MAX_BUSES})"
        ));
    }
    let mut buses = Vec::with_capacity(count as usize);
    for index in 0..count {
        let mut info = BusInfo::default();
        let ok =
            (vtbl.get_bus_info)(component_obj, media, direction, index, &mut info) == K_RESULT_OK;
        if ok && (info.channel_count < 0 || info.channel_count as usize > MAX_CHANNELS) {
            return Err(format!(
                "plugin bus has {} channels (the limit is {MAX_CHANNELS})",
                info.channel_count
            ));
        }
        buses.push(Declared {
            channels: if ok { info.channel_count as u32 } else { 0 },
            bus_type: if ok { info.bus_type } else { BUS_TYPE_MAIN },
        });
    }
    Ok(buses)
}

/// The channel count the plugin now reports for audio bus `index`: its
/// arrangement's speakers, else what `getBusInfo` says.
unsafe fn current_channels(
    component_obj: *mut c_void,
    processor_obj: *mut c_void,
    direction: i32,
    index: i32,
    declared: u32,
) -> u32 {
    let processor_vtbl = &*(*(processor_obj as *const *const IAudioProcessorVtbl));
    let mut arrangement = 0u64;
    if (processor_vtbl.get_bus_arrangement)(processor_obj, direction, index, &mut arrangement)
        == K_RESULT_OK
        && arrangement != 0
    {
        return popcount_channels(arrangement);
    }
    let vtbl = &*(*(component_obj as *const *const IComponentVtbl));
    let mut info = BusInfo::default();
    if (vtbl.get_bus_info)(component_obj, MEDIA_TYPE_AUDIO, direction, index, &mut info)
        == K_RESULT_OK
    {
        info.channel_count.max(0) as u32
    } else {
        declared
    }
}

/// Reads every bus, asks for stereo in/out (the main input mono if it is
/// declared mono; aux buses as they are) and re-reads the result: the
/// plugin's answer decides, a refusal only means we work with what it
/// has. Inactive plugin, main thread. `Err` for a plugin the host can't
/// serve (too many buses or channels, a main output that is neither mono
/// nor stereo, no audio output unless it is a MIDI effect).
pub(super) unsafe fn negotiate(
    component_obj: *mut c_void,
    processor_obj: *mut c_void,
    input: BusKind,
) -> Result<BusPlan, String> {
    let component_vtbl = &*(*(component_obj as *const *const IComponentVtbl));
    let processor_vtbl = &*(*(processor_obj as *const *const IAudioProcessorVtbl));
    let ins = declared_buses(component_obj, MEDIA_TYPE_AUDIO, BUS_DIRECTION_INPUT)?;
    let outs = declared_buses(component_obj, MEDIA_TYPE_AUDIO, BUS_DIRECTION_OUTPUT)?;
    let event_in = (component_vtbl.get_bus_count)(component_obj, MEDIA_TYPE_EVENT, 0);
    let event_out = (component_vtbl.get_bus_count)(component_obj, MEDIA_TYPE_EVENT, 1);
    if !(0..=MAX_BUSES as i32).contains(&event_in) || !(0..=MAX_BUSES as i32).contains(&event_out) {
        return Err("plugin declares too many event buses".to_string());
    }

    let mut want_in: Vec<u64> = Vec::with_capacity(ins.len() + 1);
    for (i, bus) in ins.iter().enumerate() {
        let wanted = if i == 0 && input != BusKind::Event {
            if bus.channels == 1 {
                SPEAKER_ARR_MONO
            } else {
                SPEAKER_ARR_STEREO
            }
        } else {
            arrangement_for(bus.channels)
        };
        want_in.push(wanted);
    }
    let mut want_out: Vec<u64> = outs
        .iter()
        .enumerate()
        .map(|(i, bus)| {
            if i == 0 {
                SPEAKER_ARR_STEREO
            } else {
                arrangement_for(bus.channels)
            }
        })
        .collect();
    // Valid pointers even for an empty list.
    want_in.push(0);
    want_out.push(0);
    let accepted = (processor_vtbl.set_bus_arrangements)(
        processor_obj,
        want_in.as_mut_ptr(),
        ins.len() as i32,
        want_out.as_mut_ptr(),
        outs.len() as i32,
    ) == K_RESULT_OK;

    let in_channels: Vec<u32> = ins
        .iter()
        .enumerate()
        .map(|(i, b)| {
            current_channels(
                component_obj,
                processor_obj,
                BUS_DIRECTION_INPUT,
                i as i32,
                b.channels,
            )
        })
        .collect();
    let out_channels: Vec<u32> = outs
        .iter()
        .enumerate()
        .map(|(i, b)| {
            current_channels(
                component_obj,
                processor_obj,
                BUS_DIRECTION_OUTPUT,
                i as i32,
                b.channels,
            )
        })
        .collect();
    if in_channels
        .iter()
        .chain(&out_channels)
        .any(|&c| c as usize > MAX_CHANNELS)
    {
        return Err(format!("plugin bus has more than {MAX_CHANNELS} channels"));
    }

    let main_out = out_channels.first().copied().unwrap_or(0);
    // A MIDI effect's audio is discarded, so it needs none.
    let no_audio_out_allowed = input == BusKind::MidiEffect && out_channels.is_empty();
    if !(1..=2).contains(&main_out) && !no_audio_out_allowed {
        return Err(format!(
            "plugin's main output bus isn't mono or stereo (channel_count={main_out})"
        ));
    }
    let usable = |c: u32| (1..=2).contains(&c);
    let main_in = match (input, in_channels.first()) {
        (BusKind::Audio | BusKind::MidiEffect, Some(&c)) if usable(c) => c,
        _ => 0,
    };
    let sidechain = match (input, in_channels.get(1), ins.get(1)) {
        (BusKind::Audio, Some(&c), Some(b)) if usable(c) && b.bus_type == BUS_TYPE_AUX => c,
        _ => 0,
    };
    Ok(BusPlan {
        inputs: in_channels,
        outputs: out_channels,
        main_in,
        sidechain,
        main_out,
        event_in: event_in as u32,
        event_out: event_out as u32,
        arrangement_accepted: accepted,
        event_in_on: false,
        event_out_on: false,
    })
}

/// Switches the buses on and off (`setupProcessing` has run; `setActive`
/// has not): the main output, the main input and sidechain the host can
/// feed, event input 0, and for a MIDI effect event output 0; everything
/// else off. A refused main output fails the load; a refused input just
/// stays unfed (it gets silence), a refused event output sends nothing.
/// What took is kept in `plan.event_in_on` and `plan.event_out_on`.
///
/// Deliberate for now (Bram 2026-10-18, no such plugins in use): extra audio
/// outputs (multi-out drum plugins) are not mixed. Event output is on only
/// for a MIDI effect (`BusKind::MidiEffect`, plan 2026-11-13): an
/// instrument's or audio effect's notes have nowhere to go.
pub(super) unsafe fn activate_buses(
    component_obj: *mut c_void,
    plan: &mut BusPlan,
    kind: BusKind,
) -> Result<(), String> {
    let vtbl = &*(*(component_obj as *const *const IComponentVtbl));
    let set = |media: i32, direction: i32, index: usize, on: bool| {
        (vtbl.activate_bus)(component_obj, media, direction, index as i32, on as u8) == K_RESULT_OK
    };
    for index in 0..plan.inputs.len() {
        let want = (index == 0 && plan.main_in > 0) || (index == 1 && plan.sidechain > 0);
        let ok = set(MEDIA_TYPE_AUDIO, BUS_DIRECTION_INPUT, index, want);
        if want && !ok {
            if index == 0 {
                plan.main_in = 0;
            } else {
                plan.sidechain = 0;
            }
        }
    }
    for index in 0..plan.outputs.len() {
        let ok = set(MEDIA_TYPE_AUDIO, BUS_DIRECTION_OUTPUT, index, index == 0);
        if index == 0 && !ok {
            return Err("IComponent::activateBus refused the main output".to_string());
        }
    }
    let mut event_in_on = false;
    for index in 0..plan.event_in as usize {
        let ok = set(MEDIA_TYPE_EVENT, BUS_DIRECTION_INPUT, index, index == 0);
        if index == 0 {
            event_in_on = ok;
        }
    }
    plan.event_in_on = event_in_on;
    let mut event_out_on = false;
    for index in 0..plan.event_out as usize {
        let want = index == 0 && kind == BusKind::MidiEffect;
        let ok = set(MEDIA_TYPE_EVENT, BUS_DIRECTION_OUTPUT, index, want);
        if want {
            event_out_on = ok;
        }
    }
    plan.event_out_on = event_out_on;
    Ok(())
}

/// Every declared bus's audio memory, allocated once. `AudioBusBuffers`
/// entries point into pointer tables that never move, so the lists stay
/// valid however this value is moved.
pub(super) struct BusBuffers {
    plan: BusPlan,
    in_chans: Vec<Vec<f32>>,
    out_chans: Vec<Vec<f32>>,
    _in_ptrs: Vec<*mut f32>,
    _out_ptrs: Vec<*mut f32>,
    /// One entry per declared bus, plus a spare so the list is never
    /// empty (plugins read `[0]` whatever the count says).
    in_buses: Vec<AudioBusBuffers>,
    out_buses: Vec<AudioBusBuffers>,
    /// Flat index of each bus's first channel.
    in_first: Vec<usize>,
    out_first: Vec<usize>,
}

// SAFETY: the raw pointers point into this value's own heap vectors.
unsafe impl Send for BusBuffers {}

fn all_channels(channels: u32) -> u64 {
    (1u64 << channels.min(63)) - 1
}

impl BusBuffers {
    pub(super) fn new(plan: &BusPlan, max_block: usize) -> Self {
        let build = |counts: &[u32]| {
            let mut chans: Vec<Vec<f32>> = Vec::new();
            let mut first = Vec::new();
            for &count in counts {
                first.push(chans.len());
                for _ in 0..count {
                    chans.push(vec![0.0; max_block]);
                }
            }
            let mut ptrs: Vec<*mut f32> = chans.iter_mut().map(|c| c.as_mut_ptr()).collect();
            // One spare so a zero-channel bus still has a non-null table.
            ptrs.push(std::ptr::null_mut());
            let base = ptrs.as_mut_ptr();
            let buses: Vec<AudioBusBuffers> = counts
                .iter()
                .zip(&first)
                .map(|(&count, &at)| AudioBusBuffers {
                    num_channels: count as i32,
                    silence_flags: all_channels(count),
                    channel_buffers32: unsafe { base.add(at) },
                })
                .chain(std::iter::once(AudioBusBuffers {
                    num_channels: 0,
                    silence_flags: 0,
                    channel_buffers32: base,
                }))
                .collect();
            (chans, ptrs, buses, first)
        };
        let (in_chans, in_ptrs, in_buses, in_first) = build(&plan.inputs);
        let (out_chans, out_ptrs, out_buses, out_first) = build(&plan.outputs);
        BusBuffers {
            plan: plan.clone(),
            in_chans,
            out_chans,
            _in_ptrs: in_ptrs,
            _out_ptrs: out_ptrs,
            in_buses,
            out_buses,
            in_first,
            out_first,
        }
    }

    /// The plan these buffers were built for.
    pub(super) fn plan(&self) -> &BusPlan {
        &self.plan
    }

    /// Start of a block of `frames`: every input is silent again (a plugin
    /// may have written into last block's), every output is cleared.
    pub(super) fn begin_block(&mut self, frames: usize) {
        for chan in &mut self.in_chans {
            chan[..frames].fill(0.0);
        }
        for chan in &mut self.out_chans {
            chan[..frames].fill(0.0);
        }
        for bus in self.in_buses.iter_mut().take(self.plan.inputs.len()) {
            bus.silence_flags = all_channels(bus.num_channels as u32);
        }
        for bus in &mut self.out_buses {
            bus.silence_flags = 0;
        }
    }

    /// Writes `source` (interleaved, `channels` wide) into the input bus
    /// `bus` of `width` channels by the one channel rule (`plugin_channels`);
    /// a bus left silent stays flagged.
    fn feed(&mut self, bus: usize, width: u32, source: &[f32], channels: usize, frames: usize) {
        if width == 0 || channels == 0 {
            return;
        }
        let first = self.in_first[bus];
        let port = &mut self.in_chans[first..first + width as usize];
        crate::plugin_channels::stream_to_port(source, channels, port, frames);
        if port.iter().any(|ch| ch[..frames].iter().any(|&s| s != 0.0)) {
            self.in_buses[bus].silence_flags = 0;
        }
    }

    pub(super) fn feed_main(&mut self, source: &[f32], channels: usize, frames: usize) {
        self.feed(0, self.plan.main_in, source, channels, frames);
    }

    /// The slot's sidechain source (another track's block), or nothing:
    /// the bus stays silent.
    pub(super) fn feed_sidechain(
        &mut self,
        source: Option<&[f32]>,
        channels: usize,
        frames: usize,
    ) {
        if let Some(source) = source {
            self.feed(1, self.plan.sidechain, source, channels, frames);
        }
    }

    /// Fills `ProcessData`'s bus fields: every declared bus counted, the
    /// lists never null.
    pub(super) fn attach(&mut self, data: &mut ProcessData) {
        data.num_inputs = self.plan.inputs.len() as i32;
        data.num_outputs = self.plan.outputs.len() as i32;
        data.inputs = self.in_buses.as_mut_ptr();
        data.outputs = self.out_buses.as_mut_ptr();
    }

    /// After `process`: a channel the plugin flagged silent reads as
    /// silence whatever it left in the buffer.
    pub(super) fn finish_block(&mut self, frames: usize) {
        if self.plan.main_out == 0 {
            return;
        }
        let flags = self.out_buses[0].silence_flags;
        let first = self.out_first[0];
        for c in 0..self.plan.main_out as usize {
            if flags & (1 << c) != 0 {
                self.out_chans[first + c][..frames].fill(0.0);
            }
        }
    }

    /// The main output's channels (one or two; none for a MIDI effect
    /// without an audio output).
    pub(super) fn main_out(&self) -> &[Vec<f32>] {
        if self.plan.main_out == 0 {
            return &[];
        }
        let first = self.out_first[0];
        &self.out_chans[first..first + self.plan.main_out as usize]
    }
}
