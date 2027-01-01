//! The audio-thread side of the derive worker: which build `process` renders with now, asking
//! the worker for the next one at block end, and installing a finished one at block start
//! (voices keep their musical place). Owns no build work (`derive`).

use crate::derive::{quantize_cutoff_down, DeriveRequest, Derived, RATIO_ONE};

/// How long an offline render waits for one build.
pub(crate) const OFFLINE_BUILD_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
use crate::params::Params;
use crate::{AudioState, Shared};
use resampling::{anti_alias_cutoff_hz, InterpolationQuality};
use sample_asset::{LoopedSampleSource, SampleEdits, SLICE_FADE_OUT_SECS};
use std::sync::TryLockError;
#[cfg(test)]
use {crate::derive::INSTALLED_BUILDS, std::sync::atomic::Ordering};

impl AudioState {
    /// What `process` renders with now: the edit toggles, the band-limit
    /// cutoff, the stretch ratio, whether it keeps onsets and whether it carries the mirror.
    pub(crate) fn current_key(&self) -> (SampleEdits, Option<f32>, u32, bool, bool, Option<i32>) {
        match &self.derived {
            Some(d) => (
                d.request.toggles,
                d.band.as_ref().map(|b| b.cutoff_hz),
                d.request.ratio_q,
                d.request.keep_onsets,
                d.mirrored(),
                d.request.tune_cents,
            ),
            None => (self.asset.edits(), None, RATIO_ONE, false, false, None),
        }
    }

    /// Whether what `process` renders with now is what `want` asks for.
    fn renders(&self, want: &DeriveRequest) -> bool {
        self.current_key()
            == (
                want.toggles,
                want.cutoff_hz,
                want.ratio_q,
                want.keep_onsets,
                want.slicer_mode,
                want.tune_cents,
            )
    }

    /// Whether the installed build carries the mirror.
    pub(crate) fn has_mirror(&self) -> bool {
        self.derived.as_ref().is_some_and(|d| d.mirrored())
    }

    /// Back in Playback mode, a build without the mirror waits while a slice voice still
    /// plays in the mirror (each has been fading since the Mode change; one that is not gets
    /// the slice fade-out), so no voice reads past the new asset: the old build is retired
    /// only once they are gone.
    fn mirror_still_playing(&mut self) -> bool {
        let (Some(installed), Some(wanted)) = (&self.derived, self.requested) else {
            return false;
        };
        if !installed.mirrored() || wanted.slicer_mode {
            return false;
        }
        let from = installed.sample_frames as f64;
        let frames = self.fade_frames(SLICE_FADE_OUT_SECS);
        self.voice_pool.fade_out_ends_from(from, frames)
    }

    /// The stretch ratio the params and the song tempo call for, in
    /// 1/1024ths: the sample's tempo over the song's, so a sample made at
    /// a slower tempo than the song plays shorter.
    pub(crate) fn wanted_ratio_q(&self, params: &Params) -> u32 {
        match self.song_tempo {
            Some(song) if params.stretch.get() >= 0.5 => {
                let ratio = params.sample_tempo.get() as f64 / song;
                (stretch::bounded_ratio(ratio) * RATIO_ONE as f64).round() as u32
            }
            _ => RATIO_ONE,
        }
    }
}

