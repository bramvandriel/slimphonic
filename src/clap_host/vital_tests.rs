//! Headless Vital lifecycle and state tests (`~/.clap/Vital.clap`, each
//! test skipping itself if absent): the heaviest third-party plugin
//! hosted here, loaded straight through its C ABI the way the host loads
//! it, with no editor.

use super::contract_tests::{installed_vital, mask_vital_samples};
use super::*;
use std::time::Instant;

/// Vital's `clap_entry`, `init`ed once per process and never `dlclose`d
/// (see `LeakedLibrary`).
fn vital_entry(info: &ClapPluginInfo) -> &'static ClapPluginEntry {
    static ENTRY: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let addr = *ENTRY.get_or_init(|| {
        let lib = unsafe { libloading::Library::new(&info.path) }.expect("Vital loads");
        let entry: *const ClapPluginEntry = unsafe {
            *lib.get::<*const ClapPluginEntry>(b"clap_entry\0")
                .expect("clap_entry")
        };
        let path = CString::new(info.path.to_string_lossy().as_bytes()).unwrap();
        let _entry = CLAP_ENTRY_LOCK.lock_ignore_poison();
        assert!(unsafe { ((*entry).init)(path.as_ptr()) }, "Vital init");
        std::mem::forget(lib);
        entry as usize
    });
    unsafe { &*(addr as *const ClapPluginEntry) }
}

/// A few blocks with a chord, every sample finite; returns the peak.
fn play(plugin: &clap_test_host::TestPlugin, blocks: usize) -> f32 {
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let mut peak = 0.0f32;
    for b in 0..blocks {
        let keys: &[i16] = if b == 0 { &[48, 55, 60, 64] } else { &[] };
        plugin.process(None, &mut l, &mut r, keys);
        assert!(l.iter().chain(&r).all(|s| s.is_finite()), "block {b}");
        peak = l.iter().chain(&r).fold(peak, |p, s| p.max(s.abs()));
    }
    peak
}

/// Create, init, activate, start processing, play, stop, deactivate and
/// destroy, 5 times in a row, and then with two instances alive at once:
/// each instance must work, and a destroyed one must not break the next.
#[test]
fn vital_survives_repeated_create_activate_destroy() {
    let Some(vital) = installed_vital() else {
        eprintln!("skipping: Vital not installed in ~/.clap");
        return;
    };
    let entry = vital_entry(&vital);
    let id = CString::new(vital.plugin_id.as_str()).unwrap();
    let mut cycle_ms = Vec::new();
    for cycle in 0..5 {
        let start = Instant::now();
        let plugin = clap_test_host::TestPlugin::new(entry, &id);
        assert!(play(&plugin, 20) > 1e-3, "cycle {cycle}: Vital is audible");
        drop(plugin);
        cycle_ms.push(start.elapsed().as_secs_f64() * 1e3);
    }
    let a = clap_test_host::TestPlugin::new(entry, &id);
    let b = clap_test_host::TestPlugin::new(entry, &id);
    assert!(play(&a, 20) > 1e-3 && play(&b, 20) > 1e-3);
    drop(a);
    assert!(play(&b, 20) > 1e-3, "b outlives a");
    drop(b);
    cycle_ms.sort_by(|x, y| x.total_cmp(y));
    eprintln!(
        "[vital] create..destroy cycle: median {:.1} ms, max {:.1} ms",
        cycle_ms[cycle_ms.len() / 2],
        cycle_ms[cycle_ms.len() - 1]
    );
}

