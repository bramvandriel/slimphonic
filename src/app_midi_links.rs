//! Controller links on the session: a hardware CC bound to a parameter.
//! The MIDI thread diverts a linked CC (`midi.rs`) into a mailbox; once a
//! frame this drains it and moves the knobs, in taper percent like an
//! automation curve, so a frequency knob sweeps equal octaves per step.
//! The pure parts are `midi_links.rs`.

use crate::midi_links::{
    clamp_delta, percent_for_absolute, step_percent, ControllerLink, LastMovedCc, LinkMode,
};
use crate::parameters::{self, LastTouchedParameter, ParameterId, ParameterOwner};
use crate::SlimphonicApp;

/// The last-touched parameter and the last-moved CC stay pending this long.
#[allow(dead_code)] // the Link button reads it (M1b)
const PENDING_SECS: f64 = 30.0;

impl SlimphonicApp {
    #[allow(dead_code)] // M1b's entry point
    /// The two halves of the Link button: the parameter the user touched
    /// last and the CC that moved last, both still fresh.
    pub(crate) fn pending_link_pair(&self) -> Option<(LastTouchedParameter, LastMovedCc)> {
        let touched = self.last_touched_parameter.as_ref()?;
        touched.id?;
        if self.ui_time - touched.at > PENDING_SECS {
            return None;
        }
        let moved = self.midi.last_moved_cc()?;
        Some((touched.clone(), moved))
    }

    #[allow(dead_code)] // M1b's entry point
    /// Adds `link` as one undo step.
    pub(crate) fn add_link(&mut self, link: ControllerLink) {
        self.as_one_undo_step(|app| app.links.push(link));
        self.links_dirty = true;
    }

    #[allow(dead_code)] // M1b's entry point
    pub(crate) fn remove_link(&mut self, index: usize) {
        if index >= self.links.len() {
            return;
        }
        self.as_one_undo_step(|app| {
            app.links.remove(index);
        });
        self.links_dirty = true;
    }

    #[allow(dead_code)] // M1b's entry point
    pub(crate) fn set_link_mode(&mut self, index: usize, mode: LinkMode) {
        if self.links.get(index).is_none_or(|l| l.mode == mode) {
            return;
        }
        self.as_one_undo_step(|app| app.links[index].mode = mode);
    }

    #[allow(dead_code)] // M1b's entry point
    /// Points link `index` at another CC of `device`.
    pub(crate) fn relink(
        &mut self,
        index: usize,
        device: crate::midi::DeviceId,
        channel: u8,
        cc: u8,
    ) {
        let Some(link) = self.links.get(index) else {
            return;
        };
        if (&link.device, link.channel, link.cc) == (&device, channel, cc) {
            return;
        }
        self.as_one_undo_step(|app| {
            let link = &mut app.links[index];
            link.device = device;
            link.channel = channel;
            link.cc = cc;
        });
    }

    /// Turns off every link whose target `matches` (a plugin that is gone,
    /// a deleted track): re-aiming it at the new plugin's same-numbered
    /// parameter would be wrong. Tells the status line.
    pub(crate) fn deactivate_links_matching(
        &mut self,
        matches: &dyn Fn(ParameterOwner, usize) -> bool,
    ) {
        let mut lost = 0;
        for link in &mut self.links {
            let ParameterId::PluginParam(owner, index) = link.target;
            if link.active && matches(owner, index) {
                link.active = false;
                lost += 1;
            }
        }
        if lost > 0 {
            self.links_dirty = true;
            self.status_message = Some(if lost == 1 {
                "A controller link on the removed plugin went inactive.".to_string()
            } else {
                format!("{lost} controller links on the removed plugin went inactive.")
            });
        }
    }

    /// Marks, on every control, whether a link drives it (the knob dot).
    pub(crate) fn refresh_linked_flags(&mut self) {
        let master = self.audio.as_ref().map(|a| &*a.master_effects);
        parameters::for_each_control(&self.tracks, master, |ctl| ctl.set_linked(false));
        for link in self.links.iter().filter(|l| l.active) {
            if let Some(ctl) = parameters::control_of(&self.tracks, master, link.target) {
                ctl.set_linked(true);
            }
        }
        self.links_dirty = false;
    }

