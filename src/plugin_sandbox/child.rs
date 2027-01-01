//! The plugin host child's side: map the block the app sent, answer "ready", run the job loop
//! on an audio thread, and serve the app's requests (`link.rs`) on the main thread until the
//! app's end of the socket closes. A job writes the app's parameter values into the hosted
//! plugin's controls and replays what it was handed in the app on its frames: an effect's
//! `set_transport`, `set_notes` and `process_with_sidechain`, an instrument's note and
//! controller calls and `render`. The notes the plugin sends go back through the block, stamped
//! with their frame: an effect's from its `take_notes` after each call (a CLAP note output, a
//! VST3 MIDI effect's event output), an instrument's from its readouts' note sink. With nothing hosted yet a job is an echo with a set spin (the benchmark's
//! stand-in). Between requests the main thread runs the plugin's main-thread chores, as the
//! app's per-frame pass does in-process (restarts included), reports what the plugin moved on
//! its own back through the block, and publishes there what the app reads every frame: the
//! latency, the ports and each restart's report (`ChildFacts`). After each job the plugin's
//! readouts go back stamped with the job's last frame. The plugin's window is made, parented
//! into the app's companion window and sized here on the app's requests, and pumped (its timers,
//! its fds) as the app's wrapper pumps it in-process; a size it asks for and its closing go to
//! the app unasked. On Windows it sits in a desktop window of the child's own (`EditorWindow`)
//! instead, and the DAW's keys pressed there go to the app unasked too.

use super::link::{
    self, ControlSpec, GuiCall, GuiCreated, Load, Loaded, PluginKind, Reply, Request,
};
use super::wire::{
    Block, ChildFacts, Job, Wire, WireEdit, WireReadouts, CHANNELS, EDIT_CONTROLS,
    EDIT_GESTURE_BEGIN, EDIT_GESTURE_END, EDIT_VALUE, JOB_DISCONTINUITY, JOB_FLUSH_ONLY, JOB_NOTES,
    JOB_RESET, JOB_SIDECHAIN, JOB_TRANSPORT, PARAM_GESTURE_BEGIN, PARAM_GESTURE_END, PARAM_HEARD,
    PARAM_VALUE,
};
use crate::atomic_value::AtomicF32;
use crate::clap_host::ClapNoteNameEntry;
use crate::effects::{Effect, EffectControl, MAX_BLOCK_FRAMES};
use crate::embedded_gui::{EditorWindow, RoutedKeys};
use crate::instrument::Instrument;
use crate::lock::AudioMutex;
use crate::note_input::NOTE_EVENT_ROOM;
use crate::note_log::{NoteList, TapEvent};
use crate::param_mirror::gesture_edges;
use crate::platform::{channel::Channel, gui_thread, rt};
use crate::plugin_gui::NativeGui;
use crate::plugin_readouts::{PluginReadouts, ATTENTION_RESTART};
use crate::plugin_sleep::HeldNotes;
use crate::plugin_source::{Instantiated, PluginSource, SavedPluginState};
use std::io::Write;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long the loop sleeps when nothing rings; a wake-up lost to anything unforeseen costs at
/// most this.
const IDLE_WAIT: Duration = Duration::from_millis(100);

/// How often the main thread runs the plugin's chores and reports its edits when no request
/// comes: about the app's frame rate.
const TICK: Duration = Duration::from_millis(20);

/// The loop's tick while the plugin's window shows: its timers' shortest period, so they fire
/// on time and its fds are serviced as often as the app's fd waker wakes an in-process one.
const GUI_TICK: Duration = crate::plugin_run_loop::MIN_TIMER_PERIOD;

/// How often a hidden window is pumped, as the wrapper's Generic tab services an in-process
/// one (`HIDDEN_GUI_SERVICE_INTERVAL`).
const HIDDEN_GUI_PUMP: Duration = Duration::from_millis(250);

/// Reads of params the plugin reported changing, per tick (the app's
/// `PARAM_POLL_DIRTY_BUDGET`).
const DIRTY_READS_PER_TICK: usize = 256;

/// Tries at the hosted plugin's lock before a job waiting for it yields its core.
const LOCK_SPINS: u32 = 1000;

/// How long a save waits for the jobs posted before it.
const SAVE_WAIT: Duration = Duration::from_secs(1);

/// The audio half the job loop runs, as the request's `PluginKind` loaded it.
enum Plugin {
    Effect(Box<dyn Effect>),
    Instrument(Box<dyn Instrument>),
}

impl Plugin {
    fn reset(&mut self) {
        match self {
            Plugin::Effect(effect) => effect.reset(),
            Plugin::Instrument(instrument) => instrument.reset(),
        }
    }

    fn deliver_pending_params(&mut self) {
        match self {
            Plugin::Effect(effect) => effect.deliver_pending_params(),
            Plugin::Instrument(instrument) => instrument.deliver_pending_params(),
        }
    }
}

