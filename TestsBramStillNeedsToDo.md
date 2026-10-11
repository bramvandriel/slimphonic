# Tests Bram still needs to do

Manual checks (by ear and by eye) for work that is built, tested
automatically and merged, but not yet heard or seen by Bram. Claude adds
an entry whenever a change needs a human judgement, and Bram ticks it off
(or turns it into a fine-tuning request) when he has done it. Newest
sections at the bottom of each group. Run everything with `cargo run`
from the project root unless an entry says otherwise.

Legend: `[ ]` to do, `[x]` done, `→` what to report back if it is off.

---

## Luthier (physical-modelling strings)

### Headroom and level (master 0b3b4d4)
- [ ] Everything is ~9 dB quieter than before; turn the track up. Hard
  v127 hammers at the bridge end should sound uncompressed (nothing
  squashed). → If any single note sounds squashed: go from -9 to -10 dB
  (`OUTPUT_HEADROOM_DB`).
- [ ] Violin body: pick and bow sit level with Upright/Rounded, but the
  Init note, finger and hammer are clearly quieter (2.6-11.6 LU). → Is
  that acceptable, or should we tame the A#4 wolf mode instead of
  trimming the whole Violin by 6 dB (`VIOLIN_LEVEL_DB`)?
- [ ] Loud 6-note v127 chords (Eco Upright finger) touch the soft
  ceiling for < 1 % of samples: should be inaudible.

### Cabinet, rattles, creak (phase 4, master f5d4c0a)
- [ ] Cabinet pane: switch Shape (Upright/Rounded/Violin) while a hammered
  A2/A3 sounds: 50 ms crossfade, no click. Boom on Rounded A2, wolf on
  Violin A#4.
- [ ] Size (bigger = lower, boomier), Thickness (thicker = higher,
  quieter), Hole size + Holes pills (move the air boom; on Upright they
  change the direct/mechanics leak).
- [ ] Material pad: Cedar softer/darker, Maple shorter/lower, Mahogany
  warm/dull; double-click returns to Spruce.
- [ ] Bridge mobility: a 3-string hammered A3 on Rounded decays in two
  stages; try 4x on single notes.
- [ ] Strain: hammered low A2 at v127 creaks (~25 dB under the note), none
  at v30; Age makes it creak sooner. (Note: a fix for a creak that kept
  going after release is in the pipeline; recheck after it lands.)
- [ ] Rattles pane: press +, close Gap toward 0: buzz on loud notes;
  Weight/Stiffness/Tone change the clink; strikes/s readout moves; pane
  greys out at 0 rattles.
- [ ] Age now also deadens the body (Q x0.7) and lowers it slightly.
- [ ] Fretted bass below E2 no longer buzzes or goes sharp at normal
  velocity; v127 still buzzes.
- [ ] Pedal: pp after ff with Background on: resonance comes back within
  ~3 s.
- [ ] Panel size with Workshop on is 760x1028 px. → Does it fit your
  screen? (Planned fix: the phase-6 canvas.)

### Upright top and Quality pill (master 131dac1)
- [ ] Upright, Eco pick, A3-A5: airier, more "board" attack, less raw
  string in front; Rounded sounds as before. → Upright direct sound at
  -18 dB: more string (toward -14) or less (toward -22)?
  (`UPRIGHT_DIRECT_DB`)
- [ ] Size sweep on Upright: the top still moves clearly.
- [ ] The Eco/High pill is now called "Quality"; Budget knob gone; Global
  Workshop row shows only Key spread. → Name OK?

### Review fixes and savings (master, 2026-10-05)
- [ ] Creak stops: Violin, Thickness 1.5 mm, Strain 1, v127 hammered chord,
  release: the creak stops within ~1 s and the voice readout drops to 0
  (before: it creaked for half a minute). Strain 0.5 on Upright (now very
  creaky) and Rounded still feels right on loud notes? → threshold.
- [ ] Two-stage decay: Quality High, Rounded, Strings 3, hammered A3 v100,
  hold ~10 s: fast first drop, then a long soft "aftersound". Compare with
  Quality Eco (no tail). Also a single Upright string.
- [ ] Loudness Eco ↔ High: switch Quality on the Init pick and the hammer,
  per Shape: about the same loudness.
- [ ] Background sleeps: Background Wide, hammered chord, release: voice/CPU
  readout idle within ~1 s, tail not audibly cut.
- [ ] Rattles: 2-4 rattles with large gaps, play softly: no change in sound
  (only CPU). Small gaps, loud: clinks as before.
- [ ] Mic delay removed: a fast part against the click feels ~2 ms tighter,
  nothing else changes.
- [ ] Background High 6 → 3 resonances: Quality High, Background Wide,
  pedal down, arpeggio: has the halo lost shimmer/sparkle? → bring back.
- [ ] Notes retire at -60 dB: Init pick, slow single notes in silence,
  headphones loud: tails cut short or a click as each note dies? Pedal
  down, arpeggio, pedal up: pedal-up thump about the same.
- [ ] Bow at the top: Bow grip 1, MIDI 108-120, High: stable, no whistle or
  chatter.
- [ ] Residual body filter: on the Upright pick its 21 ms table is slightly
  audible (-48.8 dBA vs a longer one); judge whether it matters. Possible
  CPU saving if you accept per-Shape settings: drop it on Violin (~83 ns)
  and halve it on Rounded (~23 ns), both measured inaudible.

---

### Canvas and microphones (master 6deaf8a)
- [ ] Init (A3, then chords): same loudness and pick/hammer character as
  before the mics, no extra boom.
- [ ] Canvas: drag mic L/R around and through the cabinet: no clicks or
  zipper; the info line shows zone, cm, angle and aim.
- [ ] Aim handle: turn a cardioid away from the box (quieter, duller);
  double-click the dot faces the box again; scroll over a mic turns it.
- [ ] Proximity: a cardioid over the board centre gives low notes a bass
  lift; at the board's edge only a little.
- [ ] Far mic: pull a mic into the far zone: quieter, darker (Slim Reverb
  after it for a room).
- [ ] 1 mic / 2 mics while playing: instant A/B; one mic places the
  strings slightly toward where they sit.
- [ ] Setups (Close pair, Spaced, Inside, Far) on Rounded, Upright,
  Violin: similar loudness, Inside brighter/nearer, Far softer/darker.
  Judge whether Spaced is wide enough (measured nearly mono: a known
  limit, a fix is proposed).
- [ ] One mic inside, one far: the late, comb-y sum is audible; no
  latency on the near one.
- [ ] Rattles on the canvas: + Rattle (click, and drag onto the board),
  drag one around, right-click/Delete removes it, rattles 1 and 3 on with
  2 off.
- [ ] Sym strings: 2-4 in Global, drag one sideways (nearer the bridge
  couples sooner and stronger), the inspector readout reads right.
- [ ] String ruler: drag pick/hammer/bow position, click to place;
  Workshop: damper glyph, pins, Key/Vel pairs.
- [ ] Inspector: tabs and canvas clicks switch kinds without the window
  jumping; mic Distance shows cm / m.
- [ ] Workshop layout fits the laptop (1.5x) and the external screen;
  the Workshop toggle widens the window, nothing cut off.
- [ ] Undo in the editor window: one Ctrl+Z per drag, add, remove or
  setup click.

### Grand body and its lid (master, 2026-10-05)
- [ ] Shape Grand: the canvas draws a grand's wing (keyboard edge at the
  bottom, straight spine on the left, bentside curving in, round tail),
  no holes; the inspector shows Lid instead of Hole size and a hint
  instead of the Holes pills. Rounded / Upright / Violin unchanged.
- [ ] Hammer, Strings 2-3, C2..C6 and a loud v110 chord: a full, deep
  board (49 Hz first mode), not boomy or boxy; the bass less "clangy"
  than the Upright; level like the other Shapes.
- [ ] Lid Full stick / Half stick / Closed while a chord rings: no
  clicks; Closed darker and a little quieter everywhere.
- [ ] Mics on both sides (one at +60..+110, the bentside, one at -90,
  the spine): lid open, the bentside mic clearly brighter, the spine
  one shaded; lid closed, the two nearly alike. The canvas's dashed lid
  outline narrows toward the bentside as it opens; "lid open" /
  "lid closed" label.
- [ ] Size and Material on the Grand: Size up lowers the board, Material
  corners voice it like on the other Shapes; Age darkens/shortens it.
- [ ] Switch Shape to and from Grand under a held note: crossfades, no
  click. Listening WAVs: `target/live/grand/`.

### Factory presets (master, 2026-10-05)
Load each from the Luthier's Load list / arrows; WAVs in
`target/live/presets/` (C3, C4, chord C3-G3-C4-E4, v100). Add Slim Reverb
as each preset's comment says.
- [ ] Concert Grand: boomy or sub-heavy? Lid Full stick vs Closed. Known:
  duller attack and shorter bass than a real grand, ~5 dB quieter than
  the others (a large Grand board is quiet; Output already at +12).
- [ ] Old Upright vs Grand on the same chord: duller, beating unisons, the
  rattle buzzing on loud notes.
- [ ] Resonant Cello: hold C3, push the mod wheel: natural delayed
  vibrato? Sympathetic strings ringing after release?
- [ ] Tango 12-string: octave course audible? Too dark (try Termination
  Open)? No timing/velocity randomisation exists ("humanized" is only
  velocity/key follow).
- [ ] Three-String Violin: a held C4 sounds like a few players (slow
  chorus beat), not just out of tune? Known: darker than a real violin.
- [ ] Loudness: step through all five with the arrows: none far louder.

### Play-test fixes (master, 2026-10-06)
Before/after WAVs in `target/live/bughunt/`, presets in
`target/live/bughunt/presets_after_item9/`, the harp in
`target/live/presets/concert_harp_*`.
- [ ] Tango 12-string at v127, single notes and chords: no buzz/breakup.
- [ ] Concert Grand / Old Upright: pedalled 6-10 note chords keep every
  note (on power-saver the laptop is ~3x slower and the CPU guard may
  still shed; try Balanced too).
- [ ] Pianos: soft vs hard keys: the knock now soft on soft keys, under
  the note, and following the mics. Open boards are brighter now.
- [ ] Pick / finger presets at soft velocities: contact noise quiet.
- [ ] Cello / Violin: hard strokes across the range (no white noise
  takeover), any squeak left (Cello E2 v80 leans on its 3rd harmonic),
  attack speed (Cello below G3 still slow), and whether the bowed sound
  changed character. Preset Sizes changed (Violin 0.9, Cello 1.8).
- [ ] Optional: Quality High on the bowed presets: noisy from ~C5 up at
  their bow speeds (known, not fixed).
- [ ] Mics: the four setups at Level 0 sound different but about equally
  loud; dragging a mic in/out changes the sound more than the level.
- [ ] Concert Grand (Output +5.9) next to the other presets: same
  loudness.
- [ ] Rattles: at most 4 ("+ Rattle 4/4"), all four on every Shape.
- [ ] Concert Harp: notes, chord, a glissando. Known: mellow pluck.

### Open items: piano brightness (master eae6629)
WAVs `target/live/build/1-brightness/` (before/after, v40/v100/v127).
- [ ] Concert Grand C4 and C6 soft / medium / hard: brighter attack, the
  hard top bright but not metallic (say if it should go up or down).
- [ ] Sweep Brightness 0.3 -> 1.0 on a repeated note: the attack follows.
- [ ] Old Upright: less boom, more speech in the middle; as loud as the
  Grand.

