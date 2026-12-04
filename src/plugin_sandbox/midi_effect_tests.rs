//! A MIDI effect in a host child: the role crosses the wire (a VST3 plugin on a MIDI chain has
//! its event output on), the notes come back through `SandboxedEffect::take_notes` on the frames
//! they belong to, live only when the plugin says so, a lost stretch or a dead child ends what
//! it held, and a track behind it stays sample-aligned with one behind the same plugin
//! in-process. The CLAP plugins are the fake, hosted in the child under the paths below
//! (`fake_midi_effect`); the VST3 one is the fake that echoes its notes.

use super::proxy_tests::RATE;
use super::wire::{ChildFacts, Wire, CHANNELS};
use super::{instantiate_effect, Hosting};
use crate::audio::{AudioEngine, PlacedMidiNote, TrackHandle};
use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::clap_host::fake_plugin::{fake_effect_sized, FakeState};
use crate::effects::{Effect, EffectRole, EffectSlot, MAX_BLOCK_FRAMES};
use crate::instrument::{Instrument, TransportInfo};
use crate::lock::LockIgnorePoison;
use crate::note_log::{NoteList, TapEvent, TapKind};
use crate::platform::shm::SharedMemory;
use crate::plugin_gui::RestartReport;
use crate::plugin_source::{Instantiated, PluginSource};
use clap_abi::{CLAP_AUDIO_PORT_IS_MAIN, CLAP_NOTE_DIALECT_CLAP};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The fake as a MIDI effect sending every note it is handed back an octave higher.
const TRANSPOSER: &str = "/nowhere/sandboxed-fake-midi-fx.clap";
/// The same with no audio ports.
const TRANSPOSER_WITHOUT_AUDIO: &str = "/nowhere/sandboxed-fake-midi-fx-no-audio.clap";
/// The same, asking for a restart in its first `process` after the load.
const RESTARTING_TRANSPOSER: &str = "/nowhere/sandboxed-fake-midi-fx-restarting.clap";
/// The fake taking notes and sending them back, with no note output port declared.
const NO_NOTE_OUTPUT: &str = "/nowhere/sandboxed-fake-note-input-only.clap";

/// The pipeline delay every load here asks for.
const DELAY: u32 = 256;

/// In the child: the fake CLAP plugin as the MIDI effect `source` names, if it names one.
pub(super) fn fake_midi_effect(source: &PluginSource) -> Option<Instantiated<Box<dyn Effect>>> {
    let path = source.path();
    let known = [
        TRANSPOSER,
        TRANSPOSER_WITHOUT_AUDIO,
        RESTARTING_TRANSPOSER,
        NO_NOTE_OUTPUT,
    ];
    if !known.iter().any(|known| path == Path::new(known)) {
        return None;
    }
    let state = Arc::new(FakeState::default());
    {
        let mut answers = state.answers.lock_ignore_poison();
        answers.push(c"clap.audio-ports");
        answers.push(c"clap.note-ports");
    }
    state
        .note_dialects
        .store(CLAP_NOTE_DIALECT_CLAP, Ordering::Relaxed);
    if path != Path::new(TRANSPOSER_WITHOUT_AUDIO) {
        *state.ports_in.lock_ignore_poison() = vec![(2, CLAP_AUDIO_PORT_IS_MAIN)];
        *state.ports_out.lock_ignore_poison() = vec![(2, CLAP_AUDIO_PORT_IS_MAIN)];
    }
    let note_output = path != Path::new(NO_NOTE_OUTPUT);
    state.note_output.store(note_output, Ordering::Relaxed);
    state.echo_notes.store(true, Ordering::Relaxed);
    state.echo_transpose.store(12, Ordering::Relaxed);
    if path == Path::new(RESTARTING_TRANSPOSER) {
        // The load's warm-up block takes the first.
        state.restarts_in_process.store(2, Ordering::Relaxed);
    }
    let (mut plugin, controls) = fake_effect_sized(state, "Fake MIDI FX", MAX_BLOCK_FRAMES);
    let (native_gui, facts) = crate::plugin_source::detach_effect(&mut plugin);
    Some(Instantiated {
        plugin,
        controls,
        state_refused: false,
        native_gui,
        facts,
    })
}