struct Hosted {
    plugin: Plugin,
    sample_rate: u32,
    /// The most frames one `process` call gets.
    max_frames: usize,
    controls: Arc<SharedControls>,
    /// The notes the plugin was handed and not yet released, kept as the in-process plugin
    /// keeps them, for a gap to end (`JOB_DISCONTINUITY`).
    held: HeldNotes,
    /// The ring position of the call's first frame, which the notes the plugin sends during it
    /// are stamped from (`PluginReadouts::note_out`, set at the load).
    note_frame: Arc<AtomicU64>,
    /// What the plugin shows the GUI, sent back after each job (`WireReadouts`).
    readouts: Arc<PluginReadouts>,
}

/// The hosted plugin's controls and what the app holds for each as far as the child knows: the
/// job loop writes the app's values in, the main thread reports whatever else moved them (the
/// plugin's own edits).
pub(super) struct SharedControls {
    controls: Vec<EffectControl>,
    /// Per control, the value the app sent last, or the plugin edit reported to it since.
    app_value: Vec<AtomicF32>,
    /// Per control, the `gesture_seq` whose edges the app knows of.
    app_gesture: Vec<AtomicU32>,
    /// The newest job whose values are in the controls: an edit seen after it is tagged with it.
    applied_seq: AtomicU64,
}

/// What the main thread keeps of the hosted plugin: its main-thread half and controls live as
/// long as the child.
struct Kept {
    /// To read a state the app sends back (`PluginSource::decode_state`).
    source: PluginSource,
    native_gui: Option<Box<dyn NativeGui>>,
    /// The window around the plugin's where the app has none for it (`GuiCall::OwnWindow`).
    /// After the plugin, whose window goes first.
    editor: Option<EditorWindow>,
    readouts: Arc<PluginReadouts>,
    controls: Arc<SharedControls>,
    /// The next control the slow sweep reads back.
    sweep: usize,
    /// The plugin re-declared its controls and the app has not been told yet.
    redeclare_owed: bool,
    /// What the app reads of the plugin every frame, as last published.
    facts: ChildFacts,
    /// The plugin's window is shown (`embed`, `show`), so the loop ticks at `GUI_TICK`.
    gui_shown: bool,
    /// When a hidden window was last pumped.
    gui_pumped_at: Instant,
    /// The `state_dirty_epoch` the app was last told of (`changed_state`).
    dirty_told: u64,
}

/// The child's whole life; the exit code for `main`.
pub(super) fn run(config: &serde_json::Value) -> i32 {
    // No song here: a plugin asking for its swing plays straight.
    crate::song_swing::withhold_song_swing();
    let parent = config["parent"].as_u64().unwrap_or(0) as u32;
    let memory_len = config["memory_len"].as_u64().unwrap_or(0) as usize;
    if !crate::platform::process::die_with_parent(parent) {
        return 1;
    }
    gui_thread::prepare();
    let mut channel = Channel::from_stdin();
    let wire = match Wire::receive(&channel, memory_len) {
        Ok(wire) => Arc::new(wire),
        Err(error) => {
            eprintln!("sandbox child: {error}");
            return 3;
        }
    };
    let audio_half = Arc::new(AudioMutex::new(None));
    let for_audio = audio_half.clone();
    let audio_wire = wire.clone();
    // no settings on this thread: the sandbox child's audio loop
    let spawned = std::thread::Builder::new()
        .name("sandbox-audio".to_string())
        .spawn(move || {
            if crate::rt_priority::realtime_disabled().is_none() {
                rt::raise_self_before_handover();
                if cfg!(windows) && !rt::current_thread_is_realtime() {
                    eprintln!("sandbox child: MMCSS refused the audio thread");
                }
            }
            crate::rt_priority::enable_flush_denormals();
            crate::lock::as_audio_thread(|| job_loop(&audio_wire, &for_audio))
        });
    if spawned.is_err() || channel.write_all(b"R").is_err() {
        return 4;
    }
    let mut kept: Option<Kept> = None;
    // The app closing its end (or dying) is the only way to be asked to leave.
    loop {
        let tick = match &kept {
            Some(kept) if kept.gui_shown => GUI_TICK,
            _ => TICK,
        };
        let Ok(readable) = channel.wait_readable(tick) else {
            break;
        };
        gui_thread::drain_messages();
        if readable {
            let Ok((id, request)) = link::recv::<(u64, Request)>(&mut channel) else {
                break;
            };
            let reply = serve(request, &wire, &audio_half, &mut kept);
            if reply.is_some_and(|reply| link::send(&mut channel, &(id, reply)).is_err()) {
                break;
            }
        }
        if let Some(kept) = kept.as_mut() {
            kept.tick(&wire, &audio_half);
            let names = kept.changed_note_names().map(Reply::NoteNames);
            let [resize, closed, keys] = kept.pump_gui();
            let dirty = kept.changed_state().then_some(Reply::StateDirty);
            for unasked in [names, resize, closed, keys, dirty].into_iter().flatten() {
                if link::send(&mut channel, &(link::UNASKED, unasked)).is_err() {
                    return 0;
                }
            }
        }
    }
    0
}