impl Shared {
    /// Audio thread, at block start: installs a finished build if it is
    /// the one last asked for, for the installed asset; otherwise hands it
    /// straight back, unused. No allocation, no free.
    pub(crate) fn install_derived(&self, audio: &mut AudioState) {
        if audio.mirror_still_playing() {
            return;
        }
        let results = &self.derive.results;
        // Offline, the wait comes first: it retires a stale build itself, so whether a block
        // waits never depends on what the worker had left in the slot.
        let Some(new) = self.offline_build(audio).or_else(|| results.take()) else {
            return;
        };
        if new.request.generation == audio.asset_generation && Some(new.request) == audio.requested
        {
            audio.requested = None;
            #[cfg(test)]
            {
                INSTALLED_BUILDS.fetch_add(1, Ordering::Relaxed);
                audio.installed_builds += 1;
            }
            // A voice already sounding keeps its musical place in the new
            // length: old frame to unstretched frame to new frame. A voice in the mirror
            // (only ever onto a build with one, see `mirror_still_playing`) keeps its place
            // there: frame f is the sample's 2L - f.
            let old_map = audio.derived.as_ref().and_then(|d| d.map.as_ref());
            let (old_len, new_len) = (audio.sample_frames() as f64, new.sample_frames as f64);
            if old_len != new_len || old_map != new.map.as_ref() {
                let new_map = new.map.as_ref();
                let old_mirror = audio.has_mirror();
                let loop_settings = audio.loop_settings(&self.params);
                let looped = LoopedSampleSource {
                    asset: audio.derived.as_ref().map_or(&*audio.asset, |d| &d.asset),
                    channel: 0,
                    loop_settings,
                };
                audio.voice_pool.retime(
                    |raw, anchor| looped.wrapped_index(raw.round() as i64, anchor) as f64,
                    |frame, here| {
                        let forward = |frame: f64| {
                            let unstretched = old_map.map_or(frame, |m| m.unmap_frame(frame));
                            new_map.map_or(unstretched, |m| m.map_frame(unstretched))
                        };
                        if old_mirror && here >= old_len {
                            2.0 * new_len - forward(2.0 * old_len - frame)
                        } else {
                            forward(frame)
                        }
                    },
                );
            }
            // A build that carries Step and Fine takes them off the voices' own ratio, and one
            // that does not gives them back (`tuned_ratio`), or they would count twice or not at all.
            let old_tune = audio.derived.as_ref().and_then(|d| d.request.tune_cents);
            let new_tune = new.request.tune_cents;
            if old_tune.is_some() != new_tune.is_some() {
                let cents = old_tune.unwrap_or(0) - new_tune.unwrap_or(0);
                audio.voice_pool.retune((cents as f32 / 1200.0).exp2());
            }
            if let Some(old) = audio.derived.replace(new) {
                results.retire(old);
            }
        } else {
            results.retire(new);
        }
        // The worker frees what was retired now, not at its next build: a mirror is large.
        if let Some(worker) = self.worker_thread.get() {
            worker.unpark();
        }
    }

    /// An offline render (Export) waits here for the build it asked for, so the switch from the
    /// raw sample to the band-limited copy falls on the same block every time, not on whichever
    /// the worker happens to finish in. A build made for an older request is handed back and
    /// the wait goes on. It ends early when a sample swap is pending (which drops the request),
    /// when the worker reports the build failed and, on a worker that answers nothing in
    /// `offline_wait`, for good: the request is remembered as given up on, so only one block pays the bound. Only a build asked for
    /// after the mode went offline is waited for, so a live block never sleeps.
    fn offline_build(&self, audio: &mut AudioState) -> Option<Box<Derived>> {
        let wanted = audio.requested.filter(|w| {
            w.generation == audio.asset_generation
                && audio.requested_offline
                && audio.gave_up != Some(*w)
        })?;
        if !self.render.is_offline() {
            return None;
        }
        let deadline = std::time::Instant::now() + audio.offline_wait;
        while std::time::Instant::now() < deadline {
            if self.swap.has_offer() {
                return None;
            }
            // The worker's build of this request panicked: nothing is coming.
            if self
                .derive
                .failed
                .try_lock()
                .is_ok_and(|f| *f == Some(wanted))
            {
                audio.gave_up = Some(wanted);
                return None;
            }
            match self.derive.results.take() {
                Some(new) if new.request == wanted => return Some(new),
                Some(old) => self.derive.results.retire(old),
                None => {
                    #[cfg(test)]
                    {
                        audio.wait_sleeps += 1;
                    }
                    std::thread::sleep(std::time::Duration::from_micros(200));
                }
            }
        }
        audio.gave_up = Some(wanted);
        None
    }

