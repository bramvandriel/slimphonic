//! A track's MIDI effects stage: the notes `render_track` would send the
//! instrument (live keys and the clips') collected into a list, run through
//! the track's MIDI effects chain, and only then played and written to the
//! note log, so the instrument, a MIDI route and a MIDI Output Bus all hear
//! the notes after the MIDI effects. It runs where the notes are fed today
//! (under the instrument lock, in a frozen block, in a block whose lock was
//! missed), since the live-key ring has one consumer, whoever holds that lock.

use super::*;
use crate::effects::ChainBlock;
use crate::note_log::{NoteList, TapEvent, TapKind};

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

/// 16 channels times 128 keys, one bit each.
const HELD_WORDS: usize = 16 * 128 / 64;

/// Per track, which (channel, key) the stage's output holds on the instrument, by path: the
/// chain's output, or a note flagged `BYPASS` that went around it. An off from one path is
/// swallowed while the other path holds the key, so the other note keeps sounding; the
/// chain's keys are force-ended wherever the chain's plugins stop being called or are reset,
/// since the off they would have sent never comes. Written by the audio thread that renders
/// the track (and by `TrackHandle::reset_offline`, which holds the instrument as it does);
/// the GUI only raises `forget`.
pub(super) struct HeldNotes {
    chain: [AtomicU64; HELD_WORDS],
    bypass: [AtomicU64; HELD_WORDS],
    /// Some bit of `chain` may be set (false: none is), so a track without a chain checks
    /// one flag a block.
    chain_any: AtomicBool,
    bypass_any: AtomicBool,
    /// The chain's keys are to be ended at the next block that holds the instrument.
    force_due: AtomicBool,
    /// Raised by the GUI when the instrument is replaced or restarts: it holds nothing now,
    /// so both sets are cleared at the next block that holds the instrument.
    forget: AtomicBool,
    /// `EffectChain::note_shape` as the last block that ran the stage found it.
    shape: AtomicU64,
    /// On a member of a Group with a MIDI chain: the keys its instrument holds from the Group's
    /// output (`group_out`), as fed to it. An off from the Group passes only for a key held so,
    /// so an instrument that never got the on (linked late, swapped, reset) gets no stale off,
    /// and the keys still held end when the link goes (`relink`) or the member is muted.
    group: [AtomicU64; HELD_WORDS],
    group_any: AtomicBool,
    /// The Group (its id; 0: none) whose output the last block fed to the instrument came from.
    group_link: AtomicU64,
}

/// Where a (channel, key) bit lives.
fn held_bit(channel: u8, key: u8) -> (usize, u64) {
    let index = usize::from(channel & 15) * 128 + usize::from(key & 127);
    (index / 64, 1 << (index % 64))
}

impl HeldNotes {
    pub(super) fn new() -> Self {
        Self {
            chain: std::array::from_fn(|_| AtomicU64::new(0)),
            bypass: std::array::from_fn(|_| AtomicU64::new(0)),
            chain_any: AtomicBool::new(false),
            bypass_any: AtomicBool::new(false),
            force_due: AtomicBool::new(false),
            forget: AtomicBool::new(false),
            shape: AtomicU64::new(0),
            group: std::array::from_fn(|_| AtomicU64::new(0)),
            group_any: AtomicBool::new(false),
            group_link: AtomicU64::new(0),
        }
    }

    /// Notes `event` on its path and says whether it reaches the instrument and the log:
    /// everything does but an off for a key the other path still holds.
    fn passes(&self, event: &TapEvent) -> bool {
        let (word, bit) = held_bit(event.channel, event.key);
        let (mine, mine_any, other) = if event.is_bypass() {
            (&self.bypass, &self.bypass_any, &self.chain)
        } else {
            (&self.chain, &self.chain_any, &self.bypass)
        };
        // One writer, so a load and a store, never a locked read-modify-write.
        let held = mine[word].load(Ordering::Relaxed);
        match event.kind {
            TapKind::NoteOn => {
                mine[word].store(held | bit, Ordering::Relaxed);
                mine_any.store(true, Ordering::Relaxed);
                true
            }
            TapKind::NoteOff => {
                mine[word].store(held & !bit, Ordering::Relaxed);
                other[word].load(Ordering::Relaxed) & bit == 0
            }
            _ => true,
        }
    }

