//! Print through the session model: the printed clip, the placement it switches, the undo
//! step, the note cap, and the sound before and after (the notes the song build publishes).

use super::print::PRINT_NOTE_LIMIT;
use super::*;
use crate::audio::CurvedNote;
use crate::clip_placement::PlacementLength;
use crate::midi_clip::{ExpressionPoint, MidiNote, NoteExpression, NoteExpressionKind};
use crate::midi_performance::{self, MidiEffects, Performance, PrintKind};

fn app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

/// The largest difference allowed between a note's length before and after a flat Print:
/// the printed note is re-read as `(start + length) - start` in `f32`, one rounding of its
/// end beat (an ulp of a beat under 1,024 is at most 6.1e-5).
const LENGTH_ROUNDING: f32 = 1e-4;

fn note(id: u64, pitch: u8, start_beat: f32, length_beats: f32, velocity: u8) -> MidiNote {
    MidiNote {
        id,
        note: pitch,
        start_beat,
        length_beats,
        velocity,
        release_velocity: midi_clip::DEFAULT_RELEASE_VELOCITY,
        expressions: Vec::new(),
    }
}

/// Eight beats of three-note chords and single notes, varied velocities (their mean is not a
/// whole number), one note with a tuning curve and one with a pan.
fn song_notes() -> Vec<MidiNote> {
    let mut notes = Vec::new();
    let mut id = 1;
    for beat in 0..8u8 {
        let start = f32::from(beat);
        let pitches: &[u8] = if beat % 2 == 0 { &[48, 55, 64] } else { &[60] };
        for (k, &pitch) in pitches.iter().enumerate() {
            let velocity = 40 + (beat * 11 + k as u8 * 17) % 80;
            notes.push(note(id, pitch, start, 0.75, velocity));
            id += 1;
        }
    }
    notes[1].expressions.push(NoteExpression {
        kind: NoteExpressionKind::Tuning,
        points: vec![
            ExpressionPoint {
                offset_beats: 0.0,
                value: 0.5,
            },
            ExpressionPoint {
                offset_beats: 0.25,
                value: -1.0,
            },
        ],
    });
    notes[4].expressions.push(NoteExpression {
        kind: NoteExpressionKind::Pan,
        points: vec![ExpressionPoint {
            offset_beats: 0.0,
            value: -0.4,
        }],
    });
    notes
}

/// Every section on, with Velocity's Range off 100 % so the centre matters.
fn every_section(performance: &mut Performance) {
    performance.enabled = true;
    performance.chance.enabled = true;
    performance.chance.chance = 70;
    performance.chance.skew = 30;
    performance.arp.enabled = true;
    performance.strum.enabled = true;
    performance.flam.enabled = true;
    performance.humanize = midi_performance::Humanize {
        enabled: true,
        timing: 10,
        length: 10,
        velocity: 10,
        release_velocity: 10,
        pan: 20,
        tuning: 10,
    };
    performance.velocity.enabled = true;
    performance.velocity.range = 0.55;
    performance.velocity.offset = 3;
}

/// The rig: an instrument track (and a second when `second_track`) placing library clip 7
/// (`notes`, `loop_markers`, every section on) at beat 2 with `trim` and `length`, its piano
/// roll open on the first track's placement. Returns the app, the tracks' indices and the
/// first placement's id.
struct Rig {
    app: SlimphonicApp,
    track: usize,
    instance: u64,
}

const CLIP: u64 = 7;

fn rig(notes: Vec<MidiNote>, loop_markers: (f32, f32), trim: f32, length: Option<f32>) -> Rig {
    let mut app = app();
    let track = app.add_empty_instrument_track();
    let mut clip = midi_clip::MidiClip::new(CLIP, "Riff".to_string());
    clip.next_note_id = notes.len() as u64 + 1;
    *clip.notes_mut() = notes;
    clip.set_loop_markers(loop_markers.0, loop_markers.1);
    every_section(&mut clip.performance);
    clip.midi_effects = MidiEffects::Bypass;
    app.midi_library.push(clip);
    app.create_midi_instance(track, CLIP, 2.0);
    let inst = app.tracks[track].midi_instances.last_mut().unwrap();
    inst.placement.trim_start = trim;
    if let Some(length) = length {
        inst.placement.length = PlacementLength::Pinned(length);
    }
    let instance = inst.id;
    let track_id = app.tracks[track].id;
    app.open_midi_clip_piano_roll(CLIP, Some((track_id, instance)));
    Rig {
        app,
        track,
        instance,
    }
}

