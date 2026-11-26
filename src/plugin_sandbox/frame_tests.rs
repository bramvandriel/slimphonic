//! What the app reads from a sandboxed plugin every frame without waiting on the child: its
//! ports (the wrapper bar's pickers), a restart the child ran (latency plus `D`, the controls
//! re-declared, the audio exact across it), its readouts one pipeline delay late, the track
//! it sits on going the other way, and a child main thread asleep costing the app nothing. The
//! child is this test binary re-run (`tests::host_child_entry`).

use super::failure_tests::{control, find, Rig};
use super::proxy_tests::{
    assert_shifted, bundled, in_process_of, proxy, sandboxed_of, saturation, signal, RATE,
};
use super::wire::CHANNELS;
use crate::effects::{Effect, EffectControl};
use crate::plugin_gui::{NativeGui, PluginTrackInfo, RestartContext, RestartReport, TrackRole};
use crate::plugin_readouts::{PluginReadouts, ATTENTION_RESTART};
use crate::plugin_source::{Instantiated, PluginSource};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const DELAY: usize = 256;

fn gui(loaded: &mut Instantiated<Box<dyn Effect>>) -> &mut dyn NativeGui {
    loaded
        .native_gui
        .as_deref_mut()
        .expect("a main-thread half")
}

/// One call of `input` through `effect`, as the chain makes it; what it played.
fn call(effect: &mut Box<dyn Effect>, input: &[f32]) -> Vec<f32> {
    let mut buffer = input.to_vec();
    crate::lock::as_audio_thread(|| effect.process(&mut buffer, CHANNELS, RATE));
    buffer
}

/// A restart context for a plugin nothing else visits: the caller stands in for the audio
/// thread, as the app does with no stream.
fn no_stream(f: impl FnOnce(&RestartContext) -> Option<RestartReport>) -> Option<RestartReport> {
    f(&RestartContext {
        heartbeat: None,
        with_audio_lock: &|f| {
            f();
            true
        },
    })
}

#[test]
fn a_sandboxed_effect_with_sidechain_and_note_ports_gets_both_pickers_in_its_wrapper_bar() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("ports");
        crate::headless_frame::draw_viewports_in_the_frame(&rig.ctx);
        let slot = rig.slot();
        assert!(slot.has_sidechain_port(), "the probe's Sidechain input");
        assert!(slot.has_note_port(), "the probe's note input");
        assert_eq!(
            slot.with_native_gui_mut(|gui| gui.has_note_input()),
            Some(true)
        );
        rig.block();
        slot.show_editor.store(true, Ordering::Relaxed);
        let window = rig.frame(true, Vec::new());
        assert!(
            find(&window, "Sidechain:").is_some(),
            "the sidechain picker"
        );
        assert!(find(&window, "MIDI in:").is_some(), "the MIDI-in picker");
    });
}

/// The probe asks for a restart from `process` while the app plays: the child runs it with the
/// jobs coming in (the job loop stops the plugin itself), and through the app's own frames the
/// slot takes the new latency plus `D`, the status bar says so and the restart is counted.
#[test]
fn a_restart_the_plugin_asks_for_in_its_child_reaches_the_slot_through_real_frames() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("restart-frames");
        let slot = rig.slot();
        let before = slot.latency.load(Ordering::Relaxed);
        for _ in 0..4 {
            rig.block();
        }
        control(&slot.controls, "Silent Latency").value.set(100.0);
        control(&slot.controls, "Restart Trigger").value.set(1.0);
        let restarted = format!("{} restarted.", slot.display_name);
        let started = Instant::now();
        while rig.app.status.text() != Some(restarted.as_str()) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "never restarted"
            );
            rig.block();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(slot.latency.load(Ordering::Relaxed), before + 100);
        assert_eq!(rig.counter("plugin_restarts"), 1);
        assert_eq!(slot.failure(), None);
    });
}

#[test]
fn the_track_s_name_and_colour_go_to_the_child_once_per_change() {
    let mut loaded = sandboxed_of(&saturation(), DELAY as u32, None);
    let gui = gui(&mut loaded);
    let sent = |gui: &mut dyn NativeGui| gui.as_sandboxed_mut().unwrap().host().messages_sent();
    let info = |name, color| PluginTrackInfo {
        name,
        color,
        role: TrackRole::Track,
    };
    let red = Some(eframe::egui::Color32::RED);
    let before = sent(gui);
    gui.set_track_info(&info("Lead", red));
    assert_eq!(sent(gui), before + 1, "the first frame tells it");
    for _ in 0..10 {
        gui.set_track_info(&info("Lead", red));
    }
    assert_eq!(sent(gui), before + 1, "an unchanged frame sends nothing");
    gui.set_track_info(&info("Lead", None));
    gui.set_track_info(&info("Bass", None));
    assert_eq!(sent(gui), before + 3, "each change once");
    // Told without a reply: the next request's answer is still its own.
    assert!(gui.save_state().is_some());
}

