//! One walk of a block's parameter and note events for an instrument: the two streams
//! merged as they are read, so nothing is collected, sorted or capped. An effect cuts its
//! block with [`SegmentWalker`](crate::SegmentWalker) instead.

use crate::{note_events, param_values, NoteEvent, ParamEvent, TimedNoteEvent};
use clap_abi::ClapInputEvents;
use std::iter::Peekable;
use std::ops::Range;

/// One thing an instrument does next in a block.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Render these frames (never empty) before the next step.
    Render(Range<usize>),
    /// Parameter `id` takes this raw value (store it through `PluginParams::apply_value`).
    Param(u32, f64),
    Note(NoteEvent),
}

/// A block as [`Step`]s: events in time order, a parameter before a note at one frame, the
/// host's order within a kind; a `Render` between frames and once for the block's rest, so
/// the renders cover `0..frame_count` exactly once. An event stamped past the block's end,
/// or before what is already rendered (a host that breaks CLAP's order), is applied at
/// `rendered..=frame_count`: late, never dropped. Only the two readers' next items are held.
///
/// Built by [`event_walk`], which hides the readers' types.
pub struct EventWalk<P: Iterator<Item = ParamEvent>, N: Iterator<Item = TimedNoteEvent>> {
    params: Peekable<P>,
    notes: Peekable<N>,
    rendered: usize,
    frame_count: usize,
}

/// The walk of `in_events` over a block of `frame_count` frames. A null list has no events.
///
/// # Safety
/// `in_events` is null or the host's list for this call, and outlives the walk.
pub unsafe fn event_walk(
    in_events: *const ClapInputEvents,
    frame_count: usize,
) -> EventWalk<impl Iterator<Item = ParamEvent>, impl Iterator<Item = TimedNoteEvent>> {
    EventWalk {
        // SAFETY: the caller's contract.
        params: unsafe { param_values(in_events) }.peekable(),
        notes: unsafe { note_events(in_events) }.peekable(),
        rendered: 0,
        frame_count,
    }
}

