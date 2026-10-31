//! The child's `online-bench` mode: each library's public page, one site at a time and
//! `runs` times each, every run in a fresh web context and view (cold cache, new web
//! processes), a script timing the load and a scripted scroll, the web processes' memory
//! read from `/proc`. One `{"bench": ...}` line per run on stdout, the summary table on
//! stderr, exit 0 when every run finished. The numbers are `online_libraries::bench`'s.

use std::cell::RefCell;
use std::ffi::{c_char, c_int};
use std::path::PathBuf;
use std::ptr::{null, null_mut};

use super::ffi::{
    borrowed_str, GCallback, GPointer, Web, GTK_WINDOW_TOPLEVEL,
    WEBKIT_USER_CONTENT_INJECT_TOP_FRAME, WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_END,
};
use super::view::{c, make_context};
use super::{guarded, Session};
use crate::online_libraries::bench::{
    bench_script, parse_vm_rss_kb, summary_table, PageSample, RunResult, HANDLER,
};
use crate::online_libraries::check::page_url;
use crate::online_libraries::recipe::{self, Recipe};
use crate::online_libraries::sign_in::WORLD;

/// A run that has not answered after this is recorded as failed.
const RUN_TIMEOUT_SECS: u32 = 60;
/// The pause after a run is torn down, so its dying web processes are not counted in the next.
const PAUSE_SECS: u32 = 2;
/// The page size, a desktop's (the sites lay out for it).
const PAGE_SIZE: (c_int, c_int) = (1600, 1000);

/// The window, context and scratch folder of the run in progress.
struct Live {
    window: GPointer,
    context: GPointer,
    folder: PathBuf,
}

struct Bench {
    web: &'static Web,
    session: Session,
    visible: bool,
    scratch: PathBuf,
    /// Every (recipe, run number), in the order they run.
    plan: Vec<(Recipe, u32)>,
    next: usize,
    /// Counts runs started; a timer or message from an older run is ignored.
    generation: usize,
    live: Option<Live>,
    results: Vec<RunResult>,
}

thread_local! {
    static BENCH: RefCell<Option<Bench>> = const { RefCell::new(None) };
}

pub(super) fn run(
    web: &'static Web,
    runs: u32,
    sites: Option<Vec<String>>,
    visible: bool,
    session: &Session,
) -> i32 {
    let mut recipes = recipe::active(&session.libraries);
    if let Some(wanted) = &sites {
        if let Some(bad) = wanted.iter().find(|w| !recipes.iter().any(|r| &r.id == *w)) {
            let known: Vec<&str> = recipes.iter().map(|r| r.id.as_str()).collect();
            eprintln!("[web] no library '{bad}' (have: {})", known.join(", "));
            return 2;
        }
        recipes.retain(|r| wanted.contains(&r.id));
    }
    // SAFETY: called once, on this thread, before any other GTK call.
    if unsafe { (web.gtk_init_check)(null_mut(), null_mut()) } == 0 {
        eprintln!("[web] GTK could not open the display");
        return 3;
    }
    let scratch =
        std::env::temp_dir().join(format!("slimphonic-online-bench-{}", std::process::id()));
    let plan: Vec<(Recipe, u32)> = recipes
        .iter()
        .flat_map(|r| (0..runs).map(move |n| (r.clone(), n)))
        .collect();
    BENCH.with(|b| {
        *b.borrow_mut() = Some(Bench {
            web,
            session: session.clone(),
            visible,
            scratch: scratch.clone(),
            plan,
            next: 0,
            generation: 0,
            live: None,
            results: Vec::new(),
        })
    });
    // SAFETY: an idle source on the main loop; the first run starts inside the loop.
    unsafe { (web.g_idle_add)(start_next, null_mut()) };
    // SAFETY: the main loop, until the last run is done.
    unsafe { (web.gtk_main)() };
    let results = BENCH.with(|b| b.borrow_mut().take().map(|b| b.results).unwrap_or_default());
    let _ = std::fs::remove_dir_all(&scratch);
    for r in &results {
        println!("{}", serde_json::json!({ "bench": r }));
    }
    eprint!("{}", summary_table(&results));
    let expected = recipes.len() * runs as usize;
    if results.len() == expected && results.iter().all(|r| r.ok) {
        0
    } else {
        1
    }
}

