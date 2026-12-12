//! Pelagic (Rust): a tabbed browser on the system's web engine (WebView2 on Windows, WebKitGTK on Linux).
//!
//! One window holds a "chrome" webview (tab strip, toolbar, bookmarks bar, from chrome.html) along the top and one
//! child webview per tab below it; only the active tab is visible. Webview callbacks run on the UI thread and
//! forward everything to the event loop as `Ev` messages, where `App` owns all state.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent_run;
mod apikeys;
mod crashes;
mod devtools;
mod dialogs;
mod downloads;
mod downloads_ui;
mod favicons;
mod features;
mod fullscreen;
mod guard;
mod intercept;
mod limiter;
mod localfiles;
mod more;
mod netproxy;
mod oauth;
mod openas;
mod pages_glue;
mod pagetools;
mod panel;
mod private;
mod problems;
mod resources;
mod rest;
mod session;
mod split;
mod store;
mod tabs;
mod translate;
mod workspaces;

use serde_json::{Value, json};
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use store::{INTERNAL_PREFIX, Store, display_url, is_internal, to_url};
use tao::{
    dpi::{LogicalPosition, LogicalSize, PhysicalPosition},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget},
    window::{Window, WindowBuilder},
};
use wry::{
    NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder,
    http::{Request, Response, header::CONTENT_TYPE},
};

/// What the app calls itself. (Its data folder, %LOCALAPPDATA%\Pelagic, keeps the short name.)
pub const APP_NAME: &str = "Pelagic: Project Manta";

const TOOLBAR_H: f64 = 76.0; // tab strip + toolbar
const MARKS_H: f64 = 28.0; // bookmarks bar
const INFOBAR_H: f64 = 36.0; // "Save password?" and similar bars
const FIND_H: f64 = 38.0; // the find bar (Ctrl+F)

/// Sent to every web page: forwards browser shortcuts to the app (pages can't see the app otherwise). The ones a
/// browser keeps for itself (tabs, windows, full screen) are taken before the page sees them; the others only when
/// the page didn't use the key itself (it didn't call preventDefault), so web apps keep their own Ctrl+F and Ctrl+S.
/// Keep the names in step with `shortcut` in chrome.html (a test checks that).
///
/// A page can send the app the same messages this script does, so only a key the user really pressed is passed on,
/// with a word the page can't see (guard.rs). The script runs before any other, and takes hold of everything it uses
/// then, so that the page can't put its own functions in their place.
const PAGE_SCRIPT: &str = r#"
(() => {
  'use strict';
  if (window.top !== window) return;
  const bridge = (window.chrome && window.chrome.webview)
    || (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.ipc);
  if (!bridge) return;
  const post = bridge.postMessage, apply = Reflect.apply, lower = String.prototype.toLowerCase;
  const listen = window.addEventListener, unlisten = window.removeEventListener;
  const prevent = Event.prototype.preventDefault, stop = Event.prototype.stopPropagation;
  const getter = (of, name) => Object.getOwnPropertyDescriptor(of.prototype, name).get;
  const keyOf = getter(KeyboardEvent, 'key'), ctrlOf = getter(KeyboardEvent, 'ctrlKey');
  const shiftOf = getter(KeyboardEvent, 'shiftKey'), altOf = getter(KeyboardEvent, 'altKey');
  const usedOf = getter(Event, 'defaultPrevented');
  const word = '__KEY_WORD__';
  // what was pressed; null for a key press a script made up, and for an event that isn't a KeyboardEvent
  const pressed = (e) => {
    if (!e.isTrusted) return null;
    try {
      const key = apply(keyOf, e, []);
      return {key, k: apply(lower, key, []), c: apply(ctrlOf, e, []), s: apply(shiftOf, e, []), a: apply(altOf, e, [])};
    } catch {
      return null;
    }
  };
  const reserved = ({key, k, c, s}) => {
    if (c && s && k === 't') return 'reopen';
    if (c && s && k === 'o') return 'bookmarks';
    if (c && s && k === 'a') return 'panel';
    if (c && s && k === 'l') return 'limiter';
    if (c && s && k === 'n') return 'private_window';
    if (c && s && k === 'w') return 'close_window';
    if (c && k === 't') return 'new_tab';
    if (c && k === 'w') return 'close';
    if (c && k === 'l') return 'address';
    if (c && k === 'd') return 'bookmark';
    if (c && k === 'h') return 'history';
    if (c && k === 'j') return 'downloads';
    if (c && key === 'Tab') return s ? 'prev_tab' : 'next_tab';
    if (c && key === 'PageDown') return s ? 'tab_move_right' : 'next_tab';
    if (c && key === 'PageUp') return s ? 'tab_move_left' : 'prev_tab';
    if (c && !s && key.length === 1 && key >= '1' && key <= '9') return 'tab_' + key;
    if (key === 'F12') return 'devtools';
    if (key === 'F11') return 'fullscreen';
    return '';
  };
  const optional = ({key, k, c, s, a}) => {
    if (c && !s && k === 'f') return 'find';
    if ((c && !s && k === 'g') || (key === 'F3' && !s)) return 'find_next';
    if ((c && s && k === 'g') || (key === 'F3' && s)) return 'find_prev';
    if (c && !s && k === 'u') return 'view_source';
    if (c && !s && k === 's') return 'save_page';
    if (c && !s && k === 'o') return 'open_file';
    if (c && s && k === 's') return 'screenshot';
    if (c && s && k === 'b') return 'bookmarks_bar';
    if (c && s && k === 'e') return 'split_view';
    if (c && s && key === 'Delete') return 'clear_data';
    if (c && !s && key === ',') return 'settings';
    if (a && s && !c && k === 'r') return 'reading_add';
    if (a && !c && key === 'Home') return 'home';
    if (key === 'F9') return 'reader';
    return '';
  };
  const send = (name, e) => {
    if (!name) return;
    apply(prevent, e, []);
    apply(stop, e, []);
    // (put together by hand: JSON.stringify would call a toJSON the page may have given every object)
    apply(post, bridge, ['{"cmd":"key","key":"' + name + '","word":"' + word + '"}']);
  };
  // The optional shortcuts wait for the page's own handlers. Listeners on the same target run in the order they were
  // added, so this one is added again at every key press (the capture phase comes first): it is then the last of the
  // page's handlers on `window` and sees a preventDefault from any of them.
  const late = (e) => {
    const p = pressed(e);
    if (p && !apply(usedOf, e, [])) send(optional(p), e);
  };
  apply(listen, window, ['keydown', (e) => {
    const p = pressed(e);
    if (!p) return;
    apply(unlisten, window, ['keydown', late]);
    apply(listen, window, ['keydown', late]);
    send(reserved(p), e);
  }, true]);
  apply(listen, window, ['keydown', late]);
})();
"#;

#[derive(Debug)]
pub enum Ev {
    /// IPC from a webview: `tab` is None for the chrome; `origin` is the sending page's URL.
    Ipc { tab: Option<u32>, origin: String, body: String },
    Title { tab: u32, title: String },
    Load { tab: u32, started: bool, url: String },
    /// A page (in tab `from`) asked for a new tab.
    OpenTab { url: String, background: bool, from: u32 },
    /// A page tried to open a blocked domain: show the blocked page instead.
    ShowBlocked { tab: u32, url: String, domain: String },
    /// A link on the blocked page ("blocked-back" / "blocked-unblock").
    BlockedAction { tab: u32, action: String },
    /// A request on this tab's page was blocked.
    BlockedCount { tab: u32 },
    /// Downloaded blocklists finished loading.
    ListsReady,
    /// IPC from the AI panel.
    PanelIpc { body: String },
    /// IPC from the resource limiter panel.
    LimiterIpc { body: String },
    /// The page text for an AI request arrived.
    AiPage { turn: u64, page: String },
    /// An AI reply (who, text) or an error, plus a usage line.
    AiDone { turn: u64, result: Result<(String, String), String>, usage: String },
    /// A step of the browsing agent (see agent_run.rs); `run` identifies the task it belongs to.
    Agent { run: u64, ev: agent_run::AgentEv },
    /// Typing into the focused field passed the safety check.
    AgentType { run: u64, tab: agent::TabId, text: String, plain: String, paste_js: String,
                format: Option<agent::TextFormat>, submit: bool, field: Value },
    /// Every 2 seconds (features::tick).
    Tick,
    /// A navigation check (features) wants this tab to show another page instead.
    Redirect { tab: u32, url: String },
    /// Runs on the UI thread with the app: how features get results back from callbacks and worker threads
    /// (see App::run_later / App::run_on_ui).
    Run(RunFn),
}

pub struct RunFn(pub Box<dyn FnOnce(&mut App) + Send>);

impl std::fmt::Debug for RunFn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RunFn")
    }
}

pub struct Tab {
    pub id: u32,
    /// Its page; None while the tab is asleep (rest.rs).
    pub view: Option<WebView>,
    pub rest: rest::Rest,
    pub title: String,
    pub url: String,
    pub loading: bool,
    /// How many pages it has started loading: tells a page from the one before it, even at the same address.
    pub loads: u64,
    pub blocked: u32,
    pub zoom: f64,
    /// The page's address, shared with the request interceptor (for third-party checks).
    pub page_url: Arc<Mutex<String>>,
    /// What the blocked page stands for: (address, blocked domain).
    pub blocked_target: Option<(String, String)>,
    /// The tab whose page opened this one.
    pub came_from: Option<u32>,
    /// A page has appeared in it.
    pub shown: bool,
    /// Pinned: at the start of the strip, small, without a close button (session.rs).
    pub pinned: bool,
    /// Its sound is turned off.
    pub muted: bool,
    /// Sound is coming out of it now.
    pub playing: bool,
}

