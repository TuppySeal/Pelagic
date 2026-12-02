//! Pelagic (Rust): a tabbed browser on the system's web engine (WebView2 on Windows, WebKitGTK on Linux).
//!
//! One window holds a "chrome" webview (tab strip, toolbar, bookmarks bar, from chrome.html) along the top and one
//! child webview per tab below it; only the active tab is visible. Webview callbacks run on the UI thread and
//! forward everything to the event loop as `Ev` messages, where `App` owns all state.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent_run;
mod devtools;
mod downloads_ui;
mod favicons;
mod features;
mod intercept;
mod oauth;
mod pages_glue;
mod panel;
mod store;

use serde_json::{Value, json};
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use store::{INTERNAL_PREFIX, Store, display_url, is_internal, to_url};
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget},
    window::{Window, WindowBuilder},
};
use wry::{
    NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder,
    http::{Request, Response, header::CONTENT_TYPE},
};

const TOOLBAR_H: f64 = 76.0; // tab strip + toolbar
const MARKS_H: f64 = 28.0; // bookmarks bar
const INFOBAR_H: f64 = 36.0; // "Save password?" and similar bars

/// Sent to every web page: forwards browser shortcuts to the app (pages can't see the app otherwise).
const PAGE_SCRIPT: &str = r#"
(() => {
  if (window.top !== window) return;
  const shortcut = (e) => {
    const c = e.ctrlKey, s = e.shiftKey, k = (e.key || '').toLowerCase();
    if (c && s && k === 't') return 'reopen';
    if (c && s && k === 'o') return 'bookmarks';
    if (c && s && k === 'a') return 'panel';
    if (c && k === 't') return 'new_tab';
    if (c && k === 'w') return 'close';
    if (c && k === 'l') return 'address';
    if (c && k === 'd') return 'bookmark';
    if (c && k === 'h') return 'history';
    if (c && k === 'j') return 'downloads';
    if (c && e.key === 'Tab') return s ? 'prev_tab' : 'next_tab';
    if (e.key === 'F12') return 'devtools';
    return '';
  };
  window.addEventListener('keydown', (e) => {
    const k = shortcut(e);
    if (k && window.ipc) { e.preventDefault(); e.stopPropagation(); window.ipc.postMessage(JSON.stringify({cmd: 'key', key: k})); }
  }, true);
})();
"#;

#[derive(Debug)]
pub enum Ev {
    /// IPC from a webview: `tab` is None for the chrome; `origin` is the sending page's URL.
    Ipc { tab: Option<u32>, origin: String, body: String },
    Title { tab: u32, title: String },
    Load { tab: u32, started: bool, url: String },
    OpenTab { url: String, background: bool },
    DownloadStarted { url: String, path: PathBuf },
    DownloadDone { url: String, path: Option<PathBuf>, ok: bool },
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
    pub view: WebView,
    pub title: String,
    pub url: String,
    pub loading: bool,
    pub blocked: u32,
    pub zoom: f64,
    /// The page's address, shared with the request interceptor (for third-party checks).
    pub page_url: Arc<Mutex<String>>,
    /// What the blocked page stands for: (address, blocked domain).
    pub blocked_target: Option<(String, String)>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct DownloadItem {
    pub id: u32,
    pub url: String,
    pub path: String,
    pub state: String, // "downloading" | "done" | "failed"
    pub started: f64,
}

pub struct App {
    window: Window,
    chrome: WebView,
    tabs: Vec<Tab>,
    active: usize,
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
    api_keys: panel::ApiKeys,
    agent: Option<agent::Agent>,
    agent_run: u64,
    agent_provider: Option<(ai::Provider, String, Arc<ai::Meter>)>,
    pending_confirm: Option<(agent::TabId, agent::Step)>,
    pub features: features::Features,
    /// Downloads shown as a bubble, a separate window or a tab (downloads_ui.rs).
    overlay: Option<WebView>,
    downloads_window: Option<downloads_ui::DownloadsWindow>,
    want_downloads_window: bool,
    infobar_open: std::cell::Cell<bool>,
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
    chrome_rect_with(window, bar, false)
}

fn chrome_rect_with(window: &Window, bar: bool, infobar: bool) -> Rect {
    let scale = window.scale_factor();
    let size = window.inner_size().to_logical::<f64>(scale);
    let h = TOOLBAR_H + if bar { MARKS_H } else { 0.0 } + if infobar { INFOBAR_H } else { 0.0 };
    Rect { position: LogicalPosition::new(0.0, 0.0).into(), size: LogicalSize::new(size.width, h).into() }
}

/// Moves a rect down by the info bar's height when it's showing.
fn below_infobar(mut r: Rect, infobar: bool, window: &Window) -> Rect {
    if infobar {
        let scale = window.scale_factor();
        let pos = r.position.to_logical::<f64>(scale);
        let size = r.size.to_logical::<f64>(scale);
        r.position = LogicalPosition::new(pos.x, pos.y + INFOBAR_H).into();
        r.size = LogicalSize::new(size.width, (size.height - INFOBAR_H).max(0.0)).into();
    }
    r
}

fn unique_download_path(dir: &PathBuf, url: &str, suggested: &PathBuf) -> PathBuf {
    let mut name = suggested.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if name.is_empty() {
        name = url.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("").to_string();
    }
    let name = urlencoding::decode(&name).map(|c| c.to_string()).unwrap_or(name);
    let name: String = name.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) || c.is_control() { '_' } else { c }).collect();
    let name = if name.trim().is_empty() { "download".to_string() } else { name };
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.clone(), String::new()),
    };
    let mut p = dir.join(&name);
    let mut n = 1;
    while p.exists() {
        p = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    p
}