impl<P: Iterator<Item = ParamEvent>, N: Iterator<Item = TimedNoteEvent>> Iterator
    for EventWalk<P, N>
{
    type Item = Step;

    fn next(&mut self) -> Option<Step> {
        // Late and early events are clamped before they are compared, so a parameter and a note
        // that both land on one frame keep the parameter-first rule whatever their raw times.
        let (rendered, end) = (self.rendered, self.frame_count);
        let clamp = |time: u32| (time as usize).clamp(rendered, end);
        let param_at = self.params.peek().map(|p| clamp(p.0));
        let note_at = self.notes.peek().map(|n| clamp(n.0));
        let at = match (param_at, note_at) {
            (None, None) => {
                // The rest of the block.
                let from = std::mem::replace(&mut self.rendered, self.frame_count);
                return (self.frame_count > from).then_some(Step::Render(from..self.frame_count));
            }
            (Some(p), Some(n)) => p.min(n),
            (Some(t), None) | (None, Some(t)) => t,
        };
        if at > self.rendered {
            let from = std::mem::replace(&mut self.rendered, at);
            return Some(Step::Render(from..at));
        }
        // Everything up to this event is rendered: the event is next.
        if param_at == Some(at) {
            let (_, id, value) = self.params.next()?;
            Some(Step::Param(id, value))
        } else {
            let (_, event) = self.notes.next()?;
            Some(Step::Note(event))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap_abi::{
        ClapEventHeader, ClapEventNote, ClapEventParamValue, CLAP_CORE_EVENT_SPACE_ID,
        CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON, CLAP_EVENT_PARAM_VALUE,
    };
    use std::ffi::c_void;

    /// A raw event the list hands out by pointer.
    enum Raw {
        Param(ClapEventParamValue),
        Note(ClapEventNote),
    }

    fn header<T>(event_type: u16, time: u32) -> ClapEventHeader {
        ClapEventHeader {
            size: std::mem::size_of::<T>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type,
            flags: 0,
        }
    }

    fn param(time: u32, id: u32) -> Raw {
        Raw::Param(ClapEventParamValue {
            header: header::<ClapEventParamValue>(CLAP_EVENT_PARAM_VALUE, time),
            param_id: id,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: id as f64,
        })
    }

    fn note(event_type: u16, time: u32, key: i16) -> Raw {
        Raw::Note(ClapEventNote {
            header: header::<ClapEventNote>(event_type, time),
            note_id: -1,
            port_index: 0,
            channel: 0,
            key,
            velocity: 0.5,
        })
    }

    unsafe extern "C" fn size(list: *const ClapInputEvents) -> u32 {
        (*((*list).ctx as *const Vec<Raw>)).len() as u32
    }
    unsafe extern "C" fn get(list: *const ClapInputEvents, i: u32) -> *const ClapEventHeader {
        match &(&*((*list).ctx as *const Vec<Raw>))[i as usize] {
            Raw::Param(e) => &e.header,
            Raw::Note(e) => &e.header,
        }
    }

    fn list(events: &Vec<Raw>) -> ClapInputEvents {
        ClapInputEvents {
            ctx: events as *const _ as *mut c_void,
            size,
            get,
        }
    }

    fn walk(events: &Vec<Raw>, frames: usize) -> Vec<Step> {
        let list = list(events);
        unsafe { event_walk(&list, frames) }.collect()
    }

    /// A parameter step's id, a note step's key + 1000, a render as `None`.
    fn tags(steps: &[Step]) -> Vec<Option<u32>> {
        steps
            .iter()
            .map(|s| match s {
                Step::Render(_) => None,
                Step::Param(id, _) => Some(*id),
                Step::Note(NoteEvent::On { key, .. }) => Some(1000 + *key as u32),
                Step::Note(NoteEvent::Off { note, .. }) => Some(1000 + note.key.unwrap() as u32),
                Step::Note(_) => unreachable!(),
            })
            .collect()
    }

    #[test]
    fn a_parameter_comes_before_a_note_at_the_same_frame() {
        // The note is listed first and only the kind decides.
        let events = vec![note(CLAP_EVENT_NOTE_ON, 10, 60), param(10, 7)];
        let steps = walk(&events, 32);
        assert_eq!(tags(&steps), [None, Some(7), Some(1060), None]);
        assert_eq!(steps[0], Step::Render(0..10));
        assert_eq!(steps[3], Step::Render(10..32));
    }

    #[test]
    fn of_two_events_clamped_to_the_block_end_the_parameter_comes_first() {
        // Both are stamped past the end and land on frame 20; the note's raw time is earlier.
        let events = vec![param(99, 1), note(CLAP_EVENT_NOTE_ON, 30, 60)];
        let steps = walk(&events, 20);
        assert_eq!(tags(&steps), [None, Some(1), Some(1060)]);
    }

    #[test]
    fn the_hosts_order_is_kept_within_a_kind() {
        let events = vec![
            param(5, 3),
            note(CLAP_EVENT_NOTE_ON, 5, 64),
            param(5, 1),
            note(CLAP_EVENT_NOTE_OFF, 5, 60),
            param(5, 2),
        ];
        let steps = walk(&events, 16);
        assert_eq!(
            tags(&steps),
            [
                None,
                Some(3),
                Some(1),
                Some(2),
                Some(1064),
                Some(1060),
                None
            ]
        );
    }

    #[test]
    fn the_render_steps_cover_the_block_exactly_once() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut rand = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..500 {
            let frames = rand(300) as usize;
            let count = rand(40);
            // Time-sorted, as CLAP requires, and the times may pass the block's end.
            let mut times: Vec<u32> = (0..count)
                .map(|_| rand(frames as u64 + 20) as u32)
                .collect();
            times.sort_unstable();
            let events: Vec<Raw> = times
                .iter()
                .enumerate()
                .map(|(i, &t)| match rand(2) {
                    0 => param(t, i as u32),
                    _ => note(CLAP_EVENT_NOTE_ON, t, 60),
                })
                .collect();
            let steps = walk(&events, frames);
            let mut next = 0;
            let mut applied = 0;
            for step in &steps {
                match step {
                    Step::Render(range) => {
                        assert_eq!(range.start, next);
                        assert!(range.end > range.start, "never empty");
                        next = range.end;
                    }
                    _ => applied += 1,
                }
            }
            assert_eq!(next, frames, "{frames} frames covered");
            assert_eq!(applied, events.len());
        }
    }

    #[test]
    fn an_event_at_or_past_the_block_end_is_applied_after_the_last_render() {
        let events = vec![param(20, 1), note(CLAP_EVENT_NOTE_ON, 99, 60)];
        let steps = walk(&events, 20);
        assert_eq!(
            steps
                .iter()
                .map(|s| matches!(s, Step::Render(_)))
                .collect::<Vec<_>>(),
            [true, false, false]
        );
        assert_eq!(steps[0], Step::Render(0..20));
        assert_eq!(tags(&steps), [None, Some(1), Some(1060)]);
    }

    #[test]
    fn an_out_of_order_event_is_applied_late_not_dropped() {
        let events = vec![param(10, 1), param(4, 2), note(CLAP_EVENT_NOTE_ON, 2, 60)];
        let steps = walk(&events, 16);
        // The note's frame 2 comes first; then the parameter at 10; frame 4 is late: applied
        // right after, at 10, with no render going back.
        assert_eq!(
            tags(&steps),
            [None, Some(1060), None, Some(1), Some(2), None]
        );
        assert_eq!(steps[0], Step::Render(0..2));
        assert_eq!(steps[2], Step::Render(2..10));
        assert_eq!(steps[5], Step::Render(10..16));
    }

    #[test]
    fn an_empty_block_yields_its_events_and_no_render() {
        let events = vec![param(0, 1), note(CLAP_EVENT_NOTE_ON, 3, 60)];
        let steps = walk(&events, 0);
        assert_eq!(tags(&steps), [Some(1), Some(1060)]);
        assert!(walk(&Vec::new(), 0).is_empty());
    }

    #[test]
    fn no_events_gives_one_render_of_the_whole_block() {
        assert_eq!(walk(&Vec::new(), 64), [Step::Render(0..64)]);
        let steps = unsafe { event_walk(std::ptr::null(), 64) }.collect::<Vec<_>>();
        assert_eq!(steps, [Step::Render(0..64)]);
    }

    #[test]
    fn ten_thousand_events_in_one_block_lose_none() {
        let mut events = Vec::with_capacity(20_000);
        for i in 0..10_000u32 {
            let t = i / 40;
            events.push(param(t, i % 8));
            events.push(note(CLAP_EVENT_NOTE_ON, t, (i % 100) as i16));
        }
        let (mut params, mut notes, mut covered) = (0, 0, 0);
        let before = alloc_counter::thread_alloc_count();
        let list = list(&events);
        for step in unsafe { event_walk(&list, 256) } {
            match step {
                Step::Render(r) => covered += r.len(),
                Step::Param(..) => params += 1,
                Step::Note(_) => notes += 1,
            }
        }
        assert_eq!(alloc_counter::thread_alloc_count(), before, "no allocation");
        assert_eq!((params, notes, covered), (10_000, 10_000, 256));
    }
}