fn fake(path: &str) -> PluginSource {
    PluginSource::clap(Path::new(path), "com.slimphonic.fake")
}

fn echoing_vst3() -> PluginSource {
    PluginSource::Vst3 {
        so_path: crate::vst3_host::fake_plugin::ECHOING_NOTE_EFFECT.into(),
        class_id: [1; 16],
    }
}

/// `source` in a host child, loaded onto a chain of `role`.
fn sandboxed(source: &PluginSource, role: EffectRole) -> Instantiated<Box<dyn Effect>> {
    instantiate_effect(
        source,
        "MIDI FX",
        RATE,
        None,
        role,
        Hosting::Sandboxed,
        Some(DELAY),
    )
    .expect("the plugin loads in a host child")
}

fn note(kind: TapKind, key: u8, offset: u32) -> TapEvent {
    TapEvent {
        kind,
        key,
        channel: 0,
        note_id: -1,
        a: 100.0,
        b: 0.0,
        offset_frames: offset,
        flags: 0,
    }
}

/// One stopped transport, offline when `exact` (the proxy then waits for the child).
fn transport(exact: bool) -> TransportInfo {
    TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        offline: exact,
        ..Default::default()
    }
}

/// One call of `frames` as a MIDI chain makes it: `notes` in, silence processed, the notes
/// back appended to `out`.
fn call(
    effect: &mut Box<dyn Effect>,
    notes: &[TapEvent],
    silence: &mut [f32],
    exact: bool,
    out: &mut NoteList,
) {
    silence.fill(0.0);
    let transport = transport(exact);
    crate::lock::as_audio_thread(|| {
        effect.set_transport(&transport, 0);
        effect.set_notes(notes);
        effect.process(silence, CHANNELS, RATE);
        effect.take_notes(out);
    });
}

/// `(kind, key, frame, live)` of each note back, `frame` counted from the first call's start.
type Back = Vec<(TapKind, u8, usize, bool)>;

/// Calls of `frames` each, exact, `notes(call)` handing each its notes; what came back.
fn run_calls(
    effect: &mut Box<dyn Effect>,
    calls: usize,
    frames: usize,
    mut notes: impl FnMut(usize) -> Vec<TapEvent>,
) -> Back {
    let mut silence = vec![0.0; frames * CHANNELS];
    let mut out = NoteList::preallocated();
    let mut back = Vec::new();
    for i in 0..calls {
        out.clear();
        call(effect, &notes(i), &mut silence, true, &mut out);
        for event in out.events() {
            assert!(!event.is_bypass(), "never bypass");
            let frame = i * frames + event.offset_frames as usize;
            back.push((event.kind, event.key, frame, event.is_live()));
        }
    }
    back
}

/// A note-on at frame 10 of the first call, its off at frame 20 of the second.
fn on_then_off(call: usize) -> Vec<TapEvent> {
    match call {
        0 => vec![note(TapKind::NoteOn, 60, 10)],
        1 => vec![note(TapKind::NoteOff, 60, 20)],
        _ => Vec::new(),
    }
}

#[test]
fn a_sandboxed_clap_midi_effect_hands_back_the_transposed_notes_it_was_given_one_delay_late() {
    let mut loaded = sandboxed(&fake(TRANSPOSER), EffectRole::Midi);
    assert!(loaded.plugin.has_note_output());
    let back = run_calls(&mut loaded.plugin, 12, 64, on_then_off);
    let late = DELAY as usize;
    assert_eq!(
        back,
        [
            (TapKind::NoteOn, 72, 10 + late, false),
            (TapKind::NoteOff, 72, 64 + 20 + late, false)
        ]
    );
}

#[test]
fn a_sandboxed_effect_without_a_note_output_port_says_so_and_hands_back_nothing() {
    let mut loaded = sandboxed(&fake(NO_NOTE_OUTPUT), EffectRole::Midi);
    assert!(
        !loaded.plugin.has_note_output(),
        "a MIDI chain passes it by"
    );
    assert_eq!(run_calls(&mut loaded.plugin, 12, 64, on_then_off), []);
}

