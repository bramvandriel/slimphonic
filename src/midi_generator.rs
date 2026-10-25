//! MIDI generators: a clip's content when it is computed from a small
//! parameter set instead of drawn. A generator is a pure function of its
//! parameters and the bar length; the clip keeps the rendered notes as a cache.
#![allow(dead_code)]

pub(crate) mod groovebox;
pub(crate) mod schrittmacher;
pub(crate) mod steps;

use crate::midi_clip::MidiNote;
use crate::time_signature::TimeSignature;

/// Time inside `render` is integer ticks at this resolution, so every `Rate`
/// (1/32 up to a bar) is exact and a cycle is an integer lcm.
pub(crate) const TICKS_PER_BEAT: u32 = 24;

/// Longest cycle `render` produces. Every frame the app rebuilds and compares
/// each track's note vector, so a polymeter's lcm must not grow unbounded.
pub(crate) const CYCLE_CAP_BARS: u32 = 16;

/// See [`GeneratorKind::preset_id`].
pub(crate) const SCHRITTMACHER_PRESET_ID: &str = "com.slimphonic.generator.schrittmacher";

/// Whether `plugin_id` names a generator rather than a plugin.
pub(crate) fn is_generator_preset_id(plugin_id: &str) -> bool {
    GeneratorKind::ALL
        .iter()
        .any(|k| k.preset_id() == plugin_id)
}

/// A MIDI clip's content when it is computed rather than drawn. One variant per
/// generator kind; `render` is the whole contract.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Generator {
    Schrittmacher(schrittmacher::Schrittmacher),
}

/// The Browser's templates: one per kind of generator.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GeneratorKind {
    Schrittmacher,
}

impl GeneratorKind {
    /// Every kind, in the order the Browser lists its templates.
    pub(crate) const ALL: [GeneratorKind; 1] = [GeneratorKind::Schrittmacher];

    pub(crate) fn label(self) -> &'static str {
        match self {
            GeneratorKind::Schrittmacher => "Schrittmacher",
        }
    }

    /// The stem of a new clip's name ("Schrittmacher 1", "Schrittmacher 2", ...).
    pub(crate) fn default_name(self) -> &'static str {
        match self {
            GeneratorKind::Schrittmacher => "Schrittmacher",
        }
    }

    /// The pseudo plugin id the generator's presets are filed under
    /// (`presets.rs` keys everything on an id string): its factory folder is
    /// `assets/presets/schrittmacher/`.
    pub(crate) fn preset_id(self) -> &'static str {
        match self {
            GeneratorKind::Schrittmacher => SCHRITTMACHER_PRESET_ID,
        }
    }

    /// The kind's Init with no DAW context (the factory Init preset, tests, the smoke run).
    pub(crate) fn init(self) -> Generator {
        match self {
            GeneratorKind::Schrittmacher => {
                Generator::Schrittmacher(schrittmacher::Schrittmacher::init())
            }
        }
    }

    /// The kind's Init for a drop: tuned to the DAW's root and scale.
    pub(crate) fn init_for(self, init: GeneratorInit) -> Generator {
        match self {
            GeneratorKind::Schrittmacher => Generator::Schrittmacher(
                schrittmacher::Schrittmacher::init_for(init.root, init.scale),
            ),
        }
    }
}

/// Which kind of clip a Browser template makes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GeneratorTarget {
    /// A MIDI clip on an Instrument lane.
    Midi,
    /// An automation clip on an Automation lane.
    Automation,
}

/// A row of the Browser's Generators group: a Schrittmacher kind, or the
/// LFO-macher. Kept apart from [`GeneratorKind`], which only ever names MIDI
/// generators, so no MIDI path can be handed the LFO.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GeneratorTemplate {
    Midi(GeneratorKind),
    Lfo,
}

impl GeneratorTemplate {
    /// Every template, in the order the Browser lists them.
    pub(crate) const ALL: [GeneratorTemplate; 2] = [
        GeneratorTemplate::Midi(GeneratorKind::Schrittmacher),
        GeneratorTemplate::Lfo,
    ];

