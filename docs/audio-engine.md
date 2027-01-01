# Audio engine: the engine, the clip player and the frozen player in full

Moved from `src/audio/CLAUDE.md` so it does not load with every audio file. Read the section for
the code you are changing before you change it. The real-time rules stay in `src/audio/CLAUDE.md`
and hold for all of this.

## The engine

**Audio engine** (`audio.rs`) — runs on the backend's callback
thread: `EngineProcess` is the `audio_backend::Process` every stream
calls once per block, `mix_callback` per sub-block of at most
`MAX_BLOCK_FRAMES`. The engine never names a platform API; a stream
reports xruns and errors through `StreamEvents` (the
dropout counters), and stamps every block on the engine's monotonic
`FrameClock` (blocks and frames, kept across stream rebuilds; its
block count is the watchdog's heartbeat). Each block also records
when its first frame is heard (`FrameTiming`, from the callback time
and reported output latency) and, per rendered block, its output
frame and song position plus where playback last started and
stopped (`take_timing::TransportStampCell`, a seqlock of plain
atomics): what frame-exact takes are resolved from. Real-time-safety
rules: those under "Real-time rules" above, plus these engine-only ones:

- **The capture queue.** `drain_live_events` pushes a `CapturedEvent` for every live event
  whose `LiveSource` is recordable, at the moment it is delivered to the instrument, dated
  by `BlockCapture::beat_at` (across a mid-block wrap too) into one engine-wide
  `rt_handoff::BoundedMpsc` (`live_events::CaptureQueue`). The push allocates nothing and
  never waits: a full queue drops the event and counts `midi_capture_dropped`. The GUI
  drains it once a frame (`drain_captured`). Each block's stamp carries `block_start_ns`
  and the previous block's, so `TransportStampCell::beat_at_ns` can date an arrival that
  falls before an unseen wrap.

- **The loop wraps to a range, at its exact frame.** The GUI pushes
  the song end (`set_song_end_beats`) and the loop range
  (`set_loop_range`: both ends packed in one `AtomicU64`,
  `schedule::AtomicLoopRange`, so no torn pair; `(0, 0)`
  without a range: the whole song, `valid` false) every frame. One pure function, `schedule::
  wrap_plan`, decides each block: a pass ends at the range end while
  the audio-thread latch `RoutingScratch::wrap_to_range` is set, else
  at the song end, and every wrap lands on the range start and sets
  the latch. The latch is re-decided from the playhead (`pos < end`)
  only on a seek, a fresh Play, a range change and when recording
  stops, never per block: a block ending exactly on the range end (or
  a tempo rescale rounding onto it) would otherwise play on to the
  song end. A range that is NaN, negative, empty or shorter than the
  block in samples is ignored (`LoopSamples::resolve`). After a wrap
  the scheduler chases notes and sample clips that span the range
  start (`schedule_block`). While a take of either kind runs that began outside the loop
  range, the transport never wraps (`set_take_flags(audio, midi)`,
  `schedule::no_wrap(recording, started_in_range)`, `started_in_range` judged once on the
  first block after no take ran, needing a drawn range (`LoopSamples::valid`; a range drawn over the whole song counts); a lead-in before the range counts as
  inside, a second take joining does not re-judge); a take that began inside it loops over
  the range and the transport keeps wrapping. The callback stamps each wrap of an audio take
  (`take_timing::PassStampCell`, written beside the transport stamp in `mix_callback`): the
  wrap count, reset when the audio take rises, and for the first 13 wraps the output frame
  it fell on, the range-start beat it went to and the block's lateness. Each GUI frame
  (`follow_loop_passes`) reads them: at the 13th wrap every running audio take gets
  `StopAnchor::At` that stamp (its file ends where pass 14 would begin; a wrap before the take's
  first frame is no pass of it) and the transport stops as the Stop button does; `finish_take`
  leaves a take that already has a stop alone.
  Plugins get the cycle this block plays (`TransportInfo::
  loop_start_beats`/`loop_end_beats`: the range, or its start to the
  song end past it), reported inactive while the transport does not wrap
  (`TransportInfo::no_wrap` clears `looping`: CLAP `IS_LOOP_ACTIVE` off; VST3 `kCycleValid`
  without `kCycleActive`).
  MIDI clock out relocates to the range start at a wrap, and the
  metronome clicks the song's beat units on each side of a wrap.
  `stop_at_loop_end` (`set_stop_at_loop_end`, a plain `AtomicBool`, read
  Relaxed once per block, only where a wrap is due) turns that wrap into a
  stop: the playhead parks on the range end and `playing` clears. Clip play
  sets it when its range leaves the audible window; a block crossing the
  end plays up to one block past it. No allocation, no lock.
- **Anchored start** (`seek_anchored(beats, at_ns)`, `pending_anchor_ns`): one heard time for
  every sync (`block_clock::anchor_lead_ns`: the callback time plus output latency plus the
  master lateness). An anchor already past when its block is heard (up to `MAX_ANCHOR_AGE_NS`)
  starts the song that far in. An anchor still ahead holds the transport: while the block ends
  before the anchor is heard, `begin_block` renders it as stopped (silence from the tracks, no
  notes, playhead unmoved) and puts the seek back with `compare_exchange` on `pending_seek`, so
  a newer GUI post wins; the anchor is only read, never taken, while held. An anchor more than
  the anchor's own limit ahead (`pending_anchor_ahead_ns`, set by the caller that posted it: `seek_anchored` passes `MAX_ANCHOR_AHEAD_NS`, 2 s, and an Ableton Link launch passes `seek_anchored_within` two bars plus 1 s) is not waited for (applied at once, as one that old is). The hold applies also while the transport does not play yet (the caller posts the seek first and plays after, and a block between must not take the seek and lose its anchor), and `anchor_split_frame` uses the same limit. An anchor
  inside a callback cuts it: `process` finds the first frame heard at or after the anchor
  (`anchor_split_frame`) and `render_in_blocks` ends a chunk there, so the chunk before holds and
  the chunk from it starts the song on its exact frame (the callback's extra hardware outputs,
  which only a single chunk can write, are lost for that one callback and counted). With no
  anchor pending a block pays two atomic loads in `process` and one in `begin_block`'s seek test.
- **`beats_played`** (`RoutingScratch`, stamped as `latest_beats_played`): the beats played
  since the latest start, each playing block adding what it advanced along the map. Loop wraps and
  seeks neither reset nor rewind it; a start resets it. `beats_played_heard_at(ns, map)` carries
  the latest stamp on exactly as `song_beat_heard_at` does. `heard_beats_at(ns, map)` returns
  the song beat and the beats played from one read of the stamps.
- **Ableton Link tick** (`link_sync/audio.rs`, `LinkAudio::tick`; GUI side `docs/session-model.md`,
  `app_link_sync.rs`): at most one per callback, in `mix_callback` right after the block's clock
  (`begin_block`, the stamp) exists and before the clock-out and any track renders; workers never
  call Link. `process` records when the callback's first frame is heard (callback time plus
  output latency plus master lateness, `scratch.link_heard_ns`) and none is recorded for a render
  or freewheeling, so those make no tick. With Ableton Link off the cost is one relaxed load
  of `LinkAudio::active`. The tick may: read Link's lock-free session state (`captureAudioSessionState`),
  do arithmetic on that stack copy, apply the GUI's request once (tempo, align, launch,
  play/stop; each request carries an epoch the stamp echoes) and, only then, commit
  (`commitAudioSessionState`: lock-free triple buffers and a `notify_one` without the mutex, a futex
  wake at most). It may not allocate, lock or create Link objects. The session sits in a
  `SessionCell` behind an owner claim (`compare_exchange` on an atomic flag): a stalled old
  callback of a replaced stream, or the GUI's `app_tick` while no callback runs, that finds the
  claim taken skips its Link call. The handle reaches the callback through `Published`
  (`slot.refresh()` then `current()`); the GUI publishes `None` to withdraw it and drops the
  session, which joins Link's threads, only on the GUI thread, once the callback installed the
  change (`LinkAudio::disable`, `collect`). The tick reads our clock before and after the Link
  call and drops a stamp when the two differ by over 50 us (`dropped_stamps`); a good stamp
  goes to the GUI through a `SeqCell` with the epoch, our clock at the middle of the call and the
  applied align (the song beat Link was asked to put on its timeline and the beats played at
  that block). An align needs a block that plays (`BlockPlay`, read after the flag and only when
  no seek is pending); without one the request waits for the next. A launch carries its own beat
  and is evaluated later by 20 ms plus two callback periods, so the start it makes is not already
  late when the GUI hears of it. The C++ side's audit is `third_party/ableton_link/README.md`;
  `alloc_counter` sees only Rust's allocator.