impl Tab {
    /// Opened for a link, and no page ever appeared: if a download starts here, the tab has nothing else to show.
    pub fn only_for_download(&self) -> bool {
        self.came_from.is_some() && !self.shown
    }
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct DownloadItem {
    /// Its own for good (downloads::new_id).
    pub id: u32,
    /// The tab it started in.
    pub tab: u32,
    pub url: String,
    pub path: String,
    pub state: String, // see downloads::is_active
    pub started: f64,
    /// Bytes so far, and in all (0: unknown).
    pub received: u64,
    pub total: u64,
    /// Bytes per second while it runs.
    pub speed: f64,
    /// Why it failed or stopped.
    pub error: String,
    /// While "confirm": the engine's handle for the user's answer.
    #[serde(skip)]
    pub hold: Option<u64>,
    /// When the byte count was last taken, and what it was.
    #[serde(skip)]
    pub sampled: Option<(std::time::Instant, u64)>,
}

pub struct App {
    window: Window,
    chrome: WebView,
    /// The loads of chrome.html the toolbar still has to take (guard.rs).
    chrome_page: guard::OwnPage,
    tabs: Vec<Tab>,
    /// Closed tabs kept alive, out of sight, until their downloads finish.
    parked: Vec<Tab>,
    active: usize,
    /// Tabs picked besides the active one, to close together (tabs.rs).
    marked: std::collections::HashSet<u32>,
    next_id: u32,
    pub store: Arc<Mutex<Store>>,
    pub downloads: Arc<Mutex<Vec<DownloadItem>>>,
    proxy: EventLoopProxy<Ev>,
    context: WebContext,
    closed: Vec<String>,
    filters: intercept::Filters,
    blocklists: Arc<netfilter::Lists>,
    panel: Option<WebView>,
    panel_open: bool,
    panel_state: panel::PanelState,
    limiter: limiter::Limiter,
    /// The window is minimized: nothing of it can be seen.
    minimized: bool,
    /// Whether the window is being used at all (rest.rs).
    idle: rest::Idle,
    api_keys: panel::ApiKeys,
    agent: Option<agent::Agent>,
    agent_run: u64,
    agent_provider: Option<(ai::Provider, String, Arc<ai::Meter>)>,
    pending_confirm: Option<agent_run::Pending>,
    pub features: features::Features,
    /// Downloads shown as a bubble, a separate window or a tab (downloads_ui.rs).
    overlay: Option<WebView>,
    downloads_window: Option<downloads_ui::DownloadsWindow>,
    want_downloads_window: bool,
    infobar_open: std::cell::Cell<bool>,
    /// Which bar that is.
    infobar_id: std::cell::RefCell<String>,
    /// Closing was held back once because something couldn't be saved.
    warned_unsaved: bool,
    /// The tab whose page (a video, usually) is showing full screen: it gets the whole window, and the toolbar,
    /// bookmarks bar and side panels are put away until the page leaves full screen (fullscreen.rs).
    page_fs: Option<u32>,
    /// The window was made full screen for that page (so it goes back when the page is done), not already by F11.
    page_fs_window: bool,
    /// The find bar is showing (Ctrl+F), what it searches for, and whether capitals matter (pagetools.rs).
    find_open: std::cell::Cell<bool>,
    find_text: String,
    find_case: bool,
    /// The file the "Saved …" notice is about (pagetools.rs).
    last_saved: Option<PathBuf>,
    /// Ctrl+Shift+W: the window is to close, as if its close button had been pressed.
    want_quit: bool,
    /// Translated pages and the other state of the features from the Python Pelagic (more.rs).
    more: more::More,
}

fn content_rect(window: &Window, bar: bool, panel: bool) -> Rect {
    let scale = window.scale_factor();
    let size = window.inner_size().to_logical::<f64>(scale);
    let top = TOOLBAR_H + if bar { MARKS_H } else { 0.0 };
    let width = if panel { (size.width - panel::WIDTH).max(200.0) } else { size.width };
    Rect {
        position: LogicalPosition::new(0.0, top).into(),
        size: LogicalSize::new(width, (size.height - top).max(0.0)).into(),
    }
}

fn panel_rect(window: &Window, bar: bool) -> Rect {
    let scale = window.scale_factor();
    let size = window.inner_size().to_logical::<f64>(scale);
    let top = TOOLBAR_H + if bar { MARKS_H } else { 0.0 };
    let width = panel::WIDTH.min(size.width - 200.0).max(0.0);
    Rect {
        position: LogicalPosition::new(size.width - width, top).into(),
        size: LogicalSize::new(width, (size.height - top).max(0.0)).into(),
    }
}

fn chrome_rect(window: &Window, bar: bool) -> Rect {
    chrome_rect_with(window, bar, 0.0)
}

/// The toolbar's view: the tab strip, the toolbar, the bookmarks bar, and `rows` more height for the bars under them
/// (the notice bar, the find bar: `App::rows_h`).
fn chrome_rect_with(window: &Window, bar: bool, rows: f64) -> Rect {
    let scale = window.scale_factor();
    let size = window.inner_size().to_logical::<f64>(scale);
    let h = TOOLBAR_H + if bar { MARKS_H } else { 0.0 } + rows;
    Rect { position: LogicalPosition::new(0.0, 0.0).into(), size: LogicalSize::new(size.width, h).into() }
}

/// Moves a rect down by the height of the bars under the toolbar (`rows`, see `App::rows_h`).
fn below_infobar(mut r: Rect, rows: f64, window: &Window) -> Rect {
    if rows > 0.0 {
        let scale = window.scale_factor();
        let pos = r.position.to_logical::<f64>(scale);
        let size = r.size.to_logical::<f64>(scale);
        r.position = LogicalPosition::new(pos.x, pos.y + rows).into();
        r.size = LogicalSize::new(size.width, (size.height - rows).max(0.0)).into();
    }
    r
}

/// Where downloads are saved. Test runs may name another folder (PELAGIC_TEST_DOWNLOADS) to leave the user's alone.
fn downloads_dir() -> PathBuf {
    if test_offscreen()
        && let Some(dir) = std::env::var_os("PELAGIC_TEST_DOWNLOADS").filter(|d| !d.is_empty())
    {
        return PathBuf::from(dir);
    }
    dirs::download_dir().unwrap_or_else(|| PathBuf::from("."))
}

impl App {
    fn bar_visible(&self) -> bool {
        self.store.lock().unwrap().get_bool("bookmarks_bar", true)
    }

    /// The height of the bars under the toolbar that are showing: the notice bar and the find bar.
    pub(crate) fn rows_h(&self) -> f64 {
        (if self.infobar_open.get() { INFOBAR_H } else { 0.0 }) + (if self.find_open.get() { FIND_H } else { 0.0 })
    }

    fn home_url(&self) -> String {
        let store = self.store.lock().unwrap();
        let home = store.get_str("home");
        if home.is_empty() || home.starts_with("atlas:") { format!("{INTERNAL_PREFIX}start") } else { to_url(&store, &home) }
    }

    fn new_tab(&mut self, url: Option<String>, background: bool) {
        self.open_tab(url, background);
    }

    /// Opens a tab and returns its id (None if the web engine couldn't make one).
    fn open_tab(&mut self, url: Option<String>, background: bool) -> Option<u32> {
        let blank = url.is_none();
        let url = url.unwrap_or_else(|| format!("{INTERNAL_PREFIX}start"));
        let id = self.next_id;
        self.next_id += 1;
        let page_url = Arc::new(Mutex::new(String::new()));
        let view = self.build_view(id, &url, !background || self.tabs.is_empty(), page_url.clone())?;
        self.tabs.push(Tab { id, view: Some(view), rest: Default::default(), title: String::new(), url: url.clone(),
                             loading: true, loads: 0, blocked: 0, zoom: 1.0, page_url, blocked_target: None, came_from: None,
                             shown: false, pinned: false, muted: false, playing: false });
        if !background || self.tabs.len() == 1 {
            self.select(self.tabs.len() - 1);
        }
        self.render();
        if blank && !background {
            self.focus_address(true); // an empty tab: type straight into the address bar
        }
        Some(id)
    }

