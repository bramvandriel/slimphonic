// The only C++ in the app: a C face over plain ableton::Link (never LinkAudio). Every entry is
// extern "C" and noexcept and catches everything, because an exception unwinding into Rust
// aborts the process. The struct layouts mirror `ffi.rs`; change both together.
#include <ableton/Link.hpp>

#include <chrono>
#include <cstdint>

namespace
{
using Micros = std::chrono::microseconds;

enum RequestFlags : uint32_t
{
  kSetTempo = 1,
  kAlignBeat = 2,
  kSetPlaying = 4,
};

struct Request
{
  uint32_t flags;       // RequestFlags
  uint32_t playing;     // with kSetPlaying: 1 start, 0 stop
  double quantum;       // beats per phase cycle
  double tempo_bpm;     // with kSetTempo
  double beat;          // with kAlignBeat: the beat to land on at the evaluated time
  int64_t latency_us;   // added to Link's now: the instant everything is evaluated at
};

struct Stamp
{
  int64_t link_now_us;  // Link's clock when the call read it
  int64_t at_us;        // link_now_us + latency_us: the instant the values below are for
  double tempo_bpm;
  double beat;
  double phase;
  int64_t play_time_us; // when the transport state last changed (Link's time)
  uint32_t playing;
  uint32_t _pad;
  uint64_t num_peers;
};

constexpr int kOk = 0;
constexpr int kError = -1;

// The three operations a request may ask for and the readings, on any session state; the audio
// and application tick differ only in which capture/commit pair surrounds this.
template <typename State>
void apply(State& state, const Request& req, Micros at, Stamp& out)
{
  if (req.flags & kSetTempo)
    state.setTempo(req.tempo_bpm, at);
  if (req.flags & kAlignBeat)
    state.requestBeatAtTime(req.beat, at, req.quantum);
  if (req.flags & kSetPlaying)
    state.setIsPlaying(req.playing != 0, at);
  out.tempo_bpm = state.tempo();
  out.beat = state.beatAtTime(at, req.quantum);
  out.phase = state.phaseAtTime(at, req.quantum);
  out.play_time_us = state.timeForIsPlaying().count();
  out.playing = state.isPlaying() ? 1 : 0;
}
} // namespace

extern "C"
{
  void* slim_link_create(double bpm) noexcept
  {
    try
    {
      return new ableton::Link(bpm);
    }
    catch (...)
    {
      return nullptr;
    }
  }

  void slim_link_destroy(void* link) noexcept
  {
    try
    {
      delete static_cast<ableton::Link*>(link);
    }
    catch (...)
    {
    }
  }

  int slim_link_enable(void* link, int on) noexcept
  {
    try
    {
      static_cast<ableton::Link*>(link)->enable(on != 0);
      return kOk;
    }
    catch (...)
    {
      return kError;
    }
  }

  int slim_link_set_start_stop_sync(void* link, int on) noexcept
  {
    try
    {
      static_cast<ableton::Link*>(link)->enableStartStopSync(on != 0);
      return kOk;
    }
    catch (...)
    {
      return kError;
    }
  }

  int64_t slim_link_num_peers(void* link) noexcept
  {
    try
    {
      return static_cast<int64_t>(static_cast<ableton::Link*>(link)->numPeers());
    }
    catch (...)
    {
      return -1;
    }
  }

  // Audio thread, at most once per callback and never beside another tick: capture and commit
  // are lock-free, nothing here allocates or locks, and the commit happens only when the
  // request changed something.
  int slim_link_audio_tick(void* link, const Request* req, Stamp* out) noexcept
  {
    try
    {
      auto& l = *static_cast<ableton::Link*>(link);
      const Micros now = l.clock().micros();
      out->link_now_us = now.count();
      out->at_us = (now + Micros(req->latency_us)).count();
      auto state = l.captureAudioSessionState();
      apply(state, *req, now + Micros(req->latency_us), *out);
      if (req->flags != 0)
        l.commitAudioSessionState(state);
      out->num_peers = l.numPeers();
      return kOk;
    }
    catch (...)
    {
      return kError;
    }
  }

  // GUI thread, only while no audio callback runs: the same through the application pair.
  int slim_link_app_tick(void* link, const Request* req, Stamp* out) noexcept
  {
    try
    {
      auto& l = *static_cast<ableton::Link*>(link);
      const Micros now = l.clock().micros();
      out->link_now_us = now.count();
      out->at_us = (now + Micros(req->latency_us)).count();
      auto state = l.captureAppSessionState();
      apply(state, *req, now + Micros(req->latency_us), *out);
      if (req->flags != 0)
        l.commitAppSessionState(state);
      out->num_peers = l.numPeers();
      return kOk;
    }
    catch (...)
    {
      return kError;
    }
  }

  // Proves the catch: throws inside the try and returns the error code. Declared to Rust only
  // in test builds.
  int slim_link_test_throw() noexcept
  {
    try
    {
      throw 1;
    }
    catch (...)
    {
      return kError;
    }
  }
}
