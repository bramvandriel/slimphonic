//! The Meter Bridge's own tests: the output is the main input, its ports, and that nothing
//! else is offered. The shared `clap_test_host` checks follow.

use super::*;
use clap_test_host::TestPlugin;

const FRAMES: usize = 512;

/// Noise with denormals, zeros of both signs and full-scale values mixed in (never NaN).
fn audio(seed: u32) -> Vec<f32> {
    let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    (0..FRAMES)
        .map(|i| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            match i % 9 {
                0 => f32::from_bits(state & 0x007f_ffff),
                1 => -f32::from_bits(state & 0x007f_ffff),
                2 => -0.0,
                3 => f32::MAX.copysign(if state & 1 == 0 { 1.0 } else { -1.0 }),
                _ => (state >> 8) as f32 / (1 << 23) as f32 - 1.0,
            }
        })
        .collect()
}

unsafe extern "C" fn no_events(_: *const ClapInputEvents) -> u32 {
    0
}
unsafe extern "C" fn no_event(_: *const ClapInputEvents, _: u32) -> *const ClapEventHeader {
    std::ptr::null()
}
unsafe extern "C" fn drop_event(_: *const ClapOutputEvents, _: *const ClapEventHeader) -> bool {
    true
}

fn buffer(channels: &mut [*mut f32]) -> ClapAudioBuffer {
    ClapAudioBuffer {
        data32: channels.as_mut_ptr(),
        data64: std::ptr::null_mut(),
        channel_count: channels.len() as u32,
        latency: 0,
        constant_mask: 0,
    }
}

/// One block through the plugin's `process`, with `inputs` as its input ports (none, main only,
/// or main and "Compare with") and `out` as the output channels, which may be the main
/// input's own buffers.
fn run(plugin: &TestPlugin, inputs: &mut [[*mut f32; 2]], out: &mut [*mut f32; 2]) -> i32 {
    let buffers: Vec<ClapAudioBuffer> = inputs.iter_mut().map(|c| buffer(c)).collect();
    let mut output = buffer(out);
    let in_events = ClapInputEvents {
        ctx: std::ptr::null_mut(),
        size: no_events,
        get: no_event,
    };
    let out_events = ClapOutputEvents {
        ctx: std::ptr::null_mut(),
        try_push: drop_event,
    };
    let process = ClapProcess {
        steady_time: -1,
        frames_count: FRAMES as u32,
        transport: std::ptr::null(),
        audio_inputs: buffers.as_ptr(),
        audio_outputs: &mut output,
        audio_inputs_count: buffers.len() as u32,
        audio_outputs_count: 1,
        in_events: &in_events,
        out_events: &out_events,
    };
    unsafe { ((*plugin.ptr()).process)(plugin.ptr(), &process) }
}

fn bits(samples: &[f32]) -> Vec<u32> {
    samples.iter().map(|s| s.to_bits()).collect()
}

#[test]
fn the_output_is_the_main_input_bit_for_bit_with_and_without_a_second_input() {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let (main_l, main_r) = (audio(1), audio(2));
    let (mut other_l, mut other_r) = (audio(3), audio(4));
    let (mut silent_l, mut silent_r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    // Second input: other audio, silence, absent; each with separate and with in-place buffers.
    for second in 0..3 {
        for in_place in [false, true] {
            let (mut in_l, mut in_r) = (main_l.clone(), main_r.clone());
            let (mut out_l, mut out_r) = (vec![9.0f32; FRAMES], vec![9.0f32; FRAMES]);
            let main = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
            let mut inputs = vec![main];
            match second {
                0 => inputs.push([other_l.as_mut_ptr(), other_r.as_mut_ptr()]),
                1 => inputs.push([silent_l.as_mut_ptr(), silent_r.as_mut_ptr()]),
                _ => {}
            }
            let mut out = if in_place {
                main
            } else {
                [out_l.as_mut_ptr(), out_r.as_mut_ptr()]
            };
            assert_eq!(run(&plugin, &mut inputs, &mut out), CLAP_PROCESS_CONTINUE);
            let (got_l, got_r) = if in_place {
                (&in_l, &in_r)
            } else {
                (&out_l, &out_r)
            };
            let case = format!("second input {second}, in place {in_place}");
            assert_eq!(bits(got_l), bits(&main_l), "left, {case}");
            assert_eq!(bits(got_r), bits(&main_r), "right, {case}");
        }
    }
}

#[test]
fn it_declares_two_stereo_inputs_and_one_stereo_output_and_the_second_is_a_sidechain_port() {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let ports = unsafe { plugin.extension::<ClapPluginAudioPorts>(CLAP_EXT_AUDIO_PORTS) }
        .expect("clap.audio-ports");
    let info = |index, is_input| unsafe {
        let mut info = std::mem::zeroed::<ClapAudioPortInfo>();
        assert!((ports.get)(plugin.ptr(), index, is_input, &mut info));
        info
    };
    unsafe {
        assert_eq!((ports.count)(plugin.ptr(), true), 2);
        assert_eq!((ports.count)(plugin.ptr(), false), 1);
        for (index, is_input) in [(0, true), (1, true), (0, false)] {
            let info = info(index, is_input);
            assert_eq!(info.channel_count, 2);
            assert_eq!(CStr::from_ptr(info.port_type), c"stereo");
        }
        assert_eq!(info(0, true).flags, CLAP_AUDIO_PORT_IS_MAIN);
        assert_eq!(info(0, false).flags, CLAP_AUDIO_PORT_IS_MAIN);
        // Not the main port, as the Gate's sidechain: the host's picker keys on exactly that.
        assert_eq!(info(1, true).flags, 0);
        let mut none = std::mem::zeroed::<ClapAudioPortInfo>();
        assert!(!(ports.get)(plugin.ptr(), 1, false, &mut none));
        assert!(!(ports.get)(plugin.ptr(), 2, true, &mut none));
    }
}

#[test]
fn it_reports_no_latency_no_parameters_and_no_state() {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(matches!(plugin.latency(), None | Some(0)));
    assert!(plugin.params().is_empty());
    assert_eq!(plugin.save(), None);
}

#[test]
fn a_reset_renders_as_a_fresh_instance() {
    let new = || TestPlugin::new(&clap_entry, PLUGIN_ID);
    clap_test_host::assert_reset_renders_as_fresh(new, PLUGIN_ID, false);
}

#[test]
fn the_output_does_not_depend_on_the_block_size() {
    let new = || TestPlugin::new(&clap_entry, PLUGIN_ID);
    clap_test_host::assert_block_size_independent(new, PLUGIN_ID, false);
}

#[test]
fn process_allocates_nothing() {
    clap_test_host::assert_process_never_allocates(&clap_entry, PLUGIN_ID, false);
}

#[test]
fn process_runs_safely_beside_the_main_thread() {
    clap_test_host::process_while_loading_states(
        &clap_entry,
        PLUGIN_ID,
        false,
        std::time::Duration::from_millis(300),
    );
}

#[test]
fn a_missing_main_input_gives_silence() {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let (mut out_l, mut out_r) = (vec![1.0f32; FRAMES], vec![1.0f32; FRAMES]);
    let mut out = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
    assert_eq!(run(&plugin, &mut [], &mut out), CLAP_PROCESS_CONTINUE);
    assert!(out_l.iter().chain(&out_r).all(|&s| s == 0.0));
}