    /// Makes the web view that shows tab `id`'s page: for a new tab, or one waking from sleep.
    pub(crate) fn build_view(&mut self, id: u32, url: &str, visible: bool, page_url: Arc<Mutex<String>>) -> Option<WebView> {
        let p = self.proxy.clone();
        let (p1, p2, p3, p4, p6, p7) = (p.clone(), p.clone(), p.clone(), p.clone(), p.clone(), p.clone());
        let filters = self.filters.clone();
        let store = self.store.clone();
        let downloads = self.downloads.clone();
        let extra_scripts = self.features_init_scripts();
        let permissions = features::platform::perms::watch_for(self, id, page_url.clone());
        let intake = downloads::Intake {
            tab: id,
            dir: downloads_dir(),
            list: self.downloads.clone(),
            store: self.store.clone(),
            refused: features::platform::download_check(self),
            google: features::passwords::google_download_check(self),
            google_dir: self.store.lock().unwrap().root.clone(),
            page_url: page_url.clone(),
            expected: Default::default(),
            ui: self.ui(),
        };
        let ui_oauth = self.ui();
        let ui_dark = self.ui();
        // (the engine is told before the new page is drawn whether to draw it dark: features/darkpages.rs)
        let going = move |url: &str| {
            let url = url.to_string();
            ui_dark.run(move |app| features::darkpages::navigating(app, id, &url));
            true
        };
        let nav_checks = self.features_nav_checks();
        let p8 = p.clone();
        let bounds = self.page_rect();
        // the shortcut script goes in first: it takes hold of the engine's own functions before any script changes them
        let mut builder = WebViewBuilder::new_with_web_context(&mut self.context)
            .with_initialization_script(guard::page_script(PAGE_SCRIPT));
        for js in extra_scripts {
            builder = builder.with_initialization_script(js);
        }
        let builder = builder
            .with_url(url)
            .with_bounds(bounds)
            .with_visible(visible)
            .with_incognito(private::is_private()) // a private window's pages leave nothing behind
            .with_devtools(true)
            .with_hotkeys_zoom(true)
            .with_initialization_script_for_main_only(rest::TYPED_SCRIPT, false)
            .with_custom_protocol("pelagic".into(), move |_id, req: Request<Vec<u8>>| {
                pages_glue::serve(&store, &downloads, &req)
            })
            .with_ipc_handler(move |req: Request<String>| {
                let _ = p1.send_event(Ev::Ipc { tab: Some(id), origin: req.uri().to_string(), body: req.body().clone() });
            })
            .with_navigation_handler(move |url: String| {
                // Sign in with OpenRouter: the callback never loads; the app takes the code from it (oauth.rs)
                if oauth::is_callback(&url) {
                    ui_oauth.run(move |app| app.openrouter_callback(id, url));
                    return false;
                }
                if is_internal(&url) {
                    if let Some(action) = url.split("pelagic=").nth(1).filter(|a| a.starts_with("blocked-")) {
                        let action = action.split('&').next().unwrap_or("").to_string();
                        let _ = p6.send_event(Ev::BlockedAction { tab: id, action });
                        return false;
                    }
                    return going(&url);
                }
                if let Some(domain) = filters.blocked_domain(&intercept::host_of(&url)) {
                    let _ = p6.send_event(Ev::ShowBlocked { tab: id, url, domain });
                    return false;
                }
                for check in &nav_checks {
                    if let Some(instead) = check(id, &url) {
                        let _ = p8.send_event(Ev::Redirect { tab: id, url: instead });
                        return false;
                    }
                }
                going(&url)
            })
            .with_document_title_changed_handler(move |title| {
                let _ = p2.send_event(Ev::Title { tab: id, title });
            })
            .with_on_page_load_handler(move |ev, url| {
                let _ = p3.send_event(Ev::Load { tab: id, started: matches!(ev, PageLoadEvent::Started), url });
            })
            .with_new_window_req_handler(move |url, _features| {
                let _ = p4.send_event(Ev::OpenTab { url, background: false, from: id });
                NewWindowResponse::Deny
            });
        let (builder, intake) = downloads::connect(builder, intake);
        let (builder, permissions) = features::platform::perms::connect(builder, permissions);
        let view = match builder.build_as_child(&self.window) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("could not open a tab: {e}");
                return None;
            }
        };
        if let Err(e) = intercept::install(&view, self.filters.clone(), page_url.clone(), move || {
            let _ = p7.send_event(Ev::BlockedCount { tab: id });
        }) {
            eprintln!("ad blocking is unavailable in this tab: {e}");
        }
        if let Some(intake) = intake
            && let Err(e) = downloads::engine::watch(&view, intake)
        {
            eprintln!("downloads may not be listed or may not finish in this tab: {e}");
        }
        if let Some(watch) = permissions
            && let Err(e) = features::platform::perms::engine::watch(&view, watch)
        {
            eprintln!("this tab's permission requests aren't handled by Pelagic: {e}");
        }
        features::platform::perms::first_view(self, &view);
        #[cfg(windows)]
        if let Err(e) = watch_pane_key(&view, self.ui()) {
            eprintln!("F6 won't leave this tab's page for the toolbar: {e}");
        }
        #[cfg(windows)]
        if let Err(e) = fullscreen::watch(&view, id, self.ui()) {
            eprintln!("a video's full screen won't fill the window in this tab: {e}");
        }
        #[cfg(windows)]
        if let Err(e) = split::watch_focus(&view, id, self.ui()) {
            eprintln!("clicking the other half of a split view won't switch to its tab: {e}");
        }
        if let Err(e) = crashes::watch(&view, Some(id), self.ui()) {
            eprintln!("a crash of this tab's page won't be noticed: {e}");
        }
        features::darkpages::view_made(self, id, &view, url);
        self.slow_new_view(&view);
        Some(view)
    }

    /// F6 from a page: the keyboard goes to the question or notice in the toolbar if there is one, else to the
    /// address bar.
    fn focus_toolbar(&self) {
        let _ = self.chrome.focus();
        let _ = self.chrome.evaluate_script("window.focusToolbar && window.focusToolbar()");
    }

    /// Puts the cursor in the address bar with its text selected (`empty`: cleared, for a new tab).
    fn focus_address(&self, empty: bool) {
        let _ = self.chrome.focus();
        let _ = self.chrome.evaluate_script(&format!("window.focusAddress && window.focusAddress({empty})"));
    }

    fn index_of(&self, id: u32) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    fn select(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        if i != self.active {
            self.marked.clear(); // moving to another tab ends a selection
            self.find_close(); // so does the find bar: its highlights belong to the page being left
        }
        if self.page_fs.is_some_and(|id| id != self.tabs[i].id) {
            self.end_page_fullscreen(true); // another tab's page can't stay full screen behind this one
        }
        self.active = i;
        self.wake(i);
        // in a split view the tab beside this one stays on screen
        let beside = self.split_partner(i);
        if let Some(j) = beside {
            self.wake(j);
        }
        for (n, t) in self.tabs.iter().enumerate() {
            if n != i && Some(n) != beside && let Some(v) = &t.view {
                let _ = v.set_visible(false);
            }
        }
        if !self.minimized {
            self.show_tab(i);
            if let Some(j) = beside {
                self.show_tab(j);
            }
        }
        if self.more.split.is_some() || self.more.halved.get() {
            self.layout_content(); // (a split is laid out in halves, and the pages that were are given the whole page back)
        }
        if let Some(v) = &self.tabs[i].view {
            let _ = v.focus();
        }
        self.render();
        self.crash_bar_follow(); // so does the bar about a crashed or stuck page
        features::platform::perms::refresh(self); // a permission question belongs to the tab that asked
    }

    fn close(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        if self.page_fs == Some(self.tabs[i].id) {
            self.end_page_fullscreen(false); // its page is going away: the window goes back first
        }
        if i == self.active {
            self.find_close();
        }
        let tab = self.tabs.remove(i);
        self.more.tab_gone(tab.id); // (also ends a split view that the tab was half of)
        // closing a tab beside the one on screen leaves the selection; closing that one ends it
        let mut keep = if i == self.active { Default::default() } else { std::mem::take(&mut self.marked) };
        keep.remove(&tab.id);
        self.retire(tab);
        if self.tabs.is_empty() {
            self.new_tab(None, false);
            return;
        }
        let next = if self.active > i || self.active >= self.tabs.len() { self.active.saturating_sub(1) } else { self.active };
        self.select(next.min(self.tabs.len() - 1));
        self.marked = keep;
        self.render();
    }

    /// A tab that has left the strip: remembered for "reopen closed tab", then dropped, or parked while it downloads.
    fn retire(&mut self, tab: Tab) {
        features::platform::perms::tab_gone(self, tab.id);
        let downloading = self.tab_is_downloading(tab.id);
        // (a tab that only ever fetched a file isn't worth reopening: that would download it again)
        if !is_internal(&tab.url) && !(downloading && tab.only_for_download()) {
            self.closed.push(tab.url.clone());
        }
        if downloading {
            self.park(tab);
        }
    }

    fn current(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    fn layout(&self) {
        self.layout_overlay();
        let bar = self.bar_visible();
        if self.page_fs.is_none() {
            let _ = self.chrome.set_bounds(chrome_rect_with(&self.window, bar, self.rows_h()));
        }
        self.layout_content();
    }

    /// Where the tab on screen shows its page: below the toolbar and beside the side panel, or the whole window while
    /// a page is full screen (fullscreen.rs).
    fn page_rect(&self) -> Rect {
        if self.page_fs.is_some() {
            return self.window_rect();
        }
        below_infobar(content_rect(&self.window, self.bar_visible(), self.side_open()), self.rows_h(), &self.window)
    }

    fn layout_content(&self) {
        let bar = self.bar_visible();
        let ib = self.rows_h();
        let r = self.page_rect();
        // a split view puts its two pages side by side
        let halves = self.split_on_screen().map(|pair| (pair, split::halves(r, self.window.scale_factor())));
        self.more.halved.set(halves.is_some());
        for t in &self.tabs {
            let Some(v) = &t.view else { continue };
            let at = match &halves {
                Some(([left, _], (a, _))) if t.id == *left => *a,
                Some(([_, right], (_, b))) if t.id == *right => *b,
                _ => r,
            };
            let _ = v.set_bounds(at);
        }
        let side = below_infobar(panel_rect(&self.window, bar), ib, &self.window);
        let shown = self.page_fs.is_none(); // a full-screen page has the window to itself
        if let Some(p) = &self.panel {
            let _ = p.set_bounds(side);
            let _ = p.set_visible(self.panel_open && shown);
            resources::set_low_memory(p, !self.panel_open); // closed, it only keeps the conversation
        }
        if let Some(l) = &self.limiter.view {
            let _ = l.set_bounds(side);
            let _ = l.set_visible(shown);
        }
    }

    /// Shows or hides the AI panel (made the first time it's opened).
    fn toggle_panel(&mut self) {
        self.panel_open = !self.panel_open;
        if self.panel_open {
            self.limiter.view = None; // one panel at a time
        }
        if self.panel_open && self.panel.is_none() {
            let p = self.proxy.clone();
            let bounds = panel_rect(&self.window, self.bar_visible());
            let view = guard::OwnPage::first_load().lock(WebViewBuilder::new_with_web_context(&mut self.context))
                .with_html(include_str!("panel.html"))
                .with_bounds(bounds)
                .with_ipc_handler(move |req: Request<String>| {
                    let _ = p.send_event(Ev::PanelIpc { body: req.body().clone() });
                })
                .build_as_child(&self.window);
            match view {
                Ok(v) => self.panel = Some(v),
                Err(e) => {
                    eprintln!("could not open the AI panel: {e}");
                    self.panel_open = false;
                }
            }
        }
        self.layout();
        if self.panel_open {
            if let Some(p) = &self.panel {
                let _ = p.focus();
                let _ = p.evaluate_script("window.panel && window.panel.focus()");
            }
        }
    }

    fn render(&self) {
        let store = self.store.lock().unwrap();
        let cur = self.current();
        let url = cur.map(|t| t.url.clone()).unwrap_or_default();
        let web = url.starts_with("http://") || url.starts_with("https://");
        let groups = &self.features.platform.groups;
        let selected = self.selected_tabs();
        let workspace = workspaces::current(&store.get(workspaces::CURRENT_KEY));
        let state = json!({
            "tabs": self.tabs.iter().enumerate().map(|(n, t)| {
                let g = groups.of(t.id);
                json!({
                    "id": t.id,
                    "title": if t.title.is_empty() { display_url(&t.url) } else { t.title.clone() },
                    "url": display_url(&t.url),
                    "loading": t.loading,
                    "active": n == self.active,
                    "asleep": t.view.is_none(),
                    "selected": selected.contains(&t.id),
                    "pinned": t.pinned,
                    "muted": t.muted,
                    "playing": t.playing,
                    "host": favicons::host_of(&t.url),
                    "group": self.features_tab_group(t.id),
                    "groupId": g.map(|g| g.id.clone()),
                    "groupName": g.map(|g| g.name.clone()),
                    "groupColor": g.map(|g| g.color.clone()),
                    "collapsed": g.is_some_and(|g| g.collapsed),
                })
            }).collect::<Vec<_>>(),
            // tab groups (tab strip menus): all groups, the colours to pick from, "Keep tabs grouped by site"
            "groups": groups.items.iter().map(|g| json!({"id": g.id, "name": g.name, "color": g.color,
                                                         "collapsed": g.collapsed})).collect::<Vec<_>>(),
            "groupColors": agent::step::GROUP_COLORS.iter().map(|(n, c)| json!([n, c])).collect::<Vec<_>>(),
            "autoGroup": store.get_bool(features::platform::AUTO_GROUP_KEY, false),
            "url": display_url(&url),
            "canBack": true, "canForward": true,
            "canBookmark": web && !is_internal(&url),
            "bookmarked": store.is_bookmarked(&url),
            "blocked": cur.map(|t| t.blocked).unwrap_or(0),
            "downloadsWaiting": self.downloads.lock().map(|d| d.iter().filter(|i| i.state == "confirm").count()).unwrap_or(0),
            "limited": limiter::Limits::read(&store).any(),
            "barVisible": store.get_bool("bookmarks_bar", true),
            "translated": cur.is_some_and(|t| self.more.translated.contains(&t.id)),
            "translateTo": store.get_str("translate_to"),
            "languages": translate::LANGUAGES,
            "private": private::is_private(),
            "split": self.more.split,
            "workspace": workspace,
            "workspaces": workspaces::names(&workspaces::all(&store.get(workspaces::KEY)), &workspace),
            "bookmarks": store.bookmarks.iter().filter(|b| b.folder.is_none()).take(40)
                .map(|b| json!({"url": b.url, "title": b.title, "icon": favicons::data_uri(&store.root, &b.url)}))
                .collect::<Vec<_>>(),
        });
        let badge = if private::is_private() { " (Private)" } else { "" };
        let title = cur.map(|t| if t.title.is_empty() { format!("{APP_NAME}{badge}") } else { format!("{} - {APP_NAME}{badge}", t.title) });
        // The toolbar keeps each site's logo for the tab strip: it is sent once, when the site first has one.
        let mut icons = serde_json::Map::new();
        {
            let mut sent = self.more.icons_sent.borrow_mut();
            for t in &self.tabs {
                if let Some(host) = favicons::host_of(&t.url)
                    && !sent.contains(&host)
                    && let Some(uri) = favicons::data_uri(&store.root, &t.url)
                {
                    sent.insert(host.clone());
                    icons.insert(host, json!(uri));
                }
            }
        }
        drop(store);
        self.window.set_title(&title.unwrap_or_else(|| format!("{APP_NAME}{badge}")));
        let icons = if icons.is_empty() { String::new() } else { format!("window.siteIcons && window.siteIcons({});", Value::Object(icons)) };
        let _ = self.chrome.evaluate_script(&format!("{icons}window.render && window.render({state})"));
    }

    fn navigate_current(&mut self, url: &str) {
        if let Some(v) = self.current().and_then(|t| t.view.as_ref()) {
            let _ = v.load_url(url);
            let _ = v.focus();
        }
    }

    /// The web view of the tab on screen (it is never asleep).
    fn current_view(&self) -> Option<&WebView> {
        self.current().and_then(|t| t.view.as_ref())
    }

    /// Opens something the user asked for: an address, words to search for, or a file's path. (The AI agent and
    /// automations use `to_url`, which never turns text into a path on this computer.)
    fn open(&mut self, text: &str, new_tab: bool) {
        let url = openas::file_url(text).unwrap_or_else(|| to_url(&self.store.lock().unwrap(), text));
        if new_tab {
            self.new_tab(Some(url), false);
        } else {
            self.navigate_current(&url);
        }
    }

    /// Files and links passed on by another launch of Pelagic (openas.rs): open them and come to the front.
    pub(crate) fn open_forwarded(&mut self, targets: Vec<String>) {
        for t in &targets {
            self.open(t, true);
        }
        if !test_offscreen() {
            self.window.set_minimized(false);
            self.window.set_focus();
        }
    }

    fn run_key(&mut self, key: &str) {
        match key {
            "new_tab" => self.new_tab(None, false),
            "close" if self.selected_tabs().len() > 1 => self.close_selected(),
            "close" => self.close(self.active),
            "reopen" => {
                if let Some(u) = self.closed.pop() {
                    self.new_tab(Some(u), false);
                }
            }
            "address" => self.focus_address(false),
            "reload" => {
                let url = self.tabs.get(self.active).map(|t| t.url.clone()).unwrap_or_default();
                if let Some(v) = self.current_view() {
                    // a Markdown or text file Pelagic shows itself is read again, so changes made to it show
                    let _ = if localfiles::wants(&url) { v.load_url(&url) } else { v.reload() };
                }
            }
            "back" => self.script_current("history.back()"),
            "forward" => self.script_current("history.forward()"),
            "bookmark" => self.toggle_bookmark(),
            "history" => self.open("pelagic://history", true),
            "bookmarks" => self.open("pelagic://bookmarks", true),
            "downloads" => self.show_downloads(false),
            "next_tab" => self.select((self.active + 1) % self.tabs.len().max(1)),
            "prev_tab" => self.select((self.active + self.tabs.len().max(1) - 1) % self.tabs.len().max(1)),
            "panel" => self.toggle_panel(),
            "limiter" => self.toggle_limiter(),
            "print" => {
                if let Some(v) = self.current_view() {
                    let _ = v.print();
                }
            }
            // Automated tests only: the engine never lets a page go full screen in a test window (nobody can focus
            // it), so a test says the page did, and sees what the app does about it.
            "test_page_fullscreen_on" | "test_page_fullscreen_off" if test_offscreen() => {
                if let Some(id) = self.current().map(|t| t.id) {
                    self.page_fullscreen(id, key == "test_page_fullscreen_on");
                }
            }
            "fullscreen" if self.page_fs.is_some() => self.end_page_fullscreen(true), // F11 in a full-screen video
            "fullscreen" if !test_offscreen() => { // full screen would move a test window onto a monitor
                let full = self.window.fullscreen().is_some();
                self.window.set_fullscreen(if full { None } else { Some(tao::window::Fullscreen::Borderless(None)) });
            }
            "devtools" => {
                if let Some(t) = self.tabs.get_mut(self.active)
                    && let Some(v) = &t.view
                {
                    v.open_devtools();
                    t.rest.devtools = true;
                }
            }
            "zoom_in" | "zoom_out" | "zoom_reset" => {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.zoom = match key {
                        "zoom_in" => (t.zoom + 0.1).min(3.0),
                        "zoom_out" => (t.zoom - 0.1).max(0.3),
                        _ => 1.0,
                    };
                    if let Some(v) = &t.view {
                        let _ = v.zoom(t.zoom);
                    }
                }
            }
            "bookmarks_bar" => {
                let on = !self.bar_visible();
                self.store.lock().unwrap().set("bookmarks_bar", json!(on));
                self.layout();
                self.render();
            }
            "home" => {
                let home = self.home_url();
                self.navigate_current(&home);
            }
            "settings" => self.open("pelagic://settings", true),
            "about" => {
                let text = format!("{APP_NAME} {}: a tabbed browser with a built-in AI agent. It works with Gemini, Claude, OpenAI, \
                                    OpenRouter, Groq, Mistral, DeepSeek, xAI, Ollama and many more.", env!("CARGO_PKG_VERSION"));
                self.show_infobar("about", &text, &[("", "OK")]);
            }
            "close_window" => self.want_quit = true,
            "tab_move_left" | "tab_move_right" => self.move_tab(key == "tab_move_right"),
            // Ctrl+1 … Ctrl+8: that tab; Ctrl+9: the last one
            k if k.len() == 5 && k.starts_with("tab_") && k[4..].parse::<usize>().is_ok_and(|n| (1..=9).contains(&n)) => {
                let n: usize = k[4..].parse().unwrap_or(1);
                let i = if n == 9 { self.tabs.len().saturating_sub(1) } else { n - 1 };
                if i < self.tabs.len() {
                    self.select(i);
                }
            }
            other => self.run_tool_key(other),
        }
    }

    /// Ctrl+Shift+PageUp / PageDown: moves the tab on screen one place along the strip.
    fn move_tab(&mut self, right: bool) {
        let i = self.active;
        let j = if right { i + 1 } else { i.wrapping_sub(1) };
        if j >= self.tabs.len() || i >= self.tabs.len() {
            return;
        }
        self.tabs.swap(i, j);
        self.active = j;
        self.render();
    }

    fn script_current(&self, js: &str) {
        if let Some(v) = self.current_view() {
            let _ = v.evaluate_script(js);
        }
    }

    fn toggle_bookmark(&mut self) {
        let Some(t) = self.current() else { return };
        if is_internal(&t.url) || !(t.url.starts_with("http://") || t.url.starts_with("https://")) {
            return;
        }
        let (url, title) = (t.url.clone(), t.title.clone());
        self.store.lock().unwrap().toggle_bookmark(&url, &title);
        self.render();
    }

    fn on_chrome_ipc(&mut self, msg: &Value) {
        /// Menus (tab strip, group chips, puzzle button) are drawn in the chrome webview, which is only as tall as the
        /// toolbar: while one is open the chrome covers the whole window, raised above the tabs, with a snapshot of
        /// the page behind the menu (child webviews can't be see-through), and goes back on "popup_close".
        fn open_popup(app: &mut App, data: Value) {
            let ib = app.rows_h();
            let r = below_infobar(content_rect(&app.window, app.bar_visible(), app.side_open()), ib, &app.window);
            let scale = app.window.scale_factor();
            let (pos, size) = (r.position.to_logical::<f64>(scale), r.size.to_logical::<f64>(scale));
            let bx = json!({"x": pos.x, "y": pos.y, "w": size.width, "h": size.height});
            let show = move |app: &mut App, shot: Option<String>| {
                let win = app.window.inner_size().to_logical::<f64>(app.window.scale_factor());
                let full = Rect { position: LogicalPosition::new(0.0, 0.0).into(),
                                  size: LogicalSize::new(win.width, win.height).into() };
                let _ = app.chrome.set_bounds(full);
                #[cfg(windows)]
                unsafe {
                    // child webviews stack in creation order (tabs above the chrome): bring the chrome to the top
                    use windows::Win32::UI::WindowsAndMessaging::{HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos};
                    use wry::WebViewExtWindows;
                    let mut h = windows::Win32::Foundation::HWND::default();
                    if app.chrome.controller().ParentWindow(&mut h).is_ok() {
                        let _ = SetWindowPos(h, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                }
                let _ = app.chrome.focus();
                let shot = shot.map(|s| format!("data:image/jpeg;base64,{s}"));
                let _ = app.chrome.evaluate_script(&format!("window.popupReady && window.popupReady({})",
                                                            json!({"shot": shot, "box": bx, "data": data})));
            };
            let ui = app.ui();
            match app.current_view() {
                Some(v) => devtools::call(v, "Page.captureScreenshot", &json!({"format": "jpeg", "quality": 80}),
                                          move |r| {
                    let shot = r.ok().and_then(|j| serde_json::from_str::<Value>(&j).ok())
                        .and_then(|v| v["data"].as_str().map(String::from));
                    ui.run(move |app| show(app, shot));
                }),
                None => show(app, None),
            }
        }
        let cmd = msg["cmd"].as_str().unwrap_or("");
        let id = msg["id"].as_u64().map(|v| v as u32);
        match cmd {
            "ready" => {
                self.more.icons_sent.borrow_mut().clear(); // the toolbar has just started: it has no logos yet
                self.render();
                // the first tab was made before the toolbar could take the cursor
                if self.current().is_some_and(|t| is_internal(&t.url) && display_url(&t.url).is_empty()) {
                    self.focus_address(true);
                }
            }
            "new_tab" => self.new_tab(None, false),
            "select" => {
                if let Some(i) = id.and_then(|id| self.index_of(id)) {
                    self.marked.clear(); // a plain click ends a selection
                    self.select(i);
                }
            }
            "tab_mark" => id.into_iter().for_each(|id| self.tab_mark(id)),
            "tab_mark_run" => id.into_iter().for_each(|id| self.tab_mark_run(id)),
            "tab_unmark" => self.tab_unmark(),
            "close_selected" => self.close_selected(),
            "close_others" => id.into_iter().for_each(|id| self.close_others(id)),
            "close_right" => id.into_iter().for_each(|id| self.close_to_the_right(id)),
            "close" => {
                if let Some(i) = id.and_then(|id| self.index_of(id)) {
                    self.close(i);
                }
            }
            "navigate" => {
                let text = msg["text"].as_str().unwrap_or("").to_string();
                self.open(&text, msg["newTab"].as_bool().unwrap_or(false));
            }
            "open" => {
                let url = msg["url"].as_str().unwrap_or("").to_string();
                self.open(&url, msg["newTab"].as_bool().unwrap_or(false));
            }
            "back" | "forward" | "reload" | "bookmark" | "panel" | "limiter" | "about" => self.run_key(cmd),
            // the find bar (pagetools.rs)
            "find" => {
                let text = msg["text"].as_str().unwrap_or("").to_string();
                self.find_run(&text, msg["dir"].as_str().unwrap_or("new"), msg["cs"].as_bool().unwrap_or(false));
            }
            "find_close" => self.find_close(),
            "translate" => self.translate_page(msg["lang"].as_str().unwrap_or("")),
            "sleep_tab" => {
                if let Some(Err(why)) = id.map(|id| self.sleep_tab(id, rest::Asked::ByUser)) {
                    self.show_infobar("stays-awake", &format!("That tab stays awake: {why}."), &[("", "OK")]);
                }
            }
            "home" => {
                let home = self.home_url();
                self.navigate_current(&home);
            }
            "suggest" => {
                let text = msg["text"].as_str().unwrap_or("");
                let items = self.store.lock().unwrap().suggest(text, 8);
                let _ = self.chrome.evaluate_script(&format!("window.suggestions({})", json!(items)));
            }
            "focus_page" => {
                if let Some(v) = self.current_view() {
                    let _ = v.focus();
                }
            }
            c if c.starts_with("group_") || c == "ungroup_tabs" => {
                if features::platform::internal_command(self, msg).is_some() {
                    self.unpin_grouped(); // a tab put in a group is no longer pinned
                    self.render();
                }
            }
            // tab menu and strip (session.rs)
            "tab_split" => id.into_iter().for_each(|id| self.split_with(id)),
            // workspaces (workspaces.rs)
            "workspace_switch" => self.workspace_switch(msg["name"].as_str().unwrap_or("")),
            "workspace_new" => self.workspace_new(msg["name"].as_str().unwrap_or("")),
            "workspace_rename" => self.workspace_rename(msg["name"].as_str().unwrap_or("")),
            "workspace_delete" => self.workspace_delete(msg["name"].as_str().unwrap_or("")),
            "tab_pin" => id.into_iter().for_each(|id| self.pin_tab(id, msg["on"].as_bool().unwrap_or(true))),
            "tab_mute" => id.into_iter().for_each(|id| self.mute_tab(id, msg["muted"].as_bool().unwrap_or(true))),
            "tab_duplicate" => id.into_iter().for_each(|id| self.duplicate_tab(id)),
            "tab_new_after" => id.into_iter().for_each(|id| self.new_tab_after(id)),
            "tab_reload" => id.into_iter().for_each(|id| self.reload_tab(id)),
            "tab_move" => {
                if let (Some(id), Some(to)) = (id, msg["to"].as_u64()) {
                    self.move_tab_to(id, to as usize);
                }
            }
            "popup" => {
                if msg["ext"].as_bool().unwrap_or(false) {
                    features::userscripts::puzzle_menu(self, |app, data| open_popup(app, data));
                } else if msg["kind"].as_str() == Some("main") {
                    // the ⋮ menu: the page's zoom and the profile's name
                    let zoom = self.current().map(|t| t.zoom).unwrap_or(1.0);
                    let profile = features::platform::current_profile_name(self);
                    open_popup(self, json!({"zoom": zoom, "profile": profile}));
                } else {
                    open_popup(self, Value::Null);
                }
            }
            "popup_close" => self.layout(),
            "ext_toggle" | "ext_dark_site" | "ext_run_command" => {
                features::userscripts::internal_command(self, msg);
            }
            "menu" => self.show_infobar("menu", "", &[
                ("pelagic://settings", "Settings"), ("pelagic://passwords", "Passwords"), ("pelagic://extensions", "Extensions"),
                ("pelagic://automations", "Automations"), ("pelagic://sync", "Sync"), ("pelagic://profiles", "Profiles"),
                ("", "Close")]),
            "infobar" => {
                let (id, c) = (msg["id"].as_str().unwrap_or("").to_string(), msg["choice"].as_str().unwrap_or("").to_string());
                self.hide_infobar(&id);
                if id == "menu" {
                    if !c.is_empty() {
                        self.open(&c, true);
                    }
                    return;
                }
                if id == "saved" {
                    self.saved_choice(&c);
                    return;
                }
                if id == crashes::CRASH_BAR || id == crashes::HUNG_BAR {
                    self.crash_bar(&id, &c);
                    return;
                }
                self.features_infobar(&id, &c);
            }
            "adblock_toggle" => {
                // pause or resume the ad blocker on this site
                let Some(host) = self.current().map(|t| intercept::host_of(&t.url)) else { return };
                if host.is_empty() {
                    return;
                }
                {
                    let mut store = self.store.lock().unwrap();
                    let mut allow: Vec<String> = store.get("adblock_allow").as_array().into_iter().flatten()
                        .filter_map(|v| v.as_str().map(String::from)).collect();
                    if netfilter::adblock::paused_on(&host, &allow) {
                        // paused here (maybe for a parent domain): resume for this host and its parents
                        allow.retain(|a| !(host == *a || host.ends_with(&format!(".{a}"))));
                    } else {
                        allow.push(host);
                    }
                    store.set("adblock_allow", json!(allow));
                }
                self.run_key("reload");
            }
            "key" => {
                let k = msg["key"].as_str().unwrap_or("").to_string();
                self.run_key(&k);
            }
            _ => {}
        }
    }

    fn on_tab_ipc(&mut self, tab: u32, origin: &str, msg: &Value) {
        let cmd = msg["cmd"].as_str().unwrap_or("");
        if cmd == "key" {
            // a shortcut the user pressed in the page; one the page asks for itself lacks the script's word (guard.rs)
            if let Some(k) = guard::page_key(msg) {
                self.run_key(k);
            }
            return;
        }
        if tab == downloads_ui::OVERLAY_TAB && cmd == "overlay_close" {
            self.hide_overlay();
            return;
        }
        if cmd == "typed" {
            self.page_was_typed_in(tab);
            return;
        }
        if !is_internal(origin) {
            self.features_page_message(tab, origin, msg);
            return; // only Pelagic's own pages can do more
        }
        let _ = tab;
        let effect = pages_glue::handle(self, msg);
        match effect {
            pages_glue::Effect::None => {}
            pages_glue::Effect::Open { url, new_tab } => self.open(&url, new_tab),
            pages_glue::Effect::Refresh(name) => self.refresh_internal(name),
            pages_glue::Effect::Render => self.render(),
            pages_glue::Effect::Layout => {
                self.layout();
                self.render();
            }
        }
    }

    fn domain_settings(&self) -> netfilter::DomainSettings {
        let store = self.store.lock().unwrap();
        let list = |k: &str| -> Vec<String> {
            store.get(k).as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
        };
        netfilter::DomainSettings {
            enabled: store.get_bool("domain_block", true),
            blocked_domains: list("blocked_domains"),
            allowed_domains: list("allowed_domains"),
            blocklist_urls: list("blocklist_urls"),
        }
    }

    /// The blocked-domain settings changed (or downloaded lists arrived): rebuild the blocker.
    pub fn refresh_domains(&mut self) {
        let settings = self.domain_settings();
        if let Ok(mut d) = self.filters.domains.lock() {
            if d.urls() != settings.blocklist_urls.as_slice() {
                d.update_lists(&settings, &self.blocklists, false);
            } else {
                d.refresh(&settings, &self.blocklists);
            }
        }
    }

    fn unblock_domain(&mut self, domain: &str) {
        let mut settings = self.domain_settings();
        if let Ok(mut d) = self.filters.domains.lock() {
            d.remove(&mut settings, &self.blocklists, domain);
        }
        let mut store = self.store.lock().unwrap();
        store.set("blocked_domains", json!(settings.blocked_domains));
        store.set("allowed_domains", json!(settings.allowed_domains));
    }

    /// Shows a bar under the toolbar (e.g. "Save password?") with buttons; a press calls features::infobar(id, cmd).
    /// `buttons` are (cmd, label) pairs. Call hide_infobar(id) to take it away.
    pub fn show_infobar(&self, id: &str, text: &str, buttons: &[(&str, &str)]) {
        *self.infobar_id.borrow_mut() = id.to_string();
        let b: Vec<Value> = buttons.iter().map(|(c, l)| json!({"cmd": c, "label": l})).collect();
        let _ = self.chrome.evaluate_script(&format!("window.infobar && window.infobar({})",
                                                     json!({"id": id, "text": text, "buttons": b})));
        let bar = self.bar_visible();
        self.infobar_open.set(true);
        let _ = self.chrome.set_bounds(chrome_rect_with(&self.window, bar, self.rows_h()));
        self.layout_content();
    }

    pub fn hide_infobar(&self, id: &str) {
        {
            let mut showing = self.infobar_id.borrow_mut();
            if !showing.is_empty() && *showing != id {
                return; // a later bar took its place: that one stays
            }
            showing.clear();
        }
        let _ = self.chrome.evaluate_script(&format!("window.infobar && window.infobar({})", json!({"id": id, "hide": true})));
        self.infobar_open.set(false);
        self.layout();
    }

    /// The id of the info bar on screen ("" when there is none).
    pub fn infobar_showing(&self) -> String {
        self.infobar_id.borrow().clone()
    }

    /// The tab currently shown, and its id.
    pub fn active_tab_id(&self) -> Option<u32> {
        self.tabs.get(self.active).map(|t| t.id)
    }

    /// The webview of a tab, by id (for features that run scripts in pages).
    pub fn tab_webview(&self, tab: u32) -> Option<&WebView> {
        self.tabs.iter().find(|t| t.id == tab).and_then(|t| t.view.as_ref())
    }

    /// The URL a tab is showing.
    pub fn tab_url(&self, tab: u32) -> Option<String> {
        self.tabs.iter().find(|t| t.id == tab).map(|t| t.url.clone())
    }

    pub fn event_proxy(&self) -> EventLoopProxy<Ev> {
        self.proxy.clone()
    }

    /// A handle any thread or webview callback can use to run code on the UI thread with the app.
    pub fn ui(&self) -> Ui {
        Ui(self.proxy.clone())
    }

    /// A page finished loading: if its site has no cached logo yet, ask the page which icon it uses and fetch it.
    fn learn_favicon(&self, tab: u32, url: &str) {
        let Some(host) = favicons::host_of(url) else { return };
        let root = self.store.lock().unwrap().root.clone();
        if favicons::cached(&root, &host).is_some() {
            return;
        }
        let Some(view) = self.tab_webview(tab) else { return };
        let ui = self.ui();
        let raw_host = intercept::host_of(url);
        let _ = view.evaluate_script_with_callback(favicons::PAGE_ICONS_JS, move |raw| {
            let hints: Vec<String> = serde_json::from_str::<String>(&raw).ok()
                .and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
            let ui2 = ui.clone();
            favicons::fetch(root.clone(), raw_host.clone(), hints, move || ui2.run(|app| app.render()));
        });
    }

    /// At start: fetch logos for bookmarked sites and homepage shortcuts that don't have one yet.
    fn prefetch_favicons(&self) {
        let store = self.store.lock().unwrap();
        let root = store.root.clone();
        let mut urls: Vec<String> = store.bookmarks.iter().map(|b| b.url.clone()).collect();
        urls.extend(store.get("home_shortcuts").as_array().into_iter().flatten()
            .filter_map(|s| s["url"].as_str().map(String::from)));
        drop(store);
        let mut seen = std::collections::HashSet::new();
        for u in urls {
            let Some(h) = favicons::host_of(&u) else { continue };
            if !seen.insert(h.clone()) || favicons::cached(&root, &h).is_some() || favicons::known_missing(&root, &h) {
                continue;
            }
            let ui = self.ui();
            favicons::fetch(root.clone(), intercept::host_of(&u), vec![], move || ui.run(|app| app.render()));
        }
    }

    fn push_page(&self, tab: u32, url: &str) {
        if let Some(v) = self.tab_webview(tab) {
            let _ = v.load_url(url);
        }
    }

    pub fn push_to_tab(&self, tab: u32, js: &str) {
        if let Some(v) = self.tab_webview(tab) {
            let _ = v.evaluate_script(js);
        }
    }

    /// Writes what is waiting to be written, and says if something couldn't be saved or loaded.
    fn save_tick(&mut self) {
        self.session_save();
        self.window_save();
        let (problems, stuck) = {
            let Ok(mut store) = self.store.lock() else { return };
            store.autosave();
            (store.take_problems(), store.stuck())
        };
        if !stuck {
            self.warned_unsaved = false; // all well again: closing should warn anew if saving fails another time
        }
        if !problems.is_empty() {
            self.show_infobar("saving", &problems.join(" "), &[("", "OK")]);
        }
    }

    /// The window is being closed: false to stay open, because changes couldn't be saved and the user hasn't been
    /// told yet.
    fn saved_for_exit(&mut self) -> bool {
        let unsaved = {
            let Ok(mut store) = self.store.lock() else { return true };
            store.flush();
            store.take_problems();
            store.unsaved()
        };
        if unsaved.is_empty() || std::mem::replace(&mut self.warned_unsaved, true) {
            return true;
        }
        let text = format!("Pelagic couldn't save your {}. Close the window again to quit without saving.", unsaved.join(" and "));
        self.show_infobar("saving", &text, &[("", "OK")]);
        false
    }

    /// Re-render any open internal page with this name (e.g. downloads as they progress).
    fn refresh_internal(&self, name: &str) {
        let target = format!("{INTERNAL_PREFIX}{name}");
        for t in &self.tabs {
            // (a sleeping page is drawn afresh when it wakes)
            if t.url.starts_with(&target) && !t.loading && let Some(v) = &t.view {
                let _ = v.reload();
            }
        }
    }

    fn handle(&mut self, ev: Ev) {
        match ev {
            Ev::Ipc { tab, origin, body } => {
                let Ok(msg) = serde_json::from_str::<Value>(&body) else { return };
                match tab {
                    None => self.on_chrome_ipc(&msg),
                    Some(id) => self.on_tab_ipc(id, &origin, &msg),
                }
            }
            Ev::Title { tab, title } => {
                if let Some(i) = self.index_of(tab) {
                    self.tabs[i].title = title.clone();
                    let url = self.tabs[i].url.clone();
                    self.store.lock().unwrap().set_history_title(&url, &title);
                    self.render();
                }
            }
            Ev::Load { tab, started, url } => {
                // (the page Pelagic shows for a Markdown or text file stands for the file)
                let url = localfiles::shown_as(&url).unwrap_or(url);
                if let Some(i) = self.index_of(tab) {
                    let t = &mut self.tabs[i];
                    t.loading = started;
                    t.shown |= started && url != "about:blank";
                    t.url = url.clone();
                    if let Ok(mut p) = t.page_url.lock() {
                        *p = url.clone();
                    }
                    if started {
                        t.loads += 1;
                        t.blocked = 0;
                        t.rest.typed = false; // a new page: nothing typed into it yet
                        self.more.page_changed(tab); // and not translated
                        self.crash_page_started(tab); // nor stuck
                    } else if !std::mem::take(&mut t.rest.quiet_load) && !private::is_private() {
                        // (loading again after sleep is not a new visit; and a private window keeps no history)
                        let title = t.title.clone();
                        self.store.lock().unwrap().add_history(&url, &title);
                    }
                    self.features_page_load(tab, &url, !started);
                    if !started {
                        self.learn_favicon(tab, &url);
                    }
                    self.render();
                }
            }
            Ev::OpenTab { url, background, from } => {
                if let Some(id) = self.open_tab(Some(url), background)
                    && let Some(i) = self.index_of(id)
                {
                    self.tabs[i].came_from = Some(from);
                }
            }
            Ev::Tick => {
                self.save_tick();
                self.downloads_tick();
                self.rest_tick();
                self.limiter_tick();
                self.features_tick();
            }
            Ev::Run(f) => (f.0)(self),
            Ev::Redirect { tab, url } => {
                if let Some(v) = self.tab_webview(tab) {
                    let _ = v.load_url(&url);
                }
            }
            Ev::ShowBlocked { tab, url, domain } => {
                if let Some(i) = self.index_of(tab) {
                    let host = intercept::host_of(&url);
                    let page = format!("{INTERNAL_PREFIX}blocked?host={}&domain={}", urlencoding::encode(&host),
                                       urlencoding::encode(&domain));
                    self.tabs[i].blocked_target = Some((url, domain));
                    self.push_page(tab, &page);
                }
            }
            Ev::BlockedAction { tab, action } => {
                let Some(i) = self.index_of(tab) else { return };
                // only the blocked page's own links count: any page can send its tab to an address that looks like one
                if !display_url(&self.tabs[i].url).starts_with("pelagic://blocked") {
                    return;
                }
                let target = self.tabs[i].blocked_target.clone();
                if action == "blocked-unblock" {
                    if let Some((url, domain)) = target {
                        self.unblock_domain(&domain);
                        self.push_page(tab, &url);
                    }
                } else {
                    self.push_to_tab(tab, "history.length > 1 ? history.back() : location.replace('http://pelagic.localhost/start')");
                }
            }
            Ev::BlockedCount { tab } => {
                if let Some(i) = self.index_of(tab) {
                    self.tabs[i].blocked += 1;
                    if i == self.active {
                        self.render();
                    }
                }
            }
            Ev::ListsReady => self.refresh_domains(),
            Ev::PanelIpc { body } => {
                if let Ok(msg) = serde_json::from_str::<Value>(&body) {
                    self.on_panel_ipc(&msg);
                }
            }
            Ev::LimiterIpc { body } => {
                if let Ok(msg) = serde_json::from_str::<Value>(&body) {
                    self.on_limiter_ipc(&msg);
                }
            }
            Ev::AiPage { turn, page } => self.ai_page(turn, page),
            Ev::AiDone { turn, result, usage } => self.ai_done(turn, result, usage),
            Ev::Agent { run, ev } => self.on_agent_ev(run, ev),
            Ev::AgentType { run, tab, text, plain, paste_js, format, submit, field } => {
                if run == self.agent_run && self.agent.is_some() {
                    self.agent_type(tab, text, plain, paste_js, format, submit, field);
                }
            }
        }
    }
}

fn main() -> wry::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // started again by a Pelagic whose web engine stopped (crashes.rs): that one closes first, then this one takes over
    if let Some(pid) = crashes::after_pid(&args) {
        crashes::wait_for_exit(pid, std::time::Duration::from_secs(20));
    }
    let engine_restarted = args.iter().any(|a| a == crashes::RESTARTED_ARG);
    // files and addresses to open ("Open with" passes them here)
    let targets: Vec<String> = args.iter().filter(|a| !a.starts_with('-')).map(|a| openas::launch_target(a)).collect();
    if !targets.is_empty() && openas::forward(&store::data_dir(), &targets) {
        return Ok(()); // Pelagic is already running: it has them now
    }
    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let store = Store::open(store::data_dir());
    let root = store.root.clone();
    problems::start(&root); // (from here on, crashes are written down)
    let private = private::is_private();
    if private {
        private::mark_in_use(&root);
    } else {
        std::thread::spawn(private::sweep_old); // folders of private windows that didn't get to clean up
    }
    netproxy::apply(&store.get("proxy")); // before any other thread or web view: it changes the environment
    // (a private window shares the filter lists of the profile it came from: public lists, nothing about the user)
    let lists_root = private::parent_home().filter(|_| private).unwrap_or_else(|| root.clone());
    let lists = netfilter::FilterLists::new(lists_root.join("adblock"));
    lists.load(false);
    let blocklists = netfilter::Lists::new(lists_root.join("blocklists"));
    let ready = proxy.clone();
    blocklists.set_on_ready(move || {
        let _ = ready.send_event(Ev::ListsReady);
    });
    // PELAGIC_TEST_OFFSCREEN=1 (automated tests): the window renders far off screen, out of the taskbar and without
    // taking focus, so test runs never pop up on the user's desktop (or only on the monitor PELAGIC_TEST_SCREEN names)
    let offscreen = test_offscreen();
    let mut wb = WindowBuilder::new()
        .with_title(APP_NAME)
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(480.0, 320.0));
    // the size and place of last time (not in test runs, which build their window off screen)
    let saved_window = (!offscreen && !private).then(|| session::WindowState::from_json(&store.get(session::WINDOW_KEY))).flatten();
    if let Some(w) = saved_window {
        wb = wb.with_inner_size(LogicalSize::new(w.w, w.h));
        let screens: Vec<(i32, i32, u32, u32)> = event_loop.available_monitors()
            .map(|m| (m.position().x, m.position().y, m.size().width, m.size().height)).collect();
        if w.on_a_screen(&screens) {
            wb = wb.with_position(PhysicalPosition::new(w.x, w.y));
        }
        wb = wb.with_maximized(w.maximized);
    }
    if offscreen {
        wb = hidden_for_tests(wb);
    }
    #[cfg(windows)]
    {
        use tao::platform::windows::IconExtWindows;
        if let Ok(icon) = tao::window::Icon::from_resource(1, None) {
            wb = wb.with_window_icon(Some(icon));
        }
    }
    let window = wb.build(&event_loop).expect("window");
    if offscreen {
        show_off_screen(&window, true);
    }
    // the processor cap's job, before the web engine starts: the engine and everything it starts are born in it
    let cpu_cap = resources::CpuCap::new();
    let mut context = WebContext::new(Some(root.join("webview")));
    let bar = store.get_bool("bookmarks_bar", true);
    let pc = proxy.clone();
    let chrome_page = guard::OwnPage::first_load();
    let chrome = chrome_page.lock(WebViewBuilder::new_with_web_context(&mut context))
        .with_html(include_str!("chrome.html"))
        .with_bounds(chrome_rect(&window, bar))
        .with_ipc_handler(move |req: Request<String>| {
            let _ = pc.send_event(Ev::Ipc { tab: None, origin: req.uri().to_string(), body: req.body().clone() });
        })
        .build_as_child(&window)?;
    let store = Arc::new(Mutex::new(store));
    let mut app = App {
        window,
        chrome,
        chrome_page,
        tabs: vec![],
        parked: vec![],
        active: 0,
        marked: Default::default(),
        next_id: 1,
        store: store.clone(),
        downloads: Arc::new(Mutex::new(vec![])),
        proxy,
        context,
        closed: vec![],
        filters: intercept::Filters {
            store,
            lists,
            domains: Arc::new(Mutex::new(netfilter::DomainBlocker::new(&Default::default(), &blocklists))),
        },
        blocklists,
        panel: None,
        panel_open: false,
        panel_state: Default::default(),
        limiter: Default::default(),
        minimized: false,
        idle: Default::default(),
        api_keys: Default::default(),
        agent: None,
        agent_run: 0,
        agent_provider: None,
        pending_confirm: None,
        features: Default::default(),
        overlay: None,
        downloads_window: None,
        want_downloads_window: false,
        infobar_open: std::cell::Cell::new(false),
        infobar_id: Default::default(),
        warned_unsaved: false,
        page_fs: None,
        page_fs_window: false,
        find_open: std::cell::Cell::new(false),
        find_text: String::new(),
        find_case: false,
        last_saved: None,
        want_quit: false,
        more: Default::default(),
    };
    app.refresh_domains();
    if let Err(e) = crashes::watch(&app.chrome, None, app.ui()) {
        eprintln!("a crash of the toolbar or of the web engine won't be noticed: {e}");
    }
    app.more.engine_restarted = engine_restarted.then(std::time::Instant::now);
    load_api_keys(&app.api_keys, &root);
    app.limiter_start(cpu_cap);
    let only_one = openas::listen(&root, app.ui());
    // The tabs of last time come back (not in a private window, nor in a second Pelagic on the same profile: the
    // first one keeps them). Files and addresses the app was started with open after them.
    app.more.session_on = only_one && !private;
    let restored = app.more.session_on && app.session_restore();
    if targets.is_empty() {
        if !restored {
            app.new_tab(None, false);
        }
    } else {
        for t in targets {
            app.open(&t, true);
        }
    }
    app.engine_restart_notice(); // (before the crash notice, which it stands in for)
    app.session_crash_notice(restored);
    #[cfg(windows)]
    openas::windows_apps::rename_old_entries();
    app.features_start();
    if only_one {
        features::passwords::remove_leftover_exports(&mut app);
    }
    app.prefetch_favicons();
    let ticker = app.proxy.clone();
    std::thread::spawn(move || {
        while ticker.send_event(Ev::Tick).is_ok() {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    });

    event_loop.run(move |event, _target: &EventLoopWindowTarget<Ev>, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent { window_id, event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }, .. }
                if window_id == app.main_window_id() => {
                    app.check_minimized();
                    app.layout();
                }
            Event::WindowEvent { window_id, event: WindowEvent::Focused(true), .. } if window_id == app.main_window_id() => {
                app.check_minimized();
                app.settle_tick(); // back in use: everything at once, not at the next tick
            }
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } if window_id != app.main_window_id() => {
                app.close_side_window(window_id);
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                if app.saved_for_exit() {
                    app.limiter_exit();
                    app.features_exit();
                    app.session_exit();
                    app.store.lock().unwrap().flush();
                    app.private_exit();
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(ev) => {
                app.handle(ev);
                if app.want_downloads_window {
                    app.open_downloads_window(_target);
                }
                // (quit_now: the web engine is gone, and with it any way to ask about unsaved changes)
                if std::mem::take(&mut app.more.quit_now) || (std::mem::take(&mut app.want_quit) && app.saved_for_exit()) {
                    app.limiter_exit();
                    app.features_exit();
                    app.session_exit();
                    app.store.lock().unwrap().flush();
                    app.private_exit();
                    *control_flow = ControlFlow::Exit;
                }
            }
            _ => {}
        }
    });
}