/// Serves one request on the main thread; its reply, `None` for a request the app does not
/// wait for.
fn serve(
    request: Request,
    wire: &Arc<Wire>,
    audio_half: &AudioMutex<Option<Hosted>>,
    kept: &mut Option<Kept>,
) -> Option<Reply> {
    let block: &Wire = wire;
    Some(match request {
        Request::Instantiate(load) => {
            Reply::Instantiated(instantiate(load, wire, audio_half, kept))
        }
        Request::SaveState { after } => {
            // The jobs posted before the request carry every value the app sent.
            block.wait_done(after, SAVE_WAIT);
            let gui = kept.as_mut().and_then(|kept| kept.native_gui.as_mut());
            Reply::State(
                gui.and_then(|gui| gui.save_state())
                    .map(|state| state.encode()),
            )
        }
        Request::RenderOffline(offline) => {
            let mut hard_realtime = false;
            if let Some(kept) = kept.as_mut() {
                if let Some(gui) = kept.native_gui.as_mut() {
                    // No heartbeat: a restart cycle the switch needs runs here, this thread
                    // standing in for the job loop under the audio half's lock.
                    let switch =
                        crate::plugin_host::with_restart_context(audio_half, None, |ctx| {
                            gui.set_render_offline(offline, ctx)
                        });
                    hard_realtime = switch.hard_realtime;
                    kept.facts.latency = gui.query_latency();
                    block.publish_facts(&kept.facts);
                }
                // A plugin that restarts for the new mode does so before the render begins, as
                // Export runs it in-process (`finish_pending_restarts`).
                if kept.readouts.take_attention_bit(ATTENTION_RESTART) {
                    kept.restart(block, audio_half);
                }
            }
            Reply::RenderSwitched { hard_realtime }
        }
        Request::SampleRate(rate) => {
            // The app may ask with its stream running: the structural lock keeps a job out.
            let followed = audio_half.lock_structural().as_mut().is_some_and(|hosted| {
                hosted.sample_rate = rate;
                crate::lock::as_audio_thread(|| match &mut hosted.plugin {
                    Plugin::Effect(effect) => effect.reactivate(rate),
                    Plugin::Instrument(instrument) => instrument.reactivate(rate),
                })
            });
            if let Some(kept) = kept.as_mut() {
                if let Some(gui) = kept.native_gui.as_mut() {
                    kept.facts.latency = gui.query_latency();
                    block.publish_facts(&kept.facts);
                }
            }
            Reply::SampleRateFollowed(followed)
        }
        Request::Controls => Reply::Controls(
            kept.iter()
                .flat_map(|kept| kept.controls.controls.iter().map(ControlSpec::of))
                .collect(),
        ),
        Request::TrackInfo(info) => {
            if let Some(gui) = kept.as_mut().and_then(|kept| kept.native_gui.as_mut()) {
                gui.set_track_info(&info.info());
            }
            return None;
        }
        Request::LoadState { after, state } => {
            // The jobs posted before the request carry values the load is to replace.
            block.wait_done(after, SAVE_WAIT);
            Reply::StateLoaded(kept.as_mut().and_then(|kept| kept.load_state(state)))
        }
        Request::LoadFile { after, path } => {
            block.wait_done(after, SAVE_WAIT);
            match kept.as_mut() {
                Some(kept) => {
                    let (load, values) = kept.load_file(&path);
                    Reply::FileLoaded(load, values)
                }
                None => Reply::FileLoaded(crate::plugin_gui::FileLoad::Unsupported, None),
            }
        }
        Request::ParamText { index, value } => {
            let gui = kept.as_mut().and_then(|kept| kept.native_gui.as_mut());
            Reply::Text(gui.and_then(|gui| gui.param_text(index, value)))
        }
        Request::ValueFromText { index, text } => {
            let gui = kept.as_mut().and_then(|kept| kept.native_gui.as_mut());
            Reply::Value(gui.and_then(|gui| gui.param_value_from_text(index, &text)))
        }
        Request::MaySleep(may_sleep) => {
            if let Some(kept) = kept.as_ref() {
                kept.readouts.set_may_sleep(may_sleep);
            }
            return None;
        }
        Request::Ping => Reply::Pong,
        // Only a loaded plugin's main-thread half asks these.
        Request::Gui(call) => return kept.as_mut()?.serve_gui(call),
        #[cfg(test)]
        Request::SleepMainThread(millis) => {
            std::thread::sleep(Duration::from_millis(millis));
            return None;
        }
        #[cfg(all(test, any(target_os = "linux", windows)))]
        Request::FakeGui(act) => Reply::FakeGui(super::gui_tests::fake_gui(act)),
    })
}