- **The anchored start that lies ahead** is the Link launch's engine half: Link answers with an
  instant up to a bar away, the GUI posts the start with `seek_anchored_within(beat, at_ns,
  max_ahead_ns)`, and the callback holds, splits at the anchored frame and starts the song there
  (the bullet above). Re-posting a moved instant while it waits replaces the anchor.
- **Render mode** (`audio/render.rs`, Export): `AudioEngine::
  begin_render(RenderJob)` drops the device stream, sets
  `EngineShared::render` (`RenderMode`, off for playback) and runs a fresh
  `EngineProcess` on an `OfflineStream` at the project rate and the
  playback block size. While it is on, `mix_callback` never wraps (as
  during a take past its range, but plugins see neither recording nor a cycle: loop
  beats 0), mixes no preview or metronome, sends no MIDI clock, drops
  live events and live input (drained, never heard) and reports no CPU
  load; at the stop beat (the range end, `render::stop_offset` per block)
  `schedule_block` schedules up to it and ends every clip note on that
  frame, nothing starts after, and automation holds; `playing` stays on
  so tails ring out and no plugin sees a transport change. The first
  block runs stopped and is thrown away (the Stop reset and the panic
  land there), so a render equals Play from a Stop at the range start,
  bit for bit; `begin_render` also empties the compensation delays. The
  sink drops the first `master_path_latency + master chain latency`
  frames (both read after the first playing block; `master_path_latency`
  is what `compute_latency_compensation_into` returns, stored per block),
  writes the range and the tail (`TailMode`) to a temporary float WAV,
  and watches the cancel flag. The master sum skips an edge whose gain is exactly 0 (the sidechain-only cable, a Reference track's cable: a NaN there would otherwise be NaN x 0 in the mix; bit-identical for finite input), and a Reference track's output stage is unity (`TrackHandle::set_outside_mix`, staged from the kind each frame: no fader ramp, no output pan law), so its tap, `output` and meters carry one level. A Reference also has its own `metering::LevelMeter` (`TrackHandle::level_meter`, a `Mutex<Option<_>>`, the source of its curve on Master's chart): `track_mix` pushes the final block after the peak readings through `push_level_meter`, which returns at once unless `outside_mix` is set and otherwise `try_lock`s (a miss skips that block's push), then stores short-term LUFS and dB(A) in two atomics (its dB is the existing peak pair); it does not run in an offline render (the meter outlives streams, unlike Master's, so an export's audio would be left in a reference curve). `settle_reference_meters` (`app_ab.rs`, once per frame) is the one writer: `TrackHandle::sync_level_meter` builds the meter for a Reference, replaces it when the stream's rate changed and removes it when the track stops being one, freeing the old one on the GUI thread; no other track has one. Cost: per Reference two K-weighting biquads and a 6-pole A-weighting filter per channel per frame, two logs per block; every other track one flag load. Stems ride the same pass: `render_tracks`
  copies each stem track's post-fader block, after its compensation
  delay, into a preallocated `StemTaps` buffer (in `RenderMode`, the
  callback only `try_lock`s it); the sink writes one temp file per stem,
  trimmed by `master_path_latency` alone, and the ring-out ends only when
  the master and every stem are quiet. A main pass that writes a master has one more tap,
  `TapPoint::PreClip`, filled by `render_master` at the meter point (only while rendering: a
  playback block copies nothing); the sink counts frames above `|x| > 1.0` in it, trimmed by
  path plus chain latency (not the hard clip's delay), as `Overs` in file frames. `end_render` (GUI, per frame) finishes:
  the render thread joined, render mode off, the transport stopped where
  it was with every plugin reset; the app then switches every plugin back to real time
  (`restore_after_render`) and only then `reopen_after_render` rebuilds the device stream and
  reports the dropout counters' growth, so a live callback never meets an offline plugin. Meanwhile the transport commands are
  ignored, stream rebuilds refused, the watchdog stands aside,
  `is_playing` reads false and `playhead_beats` the return position, and
  `output_timing` isn't fed the render's synthetic times.
- **A hardware return's latency is the Input Bus's own latency.** `TrackHandle::return_latency`
  (frames, one atomic) joins `own_latency()`, so `compute_latency_compensation_into` delays every
  other path to Master by it and the returned audio lines up with the dry signals, sample-exact
  on the fake backend. The GUI writes it (`app_bus_hardware::publish_returns`): the pair's applied
  latency while the Bus plays live, 0 while its take track plays takes. It is capped at
  `MAX_COMPENSATION_SAMPLES`, what the delay lines hold; nothing else in the engine changes.
- Owns the master mix, per-track routing graph (any track can route
  to any other, 1-to-N fan-out — resolved as a topological sort each
  block, see `plan_routing`'s own comment on why; plugin delay
  compensation delays a track feeding a Bus or Group to that sum's
  latest input, and the tracks going to Master to the latest path
  there, `compute_latency_compensation_into`), transport, and the
  oversampled hard-clip on the master bus (`oversampling.rs`, on `waveshaping::HalfbandStage` — clips
  at a higher rate than the output, then filters back down, so the
  clip's own harmonics don't fold back as aliasing; every block, clipping
  or not, leaves it `oversampling::latency_frames` late: 7, 11, 13 frames at
  2x, 4x, 8x, which Export's trim includes). The output stream
  is 32-bit float, so there is no master-bus dither.
- A slot behind latency sees the song position its audio carries: the
  chain gets the input's lateness (instrument + `incoming_max_latency` +
  sidechain wait; only a route with gain above 0 makes its target late, a sidechain rope or
  notes-only route at 0 does not) and shifts the transport per slot
  (`TransportInfo::delayed`, also the automation read for a slot's
  parameter). A sidechain tap is as late as its source's effective
  latency; the consumer's input waits for a slower source
  (`sidechain_wait`, a real latency of that track), a faster one is
  delayed per slot (`stereo_delay.rs`). Master never waits; a late source
  there is counted (`sidechain_misaligned_blocks`).
- **A track's own sound waits for the latest audible cable that actually reaches it.** A cable
  that closes a loop is not waited for (`incoming_max_latency` still counts it, pinned by the
  golden digests). Before the received sum is added, the track's own sound (instrument, clip
  player, dry-frozen file, live input) is delayed by the largest effective latency among its
  audible forward in-edges, through `TrackHandle::own_sound_wait` (a `StereoDelay`, up to
  `MAX_ALIGN_FRAMES`, longer counted in `sidechain_misaligned_blocks`), and the received sum
  by the track's instrument latency (`received_wait`, only with such an edge), so both reach
  the chain `instrument + incoming` late. Each of these lines and `sidechain_wait` is skipped at
  a wait of 0 (bit-identical to no line) and emptied when it did not run in the block before
  (`StereoDelay::ran_before`, the block serial: a wait that was 0, a muted or wet-frozen
  track), so a rising wait or an unmute never plays audio from before. An Input Bus with a hardware return skips the own-sound
  wait: its return is already lined up with what feeds it. The Master has neither delay. A track whose only cables to other tracks carry no
  audio is aligned to the Master arrival; a Master edge at gain 0 (a Reference's computed cable)
  still counts. Dragging an audible cable from a late track to exactly 0 drops the receiver's
  latency at that instant, a step as any latency change.

- **The note log** (`TrackHandle::note_out`, `note_log.rs`). While an effect
  takes a track as its MIDI source (`note_listeners`, kept by the GUI) the
  track's notes go through `RecordingSink`, a decorator implementing
  `Instrument`, so `schedule_block`, `drain_live_events` and
  `sweep_note_offs` kept their signatures; it forwards to the real
  instrument and appends to a preallocated `Mutex<Vec<TapEvent>>`
  (`NOTE_OUT_CAPACITY` 2048), cleared at the start of the track's render
  (also when muted) and sorted by offset (insertion sort, no allocation).
  An empty instrument slot, or a missed instrument lock, still logs the
  song's clip notes through no instrument (live keys stay queued); an
  unlistened track writes nothing. A receiving slot copies the log
  (`copy_note_log`, `try_lock`, only from a track that routes to the slot's
  owner, is not muted and is listened to) into its `NoteInput`, which
  delays it by `slot_late` less the log's lateness. The log holds the notes
  after the MIDI chains, so it is late by their latency, one number per
  track and block (`TrackHandle::note_log_lateness`: its own chain when it
  runs, plus its Group's when it plays the Group's output, which holds its
  own notes back as long; frozen or not), stored beside the log and returned
  by `copy_note_log`; a source later than the slot waits nothing and counts
  in `sidechain_misaligned_blocks`, as a late sidechain does. A full log or queue drops and counts
  `midi_events_dropped` (also on the `[smoke]` line). **One admission rule
  for every queue that carries notes** (`note_queue::admit`; the live ring,
  a CLAP/VST3 instrument's pending list, the log, the delay queue): an event
  has a class, `Release` (note-off, sustain off, all-notes-off: taken while
  the queue holds fewer than `cap + HELD_NOTE_SLOTS`), `Note` (below `cap`)
  or `Expression` (bends, pressure, CCs, curve points: below `cap -
  NOTE_RESERVE`, 256), so expression traffic never costs a note and a
  note-off always fits. Each queue is allocated at `cap + HELD_NOTE_SLOTS`
  (`NOTE_LOG_ROOM` for the log and its copies) so a release never grows
  anything; `cap` is the named constant, never `Vec::capacity()`. No allocation, no
  blocking lock; `logging_a_block_allocates_nothing` and
  `delivering_notes_to_a_slot_allocates_nothing` hold it.

**The MIDI effects stage** (`audio/midi_stage.rs`). A track's MIDI effects chain
(`TrackHandle::midi_effects`, an `EffectChain` with `EffectRole::Midi`) runs on its notes before
the instrument hears them; `midi_stage::runs` (a slot, and the chain on) decides it, one relaxed
load for an empty chain, and is the same rule the GUI asks (`TrackHandle::midi_effects_run`).
- **Where.** At the sites where `render_track` feeds notes (under the instrument lock, in a frozen
  block, in a block whose lock was missed), never before the lock: the live-key ring has one
  consumer, whoever holds that lock, so on a missed lock live keys stay queued as before. The
  block's notes go into a collecting `RecordingSink`, are split on `TapEvent::BYPASS` (a clip
  whose MIDI effects box is off; the scheduler keeps the bit per pitch beside the note-off
  deadline, so the off carries it too), the rest run slot by slot (`EffectChain::process_notes`:
  `set_notes`, `process` on a silent buffer whose audio is discarded, `take_notes`), and the two
  are merged in time order (at one frame the chain's output first) and replayed into the
  instrument and the note log with each event's own `LIVE` flag. A slot that is bypassed,
  missing, without a note output or whose lock is missed passes its input through (a missed
  lock counts in `lost_effect_lock`). The lists and the silent buffer are `MidiStageScratch`, one
  per `TaskScratch`, allocated once.
- **Held notes** (`StageKeys`, per track). Two bits per (channel, key): held by the chain's
  output, held by a bypassing note. An off from one path is swallowed while the other holds the
  key; the chain's own ons and offs otherwise go as the plugin sent them. The chain's keys are
  force-ended at the next block that holds the instrument wherever its plugins stop being called
  or are reset: the chain empty or off, a slot added, removed, moved, bypassed or restarted
  (`EffectChain::note_shape`), Stop, panic, mute, freeze. At a loop wrap or a seek nothing is
  forced: the input's offs reach the plugin and it ends its own notes. An instrument replaced or
  restarted clears both sets (`forget`).
- **Latency.** A chain's slots delay its notes by their latency, so `instrument_latency_in_use`
  adds `midi_effects.total_latency_samples()` (0 while frozen: the file holds it) and delay
  compensation lines the track up. Notes that go around the chain are held back as long by a
  `NoteDelayLine` (`StageDelays::bypass`; 768 note-ons plus `HELD_NOTE_SLOTS` releases by `note_queue::admit_with`, about 90 KB a track, due on the output frame clock, never
  passing a queued event of its own key), so a bypassing clip stays in time behind a sandboxed or
  otherwise latent MIDI effect. Stop, panic, mute and freeze send what a line holds that ends
  sound and drop its note-ons; a seek drops held-back ons of the song before it; a chain that
  stops running flushes its line at frame 0. The note log is written after the chain and carries
  its lateness (above).
- **The live hold** (`StageDelays::hold`, a `LiveHold`: a third `NoteDelayLine` and a shift
  per (channel, key)). Play helpers' Grid assist holds a live note-on back until its target;
  the rule is `BlockCapture::hold_frames`. It
  acts in one place, `TrackHandle::drain_live_events_filtered` (reached through `consume_live`), before the MIDI effects and
  every route (a Group's drain in the pre-pass, a member's own line behind a latent Group chain
  adds to it). While a block has a rule or the line holds something, every popped event goes
  through the line in one `pass_with` (it runs with an empty ring too, so a held note sounds on
  its due frame): a note-on by the rule, noting the shift it got (later behind a queued event
  of its key, so a re-press waits behind the earlier note), its off and its expressions by that
  shift, controllers and pitch bend at once. A latch release's off (`LiveSource::latch_release`,
  the latched notes a key press replaced) is timed as a note-on at its offset, ending its
  key's shift, so with Latch and Grid assist on the old chord ends on the frame the new key
  starts, its offs first (the line keeps push order at one frame), and a MIDI effect never
  sees an empty chord between them. Accepted: the offs and the new on are separate pushes, so
  a block boundary between them has them judged at different offsets (rarely a different
  zone). A source with no device is never held. Otherwise
  every event goes at once and a note-on sets its key's shift to 0, so no stale shift delays a
  later off. The recorder gets every event at its arrival, before the line. Stop, panic, reset,
  mute, render and freeze (`LiveFate::Discard`, `ReleasesOnly`) send what the line holds that ends sound at
  frame 0 and drop its ons; an instrument swap clears it; a seek and a loop wrap flush nothing
  (every event in it is live). A full line refuses the note-on and counts it; its off goes at once.
- **A track that sat out starts clean.** Muted (a solo elsewhere is the same mute) or frozen,
  its instrument is reset at its first block back (`instrument_skipped`, `reset_sounding`: the
  queued live events stay) and the clips' and Group's sounding notes are chased; muted or
  wet-frozen, its effect chain is too and the latency lines emptied
  (`EffectChain::sit_out_block`; a chain switched off empties its lines at once and resets when it
  is switched on). The compensation, alignment and sidechain lines empty themselves after any
  block they did not run in (`StereoDelay::ran_before`). So no tail from before is heard, and a
  live key held through a mute stops sounding at the unmute (the recorder still gets its
  release; pressing it again plays). The one exception is a LADSPA effect: the format has no reset
  that is safe on the audio thread, so its own tail plays on.
- **The live ring's fate** (`track_handle::LiveFate`, `TrackHandle::consume_live`): each block settles a
  track's live ring in one call per site, always while holding the instrument lock, so the
  ring has one consumer (a missed lock leaves the keys queued for next block). `Play`: every
  event reaches the instrument and the recorder. `ReleasesOnly`: a muted track with an
  instrument, the recorder gets everything, the instrument only note-offs. `CaptureOnly`: a
  muted take track (or a muted track with no instrument), the recorder only. `Discard`: a
  render and a frozen track, dropped unrecorded, the live hold's pending offs sent.
- **Grid assist's rule** (`live_events::GridHold`, in `BlockCapture::grid`). The GUI publishes
  one atomic, `EngineShared::grid_assist` (the Top menu's division while the MIDI dialog's Grid
  assist is on, 0 when off; `publish_midi_notes`, stored when it changes); `render_tracks` reads
  it once per block with the song's swing (`song_swing::current`, the one store the CLAP swing
  extension reads too) into `GridHold`, which is `Some` only while the transport plays (not
  counting in) and no render runs. A key is dated on the beat the recorder gets
  (`BlockCapture::beat_at`, after a wrap inside the block in the new pass); its zone is judged
  on that beat un-swung (`Swing::unwarp`) by `grid_assist::held`, a late key gets 0, an early
  one waits for its target (`grid_assist::target_beat`) swung again (`Swing::warp`), the frames
  from its song sample to the target's through the block's `SongClock`. The cycle: when the
  block's transport wraps (`begin_block` exports `BlockClock::cycle`, `(start, end)` of the
  pass as `wrap_plan` ends it: the range end once latched, else the song end; `None` while a
  take runs on past the end or clip play parks there), a target at or past `end` sounds on the
  wrap's frame, `frame(end)`, where the song goes on from `start`, so a downbeat played just
  before the loop turns sounds on the loop's first frame. Accepted: a tempo-map install does
  not remap a held key's due frame (it lands off the new grid by at most a step times the
  tempo change), and a seek does not drop a held key (it sounds at most a step later).