/// F6 on a page moves the keyboard to the toolbar. It is taken from the engine's own key events, not from the page
/// script that forwards the other shortcuts: a page can send what that script sends, and one that could move the
/// keyboard onto a permission question could talk the user into answering it.
#[cfg(windows)]
fn watch_pane_key(view: &WebView, ui: Ui) -> Result<(), String> {
    use webview2_com::AcceleratorKeyPressedEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN};
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_F6;
    use wry::WebViewExtWindows;
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let (mut kind, mut key) = (COREWEBVIEW2_KEY_EVENT_KIND::default(), 0u32);
        // SAFETY: the arguments are the engine's, valid during the call
        unsafe {
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut key)?;
            if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && key == u32::from(VK_F6.0) {
                args.SetHandled(true)?;
                ui.run(|app| app.focus_toolbar());
            }
        }
        Ok(())
    }));
    let mut token = Default::default();
    // SAFETY: called on the UI thread, which owns the web view
    unsafe { view.controller().add_AcceleratorKeyPressed(&handler, &mut token) }.map_err(|e| e.to_string())
}

/// Test runs: a window is built hidden and out of the taskbar, for `show_off_screen` to place. With a test screen
/// (`test_screen`) it is built on that monitor already: moved there from another monitor afterwards, it would be
/// rescaled for that monitor's scale by the window library, later and to a size of its own.
pub(crate) fn hidden_for_tests(wb: WindowBuilder) -> WindowBuilder {
    let mut wb = wb.with_visible(false).with_focused(false);
    if let Some((x, y, ..)) = test_screen() {
        wb = wb.with_position(PhysicalPosition::new(x, y));
    }
    #[cfg(windows)]
    let wb = {
        use tao::platform::windows::WindowBuilderExtWindows;
        wb.with_skip_taskbar(true)
    };
    wb
}