impl Rig {
    fn published(&self) -> Vec<CurvedNote> {
        published(&self.app, self.track)
    }

    fn placement(&self) -> &MidiClipInstance {
        self.app.tracks[self.track]
            .midi_instances
            .iter()
            .find(|i| i.id == self.instance)
            .unwrap()
    }

    fn clip(&self, id: u64) -> &midi_clip::MidiClip {
        self.app.midi_library.iter().find(|c| c.id == id).unwrap()
    }

    fn printed_id(&self) -> u64 {
        self.placement().midi_id
    }
}

fn published(app: &SlimphonicApp, track: usize) -> Vec<CurvedNote> {
    app.publish_midi_notes(app.time_sig().bar_beats());
    app.tracks[track].track.published_curved_notes()
}

/// A curve that is one point at the note's start says only the start value, which the note
/// carries already: as no curve.
fn curve(points: &[ExpressionPoint]) -> &[ExpressionPoint] {
    match points {
        [only] if only.offset_beats == 0.0 => &[],
        _ => points,
    }
}

/// The same notes, in the same order: every value equal, the length within
/// [`LENGTH_ROUNDING`]. Returns the largest length difference.
fn assert_same_sound(before: &[CurvedNote], after: &[CurvedNote]) -> f32 {
    assert_eq!(before.len(), after.len(), "as many notes");
    let mut worst = 0.0f32;
    for (i, (a, b)) in before.iter().zip(after).enumerate() {
        let (x, y) = (a.note, b.note);
        assert_eq!(
            (x.note, x.start_beat, x.velocity, x.release_velocity),
            (y.note, y.start_beat, y.velocity, y.release_velocity),
            "note {i}"
        );
        assert_eq!(x.expressions, y.expressions, "note {i}'s expressions");
        let diff = (x.length_beats - y.length_beats).abs();
        assert!(diff <= LENGTH_ROUNDING, "note {i}: {x:?} against {y:?}");
        worst = worst.max(diff);
        for k in 0..3 {
            assert_eq!(
                curve(&a.curves[k]),
                curve(&b.curves[k]),
                "note {i}'s curve {k}"
            );
        }
    }
    worst
}

#[test]
fn print_of_a_clip_with_every_section_on_publishes_the_same_notes_and_writes_a_neutral_clip_with_the_seed_and_midi_effects_choice(
) {
    let mut rig = rig(song_notes(), (0.0, 0.0), 0.0, None);
    let before = rig.published();
    assert!(before.len() > 20, "the panel plays {} notes", before.len());
    let source = rig.clip(CLIP).performance.clone();

    rig.app.print_midi_clip(CLIP, PrintKind::Flat);

    let printed = rig.printed_id();
    assert_ne!(printed, CLIP);
    let worst = assert_same_sound(&before, &rig.published());
    eprintln!("largest length rounding: {worst:e} beats");
    let clip = rig.clip(printed);
    assert_eq!(clip.name, "Riff printed");
    assert!(clip.performance.is_neutral() && !clip.performance.enabled);
    assert_eq!(
        clip.performance,
        Performance {
            seed: source.seed,
            ..Performance::new(printed)
        }
    );
    assert_eq!(clip.midi_effects, MidiEffects::Bypass);
    assert_eq!(clip.notes.len(), before.len());
    // The editor moved to it, on the same placement.
    let track_id = rig.app.tracks[rig.track].id;
    assert!(clip.show_piano_roll);
    assert_eq!(clip.editor_instance, Some((track_id, rig.instance)));
    assert!(!rig.clip(CLIP).show_piano_roll);
}

#[test]
fn print_of_a_looped_cropped_placement_writes_every_pass_without_loop_markers_at_trim_0() {
    let mut rig = rig(song_notes(), (0.0, 8.0), 3.0, Some(29.0));
    let before = rig.published();
    let start = rig.placement().start_beat;

    rig.app.print_midi_clip(CLIP, PrintKind::Flat);

    assert_same_sound(&before, &rig.published());
    let printed = rig.clip(rig.printed_id());
    assert_eq!(printed.loop_region(), None);
    assert_eq!(printed.loop_markers(), (0.0, 0.0));
    let last = printed
        .notes
        .iter()
        .map(|n| n.start_beat)
        .fold(0.0, f32::max);
    assert!(last > 24.0, "the fourth pass is written ({last})");
    let library = &rig.app.midi_library;
    let placement = rig.placement();
    assert_eq!(placement.trim_start, 0.0);
    assert_eq!(placement.start_beat, start);
    assert_eq!(placement.effective_length(library, 4.0), 29.0);
}

