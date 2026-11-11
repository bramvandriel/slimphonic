//! A control an Add or Multiply lane adjusts, against the test probe: no poll adopts a
//! heard sample as the base, and the plugin's own edit signal (a value event inside its
//! gesture, a patch load, a state load) still reaches the base.

use super::test_probe_tests::probe_info;
use super::*;
use crate::atomic_value::{LANE_ABSOLUTE, LANE_ADJUST};

const BASE: f32 = 0.5;

struct Rig {
    effect: Box<dyn Effect>,
    controls: Vec<EffectControl>,
    serial: u64,
}

fn rig(lanes: u32) -> Rig {
    let (effect, controls) = instantiate(&probe_info(), 48_000, 512).expect("loads");
    controls[0].value.set(BASE);
    controls[0].heard.set_lanes(lanes);
    Rig {
        effect,
        controls,
        serial: 0,
    }
}

impl Rig {
    fn clap(&mut self) -> &mut ClapEffect {
        self.effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a CLAP effect")
    }

    /// The audio pass's order: the heard stamp lands first, then the block runs.
    fn stamp(&mut self, heard: f32) {
        self.serial += 1;
        let c = &self.controls[0];
        c.heard.stamp(&c.value, self.serial, heard);
    }

    fn block(&mut self) {
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: true,
            block_serial: self.serial,
            ..Default::default()
        };
        self.effect.set_transport(&transport, 0);
        let mut buffer = vec![0.5f32; 128 * 2];
        self.effect.process(&mut buffer, 2, 48_000);
    }

    /// The GUI's `get_value` poll for control 0.
    fn poll(&mut self) -> Option<f32> {
        let control = self.controls[0].clone();
        self.clap()
            .main_thread_mut()
            .unwrap()
            .adopt_plugin_param_value(0, 1e-6, &control)
    }

    fn edits(&mut self) -> Vec<usize> {
        let controls = self.controls.clone();
        self.clap()
            .main_thread_mut()
            .unwrap()
            .adopt_plugin_edits(&controls)
    }

    /// What the plugin's GUI does: output events through the host's real callback.
    fn plugin_sends(&mut self, event_type: u16, value: f32) {
        let param_id = self
            .clap()
            .main_thread_mut()
            .unwrap()
            .param_id_at_index(0)
            .expect("param 0 has an id");
        let readouts = self.clap().readouts();
        let out = ClapOutputEvents {
            ctx: Arc::as_ptr(&readouts) as *mut c_void,
            try_push: events::out_events_try_push,
        };
        let header = |size: usize| ClapEventHeader {
            size: size as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type,
            flags: 0,
        };
        unsafe {
            if event_type == CLAP_EVENT_PARAM_VALUE {
                let event = ClapEventParamValue {
                    header: header(std::mem::size_of::<ClapEventParamValue>()),
                    param_id,
                    cookie: std::ptr::null_mut(),
                    note_id: -1,
                    port_index: -1,
                    channel: -1,
                    key: -1,
                    value: value as f64,
                };
                (out.try_push)(&out, &event.header);
            } else {
                let event = ClapEventParamGesture {
                    header: header(std::mem::size_of::<ClapEventParamGesture>()),
                    param_id,
                };
                (out.try_push)(&out, &event.header);
            }
        }
    }

    fn live(&mut self) -> f32 {
        self.clap()
            .main_thread_mut()
            .unwrap()
            .live_param_value(0)
            .unwrap()
    }
}

#[test]
fn an_lfo_run_with_polling_every_frame_and_a_late_reporting_plugin_keeps_value_bit_identical() {
    let mut r = rig(LANE_ADJUST);
    let base_bits = r.controls[0].value.get().to_bits();
    let mut previous = BASE;
    for n in 0..300 {
        let heard = BASE + 0.3 * (n as f32 * 0.1).sin();
        r.stamp(heard);
        // The plugin still reports last block's heard value; `delivered` is a block behind.
        assert_eq!(r.poll(), None, "block {n}, before the plugin processed it");
        r.block();
        assert_eq!(r.poll(), None, "block {n}, after");
        assert_eq!(r.controls[0].value.get().to_bits(), base_bits, "block {n}");
        previous = heard;
    }
    assert!(
        (r.live() - previous).abs() < 1e-4,
        "the plugin did hear the lane"
    );
    // The lane stops: the stamp lapses and the base goes back out, never adopted.
    for n in 0..8 {
        r.serial += 1;
        assert_eq!(r.poll(), None, "lapsing block {n}");
        r.block();
        assert_eq!(r.poll(), None, "lapsing block {n}, after");
        assert_eq!(r.controls[0].value.get().to_bits(), base_bits);
    }
    assert!(
        (r.live() - BASE).abs() < 1e-4,
        "the plugin is back on the base"
    );
    assert!(!r.controls[0].is_automation_overridden());
}

#[test]
fn a_clap_gesture_edit_becomes_the_base_and_does_not_latch() {
    let mut r = rig(LANE_ADJUST);
    r.stamp(0.7);
    r.block();
    r.plugin_sends(CLAP_EVENT_PARAM_GESTURE_BEGIN, 0.0);
    r.plugin_sends(CLAP_EVENT_PARAM_VALUE, 0.2);
    assert_eq!(r.edits(), [0]);
    assert_eq!(
        r.controls[0].value.get(),
        0.2,
        "the user's value is the base"
    );
    assert!(
        !r.controls[0].is_automation_overridden(),
        "no Absolute lane to latch"
    );
    r.plugin_sends(CLAP_EVENT_PARAM_GESTURE_END, 0.0);
    // The next block still hears the lane.
    r.stamp(0.4);
    r.block();
    assert!((r.live() - 0.4).abs() < 1e-4);
    assert_eq!(r.controls[0].value.get(), 0.2);

    let mut with_absolute = rig(LANE_ADJUST | LANE_ABSOLUTE);
    with_absolute.stamp(0.7);
    with_absolute.block();
    with_absolute.plugin_sends(CLAP_EVENT_PARAM_GESTURE_BEGIN, 0.0);
    with_absolute.plugin_sends(CLAP_EVENT_PARAM_VALUE, 0.2);
    assert_eq!(with_absolute.edits(), [0]);
    assert!(
        with_absolute.controls[0].is_automation_overridden(),
        "an Absolute lane over it is latched"
    );
}