/// Loads the plugin on this (main) thread, as the app does in-process, and hands its audio half
/// to the job loop; the notes it sends go to the block's ring, stamped with their frame.
fn instantiate(
    load: Load,
    wire: &Arc<Wire>,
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
    let (source, name, rate) = (&load.source, &load.display_name, load.sample_rate);
    let loaded = match load.kind {
        PluginKind::Effect => {
            instantiate_effect(source, name, rate, state.as_ref(), load.role)?.map(Plugin::Effect)
        }
        PluginKind::Instrument => source
            .instantiate_instrument(name, rate, state.as_ref(), None)?
            .map(Plugin::Instrument),
    };
    // An effect's notes go back from `take_notes`, after each call (`Hosted::run`).
    let note_frame = match load.kind {
        PluginKind::Effect => Arc::new(AtomicU64::new(0)),
        PluginKind::Instrument => notes_to_app(wire, &loaded.facts.readouts),
    };
    let mut native_gui = loaded.native_gui;
    let facts = ChildFacts::at_load(
        native_gui.as_mut().map_or(0, |gui| gui.query_latency()),
        loaded.facts.has_sidechain_port,
        loaded.facts.has_note_port,
        native_gui.as_mut().is_some_and(|gui| gui.has_note_output()),
    );
    wire.publish_facts(&facts);
    // Without a state to fall back on, the app keeps the one the plugin starts with.
    let start_state = match state {
        Some(_) => None,
        None => native_gui
            .as_mut()
            .and_then(|gui| gui.save_state())
            .map(|state| state.encode()),
    };
    let init_state = native_gui.as_mut().and_then(|gui| gui.init_state());
    let note_names = native_gui
        .as_mut()
        .map(|gui| gui.note_names())
        .unwrap_or_default();
    let specs = loaded.controls.iter().map(ControlSpec::of).collect();
    let controls = Arc::new(SharedControls::new(loaded.controls));
    *audio_half.lock_structural() = Some(Hosted {
        plugin: loaded.plugin,
        sample_rate: load.sample_rate,
        max_frames: (load.max_frames as usize).clamp(1, MAX_BLOCK_FRAMES),
        controls: controls.clone(),
        held: HeldNotes::default(),
        note_frame,
        readouts: loaded.facts.readouts.clone(),
    });
    let readouts = loaded.facts.readouts;
    *kept = Some(Kept {
        source: load.source,
        native_gui,
        editor: None,
        readouts: readouts.clone(),
        controls,
        sweep: 0,
        redeclare_owed: false,
        facts,
        gui_shown: false,
        gui_pumped_at: Instant::now(),
        dirty_told: readouts.state_dirty_epoch(),
    });
    Ok(Loaded {
        controls: specs,
        loads_files: loaded.facts.loads_files,
        state_refused: loaded.state_refused,
        state: start_state,
        init_state,
        note_names,
    })
}

/// `PluginSource::instantiate_effect` in the slot's `role`; tests host the fake CLAP plugin
/// with a window, or as a MIDI effect, in its place.
fn instantiate_effect(
    source: &PluginSource,
    name: &str,
    rate: u32,
    state: Option<&SavedPluginState>,
    role: crate::effects::EffectRole,
) -> Result<Instantiated<Box<dyn Effect>>, String> {
    #[cfg(all(test, any(target_os = "linux", windows)))]
    if let Some(fake) = super::gui_tests::fake_with_gui(source)
        .or_else(|| super::midi_effect_tests::fake_midi_effect(source))
    {
        return Ok(fake);
    }
    source.instantiate_effect(name, rate, state, role)
}

/// Sends the notes the plugin behind `readouts` sends to the app through `wire`, each stamped
/// with its output frame: the returned word, which the job loop sets to each call's first
/// frame, plus the note's offset into the call.
fn notes_to_app(wire: &Arc<Wire>, readouts: &PluginReadouts) -> Arc<AtomicU64> {
    let note_frame = Arc::new(AtomicU64::new(0));
    let (to_app, frame) = (wire.clone(), note_frame.clone());
    readouts.set_note_out(Box::new(move |event| {
        let at = frame.load(Ordering::Relaxed) + u64::from(event.offset_frames);
        to_app.push_note(at, event);
    }));
    note_frame
}

impl Kept {
    /// Puts `bytes` (`SavedPluginState::encode`'s) into the plugin: every control's value after
    /// the load, which the app's controls take from the reply and which are therefore not
    /// reported back as the plugin's edits; `None` when the plugin refused it.
    fn load_state(&mut self, bytes: Vec<u8>) -> Option<Vec<f32>> {
        let state = self.source.decode_state(bytes)?;
        if !self.native_gui.as_mut()?.load_state(&state) {
            return None;
        }
        Some(self.controls.take_as_the_apps())
    }

