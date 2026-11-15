//! Test-only: Latch in the held table, through the MIDI thread's handler and the computer
//! keyboard: what each track's live ring receives, in order.

use super::*;
use crate::live_events::LiveEvent;

/// The device index the single-device tests send from.
const PAD: u16 = 2;
const KEYS: u16 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Heard {
    On(u8),
    Off(u8),
}
use Heard::{Off, On};

/// Drains what `track` was sent since the last call: note-ons and note-offs, in order.
fn heard(track: &TrackHandle) -> Vec<Heard> {
    heard_on_channels(track)
        .into_iter()
        .map(|(heard, _)| heard)
        .collect()
}

/// `heard` with each note's instrument channel.
fn heard_on_channels(track: &TrackHandle) -> Vec<(Heard, u8)> {
    std::iter::from_fn(|| track.pop_live_event_timed())
        .filter_map(|(event, _, _)| match event {
            LiveEvent::NoteOn { note, channel, .. } => Some((On(note), channel)),
            LiveEvent::NoteOff { note, channel } => Some((Off(note), channel)),
            _ => None,
        })
        .collect()
}

fn pool_of(tracks: Vec<Arc<TrackHandle>>) -> LiveRoutes {
    LiveRoutes {
        pool: tracks
            .into_iter()
            .map(|t| routing::Destination::recordable(t, None))
            .collect(),
        ..LiveRoutes::default()
    }
}

/// One track in the pool; Latch as given.
fn rig(latch: bool) -> (Arc<TrackHandle>, Mutex<LiveTargets>) {
    let track = TrackHandle::new(1);
    let targets = LiveTargets {
        routes: pool_of(vec![track.clone()]),
        ..LiveTargets::default()
    };
    let targets = Mutex::new(targets);
    targets.lock_ignore_poison().set_latch(latch);
    (track, targets)
}

fn send(device: u16, targets: &Mutex<LiveTargets>, message: &[u8]) {
    let last_events = Mutex::new(HashMap::new());
    handle_midi_message(
        device,
        message,
        targets,
        &last_events,
        &egui::Context::default(),
    );
}

fn down(targets: &Mutex<LiveTargets>, note: u8) {
    send(PAD, targets, &[0x90, note, 100]);
}

fn up(targets: &Mutex<LiveTargets>, note: u8) {
    send(PAD, targets, &[0x80, note, 0]);
}

const C: u8 = 60;
const D: u8 = 62;
const E: u8 = 64;
const F: u8 = 65;
const G: u8 = 67;

#[test]
fn a_latched_chord_sounds_on_after_release_until_the_next_press_from_no_key_down() {
    let (track, targets) = rig(true);
    for note in [C, E, G] {
        down(&targets, note);
    }
    for note in [C, E, G] {
        up(&targets, note);
    }
    assert_eq!(heard(&track), [On(C), On(E), On(G)], "nothing ends");
    down(&targets, D);
    assert_eq!(heard(&track), [Off(C), Off(E), Off(G), On(D)]);
    up(&targets, D);
    assert_eq!(heard(&track), [], "D latches in turn");
}

/// Only a press with every key of the device up replaces the chord; one played while a key
/// is still down joins it.
#[test]
fn a_press_while_a_key_is_still_down_keeps_the_latched_notes() {
    let (track, targets) = rig(true);
    down(&targets, C);
    down(&targets, E);
    up(&targets, C);
    down(&targets, G);
    assert_eq!(heard(&track), [On(C), On(E), On(G)], "C still latched");
    up(&targets, E);
    up(&targets, G);
    down(&targets, D);
    assert_eq!(heard(&track), [Off(C), Off(E), Off(G), On(D)]);
}

