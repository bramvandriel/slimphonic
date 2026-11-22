# Testing Ableton Link

How to check Slimphonic's Ableton Link support by hand on Linux. The unit tests
prove the logic on a simulated session and simulated clocks (the lock holds a
session within 0.25 ms over ten simulated minutes at +100 and -80 ppm device
drift; the quantized launch, Start Stop Sync and the take correction have
their own tests). **Nothing below has been checked by a person yet, and
nothing was measured against a second app:** the on-screen parts (menu,
digit, Play fill, the offer pill) and every numbered check are for you.

Ableton and Link are trademarks of Ableton AG. In the app and in what you
write about it the name is always "Ableton Link", in full.

## What exists

Right-click the BPM field in the Top menu. Under the sync entries and a
separator:

- **Ableton Link: Disabled / Enabled (n peers)** is a checkbox, not a fourth
  radio: it combines with **Send MIDI clock** and switches **Follow MIDI
  clock** off (the Status bar says so; choosing Follow later switches Ableton
  Link off). It is remembered in the app settings, not the project.
- **Start Stop Sync**, indented under it and shown only while Ableton Link is
  on, off by default and remembered too.

While it is on:

- A peer's tempo is a live override: the BPM field shows the session's tempo,
  the project's own tempo sits underneath and comes back when Ableton Link
  goes off (the project is not marked changed). A tempo you type, drag or tap
  changes the project and goes to the session too. The Tempo Track is greyed.