    /// Hands the plugin the file at `path`: what it made of it, and after a load every
    /// control's value, as `load_state` gives them.
    fn load_file(
        &mut self,
        path: &std::path::Path,
    ) -> (crate::plugin_gui::FileLoad, Option<Vec<f32>>) {
        use crate::plugin_gui::FileLoad;
        let Some(gui) = self.native_gui.as_mut() else {
            return (FileLoad::Unsupported, None);
        };
        let load = gui.load_file(path);
        let values = (load == FileLoad::Loaded).then(|| self.controls.take_as_the_apps());
        (load, values)
    }

    /// The plugin's note names when they changed since they were last read (a state load, the
    /// plugin's own `changed`): the app is sent them unasked.
    fn changed_note_names(&mut self) -> Option<Vec<ClapNoteNameEntry>> {
        let gui = self.native_gui.as_mut()?;
        gui.note_names_changed().then(|| gui.note_names())
    }

    /// Whether the plugin marked its state changed since the app was last told (a count would
    /// add nothing): the app marks its own readouts. A mark made while the host loaded a state
    /// never counted (`while_host_loads_state`), so a load is not reported back.
    fn changed_state(&mut self) -> bool {
        let epoch = self.readouts.state_dirty_epoch();
        std::mem::replace(&mut self.dirty_told, epoch) != epoch
    }

    /// A call on the plugin's window, as the app's wrapper makes it in-process; the reply for one
    /// the app waits for.
    fn serve_gui(&mut self, call: GuiCall) -> Option<Reply> {
        let gui = self.native_gui.as_deref_mut();
        Some(match call {
            GuiCall::Supported => Reply::GuiSupported(gui.is_some_and(|gui| gui.supported())),
            GuiCall::Create(scale) => Reply::GuiCreated(gui.and_then(|gui| created(gui, scale))),
            GuiCall::OwnWindow(title, scale) => {
                let made = gui.and_then(|gui| {
                    let made = created(gui, scale)?;
                    // Asked again when the first answer came too late for the app.
                    if self.editor.is_none() {
                        let editor = EditorWindow::new(&title, made.size, made.can_resize)?;
                        if !gui.embed(editor.window_id()) {
                            gui.destroy();
                            return None;
                        }
                        editor.show(true);
                        self.editor = Some(editor);
                    }
                    Some(made)
                });
                self.gui_shown |= made.is_some();
                Reply::GuiCreated(made)
            }
            GuiCall::KeyGrab(grab) => {
                if let Some(editor) = self.editor.as_mut() {
                    editor.set_key_grab(grab);
                }
                return None;
            }
            GuiCall::Embed(x11_window) => {
                let embedded = gui.is_some_and(|gui| gui.embed(x11_window));
                self.gui_shown |= embedded;
                Reply::GuiEmbedded(embedded)
            }
            GuiCall::SetSize(width, height) => {
                Reply::GuiSize(gui.and_then(|gui| gui.set_size(width, height)))
            }
            GuiCall::Show(show) => {
                if let Some(gui) = gui {
                    if show {
                        gui.show();
                    } else {
                        gui.hide();
                    }
                    self.gui_shown = show && gui.gui_created();
                }
                if let Some(editor) = &self.editor {
                    editor.show(show);
                }
                return None;
            }
            GuiCall::Focus(focused) => {
                if let Some(gui) = gui {
                    gui.set_focus(focused);
                }
                return None;
            }
            GuiCall::Destroy => {
                if let Some(gui) = gui {
                    gui.destroy();
                }
                self.editor = None;
                self.gui_shown = false;
                return None;
            }
        })
    }

    /// Pumps the plugin's window (its timers, its fds, a fixed window's own new size) every
    /// tick while it shows and every `HIDDEN_GUI_PUMP` while hidden, as the app's wrapper pumps
    /// an in-process one; returns what goes to the app unasked: a size the plugin asked for,
    /// that it closed its window (or the user did), and the DAW's keys pressed in it.
    fn pump_gui(&mut self) -> [Option<Reply>; 3] {
        let Some(gui) = self.native_gui.as_mut() else {
            return [None, None, None];
        };
        if !gui.gui_created() {
            return [None, None, None];
        }
        if self.gui_shown || self.gui_pumped_at.elapsed() >= HIDDEN_GUI_PUMP {
            gui.pump();
            self.gui_pumped_at = Instant::now();
        }
        let editor = self.editor.as_mut();
        let (keys, closed) = editor.map_or_else(Default::default, |e| e.service(gui.as_mut()));
        [
            gui.take_pending_resize()
                .map(|(width, height)| Reply::GuiResize(width, height)),
            (gui.was_closed() || closed).then_some(Reply::GuiClosed),
            (keys != RoutedKeys::default()).then(|| Reply::GuiKey {
                transport: keys.transport,
                notes: keys
                    .notes
                    .iter()
                    .map(|(key, down)| (key.name().to_string(), *down))
                    .collect(),
            }),
        ]
    }