- **A Group's chain: the pre-pass.** A Group with instruments below it has a MIDI chain too.
  While it runs, `app_midi::note_sink` sends the Group's notes (its clips, takes, patterns, Play,
  live keys, clip play, the audition) to the Group itself; while it is empty or off, straight to
  the members (`track_hierarchy::midi_destination`), as before: two paths, kept on purpose
  (`docs/design-notes.md`, 20261113 MIDI effects). On the caller, before the graph runs,
  `track_mix::run_group_chains` runs each such Group's notes through its chain once per block
  into `TrackHandle::group_out`, and each linked member (the first 16 of its destination, staged
  as `GraphRoutes::note_group`) plays that output, flagged `BYPASS | GROUP`, before its own chain,
  merged with its own notes in time order. The member's own notes wait in `StageDelays::own` by
  the Group chain's latency, which counts as each member's (`group_midi_latency`) and never as
  the Group's. A Group's force-ends go into `group_out` as offs at frame 0; a member passes a
  Group off only for a key it holds from the Group (`StageKeys::group`), so each gets it once,
  and an unlink, a mute or a Groovebox Play that takes the instrument ends what it holds.
- **Sleep.** A MIDI-chain slot loads kept awake (`PluginReadouts::keep_awake`): a MIDI effect's
  audio is silent by nature, so the quiet-output rule would put it to sleep between notes. Its
  own sleep request is not honoured either; the wrapper has no sleep checkbox for it.
