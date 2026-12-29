//! The plumbing every bundled Rust CLAP plugin shares. `clap_abi` stays
//! the raw ABI; this crate is the thin, plugin-side layer on top of it:
//!
//! - [`write_c_string`] and the stream helpers ([`stream_write_all`],
//!   [`stream_read_exact`]);
//! - [`Instance`]: the object behind `plugin_data`, split into shared
//!   state (atomics, every callback) and audio state (one `&mut` at a
//!   time, by CLAP's threading rules), with the `Sync` argument written
//!   once;
//! - [`ParamSpec`] and [`PluginParams`], from which [`Instance::params_ext`]
//!   builds a whole `clap.params`;
//! - [`save_f64_params`]/[`load_f64_params`] and
//!   [`Instance::f64_state_ext`]: magic, version, parameter count, then one f64 per
//!   parameter;
//! - [`param_values`] and [`ParamEvents`]: a block's parameter events decoded
//!   once, into a fixed-capacity list that never grows on the audio thread,
//!   sorted without allocating; [`SegmentWalker`] cuts a block at those events so
//!   each value lands on its own frame;
//! - [`event_walk`]: an instrument's block as [`Step`]s, its parameter and note events merged
//!   in time order with the renders between them: nothing collected, sorted or capped;
//! - [`note_events`]: a block's note events decoded once ([`NoteEvent`]: note on/off/
//!   choke/expression, MIDI notes folded in, `-1` wildcards as [`NoteMatch`] `None`s);
//! - a plugin's `clap.audio-ports` table ([`AudioPort`], [`PluginAudioPorts`],
//!   [`Instance::audio_ports_ext`]);
//! - [`port_channels`]: the two channel pointers of one audio port, `None` for a block a plugin
//!   cannot read, and [`stereo_slices`] / [`stereo_slices_mut`] over them;
//! - a plugin's `clap.note-ports` table ([`NotePort`], [`PluginNotePorts`],
//!   [`Instance::note_ports_ext`]) and the notes it sends at a frame ([`push_note_on`],
//!   [`push_note_off`], `CLAP_EVENT_IS_LIVE` on request);
//! - [`MainThreadCell`]: main-thread-only state (a GUI) inside the shared
//!   state;
//! - [`MainThreadReport`], [`VoiceInfoHost`] and [`NoteNameHost`]: a value the host must hear about on the main
//!   thread, noticed on any thread, asked for once;
//! - [`single_plugin_entry!`]: the descriptor, factory and `clap_entry`;
//! - [`MiniCurveHost`], [`curve_value`], [`MiniCurve`] and
//!   [`mini_curve_ext`]: the shared plugin side of
//!   `clap.mini-curve-display/3` (the host's extension, `observed`, a
//!   change told as `changed` from `on_main_thread`, and the extension's
//!   functions around a plugin's `impl MiniCurve`);
//! - the sleep side of `process` ([`is_quiet`], [`TailCell`] and
//!   [`Instance::tail_ext`] for `clap.tail`, [`SleepGap`] for what slept,
//!   [`request_process`] to be woken): see the `sleep` module;
//! - [`PluginKeyRange`] and [`Instance::key_range_ext`] for `com.slimphonic.key-range` (the keys
//!   played, as a [`key_mask`]);
//! - [`LatencyCell`] and [`Instance::latency_ext`] for `clap.latency`, and
//!   [`ext_lookup`] for `get_extension` as a table of [`ext`] pointers;
//! - [`PluginRender`], [`RenderMode`] and [`Instance::render_ext`] for
//!   `clap.render`, restarting the plugin when Export switches its mode;
//! - the song's swing from the app's `com.slimphonic.swing` ([`swing_ext`] once,
//!   [`host_swing`] per block; straight where the host offers none);
//! - [`request_callback`], [`host_extension`] and the state-path mapping
//!   ([`abstract_state_path`], [`absolute_state_path`]): calls into the host,
//!   null-safe ([`Instance::request_callback`] for the instance's own).
//!
//! Every callback here is wrapped in `clap_abi::ffi_guard`, as the
//! plugins' own are, so a panic never unwinds into the host.