    /// The row's text: the generator and what it makes.
    pub(crate) fn label(self) -> &'static str {
        match self {
            GeneratorTemplate::Midi(GeneratorKind::Schrittmacher) => "Schrittmacher (for MIDI)",
            GeneratorTemplate::Lfo => "LFO-macher (for automation)",
        }
    }

    /// The generator's own name, for hover texts and new clips' names.
    pub(crate) fn name(self) -> &'static str {
        match self {
            GeneratorTemplate::Midi(kind) => kind.default_name(),
            GeneratorTemplate::Lfo => "LFO-macher",
        }
    }

    pub(crate) fn target(self) -> GeneratorTarget {
        match self {
            GeneratorTemplate::Midi(_) => GeneratorTarget::Midi,
            GeneratorTemplate::Lfo => GeneratorTarget::Automation,
        }
    }
}

/// What a new generator clip is tuned to: the root note (a MIDI note) and scale of the
/// DAW's computer-keyboard selector, so a drop lands in the key the user is playing in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct GeneratorInit {
    pub root: u8,
    pub scale: crate::computer_keyboard::KeyboardScale,
}

impl GeneratorInit {
    /// From the selector's values: its root is a pitch class, and the note the `Z` key
    /// plays (the scale's root) is the MIDI root.
    pub(crate) fn from_keyboard(layout: crate::computer_keyboard::KeyboardLayout) -> Self {
        // The generator's root is a pitch class: it stays in octave 4 whatever
        // octave the keyboard's Z row starts in.
        let octave_4 = crate::computer_keyboard::KeyboardLayout {
            low_octave: 4,
            ..layout
        };
        let root = crate::computer_keyboard::note_for_physical_key(eframe::egui::Key::Z, octave_4)
            .unwrap_or(60);
        Self {
            root,
            scale: layout.scale,
        }
    }
}

/// Where a generator's step 1 sits: at the clip's start, or on the song's bars so
/// a placement anywhere picks the running pattern up mid-way, like Bitwig.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Phase {
    ClipStart,
    SongBars,
}

/// One edit from a generator editor, applied after the viewport loop.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct GeneratorEdit {
    pub clip_id: u64,
    pub generator: Generator,
    pub gesture: GestureEdge,
    /// The preset bar's state a preset load or Init replaced, if this edit is one:
    /// the history entry keeps it so undo brings the shown name back too.
    pub bar_before: Option<crate::ui::preset_ui::BarSnapshot>,
    /// "Bake MIDI": keep the rendered notes, drop the generator
    /// (`SlimphonicApp::bake_generator`); `generator` is then unused.
    pub bake: bool,
}

/// One entry of a generator editor's own undo: the generator before an edit and, for a
/// preset load, the preset bar's state before it.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct GeneratorEntry {
    pub generator: Generator,
    pub bar: Option<crate::ui::preset_ui::BarSnapshot>,
}

impl GeneratorEntry {
    /// An entry that leaves the preset bar alone.
    pub(crate) fn plain(generator: Generator) -> Self {
        Self {
            generator,
            bar: None,
        }
    }
}

/// `Instant`: a click, a menu action, a preset load: one undo entry. `Begin`: the
/// press edge of a drag (knob, drag-paint): one undo entry opens. `Continue`: a
/// later frame of that drag: folds into the open entry, pushes nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GestureEdge {
    Instant,
    Begin,
    Continue,
}

pub(crate) struct Rendered {
    pub notes: Vec<MidiNote>,
    /// Length of one loop of `notes`, in beats.
    pub cycle_beats: f32,
}

impl Generator {
    pub(crate) fn kind(&self) -> GeneratorKind {
        match self {
            Generator::Schrittmacher(_) => GeneratorKind::Schrittmacher,
        }
    }

    pub(crate) fn phase(&self) -> Phase {
        match self {
            Generator::Schrittmacher(s) => s.phase,
        }
    }

    /// Same parameters, same (note, start, length, velocity) sequence; only the
    /// ids come from the caller's counter.
    pub(crate) fn render(&self, ts: TimeSignature, next_note_id: &mut u64) -> Rendered {
        match self {
            Generator::Schrittmacher(s) => s.render(ts, next_note_id),
        }
    }
}