    /// Once a block, before the stage's site: the chain's keys are due to end when the stage
    /// does not run (the chain is off or empty) or the chain's shape changed since the last
    /// block that ran it (`EffectChain::note_shape`: a slot added, removed, moved, replaced,
    /// bypassed or back, a plugin restarted). `serial`: the block's.
    pub(super) fn note_block(&self, chain: &EffectChain, runs: bool, serial: u64) {
        if !runs {
            self.stage_stops();
            return;
        }
        if let Some(shape) = chain.note_shape(serial) {
            if self.shape.load(Ordering::Relaxed) != shape {
                self.shape.store(shape, Ordering::Relaxed);
                self.end_chain_keys();
            }
        }
    }

    /// The stage does not run this block (the chain is off or empty, the track muted or
    /// frozen with no listener): the chain's keys are due to end, and the bypass path's are
    /// forgotten, since their offs now reach the instrument without the stage.
    pub(super) fn stage_stops(&self) {
        self.end_chain_keys();
        if self.bypass_any.load(Ordering::Relaxed) {
            self.bypass_any.store(false, Ordering::Relaxed);
            for word in &self.bypass {
                word.store(0, Ordering::Relaxed);
            }
        }
    }

    /// The chain's keys are due to end at the next block that holds the instrument.
    fn end_chain_keys(&self) {
        if self.chain_any.load(Ordering::Relaxed) {
            self.force_due.store(true, Ordering::Relaxed);
        }
    }

    /// The instrument was reset (Stop, a panic, back from a freeze): its own reset silenced
    /// it, the bypass path's keys are forgotten, and the chain's are ended explicitly at the
    /// next block that holds it (a reset alone did not silence every plugin).
    pub(super) fn instrument_reset(&self) {
        self.stage_stops();
        self.clear_group_keys();
    }

    /// GUI: the instrument was replaced or restarted, so it holds nothing.
    pub(super) fn request_forget(&self) {
        self.forget.store(true, Ordering::Relaxed);
    }

    /// Whether `service` has anything to do.
    pub(super) fn needs_service(&self) -> bool {
        self.force_due.load(Ordering::Relaxed) || self.forget.load(Ordering::Relaxed)
    }

    /// In a block that holds the instrument (`instrument` `None`: the track has none), before
    /// its notes are fed: a requested forget clears both sets; a due force-end sends a
    /// note-off at frame 0 for each key the chain's output holds (and the bypass path does
    /// not) to the instrument and `log`, and clears the chain's set. Returns the offs the log
    /// refused, for `midi_events_dropped`.
    pub(super) fn service(
        &self,
        mut instrument: Option<&mut dyn Instrument>,
        mut log: Option<&mut Vec<TapEvent>>,
    ) -> u32 {
        // Most blocks: two loads.
        if !self.needs_service() {
            return 0;
        }
        if self.forget.swap(false, Ordering::Relaxed) {
            for word in self.chain.iter().chain(&self.bypass) {
                word.store(0, Ordering::Relaxed);
            }
            self.chain_any.store(false, Ordering::Relaxed);
            self.bypass_any.store(false, Ordering::Relaxed);
            self.force_due.store(false, Ordering::Relaxed);
            self.clear_group_keys();
        }
        if !self.force_due.swap(false, Ordering::Relaxed) {
            return 0;
        }
        self.chain_any.store(false, Ordering::Relaxed);
        let mut dropped = 0;
        for (word, (chain, bypass)) in self.chain.iter().zip(&self.bypass).enumerate() {
            let mut keys = chain.swap(0, Ordering::Relaxed) & !bypass.load(Ordering::Relaxed);
            while keys != 0 {
                let index = word * 64 + keys.trailing_zeros() as usize;
                keys &= keys - 1;
                let off = TapEvent::release((index / 128) as u8, (index % 128) as u8);
                if let Some(instrument) = instrument.as_deref_mut() {
                    off.replay(instrument, false);
                }
                if let Some(log) = log.as_deref_mut() {
                    if !note_log::push_admitted(log, off) {
                        dropped += 1;
                    }
                }
            }
        }
        dropped
    }

    /// Notes `event`, from the Group's output, on its way to this member's instrument and says
    /// whether it goes on: everything does but an off for a key the Group's output does not
    /// hold here.
    pub(super) fn admits_from_group(&self, event: &TapEvent) -> bool {
        let (word, bit) = held_bit(event.channel, event.key);
        let held = self.group[word].load(Ordering::Relaxed);
        match event.kind {
            TapKind::NoteOn => {
                self.group[word].store(held | bit, Ordering::Relaxed);
                self.group_any.store(true, Ordering::Relaxed);
                true
            }
            TapKind::NoteOff => {
                self.group[word].store(held & !bit, Ordering::Relaxed);
                held & bit != 0
            }
            _ => true,
        }
    }