/// Test runs: shows a hidden window far off every monitor, without activating it. (A position given to the window
/// builder isn't enough: the window library moves a window that is on no monitor onto the main one.) It is disabled
/// as well, so that it can't take the keyboard: web views ask for focus whenever they're made, and Windows refuses it
/// inside a disabled window. Test input arrives over DevTools, which doesn't need it. Nothing may call `set_visible`
/// or full screen on such a window afterwards: the window library still thinks it is hidden.
/// With a test screen the window is shown there instead, for a person to watch the test run: `whole` (the browser
/// window) fills it, another window (Downloads) keeps its size near its corner. Still disabled and never activated.
pub(crate) fn show_off_screen(window: &tao::window::Window, whole: bool) {
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        use windows::Win32::UI::WindowsAndMessaging::{HWND_BOTTOM, HWND_TOP, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowPos};
        window.set_enable(false);
        let hwnd = windows::Win32::Foundation::HWND(window.hwnd() as *mut core::ffi::c_void);
        let show = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        // SAFETY: the handle belongs to `window`, which is alive for the whole call
        unsafe {
            let _ = match test_screen() {
                Some((x, y, w, h)) if whole => SetWindowPos(hwnd, Some(HWND_TOP), x, y, w, h, show),
                Some((x, y, ..)) => SetWindowPos(hwnd, Some(HWND_TOP), x + 60, y + 60, 0, 0, SWP_NOSIZE | show),
                None => SetWindowPos(hwnd, Some(HWND_BOTTOM), -32000, -32000, 0, 0, SWP_NOSIZE | show),
            };
        }
    }
    #[cfg(not(windows))]
    {
        let _ = whole;
        window.set_outer_position(LogicalPosition::new(-32000.0, -32000.0));
        window.set_visible(true);
    }
}

