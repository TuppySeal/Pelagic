//! Downloads: taking them in, what the web engine reports about each, and the user's controls.
//!
//! Every download gets its own number when the engine announces it and keeps it for good. The engine's reports,
//! Pause / Resume / Cancel, Keep / Delete and the pages' buttons all name that number, so two downloads of one
//! address can't be taken for each other, and a number never comes back after its row is removed.
//!
//! Two things used to leave a finished download showing "Downloading…" for good:
//! - The web engine holds programs and scripts (.exe, .msi, .bat, .js …) until its own "this file can harm your
//!   device" warning is answered. Pelagic draws its own downloads screens, so that warning never appeared. Pelagic now
//!   answers the engine itself: ordinary files are released at once, programs wait for Keep / Delete in the list.
//! - Closing the tab a download came from (often the empty tab a "download" link opens) destroyed the web view that
//!   reports the download's progress. Such a tab is now parked, hidden, until its downloads finish.

use crate::{App, DownloadItem, Tab, Ui, features, intercept, store};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use wry::WebViewBuilder;

/// Pause / Resume / Cancel, a save-where-I-say prompt and live progress need the Windows web engine.
pub const CONTROLS: bool = cfg!(windows);

/// File types that can run code when opened: they are only kept if the user says so.
const PROGRAMS: &[&str] = &[
    "appinstaller", "application", "appref-ms", "appx", "appxbundle", "bat", "chm", "cmd", "com", "cpl", "diagcab",
    "dll", "exe", "gadget", "hlp", "hta", "inf", "ins", "isp", "jar", "js", "jse", "lnk", "msc", "msi", "msix",
    "msixbundle", "msp", "mst", "pif", "ps1", "ps1xml", "psc1", "psd1", "psm1", "reg", "scf", "scr", "sct",
    "settingcontent-ms", "shb", "sys", "url", "vb", "vbe", "vbs", "ws", "wsc", "wsf", "wsh", "xbap",
];

pub fn is_program(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    // Windows ignores dots and spaces at the end of a file name
    name.trim_end_matches(['.', ' ']).rsplit_once('.').is_some_and(|(_, ext)| PROGRAMS.contains(&ext))
}

/// The files one tab is downloading, shared with its web view's handlers. (Files that page scripts save through a
/// "save as" picker aren't downloads: those are left to the engine.)
pub type Expected = Arc<Mutex<Vec<PathBuf>>>;