    /// The restart the plugin asked for, the in-process cycle with the finished jobs as the
    /// callback's heartbeat (while jobs come the job loop stops the plugin itself, else this
    /// thread stands in); its report goes to the app in the block's facts.
    fn restart(&mut self, block: &Block, audio_half: &AudioMutex<Option<Hosted>>) {
        let Some(gui) = self.native_gui.as_mut() else {
            return;
        };
        let heartbeat = Some(block.heartbeat());
        let report = crate::plugin_host::with_restart_context(audio_half, heartbeat, |ctx| {
            gui.service_restart(ctx)
        });
        if let Some(report) = report {
            let note_ports = [gui.has_note_input(), gui.has_note_output()];
            self.facts.record_restart(report, note_ports);
            block.publish_facts(&self.facts);
        }
        // A restart (or a VST3 flag served without one) may have re-read the controls.
        self.redeclare_owed = true;
    }

    /// The main-thread chores the app's per-frame pass gives an in-process plugin
    /// (`service_plugin_callbacks`, `refresh_latency_caches`, `poll_plugin_params`), run against
    /// the child's own controls, then the report of what moved them that the app did not send.
    fn tick(&mut self, block: &Block, audio_half: &AudioMutex<Option<Hosted>>) {
        if self.native_gui.is_none() {
            return;
        }
        if let Some(gui) = self.native_gui.as_mut() {
            gui.raise_owed_restart();
        }
        let bits = self.readouts.take_attention();
        if bits & !ATTENTION_RESTART != 0 {
            if let Some(gui) = self.native_gui.as_mut() {
                gui.service_attention(bits & !ATTENTION_RESTART);
            }
        }
        if bits & ATTENTION_RESTART != 0 {
            self.restart(block, audio_half);
        }
        let Some(gui) = self.native_gui.as_mut() else {
            return;
        };
        let controls = &self.controls.controls;
        gui.tick();
        if let Some(latency) = gui.latency_if_due() {
            if latency != self.facts.latency {
                self.facts.latency = latency;
                block.publish_facts(&self.facts);
            }
        }
        if self.readouts.param_rescan_pending() {
            // Names, ranges and metadata change in place; the values the plugin re-reports are
            // adopted into the controls and reported below.
            self.redeclare_owed |= gui
                .as_clap_main_mut()
                .map(|main| main.apply_param_rescan(controls))
                .is_some();
        }
        gui.adopt_plugin_edits(controls);
        for _ in 0..DIRTY_READS_PER_TICK {
            let Some(index) = gui.next_dirty_param() else {
                break;
            };
            if let Some(control) = controls.get(index) {
                gui.adopt_param_value(index, control.change_epsilon(), control);
            }
        }
        // A plugin that changes a value without saying so is caught by a slow sweep, one
        // control a tick, as the app's round-robin poll catches it in-process.
        if !controls.is_empty() {
            let index = self.sweep % controls.len();
            self.sweep = index + 1;
            let control = &controls[index];
            if !control.flags().hidden() {
                gui.adopt_param_value(index, control.change_epsilon(), control);
            }
        }
        let redeclared = WireEdit {
            seq: 0,
            kind: EDIT_CONTROLS,
            index: 0,
            value: 0.0,
        };
        if self.redeclare_owed {
            self.redeclare_owed = !block.push_edits(&[redeclared]);
        }
        self.controls.report(block);
    }
}

/// The plugin's window made at `scale`, with what the app keeps of it.
fn created(gui: &mut dyn NativeGui, scale: f32) -> Option<GuiCreated> {
    Some(GuiCreated {
        size: gui.create(scale)?,
        can_resize: gui.can_resize(),
        scale_fallback_applied: gui.scale_fallback_applied(),
    })
}

impl SharedControls {
    /// `controls` as the app has them: their values and gestures right after the load.
    pub(super) fn new(controls: Vec<EffectControl>) -> Self {
        Self {
            app_value: controls
                .iter()
                .map(|c| AtomicF32::new(c.value.get()))
                .collect(),
            app_gesture: controls
                .iter()
                .map(|c| AtomicU32::new(c.gesture_seq.load(Ordering::Acquire)))
                .collect(),
            applied_seq: AtomicU64::new(0),
            controls,
        }
    }