/// A saved state loaded into a fresh instance saves back the same bytes,
/// apart from the embedded sample data (`mask_vital_samples`), and every
/// param comes back as it was.
#[test]
fn vital_state_round_trips_into_a_fresh_instance() {
    let Some(vital) = installed_vital() else {
        eprintln!("skipping: Vital not installed in ~/.clap");
        return;
    };
    let entry = vital_entry(&vital);
    let id = CString::new(vital.plugin_id.as_str()).unwrap();
    let source = clap_test_host::TestPlugin::new(entry, &id);
    let moved: Vec<(u32, f64)> = source
        .params()
        .iter()
        .map(|&(pid, min, max)| (pid, min + (max - min) * 0.3))
        .collect();
    let default_state = source.save().expect("Vital implements clap.state");
    source.flush_values(&moved);
    play(&source, 10);
    // What Vital made of them: a stepped param rounds.
    let moved: Vec<(u32, f64)> = moved
        .iter()
        .map(|&(pid, _)| (pid, source.get_value(pid).expect("get_value")))
        .collect();
    let moved_state = source.save().expect("save");
    assert!(
        mask_vital_samples(&moved_state) != mask_vital_samples(&default_state),
        "moving the params must change the state"
    );
    drop(source);

    let target = clap_test_host::TestPlugin::new(entry, &id);
    assert!(target.load(&moved_state), "state_load");
    play(&target, 10);
    let reloaded = target.save().expect("save");
    assert!(
        mask_vital_samples(&reloaded) == mask_vital_samples(&moved_state),
        "the state must round-trip"
    );
    for &(pid, value) in &moved {
        let now = target.get_value(pid).expect("get_value");
        assert!(
            (now - value).abs() <= 1e-3 * (1.0 + value.abs()),
            "param {pid}: {now}, saved {value}"
        );
    }
}

/// `tools/malloc_count_shim.c`'s entry points, when that shim is
/// `LD_PRELOAD`ed; `None` otherwise.
struct Shim {
    arm: unsafe extern "C" fn(i32),
    reset: unsafe extern "C" fn(),
    read: unsafe extern "C" fn(*mut [u64; 5]),
    trace: unsafe extern "C" fn(i32, *mut [*mut libc::c_void; 12]) -> i32,
}

impl Shim {
    fn find() -> Option<Self> {
        let sym = |name: &std::ffi::CStr| {
            let p = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
            (!p.is_null()).then_some(p)
        };
        unsafe {
            Some(Self {
                arm: std::mem::transmute::<*mut libc::c_void, unsafe extern "C" fn(i32)>(sym(
                    c"slim_shim_arm",
                )?),
                reset: std::mem::transmute::<*mut libc::c_void, unsafe extern "C" fn()>(sym(
                    c"slim_shim_reset",
                )?),
                read: std::mem::transmute::<*mut libc::c_void, unsafe extern "C" fn(*mut [u64; 5])>(
                    sym(c"slim_shim_read")?,
                ),
                trace: std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(i32, *mut [*mut libc::c_void; 12]) -> i32,
                >(sym(c"slim_shim_trace")?),
            })
        }
    }

    fn read(&self) -> [u64; 5] {
        let mut out = [0u64; 5];
        unsafe { (self.read)(&mut out) };
        out
    }

    /// The call stacks of the allocations since the last `count`, each
    /// frame as `library!symbol+offset`.
    fn traces(&self) -> Vec<Vec<String>> {
        (0..8)
            .map_while(|i| {
                let mut frames = [std::ptr::null_mut(); 12];
                let n = unsafe { (self.trace)(i, &mut frames) };
                (n > 0).then(|| frames[..n as usize].iter().map(|&f| symbolize(f)).collect())
            })
            .collect()
    }

    /// `f` with this thread's counting on, returning what it counted.
    fn count(&self, f: impl FnOnce()) -> [u64; 5] {
        unsafe {
            (self.reset)();
            (self.arm)(1);
        }
        f();
        unsafe { (self.arm)(0) };
        self.read()
    }
}

fn symbolize(addr: *mut libc::c_void) -> String {
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    if unsafe { libc::dladdr(addr, &mut info) } == 0 {
        return format!("{addr:?}");
    }
    let name = |p: *const libc::c_char| {
        (!p.is_null()).then(|| {
            unsafe { std::ffi::CStr::from_ptr(p) }
                .to_string_lossy()
                .into_owned()
        })
    };
    let lib = name(info.dli_fname).unwrap_or_default();
    let lib = lib.rsplit('/').next().unwrap_or_default().to_owned();
    match name(info.dli_sname) {
        Some(sym) => format!("{lib}!{sym}+{:#x}", addr as usize - info.dli_saddr as usize),
        None => format!("{lib}+{:#x}", addr as usize - info.dli_fbase as usize),
    }
}

/// Heap calls on one thread over a run of blocks.
#[derive(Default)]
struct Tally {
    blocks: u64,
    blocks_allocating: u64,
    allocs: u64,
    frees: u64,
    reallocs: u64,
    bytes: u64,
    largest: u64,
    /// Blocks after which the output still held the pre-fill sentinel.
    untouched: u64,
    /// The first allocating block's call stacks.
    traces: Vec<Vec<String>>,
}

