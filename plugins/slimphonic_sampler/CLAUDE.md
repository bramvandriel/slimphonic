# Slim Sampler

The bundled Sampler: a CLAP instrument on `resampling` (voices, envelope, interpolation),
`sample_asset` (the asset, edits, `MarkerSet`, `LoopedSampleSource`), `stretch` and `onsets`.
Design history: `docs/design-notes.md`, "G. Sampler". Real-time rules: `src/audio/CLAUDE.md`.
`lib.rs` holds only the shared state (`Shared` for every thread, `AudioState` for the audio
thread), the `clap_plugin` vtable with `process`, and the extension lookup. One concept per
file; every file opens with what it owns and what it does not.

## Map

| File | Owns |
|---|---|
| `src/lib.rs` | `Shared`, `AudioState`, `process` (`event_walk`: events applied on their frame, rendered in between), `activate`/`reset`, latency, the extension lookup, the descriptor. Plugin-specific glue. |
| `src/params.rs` | Param ids, the one `PARAM_SPECS` table, the `Params` atomics, `envelope_params`, value-to-enum conversions, `value_to_text`. |
| `src/notes.rs` | `Pending` events (a note-off enters the Release when the Envelope is on or the loop is Forward or Ping-Pong, `Params::note_off_releases`; an Envelope-off one-shot ignores it, and an Until Release voice plays on to Play End and ends there), which voices an address names, `AudioState::apply` (note-on at a start frame, off, choke; in Slicer mode a key's slice with its end and fades, One-shot or Gate, Mono, and a choke that fades), a key's playback ratio, `NOTE_END` events. |
| `src/note_names.rs` | `clap.note-name`: "Slice 1" .. "Slice N" on the keys that hold a slice in Slicer mode, none in Playback; the host's `changed` once per change of the named keys. |
| `src/regions.rs` | Marker params as fractions of the playing sample, its own length L (`sample_frames`; a mirrored asset is 2L), the play region and loop in frames (`markers`, `loop_settings`, Slicer's none while a slice voice still fades after the switch to Playback), a slice's span (a reversed one in the mirror). |
| `src/render.rs` | `render_segment`: every voice from the installed asset, band-limited copies on the cubic path. |
| `src/derive.rs` | The `sampler-derive` worker: `DeriveRequest`, `build_derived` (`sample_asset::bake` for the edits, stretch and tune, then the band-limited copies; in Slicer mode `sample_asset::with_mirror` on the asset and on each band copy), its second job (the raw sample's ranked onsets, `OnsetStore`, `find_onsets`; `request_callback` when found), `DeriveShared`, start and stop. A job runs under `catch_unwind`: a panicking build leaves no result and the thread goes on; the request is remembered in `DeriveShared::failed` (an offline render gives up on it at once), and one `clap.log` error line per burst of failures (the Status bar; cleared by the next good build) says notes above the root play unfiltered. A request is not retried until it changes. |
| `src/derive_link.rs` | `process`'s side of the worker: `request_derive` at block end, `drop_stale_build` at `reset` (a build the params no longer call for is retired; one that fits stays), `install_derived` at block start (voices keep their musical place and pitch, Step and Fine counted once whether the build carries them, a mirror voice in the mirror; a mirror-less build waits while a slice voice still plays in the mirror; an offline render, Export's `clap.render`, waits at block start for the build it asked for, `offline_build`, so its bits never depend on the worker's timing, only for a build asked for after the mode went offline and for one bound per request, `gave_up`; where live the switch to a band-limited copy lands whenever the worker is done; offline too, a note event asks and waits at its own step of the event walk (`offline_derive_at_event`), before the note is struck (so it is struck on the build the knobs call for) and again for its cutoff, so a note's first frame already plays the band-limited copy, whatever the block size, and sounding voices switch copies hard at that frame; a worker that failed or gave up leaves the note raw. What is still block-dependent offline: the request that raises the cutoff again when the fastest voice ends lands at the next block start or event, and a Param event's request waits for the block end). |
| `src/sample_swap.rs` | `SamplerSwap` over the `Shared::swap` mailbox and back to the main thread (with the sample's resolved slice table, and a waiting newer one installed right after it), `offer_asset` (a Slicer slicing by Onsets finds them there, and gets its mirrored build there, installed with the sample), `install_pending_swap`, the voice pool built for a sample. |
| `src/sample_source.rs` | The default tone and decoding a file. |
| `src/state.rs` | `clap.state`: version 6 only (params, sample path, slice table; an older one is refused and the host restores params by name and the sample as raw PCM), the raw-PCM blob; a state naming the sample already playing changes only the params and the table. |
| `src/slices.rs` | The slice table the plugin owns (`SliceMain` behind `Shared::slices`): `resolve_slices` on the main thread (ranked onsets when Slicer mode slices by Onsets, else a provisional Play Start; each start snapped back to a zero crossing of the raw mono sum; the base key written at the first complete resolve), `PlayedSlices` (fixed-size, tagged with the asset generation) to `process` through `Shared::slice_install` and `install_slices` (an older generation retired, a newer one waits in `AudioState::slices_waiting` for its swap), re-resolving when Sample Tempo, Play Start, Play End, Mode or Remove DC move (`ResolvedFor`, one callback), and `com.slimphonic.sampler.slices`. |
| `src/ports.rs` | `clap.audio-ports`, `clap.note-ports`. |
| `src/playhead.rs` | `com.slimphonic.sampler.playhead`, the panel's playhead fraction (a mirror frame f read as 2L - f). |
| `src/*_tests.rs` | Tests, one file per concern; each opens with `use super::*;` (the crate root). |
| `src/note_off_tests.rs` | Tests: the note-off for every Envelope switch and Loop Mode, a note shorter and longer than a block. |
| `src/slices_tests.rs` | Tests: the slice table as state, the extension, the four Slicer params. |
| `src/slicing_tests.rs` | Tests: resolving where the sample arrives, the detector's two ways in, the base key, the zero-crossing snap, generations (C1), Sensitivity on a break. |
| `src/slice_play_tests.rs` | Tests: slice playback, and Playback mode pinned bit for bit (`playback_mode_without_a_steal_renders_bit_for_bit_as_before_slice_playback`). |
| `src/slice_stop_tests.rs` | Tests: every way a slice stops is a fade (one test each), `reset` and a swap still cut, `clap.note-name`. |
| `src/bake_pin_tests.rs` | Tests: every kind of build pinned bit for bit (Windows hashes). |
| `src/mirror_tests.rs` | Tests: the mirror in Slicer mode and none in Playback, reverse per slice, the way back to Playback, memory given back. |
| `src/slice_active_tests.rs` | Tests: a slice switched off has no key (the keys close up over it), no key plays it, the note names skip it, Play Through runs on through it. |

## Slicer mode

The Sampler has two modes, set by the Mode param (id 35; stepped, not automatable, because a
Mode change rebuilds the sample): **Playback** plays the whole sample from its markers, as
it always did; **Slicer** cuts it into slices, each on its own key. The app's panel draws
both (`docs/ui-layout.md`, "Sampler"). Design and decisions: `docs/design-notes.md`,
"20261115. Slicer".

- **The slice table is plugin state, not params.** `sample_asset::SliceTable` (method,
  knobs, manual points with gain, pitch and reverse, suppressed positions, base key, White
  keys) is saved in `clap.state`, version 6 only: an older state is refused, and the host
  brings the parameters back by name and the sample as raw PCM, with one load warning per
  Sampler track. Three more params play slices, all automatable: Slice Trigger (One-shot,
  Gate), Slice Voices (Poly, the default, or Mono) and Play Through (ids 32-34).
- **`com.slimphonic.sampler.slices`** is a host-private main-thread extension beside the
  playhead one: `get_settings`/`set_settings` carry `SliceTable::to_bytes` (a `set` that
  does not read whole is refused, nothing changed); `get_slices` gives the resolved slices
  (`ClapSamplerSlice`: stored point, played start and end, key or -1, gain, pitch, reverse,
  manual) and `ClapSamplerSlicesInfo` (count, `over_max`, `keys_over_127`, base key,
  `provisional`); `get_onsets` gives the ranked onsets with their strengths, or -1 while
  they are being found (asking starts the job; the panel polls). The app's side is
  `ClapMainThread::sampler_slice_table`, `set_sampler_slice_table`, `sampler_slices` and
  `sampler_onsets`.
- **Where slicing runs.** `onsets::detect_ranked` runs at load (`offer_asset`) only for a
  Sampler in Slicer mode whose method is Onsets, so such a Sampler, and an export, is sliced
  from its first block (about 0.5 s per minute of audio). Otherwise it runs lazily, as a
  second job of the derive worker, when the onsets are first asked for; until they come a
  Slicer by Onsets plays a provisional table (Play Start alone). `resolve_slices` runs on
  the main thread over the raw sample and snaps each start back (`CrossingSearch::Backward`,
  within `SLICE_SNAP_WINDOW_SECS`, never past the slice before) to a zero crossing of the
  mono sum, less the DC offset when Remove DC is on; the base key is written at the first
  complete resolve in Slicer mode and then holds. A `set`, or a change of Sample Tempo, Play
  Start, Play End, Mode or Remove DC (`ResolvedFor`, one callback), resolves again; the
  result goes to `process` through a `Mailbox` tagged with the asset generation: a table
  for an older sample is retired, one for a newer sample waits in `slices_waiting` and is
  installed right after its swap. A state naming the sample already playing changes only
  the params and the table, so undo cuts no voice; the plugin never drops points on a new
  sample (the app's swap path clears them).
- **Slice playback** (`notes.rs`). A note-on plays its key's slice through one
  `VoicePool::note_on_slice`: its start through `played_fraction`, an end on every voice
  (the next slice's start, or Play End for the last slice and under Play Through), the
  slice fades, the sample's pitch plus Step, Fine and the slice's pitch (Root and Key track
  do not apply), velocity times the slice's gain, never a stretcher (Keys Keep Tempo is off
  in Slicer mode, latency 0). No Loop, no pool-wide play end. Every way a slice stops is a
  fade, never a cut: its end (over the envelope's Release while the Envelope switch is on, read
  at the note-on and never past the slice's length less its fade in, else the slice fade-out), a Gate note-off (the envelope's Release, or the slice fade-out
  with the Envelope switch off), Mono (the sounding slices fade as a new one starts), a
  choke or a wildcard note-off, a steal or a lowered Polyphony (the pool's steals fade in
  both modes, `resampling::STEAL_FADE_SECS`; so is the Keys Keep Tempo key that takes a stretcher from the oldest stretched voice), and a Mode change (5 ms, both ways). Two stated exceptions cut: `reset` on Stop and a
  sample swap. The whole-sample Reverse is Playback's alone (`Params::edit_toggles`).
- **The mirror** (reverse per slice). Every build made in Slicer mode has a backwards copy
  of the finished asset (after edits and stretch, band copies included) appended, so frames
  `L..2L` are the mirror and a reversed slice `[a, b)` plays forward over `[2L - b, 2L - a)`;
  no build made in Playback mode has one. Reversing a slice is only a table edit. `Derived::
  sample_frames` is L, the sample's own length, wherever a fraction becomes a frame. Back to
  Playback, the mirror-less build waits while a slice voice still plays in the mirror
  (`mirror_still_playing`, those voices faded with `fade_out_ends_from`), then the mirror is
  freed with the old build. `AudioState::plays_as_slicer` is the one rule for the pool's
  settings across a switch: they follow the voices still sounding from the other mode, so
  a slice struck within the 5 ms after a switch from Playback plays under Playback's
  settings (forward, if reversed) until those voices are gone. A reversed slice under Play
  Through runs on backwards to Play Start.
- **Which key plays which slice** is decided in one place, `SliceTable::resolve`: the
  active slices take the keys from the base key in order (chromatic, or White keys); a slice
  switched off (`Slice::active`, a manual point's flag) keeps its place and stays a cut but
  gets no key, so the keys after it move down and the automatic base key counts the active
  slices only. `PlayedSlices::by_key`, the note names, the panel's strip tints and the slice
  clip all read `Slice::key`. Play Through runs on through a slice switched off: it means
  "no trigger", not silence in the sample.
- **`clap.note-name`** (`note_names.rs`): "Slice 1" .. "Slice N" on the keys holding a
  slice in Slicer mode, none in Playback; a slice switched off has no name and the others
  keep their numbers.
- **Tests a change here keeps green:** `playback_mode_renders_bit_for_bit_as_before_slice_
  playback` (pinned hashes: Playback mode never changes by accident) and
  `playback_after_a_round_trip_through_slicer_mode_renders_bit_for_bit`; one fade test per
  way of stopping (`slice_stop_tests.rs`, plus the end and Gate in `slice_play_tests.rs`);
  the mirror tests (`mirror_tests.rs`).