/// The Parametric EQ asks for a restart when a band crosses into 2x oversampling, which adds
/// latency. In-process the app runs it between two calls; the child runs it itself, here also
/// between two calls, and the app hears of it from the block: the report carries the new
/// latency plus `D`, the app's controls are re-declared as the plugin has them, and the output
/// across and after the restart is the in-process output `D` late, bit for bit.
#[test]
fn a_restart_in_the_child_reports_its_latency_plus_d_re_declares_and_plays_exactly() {
    const CALLS: usize = 24;
    const SWITCH: usize = 6;
    let eq = bundled(
        "slimphonic_parametric_eq",
        "parametric_eq.clap",
        crate::BUNDLED_PARAMETRIC_EQ_ID,
    );
    let input = signal(CALLS * DELAY);
    let raise = |controls: &[EffectControl]| {
        control(controls, "Band 4 Gain").value.set(9.0);
        control(controls, "Band 4 Freq").value.set(15_000.0);
    };
    let calls = || input.chunks(DELAY * CHANNELS).enumerate();

    let mut reference = in_process_of(&eq, None);
    let mut expected = Vec::new();
    let mut latency = 0;
    for (k, chunk) in calls() {
        if k == SWITCH {
            raise(&reference.controls);
        }
        expected.extend(call(&mut reference.plugin, chunk));
        if k == SWITCH {
            let readouts = reference.facts.readouts.clone();
            assert!(readouts.take_attention_bit(ATTENTION_RESTART), "asked");
            let report = no_stream(|ctx| gui(&mut reference).service_restart(ctx));
            let Some(RestartReport::Restarted { latency: l, .. }) = report else {
                panic!("restarted: {report:?}");
            };
            assert!(l > 0, "2x adds latency");
            latency = l;
        }
    }

    let mut loaded = sandboxed_of(&eq, DELAY as u32, None);
    let controls = loaded.controls.clone();
    let plain_name = controls[0].name().to_string();
    // Stale on the app's side, as a re-declaration the app missed would leave it.
    let stale = &controls[0];
    stale.set_info(
        "Stale",
        stale.meta(),
        stale.min(),
        stale.max(),
        stale.default(),
    );
    let readouts = loaded.facts.readouts.clone();
    let mut got = Vec::new();
    for (k, chunk) in calls() {
        proxy(&mut loaded.plugin).settle();
        if k == SWITCH {
            raise(&controls);
        }
        got.extend(call(&mut loaded.plugin, chunk));
        if k == SWITCH {
            proxy(&mut loaded.plugin).settle();
            let gui = gui(&mut loaded);
            let started = Instant::now();
            let report = loop {
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "never restarted"
                );
                gui.tick();
                if readouts.take_attention_bit(ATTENTION_RESTART) {
                    break no_stream(|ctx| gui.service_restart(ctx));
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            assert_eq!(
                report,
                Some(RestartReport::Restarted {
                    latency: latency + DELAY as u32,
                    has_sidechain: false,
                })
            );
            assert_eq!(no_stream(|ctx| gui.service_restart(ctx)), None, "once");
            assert_eq!(gui.latency_if_due(), None, "the slot already has it");
            assert_eq!(gui.query_latency(), latency + DELAY as u32);
            let started = Instant::now();
            while !controls[0].has_name(&plain_name) {
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "never re-declared"
                );
                gui.adopt_plugin_edits(&controls);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
    assert_shifted(&input, &expected, &got, DELAY, |t| t < DELAY);
    let proxy = proxy(&mut loaded.plugin);
    assert_eq!((proxy.late_frames(), proxy.skipped_calls()), (0, 0));
}

fn compressor() -> PluginSource {
    bundled(
        "slimphonic_compressor",
        "compressor.clap",
        crate::BUNDLED_COMPRESSOR_ID,
    )
}

/// The meter readouts as bits, `None` read as NaN, so equality is exact.
fn meter(readouts: &PluginReadouts) -> [u32; 3] {
    [
        readouts.gain_reduction_db(),
        readouts.input_level_db(),
        readouts.makeup_db(),
    ]
    .map(|v| v.unwrap_or(f32::NAN).to_bits())
}

#[test]
fn a_sandboxed_compressor_s_meter_reads_as_in_process_one_pipeline_delay_late() {
    let input = signal(16 * DELAY);
    let mut reference = in_process_of(&compressor(), None);
    let mut loaded = sandboxed_of(&compressor(), DELAY as u32, None);
    let mut previous = None;
    for chunk in input.chunks(DELAY * CHANNELS) {
        call(&mut reference.plugin, chunk);
        proxy(&mut loaded.plugin).settle();
        call(&mut loaded.plugin, chunk);
        let shown = meter(&loaded.facts.readouts);
        if let Some(previous) = previous {
            assert_eq!(shown, previous, "the call before's, D late");
        }
        previous = Some(meter(&reference.facts.readouts));
    }
    let readouts = &loaded.facts.readouts;
    assert!(
        readouts.gain_reduction_db().is_some_and(|db| db != 0.0),
        "it compresses"
    );
    assert!(!readouts.process_failed() && !readouts.is_asleep());
}

#[test]
fn readouts_flowing_back_allocate_free_and_wait_on_nothing_on_the_audio_thread() {
    let mut loaded = sandboxed_of(&compressor(), DELAY as u32, None);
    let input = signal(DELAY);
    let mut buffer = input.clone();
    let mut call = |effect: &mut Box<dyn Effect>| {
        buffer.copy_from_slice(&input);
        crate::lock::as_audio_thread(|| effect.process(&mut buffer, CHANNELS, RATE));
    };
    for _ in 0..8 {
        call(&mut loaded.plugin);
    }
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    let started = Instant::now();
    for _ in 0..1_000 {
        call(&mut loaded.plugin);
    }
    assert_eq!(counts(), before);
    assert!(started.elapsed() < Duration::from_secs(2), "a call waited");
    // They come back from the child's process, which a busy machine may run late.
    let until = Instant::now() + Duration::from_secs(10);
    while loaded.facts.readouts.gain_reduction_db().is_none() && Instant::now() < until {
        call(&mut loaded.plugin);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        loaded.facts.readouts.gain_reduction_db().is_some(),
        "they flowed"
    );
}

/// The child's main thread asleep for 3 s (a plugin busy in its GUI code): every per-frame row
/// the app runs answers at once, the hang check (which watches the jobs) leaves the child
/// alone, and the audio, which the child's own audio thread makes, stays exact.
#[test]
fn a_child_main_thread_asleep_for_three_seconds_costs_no_frame_and_the_audio_stays_exact() {
    const ASLEEP: Duration = Duration::from_secs(3);
    let mut loaded = sandboxed_of(&saturation(), DELAY as u32, None);
    let controls = loaded.controls.clone();
    let host = gui(&mut loaded).as_sandboxed_mut().unwrap().host_mut();
    let asleep = super::link::Request::SleepMainThread(ASLEEP.as_millis() as u64);
    assert!(host.tell(&asleep).unwrap());
    let started = Instant::now();
    // More calls than the sleep needs at one every 5 ms or more.
    let signal = signal(1_000 * DELAY);
    let mut calls = signal.chunks(DELAY * CHANNELS);
    let mut got = Vec::new();
    let mut input = Vec::new();
    let mut slowest = Duration::ZERO;
    let mut k = 0;
    while started.elapsed() < ASLEEP + Duration::from_millis(200) {
        let chunk = calls.next().expect("enough signal");
        // One GUI frame's rows for this plugin, a track rename among them: more renames than
        // the socket holds unread, so the newest waits for the child.
        let frame = Instant::now();
        let gui = gui(&mut loaded);
        gui.tick();
        gui.latency_if_due();
        gui.take_child_news();
        let name = format!("Track {}", k % 3);
        gui.set_track_info(&PluginTrackInfo {
            name: &name,
            color: None,
            role: TrackRole::Track,
        });
        gui.adopt_plugin_edits(&controls);
        slowest = slowest.max(frame.elapsed());
        assert_eq!(gui.failure(), None, "not killed");
        proxy(&mut loaded.plugin).settle();
        got.extend(call(&mut loaded.plugin, chunk));
        input.extend_from_slice(chunk);
        std::thread::sleep(Duration::from_millis(5));
        k += 1;
    }
    assert!(
        slowest < Duration::from_millis(100),
        "a frame waited: {slowest:?}"
    );
    let mut reference = in_process_of(&saturation(), None);
    let expected: Vec<f32> = input
        .chunks(DELAY * CHANNELS)
        .flat_map(|chunk| call(&mut reference.plugin, chunk))
        .collect();
    assert_shifted(&input, &expected, &got, DELAY, |t| t < DELAY);
    // Awake again, it answers.
    assert!(gui(&mut loaded).save_state().is_some());
}