/// PELAGIC_TEST_SCREEN="x,y,width,height" (screen pixels, read only in test runs): where test windows are shown, for
/// a person to watch, instead of off screen.
fn test_screen() -> Option<(i32, i32, i32, i32)> {
    parse_test_screen(&std::env::var("PELAGIC_TEST_SCREEN").ok()?)
}

fn parse_test_screen(text: &str) -> Option<(i32, i32, i32, i32)> {
    let n: Vec<i32> = text.split(',').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    match n[..] {
        [x, y, w, h] if w > 0 && h > 0 => Some((x, y, w, h)),
        _ => None,
    }
}

/// PELAGIC_TEST_OFFSCREEN=1: this is an automated test run.
fn test_offscreen() -> bool {
    std::env::var("PELAGIC_TEST_OFFSCREEN").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Saved API keys (encrypted with Windows DPAPI, or the system keyring elsewhere): this app's own key store first,
/// then the Python Pelagic's (read only), so keys added there work here too.
fn load_api_keys(keys: &panel::ApiKeys, root: &std::path::Path) {
    let mut roots = vec![root.to_path_buf()];
    // automated test runs only ever see their own test profile's keys
    if !test_offscreen()
        && let Some(py) = dirs::data_local_dir().map(|d| d.join("AtlasBrowser"))
    {
        roots.push(py);
    }
    // a private window uses the keys of the profile it was opened from (read only)
    if let Some(parent) = private::parent_home().filter(|_| private::is_private()) {
        roots.push(parent);
    }
    let Ok(mut map) = keys.lock() else { return };
    for r in roots {
        if !r.join("keys.dat").exists() {
            continue;
        }
        let store = vault::KeyStore::new(&r, Arc::new(vault::SecretBox::new(&r)));
        for id in store.providers() {
            let k = store.get_key(&id);
            if !k.is_empty() {
                map.entry(id).or_insert(k);
            }
        }
    }
}

// Responses for the custom protocol, used by pages_glue.
pub fn html_response(body: String) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .header(CONTENT_TYPE, "text/html; charset=utf-8")
        .body(Cow::Owned(body.into_bytes()))
        .unwrap()
}