#[test]
fn a_latched_key_pressed_again_ends_its_note_then_plays_it() {
    let (track, targets) = rig(true);
    down(&targets, C);
    down(&targets, E);
    up(&targets, C);
    // E is still down: only C's own latched note ends.
    down(&targets, C);
    assert_eq!(heard(&track), [On(C), On(E), Off(C), On(C)]);
    up(&targets, C);
    up(&targets, E);
    // From no key down: the whole chord ends, C with it, then C plays.
    down(&targets, C);
    assert_eq!(heard(&track), [Off(C), Off(E), On(C)]);
}

#[test]
fn switching_latch_off_ends_the_latched_notes_and_a_key_still_down_ends_at_its_release() {
    let (track, targets) = rig(true);
    down(&targets, C);
    down(&targets, E);
    up(&targets, C);
    targets.lock_ignore_poison().set_latch(false);
    assert_eq!(heard(&track), [On(C), On(E), Off(C)]);
    up(&targets, E);
    assert_eq!(heard(&track), [Off(E)]);
}

#[test]
fn a_press_on_another_device_leaves_a_device_s_latched_chord_sounding() {
    let (track, targets) = rig(true);
    down(&targets, C);
    up(&targets, C);
    send(KEYS, &targets, &[0x90, D, 100]);
    send(KEYS, &targets, &[0x80, D, 0]);
    assert_eq!(heard(&track), [On(C), On(D)]);
    down(&targets, E);
    assert_eq!(
        heard(&track),
        [Off(C), On(E)],
        "the pad's own press replaces it"
    );
}

/// An MPE controller plays each key on its own member channel: its keys count once each
/// over the channels, and the next press with none down replaces the chord.
#[test]
fn an_mpe_controller_s_keys_count_once_each_over_its_member_channels() {
    let (track, targets) = rig(true);
    targets.lock_ignore_poison().routes.mpe_devices = vec![PAD];
    send(PAD, &targets, &[0x91, C, 100]);
    send(PAD, &targets, &[0x92, E, 100]);
    send(PAD, &targets, &[0x81, C, 0]);
    // E is down on channel 2: a press on channel 3 joins the chord.
    send(PAD, &targets, &[0x93, G, 100]);
    assert_eq!(
        heard_on_channels(&track),
        [(On(C), 1), (On(E), 2), (On(G), 3)]
    );
    send(PAD, &targets, &[0x82, E, 0]);
    send(PAD, &targets, &[0x83, G, 0]);
    send(PAD, &targets, &[0x94, D, 100]);
    assert_eq!(
        heard_on_channels(&track),
        [(Off(C), 1), (Off(E), 2), (Off(G), 3), (On(D), 4)]
    );
}

#[test]
fn stop_ends_latched_and_held_notes_alike() {
    let (track, targets) = rig(true);
    down(&targets, C);
    down(&targets, E);
    up(&targets, C);
    targets.lock_ignore_poison().release_held();
    assert_eq!(heard(&track), [On(C), On(E), Off(C), Off(E)]);
    up(&targets, E);
    assert_eq!(heard(&track), [], "E's own release finds nothing to end");
}

/// An unplug ends the device's chord, latched and held, and its keys count as up after:
/// the next press then replaces what the replugged device latches.
#[test]
fn an_unplugged_device_s_chord_ends_and_its_keys_count_as_up() {
    let (track, targets) = rig(true);
    down(&targets, C);
    down(&targets, E);
    up(&targets, C);
    send(KEYS, &targets, &[0x90, G, 100]);
    send(KEYS, &targets, &[0x80, G, 0]);
    targets.lock_ignore_poison().release_device(PAD);
    assert_eq!(heard(&track), [On(C), On(E), On(G), Off(C), Off(E)]);
    // E's release never came; its key no longer counts.
    down(&targets, D);
    up(&targets, D);
    down(&targets, F);
    assert_eq!(heard(&track), [On(D), Off(D), On(F)]);
}