/// Starts the next run, or ends the main loop when none is left.
unsafe extern "C" fn start_next(_data: GPointer) -> c_int {
    guarded("bench start", || {
        let step = BENCH.with(|b| {
            let mut b = b.borrow_mut();
            let b = b.as_mut()?;
            let (recipe, run) = b.plan.get(b.next)?.clone();
            b.next += 1;
            b.generation += 1;
            Some((
                b.web,
                b.session.clone(),
                b.visible,
                b.scratch.clone(),
                b.generation,
                recipe,
                run,
            ))
        });
        let Some((web, session, visible, scratch, generation, recipe, run)) = step else {
            quit();
            return;
        };
        let folder = scratch.join(format!("{}-{run}", recipe.id));
        let session = Session {
            data_dir: Some(folder.clone()),
            ..session
        };
        match make_context(web, &session) {
            Ok(context) => {
                let window = open_page(web, context, &recipe, visible, generation);
                BENCH.with(|b| {
                    if let Some(b) = b.borrow_mut().as_mut() {
                        b.live = Some(Live {
                            window,
                            context,
                            folder,
                        });
                    }
                });
                // SAFETY: a plain timer on the main loop; a stale one is ignored by generation.
                unsafe {
                    (web.g_timeout_add_seconds)(
                        RUN_TIMEOUT_SECS,
                        on_timeout,
                        generation as GPointer,
                    )
                };
            }
            Err(e) => {
                record(RunResult::failed(&recipe.id, run, &e, None));
                after_run(web);
            }
        }
    });
    0
}

fn open_page(
    web: &Web,
    context: GPointer,
    recipe: &Recipe,
    visible: bool,
    generation: usize,
) -> GPointer {
    let world = c(WORLD);
    let handler = c(HANDLER);
    let source = c(&bench_script());
    let url = c(page_url(recipe, false));
    let (prop_context, prop_content) = (c("web-context"), c("user-content-manager"));
    let signal = c(&format!("script-message-received::{HANDLER}"));
    // SAFETY: GObject calls on objects made here, torn down by `tear_down`.
    unsafe {
        let content = (web.webkit_user_content_manager_new)();
        let script = (web.webkit_user_script_new_for_world)(
            source.as_ptr(),
            WEBKIT_USER_CONTENT_INJECT_TOP_FRAME,
            WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_END,
            world.as_ptr(),
            null(),
            null(),
        );
        (web.webkit_user_content_manager_add_script)(content, script);
        (web.webkit_user_script_unref)(script);
        (web.webkit_user_content_manager_register_script_message_handler_in_world)(
            content,
            handler.as_ptr(),
            world.as_ptr(),
        );
        (web.g_signal_connect_data)(
            content,
            signal.as_ptr(),
            std::mem::transmute::<unsafe extern "C" fn(GPointer, GPointer, GPointer), GCallback>(
                on_message,
            ),
            generation as GPointer,
            null_mut(),
            0,
        );
        let view = (web.g_object_new)(
            (web.webkit_web_view_get_type)(),
            prop_context.as_ptr(),
            context,
            prop_content.as_ptr(),
            content,
            null::<c_char>(),
        );
        let window = if visible {
            (web.gtk_window_new)(GTK_WINDOW_TOPLEVEL)
        } else {
            (web.gtk_offscreen_window_new)()
        };
        (web.gtk_widget_set_size_request)(view, PAGE_SIZE.0, PAGE_SIZE.1);
        (web.gtk_container_add)(window, view);
        (web.gtk_widget_show_all)(window);
        (web.webkit_web_view_load_uri)(view, url.as_ptr());
        window
    }
}