- A digit sits at the BPM field where Follow shows EXT: the number of peers
  (0 alone, 9+ past nine). Hover the field: "Ableton Link: Enabled, 2 peers",
  or "no peers"; after 10 s alone the tooltip adds where to look ("No peers
  found. Other Ableton Link apps must be on the same network, and a firewall
  must allow UDP port 20808.").
- Play beside peers waits for the session's next bar and starts exactly
  there (a launch): the Play button's face fills with the wait. Escape or a
  second Play cancels. Alone, Play and the count-in work as before.
- A seek while playing beside peers lands on the same place in the bar, so
  the phase stays.
- The song's phase is held against the session by a tempo trim of at most
  0.5 %; the BPM field never shows it.

## Setting up

You need one of: a second Slimphonic window on this machine (the easiest; each
instance is a peer), Ableton Live, an Ableton Link phone or tablet app on the same
Wi-Fi, or Ableton's LinkHut. Both apps need the same network; the firewall
must let through **UDP port 20808** and multicast (Ableton Link discovers peers by
multicast on every IPv4 interface, loopback included). Two instances on one
machine work with the network up; with no network at all they depend on Linux
delivering multicast on `lo`, which is itself one of the things to find out.

`cargo run --release` twice (or start the built binary twice). Both read the
same `settings.json`, so once you have switched Ableton Link on in one, the
next start has it on too. Give the instances different projects, and press
Escape or Stop before each check below unless it says otherwise.

Record clicks with the metronome on (its Top menu button) and a short sample
or MIDI click track; for the timing checks run both apps' outputs into one
recorder (a loopback or your audio interface) and compare the onsets in an
editor.

## 1. Switching it on

1. Right-click the BPM field, tick **Ableton Link**. Expect the label to read
   "Ableton Link: Enabled (0 peers)", a digit **0** at the BPM field and the
   field's tooltip "Ableton Link: Enabled, no peers". Nothing about the tempo
   or the playhead changes (TEMPO-5, BEATTIME-1: enable while playing, listen
   for a jump; there must be none).
2. Wait 10 s alone: the tooltip gains the "No peers found..." hint.
3. Start the second instance or app with Ableton Link on. Within a few
   seconds both show **1**, the tooltip says "1 peer", and the menu label
   "Enabled (1 peer)".
4. Untick it again: the digit and the tooltip go, the tempo is the project's.
   Quit and restart: it comes back on if you left it on.

## 2. Tempo (TEMPO-1, 2, 3, 5)

1. **Both ways.** With two peers, change the tempo in one (type, drag, Tap):
   the other's BPM field follows within a second, and its project tempo is
   untouched (its saved project says the old tempo; the Tempo Track is greyed
   there). Change it in the other: the first follows.
2. **Start-up keeps the session tempo.** Put Live (or the other instance) at
   130 BPM, then start Slimphonic with Ableton Link left on: its field shows
   130 and the session stays at 130.
3. **Loading keeps the session tempo.** With a peer at 130, open a project
   saved at 100 BPM: the field stays at 130 and the session is not
   changed. Turn Ableton Link off: the field shows 100.
4. **Alone.** With no peer, enable and disable: your tempo does not change.

## 3. Extreme tempos (TEMPO-4)

Set the session to 20 BPM, play a click, and watch the two apps drift against
each other for a minute (record both clicks: onsets should stay under 3 ms
apart after the first few seconds). Repeat at 999 BPM.

## 4. Start and joining (BEATTIME-2, the launch)

1. Play Slimphonic alone, then start a second app with Ableton Link on. The
   playhead of the first must not jump (BEATTIME-2). Its bars and the
   newcomer's bars line up from then on (one correction is allowed when the
   newcomer's phase is far off).
2. With a peer present, press Play in a stopped Slimphonic. The Play button
   fills while it waits and the song starts on the session's bar, in time with
   the other app (record both: the first beat of a bar lands together). About
   2 in 100 presses start one bar later than expected: that is the safe lead
   (50 ms or the output latency and periods) and is correct.
3. Press Play, then Escape (or Play again) while the button is filling:
   nothing plays, the playhead is where it was.
4. While the button fills, click on the ruler: the launch starts over from
   the new place.
5. Playing beside a peer, click on the ruler at another bar: the playhead
   lands on the same beat of that bar as before the click.

## 5. Start Stop Sync both ways (STARTSTOPSTATE-1, 2)

Tick **Start Stop Sync** in both (in Live: Start Stop Sync in its Ableton Link
settings).

1. Press Play in Slimphonic: the peer starts too, on the bar. Press Stop or
   Pause: the peer stops.
2. Press Play in the peer: Slimphonic launches from its start position on the
   bar (the Play button fills). Stop the peer: Slimphonic pauses where it is.
3. Start the peer playing first, then start Slimphonic with Ableton Link on:
   joining a playing session does not start Slimphonic (it waits for you).
4. Untick Start Stop Sync in Slimphonic: a peer's Play and Stop no longer move
   it, and its own no longer move the peer.

## 6. Latency and timing (AUDIOENGINE-1, 2)

1. Play a click in Slimphonic and the same tempo in Live (or the other
   instance) at the same time, both outputs into one recorder. Open the
   recording: the two clicks' onsets should be under 3 ms apart. Do it once
   under JACK and once under the cpal backend (Audio popup, Backend row).
2. Change the audio buffer size while playing (Top menu buffer entry, or the
   JACK quantum): the lock sees the latency change and settles within about
   5 s (the trim is capped at 0.5 %, so it slews 5 ms a second). Record again
   after it settles: still under 3 ms.
3. If one backend shows a constant offset, note it and the backend: the fix is
   that backend's latency report, there is no offset field for Ableton Link.

## 7. A long take (the take correction)

1. Arm a Recording track on an input and record a take for five minutes
   against Live (or the other instance) playing a click at the session tempo.
2. Stop. The take is stretched after Stop to the project time it covers.
3. Switch Ableton Link off and play the song back: the recorded click should
   sit on the project's grid from start to end, with no slow drift against the
   metronome. (A take recorded from an internal route is not corrected: not a
   failure.)

## 8. The adopt-tempo offer

1. With a peer at 130 and the project at 100, record a short take.
2. After Stop the Status bar says "Recorded at 130 BPM; the project is at 100
   BPM." with a **Use 130 BPM** pill. It stays until you click it, click the
   text, or something replaces it.
3. Click the pill: the start tempo becomes 130 as one undo step (Ctrl+Z puts
   100 back); the take stays where it was played, and no question about
   restretching clips is asked.

The same offer appears after a take under Follow MIDI clock at a different
tempo.

## 9. Window hidden and Send combined

1. Minimise the window during a synced play and restore it after a minute:
   the song is still in phase (Whether the window gets frames while hidden
   on Wayland is not known; Follow MIDI clock shares the question).
2. Turn on **Send MIDI clock** to a hardware or Midi Through port with
   Ableton Link on: the clock follows the session's tempo.
3. Choose **Follow MIDI clock**: Ableton Link switches off with a Status line,
   and the reverse.

## 10. Automated discovery (optional)

With the network up, from the repository:
`cargo test two_instances_in_one_process --release -- --ignored --nocapture`
makes two sessions in one process meet over multicast and agree on a tempo.
It is `#[ignore]`d because a CI runner's network may block multicast.

## If no peer shows up

- The firewall must allow UDP 20808 and multicast; on a machine with `ufw`:
  `sudo ufw allow 20808/udp`. Both apps need the same network (a guest Wi-Fi
  often isolates clients).
- Two instances on one machine need multicast on a network interface or on
  `lo`.
- An Ableton Link app that is switched on but sees nothing shows 0 and, after 10 s, the
  hint in the tooltip.

## Known limits

- The audio output and the session are held in phase by a trim of at most
  0.5 %. A long unwarped sample clip therefore drifts from the beat grid by
  the trim times its length (about 3 ms a minute at 50 ppm); a short clip that
  restarts on its beat never shows it.
- The lock holds within 0.25 ms in simulation at +100 and -80 ppm; after a
  latency step it is back under 1 ms within about 5 s. Nothing was measured
  against a second app.
- Ableton Link's per-callback tick reads the clock at the callback time while the GUI uses
  the drift fit's heard time, so a jittery backend may show a constant offset
  (to be seen in check 6).
- A launch the engine hears late (a stream rebuild that outlasts the wait)
  leaves the references wrong until the lock corrects it.
- A seek while our launch waits, with Start Stop Sync on, tells the session
  stop and then start in the same frame; a peer may briefly see the stop.
- A start that would fall closer than the safe lead (50 ms, or more with a high output latency) to now waits one bar more.
- Takes recorded from an internal route are not corrected for the trim; the
  clip length uses the untrimmed played tempo.
- The adopt-tempo offer does not ask about restretching other clips.
- Ableton Link 5 Arrangement Sync and Link Audio are not supported.
- Off Linux the app builds without Ableton Link; the checkbox reports it is
  not available.