- `midi_stage_tests.rs` and `midi_stage_tests/group_chain_tests.rs` hold the behaviour (no
  allocation, parallel equals serial); `bench_mix_callback` has an empty-chain and a one-slot case.

**A Group's MIDI chain and its members.** A Group some instrument takes its notes from runs them
through its MIDI chain once per block, in the pre-pass (`run_group_chains`), into `group_out`,
which each member plays as its own notes (`feed_group` in `render_track`, each event admitted by
`StageKeys::admits_from_group`, which also notes the keys whose note goes around the member's own
chain). A member's Group keys end in one function, `TrackHandle::end_group_keys`, each on the path
its note took: muted, a note that went around its chain gets its off straight to the instrument,
and one that went through a running chain of its own is ended by that chain's force-end, on the
key the chain made; a link gone or changed (an unlink, a Groovebox Play taking the instrument)
sends each off into the stage, through the chain or around it. The pre-pass also keeps `SoundingNotes` (`midi_stage.rs`, on the
Group's `StageKeys`): per channel and key whether the output holds the note sounding, its
velocity and its `BYPASS` and `LIVE` flags, folded from `group_out` before its write guard goes
and cleared by a reset of the Group; a track that feeds no member keeps none. A member that sat
out blocks muted or frozen (`TrackHandle::group_chase_due`, raised by the reset on the way back)
chases at its first block that feeds the instrument: each note that sounded before this block, is not a live key's
and is not held from the Group gets a note-on at frame 0 through the same admission as a fresh
Group note, and its off arrives as usual. A note whose on is in this block's `group_out` is fed
from there, not chased; a block whose pre-pass did not fold postpones the chase. Mid-note
expression values are not restored: the chased note starts plain and takes the next point the
Group sends.

**Two sources on one key.** Between sources (a Group's output, the member's own clips, live keys)
there is no rule: each source's ons and offs reach the instrument as written and the instrument
decides. Inside one clip the newest note owns the key (`cut_same_key_overlaps`, below).

**Two notes on one key of one track.** The newest note owns the key. A new note on a sounding key
re-attacks as ever (the older voice's off, then the new on, both at the new note's start) and
the key ends at the new note's own end; the older note's later end sends nothing and is never
restarted, not by the catch-up after a seek, a wrap or a tempo change. It is done where the list
is built, not on the audio thread: `PlacedNotes::new` (`schedule/placed_notes.rs`) and
`clip_alone_notes` (`app_clip_preview.rs`, the audition and clip play) call
`cut_same_key_overlaps`, which sorts by start and cuts, per key, each note's length at the next
same-key start (its curve points at or past the cut dropped); of notes starting together the
longer, then the louder, is kept. One O(n) pass per publish, GUI side. The stored clips, the
piano roll and `published_curved_notes` keep the uncut notes; generators, performed notes
(Strum, Flam, Humanize, Arp) and swing pass through the same list and follow the rule. So
`queue_onset` books each note's own end, the catch-up chases only a dark key, and a point is sent
while a clip note holds its pitch (`own_note_holds`): a superseded note's cut end is at or before
the newer start, so nothing of it is chased. A live key released over a clip note
restarts that note on the release's own frame, after the live off (`restart_frame`: the drain
records the off's frame, `TrackHandle::live_off_frame`, since the producer darkens the key long
before the off arrives), until the clip's own end; a clip note that starts under a key released
later in the same block starts behind that release; a Group's note against a member's own is the
case above.

