//! A sandboxed effect's parameters against the same plugin in-process: values and automation
//! go in and reach the plugin on the same block, shifted by `D`; the plugin's own edits come
//! back and are adopted by the in-process rules; a save holds what the controls show, and falls
//! back to the last good state when the child does not answer. The child is this test binary
//! re-run (`tests::host_child_entry`).

use super::proxy_tests::{
    assert_shifted, bundled, in_process_of, proxy, render_with, sandboxed_of, saturation,
    set_transport_at, signal, RAGGED, RATE,
};
use super::wire::{CHANNELS, IN_PARAMS, JOBS};
use crate::atomic_value::LANE_ADJUST;
use crate::effects::{Effect, EffectControl};
use crate::instrument::TransportInfo;
use crate::plugin_gui::NativeGui;
use crate::plugin_source::{Instantiated, PluginSource, SavedPluginState};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const DELAY: usize = 256;

pub(super) fn probe() -> PluginSource {
    let info = crate::clap_host::test_probe_tests::probe_info();
    bundled("slimphonic_test_probe", "test_probe.clap", &info.plugin_id)
}

fn index_of(controls: &[EffectControl], name: &str) -> usize {
    controls
        .iter()
        .position(|c| c.has_name(name))
        .unwrap_or_else(|| panic!("a control named {name}"))
}

fn control<'a>(controls: &'a [EffectControl], name: &str) -> &'a EffectControl {
    &controls[index_of(controls, name)]
}

fn gui(loaded: &mut Instantiated<Box<dyn Effect>>) -> &mut dyn NativeGui {
    loaded
        .native_gui
        .as_deref_mut()
        .expect("a main-thread half")
}

/// `name`'s value in a plugin loaded in-process with `state`.
fn saved_value(source: &PluginSource, state: &SavedPluginState, name: &str) -> f32 {
    let loaded = in_process_of(source, Some(state));
    control(&loaded.controls, name).value.get()
}

/// One call of `frames` silent frames, as the chain makes it (transport for block `serial`).
fn call(effect: &mut Box<dyn Effect>, serial: u64, frames: usize) {
    let transport = TransportInfo {
        block_serial: serial,
        ..Default::default()
    };
    let mut buffer = vec![0.25; frames * CHANNELS];
    crate::lock::as_audio_thread(|| {
        effect.set_transport(&transport, 0);
        effect.process(&mut buffer, CHANNELS, RATE);
    });
}

/// What the app's parameter poll does each frame (`SlimphonicApp::poll_plugin_params`), for
/// one plugin: its edits, then the params it reported changing. Returns what was adopted.
fn poll(gui: &mut dyn NativeGui, controls: &[EffectControl]) -> Vec<usize> {
    let mut adopted = gui.adopt_plugin_edits(controls);
    while let Some(index) = gui.next_dirty_param() {
        let control = &controls[index];
        if gui
            .adopt_param_value(index, control.change_epsilon(), control)
            .is_some()
        {
            adopted.push(index);
        }
    }
    adopted
}