#[test]
fn a_sandboxed_vst3_plugin_on_a_midi_chain_has_its_event_output_on_and_hands_its_notes_back() {
    let mut loaded = sandboxed(&echoing_vst3(), EffectRole::Midi);
    let gui = loaded.native_gui.as_deref_mut().unwrap();
    assert!(
        gui.has_note_output(),
        "the child loaded it as a MIDI effect"
    );
    assert!(loaded.plugin.has_note_output());
    let back = run_calls(&mut loaded.plugin, 12, 64, on_then_off);
    let late = DELAY as usize;
    assert_eq!(
        back,
        [
            (TapKind::NoteOn, 60, 10 + late, false),
            (TapKind::NoteOff, 60, 64 + 20 + late, false)
        ]
    );
}

#[test]
fn the_same_vst3_plugin_on_an_audio_chain_has_its_event_output_off_and_hands_back_nothing() {
    let mut loaded = sandboxed(&echoing_vst3(), EffectRole::Audio);
    assert!(!loaded.plugin.has_note_output());
    assert_eq!(run_calls(&mut loaded.plugin, 12, 64, on_then_off), []);
}

#[test]
fn a_sandboxed_midi_effect_without_an_audio_output_loads_and_hands_its_notes_back() {
    let mut loaded = sandboxed(&fake(TRANSPOSER_WITHOUT_AUDIO), EffectRole::Midi);
    assert!(loaded.plugin.has_note_output());
    let back = run_calls(&mut loaded.plugin, 12, 64, on_then_off);
    assert_eq!(back.len(), 2, "{back:?}");
    assert_eq!(back[0], (TapKind::NoteOn, 72, 10 + DELAY as usize, false));
}

#[test]
fn a_live_key_through_a_sandboxed_midi_effect_comes_back_live_and_a_clip_note_not() {
    let mut loaded = sandboxed(&fake(TRANSPOSER), EffectRole::Midi);
    let live = TapEvent {
        flags: TapEvent::LIVE,
        ..note(TapKind::NoteOn, 60, 5)
    };
    let back = run_calls(&mut loaded.plugin, 8, 64, |call| match call {
        0 => vec![live, note(TapKind::NoteOn, 62, 9)],
        _ => Vec::new(),
    });
    let late = DELAY as usize;
    assert_eq!(
        back,
        [
            (TapKind::NoteOn, 72, 5 + late, true),
            (TapKind::NoteOn, 74, 9 + late, false)
        ]
    );
}

#[test]
fn notes_back_past_what_the_list_holds_are_dropped_and_counted_without_allocating() {
    const FRAMES: usize = DELAY as usize;
    let mut loaded = sandboxed(&fake(TRANSPOSER), EffectRole::Midi);
    let mut silence = vec![0.0; FRAMES * CHANNELS];
    let mut out = NoteList::preallocated();
    let notes: Vec<TapEvent> = (0..8)
        .map(|k| note(TapKind::NoteOn, 40 + k, k as u32))
        .collect();
    // Room for three more note-ons (`NOTE_OUT_CAPACITY`).
    let filler = note(TapKind::NoteOn, 1, 0);
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    call(&mut loaded.plugin, &notes, &mut silence, true, &mut out);
    assert_eq!(out.events(), [], "back one call later");
    for _ in 0..crate::note_log::NOTE_OUT_CAPACITY - 3 {
        out.push(filler);
    }
    let before = counts();
    call(&mut loaded.plugin, &[], &mut silence, true, &mut out);
    assert_eq!(counts(), before);
    assert_eq!(out.events().len(), crate::note_log::NOTE_OUT_CAPACITY);
    assert_eq!(out.take_dropped(), 5);
}

#[test]
fn the_proxy_allocates_nothing_with_notes_going_in_and_coming_back() {
    const FRAMES: usize = 64;
    let mut loaded = sandboxed(&fake(TRANSPOSER), EffectRole::Midi);
    let mut silence = vec![0.0; FRAMES * CHANNELS];
    let mut out = NoteList::preallocated();
    let on = [note(TapKind::NoteOn, 60, 3)];
    let off = [note(TapKind::NoteOff, 60, 40)];
    let mut run = |calls: std::ops::Range<usize>, back: &mut usize| {
        for i in calls {
            out.clear();
            let notes = if i % 2 == 0 { &on } else { &off };
            call(&mut loaded.plugin, notes, &mut silence, true, &mut out);
            *back += out.events().len();
        }
    };
    let mut back = 0;
    run(0..16, &mut back);
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let (before, mut back) = (counts(), 0);
    run(16..1_016, &mut back);
    assert_eq!(counts(), before);
    assert_eq!(back, 1_000, "one note back a call");
}

