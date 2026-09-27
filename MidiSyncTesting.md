# Testing external sync (MIDI clock)

How to check Slimphonic's MIDI clock sync by hand on Linux. The unit tests
prove the logic; this is for hearing and seeing it work with real ports.

## What exists

Right-click the BPM field in the Top menu:

- **Sync: Internal** — the default; Slimphonic keeps its own tempo.
- **Follow MIDI clock** — another app or device is the master. Its clock
  (24 ticks per beat) sets our tempo, and its Start, Continue, Stop and
  Song Position messages drive our transport. The BPM field turns into a
  read-only readout with an **EXT** marker (red when no clock arrives).
  If the clock disappears while playing, the song keeps going at the last
  tempo and the status bar says so.
- **Send MIDI clock** — Slimphonic is the master: clock ticks while
  playing, Start/Stop, and Song Position + Continue after a seek, a loop
  wrap or a mid-song start.

Each clock mode has its own port list; the choice is remembered in the app
settings, not the project.

**Not built yet: Ableton Link** (tempo and phase sync over the network with
Ableton Live and Link-enabled apps). It needs Ableton's C++ Link library,
which goes against the low-dependency goal, so it is left for a later
decision.

## Tools

On this machine `aseqdump`, `amidi`, `aconnect` and `aplaymidi` are
installed (package `alsa-utils`). `aconnect -l` lists the ports; Linux
always has a loop-back port called **Midi Through** (client 14), which
passes everything sent into it straight back out.

## 1. Send

1. `cargo run`, right-click the BPM field, choose **Send MIDI clock** and
   pick "Midi Through ... 14:0".
2. In a terminal: `aseqdump -p "Midi Through"`, then press Play.
3. Expect `Start`, then a steady stream of `Clock` lines. Seek or let the
   loop wrap: `Song position pointer` then `Continue`. Stop: `Stop`.
4. Rate check while playing:
   `timeout 10 aseqdump -p "Midi Through" | grep -c Clock`.
   The count divided by 10 is the BPM (1200 lines = 120 BPM). Change the
   BPM and repeat.

## 2. Follow

1. `cargo run`, right-click the BPM field, choose **Follow MIDI clock** and
   pick "Midi Through".
2. In a second terminal, start a test clock source (it plays a 128 BPM
   clock for 20 s, then sends Stop):
   `SLIMPHONIC_CLOCK_BPM=128 SLIMPHONIC_CLOCK_SECS=20 cargo test --release live_midi_clock_source -- --ignored --nocapture`
   (`SLIMPHONIC_CLOCK_PORT` picks another port; default "Midi Through").
3. Expect: the song starts at bar 1, the field shows **128.00 BPM EXT**,
   and after 20 s the song pauses where it is.
4. Stop the command halfway (Ctrl+C) instead: the song keeps playing and
   the status bar shows "External MIDI clock lost; playing on at ...".

## 3. Two Slimphonics

Run two instances: one on **Send MIDI clock**, the other on **Follow MIDI
clock**, both on Midi Through. Play and Stop on the sender should drive
the follower, and changing the sender's BPM should move the follower's.
(Each instance hides its own ports, not the other's.)

## 4. Round-trip timing (automated)

With Slimphonic closed:
`cargo test --release live_midi_clock_round_trip -- --ignored --nocapture`
prints the measured BPM and the send jitter (measured 2026-09-27: median
0.2-0.4 ms, worst about 1 ms through Midi Through).

## 5. Hardware

A device must **send and receive MIDI clock**; many plain keyboard
controllers only send notes. A device with its own sequencer or
arpeggiator usually does both, e.g. an Arturia KeyStep or BeatStep (USB).
A Korg volca only follows clock, so it can test Send but not Follow. Check
a device's clock in/out before buying. DIN devices plug into the MOTU M4's
MIDI sockets ("M4 MIDI 1").

- **Follow:** run the device's sequencer, follow its port, turn its tempo
  knob: our BPM follows, its Play/Stop drives our transport.
- **Send:** set the device's clock source to USB/MIDI, send to its port,
  press Play: its sequence or arpeggio locks to our tempo.

## Known limits

- Follow takes position only from Start/Continue/Song Position; between
  them the song runs at the measured tempo (about 0.01 BPM accurate when
  steady). There is no continuous phase lock.
- A follower sounds about one audio buffer behind the master; there is no
  offset setting yet.
- The sender thread is not real-time: heavy CPU load can add a millisecond
  or more. USB MIDI adds its own ~1 ms framing.