**The engine follows the stream.** A server may grant another rate than the one asked
(JACK's is its graph's), so the engine does not own the rate: `rebuild_stream` compares the
granted rate with `plugin_rate`, the rate every plugin was last activated at, and when they
differ it reactivates the instruments and effects and the master clip's oversampling once, on the
main thread with no stream running. Every rebuild path (a setting changed, the watchdog, a
backend event, a fallback) goes through it, so none can leave plugins at the old rate.

**Backend events.** A backend tells the engine what happened outside the blocks through
`StreamEvents` (all callable from a thread that may not allocate): `xrun` and `stream_error`
count; `shutdown` and `reset_requested` (a rate change) write their reason into a `RebuildReason`
(a fixed byte array, not a `String`) and ask for a rebuild, which the GUI's per-frame pass runs
and whose reason the Status bar shows; a take then ends cleanly, keeping and placing what was
written; `latency_changed` makes the timing fit discard the step instead of reading it as
drift; `freewheel` pauses the fit and refuses a take, because the wall clock says nothing
about frames then; `input_feed_missed` counts a capture device whose lock was busy.

**Lost output links.** Under JACK the main outputs are links, which PipeWire may drop on a
suspend or an output device switch while the callback keeps running (meters move, nothing is
heard, the watchdog sees a healthy stream). The GUI's per-frame pass calls `check_output_links`
(`app_transport.rs`) at most once a second (`PerfReadouts::output_links_checked_at`):
`AudioStream::output_links` is `Lost` when no main output port has any link, and then
`relink_outputs` makes one attempt per port with no wait, to the remembered non-empty routing if
a target of it is there, else the default playback ports (`ports::links_to_restore`, the choice
`start` makes). The Status bar and the log say "Audio output was disconnected; reconnected to
<client>." or, once per loss, "Audio output is disconnected; no playback device found."; a loss
mended from outside says "Audio output is connected again.". With `SLIMPHONIC_JACK_AUTO_RECONNECT`
set to `0`, `false`, `off` or `no` (`env_switch::parse`, read once at startup into
`PerfReadouts::jack_auto_reconnect`) a loss is not relinked, only said once: "Audio output is
disconnected; automatic reconnect is off (Settings > Audio… > Reconnect audio).". The Audio dialog's
"Reconnect audio" relinks with the 2 s retry under JACK and recreates the stream
(`rebuild_stream`) on cpal (`AudioEngine::reconnect_outputs`). A backend whose output is a device reports `Unchecked` and is
never relinked; the extra outputs of an Output Bus are not checked.