mod audio_io;
mod audio_ports;
mod entry;
mod event_walk;
mod extension;
mod host;
mod instance;
mod key_range;
mod latency;
mod main_thread;
mod main_thread_report;
mod mini_curve;
mod note_events;
mod note_out;
mod param_events;
mod params;
mod render;
mod sleep;
mod state;
mod stream;
mod transport;

pub use audio_io::{port_channels, stereo_slices, stereo_slices_mut};
pub use audio_ports::{AudioPort, PluginAudioPorts};
pub use clap_abi;
pub use entry::{
    descriptor, does_nothing, entry_deinit, entry_init, factory_for_id, plugin_id_matches,
    plugin_path, returns_true, PluginInfo,
};
pub use event_walk::{event_walk, EventWalk, Step};
pub use extension::{ext, ext_lookup};
pub use host::{
    absolute_state_path, abstract_state_path, host_extension, host_swing, request_callback,
    swing_ext, transport_tempo,
};
pub use instance::Instance;
pub use key_range::{key_mask, PluginKeyRange, NO_KEYS};
pub use latency::{LatencyCell, PluginLatency};
pub use main_thread::MainThreadCell;
pub use main_thread_report::{MainThreadReport, NoteNameHost, VoiceInfoHost};
pub use mini_curve::{curve_value, mini_curve_ext, MiniCurve, MiniCurveHost};
pub use note_events::{note_events, ExpressionKind, NoteEvent, NoteMatch, TimedNoteEvent};
pub use note_out::{push_note_off, push_note_on, NotePort, OutNote, PluginNotePorts};
pub use param_events::{
    param_values, ParamEvent, ParamEvents, Segment, SegmentWalker, PARAM_EVENT_CAPACITY,
};
pub use params::{
    assert_param_text_round_trips, parse_leading_number, ParamInfo, ParamSpec, PluginParams,
};
pub use render::{PluginRender, RenderMode};
pub use sleep::{
    is_quiet, passes_to_fall, request_process, tail_frames, PluginTail, SleepGap, TailCell,
    INFINITE_TAIL, QUIET_PEAK,
};
pub use state::{
    apply_f64_values, load_f64_params, read_f64_values, read_str, read_u32, save_f64_params,
    write_str, write_u32,
};
pub use stream::{stream_read_exact, stream_write_all};
pub use transport::{host_transport, Bar, HostTransport};

use std::ffi::c_char;

/// Copies `s` into a fixed C buffer, truncated to fit, always
/// NUL-terminated. An empty buffer is left alone (there is no room even
/// for the terminator).
pub fn write_c_string(dst: &mut [c_char], s: &str) {
    let Some(room) = dst.len().checked_sub(1) else {
        return;
    };
    let bytes = s.as_bytes();
    let n = bytes.len().min(room);
    for (d, &b) in dst.iter_mut().zip(&bytes[..n]) {
        *d = b as c_char;
    }
    dst[n] = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(buf: &[c_char]) -> String {
        let end = buf.iter().position(|&c| c == 0).expect("NUL-terminated");
        buf[..end].iter().map(|&c| c as u8 as char).collect()
    }

    #[test]
    fn write_c_string_fits_and_terminates() {
        let mut buf = [1 as c_char; 8];
        write_c_string(&mut buf, "Gate");
        assert_eq!(read(&buf), "Gate");
        assert_eq!(buf[4], 0);
    }

    #[test]
    fn write_c_string_truncates_to_leave_room_for_nul() {
        let mut buf = [1 as c_char; 4];
        write_c_string(&mut buf, "Threshold");
        assert_eq!(read(&buf), "Thr");
        assert_eq!(buf[3], 0);
    }

    #[test]
    fn write_c_string_exact_fit_and_edge_sizes() {
        let mut buf = [1 as c_char; 5];
        write_c_string(&mut buf, "abcd");
        assert_eq!(read(&buf), "abcd");

        let mut one = [1 as c_char; 1];
        write_c_string(&mut one, "abc");
        assert_eq!(one[0], 0);

        let mut empty: [c_char; 0] = [];
        write_c_string(&mut empty, "abc"); // must not panic
    }
}