fn same_file(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

/// A number for a new download. Never handed out twice.
pub fn new_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Not over yet. (States: "downloading", "paused", "asking" where to save it, "confirm" (a program waiting for Keep /
/// Delete), "discarding"; and over: "done", "failed", "cancelled".)
pub fn is_active(state: &str) -> bool {
    matches!(state, "downloading" | "paused" | "asking" | "confirm" | "discarding")
}

/// A file in `dir` for a download that no file there, and no download under way (`busy`), is using.
pub fn unique_path(dir: &Path, url: &str, suggested: &Path, busy: &[&str]) -> PathBuf {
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
    // (a file still arriving doesn't exist under its own name yet)
    let taken = |p: &Path| p.exists() || busy.iter().any(|b| same_file(Path::new(b), p));
    let mut p = dir.join(&name);
    let mut n = 1;
    while taken(&p) {
        p = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    p
}

// ---------------------------------------------------------------- taking a download in

/// What a tab's web view needs to take in a download from inside its own callbacks.
pub struct Intake {
    pub tab: u32,
    pub dir: PathBuf,
    pub list: Arc<Mutex<Vec<DownloadItem>>>,
    pub store: Arc<Mutex<store::Store>>,
    /// Why a download from an address is refused, if it is.
    pub refused: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    pub google: Arc<vault::passwords::GoogleImport>,
    pub google_dir: PathBuf,
    pub page_url: Arc<Mutex<String>>,
    pub expected: Expected,
    pub ui: Ui,
}

pub enum Taken {
    Refused,
    /// Google's password export: it goes to this temporary file, is imported and shredded, and is never listed.
    Google(PathBuf),
    /// Listed as `id`: save it to `path`, asking the user first if `ask`.
    Listed { id: u32, path: PathBuf, ask: bool },
}

impl Intake {
    fn expect(&self, path: &Path) {
        if let Ok(mut e) = self.expected.lock() {
            e.push(path.to_path_buf());
        }
    }

    /// The engine is about to download `url`, suggesting the file `suggested`. A listed download is in the list when
    /// this returns, so the next one can't pick the same file name.
    pub fn take(&self, url: &str, suggested: &Path, total: u64) -> Taken {
        // downloads from sites on the unsafe-site lists are refused
        if let Some(why) = (self.refused)(url) {
            self.ui.run(move |app| app.show_infobar("unsafe-download", &why, &[("", "OK")]));
            return Taken::Refused;
        }
        // Google Password Manager's export, asked for from the passwords page: import it, never keep it
        let page = self.page_url.lock().map(|p| p.clone()).unwrap_or_default();
        let name = suggested.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if self.google.take(&intercept::host_of(&page), &name) {
            let file = self.google_dir.join(format!("google-import-{}.csv", std::process::id()));
            self.expect(&file);
            let (tab, f) = (self.tab, file.clone());
            self.ui.run(move |app| features::passwords::google_download_started(app, tab, f));
            return Taken::Google(file);
        }
        let ask = CONTROLS && self.store.lock().is_ok_and(|s| s.get_bool("download_ask", false));
        let id = new_id();
        let path = {
            let Ok(mut list) = self.list.lock() else { return Taken::Refused };
            let busy: Vec<&str> = list.iter().filter(|i| is_active(&i.state)).map(|i| i.path.as_str()).collect();
            let path = unique_path(&self.dir, url, suggested, &busy);
            list.push(DownloadItem {
                id,
                tab: self.tab,
                url: url.into(),
                path: path.to_string_lossy().into(),
                state: if ask { "asking" } else { "downloading" }.into(),
                started: store::now(),
                total,
                ..Default::default()
            });
            path
        };
        if !ask {
            self.expect(&path);
        }
        self.ui.run(move |app| app.download_started(id));
        Taken::Listed { id, path, ask }
    }
}

/// Connects a new web view's downloads to the list. Where the engine's own interface is used (Windows) that happens
/// once the view exists: what is returned goes to [`engine::watch`] then.
pub fn connect<'a>(builder: WebViewBuilder<'a>, intake: Intake) -> (WebViewBuilder<'a>, Option<Intake>) {
    #[cfg(windows)]
    {
        (builder, Some(intake))
    }
    #[cfg(not(windows))]
    {
        let (tab, ui) = (intake.tab, intake.ui.clone());
        let builder = builder
            .with_download_started_handler(move |url, path| match intake.take(&url, path, 0) {
                Taken::Refused => false,
                Taken::Google(file) | Taken::Listed { path: file, .. } => {
                    *path = file;
                    true
                }
            })
            .with_download_completed_handler(move |url, path, ok| {
                ui.run(move |app| app.download_ended(tab, url, path, ok));
            });
        (builder, None)
    }
}

// ---------------------------------------------------------------- the list

/// What the engine says about a download right now.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report {
    /// "downloading", "paused", "done", "failed" or "cancelled".
    pub state: &'static str,
    /// Why it failed or stopped, in words.
    pub error: String,
    pub received: u64,
    pub total: u64,
    /// The file, once there is one.
    pub path: Option<PathBuf>,
}

/// Brings row `id` up to date with a report. True: the engine is done with this download.
pub fn apply(list: &mut Vec<DownloadItem>, id: u32, r: &Report) -> bool {
    let over = !matches!(r.state, "downloading" | "paused");
    let Some(n) = list.iter().position(|i| i.id == id) else { return over };
    let item = &mut list[n];
    if !is_active(&item.state) {
        return true; // settled already, e.g. cancelled from the list
    }
    // "Delete" was chosen for a program: the row goes once the engine lets go of it
    if item.state == "discarding" {
        if r.state == "downloading" {
            return false;
        }
        list.remove(n);
        return true;
    }
    item.received = r.received;
    if r.total > 0 {
        item.total = r.total;
    }
    // a download waiting for the user's answer only changes if the engine gives up on it (or has finished it)
    if !over && matches!(item.state.as_str(), "asking" | "confirm") {
        return false;
    }
    item.state = r.state.into();
    item.error = r.error.clone();
    if r.state != "downloading" {
        item.speed = 0.0;
        item.sampled = None;
    }
    if over {
        item.hold = None;
        if let Some(p) = &r.path {
            item.path = p.to_string_lossy().into();
        }
    }
    over
}

/// New byte counts for a running download, taken at `now`.
pub fn progress(item: &mut DownloadItem, received: u64, total: u64, now: Instant) {
    if let Some((then, before)) = item.sampled {
        let secs = now.duration_since(then).as_secs_f64();
        if secs > 0.05 {
            item.speed = received.saturating_sub(before) as f64 / secs;
            item.sampled = Some((now, received));
        }
    } else {
        item.sampled = Some((now, received));
    }
    item.received = received;
    if total > 0 {
        item.total = total;
    }
}

/// An engine that only reports "address X ended" (not Windows): the row with that file if it names one, else the one
/// that has been waiting longest for that address.
#[cfg(any(not(windows), test))]
fn finish_by_address(list: &mut [DownloadItem], tab: u32, url: &str, path: Option<&Path>, ok: bool) {
    let same = |i: &DownloadItem| i.tab == tab && i.url == url && is_active(&i.state);
    let n = path.and_then(|p| list.iter().position(|i| same(i) && same_file(Path::new(&i.path), p)))
        .or_else(|| list.iter().position(same));
    if let Some(item) = n.map(|n| &mut list[n]) {
        item.state = if ok { "done".into() } else { "failed".into() };
        if let Some(p) = path {
            item.path = p.to_string_lossy().into();
        }
    }
}

/// Automated test runs never open a save dialog; PELAGIC_TEST_SAVE_AS answers instead: a folder to save into, "wait"
/// to leave the question open (None), anything else (or nothing) to cancel.
fn test_answer(setting: Option<&str>, suggested: &Path) -> Option<Option<PathBuf>> {
    match setting {
        Some("wait") => None,
        Some(dir) if Path::new(dir).is_dir() => Some(suggested.file_name().map(|n| Path::new(dir).join(n))),
        _ => Some(None),
    }
}

impl App {
    pub(crate) fn tab_is_downloading(&self, tab: u32) -> bool {
        features::passwords::google_download_tab(self) == Some(tab)
            || self.downloads.lock().is_ok_and(|d| d.iter().any(|i| i.tab == tab && is_active(&i.state)))
    }

    fn download_info(&self, id: u32) -> Option<(u32, String, PathBuf)> {
        let list = self.downloads.lock().ok()?;
        list.iter().find(|i| i.id == id).map(|i| (i.tab, i.state.clone(), PathBuf::from(&i.path)))
    }

    fn edit_download(&mut self, id: u32, change: impl FnOnce(&mut DownloadItem)) {
        if let Ok(mut list) = self.downloads.lock()
            && let Some(item) = list.iter_mut().find(|i| i.id == id)
        {
            change(item);
        }
    }

    /// The engine announced download `id` (it is in the list already).
    pub(crate) fn download_started(&mut self, id: u32) {
        let Some((tab, state, path)) = self.download_info(id) else { return };
        if state == "asking" {
            self.ask_where(id, path);
        } else {
            self.download_under_way(tab, true);
        }
        self.downloads_settled();
    }

    fn download_under_way(&mut self, tab: u32, show: bool) {
        // A tab that was opened only to fetch this file never shows anything: close it, as other browsers do, and
        // go back to where the link was
        if let Some(i) = self.index_of(tab)
            && self.tabs[i].only_for_download()
        {
            let back = self.tabs[i].came_from;
            let was_active = i == self.active;
            self.close(i);
            if was_active && let Some(j) = back.and_then(|b| self.index_of(b)) {
                self.select(j);
            }
        }
        if show {
            self.show_downloads(true);
        }
    }

    /// "Ask where to save each download": the system's Save dialog, on a thread of its own so that pages carry on.
    fn ask_where(&mut self, id: u32, suggested: PathBuf) {
        let ui = self.ui();
        if crate::test_offscreen() {
            let setting = std::env::var("PELAGIC_TEST_SAVE_AS").ok();
            if let Some(answer) = test_answer(setting.as_deref(), &suggested) {
                ui.run(move |app| app.download_save_chosen(id, answer));
            }
            return;
        }
        #[cfg(windows)]
        {
            use tao::platform::windows::WindowExtWindows;
            let owner = self.window.hwnd() as isize;
            std::thread::spawn(move || {
                let chosen = engine::save_dialog(owner, &suggested);
                ui.run(move |app| app.download_save_chosen(id, chosen));
            });
        }
        #[cfg(not(windows))]
        ui.run(move |app| app.download_save_chosen(id, Some(suggested)));
    }

    /// The Save dialog's answer; None: the user cancelled it.
    pub(crate) fn download_save_chosen(&mut self, id: u32, chosen: Option<PathBuf>) {
        let Some((tab, state, _)) = self.download_info(id) else { return };
        if state != "asking" {
            return; // cancelled from the list while the dialog was open
        }
        match &chosen {
            Some(path) => {
                let saved = engine::save_to(id, path);
                self.edit_download(id, |i| {
                    i.path = path.to_string_lossy().into();
                    match saved {
                        Ok(()) => i.state = "downloading".into(),
                        Err(e) => (i.state, i.error) = ("failed".into(), e),
                    }
                });
            }
            None => {
                engine::cancel(id);
                if let Ok(mut list) = self.downloads.lock() {
                    list.retain(|i| i.id != id);
                }
            }
        }
        self.download_under_way(tab, chosen.is_some());
        self.downloads_settled();
    }

    /// Pause / Resume / Cancel ("download_pause", "download_resume", "download_cancel").
    pub(crate) fn download_control(&mut self, id: u32, command: &str) {
        let Some((tab, state, _)) = self.download_info(id) else { return };
        let result = match (command, state.as_str()) {
            ("download_pause", "downloading") => engine::pause(id).map(|()| "paused"),
            ("download_resume", "paused") => engine::resume(id).map(|()| "downloading"),
            ("download_cancel", "downloading" | "paused" | "asking") => {
                engine::cancel(id);
                Ok("cancelled")
            }
            _ => return,
        };
        self.edit_download(id, |i| match result {
            Ok(now) => {
                i.state = now.into();
                i.error.clear();
                i.speed = 0.0;
                i.sampled = None;
            }
            Err(e) => i.error = e,
        });
        if state == "asking" {
            self.download_under_way(tab, false);
        }
        self.downloads_settled();
    }

    /// The engine says something about download `id` changed.
    pub(crate) fn download_changed(&mut self, id: u32) {
        let Some(report) = engine::report(id) else { return };
        let (before, over, after) = {
            let Ok(mut list) = self.downloads.lock() else { return };
            let state = |l: &[DownloadItem]| l.iter().find(|i| i.id == id).map(|i| (i.state.clone(), i.error.clone()));
            let before = state(&list);
            let over = apply(&mut list, id, &report);
            (before, over, state(&list))
        };
        if over {
            // a program deleted at the user's word must not carry on
            if after.is_none() { engine::cancel(id) } else { engine::forget(id) }
        }
        if before != after {
            self.downloads_settled();
        }
    }

    /// An engine that only reports the end of a download (not Windows).
    #[cfg(not(windows))]
    pub(crate) fn download_ended(&mut self, tab: u32, url: String, path: Option<PathBuf>, ok: bool) {
        if !features::passwords::google_download_done(self, path.as_deref(), ok)
            && let Ok(mut d) = self.downloads.lock()
        {
            finish_by_address(&mut d, tab, &url, path.as_deref(), ok);
        }
        self.downloads_settled();
    }

    /// Every couple of seconds: how far the running downloads have got. (Asked for here rather than on each of the
    /// engine's very frequent progress events.)
    pub(crate) fn downloads_tick(&mut self) {
        let running: Vec<u32> = match self.downloads.lock() {
            Ok(d) => d.iter().filter(|i| i.state == "downloading").map(|i| i.id).collect(),
            Err(_) => return,
        };
        let mut moved = vec![];
        for id in running {
            let Some(r) = engine::report(id) else { continue };
            if r.state != "downloading" {
                self.download_changed(id);
                continue;
            }
            self.edit_download(id, |i| progress(i, r.received, r.total, Instant::now()));
            moved.push(id);
        }
        if !moved.is_empty() {
            self.push_download_progress(&moved);
        }
    }

    /// The engine is holding a program until the user decides.
    pub(crate) fn download_held(&mut self, tab: u32, key: u64, path: PathBuf) {
        let mut found = false;
        if let Ok(mut d) = self.downloads.lock()
            && let Some(item) = d.iter_mut().rev().find(|i| {
                i.tab == tab && matches!(i.state.as_str(), "downloading" | "paused") && same_file(Path::new(&i.path), &path)
            })
        {
            item.state = "confirm".into();
            item.hold = Some(key);
            found = true;
        }
        if !found {
            engine::answer(key, false); // nothing to ask about it: don't keep it
            return;
        }
        if self.overlay.is_none() && self.downloads_window.is_none() {
            self.show_downloads(true);
        }
        self.downloads_settled();
    }

    /// "Keep" or "Delete" for a held program.
    pub(crate) fn download_answer(&mut self, id: u32, keep: bool) {
        let key = self.downloads.lock().ok().and_then(|mut d| {
            let item = d.iter_mut().find(|i| i.id == id && i.state == "confirm")?;
            item.state = if keep { "downloading".into() } else { "discarding".into() };
            item.hold.take()
        });
        if let Some(key) = key {
            engine::answer(key, keep);
        }
        self.downloads_settled();
    }

    /// Something changed: let go of closed tabs with nothing left to download, and redraw what shows the list.
    pub(crate) fn downloads_settled(&mut self) {
        let parked = std::mem::take(&mut self.parked);
        self.parked = parked.into_iter().filter(|t| self.tab_is_downloading(t.id)).collect();
        self.refresh_internal("downloads");
        self.refresh_downloads_views();
        self.render();
    }

    /// "Retry": the address opens in a tab that closes again once the file starts coming.
    pub(crate) fn download_again(&mut self, url: String) {
        let from = self.active_tab_id();
        if let Some(id) = self.open_tab(Some(url), false)
            && let Some(i) = self.index_of(id)
        {
            self.tabs[i].came_from = from;
        }
    }

    /// A closed tab that still has downloads running: hidden, silent and emptied, but alive until they finish.
    pub(crate) fn park(&mut self, tab: Tab) {
        let Some(view) = &tab.view else { return }; // (a sleeping tab has nothing running)
        let _ = view.set_visible(false);
        engine::mute(view);
        crate::resources::set_low_memory(view, true);
        // leaving the page stops its scripts and frees its memory; data the page made itself needs the page, though,
        // and so may a download that hasn't been told where to go
        let needs_page = features::passwords::google_download_tab(self) == Some(tab.id)
            || self.downloads.lock().is_ok_and(|d| {
                d.iter().any(|i| i.tab == tab.id && is_active(&i.state)
                    && (i.state == "asking" || i.url.starts_with("blob:") || i.url.starts_with("data:")))
            });
        if !needs_page {
            let _ = view.load_url("about:blank");
        }
        self.parked.push(tab);
    }
}

// ---------------------------------------------------------------- the engine

#[cfg(windows)]
pub mod engine {
    use super::{Expected, Intake, Report, Taken, is_program, same_file};
    use crate::{Ui, features};
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{DownloadStartingEventHandler, SaveFileSecurityCheckStartingEventHandler, StateChangedEventHandler,
                       take_pwstr};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
                                      CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize};
    use windows::Win32::UI::Shell::{FileSaveDialog, IFileSaveDialog, IShellItem, SHCreateItemFromParsingName,
                                    SIGDN_FILESYSPATH};
    use windows::core::{BOOL, HSTRING, Interface, PWSTR, w};
    use wry::{WebView, WebViewExtWindows};

    type Held = (ICoreWebView2SaveFileSecurityCheckStartingEventArgs, ICoreWebView2Deferral);
    type Asking = (ICoreWebView2DownloadStartingEventArgs, ICoreWebView2Deferral, Expected);

    // web views, their downloads and callbacks all live on the UI thread
    thread_local! {
        static HELD: RefCell<HashMap<u64, Held>> = RefCell::new(HashMap::new());
        static NEXT: Cell<u64> = const { Cell::new(1) };
        /// Downloads under way, by their number.
        static RUNNING: RefCell<HashMap<u32, ICoreWebView2DownloadOperation>> = RefCell::new(HashMap::new());
        /// Downloads the engine is holding until we say where to save them.
        static ASKING: RefCell<HashMap<u32, Asking>> = RefCell::new(HashMap::new());
    }

    fn text(read: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> windows::core::Result<String> {
        let mut raw = PWSTR::null();
        read(&mut raw)?;
        Ok(take_pwstr(raw))
    }

    fn engine_path(path: &Path) -> HSTRING {
        HSTRING::from(path.to_string_lossy().trim_start_matches(r"\\?\"))
    }

    /// Takes over this web view's downloads: every one is listed, followed and controlled from here, and the
    /// engine's file-type check is answered.
    pub fn watch(view: &WebView, intake: Intake) -> Result<(), String> {
        let core = view.webview();
        let (tab, ui, expected) = (intake.tab, intake.ui.clone(), intake.expected.clone());
        let starting: ICoreWebView2_4 = core.cast().map_err(|e| e.to_string())?;
        let handler = DownloadStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let operation = unsafe { args.DownloadOperation()? };
            let url = text(|p| unsafe { operation.Uri(p) })?;
            let suggested = PathBuf::from(text(|p| unsafe { args.ResultFilePath(p) })?);
            let mut total = 0i64;
            let _ = unsafe { operation.TotalBytesToReceive(&mut total) };
            unsafe { args.SetHandled(true)? }; // Pelagic shows its own downloads screens
            match intake.take(&url, &suggested, total.max(0) as u64) {
                Taken::Refused => unsafe { args.SetCancel(true)? },
                Taken::Google(file) => {
                    unsafe { args.SetResultFilePath(&engine_path(&file))? };
                    follow_google(&operation, file, intake.ui.clone())?;
                }
                Taken::Listed { id, path, ask } => {
                    follow(id, &operation, intake.ui.clone())?;
                    if ask {
                        let deferral = unsafe { args.GetDeferral()? };
                        ASKING.with_borrow_mut(|a| a.insert(id, (args.clone(), deferral, intake.expected.clone())));
                    } else if unsafe { args.SetResultFilePath(&engine_path(&path)) }.is_err() {
                        unsafe { args.SetCancel(true)? };
                    }
                }
            }
            Ok(())
        }));
        let mut token = Default::default();
        unsafe { starting.add_DownloadStarting(&handler, &mut token) }.map_err(|e| e.to_string())?;

        let checks: ICoreWebView2_26 = core.cast().map_err(|e| e.to_string())?;
        let handler = SaveFileSecurityCheckStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let path = PathBuf::from(text(|p| unsafe { args.FilePath(p) })?);
            if !expected.lock().is_ok_and(|e| e.iter().any(|p| same_file(p, &path))) {
                return Ok(());
            }
            if !is_program(&path) {
                return unsafe { args.SetSuppressDefaultPolicy(true) };
            }
            let deferral = unsafe { args.GetDeferral()? };
            let key = NEXT.get();
            NEXT.set(key + 1);
            HELD.with_borrow_mut(|h| h.insert(key, (args.clone(), deferral)));
            ui.run(move |app| app.download_held(tab, key, path));
            Ok(())
        }));
        let mut token = Default::default();
        unsafe { checks.add_SaveFileSecurityCheckStarting(&handler, &mut token) }.map_err(|e| e.to_string())
    }

    fn follow(id: u32, operation: &ICoreWebView2DownloadOperation, ui: Ui) -> windows::core::Result<()> {
        let changed = StateChangedEventHandler::create(Box::new(move |_, _| {
            ui.run(move |app| app.download_changed(id));
            Ok(())
        }));
        let mut token = Default::default();
        unsafe { operation.add_StateChanged(&changed, &mut token)? };
        RUNNING.with_borrow_mut(|r| r.insert(id, operation.clone()));
        Ok(())
    }

    /// Google's password export has no row in the list: it is only waited for.
    fn follow_google(operation: &ICoreWebView2DownloadOperation, file: PathBuf, ui: Ui) -> windows::core::Result<()> {
        let told = Cell::new(false);
        let changed = StateChangedEventHandler::create(Box::new(move |operation, _| {
            let Some(operation) = operation else { return Ok(()) };
            let r = read(&operation);
            if matches!(r.state, "downloading") || told.replace(true) {
                return Ok(());
            }
            let ok = r.state == "done";
            if !ok {
                let _ = unsafe { operation.Cancel() };
            }
            let file = file.clone();
            ui.run(move |app| {
                features::passwords::google_download_done(app, Some(&file), ok);
                app.downloads_settled();
            });
            Ok(())
        }));
        let mut token = Default::default();
        unsafe { operation.add_StateChanged(&changed, &mut token) }
    }

    /// The engine's state and interrupt reason, as the list puts it. A download that stopped but can carry on counts
    /// as paused.
    pub(super) fn interpret(state: COREWEBVIEW2_DOWNLOAD_STATE, reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON,
                            resumable: bool) -> (&'static str, &'static str) {
        if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
            return ("done", "");
        }
        if state != COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
            return ("downloading", "");
        }
        let why = match reason {
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED => return ("paused", ""),
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED
            | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_SHUTDOWN => return ("cancelled", ""),
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED => "no permission to write the file there",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE => "not enough space on the disk",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NAME_TOO_LONG => "the file name is too long",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_LARGE => "the file is too large for the disk",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_MALICIOUS
            | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED_BY_POLICY
            | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_SECURITY_CHECK_FAILED => "blocked by a security check",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_FAILED
            | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TRANSIENT_ERROR => "the file couldn't be written",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_SHORT
            | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_HASH_MISMATCH
            | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CONTENT_LENGTH_MISMATCH => "the file arrived incomplete",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED => "the connection was lost",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT => "the connection timed out",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED
            | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_INVALID_REQUEST
            | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_SERVER_DOWN => "network problem",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNAUTHORIZED
            | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FORBIDDEN => "the server refused",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_BAD_CONTENT => "the server doesn't have the file",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CERTIFICATE_PROBLEM => "the server's certificate isn't trusted",
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_DOWNLOAD_PROCESS_CRASHED => "the web engine stopped",
            _ => "the server stopped sending it",
        };
        (if resumable { "paused" } else { "failed" }, why)
    }

    fn read(operation: &ICoreWebView2DownloadOperation) -> Report {
        let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
        let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
        let mut resumable = BOOL::default();
        let (mut received, mut total) = (0i64, 0i64);
        unsafe {
            let _ = operation.State(&mut state);
            let _ = operation.InterruptReason(&mut reason);
            let _ = operation.CanResume(&mut resumable);
            let _ = operation.BytesReceived(&mut received);
            let _ = operation.TotalBytesToReceive(&mut total);
        }
        let (state, error) = interpret(state, reason, resumable.as_bool());
        let path = (state == "done").then(|| text(|p| unsafe { operation.ResultFilePath(p) }).ok()).flatten()
            .filter(|p| !p.is_empty()).map(PathBuf::from);
        Report { state, error: error.into(), received: received.max(0) as u64, total: total.max(0) as u64, path }
    }

    fn running(id: u32) -> Option<ICoreWebView2DownloadOperation> {
        RUNNING.with_borrow(|r| r.get(&id).cloned())
    }

    pub fn report(id: u32) -> Option<Report> {
        running(id).map(|o| read(&o))
    }

    pub fn pause(id: u32) -> Result<(), String> {
        let o = running(id).ok_or("this download has ended")?;
        unsafe { o.Pause() }.map_err(|e| format!("couldn't pause: {e}"))
    }

    pub fn resume(id: u32) -> Result<(), String> {
        let o = running(id).ok_or("this download has ended")?;
        unsafe { o.Resume() }.map_err(|e| format!("couldn't resume: {e}"))
    }

    /// Stops a download for good.
    pub fn cancel(id: u32) {
        if let Some((args, deferral, _)) = ASKING.with_borrow_mut(|a| a.remove(&id)) {
            let _ = unsafe { args.SetCancel(true) };
            let _ = unsafe { deferral.Complete() };
        }
        if let Some(o) = RUNNING.with_borrow_mut(|r| r.remove(&id)) {
            let _ = unsafe { o.Cancel() };
        }
    }

    /// Lets go of a download that has ended.
    pub fn forget(id: u32) {
        ASKING.with_borrow_mut(|a| a.remove(&id));
        RUNNING.with_borrow_mut(|r| r.remove(&id));
    }

    /// Answers a download that was waiting to be told where to go.
    pub fn save_to(id: u32, path: &Path) -> Result<(), String> {
        let (args, deferral, expected) = ASKING.with_borrow_mut(|a| a.remove(&id)).ok_or("this download has ended")?;
        if let Ok(mut e) = expected.lock() {
            e.push(path.to_path_buf());
        }
        let set = unsafe { args.SetResultFilePath(&engine_path(path)) };
        if set.is_err() {
            let _ = unsafe { args.SetCancel(true) };
        }
        set.and_then(|()| unsafe { deferral.Complete() }).map_err(|e| format!("couldn't save there: {e}"))
    }

    /// The system's "Save as" dialog, owned by the window `owner`. Blocks: call it off the UI thread.
    pub fn save_dialog(owner: isize, suggested: &Path) -> Option<PathBuf> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok().ok()?;
            let ask = || -> windows::core::Result<PathBuf> {
                let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
                dialog.SetTitle(w!("Save download"))?;
                if let Some(name) = suggested.file_name() {
                    dialog.SetFileName(&HSTRING::from(name))?;
                }
                if let Some(ext) = suggested.extension() {
                    dialog.SetDefaultExtension(&HSTRING::from(ext))?;
                }
                if let Some(dir) = suggested.parent()
                    && let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(dir), None)
                {
                    dialog.SetFolder(&folder)?;
                }
                dialog.Show(Some(HWND(owner as *mut _)))?;
                let raw = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
                let path = raw.to_string();
                CoTaskMemFree(Some(raw.0 as *const _));
                Ok(PathBuf::from(path?))
            };
            let chosen = ask().ok();
            CoUninitialize();
            chosen
        }
    }

    /// Keeps (finishes) or deletes a held download.
    pub fn answer(key: u64, keep: bool) {
        let Some((args, deferral)) = HELD.with_borrow_mut(|h| h.remove(&key)) else { return };
        unsafe {
            let result = if keep { args.SetSuppressDefaultPolicy(true) } else { args.SetCancelSave(true) };
            if let Err(e) = result.and_then(|()| deferral.Complete()) {
                eprintln!("could not answer a held download: {e}");
            }
        }
    }

    pub fn mute(view: &WebView) {
        if let Ok(webview) = view.webview().cast::<ICoreWebView2_8>() {
            let _ = unsafe { webview.SetIsMuted(true) };
        }
    }
}