impl Tally {
    /// `add`, keeping `shim`'s call stacks from the first allocating block.
    fn add_traced(&mut self, shim: &Shim, c: [u64; 5]) {
        if self.traces.is_empty() && c[0] + c[2] > 0 {
            self.traces = shim.traces();
        }
        self.add(c);
    }

    fn add(&mut self, c: [u64; 5]) {
        self.blocks += 1;
        self.blocks_allocating += (c[0] + c[1] + c[2] > 0) as u64;
        self.allocs += c[0];
        self.frees += c[1];
        self.reallocs += c[2];
        self.bytes += c[3];
        self.largest = self.largest.max(c[4]);
    }

    fn print(&self, label: &str) {
        println!(
            "[alloc] {label:<44} {:>5} blocks, {:>5} allocating, {:>5} untouched | malloc {:>6} \
             free {:>6} realloc {:>4} | {:>9} bytes, largest {:>7}",
            self.blocks,
            self.blocks_allocating,
            self.untouched,
            self.allocs,
            self.frees,
            self.reallocs,
            self.bytes,
            self.largest
        );
        for (i, t) in self.traces.iter().enumerate() {
            println!("[alloc]     stack {i}: {}", t.join(" < "));
        }
    }
}

/// Whether Vital allocates on the audio thread, and how often: heap calls
/// counted on the processing thread, only inside the plugin's own calls,
/// by `tools/malloc_count_shim.c` (build and `LD_PRELOAD` it as its header
/// says; skipped otherwise). Prints data, asserts only that the shim works
/// and that the host-path control (TriadicSynth through the same
/// `render`) allocates nothing, so every count is Vital's own.
#[test]
#[ignore = "needs LD_PRELOAD=target/live/malloc_count_shim.so (see tools/malloc_count_shim.c)"]
fn vital_audio_thread_allocations() {
    let Some(vital) = installed_vital() else {
        eprintln!("skipping: Vital not installed in ~/.clap");
        return;
    };
    let Some(shim) = Shim::find() else {
        eprintln!("skipping: tools/malloc_count_shim.c is not LD_PRELOADed");
        return;
    };
    let probe = shim.count(|| drop(std::hint::black_box(Box::new([0u8; 64]))));
    assert_eq!((probe[0], probe[1]), (1, 1), "the shim counts this thread");

    let entry = vital_entry(&vital);
    let id = CString::new(vital.plugin_id.as_str()).unwrap();
    let plugin = std::sync::Arc::new(clap_test_host::TestPlugin::new(entry, &id));
    let state = plugin.save().expect("save");
    let params: Vec<(u32, f64)> = plugin
        .params()
        .iter()
        .take(8)
        .map(|&(pid, min, max)| (pid, (min + max) / 2.0))
        .collect();
    let loading = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

    let audio = {
        let plugin = plugin.clone();
        let loading = loading.clone();
        std::thread::spawn(move || {
            let shim = Shim::find().unwrap();
            let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
            // Returns the block's peak, or `None` if the plugin left the
            // output untouched (the sentinel is still there).
            const SENTINEL: f32 = 12_345.0;
            let mut block = |keys: &[i16], tally: &mut Tally| {
                l.fill(SENTINEL);
                r.fill(SENTINEL);
                let c = shim.count(|| {
                    plugin.process(None, &mut l, &mut r, keys);
                });
                tally.add_traced(&shim, c);
                let untouched = l.iter().chain(&r).any(|&s| s == SENTINEL);
                tally.untouched += untouched as u64;
                (!untouched).then(|| l.iter().chain(&r).fold(0.0f32, |p, s| p.max(s.abs())))
            };
            let mut first = Tally::default();
            block(&[36, 40, 43, 48], &mut first);
            for _ in 0..9 {
                block(&[], &mut first);
            }
            first.print("test host, first 10 blocks (no warm-up)");

            let mut steady = Tally::default();
            let (mut peak, started) = (0.0f32, Instant::now());
            for _ in 0..2_000 {
                peak = peak.max(block(&[], &mut steady).unwrap_or(0.0));
            }
            let us = started.elapsed().as_secs_f64() * 1e6 / 2_000.0;
            steady.print("2000 blocks, 4 held voices");
            println!("[alloc]     ({us:.1} µs per block, peak {peak:.3})");

            let mut churn = Tally::default();
            for b in 0..2_000i16 {
                let k = 36 + (b / 4 % 24);
                let chord = [k, k + 4, k + 7, k + 12];
                block(if b % 4 == 0 { &chord } else { &[] }, &mut churn);
            }
            churn.print("2000 blocks, new 4-note chord every 4 (steals)");

            let (mut flushes, mut between) = (Tally::default(), Tally::default());
            for b in 0..2_000 {
                let moved: Vec<(u32, f64)> = params
                    .iter()
                    .map(|&(pid, mid)| (pid, mid + 0.1 * (b as f64 * 0.05).sin()))
                    .collect();
                let c = shim.count(|| plugin.flush_values(&moved));
                flushes.add_traced(&shim, c);
                block(&[], &mut between);
            }
            flushes.print("params.flush of 8 params (audio thread)");
            between.print("process blocks between those flushes");

            loading.store(true, std::sync::atomic::Ordering::Release);
            let mut during_loads = Tally::default();
            let (mut b, mut peak, mut untouched, mut rendered_us) = (0u64, 0.0f32, 0u64, 0.0);
            let (mut silent, mut silent_us) = (0u64, 0.0);
            while loading.load(std::sync::atomic::Ordering::Acquire) {
                let keys: &[i16] = if b % 16 == 0 { &[48, 52, 55] } else { &[] };
                let start = Instant::now();
                match block(keys, &mut during_loads) {
                    Some(0.0) => {
                        silent += 1;
                        silent_us += start.elapsed().as_secs_f64() * 1e6;
                    }
                    Some(p) => {
                        peak = peak.max(p);
                        rendered_us += start.elapsed().as_secs_f64() * 1e6;
                    }
                    None => untouched += 1,
                }
                b += 1;
            }
            during_loads.print("blocks while the main thread loads state");
            let sounding = b - untouched - silent;
            println!(
                "[alloc]     ({untouched} of {b} blocks left the output untouched; {silent} \
                 silent, {:.2} µs each; {sounding} sounding, {:.1} µs each, peak {peak:.3})",
                silent_us / silent.max(1) as f64,
                rendered_us / sounding.max(1) as f64
            );
            let mut after = Tally::default();
            let mut peak = 0.0f32;
            let started = Instant::now();
            for b in 0..200 {
                if let Some(p) = block(if b == 0 { &[48, 52, 55] } else { &[] }, &mut after) {
                    peak = peak.max(p);
                }
            }
            let us = started.elapsed().as_secs_f64() * 1e6 / 200.0;
            after.print("200 blocks after the loads, chord at 0");
            println!("[alloc]     ({us:.1} µs per block, peak {peak:.3})");
        })
    };
    while !loading.load(std::sync::atomic::Ordering::Acquire) {
        std::thread::yield_now();
    }
    let mut loads = 0;
    let start = Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(2) {
        assert!(plugin.load(&state));
        loads += 1;
    }
    loading.store(false, std::sync::atomic::Ordering::Release);
    audio.join().expect("audio thread");
    println!("[alloc] ({loads} state loads on the main thread meanwhile)");

    // The host's real path: `ClapInstrument::render` with controls moving
    // (param events inside `process`), the bundled TriadicSynth first as
    // the control, then Vital, once more after a reactivation. The host
    // warms each (re)activated instance up off the audio thread
    // (`ClapPluginCore::warm_up`), so the first real block must not
    // allocate either: without it Vital's allocates ≈8.4 MB there.
    let triadic = plugins_in_file(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_triadic_synth/triadic_synth.clap"),
    )
    .unwrap_or_default()
    .into_iter()
    .next()
    .expect("TriadicSynth");
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: true,
        song_pos_beats: 0.0,
        ..Default::default()
    };
    let mut results = Vec::new();
    for (info, moving, reactivate) in [
        (&triadic, 8, false),
        (&vital, 0, false),
        (&vital, 0, true),
        (&vital, 1, false),
        (&vital, 8, false),
    ] {
        // Instantiated here, rendered on another thread: the host's
        // `thread-check` calls the instantiating thread the main thread, and
        // Vital's CLAP helpers build an error string every block when asked
        // to process on it.
        let (mut instrument, controls) = instantiate_instrument(info, 48_000, 256).expect("loads");
        if reactivate {
            assert!(instrument.reactivate(44_100), "reactivates");
        }
        let transport = &transport;
        let (tally, first_block, instrument) = std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    let shim = Shim::find().unwrap();
                    let mut out = vec![0.0f32; 512];
                    let mut tally = Tally::default();
                    let mut first_block = [0u64; 5];
                    for b in 0..2_000usize {
                        for (i, c) in controls.iter().take(moving).enumerate() {
                            let x = 0.5 + 0.1 * ((b as f32) * 0.05 + i as f32).sin();
                            c.value.set(c.min() + (c.max() - c.min()) * x);
                        }
                        let c = shim.count(|| {
                            if b % 64 == 0 {
                                for n in [48, 55, 60, 64] {
                                    instrument.note_off(n);
                                    instrument.note_on_at(n, 100, 0, 0, false);
                                }
                            }
                            out.fill(0.0);
                            instrument.render(&mut out, 2, 48_000, 1.0, 1.0, transport);
                        });
                        if b == 0 {
                            first_block = c;
                        }
                        tally.add_traced(&shim, c);
                    }
                    // Destroyed back on the main thread.
                    (tally, first_block, instrument)
                })
                .join()
                .expect("render thread")
        });
        drop(instrument);
        let label = format!(
            "host render, {moving} params moving{}: {}",
            if reactivate { ", reactivated" } else { "" },
            info.name
        );
        tally.print(&label);
        println!(
            "[alloc]     first real block: malloc {} free {} realloc {}, {} bytes",
            first_block[0], first_block[1], first_block[2], first_block[3]
        );
        if moving == 0 {
            assert_eq!(
                first_block[0] + first_block[1] + first_block[2],
                0,
                "{label}: the first real block after (re)activation allocates nothing"
            );
        }
        results.push(tally.allocs + tally.frees + tally.reallocs);
    }
    assert_eq!(results[0], 0, "the host path itself allocates nothing");
}