    /// Main thread: queues for the app every control the plugin moved itself (a value or a
    /// gesture edge the app did not send), tagged with the newest job applied, and counts it
    /// as told. Stops when the ring is full; the rest go next time.
    pub(super) fn report(&self, block: &Block) {
        let seq = self.applied_seq.load(Ordering::Acquire);
        let edit = |kind, index: usize, value| WireEdit {
            seq,
            kind,
            index: index as u32,
            value,
        };
        for (i, control) in self.controls.iter().enumerate() {
            // What the app holds first: a value of the app's landing in between then reads as
            // an edit tagged older than it, which the app declines.
            let told = self.app_gesture[i].load(Ordering::Acquire);
            let known = self.app_value[i].get();
            let gesture = control.gesture_seq.load(Ordering::Acquire);
            let value = control.value.get();
            let (begin, end) = gesture_edges(told, gesture);
            let moved = value.to_bits() != known.to_bits();
            let mut edits = [edit(EDIT_GESTURE_BEGIN, i, 0.0); 3];
            let mut count = usize::from(begin);
            if moved {
                edits[count] = edit(EDIT_VALUE, i, value);
                count += 1;
            }
            if end {
                edits[count] = edit(EDIT_GESTURE_END, i, 0.0);
                count += 1;
            }
            if count == 0 {
                continue;
            }
            if !block.push_edits(&edits[..count]) {
                return;
            }
            // Lost to a value or gesture of the app's landing meanwhile, which wins.
            let _ = self.app_gesture[i].compare_exchange(
                told,
                gesture,
                Ordering::AcqRel,
                Ordering::Relaxed,
            );
            let _ = self.app_value[i].compare_exchange(known, value);
        }
    }

    /// Main thread: every control's value, counted as what the app holds (it takes them from a
    /// state load's reply).
    fn take_as_the_apps(&self) -> Vec<f32> {
        self.controls
            .iter()
            .zip(&self.app_value)
            .map(|(control, app)| {
                let value = control.value.get();
                app.set(value);
                value
            })
            .collect()
    }

    /// Job loop: writes a job's parameter values into the controls, where the hosted plugin's
    /// own walk (`ParamMirror`) delivers them as in-process, and records them as the app's.
    fn apply(&self, block: &Block, job: &Job) {
        block.read_params(job, |param| {
            let index = param.index as usize;
            let Some(control) = self.controls.get(index) else {
                return;
            };
            match param.kind {
                PARAM_VALUE if param.value.is_finite() => {
                    control.value.set(param.value);
                    self.app_value[index].set(param.value);
                }
                PARAM_HEARD if param.value.is_finite() => {
                    let serial = job.transport.block_serial;
                    control.heard.stamp(&control.value, serial, param.value);
                }
                PARAM_GESTURE_BEGIN | PARAM_GESTURE_END => {
                    control.set_user_controlled(param.kind == PARAM_GESTURE_BEGIN);
                    let seq = control.gesture_seq.load(Ordering::Acquire);
                    self.app_gesture[index].store(seq, Ordering::Release);
                }
                _ => {}
            }
        });
        self.applied_seq.store(job.seq, Ordering::Release);
    }
}

/// The job loop's buffers, allocated once before the first job.
struct Scratch {
    audio: Vec<f32>,
    sidechain: Vec<f32>,
    notes: Vec<TapEvent>,
    /// What an effect's `take_notes` hands back after a piece, on its way to the block.
    notes_out: NoteList,
}

impl Scratch {
    fn new() -> Self {
        Self {
            audio: vec![0.0; MAX_BLOCK_FRAMES * CHANNELS],
            sidechain: vec![0.0; MAX_BLOCK_FRAMES * CHANNELS],
            notes: Vec::with_capacity(NOTE_EVENT_ROOM),
            notes_out: NoteList::preallocated(),
        }
    }
}

/// Runs jobs as they are posted, sleeping on the doorbell between them. Reading the ring count
/// before looking for work is what makes a post made in between wake the wait at once.
fn job_loop(block: &Wire, audio_half: &AudioMutex<Option<Hosted>>) {
    let mut scratch = Scratch::new();
    loop {
        let seen = block.bell.value();
        while let Some(job) = block.next_job() {
            run_job(block, audio_half, &job, &mut scratch);
            block.finish(&job);
        }
        block.bell.wait(seen, IDLE_WAIT, &block.bell_sleeper);
    }
}

/// One job on the hosted plugin, or an echo with a set spin while nothing is hosted. The main
/// thread holds the lock only for a moment (the load's swap, a render-mode switch taking the
/// plugin over), and a job skipped meanwhile would lose its values and notes, which the app
/// counts as delivered: the job waits, spinning, then yielding. This loop is not the app's
/// callback; a job finished late plays as late in the app, and is counted there.
fn run_job(
    block: &Block,
    audio_half: &AudioMutex<Option<Hosted>>,
    job: &Job,
    scratch: &mut Scratch,
) {
    let mut spins = 0;
    let mut guard = loop {
        match audio_half.try_lock_audio() {
            Ok(guard) => break guard,
            Err(_) if spins < LOCK_SPINS => {
                spins += 1;
                std::hint::spin_loop();
            }
            Err(_) => std::thread::yield_now(),
        }
    };
    match guard.as_mut() {
        Some(hosted) => hosted.run(block, job, scratch),
        None => {
            in_pieces(block, job, &mut scratch.audio, |_, _| {});
            spin_for(job.spin_ns);
        }
    }
}