/// The transposer's note 72 held, its child then stopped: the first call that gets no frames
/// back ends it at its first frame, and nothing else comes.
#[cfg(target_os = "linux")]
#[test]
fn a_stalled_child_ends_the_note_it_was_holding_at_the_first_frame_that_comes_back_late() {
    use super::proxy_tests::{proxy, StoppedChild};
    const FRAMES: usize = DELAY as usize;
    let mut loaded = sandboxed(&fake(TRANSPOSER), EffectRole::Midi);
    let back = run_calls(&mut loaded.plugin, 3, FRAMES, |call| match call {
        0 => vec![note(TapKind::NoteOn, 60, 10)],
        _ => Vec::new(),
    });
    assert_eq!(back, [(TapKind::NoteOn, 72, 10 + FRAMES, false)]);
    proxy(&mut loaded.plugin).settle();
    let stopped = StoppedChild::of(&mut loaded);
    let mut silence = vec![0.0; FRAMES * CHANNELS];
    let mut out = NoteList::preallocated();
    let mut late = Vec::new();
    for _ in 0..2 {
        out.clear();
        call(&mut loaded.plugin, &[], &mut silence, false, &mut out);
        late.push(
            out.events()
                .iter()
                .map(|e| (e.kind, e.key, e.offset_frames))
                .collect::<Vec<_>>(),
        );
    }
    drop(stopped);
    assert_eq!(late, [vec![], vec![(TapKind::NoteOff, 72, 0)]]);
}

#[test]
fn a_restart_in_the_child_keeps_the_note_output_and_its_notes_still_come_back() {
    let mut loaded = sandboxed(&fake(RESTARTING_TRANSPOSER), EffectRole::Midi);
    let mut silence = vec![0.0; 64 * CHANNELS];
    let mut out = NoteList::preallocated();
    let restarts = |loaded: &mut Instantiated<Box<dyn Effect>>| {
        let gui = loaded.native_gui.as_deref_mut().unwrap();
        gui.as_sandboxed_mut().unwrap().host().wire.facts().restarts
    };
    let started = Instant::now();
    while restarts(&mut loaded) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "never restarted"
        );
        call(&mut loaded.plugin, &[], &mut silence, true, &mut out);
        let gui = loaded.native_gui.as_deref_mut().unwrap();
        gui.tick();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        loaded.plugin.has_note_output(),
        "re-learned after the restart"
    );
    let gui = loaded.native_gui.as_deref_mut().unwrap();
    assert!(gui.has_note_output());
    // The restart cycle may void what was in flight: a note well after it comes back.
    let back = run_calls(&mut loaded.plugin, 16, 64, |call| match call {
        8 => vec![note(TapKind::NoteOn, 60, 10)],
        _ => Vec::new(),
    });
    assert_eq!(
        back,
        [(TapKind::NoteOn, 72, 8 * 64 + 10 + DELAY as usize, false)]
    );
}

#[test]
fn a_restart_s_facts_carry_the_note_output_it_left_both_ways() {
    let wire = Wire::new(SharedMemory::create(Wire::BYTES).unwrap()).unwrap();
    let mut facts = ChildFacts::at_load(7, true, true, true);
    wire.publish_facts(&facts);
    assert!(wire.facts().has_note_output);
    let report = RestartReport::Restarted {
        latency: 9,
        has_sidechain: false,
    };
    facts.record_restart(report, [true, false]);
    wire.publish_facts(&facts);
    let read = wire.facts();
    assert!(read.has_note_input && !read.has_note_output);
    assert_eq!((read.latency, read.restarts), (9, 1));
    facts.record_restart(report, [false, true]);
    wire.publish_facts(&facts);
    let read = wire.facts();
    assert!(!read.has_note_input && read.has_note_output);
    assert_eq!(read.restarts, 2);
}