#[test]
fn a_clap_value_event_without_a_gesture_is_ignored_while_adjusted_and_logged_once() {
    let mut r = rig(LANE_ADJUST);
    r.stamp(0.7);
    r.block();
    r.plugin_sends(CLAP_EVENT_PARAM_VALUE, 0.9);
    r.plugin_sends(CLAP_EVENT_PARAM_VALUE, 0.95);
    assert_eq!(r.edits(), Vec::<usize>::new());
    assert_eq!(r.controls[0].value.get(), BASE);
    let key: &[u8] = b"value event without a gesture";
    let guard = &r.clap().main_thread_mut().unwrap().core.host_data.guard;
    assert!(!guard.warned.first(key), "the plugin was noted already");

    // A gesture that ended: the next value event is a late echo again.
    r.plugin_sends(CLAP_EVENT_PARAM_GESTURE_BEGIN, 0.0);
    r.plugin_sends(CLAP_EVENT_PARAM_GESTURE_END, 0.0);
    r.plugin_sends(CLAP_EVENT_PARAM_VALUE, 0.3);
    assert_eq!(r.edits(), Vec::<usize>::new());
    assert_eq!(r.controls[0].value.get(), BASE);
}

#[test]
fn a_patch_loaded_in_the_plugins_gui_sets_the_bases() {
    let mut r = rig(LANE_ADJUST);
    r.stamp(0.7);
    r.block();
    r.clap().inject_param_value_for_test(0, 0.15);
    r.clap()
        .readouts()
        .request_param_rescan(CLAP_PARAM_RESCAN_VALUES);
    let controls = r.controls.clone();
    r.clap()
        .main_thread_mut()
        .unwrap()
        .apply_param_rescan(&controls);
    assert!(
        (r.controls[0].value.get() - 0.15).abs() < 1e-6,
        "the patch is the base"
    );
    assert!(
        !r.controls[0].is_automation_overridden(),
        "a rescan never latches"
    );
}

/// The path of a project's state load, an undo step and an effect move alike
/// (`ClapMainThread::load_state`); project open is `app_project_io`'s own test.
#[test]
fn a_state_load_while_adjusted_keeps_the_base() {
    let mut r = rig(LANE_ADJUST);
    // A blob saved mid-adjustment: the plugin held a heard sample, 0.8.
    r.stamp(0.8);
    r.block();
    let blob = r
        .clap()
        .main_thread_mut()
        .unwrap()
        .save_state()
        .expect("clap.state");
    // The base is elsewhere now; the load must not take 0.8.
    r.controls[0].value.set(0.3);
    r.serial += 10;
    r.block();
    assert!(r.clap().main_thread_mut().unwrap().load_state(&blob));
    assert_eq!(
        r.controls[0].value.get(),
        0.3,
        "the host value stays the base"
    );
    r.block();
    assert!(
        (r.live() - 0.3).abs() < 1e-4,
        "the next block sends the base again"
    );

    // Without a lane over it the load is adopted, as before.
    r.controls[0].heard.set_lanes(0);
    assert!(r.clap().main_thread_mut().unwrap().load_state(&blob));
    assert!((r.controls[0].value.get() - 0.8).abs() < 1e-6);
}

#[test]
fn outside_an_adjustment_the_poll_adopts_as_before() {
    let mut r = rig(LANE_ADJUST);
    // A lane covers it, but nothing has stamped for many blocks.
    r.serial = 50;
    r.block();
    r.clap().inject_param_value_for_test(0, 0.9);
    assert_eq!(r.poll().map(|v| (v * 100.0).round()), Some(90.0));
    assert!((r.controls[0].value.get() - 0.9).abs() < 1e-6);
    assert!(
        r.controls[0].is_automation_overridden(),
        "latched, like a knob edit"
    );
}

#[test]
fn a_nan_from_the_plugin_does_not_wedge_the_parameter() {
    let mut r = rig(0);
    r.clap().inject_param_value_for_test(0, f32::NAN);
    assert_eq!(r.poll(), None, "a NaN read is refused");
    assert_eq!(r.controls[0].value.get(), BASE);

    // A rescan of the values reads it too.
    r.clap()
        .readouts()
        .request_param_rescan(CLAP_PARAM_RESCAN_VALUES);
    let controls = r.controls.clone();
    r.clap()
        .main_thread_mut()
        .unwrap()
        .apply_param_rescan(&controls);
    assert_eq!(r.controls[0].value.get(), BASE);

    // Its edit signal inside a gesture is refused as well.
    let mut r = rig(LANE_ADJUST);
    r.stamp(0.7);
    r.block();
    r.plugin_sends(CLAP_EVENT_PARAM_GESTURE_BEGIN, 0.0);
    r.plugin_sends(CLAP_EVENT_PARAM_VALUE, f32::NAN);
    assert_eq!(r.edits(), Vec::<usize>::new());
    assert_eq!(r.controls[0].value.get(), BASE);

    // A later edit still reaches the control.
    r.plugin_sends(CLAP_EVENT_PARAM_VALUE, 0.9);
    assert_eq!(r.edits(), vec![0]);
    assert!((r.controls[0].value.get() - 0.9).abs() < 1e-6);
}