#[cfg(not(windows))]
pub mod engine {
    //! WebKitGTK holds nothing back and gives no handle on a running download: see [`super::CONTROLS`].
    use super::{Intake, Report};
    use std::path::Path;
    use wry::WebView;

    const NONE: &str = "not supported on this system";

    pub fn watch(_view: &WebView, _intake: Intake) -> Result<(), String> {
        Ok(())
    }

    pub fn report(_id: u32) -> Option<Report> {
        None
    }

    pub fn pause(_id: u32) -> Result<(), String> {
        Err(NONE.into())
    }

    pub fn resume(_id: u32) -> Result<(), String> {
        Err(NONE.into())
    }

    pub fn cancel(_id: u32) {}

    pub fn forget(_id: u32) {}

    pub fn save_to(_id: u32, _path: &Path) -> Result<(), String> {
        Err(NONE.into())
    }

    pub fn answer(_key: u64, _keep: bool) {}

    pub fn mute(_view: &WebView) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn item(id: u32, url: &str, path: &str, state: &str) -> DownloadItem {
        DownloadItem { id, tab: 1, url: url.into(), path: path.into(), state: state.into(), ..Default::default() }
    }

    fn report(state: &'static str, received: u64) -> Report {
        Report { state, received, total: 100, ..Default::default() }
    }