### Open items: piano sustain and Unison detune (master, 2026-10-06)
WAVs `target/live/build/2-sustain/`.
- [ ] Concert Grand, hold C4 and E1 with the pedal: a quick first drop,
  then a long singing tail; the bass rings much longer.
- [ ] Unison detune (String pane, Workshop on) 0 -> 3 ct on a held chord:
  dry/pure to chorused. Is 1.5 right for the Grand, 1.2 for the Init?
  (Old Upright uses 5.5.) Should the knob be visible without Workshop?

### Open items: bright harp (master, 2026-10-06)
WAVs `target/live/build/3-harp/`.
- [ ] Concert Harp: a run C4 -> C7 and a few chords: brighter, plucked gut
  rather than muffled, the top as present as the middle; v127 in the top
  octave rings, does not click.
- [ ] Init, Exciter Finger, Brightness 0.5 -> 1.0: the top opens up above
  the knob's middle.
- [ ] Known: the Harp on Quality High plays 7-8 LU quieter than on Eco.

### Open items: split bow (master, 2026-10-06)
WAVs `target/live/build/4-split-bow/` (Q0 = Eco, Q1 = High).
- [ ] Resonant Cello on Eco, slow bass notes C2-B3: speak at once, no
  octave squeak, in tune against a piano (C#2/D2/E2 may be slowest).
- [ ] A scale across C4: no change of colour or level at the step.
- [ ] Quality High, E4-C6 at v100 and v127: every note sounds, no noise.
- [ ] Three-String Violin C5-C7 on High: a steady tone.

### Open items: Bow attack knob (master, 2026-10-06)
WAVs `target/live/build/5-bow-attack/` (10 / 150 / 600 ms, Eco and High).
- [ ] Resonant Cello, Workshop on, Play pane, Attack 150 and 600 ms on held
  notes: a smooth swell into the tone, no scratch or wobble, Eco and High;
  10 ms bites as before.

### Open items: power saver (master, 2026-10-06)
WAVs `target/live/build/6-power-saver/`.
- [ ] On power-saver, Concert Grand (Eco and High): big pedalled chords,
  then another over them: every note keeps sounding, nothing cut, no
  click; any colour change as notes drop their extra strings is hard to
  hear.
- [ ] The Grand's lowest octave and a half now plays 1-2 strings a note
  (like a real grand): does the bass sound thinner?

### Presets re-voiced (master, 2026-10-06)
A/B WAVs: `target/live/presets-v1/` (old) vs `target/live/presets-v2/` (new).
- [ ] Concert Grand: C3-C5 soft/medium/hard, a touch more attack, nothing
  glassy at the top.
- [ ] Old Upright: more bite in the middle and top, still a soft old piano,
  rings a bit longer, no single note in C3-C6 jumping out.
- [ ] Resonant Cello: slow legato and a fast scale: notes swell in briefly
  rather than scrape, the fast scale still articulate (Attack 20-40 ms).
- [ ] Tango 12-string: strummed Am and E7, a longer warmer tail, not muddy;
  hard single notes around E4 clean.
- [ ] Concert Harp: glissandi and rolled chords clearly brighter, the top
  octave hard rings (not clicky/wiry). Is 6 cm a step toward guitar? (7-8
  cm darker.)
- [ ] Three-String Violin unchanged (a hot band C5-E5, top ~5 dB low).

### Round 3: pianos under the knee (master, 2026-10-06)
WAVs `target/live/round3/1-piano-knee/{before,after}/`.
- [ ] Concert Grand and Old Upright, single notes from C4 up played hard:
  the attack is the string, no low thump in front of it.
- [ ] The top two octaves are quieter than before (the thump propped them
  up): does the treble feel too weak? (step 2 can lift it)
- [ ] Old Upright: D#3-E4 no longer jump out; hard bass notes still buzz
  the rattle, a little less often.

### Round 3: presets store everything, bowed dynamics (master, 2026-10-06)
WAVs `target/live/round3/2-preset-state/` (crescendos v30..v127).
- [ ] Resonant Cello and Three-String Violin from the preset menu: one note
  soft to hard: a clear crescendo (~10-18 dB), soft airy over the
  fingerboard, loud fuller and brighter, never squeaking.
- [ ] Their slow and fast phrases at medium velocity: as before.
- [ ] Lowest cello notes played very softly speak late (up to ~0.75 s): ok?
- [ ] Old Upright: the top two octaves a little more present.
- [ ] Move a Key/Vel slider, then load any factory preset: the slider comes
  back to the preset's value.

### Round 3: violin and cello evenness (master, 2026-10-06)
WAVs `target/live/round3/3-bowed-evenness/` (chromatic runs at v100).
- [ ] Three-String Violin, chromatic G3-C7 and slow melodies around C5-E5:
  no notes jumping out, the top as present as the middle.
- [ ] Resonant Cello G3-C4: the same.
- [ ] Did some "woodiness" go with the peaks? (knob: VIOLIN_B1_RADIATION
  0.4-0.6)

### Round 4: Grand treble (master, 2026-10-07)
WAVs `target/live/round4/1-grand-treble/{before,after}/`.
- [ ] Concert Grand, chromatic C4-C8 and treble melodies at medium
  velocity: the top two octaves as present as the middle, singing, not
  plinking.
- [ ] C5-C7 hard: bright, not glassy or metallic.
- [ ] Soft to loud on C4: range a little narrower (Dynamics 0.45): too flat?

### Round 4: bowed dynamics and violin brightness (master, 2026-10-07)
WAVs `target/live/round4/2-bowed-dynamics/` and `3-violin-brightness/`.
- [ ] Resonant Cello and Three-String Violin, one note v30 -> v127: a real
  pp to ff (~23 dB), never squeaking.
- [ ] Soft C2-F2 on the cello speak within about half a second.
- [ ] Violin A and E strings: a little more brilliance around 2-3 kHz, not
  harsh. Does the G string still sound dark?

### Grouping chunk 1: multi-select, block drag, multi-track menu (master, 2026-10-07)
`cargo run`, a project with 5-10 tracks.
- [ ] Click a track name: only that row is tinted, in Tracks and its Mixer strip.
- [ ] Ctrl-click two more: all three tinted; Filters & Effects shows the last
  one clicked, the Mixer cables come from it.
- [ ] Shift-click a track further down: the range from the last plain/Ctrl
  click to it is selected (also on an empty lane or a Mixer strip).
- [ ] Ctrl-click a selected track: it drops out.
- [ ] Right-click a selected name: menu starts "3 tracks selected"; Delete
  removes all three; one Ctrl+Z brings them back in place, still selected.
- [ ] Menu Rename to "Pad": "Pad", "Pad 1", "Pad 2" top to bottom; one Ctrl+Z
  restores. Change color: all change, one Ctrl+Z reverts.
- [ ] 10 tracks, select 6, 2, 7, drag 6's handle onto track 4: order reads
  1, 3, 2, 6, 7, 4, 5, 8, 9, 10 while dragging; one Ctrl+Z restores order
  and selection.
- [ ] Drag an unselected track's handle: only it moves and becomes selected.
- [ ] Right-click an unselected name: the selection becomes just that track.
- [ ] Several selected, play the computer keyboard: only the last-clicked plays.
- [ ] In a multi-selection, the first click on an instrument name narrows to
  it, the second opens it. Shift-click on a name no longer starts a rename
  (long-press and the menu's Rename still do).
- [ ] Select a clip, press Delete: only the clip goes, never a track.
- [ ] Click Master in the Mixer: the track selection clears, Filters &
  Effects shows Master.
- [ ] Undo now also restores the selection after any step: does that feel
  right?

### Grouping chunk 2: track ids, loop check, Bus delete dialog (master, 2026-10-07)
- [ ] A project saved before this change no longer opens (expected, no
  migration). Save a new one, reopen: same tracks, routes, automation.
- [ ] Two Instrument tracks routed only to a Bus (drag each Mixer cable onto
  the Bus, right-click its Master cable away). Right-click the Bus name,
  Delete: a centred "Delete Bus" dialog over a dimmed window: "Bus 'Bus'
  still receives audio from 2 tracks.", three buttons.
- [ ] Reroute connections: Bus gone, each instrument's cable now runs to
  Master; status bar "Rerouted 2 connections to the deleted Bus's output."
  Ctrl+Z: Bus back, both cables into it, Bus selected.
- [ ] Delete again, Break connections: Bus gone, instruments have no cable
  (silent). Ctrl+Z restores.
- [ ] Delete again, Cancel (or Escape): nothing changes.
- [ ] Route Bus 2 into Bus 1, then drag Bus 1's cable onto Bus 2: the cable
  snaps back, the status bar names the loop.
- [ ] Ctrl-click two Buses that both receive cables, Delete: one dialog
  ("Delete 2 tracks", "2 Buses still receive audio from N tracks").

### Grouping 1b: no drag handle, two small input knobs (master, 2026-10-08)
- [ ] No ☰ on any row; names and timeline start where they did.
- [ ] Drag a track by its name, by the empty strip at the far left, by an
  empty lane spot, and anywhere on a Bus lane: each moves it live, it ends
  selected, one Ctrl+Z undoes. With several selected, they move as a block.
- [ ] Cursor: open hand over the left strip, closed hand while dragging.
- [ ] Name: click selects, second click opens; a slow drag by the name never
  opens or renames; a long-press without moving still renames.
- [ ] Unchanged: dragging clips, clip edges, automation points; middle-mouse
  pan; Ctrl+drag clip duplicate; dragging on Mute/Solo.
- [ ] Instrument and Recording-with-input rows: two small knobs, gain over
  pan. Tight but not touching; right edge close to the name like the old
  knob; vertically centred on the name; empty space to their left; rows
  without knobs (Bus, Samples, Automation) have their names at the same x;
  the Recording gain knob keeps its VU disc; readable at 100 % and HiDPI.
  (The free strip on the left is 30 px; one constant if you'd rather move
  names and lanes left instead.)
- [ ] Hover each knob: "Input gain: …", "Input pan: …"; scroll, double-click
  and right-click entry work.
- [ ] Input pan hard left on a synth: only on the left, not quieter overall;
  sweeping it on a held note: no zipper.
- [ ] An Automation track's target dialog lists Input gain and Input pan under
  the track's "Mixer" entry; automating one moves the knob with the ring.
- [ ] Save, reopen, undo keep both values.

### Grouping 1c: one rename rule, F2 / Ctrl+R, long-press (master, 2026-10-08)
- [ ] Shift-click a track name, a placed clip, a Browser sample, a MIDI clip
  row, a Drum Kit pad: nothing renames (tracks extend the range, the others
  select; a sample previews, a pad plays).
- [ ] Ctrl-click three tracks, F2: a field opens on the last-clicked one;
  "Drums" + Enter gives Drums / Drums 1 / Drums 2; one Ctrl+Z restores.
  Same with Ctrl+R.
- [ ] Click a placed MIDI clip, F2: "Rename Clip" pops up just above that
  clip, centred on it; on the top track it goes below; at the right edge it
  stays on screen. Enter renames every placement.
- [ ] Click a clip, then a track name, then F2: the track renames, not the clip.
- [ ] Hold the mouse still on a placed clip ~0.5 s: the popup opens above it.
- [ ] Samples tab: click a folder, F2, new name, Enter: renamed on disk,
  stays open, a clip from it still plays. An existing sibling's name says
  "already exists".
- [ ] Long-press a library heading: renames the display name only (Manage
  Sample Libraries), not the folder on disk.
- [ ] Drum Kit: select pad 5, F2 or Ctrl+R: pad 5 shows a name field.
  Long-press a pad: the field opens and the preview note stops.
- [ ] Typing in the Browser filter or any rename field: F2 / Ctrl+R do nothing.
- [ ] Long-press an Automation track's name: it renames, no target picker.

### Grouping chunk 3: Group tracks (master, 2026-10-08)
`cargo run`, 5 Instrument/Bus tracks.
- [ ] Ctrl-click tracks 2 and 4, Ctrl+G: a "Group" row where 2 was, 2 and 4
  directly below it, the Group selected. Mixer: 2 and 4 cable to the Group,
  the Group to Master. Ctrl+Z: Group gone, tracks back with Master cables.
- [ ] Track drags now land on release (no longer live): while dragging, an
  insertion line shows the target (indented when inside a group, red when
  refused). Does that feel right?
- [ ] Drag track 5 by its name over the middle of the Group row: the row
  highlights; on release 5 is the Group's last child, cable to the Group.
  Drag it over the lower half of the Group's last child: full-width line;
  on release it's top level, cable to Master.
- [ ] A second Group dragged onto the middle of the first: red highlight,
  nothing moves, the status bar says why.
- [ ] Right-click a grouped track: "Ungroup and reroute" / "Ungroup and break
  connections". Break: no cable; reroute: to the Group's output.
- [ ] Mute the Group: its children's M light too. Solo the Group: children
  audible, everything else dark.
- [ ] Right-click the Group, Delete: "Delete Group" dialog with the count.
  "Ungroup and reroute tracks" keeps them (cables to Master). Ctrl+Z, Delete,
  "Delete group and tracks": all gone.
- [ ] Release a track drag over the Mixer: nothing moves.
- [ ] Delay compensation changed: a song with a lookahead Limiter (or other
  latency plugin) on a Bus/Group plays in time against tracks going straight
  to Master (it used to lag by the plugin's latency).

### Grouping chunk 4: linked automation tracks (master, 2026-10-08)
- [ ] A Triadic Synth track and a Bus. Right-click the synth's name, "Add
  Automation" (bottom): an "Automation" row right below the synth, selected.
  Again: a second one below the first.
- [ ] Click the new track's name twice: the dialog starts with grey "Linked
  automation track: its parent's parameters only", no "Add last tweaked";
  the tree lists only the synth, not the Bus.
- [ ] Right-click a linked automation track's name: only "Delete".
- [ ] A free Automation track (+ menu) targeting the Bus's Volume, dragged by
  its name onto the middle of the synth row: red outline, nothing moves,
  status "Can't link…". Remove that target, drag again: normal outline, it
  lands below the synth's linked tracks, now linked (menu Delete only).
- [ ] Delete the synth: it and its 3 linked tracks go; status "Deleted 1
  track with 3 linked automation tracks." Ctrl+Z restores all, still linked.
- [ ] A synth with a linked track on a synth parameter, Change Instrument →
  Bus: the status bar says the target was disconnected; Volume/Pan targets
  stay.
- [ ] Add Automation on a Group: the new track is the Group's last row and can
  target anything.
- [ ] Linked tracks still rename with long-press / F2.

### Grouping chunk 5: indentation bars (master, 2026-10-08)
- [ ] Group two tracks (Ctrl+G): each member shows one dark 6 px bar flush at
  the far left, full row height; the Group row none; names, knobs, lanes
  exactly where ungrouped tracks have them.
- [ ] A grouped Instrument, right-click > Add Automation: the linked track
  shows two 6 px bars 2 px apart.
- [ ] Click the Group: every member's outer bar turns light grey (~#282828);
  give the Group a colour: the bars take it, dimmed. Click elsewhere: back
  to near-black.
- [ ] Select an Instrument with a plugin and linked automation: only the
  linked tracks' inner bar takes its colour; the outer bar stays dark.
- [ ] Drag a track over a Group's members: the insertion line starts at the
  bar's right edge (6 px); between linked tracks at 14 px; top level at 0.
- [ ] Ungroup/delete the Group keeping its children: members lose their bar,
  linked tracks drop from two bars to one.
- [ ] Contrast: plain bar (#0B0B0B) visible enough against a row (#1B1B1B)
  and a selected row? Hairline breaks between members acceptable? Should the
  Mixer rows get bars too (left out: no free space there)?

### Group: live MIDI and computer keyboard (master, 2026-10-10)
- [ ] Group two instrument tracks, select the Group, play the computer
  keyboard (and a MIDI keyboard): both instruments sound. Select one member:
  only it sounds. Switch selection while holding a key: no stuck note.
- [ ] A Group whose instruments were all removed, with a clip at bar 20: the
  loop/timeline still reaches bar 20.

### Triadic Mod pane and lane alignment (master, 2026-10-10)
- [ ] Triadic Synth, "Mod -> Osc 2/3": Off/FM/AM/RM are four equal cells,
  2 px apart, a little room either side of each word; the "wheel" toggle is
  the same cell size (one line, no wrapping), the Amount knob centred under
  it. The Osc rows are narrower than before (no 10 % extra): is any of it
  cramped now? Compare with the Unison section of Osc 3.
- [ ] At your normal display scale: the timelines (grid lines, clip edges) of
  Instrument, Samples, Recording, Automation and Group tracks start at
  exactly the same x as the ruler.

### Triadic Synth tweaks round 2 (master, 2026-10-10)
- [ ] OSC 1/2/3 strips centred vertically in their rows; "OSC" grey, the
  number in the accent.
- [ ] Mod: the wheel toggle and Amount knob clearly set apart (8 px) from
  the Off/FM/AM/RM matrix (2 px gaps).
- [ ] The Mod/Unison column and the right column are narrower; the Unison
  labels sit closer to their knobs. Anything cramped or clipped now?
- [ ] The LFO row is at the bottom of the right pane, below fade in/out and a
  separator.
- [ ] Hover atk/dec/sus/rel, cut/res/key, step/fine and FM/AM/RM, LP/HP/BP:
  each shows its full name (Attack, Cutoff frequency, Key tracking, Ring
  modulation, Low-pass, ...). The same holds in other panels using these
  short labels.

### Quit with unsaved work (master, 2026-10-10)
- [ ] Open a saved project, change something (title shows *), close the
  window: "Quit Slimphonic" asks. Cancel (or Escape): back in the app.
  Close again, "Save": saved and the app quits; reopen: the change is there.
- [ ] Change again, close, "Quit without saving": quits; reopen: change gone.
- [ ] A saved project without changes, or an empty new session: closes
  without asking.
- [ ] A never-saved session with a track: closing asks; "Save" opens Save As;
  save, then close again: quits unasked.

### Samples start mid-clip (master, 2026-10-10)
- [ ] Drop a long sample (minutes) on a Samples track, click the ruler well
  inside the clip, press Play: it sounds at once from that point.
- [ ] Drop it while playing with the playhead inside the new clip: it starts
  sounding from the playhead within a moment, not at the next loop.
- [ ] While a long clip plays, click the ruler forward and back inside it:
  the audio jumps to the clicked spot each time (short release, no old part
  playing on). MIDI clips also restart from the clicked spot on a seek.
- [ ] Change the tempo after dropping the sample, then play mid-clip: it
  sounds what playing through from the clip's start would by then (the drawn
  waveform still uses the drop tempo; unchanged).

### Plugin panel colours (master, 2026-10-10)
- [ ] Triadic Synth (and Luthier, Drum Kit, effects): panes a neutral grey
  (#464646) on the dark window; separators inside them dark (#1B1B1B).
- [ ] Knob rings: the full ring in the same grey as the labels, the accent arc
  on top; still readable on the brighter pane?
- [ ] Init / Load / arrows / Save in light grey text, not the accent, on every
  synth.
- [ ] Unselected pills, waveform icons, black knob faces: enough contrast on
  the brighter pane? The Filters & Effects pane's slots use the same panes.

### Plugin panel contrast (master, 2026-10-10)
- [ ] Triadic Synth labels (level, pan, atk, cut, ...) as bright as Init/Load.
- [ ] Knob rings thinner (1.5 px, as in the Mixer), as bright as the labels.
- [ ] Off/FM/AM/RM and Off/LP/HP/BP: selected = accent fill with white text;
  hover = a dark muted accent (like a selected track row), not bright grey.
- [ ] The "wheel" toggle looks and behaves the same as those pills.
- [ ] Other panels' accent-bordered pills (Drum Kit, effects) hover in the
  muted accent too: fine?

### OSC name position (master, 2026-10-10)
- [ ] Triadic Synth: the O of "OSC 1/2/3" starts level with the top of the waveform grid in every Osc row.

### Flat keyboard icon and Wolf Shaper install (master, 2026-10-10)
- [ ] Browser Instruments rows, the preset picker, a drag ghost and the top bar keyboard toggle show a flat keyboard (5 white, 3 black keys) in the text colour, not the shaded 3D one.
- [ ] Web tab: install Wolf Shaper: it installs and loads.

### Plugin wrappers: tabs, Bypass, Generic list, grey tab bar (master, 2026-10-10)
- [ ] Slim Compressor/Delay editor: tabs "Slimphonic | Generic", opens on
  Slimphonic; no Bypass at the bar's top right, the Mix knob still there;
  Generic shows the plain list.
- [ ] Third-party effect with a GUI (Surge XT Effects): "Native | Generic".
  A LADSPA effect: Generic only.
- [ ] Filters & Effects pane: each slot's Bypass is a small radio left of the
  Mix knob, filled while active; click: empties and the slot dims; hover
  "Bypass".
- [ ] Generic tab (Triadic Synth and a third-party plugin): a thin dark line
  under the facts/Test Note row; names left, sliders in one column flush
  right; widening the window keeps the sliders right; module rows line up.
  Narrowed to minimum: names truncate with "…", no overlap.
- [ ] Generic tab text all the same light grey; only slider handles in the
  plugin colour; fold triangles grey.
- [ ] Every wrapper: a light grey band from the window's top to the line under
  the tabs; the line runs edge to edge; the open tab's label dark and
  readable, the other mid-grey, the open tab still opens into the panel.
  (The selected tab no longer shows the plugin's accent colour.)
- [ ] On that band readable: undo/redo (enabled/disabled), "⌨ DAW" (off/on),
  "Sidechain:" and its dropdown (Wummsgeber with a route in), the preset path
  field with Load (Surge XT). Tab hover is faint on the grey: OK?

### Sample drops only on Samples tracks (master, 2026-10-10)
- [ ] Drag a Browser sample over an Instrument, Automation, Bus or Group row (name or lane): no highlight; releasing does nothing and the app stays responsive.
- [ ] Over a Samples or Recording lane: highlighted, and it lands as a clip as before.

### Triadic height, wrapper tabs, knob layers, ⊞ glyph (master, 2026-10-10)
- [ ] Triadic Synth: Osc rows back to their earlier height (no scroll in a
  fresh window); OSC names still start at the waveform grid's top.
- [ ] Every wrapper: the tabs filled with the window's dark background on the
  grey bar; open tab label in the plugin's accent, the other in the weak
  grey; grey bar and edge-to-edge line unchanged.
- [ ] Knobs (atk with its tension knob, any plugin knob): accent arc inside
  the grey rim, never over it; white pointer on top; no dot at the arc's tip.
- [ ] Browser Instruments rows, preset picker, drag ghost: the ⊞ glyph; the
  top bar's keyboard toggle keeps the painted flat keyboard.

### Tabs: bar colour, fill, outline (master, 2026-10-11)
- [ ] Plugin windows: the bar behind the tabs is the panes' grey (pane_fill, #464646); Sidechain:/status labels light grey and readable.
- [ ] Tabs: no background peeking past the rounded corners (open, closed and hovered tabs).
- [ ] Tab outlines and the line under the tabs are the window's line colour, in the plugin windows and the Browser, Recorder and Luthier tabs.

### Quit dialog on top (master, 2026-10-11)
- [ ] Open a synth editor over the main window, change something, close the main window: the main window comes to the front with the Quit dialog, above the synth. Cancel: the main window behaves normally again (the editor can come on top).

### Editor's picks: Aeolus, RipplerX (master, 2026-10-11)
- [ ] Web tab: Aeolus and RipplerX listed among the editor's picks (shown without Show all).

### Plugins with many parameters (master, 2026-10-11)
- [ ] Fire on a track, track selected: the app stays smooth (it crawled before); the slot's knob list scrolls normally.
- [ ] Fire's editor, Generic tab: scrolls smoothly through all its parameters, rows don't jump while scrolling.

### Triadic Synth unison and cross-mod (master, 2026-10-11)
WAVs: `target/live/triadic-unison/{before,after}/`.
- [ ] 5-voice saw at C3 vs before and vs Vital at its defaults: wider and
  fuller, no in-phase "zap" at the start.
- [ ] The same note hit several times: each start differs a little; the level
  doesn't jump between 1, 3, 5 and 7 voices (now up to 7; Detune 0-100 ct,
  defaults Detune 40, Width 100).
- [ ] FM 0.05 / AM 0.8 from Osc 2 into Osc 3 at 5 voices vs 1: the same FM/AM
  character, only chorused (it smeared before).
- [ ] Growl Bass, Reese Bass, Saw string, Dark strings still sound right.
- [ ] Width 100 summed to mono: no hollow or vanishing tone.
- [ ] CPU light with stacked, modulated oscillators (a modulated stack costs
  ~50 % more now).

### Drum Kit: bigger pads, sample name, per-pad AHDSR (master, 2026-10-11)
- [ ] Pads ~10 % bigger; Pad Settings and Output panes level with the grid's
  top and bottom; no scrollbars on first open.
- [ ] Pad numbers/names in the same light grey as "volume"/"pan".
- [ ] Select pad 10: the top button reads "Browse for sample 10" (no sideways
  jump between pads); its picker loads onto pad 10.
- [ ] Pad Settings: volume/pan/tune now in one knob row (moved to make room),
  choke squares, "Note-off stops sample", the sample's file name (long names
  end in "…", full path on hover; empty pad "No sample"; moved file
  "name.wav (missing)"), then atk/hold/dec/sus/rel. Nothing cut off.
- [ ] A kit with untouched envelopes sounds exactly as before.
- [ ] Kick: sus 0 %, dec ~100 ms: shorter hit; atk ~30 ms softens the click.
- [ ] Hi-hat with "Note-off stops sample" on, rel ~200 ms: fades on release;
  rel 0 cuts at once; with the option off, rel does nothing.
- [ ] Envelope knobs follow the selected pad; save/reopen keeps them; hover
  shows full names; inner knobs are the tensions.

### Drum Kit: Envelope switch per pad (master, 2026-10-11)
- [ ] Pad Settings shows an "Envelope" checkbox where the file name was,
  unticked, the atk/hold/dec/sus/rel knobs greyed below it; greyed knobs
  ignore drag, scroll, double-click and right-click.
- [ ] Tick it: knobs light up, nothing in the pane moves; another pad shows
  its own state.
- [ ] Switch off with a long attack and low sustain set: sounds exactly as
  before; tick it: the hit is shaped.
- [ ] Off, with "Note-off stops sample" and a Release set: releasing cuts at
  once.
- [ ] "Pad N Envelope" can be automated and switches shaping while playing.
- [ ] A project saved before this change opens with every pad's Envelope off
  (knob values kept).

### Drum Kit Transients knob (master, 2026-10-11)
- [ ] Drum Kit editor, Output pane: glue, transients, warmth top to bottom,
  "transients" not touching its knob; it looks like a pan knob: reads 0 %
  with no accent arc at the start, -100 % fully left, +100 % fully right,
  the arc growing from the top; hover shows the help text, double-click
  returns it to 0 %.
- [ ] Default (0 %): an existing kit still sits on the grid against the click
  and other tracks (72-sample delay compensated); A/B with the previous
  build: the same apart from a very slight softening of kick attacks.
- [ ] Sweep Transients -100 → +100 % on a loop: below 0 rounder hits, above 0
  snappier and drier with ghost notes lifted; no clicks while turning or
  automating it.
- [ ] A kit with Glue and Warmth both up: the bus now runs Glue → Transients
  → Warmth (was Warmth → Glue); judge whether the new order sounds right.
- [ ] Open an older project with a Drum Kit: pads and settings intact,
  Transients at 0 %.

### Odin 2 editor (master, 2026-10-11)
- [ ] Load Odin 2 on a track and open its editor: it docks in the wrapper and
  stays open; close and reopen it, move it, switch to another window and
  back; no crash. Vital and Surge XT editors still open, resize and dock as
  before.

## Recording (fallback path, no JACK)

### Synced takes on one interface (master 82b686d)
- [ ] MOTU M4 loopback: cable output 1 into inputs 1 and 2 (or a split),
  two Recording tracks on M4 In 1 and In 2, M4 as default output, click
  or drum loop, record ~20 s. Zoom into a click: transients on the same
  sample. Tool:
  `SLIMPHONIC_TAKE_A=<take1>.wav SLIMPHONIC_TAKE_B=<take2>.wav cargo test compare_two_takes -- --ignored --nocapture`
  → lag must be 0. Audio popup shows "inputs: 1/1".

### Two interfaces at once (masters 2dbc594, 10a0d84)
- [ ] Audio popup "Input clocks" after ~30 s: M4 "in sync", onboard
  ~"+58 ppm".
- [ ] One click split into an M4 input and the onboard input, both
  connected ≥ 2 minutes: `compare_two_takes` lag ≈ 0 ms (within ~0.3 ms),
  the same on every repeat. → A constant offset goes into
  `input_record_offsets_us` in `~/.config/slimphonic/settings.json`.
- [ ] Record 10+ minutes on both: the onboard take's status says
  "input clock +58 ppm, corrected"; both clips are exactly the same
  length; lag the same at start and end (trim to the last minute and
  rerun the tool).
- [ ] Monitor the onboard input for several minutes: no clicks; CPU popup
  `monitor_starved`/`monitor_overflows` stay 0.

### Writer health, rate change, losses (master 428092d)
- [ ] Record onto a nearly full USB stick: take stops by itself with the
  error in the status bar, a clip appears for what was recorded, no
  restart loop. Pulling the stick mid-take behaves the same.
- [ ] Connect an input, monitor, switch the sample rate: monitoring
  continues at normal pitch after a short reconnect; a new take plays at
  the right pitch/length; switching mid-take places the take and resumes.
- [ ] Mute a monitored Recording track for a minute, unmute: current
  input at once, counters stay 0.
- [ ] (Optional) record under disk stress (`stress-ng --hdd 4`): status
  bar "ms lost" line, take stays on the grid, `take_audio_lost` in the
  CPU popup.

### Backend seam (master 90b6457)
- [ ] Playback, Audio popup rate/buffer changes, play/stop and recording
  behave exactly as before the `AudioBackend` refactor.

---

## Plugins and effects

### Presets (master a6dedb3)
- [ ] Triadic Synth: Init/Load/Save as before; save two presets, step with
  ⏴ ⏵ (wrap, name shown in the bar); Ctrl+Z in the synth window undoes
  one step at a time.
- [ ] Luthier: detach a Key/Vel slider, Save; Init reattaches it; Load or
  the arrows detach it again; Ctrl+Z works. Files in
  `~/Documents/Slimphonic/Presets/luthier/User/`.
- [ ] Drum Kit: load pads, Save, Init (empty kit), Load (kit back); rename
  a sample on disk and Load: status bar names the pad and path.

### Reverb ducking (master 329d346) — sounds good per Bram; fine-tune later
- [ ] Vocal: Mix ~40 %, Decay ~3 s, Duck Amount 12-18 dB: words dry and
  clear, reverb blooms ~0.3 s after phrases. Pumping → Release 400-600 ms;
  click at phrase start → raise Attack.
- [ ] 16th hi-hat loop: Amount ~12 dB stays crisp; Release 80-120 ms makes
  it breathe between hits.

### Drum Kit warmth (master 881cc42)
- [ ] Sweep Warmth 0-100 on a loop: level stays put (was +9 dB), thicker
  and rounder, slightly softer hats; no clicks when jumping the knob;
  first hits after Stop/Play at the right level. → Not enough bite at
  100? (`MAX_DRIVE`, `TILT_DEPTH` in `crates/warmth`)

### Parametric EQ analyzer (master 7dc128e)
- [ ] Curve/Histogram/Heatmap: no step at 250-260 Hz in height or flicker;
  bass moves slower than mids, changing gradually over 300-800 Hz;
  mids/treble a few dB higher than before. → Tilt 1.5 dB/oct right on
  your mixes?

### Sidechain dropdown (master 9398c48)
- [ ] Kick → Bass: in the Mixer, Kick selected, right-click Bass's empty
  connector, "Sidechain to this track" (dimmed cable); Wummsgeber on Bass:
  dropdown lists only None and Kick; Audio trigger ducks the bass on each
  kick; Kick not heard through Bass. Remove the cable: "Kick (not
  routed)" in warning colour; Master compressor has no dropdown; delete
  Kick: status bar message and ⚠ until the dropdown is clicked; long
  names truncate in the narrow Limiter window.

### Panel headings (masters 23e53c0, 9f4181d, f5b38e0)
- [ ] Compressor, Gate, Limiter, Delay (Time/Feedback/Filter), Luthier:
  heading underlines stop at each pane's right edge; other panels look
  unchanged; window sizes unchanged, no new scrollbars.

---

## Tracks pane, editors, windows

### Drop zones (masters e7589a6, 6761fa5, 74b9b2c, 66422c0)
- [ ] Left of the separator below the tracks: whole area lights up for a
  sample/instrument, hint "Drop instruments or samples here"; sample →
  Sampler track, instrument → instrument track; effects/clips ignored;
  "+ Add track" still opens its menu; hint hides when tracks fill the pane.
- [ ] Right of the separator: hint text; sample → Samples track (snapped),
  MIDI clip → instrument track "(empty)" with the clip, automation clip →
  automation track with the clip; effects not accepted; one Ctrl+Z each.
- [ ] Drag a placed clip into the empty right area: new track of the right
  kind, snapped, same length; Ctrl = copy; one Ctrl+Z.
- [ ] Double-click an empty Instrument/Automation lane and close the
  editor untouched: clip gone, no leftover undo step.
- [ ] Separator: 1 px, stops above the scrollbar, exactly at bar 1.

### Editor window placement (master 574604c)
- [ ] First open: centred halfway between your click and the lanes, fully
  on screen; unmoved windows re-place at the new halfway point; a moved
  window reopens where you left it (also after an instrument swap);
  near the screen edge it is pushed fully on screen; positions forgotten
  after restart.

### Plugin GUIs (masters 6aeac74, 285cf88, 9aff6fa, 2b0106f)
- [ ] Vital/Surge: draws at once, stays visible when another app or the
  main window has focus, no flicker when dragging; Generic tab and back
  works; check whether wrappers group under Slimphonic in the panel.
- [ ] CPU: idle main thread a few percent (`top -H -p $(pgrep slimphonic)`);
  Vital playing + knob drags smooth; typed notes into Vital's window and
  Space still work.
- [ ] Swap Triadic → Vital → Surge → Triadic on one track: each shows its
  own view; undo a swap; Bus change closes the editor.
- [ ] Close Vital's editor, wait 10+ minutes, reopen: instant and alive
  (also Surge: not black).

### Quick fixes from the song test (masters a8511aa, 164c835)
- [ ] CPU button stays plain after a dropout; piano roll 8 px click
  threshold and 1-beat loop; Space in the automation editor; 9 bars of
  scroll room; effects only light up on tracks that accept them; Mixer
  connector click selects; Delete on automation clips; white automation
  curves in lanes.
- [ ] Double-click only counts on the same item (Browser lists, preset
  dialog, folder picker, track names, effect slots).
- [ ] Surge XT VST3 with its window closed: knob turns and automation
  stick and are audible.

---

## External sync

- [ ] MIDI clock send/follow: see `MidiSyncTesting.md` (send via
  `aseqdump`, follow via the test clock source, two Slimphonics, M4
  hardware).

---

## Luthier review (2026-10-08)

- [ ] B2, Mechanics has its own mic send: on the Init patch (Pick, then
  Hammer and Bow) at Mechanics 0.25, mic Distance inside / close / far:
  the pick scrape / hammer knock / bow hair is clearly there inside the
  case (about -10 LU under the note at A3), faint close, and nearly gone
  far away. Check it no longer sounds as loud far as it does close.
- [ ] B2, Concert Grand and Old Upright: the key-on knock and bow noise
  still read as natural with the mic placement of the preset; the Resonant
  Cello's bow noise is a little less bright than before (centroid 0.64).
- [ ] B1, the damper is a faint touch: Init patch with the Hammer and the
  Finger, release a held note at Release 0, 0.5 and 1: the key-off knock
  is barely there at every Release (it used to grow with the knob), and
  from a mic outside the case (Distance far) it is inaudible. Inside the
  case it is a faint felt touch under the note. The note stops within
  about 0.1 s of the key-off; say if the damper feels late or too dead.
- [ ] B1, Concert Grand and Old Upright, a few velocities, and a bowed
  Cello held a long time: no damper tick while holding, no click when a
  released note dies away.
- [ ] A1, a key struck again: play a MIDI clip with a note on C3 and press
  C3 on the live keyboard while it sounds. Releasing either one should not
  cut the later note short: it rings until both offs have come (the second
  off releases it).
- [ ] A2, A3, power saver on, Concert Grand: play fast chords of 5 to 8
  notes. Notes drop out gradually (the quality ladder first), never the
  whole chord at once when one more note arrives. With a bowed Cello and
  Bow attack 400 ms: a slowly swelling soft low note is not the first one
  given up when you add notes over the budget.
- [ ] A7, strings 2 and 3 are offsets: load each factory preset (Grand,
  Harp, Upright, Cello, Tango, Violin) and play a few notes: every one
  sounds as before (the render compare says bit-identical). Then on the
  Tango, turn the main Damping knob 1, 6, 20: the whole note, all three
  unison strings, gets shorter and longer. String 2 and 3 rows show
  +/- readouts with 0 at the centre (Damping in s, Brightness and
  Stiffness in %, Step and Fine as before).
- [ ] A8, note-end events: play and release notes on a Luthier track in the
  app and from a clip; nothing should change to the ear. A host that lights
  or frees voices from CLAP's note-end (Bitwig-style voice meters) now sees
  each note end once, also for choked and stolen ones.
- [ ] C1, radiativity shelf (+6 dB above ~600 Hz on the strings' directs):
  play every factory preset, A/B against your memory of the dull version:
  brighter, more present, at the same loudness (every preset within 1 LU of
  before). Listen to the Concert Grand's and Concert Harp's treble, and for
  any harshness on the pick (Init, Tango). High keys (A4 and up) get the
  most lift (the partials come within ~0 dB of the fundamental there):
  tell me if the top octave is too bright, the shelf can then follow the key.
- [ ] C4, T60 follows the pitch ((220 Hz / f0)^0.4): on each preset the
  A3 region sounds as before; the bass rings longer (C2 about 1.6x), the
  treble dies sooner (C6 about 0.5x, C7 0.4x). Listen to the Harp and Grand
  up high (G6 on the Harp still rings 3.3 s; the Harp preset's Sustain and
  treble are a separate unit, C6) and to the low Upright and Cello.
- [ ] C5, unisons that lock: Concert Grand (Unison detune now 0.6 ct) and
  Old Upright (Age 0.3, detune 2.5 ct, Output -1.3 dB): hold single notes
  and chords in the middle register: the sustained note should hold its
  level without a slow tremolo or a dip to nothing, and keep the two-stage
  decay. Each extra unison string now differs a little (0.3 ct, 5 % stiffness,
  10 % strength, the same every time for a key). The Old Upright has less
  age (0.3), so it is a little less dead and shorter than before.
- [ ] C2, a real hammer (1.5 m/s at v100, was 0.35): play the Concert Grand
  and Old Upright across the keys and velocities: a clearly brighter, more
  alive attack, soft notes much softer (Grand Dynamics now 0.7: v40 to v127
  spans about 15 LU at C4, was 10). The Grand is about 4 LU and the Upright
  about 2.5 LU quieter than before at v100 so that v127 stays under the knee;
  turn the Output up if you want it back (the loudest v127 notes then clip
  softly). Init patch with the Hammer: as loud as before, noticeably
  brighter and closer to the Pick. Check the treble of the Grand (C6 and up)
  for metallic edge.
- [ ] C3, finger: Init patch with the Finger (Eco and High): a little more
  life in the attack (the High tier's fourth partial 11 dB higher); same
  loudness. The Concert Harp is unchanged to the ear (it is moved in the
  next unit).
- [ ] C6, Harp Shape (Shape pill: Harp, a long narrow soundboard): the
  Concert Harp preset now sits on it, Sustain off (a palm damps each string
  when the finger lets go), Release 0.2, finger 12 cm from the bridge,
  Damping 7.5, Key follow 1, no sympathetic strings (they kept the treble
  ringing 2+ s). Bass rings about 10 s, G6 about a second. Play glissandi,
  arpeggios, a bass note and a high one: pluck character, no dull top, no
  boom. Try the Shape pill on the other presets: the Harp board is a
  light, quick, bright board (canvas: a slender trapezoid lying along x;
  holes in a column on the player's side).
- [ ] C7, phantom partials: play the Concert Grand loud (v127) in the
  middle: a faint extra shimmer on top of the note, ringing with it
  (about 34 dB under the fundamental at C4), nothing audible at soft
  velocities, and no change to the level. Bowed notes have none (gated).
- [ ] C8, tension-modulation glide: play the Concert Grand loud (v127) in
  the middle and low register: the note starts a few cents (about 4.5 at
  C4) sharp and settles within about half a second, like a real piano's;
  soft notes stay put. A bad sound would be a wobble or a seasick rise:
  tell me. Old Upright Output is now -2.4 (was 9.5 before the review's
  hammer, shelf and glide changes) to keep every loud note under the knee.

## Tabs widget (2026-10-08)

- Browser pane: Samples/Insts/Effects/Clips read as tabs (rounded top corners, open
  at the bottom); the active one opens into the filter box, the others sit on one
  unbroken baseline; right-click Samples still offers "Manage sample libraries...".
- An effect editor's Native/Generic strip, and an instrument editor's: same look,
  switching works, a plugin without a native GUI shows one active "Generic" tab.
- Hover on an inactive tab gives a faint fill, nothing on the active one.
- The baseline continues under the controls to the right (DAW toggle, sidechain
  picker, preset load, undo) without a break.
- [ ] Recorder take view: Waveform / Spectrogram are now a tab strip over the
  plot, the baseline running on under "Snap to zero crossing"; switching
  views still keeps the zoom and selection.

## Luthier preset voicing (2026-10-08)

- [ ] Levels: load each factory preset in turn and play a C3-E3-G3-C4 chord at
  v100: Cello, Violin, Tango and Harp sit within 1 dB of each other (chord RMS
  -28 dBFS); the two pianos 3-5 dB under (Grand -31.4, Upright -32.9) because
  one hot key each (Grand B5, Upright F#7) reaches the -6 dBFS knee at v127
  first. If you want the pianos matched, the fix is a per-key level law for the
  pianos, not more Output: say so and it becomes a unit.
- [ ] Concert Grand (Output 0.6 -> 1.5): v127 single notes stay clean, a v127
  chord only lightly rounded by the ceiling.
- [ ] Old Upright (Output -2.4 -> -0.2, Rattle 1 gap 0.035 -> 0.05): the loose
  part still buzzes on hard bass notes but no longer slaps on A0 at v127; a
  slammed v127 chord compresses a little (in character). Say if the buzz is now
  too tame.
- [ ] Resonant Cello (Bow speed vel 0.75 -> 0.7): soft (v40) bass notes a few
  LU more audible, still clearly softer than v100 (v45-v127 span 17-28 dB);
  v100 unchanged.
- [ ] Tango 12-string (Output -9 -> -14, Dynamics 0.8 -> 0.5, Pick stiffness key
  0.6): a v127 strum no longer clips; the top octave (C6 and up) is no longer
  5-8 dB weaker than the middle; velocity range narrower than before (v40 to
  v127 about 13 dB) - say if you want it wider.
- [ ] Concert Harp (Output -6.7 -> -5.7): 1 dB up; a glissando's peak 0.55.
- [ ] Three-String Violin: unchanged.
- [ ] Distinctness: play the same phrase on all six: Grand (bright, long, wide
  pair), Upright (close, dark, buzzing), Cello (dark bowed, vibrato), Violin
  (bright bowed section), Tango (bright picked courses), Harp (gut plucks on a
  long board) should each be unmistakable.

## Grouping Step 2, chunk 6: the layout pass (2026-10-08) — nothing should look different

- [ ] Row heights and gaps in the Tracks pane are as before; Mixer strips line up
  exactly with their tracks at the top and bottom of the list and while
  scrolling; Master's height unchanged.
- [ ] Ropes from a track scrolled off screen still draw.
- [ ] The drag insertion line sits in the gap between rows, indented inside a
  group; the Group header still lights up; indentation bars unchanged,
  including the tint when the parent is selected.
- [ ] With ~40 tracks, scrolling to the bottom still shows "+ Add track";
  renaming a track and scrolling it off screen keeps the text field.
- [ ] After launching once, ~/.config/slimphonic/settings.json has a
  `track_layout` section; setting `standard_height` to 0 there gives a
  status-bar warning and 30 px rows (then put it back to 38).

## Grouping Step 2, chunk 7: Collapsed, Expanded, the +/- buttons (2026-10-08)

- [ ] Select one track: minus and plus pills appear at the lane's right edge.
  Minus: a thin line in a darker shade of the track colour, each clip a
  coloured mark over its time span, no name/knobs/M/S. Plus: the row doubles;
  name, knobs and M/S stay where they were, clips stretch taller with notes,
  waveform or curve visible.
- [ ] Hover a collapsed line: the name tooltip. One click selects it (the line
  shows the track colour in the gaps beside it); a second click, or a
  double-click, brings it back to Standard.
- [ ] Select a Standard, an Expanded and a Collapsed track; press minus on the
  Standard one: all go Collapsed. Press minus on an Expanded one: all go
  Standard. Press plus on a Standard one: all go Expanded.
- [ ] On a Group: minus collapses the Group and its members.
- [ ] An Instrument with linked Automation: the automation follows it in every
  state; pressing the automation's own button moves the parent too. A free
  Automation track can be Expanded.
- [ ] Mixer stays row-aligned with mixed heights; Pan/Vol/endpoint don't move
  between Standard and Expanded; a collapsed track shows no strip and a rope
  to it ends on its line.
- [ ] Ctrl+Z undoes each press or click-expand as one step. Scrolling stays
  smooth and aligned with mixed heights.

## Grouping Step 2, chunk 8: Group folding and Ctrl+0 (2026-10-08)

- [ ] Fold/unfold: put Expanded, Collapsed and Standard tracks in a Group and
  click the triangle left of its name: the members become lines, the header
  stays put and shows "▸ n". Click again: every height comes back. Ctrl+Z
  undoes each click on its own.
- [ ] Linked automation: fold a Group holding an Instrument with a Linked
  Automation Track; both become lines and both come back on unfold.
- [ ] Empty Group: the triangle is faint and does nothing.
- [ ] Drag out and in: drag an Expanded member out of a folded Group — it shows
  Expanded again; drag an Expanded track onto the folded Group's header — it
  becomes a line and comes back Expanded on unfold. Undo each.
- [ ] Ctrl+0 after mixed heights and a fold: everything Standard and unfolded;
  one Ctrl+Z restores it all; a second Ctrl+0 adds no undo step; Ctrl+0 while
  renaming a track does nothing. (egui's own Ctrl+0 zoom reset no longer
  fires in the main window — say if you used it.)
- [ ] A drag starting on the triangle strip still moves the Group.

## Automation tracks warn about lost targets (2026-10-08, Bram's judgement call 4)

- [ ] Make an Automation track target an effect's parameter, then remove that
  effect in Filters & Effects: the status bar reports the disconnected
  target and a red ⚠ appears at the right end of the track's name button.
  Hover: "Lost target(s): Track — Effect — Param … Pick a new target."
- [ ] Click the ⚠: the target dialog opens; pick any target: the ⚠ is gone.
- [ ] Ctrl+Z after the removal: the target returns and the ⚠ is gone; Ctrl+Y:
  the ⚠ comes back. Collapse the track: no glyph.

## Adversarial review fixes (2026-10-09)

- [ ] Wummsgeber cycle view: in Sync mode at a fast Rate (1/16, 140 bpm) with a
  drum loop: the drawn waveform now covers the whole beat — nothing missing at
  the start or the end — and the previous beat stays visible until the new one
  overwrites it left to right (scope style, no wipe at the beat). Audio
  trigger mode: same.
- [ ] Fold a Group with several members and click each member's thin line: the
  clicked member is selected, never the one below.
- [ ] Settings: put a deliberate typo in ~/.config/slimphonic/settings.json,
  launch: a status-bar warning names the parse error and the file is left as
  it was; fix the typo and relaunch: everything back.
- [ ] Delete a Bus that an Automation track targets: the ⚠ appears on that
  Automation track like it does for a removed plugin.
- [ ] Load a third-party plugin that reports a huge latency (or trust the
  test): a status-bar warning says it was clamped.

## CLAP completeness U3: parameter metadata in the generic panel (2026-10-09)

- [ ] Open Surge XT (or Surge XT Effects) on a track and switch its editor to
  Generic: the parameters are now grouped under collapsing module headers
  (Surge has 15 modules, ~775 params; headers start closed), not one long
  flat list. Vital: same check.
- [ ] Parametric EQ (bundled, Generic tab): the band Type rows show the
  plugin's own names (Off, Peaking, ...) instead of a raw number.
- [ ] Automation target dialog on a track with Surge XT: no hidden or
  read-only parameters are offered; the offered ones are unchanged.
- [ ] A plugin's bypass parameter (if it has one) draws as a toggle, a
  read-only one as plain text.

## CLAP completeness U4: clap_host_params (2026-10-09)

- [ ] Surge XT Effects on a track, Generic tab: change the FX Type parameter —
  the other rows' names change to the new effect's parameters within a
  frame (9 names changed in the test). Our automation dialog shows the new
  names too.
- [ ] Load a Surge XT patch from its own GUI, then look at the Generic tab:
  values follow the patch without the knobs' automation-override ring lighting.

## CLAP completeness U2: Browser metadata and category grouping (2026-10-09)

- [ ] Browser → Effects: Native and Discovered each group by category (Reverb,
  Delay, EQ and filters, Dynamics, Distortion, Modulation, Pitch and time,
  Utility and mixing, Other), collapsible, remembered; Slim Reverb under
  Reverb, Slim Compressor/Gate/Limiter under Dynamics, Slim Parametric EQ
  under EQ, Slim Saturation under Distortion, Slim Recorder/Wummsgeber under
  Utility. Typing a filter flattens the list; clearing it regroups. The
  Instruments tab stays flat.
- [ ] Hover a CLAP plugin row (Surge XT, Vital, a Slim one): the tooltip shows
  name, vendor, version, its category words and the description, then the
  drag hint. VST3 rows look as before.
- [ ] Right-click a CLAP row: "Manual…" / "Website…" / "Support…" appear only
  when the plugin provides a URL (Surge XT does) and open in your browser.

## CLAP completeness U6: HiDPI scale, the plugin's global menu (2026-10-09)

- [ ] Right-click the empty part of a plugin editor's top bar (next to the
  Native/Generic tabs) with Surge XT or Vital: the plugin's own global menu
  (patch/zoom entries for Surge); a plugin without one shows "No plugin menu
  entries."; right-clicking the tabs or the preset field does nothing new.
- [ ] If you have a HiDPI setup (or run once with WINIT_X11_SCALE_FACTOR=2):
  Vital's native editor opens sharp and the wrapper window fits it exactly.

## Web catalogue C7: the Browser's fifth tab "Web" (2026-10-09)

- [ ] The Browser pane is wider now: its minimum went from 120 to 245 pt so
  five tabs fit (the old four already overflowed below ~192 pt). Check all
  five tab titles read without overlap at the narrowest width, and that the
  wider default doesn't crowd the Tracks pane on your screen.
- [ ] Web tab: "Show all" toggle with an "N of M: editor's picks" line; rows
  under Instruments / Effects / Both. Toggle it and type a filter: the
  grouping goes flat and matches name, vendor and description. (All 12
  entries are picks today, so Show all changes nothing yet.)
- [ ] Double-click a small entry (Dragonfly Reverb, 2 MB): the row shows
  "⬇ N %" with a thin accent bar, then "✔ 3.2.10"; the four Dragonfly plugins
  then appear in the Effects tab without a restart, and load on a track.
  Right-click offers Uninstall; after it, the files under ~/.clap are gone.
- [ ] Vital's row shows an "Open vital.audio" button that opens your browser.
- [ ] Cancel mid-download (double-click again, or the menu) → "cancelled",
  nothing placed; Dismiss clears it. A failed row shows "⚠ failed" with the
  reason on hover.
- [ ] Not testable until a big entry exists (Cardinal, C12): the
  "Download 1.1 GB?" dialog.

## Web catalogue C8: the inspector window (2026-10-09)

- [ ] Right-click a Web row → "Details…": a 420×560 window opens between the
  click and the Tracks lane with placeholder image, name, vendor, state,
  versions, licence link, formats, description, editor's note, GitHub
  snapshot "as of <date>", size, and any warnings. Double-click an
  installed row opens it too.
- [ ] Open Details on A, then on B: only B's window remains. Escape closes
  it; a running download keeps going (its "⬇ n %" and bar advance live
  inside the window while open).
- [ ] Homepage, Source and the licence link open your browser; Vital's
  inspector shows the link paragraph with one button.
- [ ] Shrink the window: the text wraps, the button row stays reachable.

## Web catalogue C9: one row per plugin across formats (2026-10-09)

- [ ] Instruments tab: Surge XT appears once (the CLAP), no second
  "Discovered" VST3 row; Effects tab and the effect picker list Surge XT
  Effects once; Change Instrument lists Surge XT once. Vital unchanged.
- [ ] Note: the smoke run after this unit showed 1-7 xruns that tracked the
  machine's load average (0 at idle); the unit touches no audio code. If
  you hear dropouts on an idle machine, say so.

## Web catalogue C11: pictures and the GitHub Refresh (2026-10-09)

- [ ] Open an inspector (Details…) on Dexed or Surge XT: the placeholder
  shows briefly, then the plugin's picture, fitted in the 96 pt square.
  A second open is instant (cached under ~/.cache/slimphonic/web/images).
- [ ] Click Refresh next to "as of <date>": stars and latest release
  update, the date becomes today, and the button greys out with
  "refreshed … ago" on hover. Clicking twenty times in a row must not
  trip GitHub's limit (the button is gated 24 h).
- [ ] Offline (or with the network blocked): the placeholder stays, the
  failure reason is the hover text, nothing hangs.

## Web catalogue C12: the full catalogue, 32 entries (2026-10-09)

- [ ] Web tab: 13 picks by default; "Show all" reveals 32 under Instruments
  / Effects / Both, with "1.1 GB" after Cardinal and "alpha" after
  Shortcircuit XT.
- [ ] Double-click Cardinal: the "Download 1.1 GB?" dialog appears; Cancel
  aborts. (If you let it run: ~1.1 GB download, then three plugins in a
  `Cardinal.clap/` bundle dir, all three in the Browser.)
- [ ] Install one from each shape: a deb (ChowKick, via `ar`), LSP (via 7z;
  198 plugins in one file plus a companion .so beside it), a VST3-only
  one (Geonkick → ~/.vst3). Each appears in the Browser without restart.
- [ ] Vitalium is a link row with a distro hint in its inspector; Vital's
  inspector shows the placeholder (its picture URL is dead upstream).
- [ ] Known upstream quirk: DPF-Plugins' 3BandEQ, 3BandSplitter and
  PingPongPan share MVerb's plugin id, so only one of the four shows.

## Web catalogue: quarantine (2026-10-09)

- [ ] Simulate a crash: with a web-installed plugin (e.g. Dragonfly), create
  a marker by hand — copy any file to
  ~/.config/slimphonic/quarantine/<anything>.json holding
  {"path": "<the .clap's full path>", "written_at": 0} — and restart. The
  status line names it ("crashed while loading last time and was not
  loaded"), the plugin is absent from the Effects tab, its Web row says
  "⚠ crashed last time".
- [ ] Right-click that row → "Try again": the marker goes, the plugin is
  back in the Browser without a restart.

## Visual tweaks V1: tabs and the Browser heading (2026-10-09)

- [ ] Browser: a "Browser" heading, tabs flush underneath, no separator;
  tabs touch with one shared border line (no doubled lines); drag the
  pane to its minimum (237 pt): five readable tabs.
- [ ] A wrapper window (Native/Generic): tabs at the Browser's height (26 pt,
  the bar is 30 pt now); the preset field and Sidechain dropdown still sit
  aligned beside them.
- [ ] Recorder (Waveform/Spectrogram) and Luthier tab strips look the same
  as before apart from the touching tabs.

## Visual tweaks V2: pan readout, side-by-side track knobs (2026-10-09)

- [ ] Hover/drag a Mixer pan, the Master pan, a track's Input pan, a
  Triadic Synth Osc pan and a Drum Kit pad pan: each reads -100 % .. +100 %
  with 0 % at centre. Double-click one and type "L30": it shows -30 %.
- [ ] Track row: the two small knobs run Pan then Gain, left to right,
  like the Mixer; their automation rings don't touch; the name column
  moved only ~2 px right.
- [ ] Group indentation bars still look right at depth 1 and 2.

## Visual tweaks V3: Bus lane, Group colour, bars, triangle (2026-10-09)

- [ ] Select a Bus: its colour shows across the row's full width, no dark
  block on the right.
- [ ] Ctrl+G makes a coloured Group (not grey); renaming it changes the
  colour; the name button's swatch overrides it. A project saved with a
  grey Group opens coloured.
- [ ] Select a Group: its members' indentation bars are the same colour as
  the Group's row background.
- [ ] An empty Group has no triangle; add a track and it appears.

## Visual tweaks V4: Default / Highlighted / Selected rows (2026-10-09)

- [ ] Click an Instrument inside a Group: the Group row gets the dim
  background with an unlit name pill; the Instrument's pill is bright; its
  siblings keep the default row with the Group-coloured bar.
- [ ] Select the Group itself: only then is its pill bright. Select two
  members: both bright, the Group dim-unlit. The Mixer rows follow.
- [ ] A highlighted Group never acts as selected: Delete, +/- height,
  Ctrl+G and drags act on the real selection only.

## Visual tweaks V5: Triadic Synth fade in semitones (2026-10-09)

- [ ] Triadic Synth: both fade rows show a stepped "st" knob, 0 at the top,
  -48..+48. Hover text says where the fade starts/ends.
- [ ] Fade In at -12 st with 700 ms: the cutoff sweeps up an octave into the
  set value; +12 st sweeps down from an octave above. 0 st: no fade at all.
- [ ] Factory presets (Acid, Reese, Classic House, …) were converted from
  the old fraction to semitones using each preset's cutoff: they should
  sound as before. Say so if one changed audibly.
- [ ] A project saved with the old knob reads its ±1.0 as ±1 semitone
  (pre-1.0, no migration): re-set the knob where it matters.

## Visual tweaks V6: a Group with an instrument has a MIDI lane (2026-10-09)

- [ ] Group two instruments (Ctrl+G): the Group row gets a real lane. Drop
  a MIDI clip on it and play: both instruments sound it. Move the clip
  onto one child: only that child plays it.
- [ ] Remove the last instrument from the Group: the lane turns back into
  the transparent placeholder; add one again and the Group's clips return.
- [ ] Open the Group clip's piano roll and preview: it sounds on the first
  instrument below the Group. Undo of a placement on the Group works.
- [ ] Not built: live MIDI / computer keyboard aimed at a selected Group
  (still only Instrument tracks); the song length still counts a Group's
  hidden clips.

## Visual tweaks V7: wrapper bar polish (2026-10-09)

- [ ] Triadic Synth wrapper: 2 px more above the tabs; no line under the tab
  row (only the strip's baseline); the selected tab's border unbroken, in
  front of its neighbour; its label in the plugin's accent colour.
- [ ] No vertical separator between the tabs and the sidechain / preset /
  undo groups (a 10 pt gap instead); undo and redo show ↩ ↪ arrows.
- [ ] Browser tab strip: the selected tab label is in the DAW accent now.

## Web catalogue: install failure fixed (2026-10-09)

- [ ] Cause: the app re-executed itself for the plugin probe via its own
  path, which read "(deleted)" once a rebuild had replaced the binary under
  the running app (this is what "could not run the tool: No such file"
  meant). It now re-executes /proc/self/exe. Pull, restart, double-click
  Dexed: "⬇ … %", then "✔ 1.0.1", Dexed in the Instruments tab.

## Visual tweaks V8: DejaVu Sans as the fallback font (2026-10-09)

- [ ] Piano roll / automation editor / wrapper bars: undo and redo show
  ↶ ↷ (no boxes). Web tab: ↓ ↑ ✓ ⚠ and the inspector's ★ render.
- [ ] Text everywhere else looks unchanged (Ubuntu-Light stays the face;
  DejaVu only fills missing glyphs). Binary +1.1 MB.
- [ ] Decide: keep this, or also replace the face itself (DejaVu Sans /
  Noto Sans) — step 2, re-measures every width-based layout.

## Visual tweaks V9: DejaVu Sans Condensed everywhere (2026-10-09)

- [ ] Headings, status bar, Browser tabs, menus: the face is DejaVu Sans
  Condensed at the same point sizes (narrower, maybe lighter-looking). Say
  where a size should go up.
- [ ] Tight panels (Luthier, Parametric EQ, Drum Kit) and the Mixer: no
  clipped/wrapped labels, no new blank space. Browser min width is 228 pt.
- [ ] Arrows, check marks and stars in the Web tab and the editor buttons.

## Visual tweaks V10: Browser alignment (2026-10-09)

- [ ] The top of the Browser's tabs is level with the separator line under
  "Tracks"; "Browser" and "Tracks" headings sit at the same height.
- [ ] The Filter box has the same visible space above it as below it (8 px).

## Visual tweaks W2: Group lane gestures (2026-10-09)

- [ ] Double-click an empty spot on a Group lane that holds an instrument:
  a clip appears and the piano roll opens; double-click the clip reopens it.
- [ ] Ctrl+drag a Group clip, trim its edges, Del removes it, drag it onto
  an Instrument lane and back.
- [ ] The Group's name button: no instrument picker; right-click shows the
  Group menu. A Group with no instrument has none of the lane gestures.

## Web catalogue: DPF-Plugins install fixed (2026-10-09)

- [ ] Install DPF-Plugins: it completes (ProM.clap is a folder with thousands
  of preset files, some named with [ ]; the installer now extracts a bundle
  folder by its name alone). 15 plugins appear under Effects / Instruments;
  only one of 3BandEQ / 3BandSplitter / PingPongPan / MVerb shows (they
  share one id upstream).

## Visual tweaks W10: breathing room (2026-10-09)

- [ ] Browser tabs: two spaces of extra air either side of each label on
  top of what they had (22 px at the tab font); at the narrowest pane
  width they squeeze to one space (227 pt minimum, unchanged).
- [ ] Pills, choice buttons, track name pills and every egui button: a bit
  roomier (8 px more each side), nothing clipped. The Luthier panel grew
  ~25 pt wider from its pills (budget raised to 1040).

## Visual tweaks W11: round stacked height buttons (2026-10-09)

- [ ] Select a row: two small round 14 px buttons stacked at the lane's
  right edge, + above −, glyph 10 px centred; hover/press like the pills.
- [ ] Expand the row: only − remains, in the same lower spot; Collapsed
  rows show none. Stepping still moves the whole selection.

## Visual tweaks W12: the icon set (2026-10-10)

- [ ] Browser rows: ∿ samples, 🎹 instruments, ⚙ effects; folders ▾/▸; the
  Drum Kit pad header ▣. No boxes anywhere.
- [ ] Top bar: ⟲ ⟳ undo/redo (hover text kept), ▶ ⏹ ⏺, ⏱ metronome; the
  piano roll's ⌨ and 👻; the effect Bypass button reads ◌ bypassed / ◉ active.

## Filters & Effects: middle-drag pan fixed (2026-10-10)

- [ ] With 8+ effects on a track, middle-drag the Filters & Effects row: it
  follows the pointer and stays put after release (it used to spring back
  to one frame's worth of movement). Same on the Master chain.

## Wrapper default sizes (W14, 2026-10-10)

- [ ] Surge XT opens fitting the screen (capped at 90 % of the monitor,
  Surge asked to resize to it), no clipping.
- [ ] Vital: window and GUI exact, nothing cut at the right edge (its own
  resize used to lose the 16 px margins).
- [ ] Slim Portable Gain: both sliders fully visible with their labels (the
  plugin now reports its size times the scale; its .clap was rebuilt).
- [ ] Luthier opens without scrollbars; Triadic unchanged.

## Visual tweaks W16: Mix / Output knob in the effect header (2026-10-10)

- [ ] Compressor slot in the Filters & Effects pane: Bypass (◌/◉) then a
  small unlabelled Mix knob at the top right; the Mix row is gone from the
  slot's own list. Hover shows "Mix: 100 %".
- [ ] Compressor editor window: the header knob and the panel's own Mix
  knob move together. Saturation promotes Mix (Output stays in the panel).
- [ ] An effect with neither (Gate, Limiter, EQ): the editor header now
  shows a Bypass button only (new there), the pane slot as before.

## Visual tweaks W13: painted metronome (2026-10-10)

- [ ] Top bar: the click toggle shows the line-art metronome (16 px, 1 px
  strokes, beat marks readable); the pendulum turns accent when the click
  is on and matches the text colour when off. Hover text unchanged.

## Visual tweaks W3: Group audition (2026-10-10)

- [ ] Group two different instruments, put a clip on the Group, open its
  piano roll: the dropdown shows "Group (2 instruments)"; Ctrl+Space
  previews on both. Click a note / hold a key-column key: both sound and
  both release together.
- [ ] Pick one Instrument in the dropdown: only that one sounds. A Group
  with more than 16 instruments previews the first 16 and says so.

## Visual tweaks W5: collapsed rows at 3 px (2026-10-10)

- [ ] Collapse an Instrument track with a MIDI clip: a 3 px dark lane with
  grid lines and a 3 px clip box in the track colour; no knobs, pill or
  text; the row tint and indentation bars as on any row.
- [ ] Collapse a Bus or Group (selected and not): only the row tint, no
  coloured line.
- [ ] Select a track routed to a collapsed track: no cable to it; a cable
  pull cannot start from a collapsed row.

## Visual tweaks W6: drag from the Web tab (2026-10-10)

- [ ] Drag an installed Web row (Dexed) onto an Instrument track, the
  Filters & Effects pane (an effect) and empty space: it loads each time;
  double-click and right-click on the row still work, a drag never fires
  the double-click.
- [ ] Select Surge XT: chips "Surge XT" / "Surge XT Effects" appear under
  the row (not in the inspector: a drag from another OS window can't reach
  the main window); drag each.

## Visual tweaks W7: one plain Generic tab (2026-10-10)

- [ ] Triadic Synth → Generic: Test Note button on top, then plain rows
  (name in an aligned column, slider, value) in parameter order under the
  module headers; no oscillator icons, no ADSR knobs, no sample line.
- [ ] Surge XT, a VST3 instrument and a bundled effect's Generic tab look
  the same; module headers fold; right-click on a CLAP row opens the
  plugin's menu. (Enums are stepped sliders with the plugin's value text,
  not pills.)

## Visual tweaks W9: plugin facts in the wrapper (2026-10-10)

- [ ] An instrument's Generic tab: a weak "CLAP · version · licence" line
  level with Test Note; hover shows vendor and file path. Bundled plugins
  say MIT; Dexed says GPL-3.0; a VST3 shows no version (its descriptor
  has none).
- [ ] An effect editor (incl. one with a preset field): the line sits left
  of Bypass and the Mix knob, truncating rather than overlapping.

## Schrittmacher G0: Browser restructure (2026-10-10)

- [ ] Samples tab: a "Project" heading at the top, then the project's
  sample clips (or "no project samples yet" with none placed), then the
  filter box, then the sample libraries. → If the Project list grows past
  ~140 pt it scrolls on its own; say if that height feels wrong.
- [ ] Drag, double-click and right-click (Change colour / Rename) on a
  Project row behave as they did in the Clips tab.
- [ ] Typing in the Samples filter narrows the libraries only; the Project
  rows stay. Switching to the Samples tab still focuses the filter box.
- [ ] Clips tab: only MIDI and Automation (then "Browse for more").

## Schrittmacher G3: Browser group, template drop, lane glyph (2026-10-10)

- [ ] Clips tab: MIDI, then "MIDI generators" with a "▦ Schrittmacher"
  template row, then Automation. → Say if ▦ reads wrong at the Browser's
  size; it is `icons::GENERATED`.
- [ ] Drag the template onto an Instrument lane: ghost and status bar say
  "Schrittmacher", the landing preview is one cycle (one bar for the
  Init), the drop places "▦ Schrittmacher 1" and opens nothing. Ctrl+Z
  removes clip and instance in one step.
- [ ] Drop the template below the last track: a new Instrument track with
  the clip. Play: four kicks per bar on the Drum Kit's pad 1 note (36),
  once an instrument is on the track.
- [ ] Right-click the template: no menu; select it and press Enter: a hint
  in the status bar. Right-click a generator clip: Clone, Rename, Delete.
- [ ] Filter "schritt": the template stays, "Schrittmacher 1" is found.
- [ ] Double-click a placed generator clip: a placeholder window (the real
  editor is G4), never the piano roll.

## Web catalogue K1: eleven more plugins (2026-10-10)

- [ ] Browser → Web → Show all: Aeolus, PeakEater, RoomReverb, Terrain,
  Actuate, SpectMorph (experimental), vitalium-verb, sfzq, Floe, plugdata,
  AIDA-X are listed, none as a pick. → Install each; say which to demote
  to a secondary set or drop.
- [ ] plugdata asks for confirmation (291 MB). SpectMorph's note says to run
  its install.sh for the instrument data; Floe's, sfzq's and AIDA-X's say
  where their libraries / soundfonts / models come from.
- [ ] After each install the plugin appears under Instruments or Effects
  and loads on a track (every one probed OK during the build).

## Schrittmacher G4: the editor (2026-10-10)

- [ ] Double-click a Schrittmacher clip: a window "Schrittmacher — name",
  about 763×365 px, no scrollbars, three bars over eight rows. → Say if
  anything is clipped or too wide at your scale.
- [ ] Click cells (off → normal → accent → off) and drag-paint across
  cells; while the song plays the step marker runs in time per row and
  follows the audition cursor on Ctrl+Space.
- [ ] Pulse → Gate: a run of lit steps draws as one bar and sounds as one
  long note.
- [ ] Pattern follows → "song bars", place the clip mid-bar, play: steps
  stay on the song's bars; back on "clip start" they move with the clip.
- [ ] Drag Len, Vel, Off, Accent; Ctrl+Z undoes a whole drag as one step,
  Ctrl+Y redoes. Ctrl+Z in the main window is still the app's.
- [ ] Right-click a bank: Copy / Paste / Clear; 🔧 menu: Nudge left/right,
  Invert, Randomize (each click a new pattern), Copy, Paste, Clear.
- [ ] Note field: type D#3 + Enter changes the row; H9 + Enter changes
  nothing; scrolling over it steps by semitone.
- [ ] Preset bar: Init, Load (Waterfall, Four-on-the-floor), Save; each one
  undo step; a long preset name does not widen the window.
- [ ] Mute dims a row's bank and its marker; Solo silences the others. →
  Ear: a muted row inside a soloed set stays silent.

## Plugin visibility tiers T1 (2026-10-10)

- [ ] Instruments tab: Native, Discovered, then a collapsed "Hidden"; no
  "Browse for more" there (the Effects tab keeps it); Left/Right do
  nothing on Instruments.
- [ ] Effects tab: the 16 C* and 14 TAP plugins you listed sit under
  "Hidden"; hover one: "Hidden by the Editor." The other C*/TAP ones (e.g.
  C* Noisegate, TAP DeEsser) stay under Discovered. → Name any more to
  hide.
- [ ] Right-click a bundled or system plugin: Hide; it moves to Hidden;
  right-click there: Unhide. Restart: both states persist. Unhide a C*
  plugin: it stays visible after a restart.
- [ ] Right-click a Web-installed plugin: Hide and Uninstall; Uninstall
  refuses while a track uses it, like the Web tab. No Manual/Website/
  Support items anywhere in Instruments/Effects.
- [ ] Hide a plugin already on a track: it keeps playing, its editor opens;
  the track's instrument picker and "+ add effect" no longer list it.
- [ ] Type a query that matches a hidden plugin: it appears under a plain
  "Hidden" label; clear the query: the header is collapsed again.

## Schrittmacher round 2 (2026-10-10)

- [ ] Set root D, scale Minor in the top bar, drop a Schrittmacher: the
  bottom row is D4, each row above the next scale note, highest on top;
  the four hits sit on the bottom row.
- [ ] Click a step: default colour (accent), then white (127), then off
  (dark). Right-click clears it; no menu appears.
- [ ] Drag a step up and down: its colour dims toward dark below the row's
  Vel and lightens toward white above it; one Ctrl+Z undoes the drag.
- [ ] Turn a row's Vel knob: every default-velocity cell recolours at once.
- [ ] Note boxes: type a# in the left box; drag the right box up (stops
  at 8) and down (stops at 0); scroll one notch per step. → Say if the
  two boxes feel cramped at your scale.
- [ ] Gate mode: a run of lit cells is one bar in the first cell's colour,
  and sounds as one note.
- [ ] No Accent knob and no MIDI-channels switch; the window is a bit
  narrower. Randomize gives a mix of dim, default and white cells.

## Browser follow-ups (2026-10-10, evening)

- [ ] Clips tab: "Schrittmacher" (template) and "Schrittmacher 1" start at
  the same x as a MIDI clip's name; the ▦ sits where the colour dot sits
  (weak grey for the template, the placing track's colour for a clip).
- [ ] Instruments/Effects: right-click a Web-installed plugin that a track
  uses: only Hide; remove it from the track: Hide and Uninstall.

## Slim Transient Shaper S1–S4 (2026-10-11)

- [ ] Ear, first: the 16 listening files in `target/live/transient_*.wav`
  (dry, Attack ±100, Sustain ±100, Detail 100, each Speed, each curve,
  the stick clicks at Attack ±100 for the lookahead). → Say which
  settings sound right, which too much, and whether the clicks' leading
  edge still escapes at Attack −100.
- [ ] Add "Slim Transient Shaper" to a drum track: the window opens at its
  measured size (about 681×215 plus the bar), no scrollbars, no empty
  space; Attack and Sustain are the two large knobs; four panes of equal
  height; the Speed pills sit under the large knobs.
- [ ] Value texts: "+35%", "300 ms", "250 Hz", "+1.5 dB", Sharp/Medium/Soft,
  Link On by default, Clip Off.
- [ ] The scope: a flat white line at mid-height when idle; with Attack +50
  on a loop, bumps exactly at the hits, accent fill above the faint
  input; about 2 s of history; resets cleanly after Stop/Play; widening
  the window stretches the scope and leaves the panes put.
- [ ] Ear: Attack + adds snap, Attack − softens; Sustain + lengthens tails,
  − dries them; Detail brings ghost notes up without touching the loud
  hits; Release and the two Curve knobs change the tail's shape; Low 0
  leaves the kick's body alone; Link keeps loudness steady; Drive and
  Clip behave as labelled. A held pad or a steady bass note must not
  wobble (the deadband). → Any wobble: say the note and Speed.
- [ ] Hover texts on Link, Clip, Detail, Low, Sustain and Release read well.

## Drum Kit one-knob transients, `drum_punch` (2026-10-11)

- [ ] Ear: `target/live/transient_drum_punch_{0,50,100}.wav` (a synthetic
  kick/snare/hat loop): 50 equals the dry loop; 100 is snappier with
  drier tails and audible ghost hits; 0 is rounder and softer but the
  kit keeps its body. → Say where the two ends overshoot; the mapping is
  plan §9's table and is meant to be tuned by ear before the Drum Kit's
  knob is built.

## Transient Shaper: scope fix, regroup and rename (2026-10-11, evening)

- [ ] Scope: the light grey gain line is clearly visible over the accent
  fill, bumps on each hit, sits on the hairline between hits even after a
  long run with Auto level on, runs unbroken across the whole strip after
  2 s, and goes flat soon after Stop.
- [ ] Three panes, Detect / Shape / Out, every row label left, knob right,
  all knobs the same size; window about 498×223 plus the bar, no
  scrollbars. → Say which knobs deserve to be larger now that you see it.
- [ ] Detect: Transient length (3.0 ms default, 2–30), Tail length (150 ms),
  Sensitivity, Low band freq (150 Hz). Shape: Transient gain, Tail gain,
  Bite ↔ Round, Drop ↔ Fade (the arrow renders), Low band share (60 %).
  Out: Drive, Mix, Output, Auto level (on), Ceiling.
- [ ] The five bipolar knobs (Transient gain, Tail gain, Bite ↔ Round,
  Drop ↔ Fade, Output) draw the Pan-style arc from the centre and no arc
  at their default.
- [ ] Ear: Transient length at 3 ms on a snare = the old Sharp; 8 ms = the
  old Medium; 20 ms = Soft. Automation lanes and the generic panel show
  the new names.

## Drum Kit sample drop no longer falls through (2026-10-11, evening)

- [ ] Drum Kit editor over the Tracks pane (over a Samples lane and over
  the empty area below the last track): drag a sample onto a pad; the
  pad loads and nothing appears underneath; the lane and the new-track
  zone do not light up while the cursor is over the editor.
- [ ] Move the editor off the lanes: a drop on a lane or on the empty area
  still creates the clip or track as before.
- [ ] Editor open, drop just outside its edge: lands on the lane. A drop
  onto another instrument's editor still loads there once.

## One editor window at a time (2026-10-11, evening)

- [ ] First: `cargo run` after pulling; opening an instrument editor paints
  and the app no longer freezes (the deadlock from the drop fix is fixed
  in 22b7d81).
- [ ] Open a synth, then click in the Browser, the Mixer, Filters & Effects
  and the Top menu: it stays open.
- [ ] Click an empty spot, a clip or a row in the Tracks pane: it hides;
  reopen it: as it was.
- [ ] Escape in the main window closes it; Escape in the editor's own bar
  or Generic tab closes it; Escape inside a docked native plugin GUI goes
  to the plugin, not to us (its own key handling). Escape in a text field
  only cancels the edit.
- [ ] Open an effect from Filters & Effects while a synth is open: the synth
  closes; open a synth while an effect is open: the effect closes.
- [ ] A track's name button opens its editor without flashing closed.
- [ ] Unchanged on purpose, say if you want them in the rule: the piano
  roll still closes when the main window regains focus; the Schrittmacher
  editor, the automation editor and the Web inspector keep today's
  behaviour.