/// Holds one level from each note-on's frame (its key / 128) until its note-off, on one channel
/// only, so two tracks panned centre share the master and stay apart.
struct KeyLevel {
    channel: usize,
    level: f32,
    pending: Vec<(u32, f32)>,
}

impl KeyLevel {
    fn new(channel: usize) -> Self {
        Self {
            channel,
            level: 0.0,
            pending: Vec::with_capacity(64),
        }
    }
}

impl Instrument for KeyLevel {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_at(note, velocity, 0, 0, false);
    }
    fn note_off(&mut self, note: u8) {
        self.note_off_at(note, 0, 0, 0, false);
    }
    fn note_on_at(&mut self, note: u8, _: u8, _: u8, offset: u32, _: bool) {
        self.pending.push((offset, f32::from(note) / 128.0));
    }
    fn note_off_at(&mut self, _: u8, _: u8, _: u8, offset: u32, _: bool) {
        self.pending.push((offset, 0.0));
    }
    fn render(
        &mut self,
        output: &mut [f32],
        channels: usize,
        _: u32,
        gain_l: f32,
        gain_r: f32,
        _: &TransportInfo,
    ) {
        self.pending.sort_by_key(|&(offset, _)| offset);
        let mut next = 0;
        for (k, frame) in output.chunks_exact_mut(channels).enumerate() {
            while let Some(&(offset, level)) = self.pending.get(next) {
                if offset as usize > k {
                    break;
                }
                self.level = level;
                next += 1;
            }
            frame[self.channel] += self.level * [gain_l, gain_r][self.channel];
        }
        self.pending.clear();
    }
    fn reset(&mut self) {
        self.level = 0.0;
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// `source` as a slot of the MIDI chain, hosted as `hosting` says.
fn midi_slot(source: &PluginSource, hosting: Hosting) -> Arc<EffectSlot> {
    let loaded = instantiate_effect(
        source,
        "MIDI FX",
        RATE,
        None,
        EffectRole::Midi,
        hosting,
        Some(DELAY),
    )
    .expect("the plugin loads");
    EffectSlot::from_parts(
        "MIDI FX".to_string(),
        source.clone(),
        loaded.controls,
        loaded.plugin,
        loaded.native_gui,
        loaded.facts,
        None,
    )
}

fn placed(note: u8, start: u32, length: u32) -> PlacedMidiNote {
    PlacedMidiNote {
        note,
        start_beat: start as f32 / 24_000.0,
        length_beats: length as f32 / 24_000.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }
}

/// A track into Master playing `notes` on `instrument` behind `slot` on its MIDI chain.
fn track_with(
    engine: &AudioEngine,
    id: u64,
    instrument: Box<dyn Instrument>,
    notes: Vec<PlacedMidiNote>,
    slot: Option<Arc<EffectSlot>>,
) -> Arc<TrackHandle> {
    let track = engine.add_track(id);
    track.set_instrument(Some(instrument));
    track.set_midi_notes(notes);
    track.set_output_gain(100.0);
    track.set_pan(50.0);
    track.set_routes_to_master(true);
    track.midi_effects.edit(|slots| slots.extend(slot));
    engine.commit_routes();
    track
}

fn fake_engine() -> (AudioEngine, FakeDriver) {
    let (backend, driver) = FakeBackend::new((RATE, RATE));
    let engine = AudioEngine::with_backend(Box::new(backend)).expect("the fake device opens");
    (engine, driver)
}

/// Two tracks play the same notes, the left one behind `left`'s MIDI effect in a host child,
/// the right one behind `right`'s in-process; freewheeling (so the child is waited for) in
/// blocks of `block`, played, the master.
fn left_and_right(left: &str, right: &str, block: usize) -> Vec<f32> {
    let (engine, driver) = fake_engine();
    let notes = || vec![placed(60, 1_000, 3_000), placed(64, 5_000, 1_000)];
    let sandboxed = midi_slot(&fake(left), Hosting::Sandboxed);
    let in_process = {
        // The child's fake, built here.
        let loaded = fake_midi_effect(&fake(right)).unwrap();
        EffectSlot::from_parts(
            "MIDI FX".to_string(),
            fake(right),
            loaded.controls,
            loaded.plugin,
            loaded.native_gui,
            loaded.facts,
            None,
        )
    };
    let level = |channel| Box::new(KeyLevel::new(channel));
    track_with(&engine, 1, level(0), notes(), Some(sandboxed));
    track_with(&engine, 2, level(1), notes(), Some(in_process));
    engine.set_playing(true);
    driver.set_freewheeling(true);
    let mut master = Vec::new();
    while master.len() < 2 * 12_000 {
        assert!(driver.pump(block));
        master.extend(driver.output());
    }
    master
}

fn channel(master: &[f32], channel: usize) -> Vec<f32> {
    master.chunks(2).map(|frame| frame[channel]).collect()
}

/// The sandboxed transposer's notes arrive `D` frames late and its slot reports `D` more
/// latency, so compensation holds the in-process track back as much: the two play the same
/// samples, for blocks that divide `D` and blocks that do not.
#[test]
fn a_track_behind_a_sandboxed_transposer_stays_sample_aligned_with_one_behind_it_in_process() {
    for block in [64, 96] {
        let master = left_and_right(TRANSPOSER, TRANSPOSER, block);
        let (left, right) = (channel(&master, 0), channel(&master, 1));
        let onset = left.iter().position(|s| s.abs() > 1e-6);
        assert!(onset.is_some(), "{block}: the notes sound");
        let bits = |s: &[f32]| s.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&left), bits(&right), "{block}-frame blocks");
    }
}