impl Hosted {
    /// The calls the app made, in its order. A job is one call: the app's never exceed
    /// `MAX_BLOCK_FRAMES`, which is `max_frames`, so the pieces are there only to keep a longer
    /// one's output defined.
    fn run(&mut self, block: &Block, job: &Job, scratch: &mut Scratch) {
        self.controls.apply(block, job);
        if job.flags & JOB_FLUSH_ONLY != 0 {
            self.plugin.deliver_pending_params();
            return;
        }
        let notes = &mut scratch.notes;
        notes.clear();
        if job.flags & (JOB_RESET | JOB_DISCONTINUITY) != 0 {
            self.plugin.reset();
            // A reset forgets the held notes, as in-process. After a gap their note-offs may
            // have been in the calls never posted: each gets its own, after the reset, as an
            // instrument's reset ends its notes (a plugin may ignore the reset).
            if job.flags & JOB_DISCONTINUITY != 0 {
                self.held
                    .drain(|channel, key| notes.push(TapEvent::release(channel, key)));
            } else {
                self.held.clear();
            }
        }
        let held = &mut self.held;
        match &mut self.plugin {
            Plugin::Effect(effect) => {
                if job.flags & JOB_TRANSPORT != 0 {
                    effect.set_transport(&job.transport, job.playhead_samples);
                }
                if job.flags & JOB_NOTES != 0 {
                    // Never grows: a job carries at most what the slot hands over.
                    block.read_events(job, |event, _| {
                        if notes.len() < notes.capacity() {
                            notes.push(event);
                        }
                    });
                }
                if job.flags & JOB_NOTES != 0 || !notes.is_empty() {
                    notes.iter().for_each(|event| held.follow_tap(event));
                    effect.set_notes(notes);
                }
            }
            Plugin::Instrument(instrument) => {
                let instrument = &mut **instrument;
                for release in notes.iter() {
                    release.replay(instrument, false);
                }
                block.read_events(job, |event, live| {
                    held.follow_tap(&event);
                    event.replay(instrument, live);
                });
            }
        }
        let piece = &mut scratch.audio[..self.max_frames * CHANNELS];
        let (plugin, note_frame, rate) = (&mut self.plugin, &self.note_frame, self.sample_rate);
        in_pieces(block, job, piece, |start, samples| {
            note_frame.store(start, Ordering::Relaxed);
            match plugin {
                Plugin::Effect(effect) => {
                    let sidechain = (job.flags & JOB_SIDECHAIN != 0).then(|| {
                        let sidechain = &mut scratch.sidechain[..samples.len()];
                        block.read_sidechain(start, sidechain);
                        &*sidechain
                    });
                    effect.process_with_sidechain(samples, sidechain, CHANNELS, rate);
                    // Each with the piece's output frame it was sent at; a full ring drops and
                    // counts, as a full list did.
                    let sent = &mut scratch.notes_out;
                    effect.take_notes(sent);
                    for event in sent.events() {
                        block.push_note(start + u64::from(event.offset_frames), event);
                    }
                    block.add_dropped_events(u64::from(sent.take_dropped()));
                    sent.clear();
                }
                // The job's input is silence (`SandboxedInstrument` posts no audio): the
                // instrument adds into it, at unity as the engine renders it.
                Plugin::Instrument(instrument) => {
                    instrument.render(samples, CHANNELS, rate, 1.0, 1.0, &job.transport)
                }
            }
        });
        if let Plugin::Instrument(instrument) = &mut self.plugin {
            block.add_dropped_events(instrument.take_dropped_events());
        }
        let end = job.start + u64::from(job.frames);
        block.push_readouts(WireReadouts::of(end, &self.readouts));
    }
}

/// Passes `job`'s frames from the input ring through `f` (with the piece's ring position) to the
/// output ring, as many at a time as `scratch` holds.
fn in_pieces(block: &Block, job: &Job, scratch: &mut [f32], mut f: impl FnMut(u64, &mut [f32])) {
    let piece = scratch.len() / CHANNELS;
    let mut start = job.start;
    let end = job.start + u64::from(job.frames);
    while start < end {
        let frames = piece.min((end - start) as usize);
        let samples = &mut scratch[..frames * CHANNELS];
        block.read_input(start, samples);
        f(start, samples);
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

#[cfg(all(test, any(target_os = "linux", windows)))]
#[path = "child_tests.rs"]
mod tests;
