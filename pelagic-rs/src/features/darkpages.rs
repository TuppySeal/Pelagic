//! "Dark mode for websites", drawn by the web engine itself.
//!
//! The extension used to darken pages with its userscript (crates/extensions/assets/darkmode.user.js): a CSS filter
//! that inverted the colours of the whole page and then of each picture back. On big shops and feeds that showed some
//! pictures as negatives (video posters, pictures inside pictures), washed every colour out, and made each picture a
//! layer of its own, so long pages like Amazon's were slow to draw and could use up the graphics memory of a smaller
//! computer. The engine has a dark mode of its own for web pages (the DevTools protocol's automatic dark mode, what
//! Chromium calls auto dark mode and the Python Pelagic gets from Qt's ForceDarkMode): it darkens backgrounds and
//! lightens text while drawing, leaves photos as they are, and costs next to nothing. It is set for each tab's web
//! view, carries over from page to page, and switches at once without a reload.
//!
//! The extension still shows and switches as before (Manage extensions, the puzzle menu's "for this site" switch,
//! the same off list). What it injects is now a small helper (`darkmode::native_helper`): pages that blend pictures
//! into their light background (Amazon's product tiles) would show them nearly black on a dark one, so nothing blends
//! while a page is dark. A tab is told when its page is made, at every navigation (before the new page is drawn),
//! and when dark mode is switched on or off, for everything or for a site.
//!
//! The userscript is still used where the engine can't do it (a WebView2 older than [`OLDEST`]), or when
//! PELAGIC_DARKMODE_SCRIPT=1 asks for it (for comparing, as in the Python app). Private windows aren't darkened: they
//! run no extensions.
//!
//! A frame from another site inside a page (a robot check, a sign-in box, a video player, an ad) runs in a process of
//! its own, which the tab's setting doesn't reach: it would stay light inside a dark page. So each tab's web view also
//! has the engine attach it to such frames (DevTools `Target.setAutoAttach`, a session per frame), and every frame
//! is told what its tab was told, when it appears and whenever that changes.

use crate::{App, Ui};
use extensions::darkmode;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use wry::WebView;

/// The first WebView2 (Chromium) version known to have the DevTools automatic dark mode is older; anything before
/// this gets the userscript.
const OLDEST: u32 = 100;

#[derive(Default)]
pub struct State {
    /// What each tab's engine was told last; a tab without an entry was told nothing (the engine draws it light).
    told: HashMap<u32, bool>,
    /// The engine turned the request down once (it's in problems.log; not every time).
    refused: bool,
    /// The DevTools sessions of the frames from other sites in each tab's page.
    frames: HashMap<u32, HashSet<String>>,
}

/// Frames from other sites get a session each, and don't wait for it (they're told as soon as they're there).
fn auto_attach() -> Value {
    json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true})
}

/// The engine draws dark mode (not the userscript).
pub fn native() -> bool {
    static NATIVE: OnceLock<bool> = OnceLock::new();
    *NATIVE.get_or_init(|| {
        let script = std::env::var("PELAGIC_DARKMODE_SCRIPT").is_ok_and(|v| v == "1");
        let version = wry::webview_version().ok();
        !script && engine_can(version.as_deref())
    })
}

/// From the engine's version ("158.0.4370.61"); an unknown one is taken to be new.
pub fn engine_can(version: Option<&str>) -> bool {
    version.and_then(|v| v.split('.').next()?.trim().parse::<u32>().ok()).is_none_or(|major| major >= OLDEST)
}

/// Whether a tab showing `url` is to be drawn dark.
fn wanted(app: &mut App, url: &str) -> bool {
    if !native() || crate::private::is_private() {
        return false;
    }
    let off = super::userscripts::off_list(app);
    darkmode::engine_applies(super::userscripts::exts(app), &off, url)
}

/// A tab's web view was just made (a new tab, or one waking from sleep): it starts out light, and is told at once
/// if its first page is to be dark.
pub fn view_made(app: &mut App, tab: u32, view: &WebView, url: &str) {
    let dark = wanted(app, url);
    if dark {
        tell(view, app.ui(), true, false, &[]);
    }
    app.features.darkpages.told.insert(tab, dark);
    app.features.darkpages.frames.insert(tab, HashSet::new()); // (a woken tab's old frames went with its old view)
    if native() && !crate::private::is_private() {
        watch_frames(view, tab, app.ui());
    }
}

