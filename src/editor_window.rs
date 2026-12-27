//! The one name for an editor window: what the open-one-at-a-time policy
//! (`app_tracks.rs`, `open_editor`) opens and closes, and what the window
//! placement (`ui/window_placement.rs`) remembers a window's position by.

/// One editor window, keyed by what it edits rather than by its viewport,
/// so an instrument swap (a new wrapper viewport) keeps the track's spot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum EditorWindow {
    /// A track's instrument editor.
    Instrument(u64),
    /// An effect slot's editor, by slot id (on a track's chain or Master's).
    Effect(u64),
    /// A MIDI clip's piano roll, by clip id.
    PianoRoll(u64),
    /// An automation clip's editor, by clip id.
    Automation(u64),
    /// A placed sample clip's editor, by instance id.
    Sample(u64),
    /// A Web catalogue entry's inspector, by `web_inspector::placement_key`'s
    /// hash of its id. A placement key only: it is not an editor the policy
    /// opens or closes.
    WebInspector(u64),
    /// A hardware Bus's window, by track id.
    Bus(u64),
    /// The Online libraries' browser window (one, whatever tab it shows).
    OnlineLibraries,
}