/// A note in ticks, before it becomes a `MidiNote`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct TickNote {
    pub note: u8,
    pub start: u32,
    pub length: u32,
    pub velocity: u8,
    /// 5 % steps, ±`steps::PAN_STEPS`; 0 writes no Pan expression.
    pub pan: i8,
}

/// Ticks to beats, the one place `render` leaves integer time.
pub(crate) fn ticks_to_beats(ticks: u32) -> f32 {
    ticks as f32 / TICKS_PER_BEAT as f32
}

/// The notes in time order (note number breaks ties) as `MidiNote`s with fresh
/// ids, so the same parameters always give the same sequence.
pub(crate) fn into_midi_notes(
    mut tick_notes: Vec<TickNote>,
    next_note_id: &mut u64,
) -> Vec<MidiNote> {
    tick_notes.sort_by_key(|n| (n.start, n.note, n.length, n.velocity));
    tick_notes
        .into_iter()
        .map(|n| {
            let id = *next_note_id;
            *next_note_id += 1;
            let mut note = MidiNote {
                id,
                note: n.note,
                start_beat: ticks_to_beats(n.start),
                length_beats: ticks_to_beats(n.length),
                velocity: n.velocity,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            };
            note.set_expression(
                crate::midi_clip::NoteExpressionKind::Pan,
                f32::from(n.pan) / f32::from(steps::PAN_STEPS),
            );
            note
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_labels_and_init_agree() {
        let k = GeneratorKind::Schrittmacher;
        assert_eq!(k.label(), "Schrittmacher");
        assert_eq!(k.default_name(), "Schrittmacher");
        assert_eq!(k.init().kind(), k);
    }

    #[test]
    fn the_keyboard_selector_gives_the_note_the_z_key_plays() {
        use crate::computer_keyboard::KeyboardScale;
        let init = GeneratorInit::from_keyboard(crate::computer_keyboard::KeyboardLayout {
            root: 2,
            scale: KeyboardScale::NaturalMinor,
            low_octave: 2,
            ..Default::default()
        });
        assert_eq!(init.root, 62);
        assert_eq!(init.scale, KeyboardScale::NaturalMinor);
        let g = GeneratorKind::Schrittmacher.init_for(init);
        let Generator::Schrittmacher(s) = g;
        assert_eq!(s.rows.last().unwrap().note, 62);
    }

    #[test]
    fn the_phase_is_reachable_through_the_enum() {
        let mut s = schrittmacher::Schrittmacher::init();
        assert_eq!(
            Generator::Schrittmacher(s.clone()).phase(),
            Phase::ClipStart
        );
        s.phase = Phase::SongBars;
        assert_eq!(Generator::Schrittmacher(s).phase(), Phase::SongBars);
    }

    #[test]
    fn a_gesture_edit_carries_its_edge() {
        let e = GeneratorEdit {
            clip_id: 3,
            generator: GeneratorKind::Schrittmacher.init(),
            gesture: GestureEdge::Begin,
            bar_before: None,
            bake: false,
        };
        assert_eq!(e.clone().gesture, GestureEdge::Begin);
    }

    #[test]
    fn ids_come_from_the_callers_counter() {
        let g = GeneratorKind::Schrittmacher.init();
        let mut id = 100;
        let r = g.render(TimeSignature::COMMON, &mut id);
        assert_eq!(r.notes.first().map(|n| n.id), Some(100));
        assert_eq!(id, 100 + r.notes.len() as u64);
    }

    #[test]
    fn each_template_names_what_it_makes() {
        let targets: Vec<_> = GeneratorTemplate::ALL.iter().map(|t| t.target()).collect();
        assert_eq!(
            targets,
            [GeneratorTarget::Midi, GeneratorTarget::Automation]
        );
        assert_eq!(
            GeneratorTemplate::ALL[0].label(),
            "Schrittmacher (for MIDI)"
        );
        assert_eq!(
            GeneratorTemplate::Lfo.label(),
            "LFO-macher (for automation)"
        );
    }
}
