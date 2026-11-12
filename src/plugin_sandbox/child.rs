//! The plugin host child's side: map the block the app sent, answer "ready", run the job loop
//! on an audio thread, and serve the app's requests (`link.rs`) on the main thread until the
//! app's end of the socket closes. A job runs the hosted effect's `process` on its frames; with
//! nothing hosted yet it is an echo with a set spin (the benchmark's stand-in).

use super::link::{self, ControlSpec, Load, Loaded, Reply, Request};
use super::wire::{Block, Job, Wire, CHANNELS, JOB_RESET};
use crate::effects::{Effect, EffectControl, MAX_BLOCK_FRAMES};
use crate::lock::AudioMutex;
use crate::platform::channel::Channel;
use crate::platform::shm::SharedMemory;
use crate::plugin_gui::NativeGui;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

/// How long the loop sleeps when nothing rings; a wake-up lost to anything unforeseen costs at
/// most this.
const IDLE_WAIT: Duration = Duration::from_millis(100);

/// The audio half the job loop runs.
struct Hosted {
    effect: Box<dyn Effect>,
    sample_rate: u32,
    /// The most frames one `process` call gets.
    max_frames: usize,
}

/// What the main thread keeps of the hosted plugin: its main-thread half and controls live as
/// long as the child.
struct Kept {
    _native_gui: Option<Box<dyn NativeGui>>,
    _controls: Vec<EffectControl>,
}

/// The child's whole life; the exit code for `main`.
pub(super) fn run(config: &serde_json::Value) -> i32 {
    let parent = config["parent"].as_u64().unwrap_or(0) as u32;
    let memory_len = config["memory_len"].as_u64().unwrap_or(0) as usize;
    if !crate::platform::process::die_with_parent(parent) {
        return 1;
    }
    let mut channel = Channel::from_stdin();
    let Ok((_, fd)) = channel.recv_fd() else {
        return 2;
    };
    let wire = match SharedMemory::from_fd(fd, memory_len).and_then(Wire::new) {
        Ok(wire) => wire,
        Err(error) => {
            eprintln!("sandbox child: cannot map the shared block: {error}");
            return 3;
        }
    };
    let audio_half = Arc::new(AudioMutex::new(None));
    let for_audio = audio_half.clone();
    let spawned = std::thread::Builder::new()
        .name("sandbox-audio".to_string())
        .spawn(move || {
            crate::rt_priority::enable_flush_denormals();
            crate::lock::as_audio_thread(|| job_loop(&wire, &for_audio))
        });
    if spawned.is_err() || channel.write_all(b"R").is_err() {
        return 4;
    }
    let mut kept = None;
    // The app closing its end (or dying) is the only way to be asked to leave.
    while let Ok(request) = link::recv::<Request>(&mut channel) {
        let reply = match request {
            Request::Instantiate(load) => {
                Reply::Instantiated(instantiate(load, &audio_half, &mut kept))
            }
        };
        if link::send(&mut channel, &reply).is_err() {
            break;
        }
    }
    0
}

/// Loads the effect on this (main) thread, as the app does in-process, and hands its audio half
/// to the job loop.
fn instantiate(
    load: Load,
    audio_half: &AudioMutex<Option<Hosted>>,
    kept: &mut Option<Kept>,
) -> Result<Loaded, String> {
    if kept.is_some() {
        return Err("this plugin host already hosts a plugin".to_string());
    }
    if load.channels as usize != CHANNELS {
        return Err(format!("the sandbox carries {CHANNELS} channels"));
    }
    let state = load.state.and_then(|bytes| load.source.decode_state(bytes));
    let mut loaded =
        load.source
            .instantiate_effect(&load.display_name, load.sample_rate, state.as_ref())?;
    let latency = loaded
        .native_gui
        .as_mut()
        .map_or(0, |gui| gui.query_latency());
    let controls = loaded.controls.iter().map(ControlSpec::of).collect();
    *audio_half.lock_structural() = Some(Hosted {
        effect: loaded.plugin,
        sample_rate: load.sample_rate,
        max_frames: (load.max_frames as usize).clamp(1, MAX_BLOCK_FRAMES),
    });
    *kept = Some(Kept {
        _native_gui: loaded.native_gui,
        _controls: loaded.controls,
    });
    Ok(Loaded {
        controls,
        latency,
        state_refused: loaded.state_refused,
    })
}

/// Runs jobs as they are posted, sleeping on the doorbell between them. Reading the ring count
/// before looking for work is what makes a post made in between wake the wait at once.
fn job_loop(block: &Block, audio_half: &AudioMutex<Option<Hosted>>) {
    let mut scratch = vec![0.0f32; MAX_BLOCK_FRAMES * CHANNELS];
    loop {
        let seen = block.bell.value();
        while let Some(job) = block.next_job() {
            // Only a load holds the lock, and the app posts nothing before its reply.
            let mut guard = audio_half.try_lock_audio().ok();
            match guard.as_deref_mut().and_then(Option::as_mut) {
                Some(hosted) => hosted.run(block, &job, &mut scratch),
                None => {
                    in_pieces(block, &job, &mut scratch, |_| {});
                    spin_for(job.spin_ns);
                }
            }
            drop(guard);
            block.finish(&job);
        }
        block.bell.wait(seen, IDLE_WAIT);
    }
}

impl Hosted {
    fn run(&mut self, block: &Block, job: &Job, scratch: &mut [f32]) {
        if job.flags & JOB_RESET != 0 {
            self.effect.reset();
        }
        let piece = &mut scratch[..self.max_frames * CHANNELS];
        in_pieces(block, job, piece, |samples| {
            self.effect.process(samples, CHANNELS, self.sample_rate);
        });
    }
}

/// Passes `job`'s frames from the input ring through `f` to the output ring, as many at a time
/// as `scratch` holds.
fn in_pieces(block: &Block, job: &Job, scratch: &mut [f32], mut f: impl FnMut(&mut [f32])) {
    let piece = scratch.len() / CHANNELS;
    let mut start = job.start;
    let end = job.start + u64::from(job.frames);
    while start < end {
        let frames = piece.min((end - start) as usize);
        let samples = &mut scratch[..frames * CHANNELS];
        block.read_input(start, samples);
        f(samples);
        block.write_output(start, samples);
        start += frames as u64;
    }
}

/// Busy-waits `ns`, standing in for a plugin's processing time.
pub(super) fn spin_for(ns: u32) {
    let until = crate::platform::clock::now_ns() + u64::from(ns);
    while crate::platform::clock::now_ns() < until {
        std::hint::spin_loop();
    }
}