    /// Audio thread, offline only, after a note event: asks for the build the new note needs
    /// and waits for it right here (`install_derived`), so the note's first frame already
    /// plays the band-limited copy and the render is the same at any block size. Voices
    /// sounding switch copies at this frame, a hard switch between two copies of one sample
    /// at the same position: the switch the live path makes whenever the worker is done, and
    /// the block-start one made. Live: nothing at all. Returns whether a build was installed
    /// (the caller's cached render settings are stale then). A busy request slot, a worker
    /// that gave up or one that failed leaves it to the block end and the next block start,
    /// as before.
    pub(crate) fn offline_derive_at_event(
        &self,
        audio: &mut AudioState,
        quality: InterpolationQuality,
    ) -> bool {
        if !self.render.is_offline() {
            return false;
        }
        self.request_derive(audio, quality);
        let asked = audio.requested.is_some();
        if asked {
            self.install_derived(audio);
        }
        asked && audio.requested.is_none()
    }

    /// The build the params and the song tempo now call for.
    fn wanted(&self, audio: &AudioState, cutoff_hz: Option<f32>) -> DeriveRequest {
        let ratio_q = audio.wanted_ratio_q(&self.params);
        let tune_cents = (audio.song_tempo.is_some() && self.params.stretch.get() >= 0.5)
            .then(|| self.params.tune_cents());
        let stretching = ratio_q != RATIO_ONE || tune_cents.is_some_and(|c| c != 0);
        DeriveRequest {
            generation: audio.asset_generation,
            toggles: self.params.edit_toggles(),
            cutoff_hz,
            ratio_q,
            keep_onsets: stretching && self.params.keep_onsets.get() >= 0.5,
            tune_cents,
            slicer_mode: self.params.slicer_mode(),
        }
    }

    /// Audio thread, at `reset`: retires an installed build the params no longer call for. A
    /// voice struck on it would be moved, and faded in, when the right one lands, which no
    /// fresh instance does. A build that still fits stays, so Stop never loses a stretch. Stop
    /// during an automated tempo, or just after a knob move, drops a nearly right stretch too, so
    /// the next note may start unstretched until the new build lands. While the worker has yet
    /// to free the build retired last, there is no room for another, and this one stays.
    pub(crate) fn drop_stale_build(&self, audio: &mut AudioState) {
        let want = self.wanted(audio, audio.current_key().1);
        if audio.derived.is_none() || audio.renders(&want) || !self.derive.results.can_retire() {
            return;
        }
        if let Some(old) = audio.derived.take() {
            self.derive.results.retire(old);
        }
        if let Some(worker) = self.worker_thread.get() {
            worker.unpark();
        }
    }

    /// Audio thread, at block end: asks the worker for the edit toggles
    /// the params now set and, on the cubic path above the root pitch, the
    /// band-limit cutoff the fastest voice needs, unless that is already
    /// installed or asked for. A cutoff no longer needed is kept, so notes
    /// stopping don't trigger a rebuild. A busy request slot retries next
    /// block.
    pub(crate) fn request_derive(&self, audio: &mut AudioState, quality: InterpolationQuality) {
        let have_cutoff = audio.current_key().1;
        let needed_cutoff = if quality == InterpolationQuality::Cubic {
            audio
                .voice_pool
                .max_active_playback_ratio()
                .filter(|&ratio| ratio > 1.0)
                .map(|ratio| {
                    quantize_cutoff_down(anti_alias_cutoff_hz(ratio, audio.sample_rate as f32))
                })
        } else {
            None
        };
        let want = self.wanted(audio, needed_cutoff.or(have_cutoff));
        if audio.renders(&want) {
            // Already rendering it; a build still in flight is now stale.
            audio.requested = None;
            audio.gave_up = None;
            return;
        }
        if audio.requested == Some(want) {
            return;
        }
        // Offline the slot is waited for (the worker holds it a moment): a missed try would
        // move the request to the next block, and the render would depend on the worker's timing.
        let mut slot = match self.derive.request.try_lock() {
            Ok(slot) => slot,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) if self.render.is_offline() => {
                crate::derive::lock(&self.derive.request)
            }
            Err(TryLockError::WouldBlock) => return,
        };
        *slot = Some(want);
        drop(slot);
        audio.requested = Some(want);
        audio.requested_offline = self.render.is_offline();
        audio.gave_up = None;
        if let Some(worker) = self.worker_thread.get() {
            worker.unpark();
        }
    }
}
