# Piano Roll Shortcuts

One of the project's `help/` files — in-app help content mirrored here as
plain Markdown so it's easy to read/diff outside the app too.

This file is the source the F1 in-app help dialog is meant to mirror.
It's mirrored by hand, not generated — the single source of truth is
`SHORTCUTS` in `src/piano_roll.rs`. Whenever a shortcut is added, changed,
or removed there, update this file to match in the same change. Rows that
name a modifier role (selection, copy, precision) or the right-click action
follow the Control scheme dialog (Settings menu); the in-app list shows the
current binding, this file the Slimphonic defaults.

## Navigation

| Shortcut | Function |
| -------- | -------- |
| Ctrl + Scroll | Zoom the timeline |
| Middle-drag | Pan the timeline |

## Modes

| Shortcut | Function |
| -------- | -------- |
| 1 | Edit: a drag on empty space box-selects |
| 2 | Paint: a drag on empty space lays notes back to back, each with the length and velocity of the last clicked or edited note, on the row the drag began on; a note of that pitch in the way is skipped, never removed |
| Paint follow modifier while painting (Shift by default) | Paint each new note on the row under the pointer |
| 3 | Cut: a click on a note splits it at the pointer (every selected note there, when it is selected); a right-click also deletes the shorter part; a drag up or down draws a line that splits every note it crosses (the right button drops each shorter part) |
| Cut repeat modifier + click (Alt; Ctrl where Alt is reserved) | In Cut: split the note on every grid line from the click to its end |

## Selecting notes

| Shortcut | Function |
| -------- | -------- |
| Click | Select a note, clearing any other selection |
| Selection modifier + Click (Ctrl by default) | Toggle into / out of selection |
| Click empty space | In Edit and Paint: clear the selection; with nothing selected, place a note (the last clicked or edited note's length and velocity); with the selection modifier held it always places one |
| Drag empty space | In Edit: box-select notes |
| Drag a box edge | Stretch the selected notes |
| Precision modifier (Shift by default) while selecting with a box | The box fits the notes instead of whole bars |
| Ctrl + A | Select all notes |

## Copy & paste

| Shortcut | Function |
| -------- | -------- |
| Ctrl + C | Copy the selected notes |
| Ctrl + X | Cut the selected notes |
| Ctrl + V | Paste at their original position |
| Ctrl + D | Duplicate the selection (to the right) |

## Editing

| Shortcut | Function |
| -------- | -------- |
| Up / Down | Move the selection one row: a semitone on the Piano tab, a scale step on the Scale tab |
| Left / Right | Move the selection one grid step |
| Ctrl + Up / Down | Move the selection one octave (on the Scale tab the scale's own notes: 5 to 8 rows) |
| Alt + Q / Ctrl + U | Quantize now: the notes move to the grid by the last Tools > Quantize... settings (Strength, Starts, Ends, Keep length); every note when none is selected, locked ones on the Scale tab included |
| Ctrl + G | Glue touching/overlapping notes; every note when none is selected |
| Ctrl + L | Quick legato: stretch to the next note; every note when none is selected |
| Alt + U | Quick chop: split the selected notes by the grid |
| Copy modifier + drag (Ctrl by default) | Drag the selected notes as a copy |
| Value modifier + drag (Alt by default; Ctrl + Shift where Alt is reserved) | Up / down sets the note's velocity, left / right its pan, for the whole selection by the same amount; the lower lane switches to it; Esc cancels |
| Velocity wheel over a note (Alt + wheel; Shift + wheel where Alt is reserved) | Its velocity, 5 per notch (1 with the precision modifier, with Alt as the key); the whole selection when the note is in it. In the lower lane the plain wheel does the same on that lane's value |
| Right-drag in the lower lane | Draw a straight line; on release it sets the selected notes it spans (every note when none is selected) to the line's value at their start; Esc cancels |
| Precision modifier + drag (Shift by default) | Ignore the grid while dragging |
| Alt + V | Toggle ghost notes |
| Alt + S | Toggle snap to grid (Option + S on a Mac) |
| Right-click / Right-drag (or with Shift, per the Control scheme dialog) | Delete note(s), clear selection |
| The other right-click | A note's menu (Delete note) |
| Double-click a note | Delete it, where the Control scheme dialog's "Double-click a note" row says Delete (the Ableton preset); a double-click on empty space leaves the one note the first click placed |
| Delete / Backspace | Delete the whole selection |

## Tabs

| Shortcut | Function |
| -------- | -------- |
| Piano tab | Every semitone is a row |
| Scale tab | Only the song's scale notes are rows; a dragged chord keeps its distance in scale rows, a note outside the scale is a locked thin line between two rows: it plays, but cannot be selected or edited here (use the Piano tab). Not for an instrument that names its notes (a Drum Kit) |

## Undo & history

| Shortcut | Function |
| -------- | -------- |
| Ctrl + Z | Undo |
| Ctrl + Shift + Z | Redo |
| Ctrl + Y | Redo |

## Playback

| Shortcut | Function |
| -------- | -------- |
| Space | Play / stop the song from this clip's first placement |
| Ctrl + Space | Play / stop just the notes in this clip |
| , / . | Move the start position one bar left / right; Shift: one grid step |
| Click a piano key | Play that note (or drum pad); drag to glide |

## Help

| Shortcut | Function |
| -------- | -------- |
| F1 | Show / hide shortcut lists |
| Esc | Close |