mod thread_pool_hosting_tests {
    use super::*;

    /// Against a real plugin that uses `clap.thread-pool` (Vital): the
    /// eager, off-audio-thread pool init must not panic or hang, and
    /// output must stay finite. Skips if Vital isn't installed.
    fn find_vital() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.is_instrument() && p.name.to_lowercase().contains("vital"))
    }

    #[test]
    fn a_real_thread_pool_using_plugin_instantiates_and_renders_many_blocks_without_panicking() {
        let Some(info) = find_vital() else {
            eprintln!("skipping: no Vital CLAP instrument found by scan_plugins (install it under ~/.clap or a system CLAP dir to exercise this test)");
            return;
        };
        let (mut instrument, _controls) =
            instantiate_instrument(&info, 48_000, 512).expect("Vital should instantiate cleanly");
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
            ..Default::default()
        };

        instrument.note_on(60, 100);
        // Enough blocks for `request_exec` to run while a voice sounds.
        for _ in 0..50 {
            let mut buf = vec![0.0f32; 512 * 2];
            instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
            assert!(
                buf.iter().all(|s| s.is_finite()),
                "rendered output while a note is held should never be non-finite"
            );
        }
        instrument.note_off(60);
        let mut buf = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            buf.iter().all(|s| s.is_finite()),
            "rendered output right after note-off should never be non-finite"
        );
    }

    /// The two halves go in either order, and the plugin is destroyed
    /// only after both: its shutdown may still call a GUI host callback
    /// (Vital did), which once was a use-after-free.
    #[test]
    fn dropping_the_audio_half_before_the_main_thread_half_does_not_crash() {
        let Some(info) = find_vital() else {
            eprintln!("skipping: no Vital CLAP instrument found by scan_plugins (install it under ~/.clap or a system CLAP dir to exercise this test)");
            return;
        };
        let (mut instrument, _controls) =
            instantiate_instrument(&info, 48_000, 512).expect("Vital should instantiate cleanly");
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("instantiate_instrument returns a real ClapInstrument");
        let gui_state = clap_instrument.take_main_thread();
        assert!(
            gui_state.is_some(),
            "a freshly instantiated CLAP instrument always has a main-thread half to take"
        );
        drop(instrument);
        drop(gui_state);
    }
}