**`AutoBackend`** (`audio_backend/auto.rs`) holds every candidate the OS built and an `auto_order`
(JACK, then cpal). Under the `Auto` policy the first that opens is the selection and it is sticky:
it stays until `retry_preferred` (the popup's Retry after a fallback) or a policy change. A failed
`open` advances the selection once and returns the error; `rebuild_stream` then opens once more on
the new selection, with fresh callbacks, so a machine without a JACK server starts on cpal in one
rebuild and the Status bar says why. `Only(name)` never falls back. A `BackendReport` names the
running backend and why, for the popup, the `[smoke]` line and the cost log.

**Timing.** A backend describes a block by a `BlockTiming` (`audio_backend/mod.rs`: callback time,
output latency, device buffer, the backend's deadline when it has one, the nanoseconds spent
delivering inputs), which `run_block` copies into the `DuplexBlock`. The cause log writes the
slack against each: `slack_c_ns` is the deadline minus the callback's start and its whole load
(inputs plus `process`) when the backend gave a deadline (JACK), `slack_b_ns` the device buffer's
headroom, `slack_a_ns` the output latency's.

**Worker priority.** The parallel graph's workers must run at the callback's priority, or a
worker preempts the thread waiting for it. A backend whose callback priority is known when it
builds the stream (cpal) hands out role constants (`WorkerPriority::RoleConstants`). One whose
callback is raised later (JACK) hands out a `CallbackPriority`, and the engine reports its
state: `Pending` (not settled yet: the graph stays serial), `Known(p)` (the workers join at
exactly `p`; the first frame it is known, `follow_worker_priority` republishes the worker context
under a new generation, costing each worker that changes class one RealtimeKit action) or
`NotRealtime` (the graph stays serial, logged once). The cap on workers counts the backend's own
busy threads (`AudioStream::backend_threads`) like the capture threads, so the pool leaves them a core.

## Hardware Buses (`audio/hardware_bus.rs`)

A Bus given hardware (`Track::hardware`, `app_bus_hardware.rs`) is an ordinary Bus to the engine plus one
published target. An **Audio Output Bus** has `TrackHandle::hardware_out` (the slots of its left and right
ports, or one slot for mono): in `render_tracks`' sum, its post-fader output (the samples `record_stem` sees)
is added to the backend's extra-output buffers for those slots (`DuplexBlock.extra_outputs`, handed whole to
the callback's single chunk) and **not** to Master; the GUI stages no Master edge and no track edge for an
Output Bus (`stage_routes`), and a render has no hardware to feed. It plays no effects: the Bus window
refuses to make a Bus with effects an Output Bus, and refuses effects dropped on one (the MIDI and audio effects
pane shows a line instead of the chain), so the engine has no special case. A **MIDI Output Bus** has
`TrackHandle::midi_out` (a `NoteOutQueue` and the wire channel): `render_track` copies the note log of every
track roped into it that rendered earlier this block (`copy_note_log`; the GUI keeps those tracks' `note_listeners`
above zero, `sync_midi_inputs`) and pushes each note, controller and pitch bend, on the Bus's channel, due at
`callback_ns + output_latency_ns + offset - note lateness` (the log's, above: when its song frame is
heard, never before; one already past goes at once); expressions have no 3-byte form and are dropped. An
**Input Bus** is a Bus with an `AudioInputBinding` (`Track::accepts_audio_input`): the existing input stage
monitors the port through the chain and fader. The GUI publishes all of it in `sync_hardware_buses` (once a
frame, when any Bus's hardware changed): the extra-output list to the stream (`Err("needs JACK")` on cpal; the
engine keeps the list and asks every stream it opens afterwards, so a switch to JACK carries it), a
`NoteSender` per MIDI Output Bus (Stop releases what each holds, `release_midi_output_buses`).

An Output Bus whose hardware returns into an Input Bus (the rope, `Track::returns_from` on the Input Bus) is a
**latency-only edge**: `GraphRoutes::returns_to` (staged by `publish_returns` beside the Master edge) gives
`compute_latency_compensation_into` an edge Output Bus to Input Bus that never joins `out_edges` or the audio
sum. The Output Bus is then delayed to the Input Bus's latest source instead of to Master, and the Input Bus's
effective latency is the send's plus the round trip (`return_latency`) plus its own chain, so a dry track to Master
waits for the return. An Output Bus without a rope is a sink aligned to Master (a monitor out). A panicked block
zeroes the extra-output buffers as it silences the main pair.

A latency measurement's **ping** (`TrackHandle::ping`, a `Published<Option<Arc<Ping>>>`) is five frames of the
output frame clock (`HardwareBlock::first_frame`) chosen by the GUI. `track_mix` hands a track that has one to
`hardware_bus::play_ping` before anything else and skips the track's normal send, so an Output Bus sends only the
pings for as long as one is published: an Audio Bus adds the preallocated click into its slots at the ping's
offset (one loop over the click, nothing scanned), a MIDI Bus pushes a note-on due at that frame and a note-off
50 ms later. Each ping that starts whole stamps the frame and the heard time on the `Ping` (atomics), which the GUI
reads; a ping that began in an earlier block than the engine saw it, or that no slot had a buffer for, is not stamped.

## The clip player (`audio/clip_player.rs`)

A Sample or Recording track has no instrument: the engine plays its clips
itself. The GUI resolves them with `clip_mix::resolve_track` (the one rule the
Tracks lane draws from too), pairs each with its decoded buffer and publishes a
`ClipSchedule` on `TrackHandle::clip_schedule`; the audio thread only plays it.

- **Beats in the schedule, frames per block.** Positions are beats and frames; a
  schedule carries the `map_generation` it was resolved with. When that is the installed
  map's, the frames are played; otherwise each block converts the beats of the clips near
  the run through the installed map, so a tempo change is heard in the next block.
  The trim offset and fade lengths are fixed in frames until the GUI republishes.
- **The wrap split is shared.** `wrap_split::for_each_run` cuts a block at the
  loop wrap into runs of consecutive song frames; the clip player and the frozen
  player both play per run, from song time, never from `playhead_samples`.
- **Top-down weights.** Active clips are walked topmost first: `w = g * R`, then
  `R *= complement(g, r)` (`ResolvedClip::envelope_in`, `clip_mix::complement` = `-r g + sqrt(1 - g^2 (1 - r^2))`):
  each clip plays its own fades and the complement of the clips above it, with no per-crossfade law tag.
  `r` is the clip's `r_in` while the frame is inside its fade-in, else `r_out` (`ResolvedClip::complement_in`):
  the zero-lag correlation with the clip that fade crosses (the lower of the channels both clips sound in,
  steps of 1/64, the first 3 s of the overlap), measured on the GUI in `ClipAudio::fade_correlation`
  and cached by sample, source offsets and length. It is measured on the drop, not during a drag (a held
  miss is 0 and the clip is rebuilt on release). 0 is equal power
  (unrelated audio), 1 equal gain (a cut clip's two halves, no +3 dB bump). A block
  is split into runs where no clip is in a fade, declick or ramp, so a run is a copy
  times a constant per clip, and a clip in its body ends the walk. Only fade runs evaluate
  curves.
- **The discontinuity ramp.** After a start, seek, loop wrap or tempo rescale
  the output ramps in over 3 ms. Its state is two atomics on the `TrackHandle`,
  counted in frames, so a render and a playback give the same samples at any
  block size. The edge declick is a separate project switch; this ramp is not.
- **Where it runs.** In `render_track`, after the track's instrument slot and
  before the live external input; it adds into the track's scratch. A frozen
  track skips it (`stand_down`), as does a stopped transport. No allocation, no
  lock; at most `MAX_ACTIVE` (64) clips sound in a block, the topmost win.
- **Decoding** is the GUI's: `app_clip_audio.rs` decodes each placed sample on a
  worker into `decoded_audio::DecodedAudioCache`, shared with freeze, at the
  device rate. A clip without its buffer yet is silent.

## The frozen player (`audio/frozen.rs`)

A frozen track plays a rendered buffer (device rate, interleaved stereo, frame 0
at song sample `start_sample`) instead of its plugins. `render_track` calls
`FrozenAudio::copy_block` at the buffer's tap: `Dry` replaces the instrument,
`Wet` replaces the instrument and the effect chain too (what routes into a wet
track is not folded in). Latency is 0 for what the file replaces
(`own_latency`, `incoming_max_latency`). The loop wrap is `wrap_split`'s. The
render that makes the buffer is `track_render.rs`: an ordinary offline render
with no master and `Dry`/`Wet` stems, each tap trimmed by its own lateness, then
cropped to its audible stretch on beat lines. Session side (menus, the modal
render, stale marking, the `frozen/` files): `docs/session-model.md`,
`app_freeze.rs`.

## The Master stage and its chart meter

`render_master` runs, in this order: the Master's effects, the pan, the **meter point**
(`metering::LevelMeter`), the Browser's sample preview and the metronome (both after the meter
point, so neither passes the Master chain, its delay or the readings, and neither plays in an
export; the preview adds at `PreviewPlayer`'s Preview gain, -24..0 dB, default -6, a
`smoothing::LinearRamp` across each block; the Browser's preview is a whole buffer or a `PreviewStream`; a stream made `with_gain` plays at that gain alone, no Preview gain: the Listen tool's one sample clip, which the GUI renders through the clip player (`render_clips`: gain, fades, edge declick; `Start::Ramped` for the first second at the press, `Start::Steady` chunks of half a second topped up once a frame while under a second is queued, `app_listen::ClipFeed`) with the track's fader and pan as the stream's gain), the oversampled hard clip, then the knob VUs and the
smoke run's peak hold (both post-clip). The chart's three readings are taken at the meter
point: peak dBFS before the clip (overs show above 0), and short-term LUFS (K-weighted,
channels summed, the same as Export's `LoudnessMeter`, over the last 3 s: thirty 100 ms sub-blocks, silence
until they have passed) and dB(A) over the last 400 ms (four of them), held in fixed arrays, so they do not depend on the buffer size. The click
and a Master pan's effect on it are not in the readings; a mono output is one channel, more
than two measure the first pair; a non-finite sample reads as 0.

**The A/B stage** (`audio/ab_stage.rs`) sits right after the meter point and before the preview,
the metronome and the clip: one atomic (`EngineShared::ab_source`, 0 = the song, else a track id;
`AudioEngine::set_ab_source`) says whose block is heard. It reads the listened Reference's
`TrackHandle::output` of this block (a Reference is a track with `outside_mix`; Master waits for
every track before `render_master` runs, in the serial and the parallel order alike), runs it
through a preallocated `StereoDelay` by Master's chain latency (so song and reference are at
the same song position), and mixes `song * (1 - x) + reference * x`, `x` a 5 ms
`smoothing::LinearRamp`. At rest on the song nothing is touched (one atomic load per block); at
rest on the reference the song is replaced. A listened id that is no rendered Reference this
block (deleted, not yet staged, a busy lock) heads for the song; a switch from one reference to
another, and a change of Master's latency, pass through the song, and a reference fades in only
once the delay line holds `latency` frames of it. It never changes the meter point (chart, LUFS,
pre-clip dB, Export's capture), and is skipped, and dropped, while rendering (Export, stems,
Freeze, Bake); the post-clip VUs follow what is heard. Off asks nothing of Master (the latency
is a closure, called only when the stage works). The delay is stereo: on an output of more than
two channels only a reference's first two are aligned. A Master latency above `MAX_ALIGN_FRAMES`
is clamped, so the reference is then early. Switching on starts after Master's latency. A lost
reference block re-arms the line (`filled` back to 0) so its zeros are never heard; at latency 0
the fade-out against that one block is a one-block step. A block wider than the buffer's capacity
(`MAX_BLOCK_FRAMES * MAX_GRAPH_CHANNELS` samples) leaves the song at once and never allocates.

