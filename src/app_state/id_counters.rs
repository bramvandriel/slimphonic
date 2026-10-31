//! The id allocators: the next free track id and the next free id of each
//! clip library and clip instance kind. Track ids and library clip ids are
//! saved with the project and kept; instance ids are reassigned at load.

pub(crate) struct IdCounters {
    pub(crate) next_track_id: u64,
    pub(crate) next_automation_instance_id: u64,
    /// The shared automation-clip library.
    pub(crate) next_automation_clip_id: u64,
    /// The shared MIDI clip library.
    pub(crate) next_midi_clip_id: u64,
    pub(crate) next_midi_instance_id: u64,
    /// The shared sample library.
    pub(crate) next_sample_clip_id: u64,
    pub(crate) next_sample_instance_id: u64,
}

impl IdCounters {
    pub(crate) fn new() -> Self {
        Self {
            next_track_id: 0,
            next_automation_instance_id: 0,
            next_automation_clip_id: 0,
            next_midi_clip_id: 0,
            next_midi_instance_id: 0,
            next_sample_clip_id: 0,
            next_sample_instance_id: 0,
        }
    }

    /// Every counter back to zero: a project load starts from nothing.
    pub(crate) fn reset(&mut self) {
        *self = Self::new();
    }

    pub(crate) fn fresh_automation_instance(&mut self) -> u64 {
        let id = self.next_automation_instance_id;
        self.next_automation_instance_id += 1;
        id
    }

    pub(crate) fn fresh_automation_clip(&mut self) -> u64 {
        let id = self.next_automation_clip_id;
        self.next_automation_clip_id += 1;
        id
    }

    pub(crate) fn fresh_midi_clip(&mut self) -> u64 {
        let id = self.next_midi_clip_id;
        self.next_midi_clip_id += 1;
        id
    }

    pub(crate) fn fresh_midi_instance(&mut self) -> u64 {
        let id = self.next_midi_instance_id;
        self.next_midi_instance_id += 1;
        id
    }

    pub(crate) fn fresh_sample_clip(&mut self) -> u64 {
        let id = self.next_sample_clip_id;
        self.next_sample_clip_id += 1;
        id
    }

    pub(crate) fn fresh_sample_instance(&mut self) -> u64 {
        let id = self.next_sample_instance_id;
        self.next_sample_instance_id += 1;
        id
    }

    /// The counter moves above `id`, never down: a restored or loaded id
    /// must not be handed out again.
    pub(crate) fn raise_track_past(&mut self, id: u64) {
        self.next_track_id = self.next_track_id.max(id.saturating_add(1));
    }

    pub(crate) fn raise_automation_instance_past(&mut self, id: u64) {
        self.next_automation_instance_id = self.next_automation_instance_id.max(id + 1);
    }

    pub(crate) fn raise_automation_clip_past(&mut self, id: u64) {
        self.next_automation_clip_id = self.next_automation_clip_id.max(id + 1);
    }

    pub(crate) fn raise_midi_clip_past(&mut self, id: u64) {
        self.next_midi_clip_id = self.next_midi_clip_id.max(id + 1);
    }

    pub(crate) fn raise_midi_instance_past(&mut self, id: u64) {
        self.next_midi_instance_id = self.next_midi_instance_id.max(id + 1);
    }

    pub(crate) fn raise_sample_clip_past(&mut self, id: u64) {
        self.next_sample_clip_id = self.next_sample_clip_id.max(id + 1);
    }

    pub(crate) fn raise_sample_instance_past(&mut self, id: u64) {
        self.next_sample_instance_id = self.next_sample_instance_id.max(id + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_counters_hand_out_increasing_ids_and_raise_past_restored_ones() {
        let mut ids = IdCounters::new();
        assert_eq!(ids.fresh_midi_clip(), 0);
        assert_eq!(ids.fresh_midi_clip(), 1);
        assert_eq!(ids.fresh_sample_instance(), 0, "each kind counts alone");
        ids.raise_midi_clip_past(9);
        assert_eq!(ids.fresh_midi_clip(), 10);
        ids.raise_midi_clip_past(3);
        assert_eq!(
            ids.fresh_midi_clip(),
            11,
            "raising never lowers the counter"
        );
        ids.raise_track_past(u64::MAX);
        assert_eq!(
            ids.next_track_id,
            u64::MAX,
            "a track id saturates, never wraps"
        );
        ids.reset();
        assert_eq!(ids.fresh_automation_clip(), 0);
        assert_eq!(ids.next_midi_clip_id, 0);
    }
}