    /// In a block that feeds the instrument: `link` is the Group whose output it plays now (its
    /// id; 0: none). When that is another than last block's, each key held from the old one
    /// ends through `off(channel, key)`, since the old Group's offs no longer come here.
    pub(super) fn relink(&self, link: u64, off: impl FnMut(u8, u8)) {
        if self.group_link.swap(link, Ordering::Relaxed) != link {
            self.end_group_keys(off);
        }
    }

    /// Whether some key may be held from the Group.
    pub(super) fn holds_group_keys(&self) -> bool {
        self.group_any.load(Ordering::Relaxed)
    }

    /// Ends every key held from the Group: `off(channel, key)` for each, and the set cleared.
    pub(super) fn end_group_keys(&self, mut off: impl FnMut(u8, u8)) {
        if !self.group_any.swap(false, Ordering::Relaxed) {
            return;
        }
        for (word, bits) in self.group.iter().enumerate() {
            let mut keys = bits.swap(0, Ordering::Relaxed);
            while keys != 0 {
                let index = word * 64 + keys.trailing_zeros() as usize;
                keys &= keys - 1;
                off((index / 128) as u8, (index % 128) as u8);
            }
        }
    }

    /// The instrument holds nothing from the Group any more (reset, replaced, restarted).
    fn clear_group_keys(&self) {
        self.end_group_keys(|_, _| {});
    }

    /// Tests: whether the instrument holds `key` on `channel` from the Group's output.
    #[cfg(test)]
    pub(super) fn group_holds(&self, channel: u8, key: u8) -> bool {
        let (word, bit) = held_bit(channel, key);
        self.group[word].load(Ordering::Relaxed) & bit != 0
    }

    /// Tests: whether the chain's output holds `key` on `channel`.
    #[cfg(test)]
    pub(super) fn chain_holds(&self, channel: u8, key: u8) -> bool {
        let (word, bit) = held_bit(channel, key);
        self.chain[word].load(Ordering::Relaxed) & bit != 0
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

/// What a track without a running chain does with notes from two sources (its own and its
/// Group's): `feed` collects them, they are put in time order (at one frame in the order
/// fed) and replayed into `instrument` with their own `LIVE` flag and written to `log`. No
/// chain, so `HeldNotes` is not consulted.
pub(super) fn replay_in_order(
    scratch: &mut MidiStageScratch,
    feed: impl FnOnce(&mut dyn Instrument),
    instrument: Option<&mut dyn Instrument>,
    log: Option<&mut Vec<TapEvent>>,
    dropouts: &DropoutCounters,
) {
    scratch.collected.clear();
    let mut sink = RecordingSink::new(None, &mut scratch.collected);
    feed(&mut sink);
    let mut dropped = sink.dropped;
    note_log::sort_by_offset(&mut scratch.collected);
    let (mut instrument, mut log) = (instrument, log);
    for &event in scratch.collected.iter() {
        if let Some(instrument) = instrument.as_deref_mut() {
            event.replay(instrument, event.is_live());
        }
        if let Some(log) = log.as_deref_mut() {
            if !note_log::push_admitted(log, event) {
                dropped += 1;
            }
        }
    }
    DropoutCounters::add(&dropouts.midi_events_dropped, dropped);
}

/// One block as the stage sees it.
pub(super) struct StageBlock<'a> {
    pub(super) chain: ChainBlock<'a>,
    pub(super) channels: usize,
    pub(super) panic_generation: u64,
    /// The track's held keys, which the replay keeps and consults.
    pub(super) held: &'a HeldNotes,
}

/// `scratch.collected` (time order) split on `BYPASS`: the rest runs
/// through `chain`, the two are merged in time order (at one frame the
/// chain's output first), and each event is replayed into `instrument`
/// with its own `LIVE` flag and written to `log`, when there are those,
/// unless it is an off `HeldNotes` swallows.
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
    // The bypassing notes are not yet delayed by the chain's latency (unit 9b), so behind a
    // latent MIDI effect they play that much early.
    collected.clear();
    for &event in notes.events().iter().chain(bypassed.events()) {
        if !note_log::push_admitted(collected, event) {
            dropped += 1;
        }
    }
    note_log::sort_by_offset(collected);
    let (mut instrument, mut log) = (instrument, log);
    for &event in collected.iter() {
        if !block.held.passes(&event) {
            continue;
        }
        if let Some(instrument) = instrument.as_deref_mut() {
            event.replay(instrument, event.is_live());
        }
        if let Some(log) = log.as_deref_mut() {
            if !note_log::push_admitted(log, event) {
                dropped += 1;
            }
        }
    }
    DropoutCounters::add(&dropouts.midi_events_dropped, dropped);
}