/// Has the engine attach the tab's web view to every frame from another site, and keeps track of them.
fn watch_frames(view: &WebView, tab: u32, ui: Ui) {
    let on_attach = ui.clone();
    let attached = crate::devtools::on_event(view, "Target.attachedToTarget", move |json| {
        let Ok(v) = serde_json::from_str::<Value>(&json) else { return };
        if let (Some("iframe"), Some(session)) = (v["targetInfo"]["type"].as_str(), v["sessionId"].as_str()) {
            let session = session.to_string();
            on_attach.run(move |app| frame_attached(app, tab, session));
        }
    });
    let detached = crate::devtools::on_event(view, "Target.detachedFromTarget", move |json| {
        let Ok(v) = serde_json::from_str::<Value>(&json) else { return };
        if let Some(session) = v["sessionId"].as_str() {
            let session = session.to_string();
            ui.run(move |app| {
                if let Some(set) = app.features.darkpages.frames.get_mut(&tab) {
                    set.remove(&session);
                }
            });
        }
    });
    if attached.is_ok() && detached.is_ok() {
        crate::devtools::call(view, "Target.setAutoAttach", &auto_attach(), |_| {});
    }
}

/// A frame from another site appeared in the tab's page: it's drawn as the tab is, and its own frames from yet other
/// sites are attached too.
fn frame_attached(app: &mut App, tab: u32, session: String) {
    let dark = app.features.darkpages.told.get(&tab) == Some(&true);
    let Some(view) = app.tab_webview(tab) else { return };
    crate::devtools::call_session(view, &session, "Target.setAutoAttach", &auto_attach());
    if dark {
        crate::devtools::call_session(view, &session, "Emulation.setAutoDarkModeOverride", &json!({"enabled": true}));
    }
    app.features.darkpages.frames.entry(tab).or_default().insert(session);
}

/// A tab started going to `url` (its navigation handler): told before the new page is drawn. The page there runs
/// the helper itself, so the page being left is not touched.
pub fn navigating(app: &mut App, tab: u32, url: &str) {
    follow(app, tab, url, false);
}

/// A page has started loading (it's at its final address now, after any redirects), or a navigation ended: the same,
/// for an address the handler didn't see, and for a navigation that never got anywhere (it was a download, or was
/// stopped), after which the page that was there stays and is drawn as before.
pub fn page_load(app: &mut App, tab: u32, url: &str, _finished: bool) {
    follow(app, tab, url, true);
}

/// Dark mode was switched on or off, for everything or for a site: every open page follows at once.
pub fn refresh(app: &mut App) {
    let tabs: Vec<(u32, String)> = app.tabs.iter().filter(|t| t.view.is_some()).map(|t| (t.id, t.url.clone())).collect();
    for (id, url) in tabs {
        follow(app, id, &url, true);
    }
}

/// Forgets tabs that were closed or put to sleep (a woken tab gets a new web view, told afresh).
pub fn tick(app: &mut App) {
    let awake: HashSet<u32> = app.tabs.iter().filter(|t| t.view.is_some()).map(|t| t.id).collect();
    app.features.darkpages.told.retain(|id, _| awake.contains(id));
    app.features.darkpages.frames.retain(|id, _| awake.contains(id));
}

/// Tells a tab's engine if what it draws changed. `live`: its page is already there (its blending changes too).
fn follow(app: &mut App, tab: u32, url: &str, live: bool) {
    let dark = wanted(app, url);
    if app.features.darkpages.told.get(&tab) == Some(&dark) {
        return;
    }
    let ui = app.ui();
    let frames: Vec<String> = app.features.darkpages.frames.get(&tab).map(|s| s.iter().cloned().collect()).unwrap_or_default();
    let Some(view) = app.tab_webview(tab) else { return };
    tell(view, ui, dark, live, &frames);
    app.features.darkpages.told.insert(tab, dark);
}

/// `frames`: the sessions of the frames from other sites in the page, told the same.
fn tell(view: &WebView, ui: Ui, dark: bool, live: bool, frames: &[String]) {
    for session in frames {
        crate::devtools::call_session(view, session, "Emulation.setAutoDarkModeOverride", &json!({"enabled": dark}));
    }
    crate::devtools::call(view, "Emulation.setAutoDarkModeOverride", &json!({"enabled": dark}), move |r| {
        if let Err(e) = r {
            ui.run(move |app| {
                if !std::mem::replace(&mut app.features.darkpages.refused, true) {
                    crate::problems::note(&format!("The web engine wouldn't draw a page {}: {e}",
                                                   if dark { "dark" } else { "light again" }));
                }
            });
        }
    });
    if live {
        let _ = view.evaluate_script(&darkmode::blend_js(dark));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engines_of_the_last_years_draw_it() {
        assert!(engine_can(Some("158.0.4370.61")));
        assert!(engine_can(Some("100.0.1185.36")));
        assert!(!engine_can(Some("99.0.1150.30")));
        assert!(!engine_can(Some("86.0.622.38")));
        assert!(engine_can(None), "unknown: taken to be new");
        assert!(engine_can(Some("not a version")));
    }
}
