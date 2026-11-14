//! A track's MIDI effects stage: the notes `render_track` would send the
//! instrument (live keys and the clips') collected into a list, run through
//! the track's MIDI effects chain, and only then played and written to the
//! note log, so the instrument, a MIDI route and a MIDI Output Bus all hear
//! the notes after the MIDI effects. It runs where the notes are fed today
//! (under the instrument lock, in a frozen block, in a block whose lock was
//! missed), since the live-key ring has one consumer, whoever holds that lock.

use super::*;
use crate::effects::ChainBlock;
use crate::note_log::{NoteList, TapEvent};

/// The stage's lists and silent buffer, one per task scratch (so per
/// thread slot, never per track), allocated once.
pub(super) struct MidiStageScratch {
    /// The block's notes as fed, then the merged result.
    collected: Vec<TapEvent>,
    /// The notes through the chain; the chain's output afterwards.
    chain: NoteList,
    /// The list the chain's slots alternate with.
    spare: NoteList,
    /// The notes flagged `BYPASS`, around the chain.
    bypassed: NoteList,
    /// What each slot processes, its audio discarded.
    silence: Vec<f32>,
}

impl MidiStageScratch {
    pub(super) fn new() -> Self {
        Self {
            collected: Vec::with_capacity(note_log::NOTE_LOG_ROOM),
            chain: NoteList::preallocated(),
            spare: NoteList::preallocated(),
            bypassed: NoteList::preallocated(),
            silence: Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * MAX_GRAPH_CHANNELS),
        }
    }

    /// The list `process_collected` reads: what a test hands the stage directly.
    #[cfg(test)]
    pub(super) fn collected_mut(&mut self) -> &mut Vec<TapEvent> {
        &mut self.collected
    }
}

/// Whether the stage runs for `chain` this block: it holds a slot and is on.
/// For an empty chain this is one relaxed load and one branch.
pub(super) fn runs(chain: &EffectChain) -> bool {
    chain.has_slots() && chain.is_enabled()
}

/// The stage: `feed` sends the block's notes into a collecting sink (no
/// instrument), and `process_collected` does the rest.
pub(super) fn run(
    chain: &EffectChain,
    scratch: &mut MidiStageScratch,
    feed: impl FnOnce(&mut dyn Instrument),
    instrument: Option<&mut dyn Instrument>,
    log: Option<&mut Vec<TapEvent>>,
    block: &StageBlock,
    dropouts: &DropoutCounters,
) {
    scratch.collected.clear();
    let mut sink = RecordingSink::new(None, &mut scratch.collected);
    feed(&mut sink);
    DropoutCounters::add(&dropouts.midi_events_dropped, sink.dropped);
    note_log::sort_by_offset(&mut scratch.collected);
    process_collected(chain, scratch, instrument, log, block, dropouts);
}

/// One block as the stage sees it.
pub(super) struct StageBlock<'a> {
    pub(super) chain: ChainBlock<'a>,
    pub(super) channels: usize,
    pub(super) panic_generation: u64,
}

/// `scratch.collected` (time order) split on `BYPASS`: the rest runs
/// through `chain`, the two are merged in time order (at one frame the
/// chain's output first), and each event is replayed into `instrument`
/// with its own `LIVE` flag and written to `log`, when there are those.
pub(super) fn process_collected(
    chain: &EffectChain,
    scratch: &mut MidiStageScratch,
    instrument: Option<&mut dyn Instrument>,
    log: Option<&mut Vec<TapEvent>>,
    block: &StageBlock,
    dropouts: &DropoutCounters,
) {
    let MidiStageScratch {
        collected,
        chain: notes,
        spare,
        bypassed,
        silence,
    } = scratch;
    notes.clear();
    bypassed.clear();
    for &event in collected.iter() {
        if event.is_bypass() {
            bypassed.push(event);
        } else {
            notes.push(event);
        }
    }
    chain.apply_panic(block.panic_generation);
    silence.clear();
    silence.resize(block.chain.frames * block.channels, 0.0);
    let missed = chain.process_notes(notes, spare, silence, block.channels, &block.chain);
    DropoutCounters::add(&dropouts.lost_effect_lock, missed);

    let mut dropped = notes.take_dropped() + spare.take_dropped() + bypassed.take_dropped();
    collected.clear();
    for &event in notes.events().iter().chain(bypassed.events()) {
        if !note_log::push_admitted(collected, event) {
            dropped += 1;
        }
    }
    note_log::sort_by_offset(collected);
    if let Some(instrument) = instrument {
        for event in collected.iter() {
            event.replay(instrument, event.is_live());
        }
    }
    if let Some(log) = log {
        for &event in collected.iter() {
            if !note_log::push_admitted(log, event) {
                dropped += 1;
            }
        }
    }
    DropoutCounters::add(&dropouts.midi_events_dropped, dropped);
}