unsafe extern "C" fn on_message(_content: GPointer, result: GPointer, data: GPointer) {
    // SAFETY: the signal's WebKitJavascriptResult, valid for this call; the text is copied.
    let text = unsafe {
        let Ok(web) = super::ffi::web() else {
            return;
        };
        let raw = (web.jsc_value_to_string)((web.webkit_javascript_result_get_js_value)(result));
        let text = borrowed_str(raw);
        (web.g_free)(raw as GPointer);
        text
    };
    guarded("bench result", || {
        let generation = data as usize;
        let rss = web_process_rss_kb();
        let outcome = text
            .as_deref()
            .map(serde_json::from_str::<PageSample>)
            .and_then(Result::ok);
        let finished = BENCH.with(|b| {
            let b = b.borrow();
            let b = b.as_ref()?;
            (b.generation == generation).then(|| (b.web, current(b)))
        });
        let Some((web, (site, run))) = finished else {
            return;
        };
        record(match outcome {
            Some(sample) => RunResult::measured(&site, run, &sample, rss),
            None => RunResult::failed(&site, run, "the page script's message was unreadable", rss),
        });
        after_run(web);
    });
}

unsafe extern "C" fn on_timeout(data: GPointer) -> c_int {
    guarded("bench timeout", || {
        let generation = data as usize;
        let rss = web_process_rss_kb();
        let hit = BENCH.with(|b| {
            let b = b.borrow();
            let b = b.as_ref()?;
            (b.generation == generation && b.live.is_some()).then(|| (b.web, current(b)))
        });
        if let Some((web, (site, run))) = hit {
            record(RunResult::failed(&site, run, "no answer in 60 s", rss));
            after_run(web);
        }
    });
    0
}

/// The site and run number of the run in progress (the last one started).
fn current(b: &Bench) -> (String, u32) {
    let (recipe, run) = &b.plan[b.next - 1];
    (recipe.id.clone(), *run)
}

fn record(result: RunResult) {
    BENCH.with(|b| {
        if let Some(b) = b.borrow_mut().as_mut() {
            b.results.push(result);
        }
    });
}

/// Tears the finished run down (deferred out of the signal that reported it), pauses, then
/// starts the next one. Bumping the generation retires this run's timer and messages.
fn after_run(web: &'static Web) {
    BENCH.with(|b| {
        let mut b = b.borrow_mut();
        let Some(b) = b.as_mut() else {
            return;
        };
        b.generation += 1;
        if let Some(live) = b.live.take() {
            // SAFETY: objects made in `open_page`; destroyed once, after the callback returns.
            unsafe { (web.g_idle_add)(tear_down, Box::into_raw(Box::new(live)) as GPointer) };
        }
    });
}

unsafe extern "C" fn tear_down(data: GPointer) -> c_int {
    guarded("bench tear down", || {
        // SAFETY: the box `after_run` leaked for this call, taken back exactly once.
        let live = unsafe { Box::from_raw(data as *mut Live) };
        if let Ok(web) = super::ffi::web() {
            // SAFETY: destroying the window destroys its view; the context is ours alone.
            unsafe {
                (web.gtk_widget_destroy)(live.window);
                (web.g_object_unref)(live.context);
                (web.g_timeout_add_seconds)(PAUSE_SECS, start_next, null_mut());
            }
        }
        let _ = std::fs::remove_dir_all(&live.folder);
    });
    0
}

fn quit() {
    if let Some(web) = BENCH.with(|b| b.borrow().as_ref().map(|b| b.web)) {
        // SAFETY: inside the running main loop.
        unsafe { (web.gtk_main_quit)() };
    }
}

/// The resident memory in kB of every process below this one (the web, network and sandbox
/// processes it started), summed.
fn web_process_rss_kb() -> Option<u64> {
    let mut stack = children_of("self");
    let mut total = 0u64;
    let mut seen = false;
    while let Some(pid) = stack.pop() {
        stack.extend(children_of(&pid.to_string()));
        if let Some(kb) = std::fs::read_to_string(format!("/proc/{pid}/status"))
            .ok()
            .and_then(|s| parse_vm_rss_kb(&s))
        {
            total += kb;
            seen = true;
        }
    }
    seen.then_some(total)
}

fn children_of(pid: &str) -> Vec<u32> {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return Vec::new();
    };
    tasks
        .flatten()
        .filter_map(|t| std::fs::read_to_string(t.path().join("children")).ok())
        .flat_map(|text| {
            text.split_whitespace()
                .filter_map(|p| p.parse().ok())
                .collect::<Vec<u32>>()
        })
        .collect()
}
