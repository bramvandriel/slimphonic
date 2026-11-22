# Ableton Link and asio (vendored)

Source copies for the app's Ableton Link support (GPL-3.0-or-later app; Link is taken under
GPL-2.0-or-later "or later", asio is BSL-1.0). Nothing under `crates/` or `plugins/` may
reference this directory: those are `MIT OR Apache-2.0`. Every file is unmodified; the licences
are `LICENSE.md`, `GNU-GPL-v2.0.md` (Link), `asio/LICENSE_1_0.txt` (asio) and `NOTICE`, which
`scripts/ritual.sh licenses` appends to the app's `THIRD-PARTY-LICENSES.txt`.

## Versions

- Link: tag `Link-4.1.1`, commit `5ba907ae027a8c2ec8824463e37296dcefc5e9be`
- asio: commit `8806a6803cde7054c3049d3666d3ec36786568c5` (the commit the tag's
  `modules/asio-standalone` submodule points at)

## Layout

- `include/ableton/`: Link's headers (`Link.hpp`, `Link.ipp`, `LinkAudio.*`, `discovery/`,
  `link/`, `link_audio/`, `platforms/`, `util/`).
- `asio/include/`: asio's `include/` (`asio.hpp`, `asio/`).

## Update recipe

Do this in a new empty directory outside the repository, and run no script from the clone.

```sh
TAG=Link-4.1.1
git clone --depth 1 --branch "$TAG" https://github.com/Ableton/link link
cd link
git ls-tree HEAD modules/asio-standalone      # the asio commit to use
git submodule update --init --depth 1 modules/asio-standalone
D=<repo>/third_party/ableton_link
rm -r "$D/include" "$D/asio"
mkdir -p "$D/include" "$D/asio"
cp -r include/ableton "$D/include/ableton"
find "$D/include" -type d -name test -prune -exec rm -r {} +
cp LICENSE.md GNU-GPL-v2.0.md "$D/"
cp -r modules/asio-standalone/include "$D/asio/include"
cp modules/asio-standalone/LICENSE_1_0.txt "$D/asio/"
```

Then update the versions above and `NOTICE` (copyright years), run `scripts/ritual.sh licenses`
and redo the audit below.

## Left out

- Link: everything but `include/ableton/` and the two licence files (`src/`, `examples/`,
  `extensions/`, `third_party/` with Catch, `cmake_include/`, `ci/`, `assets/`, the guidelines
  PDF, `include/CMakeLists.txt`), and the `test/` directories under `include/ableton/`.
- asio: everything but `include/` and `LICENSE_1_0.txt` (`src/`, the autotools and
  packaging files, `README`, `COPYING`).

## Audio-thread call audit

What `slim_link_audio_tick` makes the audio thread call (plan 4.7), checked at the vendored tag
(paths under `include/ableton/`). Redo this at every update.

1. `link.clock().micros()`: `clock_gettime(CLOCK_MONOTONIC_RAW)` (`platforms/linux/Clock.hpp:42-47`).
   Verified: a vDSO read, no lock.
2. `captureAudioSessionState()` (`Link.ipp:143-146`) -> `Controller::clientStateRtSafe`
   (`link/Controller.hpp:231-264`): reads our cached `mRtClientState` and, after the grace
   period, `mClientState.getRt()` (`link/SessionState.hpp:85`), which is `util::TripleBuffer::read`
   (`util/TripleBuffer.hpp:53`, a `noexcept` atomic exchange on `mState`, `:109`). Verified: no
   mutex on this path (`SessionState.hpp`'s `std::mutex` guards only `get()`, `:79-83`, the
   application thread's read). Link's header marks it "Thread-safe: no, Realtime-safe: yes"
   (`Link.hpp:172-174`), hence our owner claim. `TripleBuffer::read`'s internals beyond the
   atomic exchange: trusted from Link's documentation.
3. `numPeers()` (`link/Controller.hpp:199`): one `std::atomic` load. Verified.
4. `SessionState` arithmetic, exactly what `shim.cpp`'s `apply` calls (`tempo`, `beatAtTime`,
   `phaseAtTime`, `isPlaying`, `timeForIsPlaying`, and on request `setTempo`,
   `requestBeatAtTime`, `setIsPlaying`; `Link.ipp:200-280`):
   value operations on a stack copy of the timeline. Verified by reading: no allocation, no lock.
5. `commitAudioSessionState()`, only when the request carried a change (`Link.ipp:148-154`) ->
   `Controller::setClientStateRtSafe` (`link/Controller.hpp:268-303`): plain member writes, one
   `mClock.micros()`, then `RtClientStateSetter::push` (`:575-590`): `TripleBuffer::write` for
   the timeline and the start/stop state (`util/TripleBuffer.hpp:69`, atomics), then
   `mCallbackDispatcher.invoke()` = `std::condition_variable::notify_one()` without taking the
   mutex (`platforms/asio/LockFreeCallbackDispatcher.hpp:74`). Verified: no lock and no
   allocation; on Linux the notify is a futex wake system call when Link's thread waits. Accepted
   (rare: a tempo edit, a start, a stop). `TripleBuffer::write` internals: trusted from Link's
   documentation ("Realtime-safe: yes").

`alloc_counter` sees only Rust's allocator; the C++ side's "no allocation" rests on this reading.