/// Runs `step` (a block and a poll) until `done`, for at most five seconds.
fn until(what: &str, mut step: impl FnMut(), mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// `source` in-process and sandboxed render `input` in `RAGGED` calls, `before` moving the
/// controls of each (and setting its transport) before each call; the sandboxed output is the
/// in-process one `DELAY` late, with nothing late or skipped. Returns the in-process output.
fn assert_exact_with(
    source: &PluginSource,
    input: &[f32],
    mut before: impl FnMut(&[EffectControl], &mut Box<dyn Effect>, usize),
) -> Vec<f32> {
    let mut reference = in_process_of(source, None);
    let controls = reference.controls.clone();
    let expected = render_with(
        &mut reference.plugin,
        input,
        CHANNELS,
        None,
        &RAGGED,
        |e, at, _| before(&controls, e, at),
    );
    let mut loaded = sandboxed_of(source, DELAY as u32, None);
    let controls = loaded.controls.clone();
    let got = render_with(
        &mut loaded.plugin,
        input,
        CHANNELS,
        None,
        &RAGGED,
        |e, at, _| {
            // Waiting for the child before each call stands in for real time's slack.
            proxy(e).settle();
            before(&controls, e, at);
        },
    );
    assert_shifted(input, &expected, &got, DELAY, |t| t < DELAY);
    let proxy = proxy(&mut loaded.plugin);
    assert_eq!((proxy.late_frames(), proxy.skipped_calls()), (0, 0));
    expected
}

#[test]
fn automation_from_an_absolute_and_an_add_lane_reaches_the_plugin_exactly_as_in_process() {
    const FRAMES: usize = 60_000;
    let input = signal(FRAMES);
    let automate = |controls: &[EffectControl], e: &mut Box<dyn Effect>, at: usize| {
        set_transport_at(e, at);
        let share = at as f32 / FRAMES as f32;
        // An Absolute lane writes the value; an Add lane stamps what the block hears.
        let drive = control(controls, "Drive");
        drive
            .value
            .set(drive.min() + (drive.max() - drive.min()) * share);
        let tone = control(controls, "Tone");
        tone.heard.set_lanes(LANE_ADJUST);
        if at < FRAMES / 2 {
            tone.heard
                .stamp(&tone.value, at as u64, -80.0 + 160.0 * share);
        }
    };
    let expected = assert_exact_with(&saturation(), &input, automate);
    let still = assert_exact_with(&saturation(), &input, |_, e, at| set_transport_at(e, at));
    assert_ne!(expected, still, "the automation is heard");
}

#[test]
fn a_steady_add_lane_is_heard_in_every_block_and_its_end_on_the_same_block_as_in_process() {
    const FRAMES: usize = 60_000;
    let input = signal(FRAMES);
    let lane = |controls: &[EffectControl], e: &mut Box<dyn Effect>, at: usize| {
        set_transport_at(e, at);
        let tone = control(controls, "Tone");
        tone.heard.set_lanes(LANE_ADJUST);
        // The same offset in every block; a few blocks miss the lock, and half way the lane
        // is deleted.
        let missed = (17_000..18_000).contains(&at);
        if at < FRAMES / 2 && !missed {
            tone.heard
                .stamp(&tone.value, at as u64, tone.value.get() + 60.0);
        }
    };
    let expected = assert_exact_with(&saturation(), &input, lane);
    let still = assert_exact_with(&saturation(), &input, |_, e, at| set_transport_at(e, at));
    assert_ne!(expected, still, "the lane is heard");
}

#[test]
fn a_knob_turned_under_an_add_lane_that_ends_at_no_offset_leaves_the_new_base_as_in_process() {
    const FRAMES: usize = 60_000;
    let input = signal(FRAMES);
    let lane = |controls: &[EffectControl], e: &mut Box<dyn Effect>, at: usize| {
        set_transport_at(e, at);
        let tone = control(controls, "Tone");
        tone.heard.set_lanes(LANE_ADJUST);
        if at >= 10_000 {
            tone.value.set(-40.0);
        }
        // The lane ends heard at the base the knob was turned to, then stops (a Stop).
        let offset = if at < 20_000 { 60.0 } else { 0.0 };
        if at < 30_000 {
            tone.heard
                .stamp(&tone.value, at as u64, tone.value.get() + offset);
        }
    };
    assert_exact_with(&saturation(), &input, lane);
}

#[test]
fn a_knob_moved_between_calls_reaches_the_plugin_on_the_same_call_as_in_process() {
    let input = signal(40_000);
    assert_exact_with(&saturation(), &input, |controls, e, at| {
        set_transport_at(e, at);
        let drive = control(controls, "Drive");
        drive.value.set(match at {
            _ if at < 10_000 => drive.default(),
            _ if at < 25_000 => drive.max(),
            _ => drive.min(),
        });
    });
}

#[test]
fn a_plugin_s_own_edit_moves_the_app_s_knob_as_in_process() {
    let source = probe();
    // In-process, the reference: the probe edits Plain when Self Edit moves.
    let mut reference = in_process_of(&source, None);
    let controls = reference.controls.clone();
    control(&controls, "Self Edit").value.set(0.8);
    call(&mut reference.plugin, 1, 64);
    poll(gui(&mut reference), &controls);
    assert_eq!(control(&controls, "Plain").value.get(), 0.8);

    let mut loaded = sandboxed_of(&source, DELAY as u32, None);
    let controls = loaded.controls.clone();
    control(&controls, "Self Edit").value.set(0.8);
    let mut serial = 0;
    until(
        "the edit's adoption",
        || {
            serial += 1;
            call(&mut loaded.plugin, serial, 64);
            poll(gui(&mut loaded), &controls);
        },
        || control(&controls, "Plain").value.get() == 0.8,
    );
    // Adopted as what the plugin holds: nothing sends the old value back.
    for _ in 0..8 {
        serial += 1;
        call(&mut loaded.plugin, serial, 64);
        proxy(&mut loaded.plugin).settle();
    }
    let state = gui(&mut loaded).save_state().expect("the probe saves");
    assert_eq!(saved_value(&source, &state, "Plain"), 0.8);
}

#[test]
fn a_plugin_edit_older_than_a_value_the_app_sent_since_is_not_adopted() {
    let source = probe();
    let mut loaded = sandboxed_of(&source, DELAY as u32, None);
    let controls = loaded.controls.clone();
    control(&controls, "Self Edit").value.set(0.8);
    call(&mut loaded.plugin, 1, 64);
    let wire = gui(&mut loaded)
        .as_sandboxed_mut()
        .unwrap()
        .host()
        .wire
        .clone();
    until("the child's report", || {}, || wire.edits_waiting() > 0);
    // The user moves the knob before the GUI read the plugin's edit.
    control(&controls, "Plain").value.set(0.3);
    call(&mut loaded.plugin, 2, 64);
    proxy(&mut loaded.plugin).settle();
    for _ in 0..20 {
        assert!(poll(gui(&mut loaded), &controls).is_empty());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(control(&controls, "Plain").value.get(), 0.3);
    let state = gui(&mut loaded).save_state().expect("the probe saves");
    assert_eq!(
        saved_value(&source, &state, "Plain"),
        0.3,
        "the plugin holds it too"
    );
}

#[test]
fn a_gestured_plugin_edit_of_a_control_an_add_lane_adjusts_becomes_its_base_as_in_process() {
    let source = probe();
    let run = |loaded: &mut Instantiated<Box<dyn Effect>>| -> Vec<usize> {
        let controls = loaded.controls.clone();
        let plain = control(&controls, "Plain");
        plain.heard.set_lanes(LANE_ADJUST);
        let mut adopted = Vec::new();
        let mut serial = 0;
        until(
            "the edit's adoption",
            || {
                serial += 1;
                // The lane makes Plain heard at 0.2 in every block.
                plain.heard.stamp(&plain.value, serial, 0.2);
                if serial == 3 {
                    control(&controls, "Self Edit").value.set(0.8);
                }
                call(&mut loaded.plugin, serial, 64);
                if let Some(effect) = loaded
                    .plugin
                    .as_any_mut()
                    .downcast_mut::<super::proxy::SandboxedEffect>()
                {
                    effect.pipeline.settle();
                }
                adopted.extend(poll(gui(loaded), &controls));
            },
            || plain.value.get() == 0.8,
        );
        adopted
    };
    let mut reference = in_process_of(&source, None);
    let mut loaded = sandboxed_of(&source, DELAY as u32, None);
    let plain = index_of(&reference.controls, "Plain");
    assert_eq!(run(&mut reference), [plain], "in-process");
    assert_eq!(run(&mut loaded), [plain], "sandboxed");
}

#[test]
fn a_rescan_in_the_child_re_declares_the_app_s_controls() {
    let mut loaded = sandboxed_of(&probe(), DELAY as u32, None);
    let controls = loaded.controls.clone();
    let shape = index_of(&controls, "Shape");
    control(&controls, "Rename Trigger").value.set(1.0);
    let mut serial = 0;
    until(
        "the rename",
        || {
            serial += 1;
            call(&mut loaded.plugin, serial, 64);
            poll(gui(&mut loaded), &controls);
        },
        || controls[shape].has_name("Shape (renamed)"),
    );
}

#[test]
fn a_save_right_after_an_edit_holds_the_edited_value() {
    let source = saturation();
    let loaded = sandboxed_of(&source, DELAY as u32, None);
    let Instantiated {
        mut plugin,
        controls,
        mut native_gui,
        ..
    } = loaded;
    let gui = native_gui.as_deref_mut().unwrap();
    let heartbeat = AtomicU64::new(0);
    let stop = AtomicBool::new(false);
    let drive = control(&controls, "Drive");
    let edited = drive.max() - 1.0;
    let state = std::thread::scope(|scope| {
        // The callback: a block every millisecond, its heartbeat counting.
        scope.spawn(|| {
            let mut serial = 0;
            while !stop.load(Ordering::Relaxed) {
                serial += 1;
                call(&mut plugin, serial, DELAY);
                heartbeat.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        std::thread::sleep(Duration::from_millis(20));
        drive.value.set(edited);
        assert!(gui.await_param_delivery(&heartbeat));
        let state = gui.save_state();
        stop.store(true, Ordering::Relaxed);
        state
    });
    let state = state.expect("Saturation saves");
    assert_eq!(saved_value(&source, &state, "Drive"), edited);
}

#[test]
fn a_save_with_no_stream_flushes_the_edit_to_the_plugin_first() {
    let source = saturation();
    let mut loaded = sandboxed_of(&source, DELAY as u32, None);
    let drive = control(&loaded.controls, "Drive").clone();
    let edited = drive.min() + 1.0;
    drive.value.set(edited);
    let plugin = &mut loaded.plugin;
    crate::audio_role::run_as_audio_role(|| plugin.flush_params_offline());
    let state = gui(&mut loaded).save_state().expect("Saturation saves");
    assert_eq!(saved_value(&source, &state, "Drive"), edited);
}

#[cfg(target_os = "linux")]
#[test]
fn a_save_the_child_does_not_answer_gives_the_last_good_state_in_about_two_seconds() {
    let source = saturation();
    let mut loaded = sandboxed_of(&source, DELAY as u32, None);
    let controls = loaded.controls.clone();
    let drive = control(&controls, "Drive");
    let first = drive.min() + 2.0;
    drive.value.set(first);
    call(&mut loaded.plugin, 1, DELAY);
    let good = gui(&mut loaded).save_state().expect("Saturation saves");
    let pid = gui(&mut loaded).as_sandboxed_mut().unwrap().host().id() as i32;
    // SAFETY: signals to our own child.
    let send = |sig| assert_eq!(unsafe { libc::kill(pid, sig) }, 0);
    send(libc::SIGSTOP);
    // `kill` returns before the child stops; under load it could still finish the next job
    // and answer. Waiting for the stop report (not a reap) leaves it stopped first.
    let mut status = 0;
    // SAFETY: our own child; `WUNTRACED` returns its stop without reaping it.
    assert_eq!(
        unsafe { libc::waitpid(pid, &mut status, libc::WUNTRACED) },
        pid
    );
    assert!(libc::WIFSTOPPED(status));
    let second = drive.min() + 3.0;
    drive.value.set(second);
    call(&mut loaded.plugin, 2, DELAY);
    let started = Instant::now();
    let fallback = gui(&mut loaded).save_state().expect("never none");
    let took = started.elapsed();
    send(libc::SIGCONT);
    assert!(
        took >= Duration::from_secs(2) && took < Duration::from_secs(3),
        "{took:?}"
    );
    assert_eq!(fallback.into_clap(), good.clone().into_clap());
    // Not responding until a ping comes back; the late reply is read past meanwhile.
    let started = Instant::now();
    while gui(&mut loaded).not_responding() {
        assert!(started.elapsed() < Duration::from_secs(3), "never answered");
        gui(&mut loaded).tick();
        std::thread::sleep(Duration::from_millis(10));
    }
    // Answering again, the new save is current.
    let fresh = gui(&mut loaded).save_state().expect("Saturation saves");
    assert_eq!(saved_value(&source, &fresh, "Drive"), second);
}

fn alloc_counts() -> (usize, usize) {
    (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    )
}

#[test]
fn parameters_moving_both_ways_allocate_free_and_wait_on_nothing_on_the_audio_thread() {
    let mut loaded = sandboxed_of(&probe(), DELAY as u32, None);
    let controls = loaded.controls.clone();
    let self_edit = control(&controls, "Self Edit");
    let steps = control(&controls, "Steps");
    let mut buffer = vec![0.25; DELAY * CHANNELS];
    let mut call_at = |plugin: &mut Box<dyn Effect>, i: usize| {
        // In: two knobs move every block. Out: the probe edits Plain each time Self Edit moves,
        // always below Plain's 0.5: the child runs only the calls its rings hold, and a last
        // one setting 0.5 would leave Plain where it began, which no poll tells from no edit.
        self_edit.value.set(0.1 + (i % 40) as f32 / 100.0);
        steps.value.set((i % 8) as f32);
        let transport = TransportInfo {
            block_serial: i as u64 + 1,
            ..Default::default()
        };
        crate::lock::as_audio_thread(|| {
            plugin.set_transport(&transport, 0);
            plugin.process(&mut buffer, CHANNELS, RATE);
        });
    };
    for i in 0..8 {
        call_at(&mut loaded.plugin, i);
    }
    let before = alloc_counts();
    let started = Instant::now();
    for i in 8..1_008 {
        call_at(&mut loaded.plugin, i);
    }
    assert_eq!(alloc_counts(), before);
    assert!(started.elapsed() < Duration::from_secs(2), "a call waited");
    let wire = gui(&mut loaded)
        .as_sandboxed_mut()
        .unwrap()
        .host()
        .wire
        .clone();
    until(
        "the plugin's edits coming back",
        || {},
        || wire.edits_waiting() > 0,
    );
}

#[test]
fn a_full_parameter_ring_skips_the_call_counts_it_and_allocates_nothing() {
    const FRAMES: usize = 16;
    let mut loaded = sandboxed_of(&saturation(), FRAMES as u32, None);
    // A child that finishes nothing (dropping the main-thread half kills it): the ring of
    // parameter values fills.
    loaded.native_gui = None;
    let controls = loaded.controls.clone();
    let input = signal(FRAMES);
    let mut buffer = input.clone();
    let before = alloc_counts();
    let mut calls = 0;
    while proxy(&mut loaded.plugin).skipped_calls() == 0 {
        assert!(calls < JOBS, "the parameter ring never filled");
        // Every control moves every call.
        let share = (calls % 7 + 1) as f32 / 10.0;
        for c in &controls {
            c.value.set(c.min() + (c.max() - c.min()) * share);
        }
        buffer.copy_from_slice(&input);
        crate::lock::as_audio_thread(|| loaded.plugin.process(&mut buffer, CHANNELS, RATE));
        calls += 1;
    }
    assert_eq!(alloc_counts(), before);
    // Before the jobs or the audio ring ran out: the parameter ring did.
    assert!(
        calls < JOBS && calls * controls.len() > IN_PARAMS,
        "{calls} calls"
    );
    assert_eq!(buffer, input, "a skipped call plays its input");
}