#[test]
fn only_the_editors_placement_switches_and_the_original_stays_in_the_library() {
    let mut rig = rig(song_notes(), (0.0, 0.0), 0.0, None);
    let other = rig.app.add_empty_instrument_track();
    rig.app.create_midi_instance(other, CLIP, 0.0);
    // A second placement on the editor's own track too.
    rig.app.create_midi_instance(rig.track, CLIP, 40.0);
    let other_before = published(&rig.app, other);

    rig.app.print_midi_clip(CLIP, PrintKind::Flat);

    let printed = rig.printed_id();
    assert_ne!(printed, CLIP);
    assert!(rig.app.midi_library.iter().any(|c| c.id == CLIP));
    assert!(rig.app.tracks[other]
        .midi_instances
        .iter()
        .all(|i| i.midi_id == CLIP));
    let own: Vec<u64> = rig.app.tracks[rig.track]
        .midi_instances
        .iter()
        .map(|i| i.midi_id)
        .collect();
    assert_eq!(own.iter().filter(|&&id| id == CLIP).count(), 1, "{own:?}");
    assert_eq!(published(&rig.app, other), other_before);
}

#[test]
fn print_is_one_undo_step_that_undo_and_redo_take_back_and_bring_back() {
    let mut rig = rig(song_notes(), (0.0, 0.0), 0.0, None);
    let clips = rig.app.midi_library.len();
    let depth = rig.app.undo.undo_stack.len();

    rig.app.print_midi_clip(CLIP, PrintKind::Flat);
    let printed = rig.printed_id();
    assert_eq!(rig.app.undo.undo_stack.len(), depth + 1, "one step");
    assert_eq!(rig.app.midi_library.len(), clips + 1);

    rig.app.undo();
    assert_eq!(rig.printed_id(), CLIP);
    assert!(!rig.app.midi_library.iter().any(|c| c.id == printed));
    assert_eq!(rig.app.midi_library.len(), clips);

    rig.app.redo();
    assert_eq!(rig.printed_id(), printed);
    assert!(rig.app.midi_library.iter().any(|c| c.id == printed));
}

/// `count` notes in a loop of 48 beats placed for 64 passes, Velocity moving every one (so
/// the panel is not neutral) and adding or dropping none.
fn passes_rig(count: usize) -> Rig {
    let step = 48.0 / count as f32;
    let notes = (0..count)
        .map(|i| note(i as u64 + 1, 60, i as f32 * step, step / 2.0, 100))
        .collect();
    let mut rig = rig(notes, (0.0, 48.0), 0.0, Some(48.0 * 64.0));
    let clip = rig
        .app
        .midi_library
        .iter_mut()
        .find(|c| c.id == CLIP)
        .unwrap();
    clip.performance = Performance::new(CLIP);
    clip.performance.enabled = true;
    clip.performance.velocity.enabled = true;
    clip.performance.velocity.offset = 1;
    rig
}

#[test]
fn three_thousand_notes_over_64_passes_print_and_five_thousand_refuse_with_the_count() {
    let mut rig = passes_rig(3000);
    rig.app.print_midi_clip(CLIP, PrintKind::Flat);
    let printed = rig.clip(rig.printed_id());
    assert_eq!(printed.notes.len(), 192_000);
    assert!(printed.notes.len() <= PRINT_NOTE_LIMIT);

    let mut rig = passes_rig(5000);
    let clips = rig.app.midi_library.len();
    let depth = rig.app.undo.undo_stack.len();
    rig.app.print_midi_clip(CLIP, PrintKind::Flat);
    assert_eq!(
        rig.app.status.text(),
        Some("Print would write 320,000 notes; the limit is 200,000")
    );
    assert_eq!(rig.printed_id(), CLIP);
    assert_eq!(rig.app.midi_library.len(), clips);
    assert_eq!(rig.app.undo.undo_stack.len(), depth);
    assert!(rig.clip(CLIP).show_piano_roll, "the editor stays open");
}

/// Velocities 70, 71 and 71 by turns, a mean of a fraction (70.65 over the 20 notes), so
/// a centre stored rounded would sound different at Range 55 %.
fn without_arp_rig() -> Rig {
    let mut notes = song_notes();
    for (i, n) in notes.iter_mut().enumerate() {
        n.velocity = if i % 3 == 0 { 70 } else { 71 };
    }
    let mut rig = rig(notes, (0.0, 8.0), 2.0, Some(30.0));
    let clip = rig
        .app
        .midi_library
        .iter_mut()
        .find(|c| c.id == CLIP)
        .unwrap();
    let mean = clip
        .notes
        .iter()
        .map(|n| f32::from(n.velocity))
        .sum::<f32>()
        / 20.0;
    assert_ne!(mean, mean.round(), "a mean between two velocities");
    clip.performance.chance.chance = 55;
    rig
}