pub fn bytes_response(body: &'static [u8], mime: &str) -> Response<Cow<'static, [u8]>> {
    Response::builder().header(CONTENT_TYPE, mime).body(Cow::Borrowed(body)).unwrap()
}

pub fn not_found() -> Response<Cow<'static, [u8]>> {
    Response::builder().status(404).header(CONTENT_TYPE, "text/plain").body(Cow::Borrowed(&b"Not found"[..])).unwrap()
}

/// Sends work to the UI thread from callbacks and worker threads: `ui.run(|app| ...)`.
#[derive(Clone)]
pub struct Ui(EventLoopProxy<Ev>);

impl Ui {
    pub fn run(&self, f: impl FnOnce(&mut App) + Send + 'static) {
        let _ = self.0.send_event(Ev::Run(RunFn(Box::new(f))));
    }

    /// Runs `f` on the UI thread after `ms` milliseconds.
    pub fn later(&self, ms: u64, f: impl FnOnce(&mut App) + Send + 'static) {
        let ui = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            ui.run(f);
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_test_screen_is_four_numbers() {
        use super::parse_test_screen as p;
        assert_eq!(p("235,1440,1920,1080"), Some((235, 1440, 1920, 1080)));
        assert_eq!(p(" -1920, 0, 1920 ,1080 "), Some((-1920, 0, 1920, 1080)));
        for bad in ["", "1", "1,2,3", "1,2,3,4,5", "a,b,c,d", "0,0,0,100", "0,0,100,-5"] {
            assert_eq!(p(bad), None, "{bad:?}");
        }
    }
}
