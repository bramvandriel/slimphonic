# Plugin sandbox (`plugin_sandbox/`)

Loaded when a file under `src/plugin_sandbox/` is read. Crash-isolated hosting: a third-party
plugin the user sends out of process runs in a host child (our own binary under
`SLIMPHONIC_PLUGIN_HOST`); the app keeps a proxy (`SandboxedEffect`, the audio half) and
`SandboxedGui` (the `NativeGui`, which owns the child). The output is the in-process output `D`
frames late, bit for bit. **The full mechanism, rule by rule, is `docs/plugin-hosting.md`
"Sandbox"** (Map rows too); read the bullet for what you change. The plan, with what each unit
builds, is `plans/20261112.PluginSandbox.md` ("Units", "Decisions": Bram's must-keeps).

## Invariants (the ones a change breaks first)

- Every word in the shared block (`wire.rs`) has one writer; the reader clamps the other side's
  word and reads no pointers. A child is untrusted: a wild `done_end`, `done_seq` or ring end must
  never make the app copy outside the mapping.
- The proxy's audio half allocates, frees, locks and waits on nothing (a render's bounded
  `wait_done_end` aside). `src/audio/CLAUDE.md` "Real-time rules" bind it.
- `D` only grows. Void frames (below `void_until`) of an effect keep the input in place.
- One request/reply channel (`link.rs`, numbered, 2 s fallback); never a second channel.
- A spawn happens on the GUI thread only (`PR_SET_PDEATHSIG` follows the spawning thread), through
  `web_catalog::tools::spawn_plugin_host`; OS calls stay in `src/platform/`.

## Where the app touches it

- Load: `app_tracks::instantiate_effect_slot` → `hosting_for` → `plugin_sandbox::instantiate_effect`.
- Per frame: `app_plugin_host.rs` `service_slot` (`take_child_news`, the failure line) and
  `app_tracks.rs` `poll_plugin_params` (edits back through `SandboxedGui`).
- Render: `audio/render.rs` `RenderSink::block` / `progress.fail`; `audio::note_stalled_plugin`.
- Stop / reactivate: `EffectChain::apply_panic` / `reactivate_all` (`effects.rs`).
- Notes: `HeldNotes`, `push_tap_events` (`clap_host/note_events.rs`), `note_input.rs`.
- Saves: `EffectSlot::save_state`, `plugin_host.rs` `save_state`, `app_project_io.rs` `plugin_to_data`.
- The failure look reuses the missing-plugin UI (`ui/missing_plugin_ui.rs` `failed_notice`,
  `MissingAction::Restart`).

## Testing

- Force a bundled plugin out with `hosting_for(.., Policy::IncludeBundled)`; production never
  sandboxes a bundled plugin.
- Rigs: `proxy_tests.rs` (`pub(super)` helpers: load sandboxed and in-process side by side, run
  ragged calls, compare shifted by `D`), `param_tests.rs`, `engine_tests.rs` (`AudioEngine` on
  `FakeBackend`, `FakeDriver::set_freewheeling`), `failure_tests.rs` (`Rig::new(name)`: the real app
  with a temp copy of the probe; `StoppedChild` guard for SIGSTOP/SIGCONT), `child_tests.rs`
  (`run_job`: one job in the child without its loop).
- Plugins that exercise a path: Wummsgeber (transport, tempo ramp, loop wraps), Compressor
  (sidechain: its hidden "Sidechain" switch is set through a state), Triadic Synth loaded as an
  effect (notes), Saturation (plain audio, Drive/Tone for automation), `slimphonic_test_probe`
  (Self Edit, Crash, Hang, Stall: the fault triggers act only inside a host child).
- Test children turn their core dumps off (`tests::host_child_entry`). Use
  `waitpid(WUNTRACED)` after a SIGSTOP before relying on the stop.
- Allocation proofs use `crates/alloc_counter` as the existing `*_allocate_*` tests do.
- The benches (ignored, release, alone): `bench_sandbox` (the U0 pipeline rows) and
  `bench_smoke_song_sandboxed` (16 sandboxed effects in the smoke song).