#[test]
fn print_without_arp_keeps_loop_and_trim_drops_what_chance_skips_stores_the_centre_and_sounds_the_same(
) {
    let mut rig = without_arp_rig();
    let before = rig.published();
    let source = rig.clip(CLIP).snapshot_clone();
    let skips = midi_performance::chance_skips(
        &source.notes,
        source.loop_region(),
        &source.performance,
        None,
    );
    let kept: Vec<MidiNote> = source
        .notes
        .iter()
        .zip(&skips)
        .filter(|(_, s)| !**s)
        .map(|(n, _)| n.clone())
        .collect();
    assert!(
        !kept.is_empty() && kept.len() < source.notes.len(),
        "Chance skips some notes"
    );

    rig.app.print_midi_clip(CLIP, PrintKind::WithoutArp);

    let printed = rig.clip(rig.printed_id());
    assert_eq!(*printed.notes, kept);
    assert_eq!(printed.loop_markers(), (0.0, 8.0));
    assert_eq!(rig.placement().trim_start, 2.0);
    let p = &printed.performance;
    assert!(p.arp.enabled && !p.chance.enabled);
    assert_eq!(p.seed, source.performance.seed);
    let centre = p.velocity.centre.expect("a stored centre");
    assert_eq!(centre, source.performance.velocity.centre(&source.notes));
    assert_ne!(centre, centre.round(), "the exact mean, {centre}");
    assert_eq!(p.velocity.range, 0.55);
    assert_eq!(p.strum, source.performance.strum);
    assert_same_sound(&before, &rig.published());
}

#[test]
fn print_without_arp_is_not_offered_with_vary_per_pass_on_or_the_arp_off() {
    for change in [
        (|p: &mut Performance| p.vary_per_pass = true) as fn(&mut Performance),
        |p| p.arp.enabled = false,
    ] {
        let mut rig = without_arp_rig();
        let clip = rig
            .app
            .midi_library
            .iter_mut()
            .find(|c| c.id == CLIP)
            .unwrap();
        change(&mut clip.performance);
        assert!(!clip.performance.offers_print_without_arp());
        let (clips, depth) = (rig.app.midi_library.len(), rig.app.undo.undo_stack.len());
        rig.app.print_midi_clip(CLIP, PrintKind::WithoutArp);
        assert_eq!(rig.printed_id(), CLIP);
        assert_eq!(rig.app.midi_library.len(), clips);
        assert_eq!(rig.app.undo.undo_stack.len(), depth);
    }
}

#[test]
fn an_unplaced_clip_prints_to_a_new_unplaced_clip_and_the_editor_moves_to_it() {
    let mut app = app();
    let mut clip = midi_clip::MidiClip::new(CLIP, "Riff".to_string());
    *clip.notes_mut() = song_notes();
    every_section(&mut clip.performance);
    app.midi_library.push(clip);
    app.open_midi_clip_piano_roll(CLIP, None);

    app.print_midi_clip(CLIP, PrintKind::Flat);

    let printed = app.midi_library.last().unwrap();
    assert_ne!(printed.id, CLIP);
    assert!(!printed.notes.is_empty());
    assert!(printed.show_piano_roll && printed.editor_instance.is_none());
    assert!(app.tracks.iter().all(|t| t.midi_instances.is_empty()));
    assert!(!app.midi_library[0].show_piano_roll);
}

/// A folder for one save, removed when the test ends however it ends.
struct TempProject(std::path::PathBuf);

impl TempProject {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_print_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempProject {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_clip_printed_without_arp_saved_and_reopened_plays_the_same_with_its_exact_centre() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = without_arp_rig();
        rig.app.print_midi_clip(CLIP, PrintKind::WithoutArp);
        let centre = rig.clip(rig.printed_id()).performance.velocity.centre;
        assert!(centre.is_some_and(|c| c != c.round()), "{centre:?}");
        let before = rig.published();
        let dir = TempProject::new("reopen");
        rig.app.save_project_as(dir.0.clone()).expect("save as");

        let mut reopened = app();
        reopened.open_project(dir.0.clone()).expect("open");
        let after = published(&reopened, rig.track);
        assert_eq!(after, before);
        let printed = reopened
            .midi_library
            .iter()
            .find(|c| c.name == "Riff printed")
            .unwrap();
        assert_eq!(printed.performance.velocity.centre, centre);
    });
}
