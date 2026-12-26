# Piano Roll Shortcuts

One of the project's `help/` files — in-app help content mirrored here as
plain Markdown so it's easy to read/diff outside the app too.

This file mirrors the piano roll's F1 list: `SHORTCUTS` in
`src/piano_roll.rs`, and the piano roll's actions in `src/actions.rs`.
It's written by hand; a test checks its groups, function texts and order,
not the keys. Rows that name a modifier role (selection, copy, grid, the
value drag, the velocity wheel, the note double-click) or the right-click
action follow the Control scheme dialog (Settings menu); the in-app list
shows the current binding, this file the Slimphonic defaults.

## Navigation

| Shortcut | Function |
| -------- | -------- |
| Ctrl + Scroll | Zoom the timeline around the cursor |
| Middle-drag | Pan the timeline (both directions) |
| Up / Down / Ctrl + Up / Down | Scrolls the view just enough to keep a moved note visible |

## Modes

| Shortcut | Function |
| -------- | -------- |
| 1 | Edit: a drag on empty space box-selects |
| 2 | Paint: a drag on empty space lays notes back to back, each with the length and velocity of the last clicked or edited note, on the row the drag began on; a note of that pitch in the way is skipped, never removed |
| Hold the copy modifier at the press (Ctrl by default) | In Paint: a drag draws one note whose length follows the pointer |
| 3 | Cut: a click on a note splits it at the pointer; a right-click also deletes the shorter part; a drag up or down draws a line that splits every note it crosses (the right button drops each shorter part) |
| Copy modifier + click (Ctrl by default) | In Cut: split the note on every grid line from the click to its end |
| 4 | Listen: press a note to hear it; press empty space and move to scrub |

## Selecting notes

| Shortcut | Function |
| -------- | -------- |
| Ctrl + A | Select all notes |
| Click | Select a note, clearing any other selection |
| Selection modifier + Click (Ctrl by default) | Toggle one note into/out of the selection |
| Click empty space | In Edit and Paint: clear the selection; with nothing selected, place a note (the last clicked or edited note's length and velocity); with the selection modifier held it always places one |
| Drag empty space | In Edit: box-select every note whose start falls inside |
| Drag a box edge | Stretch the selected notes |
| Grid modifier (Shift by default) while selecting with a box | The box fits the notes instead of whole bars |

## Copy & paste

| Shortcut | Function |
| -------- | -------- |
| Ctrl + D | Duplicate the selection into the bar right after it |
| Ctrl + C | Copy the selected notes |
| Ctrl + X | Cut the selected notes |
| Ctrl + V | Paste one grid position to the right of the copied notes, selecting the pasted notes |

## Editing

| Shortcut | Function |
| -------- | -------- |
| Alt + Q / Ctrl + U | Quantize now: the notes move to the grid by the last Quantize… settings (Tools menu); every note when none is selected |
| Ctrl + G | Glue touching/overlapping notes; every note when none is selected |
| Ctrl + L | Quick legato: stretch to meet the next note; every note when none is selected |
| Alt + U | Quick chop: split the selected notes by the grid |
| Alt + V | Step ghost notes: off, on, expanded |
| Delete / Backspace | Delete the whole selection |
| Up / Down | Move the selection one row: a semitone on the Piano tab, a scale step on the Scale tab |
| Left / Right | Move the selection one grid step |
| Grid modifier + Left / Right (Shift by default) | Move the selection a fine step (1/48 beat) |
| Ctrl + Up / Down | Move the selection one octave (on the Scale tab the scale's own notes: 5 to 8 rows) |
| Copy modifier + drag (Ctrl by default) | Drag the selected notes as a copy |
| Value modifier + drag (Alt by default; Ctrl + Shift where Alt is reserved) | Drag a note up / down to set its velocity, left / right its pan (the whole selection by the same amount); Esc cancels |
| Velocity wheel over a note (Alt + wheel; Shift + wheel where Alt is reserved) | Its velocity, 5 per notch (1 with Shift too, with Alt as the key); the whole selection when the note is in it. In the lower lane the plain wheel does the same on that lane's value |
| Right-drag in the lower lane | Draw a straight line; on release it sets the selected notes it spans (every note when none is selected) to the line's value at their start; Esc cancels |
| Grid modifier + drag (Shift by default) | Ignore the grid while dragging |
| Alt + S | Toggle snap to grid; the same Snap as the Tracks pane |
| Right-click / Right-drag (or with Shift, per the Control scheme dialog) | Delete whatever note(s) it touches, and clears the selection |
| The other right-click (Shift + right-click by default) | A note's menu (Delete note) |
| Double-click a note (off by default) | Delete the note (a Controls setting, on in the Ableton preset) |

## Tabs

| Shortcut | Function |
| -------- | -------- |
| Piano tab | Every semitone is a row |
| Scale tab | Only the song's scale notes are rows; a dragged chord keeps its distance in scale rows, a note outside the scale is a locked thin line between two rows: it plays, but cannot be selected or edited here (use the Piano tab). Not for an instrument that names its notes (a Drum Kit) |

## Undo & history

| Shortcut | Function |
| -------- | -------- |
| Ctrl + Z | Undo |
| Ctrl + Shift + Z / Ctrl + Y | Redo |

## Playback

| Shortcut | Function |
| -------- | -------- |
| , / . | Move the start position one bar left / right; Shift: one grid step |
| Space | Play the selected range, or the clip, from the editor playhead in a loop (the song where the clip is placed, the clip's notes alone elsewhere); stops like the Stop button |
| Ctrl + Space | Play/stop just this clip, through its own instrument |
| Click a piano key | Play that note (or drum pad); drag along the keys to glide |

## Help

| Shortcut | Function |
| -------- | -------- |
| F1 | Show/hide this shortcut list |
| Esc | Close this shortcut list |