impl App {
    fn bar_visible(&self) -> bool {
        self.store.lock().unwrap().get_bool("bookmarks_bar", true)
    }

    fn home_url(&self) -> String {
        let store = self.store.lock().unwrap();
        let home = store.get_str("home");
        if home.is_empty() || home.starts_with("atlas:") { format!("{INTERNAL_PREFIX}start") } else { to_url(&store, &home) }
    }

    fn new_tab(&mut self, url: Option<String>, background: bool) {
        let url = url.unwrap_or_else(|| format!("{INTERNAL_PREFIX}start"));
        let id = self.next_id;
        self.next_id += 1;
        let p = self.proxy.clone();
        let (p1, p2, p3, p4, p5, p6, p7) = (p.clone(), p.clone(), p.clone(), p.clone(), p.clone(), p.clone(), p.clone());
        let page_url = Arc::new(Mutex::new(String::new()));
        let filters = self.filters.clone();
        let store = self.store.clone();
        let downloads = self.downloads.clone();
        let dl_dir = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
        let extra_scripts = self.features_init_scripts();
        let perm = features::platform::permission_check(self);
        let dl_check = features::platform::download_check(self);
        let google = features::passwords::google_download_check(self);
        let google_page = page_url.clone();
        let google_dir = self.store.lock().unwrap().root.clone();
        let ui = self.ui();
        let ui_oauth = self.ui();
        let nav_checks = self.features_nav_checks();
        let p8 = p.clone();
        let bounds = below_infobar(content_rect(&self.window, self.bar_visible(), self.panel_open), self.infobar_open.get(), &self.window);
        let mut builder = WebViewBuilder::new_with_web_context(&mut self.context);
        for js in extra_scripts {
            builder = builder.with_initialization_script(js);
        }
        let perm_url = page_url.clone();
        let view = builder
            .with_permission_handler(move |kind| {
                let page = perm_url.lock().map(|p| p.clone()).unwrap_or_default();
                perm(id, &page, kind)
            })
            .with_url(&url)
            .with_bounds(bounds)
            .with_visible(!background || self.tabs.is_empty())
            .with_devtools(true)
            .with_hotkeys_zoom(true)
            .with_initialization_script(PAGE_SCRIPT)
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
                    return true;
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
                true
            })
            .with_document_title_changed_handler(move |title| {
                let _ = p2.send_event(Ev::Title { tab: id, title });
            })
            .with_on_page_load_handler(move |ev, url| {
                let _ = p3.send_event(Ev::Load { tab: id, started: matches!(ev, PageLoadEvent::Started), url });
            })
            .with_new_window_req_handler(move |url, _features| {
                let _ = p4.send_event(Ev::OpenTab { url, background: false });
                NewWindowResponse::Deny
            })
            .with_download_started_handler(move |url, path| {
                // downloads from sites on the unsafe-site lists are refused
                if let Some(why) = dl_check(&url) {
                    ui.run(move |app| app.show_infobar("unsafe-download", &why, &[("", "OK")]));
                    return false;
                }
                // Google Password Manager's export, asked for from the passwords page: import it, never keep it
                let page = google_page.lock().map(|p| p.clone()).unwrap_or_default();
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                if google.take(&intercept::host_of(&page), &name) {
                    let tmp = google_dir.join(format!("google-import-{}.csv", std::process::id()));
                    *path = tmp.clone();
                    ui.run(move |app| features::passwords::google_download_started(app, tmp));
                    return true;
                }
                let target = unique_download_path(&dl_dir, &url, path);
                *path = target.clone();
                let _ = p5.send_event(Ev::DownloadStarted { url, path: target });
                true
            })
            .with_download_completed_handler(move |url, path, ok| {
                let _ = p.send_event(Ev::DownloadDone { url, path, ok });
            })
            .build_as_child(&self.window);
        let view = match view {
            Ok(v) => v,
            Err(e) => {
                eprintln!("could not open a tab: {e}");
                return;
            }
        };
        if let Err(e) = intercept::install(&view, self.filters.clone(), page_url.clone(), move || {
            let _ = p7.send_event(Ev::BlockedCount { tab: id });
        }) {
            eprintln!("ad blocking is unavailable in this tab: {e}");
        }
        self.tabs.push(Tab { id, view, title: String::new(), url: url.clone(), loading: true, blocked: 0, zoom: 1.0,
                             page_url, blocked_target: None });
        if !background || self.tabs.len() == 1 {
            self.select(self.tabs.len() - 1);
        }
        self.render();
    }

    fn index_of(&self, id: u32) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    fn select(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        self.active = i;
        for (n, t) in self.tabs.iter().enumerate() {
            let _ = t.view.set_visible(n == i);
        }
        let _ = self.tabs[i].view.focus();
        self.render();
    }

    fn close(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(i);
        if !is_internal(&tab.url) {
            self.closed.push(tab.url.clone());
        }
        drop(tab);
        if self.tabs.is_empty() {
            self.new_tab(None, false);
            return;
        }
        let next = if self.active > i || self.active >= self.tabs.len() { self.active.saturating_sub(1) } else { self.active };
        self.select(next.min(self.tabs.len() - 1));
    }

    fn current(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    fn layout(&self) {
        self.layout_overlay();
        let bar = self.bar_visible();
        let _ = self.chrome.set_bounds(chrome_rect_with(&self.window, bar, self.infobar_open.get()));
        self.layout_content();
    }

    fn layout_content(&self) {
        let bar = self.bar_visible();
        let ib = self.infobar_open.get();
        let r = below_infobar(content_rect(&self.window, bar, self.panel_open), ib, &self.window);
        for t in &self.tabs {
            let _ = t.view.set_bounds(r);
        }
        if let Some(p) = &self.panel {
            let _ = p.set_bounds(below_infobar(panel_rect(&self.window, bar), ib, &self.window));
            let _ = p.set_visible(self.panel_open);
        }
    }

    /// Shows or hides the AI panel (made the first time it's opened).
    fn toggle_panel(&mut self) {
        self.panel_open = !self.panel_open;
        if self.panel_open && self.panel.is_none() {
            let p = self.proxy.clone();
            let bounds = panel_rect(&self.window, self.bar_visible());
            let view = WebViewBuilder::new_with_web_context(&mut self.context)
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
        let state = json!({
            "tabs": self.tabs.iter().enumerate().map(|(n, t)| {
                let g = groups.of(t.id);
                json!({
                    "id": t.id,
                    "title": if t.title.is_empty() { display_url(&t.url) } else { t.title.clone() },
                    "url": display_url(&t.url),
                    "loading": t.loading,
                    "active": n == self.active,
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
            "barVisible": store.get_bool("bookmarks_bar", true),
            "bookmarks": store.bookmarks.iter().filter(|b| b.folder.is_none()).take(40)
                .map(|b| json!({"url": b.url, "title": b.title, "icon": favicons::data_uri(&store.root, &b.url)}))
                .collect::<Vec<_>>(),
        });
        let title = cur.map(|t| if t.title.is_empty() { "Pelagic".to_string() } else { format!("{} - Pelagic", t.title) });
        drop(store);
        self.window.set_title(&title.unwrap_or_else(|| "Pelagic".into()));
        let _ = self.chrome.evaluate_script(&format!("window.render && window.render({state})"));
    }

    fn navigate_current(&mut self, url: &str) {
        if let Some(t) = self.tabs.get(self.active) {
            let _ = t.view.load_url(url);
            let _ = t.view.focus();
        }
    }

    fn open(&mut self, text: &str, new_tab: bool) {
        let url = to_url(&self.store.lock().unwrap(), text);
        if new_tab {
            self.new_tab(Some(url), false);
        } else {
            self.navigate_current(&url);
        }
    }

    fn run_key(&mut self, key: &str) {
        match key {
            "new_tab" => self.new_tab(None, false),
            "close" => self.close(self.active),
            "reopen" => {
                if let Some(u) = self.closed.pop() {
                    self.new_tab(Some(u), false);
                }
            }
            "address" => {
                let _ = self.chrome.focus();
                let _ = self.chrome.evaluate_script("window.focusAddress && window.focusAddress()");
            }
            "reload" => {
                if let Some(t) = self.current() {
                    let _ = t.view.reload();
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
            "print" => {
                if let Some(t) = self.current() {
                    let _ = t.view.print();
                }
            }
            "fullscreen" => {
                let full = self.window.fullscreen().is_some();
                self.window.set_fullscreen(if full { None } else { Some(tao::window::Fullscreen::Borderless(None)) });
            }
            "devtools" => {
                if let Some(t) = self.current() {
                    t.view.open_devtools();
                }
            }
            "zoom_in" | "zoom_out" | "zoom_reset" => {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.zoom = match key {
                        "zoom_in" => (t.zoom + 0.1).min(3.0),
                        "zoom_out" => (t.zoom - 0.1).max(0.3),
                        _ => 1.0,
                    };
                    let _ = t.view.zoom(t.zoom);
                }
            }
            _ => {}
        }
    }

    fn script_current(&self, js: &str) {
        if let Some(t) = self.current() {
            let _ = t.view.evaluate_script(js);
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
            let ib = app.infobar_open.get();
            let r = below_infobar(content_rect(&app.window, app.bar_visible(), app.panel_open), ib, &app.window);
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
            match app.tabs.get(app.active) {
                Some(t) => devtools::call(&t.view, "Page.captureScreenshot", &json!({"format": "jpeg", "quality": 80}),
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
            "ready" => self.render(),
            "new_tab" => self.new_tab(None, false),
            "select" => {
                if let Some(i) = id.and_then(|id| self.index_of(id)) {
                    self.select(i);
                }
            }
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
            "back" | "forward" | "reload" | "bookmark" | "panel" => self.run_key(cmd),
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
                if let Some(t) = self.current() {
                    let _ = t.view.focus();
                }
            }
            c if c.starts_with("group_") || c == "ungroup_tabs" => {
                if features::platform::internal_command(self, msg).is_some() {
                    self.render();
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
            // any page may ask for a browser shortcut (it's what the user pressed there)
            let k = msg["key"].as_str().unwrap_or("").to_string();
            self.run_key(&k);
            return;
        }
        if tab == downloads_ui::OVERLAY_TAB && cmd == "overlay_close" {
            self.hide_overlay();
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
        let b: Vec<Value> = buttons.iter().map(|(c, l)| json!({"cmd": c, "label": l})).collect();
        let _ = self.chrome.evaluate_script(&format!("window.infobar && window.infobar({})",
                                                     json!({"id": id, "text": text, "buttons": b})));
        let bar = self.bar_visible();
        let _ = self.chrome.set_bounds(chrome_rect_with(&self.window, bar, true));
        self.infobar_open.set(true);
        self.layout_content();
    }

    pub fn hide_infobar(&self, id: &str) {
        let _ = self.chrome.evaluate_script(&format!("window.infobar && window.infobar({})", json!({"id": id, "hide": true})));
        self.infobar_open.set(false);
        self.layout();
    }

    /// The tab currently shown, and its id.
    pub fn active_tab_id(&self) -> Option<u32> {
        self.tabs.get(self.active).map(|t| t.id)
    }

    /// The webview of a tab, by id (for features that run scripts in pages).
    pub fn tab_webview(&self, tab: u32) -> Option<&WebView> {
        self.tabs.iter().find(|t| t.id == tab).map(|t| &t.view)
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

    pub fn push_to_tab(&self, tab: u32, js: &str) {
        if let Some(i) = self.index_of(tab) {
            let _ = self.tabs[i].view.evaluate_script(js);
        }
    }

    /// Re-render any open internal page with this name (e.g. downloads as they progress).
    fn refresh_internal(&self, name: &str) {
        let target = format!("{INTERNAL_PREFIX}{name}");
        for t in &self.tabs {
            if t.url.starts_with(&target) && !t.loading {
                let _ = t.view.reload();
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
                if let Some(i) = self.index_of(tab) {
                    let t = &mut self.tabs[i];
                    t.loading = started;
                    t.url = url.clone();
                    if let Ok(mut p) = t.page_url.lock() {
                        *p = url.clone();
                    }
                    if started {
                        t.blocked = 0;
                    } else {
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
            Ev::OpenTab { url, background } => self.new_tab(Some(url), background),
            Ev::Tick => self.features_tick(),
            Ev::Run(f) => (f.0)(self),
            Ev::Redirect { tab, url } => {
                if let Some(i) = self.index_of(tab) {
                    let _ = self.tabs[i].view.load_url(&url);
                }
            }
            Ev::ShowBlocked { tab, url, domain } => {
                if let Some(i) = self.index_of(tab) {
                    let host = intercept::host_of(&url);
                    let page = format!("{INTERNAL_PREFIX}blocked?host={}&domain={}", urlencoding::encode(&host),
                                       urlencoding::encode(&domain));
                    self.tabs[i].blocked_target = Some((url, domain));
                    let _ = self.tabs[i].view.load_url(&page);
                }
            }
            Ev::BlockedAction { tab, action } => {
                let Some(i) = self.index_of(tab) else { return };
                let target = self.tabs[i].blocked_target.clone();
                if action == "blocked-unblock" {
                    if let Some((url, domain)) = target {
                        self.unblock_domain(&domain);
                        let _ = self.tabs[i].view.load_url(&url);
                    }
                } else {
                    let _ = self.tabs[i].view.evaluate_script(
                        "history.length > 1 ? history.back() : location.replace('http://pelagic.localhost/start')");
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
            Ev::AiPage { turn, page } => self.ai_page(turn, page),
            Ev::AiDone { turn, result, usage } => self.ai_done(turn, result, usage),
            Ev::Agent { run, ev } => self.on_agent_ev(run, ev),
            Ev::AgentType { run, tab, text, plain, paste_js, format, submit, field } => {
                if run == self.agent_run && self.agent.is_some() {
                    self.agent_type(tab, text, plain, paste_js, format, submit, field);
                }
            }
            Ev::DownloadStarted { url, path } => {
                {
                    let mut d = self.downloads.lock().unwrap();
                    let id = d.len() as u32 + 1;
                    d.push(DownloadItem { id, url, path: path.to_string_lossy().into(), state: "downloading".into(), started: store::now() });
                }
                self.show_downloads(true);
            }
            Ev::DownloadDone { url, path, ok } => {
                if features::passwords::google_download_done(self, path.as_deref(), ok) {
                    return;
                }
                {
                    let mut d = self.downloads.lock().unwrap();
                    if let Some(item) = d.iter_mut().rev().find(|i| i.url == url && i.state == "downloading") {
                        item.state = if ok { "done".into() } else { "failed".into() };
                        if let Some(p) = path {
                            item.path = p.to_string_lossy().into();
                        }
                    }
                }
                self.refresh_internal("downloads");
                self.refresh_downloads_views();
            }
        }
    }
}

fn main() -> wry::Result<()> {
    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let store = Store::open(store::data_dir());
    let root = store.root.clone();
    apply_proxy(&store);
    let lists = netfilter::FilterLists::new(root.join("adblock"));
    lists.load(false);
    let blocklists = netfilter::Lists::new(root.join("blocklists"));
    let ready = proxy.clone();
    blocklists.set_on_ready(move || {
        let _ = ready.send_event(Ev::ListsReady);
    });
    // PELAGIC_TEST_OFFSCREEN=1 (automated tests): the window renders far off screen, out of the taskbar and without
    // taking focus, so test runs never pop up on the user's desktop
    let offscreen = std::env::var("PELAGIC_TEST_OFFSCREEN").is_ok_and(|v| !v.is_empty() && v != "0");
    let mut wb = WindowBuilder::new()
        .with_title("Pelagic")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(480.0, 320.0));
    if offscreen {
        wb = wb.with_position(LogicalPosition::new(-32000.0, -32000.0)).with_focused(false);
        #[cfg(windows)]
        {
            use tao::platform::windows::WindowBuilderExtWindows;
            wb = wb.with_skip_taskbar(true);
        }
    }
    #[cfg(windows)]
    {
        use tao::platform::windows::IconExtWindows;
        if let Ok(icon) = tao::window::Icon::from_resource(1, None) {
            wb = wb.with_window_icon(Some(icon));
        }
    }
    let window = wb.build(&event_loop).expect("window");
    let mut context = WebContext::new(Some(root.join("webview")));
    let bar = store.get_bool("bookmarks_bar", true);
    let pc = proxy.clone();
    let chrome = WebViewBuilder::new_with_web_context(&mut context)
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
        tabs: vec![],
        active: 0,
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
    };
    app.refresh_domains();
    load_api_keys(&app.api_keys, &root);
    let urls: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect();
    if urls.is_empty() {
        app.new_tab(None, false);
    } else {
        for u in urls {
            app.open(&u, true);
        }
    }
    app.features_start();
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
                if window_id == app.main_window_id() => app.layout(),
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } if window_id != app.main_window_id() => {
                app.close_side_window(window_id);
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                app.features_exit();
                app.store.lock().unwrap().flush();
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(ev) => {
                app.handle(ev);
                if app.want_downloads_window {
                    app.open_downloads_window(_target);
                }
            }
            _ => {}
        }
    });
}

/// Saved API keys (encrypted with Windows DPAPI, or the system keyring elsewhere): this app's own key store first,
/// then the Python Pelagic's (read only), so keys added there work here too.
fn load_api_keys(keys: &panel::ApiKeys, root: &std::path::Path) {
    let mut roots = vec![root.to_path_buf()];
    if let Some(py) = dirs::data_local_dir().map(|d| d.join("AtlasBrowser")) {
        roots.push(py);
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

/// Proxy / VPN (Settings -> Proxy and VPN): browser-engine switches, read once when the engine starts.
fn apply_proxy(store: &Store) {
    let cfg = store.get("proxy");
    let mode = cfg.get("mode").and_then(|v| v.as_str()).unwrap_or("system");
    let host = cfg.get("host").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let port = cfg.get("port")
        .and_then(|v| v.as_str().map(String::from).or_else(|| v.as_u64().map(|n| n.to_string())))
        .unwrap_or_default();
    let valid_host = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-_[]:".contains(c));
    let valid_port = port.parse::<u16>().map(|p| p > 0).unwrap_or(false);
    let flags = match mode {
        "direct" => "--no-proxy-server".to_string(),
        "http" | "socks5" if valid_host && valid_port => {
            format!("--proxy-server={mode}://{host}:{port} --force-webrtc-ip-handling-policy=disable_non_proxied_udp")
        }
        _ => return,
    };
    let old = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
    // SAFETY: called on the main thread before any other thread or webview starts.
    unsafe { std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", format!("{old} {flags}").trim()) };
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