    /// Once a frame: moves the knobs the diverted CC messages drive.
    pub(crate) fn update_links(&mut self) {
        if self.links_dirty {
            self.refresh_linked_flags();
        }
        while let Some(event) = self.midi.pop_linked_cc() {
            self.apply_linked_cc(event);
        }
        let dropped = self.midi.linked_cc_dropped();
        if dropped > self.linked_cc_dropped_reported {
            self.linked_cc_dropped_reported = dropped;
            self.status_message = Some(format!(
                "{dropped} controller messages were dropped (the app fell behind)."
            ));
        }
    }

    fn apply_linked_cc(&mut self, event: crate::midi_links::LinkedCcEvent) {
        let master = self.audio.as_ref().map(|a| &*a.master_effects);
        let devices = self.midi.devices();
        for link in &self.links {
            if !link.active
                || (link.channel, link.cc) != (event.channel, event.cc)
                || devices.present_index_of(&link.device) != Some(event.device)
            {
                continue;
            }
            let Some(ctl) = parameters::control_of(&self.tracks, master, link.target) else {
                continue;
            };
            let percent = match link.mode {
                LinkMode::Absolute => percent_for_absolute(event.value),
                LinkMode::Relative(encoding) => {
                    let current = 100.0
                        * ctl
                            .range
                            .taper()
                            .position_of(ctl.value.get(), ctl.min(), ctl.max());
                    let steps = clamp_delta(encoding.decode(event.value));
                    (current + step_percent(steps)).clamp(0.0, 100.0)
                }
            };
            parameters::apply_edit(&ctl, ctl.range.value_at_percent(percent), false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::DeviceId;
    use crate::midi_links::RelativeEncoding;
    use crate::parameters::{strip, ParameterOwner};
    use eframe::egui;

    const PAD_PORT: &str = "Pad:Pad MIDI 1 20:0";
    const PAD_ID: &str = "Pad:Pad MIDI 1";
    /// The pad's registry index once plugged (1 is the computer keyboard).
    const PAD: u16 = 2;
    const CC: u8 = 74;

    fn app_with_ports(ports: &[&str]) -> SlimphonicApp {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.midi.plug_for_test(ports);
        app
    }

    fn sync(app: &SlimphonicApp) {
        app.midi.set_routes(app.live_routes());
    }

    fn volume_of(app: &SlimphonicApp, idx: usize) -> ParameterId {
        ParameterId::PluginParam(
            ParameterOwner::TrackStrip(app.tracks[idx].id),
            strip::VOLUME,
        )
    }

    fn pan_of(app: &SlimphonicApp, idx: usize) -> ParameterId {
        ParameterId::PluginParam(ParameterOwner::TrackStrip(app.tracks[idx].id), strip::PAN)
    }

    fn link(target: ParameterId, cc: u8, mode: LinkMode) -> ControllerLink {
        ControllerLink {
            device: DeviceId::new(PAD_ID),
            channel: 0,
            cc,
            target,
            mode,
            active: true,
        }
    }

    fn percent(app: &SlimphonicApp, target: ParameterId) -> f32 {
        let ctl = parameters::control_of(&app.tracks, None, target).unwrap();
        100.0
            * ctl
                .range
                .taper()
                .position_of(ctl.value.get(), ctl.min(), ctl.max())
    }

    fn set_percent(app: &SlimphonicApp, target: ParameterId, percent: f32) {
        let ctl = parameters::control_of(&app.tracks, None, target).unwrap();
        ctl.value.set(ctl.range.value_at_percent(percent));
    }

    fn send(app: &SlimphonicApp, cc: u8, value: u8) {
        app.midi.receive_from_for_test(PAD, &[0xB0, cc, value]);
    }

    /// One linked pad, one instrument track, routes synced.
    fn linked_app(mode: LinkMode) -> (SlimphonicApp, ParameterId) {
        let mut app = app_with_ports(&[PAD_PORT]);
        let idx = app.add_empty_instrument_track();
        let target = volume_of(&app, idx);
        app.add_link(link(target, CC, mode));
        sync(&app);
        (app, target)
    }

    #[test]
    fn one_cc_drives_several_parameters() {
        let mut app = app_with_ports(&[PAD_PORT]);
        let (a, b) = (
            app.add_empty_instrument_track(),
            app.add_empty_instrument_track(),
        );
        let targets = [volume_of(&app, a), pan_of(&app, a), volume_of(&app, b)];
        for target in targets {
            app.add_link(link(target, CC, LinkMode::Absolute));
        }
        sync(&app);
        send(&app, CC, 127);
        app.update_links();
        for target in targets {
            assert!((percent(&app, target) - 100.0).abs() < 0.01);
        }
        send(&app, CC, 0);
        app.update_links();
        for target in targets {
            assert!(percent(&app, target).abs() < 0.01);
        }
    }

    #[test]
    fn linked_cc_never_reaches_the_instrument() {
        let (mut app, _) = linked_app(LinkMode::Absolute);
        app.selection = crate::Selection::single(app.tracks[0].id);
        sync(&app);
        let ring = |app: &SlimphonicApp| {
            std::iter::from_fn(|| app.tracks[0].track.pop_live_event()).count()
        };
        send(&app, CC, 64);
        assert_eq!(ring(&app), 0, "a linked CC is the link's, not the track's");
        send(&app, CC + 1, 64);
        assert_eq!(ring(&app), 1, "an unlinked CC still reaches the track");
    }

    #[test]
    fn absolute_link_jumps_in_taper_percent() {
        let (mut app, target) = linked_app(LinkMode::Absolute);
        set_percent(&app, target, 10.0);
        send(&app, CC, 64);
        app.update_links();
        assert!((percent(&app, target) - 100.0 * 64.0 / 127.0).abs() < 0.01);
    }

    #[test]
    fn relative_link_steps_and_clamps() {
        let (mut app, target) = linked_app(LinkMode::Relative(RelativeEncoding::TwosComplement));
        set_percent(&app, target, 50.0);
        send(&app, CC, 1);
        app.update_links();
        assert!((percent(&app, target) - (50.0 + 100.0 / 128.0)).abs() < 0.01);
        // 100 decodes to -28 and is held to 8 steps, 6.25 percent.
        set_percent(&app, target, 50.0);
        send(&app, CC, 100);
        app.update_links();
        assert!((percent(&app, target) - 43.75).abs() < 0.01);
        // The end of the travel holds.
        set_percent(&app, target, 99.0);
        send(&app, CC, 8);
        app.update_links();
        assert!((percent(&app, target) - 100.0).abs() < 0.01);
        set_percent(&app, target, 1.0);
        send(&app, CC, 120);
        app.update_links();
        assert!(percent(&app, target).abs() < 0.01);
    }

    #[test]
    fn linked_knob_does_not_steal_last_touched() {
        let (mut app, _) = linked_app(LinkMode::Absolute);
        let _ = parameters::take_pending_touch();
        send(&app, CC, 90);
        app.update_links();
        assert!(parameters::take_pending_touch().is_none());
    }

    #[test]
    fn linked_edit_latches_the_override() {
        let (mut app, target) = linked_app(LinkMode::Absolute);
        let ctl = parameters::control_of(&app.tracks, None, target).unwrap();
        assert!(!ctl.is_automation_overridden());
        send(&app, CC, 90);
        app.update_links();
        assert!(ctl.is_automation_overridden());
    }

    #[test]
    fn link_goes_inactive_on_plugin_replace() {
        let mut app = app_with_ports(&[PAD_PORT]);
        let idx = app.add_empty_instrument_track();
        let target = ParameterId::PluginParam(ParameterOwner::Instrument(app.tracks[idx].id), 0);
        app.add_link(link(target, CC, LinkMode::Absolute));
        assert_eq!(app.live_routes().links, vec![(PAD, 0, CC)]);
        app.instrument_changed(idx);
        assert!(!app.links[0].active);
        assert!(app.live_routes().links.is_empty());
    }

    #[test]
    fn link_goes_inactive_on_track_delete() {
        let mut app = app_with_ports(&[PAD_PORT]);
        let (keep, gone) = (
            app.add_empty_instrument_track(),
            app.add_empty_instrument_track(),
        );
        app.add_link(link(volume_of(&app, keep), CC, LinkMode::Absolute));
        app.add_link(link(volume_of(&app, gone), CC + 1, LinkMode::Absolute));
        app.remove_track(gone);
        assert!(app.links[0].active && !app.links[1].active);
        assert_eq!(app.live_routes().links, vec![(PAD, 0, CC)]);
    }

    fn empty_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_links_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn links_save_load_and_warn_on_missing_target() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_ports(&[PAD_PORT]);
            let idx = app.add_empty_instrument_track();
            let target = volume_of(&app, idx);
            app.add_link(link(
                target,
                CC,
                LinkMode::Relative(RelativeEncoding::SignBit),
            ));
            app.add_link(link(pan_of(&app, idx), CC + 1, LinkMode::Absolute));
            let dir = empty_dir("roundtrip");
            app.save_project_as(dir.clone()).expect("save");

            let mut reopened = app_with_ports(&[PAD_PORT]);
            reopened.open_project(dir.clone()).expect("open");
            assert_eq!(reopened.links.len(), 2);
            assert_eq!(
                reopened.links[0].mode,
                LinkMode::Relative(RelativeEncoding::SignBit)
            );
            assert_eq!(reopened.links[0].cc, CC);
            assert_eq!(reopened.links[0].device, DeviceId::new(PAD_ID));
            assert!(reopened.links[0].active);
            assert_eq!(reopened.links[0].target, volume_of(&reopened, 0));

            // A hand-edited file: one target gone, one mode unknown.
            let path = dir.join("project.json");
            let mut json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            json["links"][0]["target"]["owner"]["track_id"] = 987_654.into();
            json["links"][1]["mode"] = "sideways".into();
            std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();
            let mut damaged = app_with_ports(&[PAD_PORT]);
            damaged.open_project(dir.clone()).expect("open");
            assert!(damaged.links.is_empty());
            let message = damaged.status_message.clone().unwrap_or_default();
            assert!(message.contains("no longer resolves"), "{message}");
            assert!(message.contains("unknown mode"), "{message}");
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn absent_device_link_loads_inactive_and_reconnects() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_ports(&[PAD_PORT]);
            let idx = app.add_empty_instrument_track();
            let target = volume_of(&app, idx);
            app.add_link(link(target, CC, LinkMode::Absolute));
            let dir = empty_dir("absent");
            app.save_project_as(dir.clone()).expect("save");

            let mut reopened = app_with_ports(&[]);
            reopened.open_project(dir.clone()).expect("open");
            assert_eq!(reopened.links.len(), 1);
            let message = reopened.status_message.clone().unwrap_or_default();
            assert!(
                !message.contains("link"),
                "an absent device is no warning: {message}"
            );
            assert!(reopened.live_routes().links.is_empty());
            reopened.midi.plug_for_test(&[PAD_PORT]);
            assert_eq!(reopened.live_routes().links, vec![(PAD, 0, CC)]);
            sync(&reopened);
            let target = volume_of(&reopened, 0);
            send(&reopened, CC, 127);
            reopened.update_links();
            assert!((percent(&reopened, target) - 100.0).abs() < 0.01);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn links_undo_one_step() {
        let mut app = app_with_ports(&[PAD_PORT]);
        let idx = app.add_empty_instrument_track();
        let target = volume_of(&app, idx);
        app.add_link(link(target, CC, LinkMode::Absolute));
        app.set_link_mode(0, LinkMode::Relative(RelativeEncoding::BinaryOffset));
        app.relink(0, DeviceId::new(PAD_ID), 3, 7);
        assert_eq!((app.links[0].channel, app.links[0].cc), (3, 7));
        app.undo();
        assert_eq!((app.links[0].channel, app.links[0].cc), (0, CC));
        app.undo();
        assert_eq!(app.links[0].mode, LinkMode::Absolute);
        app.undo();
        assert!(app.links.is_empty());
        app.redo();
        assert_eq!(app.links.len(), 1);
        app.remove_link(0);
        assert!(app.links.is_empty());
        app.undo();
        assert_eq!(app.links.len(), 1);
    }

    #[test]
    fn linked_flag_set_on_target_control() {
        let mut app = app_with_ports(&[PAD_PORT]);
        let idx = app.add_empty_instrument_track();
        let (volume, pan) = (volume_of(&app, idx), pan_of(&app, idx));
        let flag = |app: &SlimphonicApp, id| {
            parameters::control_of(&app.tracks, None, id)
                .unwrap()
                .is_linked()
        };
        app.add_link(link(volume, CC, LinkMode::Absolute));
        app.update_links();
        assert!(flag(&app, volume) && !flag(&app, pan));
        app.remove_link(0);
        app.update_links();
        assert!(!flag(&app, volume));
    }

    #[test]
    fn mailbox_overflow_is_counted() {
        let (mut app, _) = linked_app(LinkMode::Absolute);
        for i in 0..1100u32 {
            send(&app, CC, (i % 128) as u8);
        }
        assert_eq!(app.midi.linked_cc_dropped(), 1100 - 1024);
        app.update_links();
        let message = app.status_message.clone().unwrap_or_default();
        assert!(
            message.contains("76 controller messages were dropped"),
            "{message}"
        );
    }
}