/// A focus change ends the pool's latched chord on the track it went to, as it ends held
/// notes; a claimed device's latched chord sounds on and is replaced by its next press.
#[test]
fn a_focus_change_ends_the_pool_s_latched_chord_and_keeps_a_claimed_device_s() {
    let (focus, targets) = rig(true);
    let (claimer, next_focus) = (TrackHandle::new(1), TrackHandle::new(1));
    let claim = (
        KEYS,
        routing::Destination::recordable(claimer.clone(), None),
    );
    targets.lock_ignore_poison().routes.claims = vec![claim.clone()];
    down(&targets, C);
    up(&targets, C);
    send(KEYS, &targets, &[0x90, E, 100]);
    send(KEYS, &targets, &[0x80, E, 0]);
    let mut routes = pool_of(vec![next_focus.clone()]);
    routes.claims = vec![claim];
    set_routes(&targets, routes);
    assert_eq!(heard(&focus), [On(C), Off(C)]);
    assert_eq!(heard(&claimer), [On(E)], "the claimed chord sounds on");
    send(KEYS, &targets, &[0x90, G, 100]);
    assert_eq!(heard(&claimer), [Off(E), On(G)]);
    assert_eq!(heard(&next_focus), []);
}

/// The computer keyboard counts a key as up when it is let go, not when its off is due after
/// the release grace: a chord let go and a key pressed inside the grace replaces the chord.
/// An auto-repeat release+press pair keeps the key down.
#[test]
fn a_computer_key_pressed_inside_the_release_grace_replaces_the_latched_chord() {
    use egui::Key;
    let track = TrackHandle::new(1);
    let manager = MidiManager::new(egui::Context::default());
    manager.set_active_tracks(vec![track.clone()]);
    manager.set_latch(true);
    let keyboard = manager.keyboard();
    let mut held = HeldKeys::default();
    keyboard.press(&mut held, Key::A, Some(C));
    keyboard.press(&mut held, Key::S, Some(E));
    keyboard.release(&mut held, Key::A, 1.0);
    keyboard.release(&mut held, Key::S, 1.0);
    let grace = crate::computer_keyboard::RELEASE_GRACE_SECS;
    assert!(
        held.due_offs(1.0 + grace / 2.0).is_empty(),
        "inside the grace"
    );
    keyboard.press(&mut held, Key::D, Some(D));
    assert_eq!(heard(&track), [On(C), On(E), Off(C), Off(E), On(D)]);
    for note in held.due_offs(1.0 + grace) {
        keyboard.note_off(note);
    }
    assert_eq!(heard(&track), [], "the graced offs find nothing left");

    // An auto-repeat pair on D: D stays down, so F joins and nothing ends.
    keyboard.release(&mut held, Key::D, 2.0);
    keyboard.press(&mut held, Key::D, Some(D));
    keyboard.press(&mut held, Key::F, Some(F));
    assert_eq!(heard(&track), [On(F)]);
    keyboard.release(&mut held, Key::D, 3.0);
    keyboard.release(&mut held, Key::F, 3.0);
    for note in held.due_offs(3.0 + grace) {
        keyboard.note_off(note);
    }
    assert_eq!(heard(&track), [], "D and F latched");
    keyboard.press(&mut held, Key::G, Some(G));
    assert_eq!(heard(&track), [Off(D), Off(F), On(G)]);
}

/// Latch off: every release ends its note at once (the keyboard's after its grace), and a
/// press ends nothing, as before Latch existed.
#[test]
fn with_latch_off_a_release_ends_its_note_and_a_press_ends_nothing() {
    let (track, targets) = rig(false);
    for note in [C, E, G] {
        down(&targets, note);
    }
    up(&targets, C);
    up(&targets, E);
    down(&targets, D);
    up(&targets, G);
    up(&targets, D);
    assert_eq!(
        heard(&track),
        [On(C), On(E), On(G), Off(C), Off(E), On(D), Off(G), Off(D)]
    );

    use egui::Key;
    let manager = MidiManager::new(egui::Context::default());
    manager.set_active_tracks(vec![track.clone()]);
    let keyboard = manager.keyboard();
    let mut held = HeldKeys::default();
    keyboard.press(&mut held, Key::A, Some(C));
    keyboard.release(&mut held, Key::A, 1.0);
    keyboard.press(&mut held, Key::S, Some(E));
    assert_eq!(heard(&track), [On(C), On(E)], "C's off waits out its grace");
    for note in held.due_offs(2.0) {
        keyboard.note_off(note);
    }
    assert_eq!(heard(&track), [Off(C)]);
}

