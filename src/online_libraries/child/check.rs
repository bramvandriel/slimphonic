//! The child's `online-check` mode: every recipe's page in an off-screen window at once,
//! a script reading the recipe's selectors after the page has settled, one `{"check": ...}`
//! line per site, then exit (0 all fine, 1 a page changed, 2 only blocked by a bot check).
//! The verdicts are `online_libraries::check`'s; this file only drives WebKit.

use std::cell::RefCell;
use std::ffi::{c_char, c_int};
use std::ptr::{null, null_mut};

use super::ffi::{
    borrowed_str, GCallback, GPointer, Web, WEBKIT_USER_CONTENT_INJECT_TOP_FRAME,
    WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_END,
};
use super::view::{c, make_context};
use super::{guarded, Session};
use crate::online_libraries::check::{check_script, judge, CheckReport, Found, HANDLER};
use crate::online_libraries::recipe::{self, Recipe};
use crate::online_libraries::sign_in::WORLD;

/// The whole check gives up after this, reporting the sites that never answered.
const TIMEOUT_SECS: u32 = 60;
/// The off-screen page size, a desktop's (the sites lay out for it).
const PAGE_SIZE: (c_int, c_int) = (1600, 1000);

struct Check {
    web: &'static Web,
    recipes: Vec<Recipe>,
    signed_in: bool,
    outlines: Option<std::path::PathBuf>,
    reports: Vec<Option<CheckReport>>,
}

thread_local! {
    static CHECK: RefCell<Option<Check>> = const { RefCell::new(None) };
}

pub(super) fn run(web: &'static Web, signed_in: bool, outline: bool, session: &Session) -> i32 {
    // SAFETY: called once, on this thread, before any other GTK call.
    if unsafe { (web.gtk_init_check)(null_mut(), null_mut()) } == 0 {
        eprintln!("[web] GTK could not open the display");
        return 3;
    }
    // Outlines go to the real data folder, whatever the check browses with.
    let outlines = outline.then(|| session.data_dir().join("outlines"));
    // Signed out, a fresh data folder: no login may leak into the public check.
    let scratch =
        std::env::temp_dir().join(format!("slimphonic-online-check-{}", std::process::id()));
    let session = if signed_in {
        session.clone()
    } else {
        Session {
            data_dir: Some(scratch.clone()),
            ..session.clone()
        }
    };
    let context = match make_context(web, &session) {
        Ok(context) => context,
        Err(e) => {
            eprintln!("[web] {e}");
            return 3;
        }
    };
    let recipes = recipe::all();
    CHECK.with(|c| {
        *c.borrow_mut() = Some(Check {
            web,
            reports: vec![None; recipes.len()],
            recipes: recipes.clone(),
            signed_in,
            outlines,
        })
    });
    for (index, recipe) in recipes.iter().enumerate() {
        open_page(web, context, index, recipe, signed_in, outline);
    }
    // SAFETY: a plain timer on the main loop.
    unsafe { (web.g_timeout_add_seconds)(TIMEOUT_SECS, on_timeout, null_mut()) };
    // SAFETY: the main loop, until every page answered or the timeout.
    unsafe { (web.gtk_main)() };
    let code = finish();
    let _ = std::fs::remove_dir_all(&scratch);
    code
}

fn open_page(
    web: &Web,
    context: GPointer,
    index: usize,
    recipe: &Recipe,
    signed_in: bool,
    outline: bool,
) {
    let world = c(WORLD);
    let handler = c(HANDLER);
    let source = c(&check_script(recipe, signed_in, outline));
    let url = c(crate::online_libraries::check::page_url(recipe, signed_in));
    let (prop_context, prop_content) = (c("web-context"), c("user-content-manager"));
    let signal = c(&format!("script-message-received::{HANDLER}"));
    // SAFETY: GObject calls on objects made here, kept for the check's life.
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
                on_found,
            ),
            index as GPointer,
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
        let window = (web.gtk_offscreen_window_new)();
        (web.gtk_widget_set_size_request)(view, PAGE_SIZE.0, PAGE_SIZE.1);
        (web.gtk_container_add)(window, view);
        (web.gtk_widget_show_all)(window);
        (web.webkit_web_view_load_uri)(view, url.as_ptr());
    }
}

unsafe extern "C" fn on_found(_content: GPointer, result: GPointer, data: GPointer) {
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
    guarded("check result", || {
        let index = data as usize;
        let Some(found) = text.and_then(|t| serde_json::from_str::<Found>(&t).ok()) else {
            return;
        };
        let done = CHECK.with(|c| {
            let mut c = c.borrow_mut();
            let check = c.as_mut()?;
            if check.reports[index].is_some() {
                return Some(false);
            }
            let recipe = &check.recipes[index];
            if let (Some(dir), Some(outline)) = (&check.outlines, &found.outline) {
                let _ = std::fs::create_dir_all(dir);
                let _ = std::fs::write(dir.join(format!("{}.txt", recipe.id)), outline);
            }
            check.reports[index] = Some(judge(recipe, check.signed_in, &found));
            Some(check.reports.iter().all(Option::is_some))
        });
        if done == Some(true) {
            quit();
        }
    });
}

unsafe extern "C" fn on_timeout(_data: GPointer) -> c_int {
    guarded("check timeout", quit);
    0
}

fn quit() {
    if let Some(web) = CHECK.with(|c| c.borrow().as_ref().map(|c| c.web)) {
        // SAFETY: inside the running main loop.
        unsafe { (web.gtk_main_quit)() };
    }
}

/// Prints one line per site and returns the exit code.
fn finish() -> i32 {
    let reports: Vec<CheckReport> = CHECK.with(|c| {
        let c = c.borrow();
        let check = c.as_ref().expect("the check ran");
        check
            .reports
            .iter()
            .zip(&check.recipes)
            .map(|(r, recipe)| {
                r.clone()
                    .unwrap_or_else(|| CheckReport::no_answer(recipe, check.signed_in))
            })
            .collect()
    });
    for report in &reports {
        println!("{}", serde_json::json!({ "check": report }));
    }
    if reports.iter().all(CheckReport::ok) {
        0
    } else if reports.iter().all(|r| r.ok() || r.blocked) {
        2
    } else {
        1
    }
}