**The pair tap** (`TapLayout::StereoPair`, `effects.rs`): the Slim Meter Bridge's slot carries a
`SpectrumTap` of four lanes per frame, main L/R and second L/R. `EffectChain::process_with_notes`
captures the main input before the slot runs, the slot's second input after `align_sidechain`
(exactly what the plugin's "Compare with" port receives, so both are sample-aligned at the Bridge;
zeros without a pick) and hands the block over in `push_post`, in the same `walk_slots` visit as
every tap. It is fed whether or not the transport plays and NOT while rendering (`TapLayout::is_fed`;
`ChainTaps::rendering` is the flag the A/B stage reads): an Export or a Freeze through a Bridge
copies and pushes nothing, and the stamp stands still. Whether the frames are the song is the GUI's
call (`MeterBridge::drain`'s `playing`). Its transfer ring holds 32,768
frames (about 512 KB), enough for an idle GUI's 100 ms between drains at 192 kHz. A song without a Bridge has no tap
and pays nothing; with one, a block costs three `try_lock`ed copies into the preallocated scratch
and one push of the four lanes to the transfer ring (no allocation; a missed lock skips that
block's frames, a full ring refuses and counts them). The GUI drains it every frame while the slot
exists, window open or not (`app_meter_bridge.rs`), so the ring never fills; the GUI-side history
holds `SPECTRUM_RING_CAPACITY` frames (about 2.7 s at 48 kHz).

## A bypassed effect keeps its latency

An audio chain's latency sums (`total_latency_samples`, `latency_before_slot`, `sidechain_wait`) count every slot, bypassed
or not; a MIDI chain still skips a bypassed slot (its bypassed notes pass undelayed). A slot with latency (and no own bypass parameter, outside a MIDI chain) owns a
`LatencyLine` (`audio/latency_line.rs`, allocated on the GUI thread when the latency is stored, `EffectSlot::store_latency`),
fed its input every block. `walk_slots` asks the line (`begin`) whether the plugin runs: Running, Fading (plugin runs while a
3 ms crossfade moves to the line), Bypassed (plugin not called, the line's delayed input is the output), Refilling (the plugin
runs on live input again, output stays the line's for `latency` frames, then a crossfade back), Filling (a latency that
appeared or grew while the slot was dry: the input passes dry until the line holds `latency` frames, one shift of that
size). The plugin is reset when it runs again after Bypassed or Filling (`take_reset`). A missed plugin lock plays the
line for the block and refills after. A latency change (`store_latency`) hands the old line's newest frames and phase to
the new one. A render (`clear_latency_lines`) and a track back from a mute or a wet freeze (`clear_lines_pending`,
honoured also while the chain is off) clear the lines.