/// The recorder takes live events from the ring as they arrive (`BlockCapture` dates them at
/// the drain): a latched note's off is stamped when the next press sends it, not at its key's
/// release.
#[test]
fn a_latched_note_s_off_is_stamped_when_it_is_sent() {
    let (track, targets) = rig(true);
    down(&targets, C);
    up(&targets, C);
    let released_by = crate::live_events::now_ns();
    std::thread::sleep(std::time::Duration::from_millis(2));
    down(&targets, D);
    let events: Vec<_> = std::iter::from_fn(|| track.pop_live_event_timed())
        .map(|(event, stamp, _)| (event, stamp))
        .collect();
    let (off, stamp) = events[1];
    assert_eq!(
        off,
        LiveEvent::NoteOff {
            note: C,
            channel: 0
        }
    );
    assert!(stamp > released_by, "{stamp} after {released_by}");
}

/// Drains what `track` was sent since the last call, each note with its source's
/// `latch_release`.
fn heard_flagged(track: &TrackHandle) -> Vec<(Heard, bool)> {
    std::iter::from_fn(|| track.pop_live_event_timed())
        .filter_map(|(event, _, source)| match event {
            LiveEvent::NoteOn { note, .. } => Some((On(note), source.latch_release)),
            LiveEvent::NoteOff { note, .. } => Some((Off(note), source.latch_release)),
            _ => None,
        })
        .collect()
}

/// The live hold times a latch release's offs with the press that sent them (Grid assist):
/// the press from no key down that replaces the chord, and a latched key pressed again.
#[test]
fn the_offs_of_the_latched_notes_a_press_replaces_carry_the_latch_release_flag() {
    let (track, targets) = rig(true);
    down(&targets, C);
    down(&targets, E);
    up(&targets, C);
    down(&targets, C);
    assert_eq!(
        heard_flagged(&track),
        [
            (On(C), false),
            (On(E), false),
            (Off(C), true),
            (On(C), false)
        ],
        "a latched key pressed again"
    );
    up(&targets, C);
    up(&targets, E);
    down(&targets, D);
    assert_eq!(
        heard_flagged(&track),
        [(Off(C), true), (Off(E), true), (On(D), false)],
        "a press from no key down"
    );
}

#[test]
fn the_offs_of_latch_off_stop_an_unplug_a_focus_change_and_a_plain_release_are_not_flagged() {
    type End = fn(&Mutex<LiveTargets>);
    let ends: [(&str, End); 5] = [
        ("latch off", |t| t.lock_ignore_poison().set_latch(false)),
        ("stop", |t| t.lock_ignore_poison().release_held()),
        ("unplug", |t| t.lock_ignore_poison().release_device(PAD)),
        ("focus", |t| set_routes(t, pool_of(Vec::new()))),
        ("release with latch off", |t| {
            t.lock_ignore_poison().set_latch(false);
            up(t, E);
        }),
    ];
    for (end, run) in ends {
        let (track, targets) = rig(true);
        down(&targets, C);
        down(&targets, E);
        up(&targets, C);
        heard(&track);
        run(&targets);
        let offs = heard_flagged(&track);
        assert!(!offs.is_empty(), "{end}");
        assert!(
            offs.iter()
                .all(|&(note, flag)| matches!(note, Off(_)) && !flag),
            "{end}: {offs:?}"
        );
    }
}