/// A sandboxed slot with no note output passes the track's notes through untransposed, as the
/// same plugin in-process does.
#[test]
fn a_track_behind_a_sandboxed_effect_without_a_note_output_hears_its_notes_untransposed() {
    let master = left_and_right(NO_NOTE_OUTPUT, NO_NOTE_OUTPUT, 256);
    let peak = |c| channel(&master, c).into_iter().fold(0.0f32, f32::max);
    assert!(peak(1) > 0.0, "the notes sound");
    assert_eq!(peak(0), peak(1), "the same keys, untransposed");
}

/// What a listening slot saw, on the engine's output frames: the first frame its audio sounds
/// and every note-on `(key, frame)` it was handed.
#[derive(Default)]
struct Heard {
    audio_onset: Option<u64>,
    ons: Vec<(u8, u64)>,
}

/// An audio effect that takes a track's notes and watches its own input.
struct Listener {
    heard: Arc<Mutex<Heard>>,
    block_start: u64,
    notes: Vec<TapEvent>,
}

impl Effect for Listener {
    fn set_transport(&mut self, transport: &TransportInfo, _: u64) {
        self.block_start = transport.frame_clock;
    }
    fn set_notes(&mut self, notes: &[TapEvent]) {
        self.notes.clear();
        self.notes.extend_from_slice(notes);
    }
    fn process(&mut self, buffer: &mut [f32], channels: usize, _: u32) {
        let mut heard = self.heard.lock_ignore_poison();
        if heard.audio_onset.is_none() {
            let first = buffer.chunks(channels).position(|f| f[0].abs() > 1e-6);
            heard.audio_onset = first.map(|f| self.block_start + f as u64);
        }
        for note in self.notes.iter().filter(|n| n.kind == TapKind::NoteOn) {
            let at = self.block_start + u64::from(note.offset_frames);
            heard.ons.push((note.key, at));
        }
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A sandboxed MIDI effect's latency (the pipeline delay included) is the number the source's
/// log is late by: a slot on the track it feeds gets the transposed note on the frame the
/// source's audio for it reaches the slot.
#[test]
fn a_slot_taking_notes_from_a_track_behind_a_sandboxed_midi_effect_gets_each_with_that_tracks_audio(
) {
    let (engine, driver) = fake_engine();
    let heard = Arc::new(Mutex::new(Heard::default()));
    let listener = EffectSlot::new(
        "Listener".to_string(),
        fake("/nowhere/listener.clap"),
        Vec::new(),
        Box::new(Listener {
            heard: heard.clone(),
            block_start: 0,
            notes: Vec::with_capacity(64),
        }),
        None,
    );
    listener.set_live(crate::effects::SlotInput::Midi, Some(1));
    let receiver = engine.add_track(2);
    receiver.set_output_gain(100.0);
    receiver.set_pan(50.0);
    receiver.set_routes_to_master(true);
    receiver.effects.edit(|slots| slots.push(listener));
    let source = track_with(
        &engine,
        1,
        Box::new(KeyLevel::new(0)),
        vec![placed(60, 1_000, 3_000)],
        Some(midi_slot(&fake(TRANSPOSER), Hosting::Sandboxed)),
    );
    source.set_routes_to_master(false);
    source.set_route_targets(vec![(receiver.clone(), 100.0)]);
    source.set_note_listeners(1);
    engine.commit_routes();
    engine.set_playing(true);
    driver.set_freewheeling(true);
    for _ in 0..(12_000 / 64) {
        assert!(driver.pump(64));
    }
    let heard = heard.lock_ignore_poison();
    let onset = heard.audio_onset.expect("the source sounds in the slot");
    assert_eq!(
        heard.ons,
        [(72, onset)],
        "the note with its audio, not {DELAY} after"
    );
}

/// Every note the instrument gets: `(key, on)`.
struct Recording(Arc<Mutex<Vec<(u8, bool)>>>);

impl Instrument for Recording {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_at(note, velocity, 0, 0, false);
    }
    fn note_off(&mut self, note: u8) {
        self.note_off_at(note, 0, 0, 0, false);
    }
    fn note_on_at(&mut self, note: u8, _: u8, _: u8, _: u32, _: bool) {
        self.0.lock_ignore_poison().push((note, true));
    }
    fn note_off_at(&mut self, note: u8, _: u8, _: u8, _: u32, _: bool) {
        self.0.lock_ignore_poison().push((note, false));
    }
    fn render(&mut self, _: &mut [f32], _: usize, _: u32, _: f32, _: f32, _: &TransportInfo) {}
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A transposer's child killed while its 72 sounds: once the slot's check notices, the next
/// block ends 72 on the instrument and the chain passes the next note through as written; a
/// new instance (what Restart builds) transposes again.
#[test]
fn a_child_dying_mid_note_ends_the_note_then_the_chain_passes_notes_through_until_a_restart() {
    let (engine, driver) = fake_engine();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let notes = vec![
        placed(60, 1_000, 200_000),
        placed(64, 30_000, 1_000),
        placed(67, 60_000, 1_000),
    ];
    let slot = midi_slot(&fake(TRANSPOSER), Hosting::Sandboxed);
    let instrument = Box::new(Recording(heard.clone()));
    let track = track_with(&engine, 1, instrument, notes, Some(slot.clone()));
    engine.set_playing(true);
    driver.set_freewheeling(true);
    let pump_to = |frame: usize, at: &mut usize| {
        while *at < frame {
            assert!(driver.pump(256));
            *at += 256;
        }
    };
    let mut at = 0;
    pump_to(20_000, &mut at);
    assert_eq!(*heard.lock_ignore_poison(), [(72, true)]);

    slot.with_native_gui_mut(|gui| gui.as_sandboxed_mut().unwrap().host().kill());
    let started = Instant::now();
    while slot.failure().is_none() {
        assert!(started.elapsed() < Duration::from_secs(5), "never noticed");
        slot.with_native_gui_mut(|gui| gui.tick());
        std::thread::sleep(Duration::from_millis(10));
    }
    pump_to(45_000, &mut at);
    assert_eq!(
        *heard.lock_ignore_poison(),
        [(72, true), (72, false), (64, true), (64, false)]
    );
    let processor = slot.processor.lock_for_test();
    assert!(!processor.has_note_output(), "it passes notes through");
    drop(processor);

    let restarted = midi_slot(&fake(TRANSPOSER), Hosting::Sandboxed);
    track.midi_effects.edit(|slots| slots[0] = restarted);
    heard.lock_ignore_poison().clear();
    pump_to(75_000, &mut at);
    assert_eq!(*heard.lock_ignore_poison(), [(79, true), (79, false)]);
}
