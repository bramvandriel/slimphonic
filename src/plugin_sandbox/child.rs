//! The plugin host child's side: map the block the app sent, answer "ready", run the job loop
//! on an audio thread and leave when the app's end of the socket closes. Today a job is an
//! echo with a set spin; a hosted plugin replaces it.

use super::wire::{Block, Wire};
use crate::platform::channel::Channel;
use crate::platform::shm::SharedMemory;
use std::io::{Read, Write};
use std::time::Duration;

/// How long the loop sleeps when nothing rings; a wake-up lost to anything unforeseen costs at
/// most this.
const IDLE_WAIT: Duration = Duration::from_millis(100);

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
    let spawned = std::thread::Builder::new()
        .name("sandbox-audio".to_string())
        .spawn(move || {
            crate::rt_priority::enable_flush_denormals();
            crate::lock::as_audio_thread(|| job_loop(&wire))
        });
    if spawned.is_err() || channel.write_all(b"R").is_err() {
        return 4;
    }
    // The app closing its end (or dying) is the only way to be asked to leave.
    let mut byte = [0u8];
    while matches!(channel.read(&mut byte), Ok(n) if n > 0) {}
    0
}

/// Runs jobs as they are posted, sleeping on the doorbell between them. Reading the ring count
/// before looking for work is what makes a post made in between wake the wait at once.
fn job_loop(block: &Block) {
    loop {
        let seen = block.bell.value();
        while let Some(job) = block.next_job() {
            block.echo(&job);
            spin_for(job.spin_ns);
            block.finish(&job);
        }
        block.bell.wait(seen, IDLE_WAIT);
    }
}

/// Busy-waits `ns`, standing in for a plugin's processing time.
pub(super) fn spin_for(ns: u32) {
    let until = crate::platform::clock::now_ns() + u64::from(ns);
    while crate::platform::clock::now_ns() < until {
        std::hint::spin_loop();
    }
}