    fn states(d: &[DownloadItem]) -> Vec<(u32, &str)> {
        d.iter().map(|i| (i.id, i.state.as_str())).collect()
    }

    #[test]
    fn programs_are_recognised() {
        for p in [r"C:\d\setup.exe", r"C:\d\Setup.EXE", r"C:\d\a.msi", r"C:\d\a.ps1", r"C:\d\a.tar.js", r"C:\d\a.exe. "] {
            assert!(is_program(Path::new(p)), "{p}");
        }
        for p in [r"C:\d\a.zip", r"C:\d\a.pdf", r"C:\d\exe", r"C:\d\a.exe.txt", r"C:\d\photo.jpg", r"C:\d\disk.iso"] {
            assert!(!is_program(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn numbers_are_never_handed_out_twice() {
        let first = new_id();
        // (the list being emptied in between changes nothing: numbers don't come from it)
        let second = new_id();
        assert!(second > first);
    }

    #[test]
    fn one_address_twice_finishing_out_of_order() {
        let mut d = vec![item(7, "u", r"C:\d\a.zip", "downloading"), item(8, "u", r"C:\d\a (1).zip", "downloading")];
        let done = Report { path: Some(r"C:\d\a (1).zip".into()), ..report("done", 100) };
        assert!(apply(&mut d, 8, &done));
        assert_eq!(states(&d), [(7, "downloading"), (8, "done")]);
        assert!(apply(&mut d, 7, &Report { error: "network problem".into(), ..report("failed", 40) }));
        assert_eq!(states(&d), [(7, "failed"), (8, "done")]);
        assert_eq!((d[0].received, d[0].error.as_str(), d[0].path.as_str()), (40, "network problem", r"C:\d\a.zip"));
        // a late report changes nothing, and one for a row that is gone touches no other
        assert!(apply(&mut d, 7, &report("downloading", 60)));
        d.remove(0);
        apply(&mut d, 7, &report("failed", 1));
        assert_eq!(states(&d), [(8, "done")]);
    }

    #[test]
    fn pausing_waiting_and_deleting() {
        let mut d = vec![item(1, "u", "p", "downloading"), item(2, "u", "q", "asking"), item(3, "u", "r", "confirm")];
        assert!(!apply(&mut d, 1, &report("paused", 10)));
        assert!(!apply(&mut d, 1, &report("downloading", 20)));
        // the engine carrying on doesn't answer the user's questions for them
        assert!(!apply(&mut d, 2, &report("downloading", 5)));
        assert!(!apply(&mut d, 3, &report("paused", 5)));
        assert_eq!(states(&d), [(1, "downloading"), (2, "asking"), (3, "confirm")]);
        assert!(apply(&mut d, 2, &report("failed", 5)), "but giving up does");
        assert_eq!(d[1].state, "failed");
        // a program the user chose to delete leaves the list once the engine lets go
        d[2].state = "discarding".into();
        assert!(!apply(&mut d, 3, &report("downloading", 6)));
        assert!(apply(&mut d, 3, &report("failed", 6)));
        assert_eq!(states(&d), [(1, "downloading"), (2, "failed")]);
    }

    #[test]
    fn speed_comes_from_the_last_two_counts() {
        let mut i = item(1, "u", "p", "downloading");
        let start = Instant::now();
        progress(&mut i, 1000, 0, start);
        assert_eq!(i.speed, 0.0);
        progress(&mut i, 5000, 9000, start + Duration::from_secs(2));
        assert_eq!((i.speed, i.received, i.total), (2000.0, 5000, 9000));
    }

    #[test]
    fn file_names_are_not_shared() {
        let dir = std::env::temp_dir().join(format!("pelagic-unique-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.zip"), b"x").unwrap();
        let busy = dir.join("A (1).zip").to_string_lossy().to_string(); // still arriving: no file yet
        let p = unique_path(&dir, "http://x/a.zip", Path::new("a.zip"), &[&busy]);
        assert_eq!(p, dir.join("a (2).zip"));
        assert_eq!(unique_path(&dir, "http://x/b%20c.txt?x=1", Path::new(""), &[]), dir.join("b c.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_numbers_the_longest_waiting_row_ends_first() {
        let mut d = vec![item(1, "u", r"C:\d\a.zip", "downloading"), item(2, "u", r"C:\d\a (1).zip", "downloading")];
        finish_by_address(&mut d, 1, "u", Some(Path::new(r"C:\d\a (1).zip")), true);
        assert_eq!(states(&d), [(1, "downloading"), (2, "done")]);
        finish_by_address(&mut d, 1, "u", None, false);
        assert_eq!(states(&d), [(1, "failed"), (2, "done")]);
    }

    #[test]
    fn test_runs_answer_the_save_question_themselves() {
        let suggested = Path::new(r"C:\nowhere\a.zip");
        assert_eq!(test_answer(None, suggested), Some(None));
        assert_eq!(test_answer(Some("cancel"), suggested), Some(None));
        assert_eq!(test_answer(Some("wait"), suggested), None);
        let temp = std::env::temp_dir();
        assert_eq!(test_answer(temp.to_str(), suggested), Some(Some(temp.join("a.zip"))));
    }

    /// Every button on the downloads screens has someone listening.
    #[test]
    fn every_command_on_the_downloads_screens_is_handled() {
        let rows: Vec<DownloadItem> = ["downloading", "paused", "asking", "confirm", "done", "failed", "cancelled"]
            .iter().enumerate().map(|(n, s)| item(n as u32, "http://x/a", file!(), s)).collect();
        let full = pages::downloads_page(&[], false, true);
        let mini = crate::downloads_ui::mini_page(&rows);
        let handlers = include_str!("pages_glue.rs");
        let mut seen = 0;
        for html in [&full, &mini] {
            for word in html.split(|c: char| !(c.is_ascii_lowercase() || c == '_')) {
                if word.starts_with("download_") || word.starts_with("downloads_") {
                    assert!(handlers.contains(&format!("\"{word}\"")), "no handler for {word}");
                    seen += 1;
                }
            }
        }
        assert!(seen > 20);
    }

    #[cfg(windows)]
    #[test]
    fn engine_states() {
        use webview2_com::Microsoft::Web::WebView2::Win32::*;
        let stopped = |reason, resumable| engine::interpret(COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, reason, resumable);
        assert_eq!(stopped(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED, true), ("paused", ""));
        assert_eq!(stopped(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED, false), ("cancelled", ""));
        assert_eq!(stopped(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED, true).0, "paused");
        assert_eq!(stopped(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED, false),
                   ("failed", "the connection was lost"));
        assert_eq!(engine::interpret(COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, Default::default(), false).0, "done");
        assert_eq!(engine::interpret(COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS, Default::default(), false).0, "downloading");
    }
}
