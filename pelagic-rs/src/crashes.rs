//! When a part of the web engine stops (WebView2's ProcessFailed event): a page's process crashes, hangs or is
//! ended (for running out of memory, say), or the engine itself goes. Before this nothing happened: a crashed page
//! stayed blank or showed the engine's error page, and with the engine gone the window stayed up showing nothing and
//! doing nothing, which looks like Pelagic itself has crashed.
//!
//! - A page's process ended: the page on screen loads again by itself; if it ends again within [`AGAIN`], a bar
//!   says so and offers Reload instead. A tab in the background is put to sleep, so it loads again when it's opened.
//! - The page on screen stopped responding: a bar offers Reload (which ends the stuck process, as Chromium's "Exit
//!   page" does) or Wait, and mentions the processor limit if it's on (limiter.rs). It goes by itself when the page
//!   answers again (a script queued behind whatever keeps it busy runs), and when its tab is left. The engine says
//!   a page is stuck only once, so Pelagic keeps track: a page still stuck is asked about again when its tab is back
//!   in front, and [`WAIT_AGAIN`] after Wait.
//! - The toolbar's page ended: it is drawn again.
//! - The engine itself ended: the tabs are saved and Pelagic starts again (`--after` waits for this one to close),
//!   which brings them back. If that happens again right after such a restart, Pelagic says so and closes instead.
//! - Anything else (a frame's, the graphics or the network process): the engine starts those again by itself. (It
//!   couldn't start the network process again while it was in the processor cap's job the wrong way round: see
//!   resources::CpuCap.)
//!
//! Each of them is written to the profile's problems.log (problems.rs).

use crate::{App, Ui, private, problems, resources};
use std::time::{Duration, Instant};

/// A page whose process ends again this soon after the last time isn't reloaded by itself again.
pub const AGAIN: Duration = Duration::from_secs(60);
/// The engine ending again this soon after Pelagic restarted for it: Pelagic closes instead.
const RESTARTED_RECENTLY: Duration = Duration::from_secs(120);
/// A stuck page the person chose to wait for is asked about again after this, if it's still stuck.
pub const WAIT_AGAIN: Duration = Duration::from_secs(30);
/// Every web view reports the end of a process they share within this: written down once.
const SAME_FAILURE: Duration = Duration::from_secs(2);

pub const CRASH_BAR: &str = "page_crashed";
pub const HUNG_BAR: &str = "page_hung";
/// `--after=<process id>`: wait for that Pelagic to close before starting (it's restarting for its engine).
pub const AFTER_ARG: &str = "--after=";
/// The engine ended and Pelagic started again: say so once its toolbar is up.
pub const RESTARTED_ARG: &str = "--engine-restarted";

/// Which process stopped (COREWEBVIEW2_PROCESS_FAILED_KIND).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The engine's main process: every page and the toolbar are gone with it.
    Engine,
    /// The process drawing a tab's page (or the toolbar).
    Page,
    /// That process is stuck: it doesn't answer clicks or keys.
    PageHung,
    /// The process of a frame inside a page (an ad, a video player).
    Frame,
    /// The graphics process.
    Graphics,
    /// Another helper process (utility, sandbox helper, plug-in, unknown).
    Helper(i32),
}

impl Kind {
    pub fn from_engine(kind: i32) -> Kind {
        match kind {
            0 => Kind::Engine,
            1 => Kind::Page,
            2 => Kind::PageHung,
            3 => Kind::Frame,
            6 => Kind::Graphics,
            k => Kind::Helper(k),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: Kind,
    /// COREWEBVIEW2_PROCESS_FAILED_REASON, when the engine says.
    pub reason: Option<i32>,
    pub exit_code: Option<i32>,
    /// The engine's name for the process ("Utility: Network Service"), when it has one.
    pub process: String,
}

impl Failure {
    /// Why it stopped, as the end of a sentence ("" when the engine didn't say).
    pub fn why(&self) -> &'static str {
        match self.reason {
            Some(0) => " for no reason the engine knows",
            Some(1) => " because it stopped responding",
            Some(2) => " because it was ended",
            Some(3) => " because it crashed",
            Some(4) => " because it couldn't start",
            Some(5) => " because it ran out of memory",
            Some(6) => " because its profile folder was deleted",
            _ => "",
        }
    }

    /// The problems.log entry. `site`: the tab's site, if it was a tab's ("" for the toolbar or none).
    pub fn log_text(&self, site: &str, toolbar: bool) -> String {
        let what = match self.kind {
            Kind::Engine => "The web engine's main process".to_string(),
            Kind::Page | Kind::PageHung if toolbar => "The toolbar's page process".to_string(),
            Kind::Page | Kind::PageHung => "A page's process".to_string(),
            Kind::Frame => "The process of a frame inside a page".to_string(),
            Kind::Graphics => "The graphics process".to_string(),
            Kind::Helper(k) if self.process.is_empty() => format!("A helper process (kind {k})"),
            Kind::Helper(k) => format!("A helper process ({}, kind {k})", self.process),
        };
        let did = if self.kind == Kind::PageHung { " stopped responding".to_string() } else { format!(" ended{}", self.why()) };
        let code = self.exit_code.filter(|c| *c != 0 && self.kind != Kind::PageHung)
            .map(|c| format!(" (exit code 0x{:08X})", c as u32)).unwrap_or_default();
        let place = if site.is_empty() { String::new() } else { format!(" (tab on {site})") };
        format!("{what}{did}{code}{place}")
    }
}

/// What to do about a tab whose page's process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageAction {
    Reload,
    /// Off screen: put to sleep; it loads when opened.
    Sleep,
    /// It ended again just now: say so instead of reloading it over and over.
    Tell,
}

/// `shown`: the page is on screen; `before`: when that tab's page last ended.
pub fn page_action(shown: bool, before: Option<Instant>, now: Instant) -> PageAction {
    if !shown {
        PageAction::Sleep
    } else if before.is_some_and(|t| now.saturating_duration_since(t) < AGAIN) {
        PageAction::Tell
    } else {
        PageAction::Reload
    }
}

pub fn crash_text(f: &Failure) -> String {
    match f.reason {
        Some(5) => "This page ran out of memory again, so it wasn't loaded again by itself.".into(),
        _ => "This page stopped working again, so it wasn't loaded again by itself.".into(),
    }
}

/// `cpu_limit`: the processor limit's percent, when it's on.
pub fn hung_text(cpu_limit: Option<u32>) -> String {
    match cpu_limit {
        Some(p) => format!("This page isn't responding. The processor limit is on ({p} %), which may be slowing it down."),
        None => "This page isn't responding.".into(),
    }
}

/// The Pelagic to wait for, from the command line (`--after=1234`).
pub fn after_pid<S: AsRef<str>>(args: &[S]) -> Option<u32> {
    args.iter().find_map(|a| a.as_ref().strip_prefix(AFTER_ARG)?.parse().ok())
}

/// A site's name for the log, from an address ("" for none).
fn site_of(url: &str) -> String {
    crate::intercept::host_of(url)
}

impl App {
    /// From a web view's ProcessFailed: `tab` is None for the toolbar.
    pub(crate) fn process_failed(&mut self, tab: Option<u32>, f: Failure) {
        let site = tab.and_then(|id| self.tab_url(id)).map(|u| site_of(&u)).unwrap_or_default();
        match (f.kind, tab) {
            (Kind::Engine, _) => self.engine_gone(&f),
            (Kind::Page, Some(id)) => {
                problems::note(&f.log_text(&site, false));
                self.page_crashed(id, &f);
            }
            (Kind::Page, None) => {
                problems::note(&f.log_text("", true));
                self.chrome_page.loading_again();
                let _ = self.chrome.load_html(include_str!("chrome.html")); // it says "ready" and gets everything again
            }
            (Kind::PageHung, Some(id)) => self.page_hung(id, &f, &site),
            (Kind::PageHung, None) => {}
            (Kind::Graphics | Kind::Helper(_), _) => self.shared_failed(&f),
            _ => problems::note(&f.log_text(&site, tab.is_none())),
        }
    }

    /// A process the toolbar and every tab share (the graphics process, a helper such as the network service) ended:
    /// each web view reports it, but it's written down once, and without a tab's site (it wasn't that tab's).
    fn shared_failed(&mut self, f: &Failure) {
        let text = f.log_text("", false);
        let now = Instant::now();
        if self.more.shared_failure.as_ref().is_some_and(|(t, at)| *t == text && now.saturating_duration_since(*at) < SAME_FAILURE) {
            return;
        }
        problems::note(&text);
        self.more.shared_failure = Some((text, now));
    }

    fn page_crashed(&mut self, id: u32, f: &Failure) {
        let Some(i) = self.index_of(id) else { return };
        if self.tabs[i].view.is_none() {
            return;
        }
        let now = Instant::now();
        let before = self.more.page_crashes.insert(id, now);
        self.more.stuck.remove(&id);
        if self.more.crash_bar_tab == Some(id) && self.infobar_showing() == HUNG_BAR {
            self.more.crash_bar_tab = None;
            self.hide_infobar(HUNG_BAR); // (it isn't stuck any more: it's gone)
        }
        match page_action(self.on_screen(i), before, now) {
            PageAction::Reload => {
                if let Some(v) = &self.tabs[i].view {
                    let _ = v.reload();
                }
            }
            PageAction::Sleep => {
                self.close_page(i);
                self.render();
            }
            PageAction::Tell => {
                self.more.crash_bar_tab = Some(id);
                self.show_infobar(CRASH_BAR, &crash_text(f), &[("reload", "Reload"), ("", "OK")]);
            }
        }
    }

    /// The engine says a page stopped responding once (not again while it stays stuck): it's written down, the page
    /// counts as stuck until it answers, and it's asked about while it's on screen. A page off screen is left as it
    /// is (it may be busy, not stuck for good) and asked about if it's still stuck when it's back.
    fn page_hung(&mut self, id: u32, f: &Failure, site: &str) {
        let Some(i) = self.index_of(id) else { return };
        if self.tabs[i].view.is_none() {
            return;
        }
        if self.more.stuck.insert(id) {
            problems::note(&f.log_text(site, false));
            // the page answering again (a long script ended, say) ends that: this little script runs as soon as the
            // page is free to run it
            let ui = self.ui();
            if let Some(v) = &self.tabs[i].view {
                let _ = v.evaluate_script_with_callback("1", move |answer| {
                    if answer.trim() == "1" {
                        ui.run(move |app| app.page_answers(id));
                    }
                });
            }
        }
        self.ask_stuck(id);
    }

    /// Asks about a stuck page: if it's on screen and still stuck, and it isn't being asked about already or was
    /// waited for just now.
    fn ask_stuck(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        let asked = self.more.crash_bar_tab == Some(id) && self.infobar_showing() == HUNG_BAR;
        let waiting = self.more.hung_wait.is_some_and(|(tab, at)| tab == id && at.elapsed() < WAIT_AGAIN);
        if !self.more.stuck.contains(&id) || self.tabs[i].view.is_none() || !self.on_screen(i) || asked || waiting {
            return;
        }
        let limits = crate::limiter::Limits::read(&self.store.lock().unwrap());
        self.more.crash_bar_tab = Some(id);
        self.show_infobar(HUNG_BAR, &hung_text(limits.cpu_on.then_some(limits.cpu_percent)),
                          &[("reload", "Reload"), ("wait", "Wait")]);
    }

    /// A stuck page answered again: the question about it goes.
    fn page_answers(&mut self, id: u32) {
        if !self.more.stuck.remove(&id) {
            return;
        }
        problems::note("That page is responding again");
        if self.more.crash_bar_tab == Some(id) && self.infobar_showing() == HUNG_BAR {
            self.more.crash_bar_tab = None;
            self.hide_infobar(HUNG_BAR);
        }
    }

    /// A new page started loading in a tab (a page whose process is stuck can't): it isn't stuck.
    pub(crate) fn crash_page_started(&mut self, id: u32) {
        self.more.stuck.remove(&id);
    }

    /// A button of the crashed or stuck page's bar.
    pub(crate) fn crash_bar(&mut self, id: &str, cmd: &str) {
        let Some(tab) = self.more.crash_bar_tab.take() else { return };
        match (id, cmd) {
            (HUNG_BAR, "reload") => self.end_stuck_page(tab),
            (HUNG_BAR, _) => {
                // asked about again after a while if it's still stuck then (the engine doesn't say it again)
                self.more.hung_wait = Some((tab, Instant::now()));
                self.ui().later(WAIT_AGAIN.as_millis() as u64 + 100, move |app| app.ask_stuck(tab));
            }
            (_, "reload") => {
                self.more.page_crashes.remove(&tab);
                self.reload_tab(tab);
            }
            _ => {}
        }
    }

    /// Another tab was brought to the front: the bar about a crashed or stuck page goes with the page it's about,
    /// and a page still stuck is asked about again now that it's back.
    pub(crate) fn crash_bar_follow(&mut self) {
        if let Some(tab) = self.more.crash_bar_tab
            && !self.minimized
            && !self.index_of(tab).is_some_and(|i| self.on_screen(i))
        {
            self.more.crash_bar_tab = None;
            let showing = self.infobar_showing();
            if showing == CRASH_BAR || showing == HUNG_BAR {
                self.hide_infobar(&showing);
            }
        }
        if let Some(id) = self.active_tab_id() {
            self.ask_stuck(id);
        }
    }

    /// Ends the process of a stuck page (a reload can't get through to it); the page then loads again, as after a
    /// crash. If its process can't be found, it is reloaded.
    fn end_stuck_page(&mut self, tab: u32) {
        let frame = self.tab_webview(tab).and_then(resources::frame_id);
        let Some(frame) = frame else { return self.reload_tab(tab) };
        let ui = self.ui();
        resources::page_processes(&self.chrome, move |processes| {
            let pid = processes.get(&frame).copied();
            ui.run(move |app| {
                app.more.page_crashes.remove(&tab); // its end is no crash of its own: it loads again
                if !pid.is_some_and(resources::end_process) {
                    app.reload_tab(tab);
                }
            });
        });
    }

    /// The engine's main process is gone, and every web view with it (each one reports it: handled once).
    fn engine_gone(&mut self, f: &Failure) {
        if std::mem::replace(&mut self.more.engine_gone, true) {
            return;
        }
        problems::note(&f.log_text("", false));
        let again = self.more.engine_restarted.is_some_and(|t| t.elapsed() < RESTARTED_RECENTLY);
        if self.more.session_on && !private::is_private() && !again && start_again() {
            problems::note("Pelagic is starting again, and bringing its tabs back");
        } else {
            problems::note("Pelagic closed, because its web engine stopped");
            if !crate::test_offscreen() {
                self.engine_message(again);
            }
        }
        self.more.quit_now = true;
    }

    #[cfg(windows)]
    fn engine_message(&self, again: bool) {
        use tao::platform::windows::WindowExtWindows;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_OK, MessageBoxW};
        use windows::core::HSTRING;
        let text = if again {
            "The web engine Pelagic uses (Microsoft Edge WebView2) stopped working again, right after Pelagic restarted \
             it. Pelagic will close now; your tabs will be back when you start it again.\n\nIf this keeps happening, \
             restarting the computer or updating Microsoft Edge WebView2 may help."
        } else {
            "The web engine Pelagic uses (Microsoft Edge WebView2) stopped working. Pelagic will close now; your tabs \
             will be back when you start it again."
        };
        let owner = HWND(self.window.hwnd() as _);
        unsafe { MessageBoxW(Some(owner), &HSTRING::from(text), &HSTRING::from(crate::APP_NAME), MB_OK | MB_ICONWARNING) };
    }

    #[cfg(not(windows))]
    fn engine_message(&self, _again: bool) {}

    /// At start, when the last Pelagic restarted for its engine: says so once the toolbar is up.
    pub(crate) fn engine_restart_notice(&mut self) {
        if self.more.engine_restarted.is_none() {
            return;
        }
        self.more.crashed = false; // (the crash notice would say the same)
        self.ui().later(1500, |app| {
            app.show_infobar("engine_restarted",
                             "The web engine stopped working, so Pelagic started again and brought your tabs back.",
                             &[("", "OK")]);
        });
    }
}

/// Starts this program again, to take over once this one has closed. False if it couldn't.
fn start_again() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(format!("{AFTER_ARG}{}", std::process::id())).arg(RESTARTED_ARG);
    resources::spawn_uncapped(&mut cmd, 0).is_ok()
}

/// Waits (up to `up_to`) for a process to end: the Pelagic this one takes over from.
#[cfg(windows)]
pub fn wait_for_exit(pid: u32, up_to: Duration) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    // (already gone: nothing to wait for)
    let Ok(h) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else { return };
    unsafe {
        WaitForSingleObject(h, up_to.as_millis().min(u128::from(u32::MAX - 1)) as u32);
        let _ = CloseHandle(h);
    }
}

#[cfg(not(windows))]
pub fn wait_for_exit(_pid: u32, _up_to: Duration) {}

/// Listens for the failures of a web view's processes. `tab` is None for the toolbar.
#[cfg(windows)]
pub(crate) fn watch(view: &wry::WebView, tab: Option<u32>, ui: Ui) -> Result<(), String> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_REASON, ICoreWebView2ProcessFailedEventArgs2,
    };
    use webview2_com::ProcessFailedEventHandler;
    use windows::core::{Interface, PWSTR};
    use wry::WebViewExtWindows;
    let core = view.webview();
    let handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        // SAFETY: the engine's arguments, valid during the call
        unsafe { args.ProcessFailedKind(&mut kind)? };
        let mut f = Failure { kind: Kind::from_engine(kind.0), reason: None, exit_code: None, process: String::new() };
        if let Ok(more) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
            let (mut reason, mut code, mut name) = (COREWEBVIEW2_PROCESS_FAILED_REASON::default(), 0i32, PWSTR::null());
            // SAFETY: as above; the name is the caller's to free, which take_pwstr does
            unsafe {
                if more.Reason(&mut reason).is_ok() {
                    f.reason = Some(reason.0);
                }
                if more.ExitCode(&mut code).is_ok() {
                    f.exit_code = Some(code);
                }
                if more.ProcessDescription(&mut name).is_ok() && !name.is_null() {
                    f.process = webview2_com::take_pwstr(name);
                }
            }
        }
        ui.run(move |app| app.process_failed(tab, f));
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: the engine's own web view and a handler that lives as long as it needs to
    unsafe { core.add_ProcessFailed(&handler, &mut token) }.map_err(|e| e.to_string())
}

#[cfg(not(windows))]
pub(crate) fn watch(_view: &wry::WebView, _tab: Option<u32>, _ui: Ui) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(kind: i32, reason: Option<i32>, code: Option<i32>) -> Failure {
        Failure { kind: Kind::from_engine(kind), reason, exit_code: code, process: String::new() }
    }

    #[test]
    fn the_engines_kinds() {
        assert_eq!([0, 1, 2, 3, 6].map(Kind::from_engine), [Kind::Engine, Kind::Page, Kind::PageHung, Kind::Frame, Kind::Graphics]);
        assert_eq!(Kind::from_engine(4), Kind::Helper(4));
        assert_eq!(Kind::from_engine(9), Kind::Helper(9));
    }

    #[test]
    fn what_the_log_says() {
        assert_eq!(failure(1, Some(3), Some(0xC000_0005_u32 as i32)).log_text("amazon.com", false),
                   "A page's process ended because it crashed (exit code 0xC0000005) (tab on amazon.com)");
        assert_eq!(failure(1, Some(5), Some(0)).log_text("", true), "The toolbar's page process ended because it ran out of memory");
        assert_eq!(failure(2, Some(1), Some(0)).log_text("example.com", false),
                   "A page's process stopped responding (tab on example.com)");
        assert_eq!(failure(0, None, None).log_text("", false), "The web engine's main process ended");
        assert_eq!(failure(6, Some(3), Some(1)).log_text("", false),
                   "The graphics process ended because it crashed (exit code 0x00000001)");
        let mut f = failure(4, Some(2), None);
        f.process = "Utility: Network Service".into();
        assert_eq!(f.log_text("", false), "A helper process (Utility: Network Service, kind 4) ended because it was ended");
        assert_eq!(failure(3, Some(0), None).log_text("news.example", false),
                   "The process of a frame inside a page ended for no reason the engine knows (tab on news.example)");
    }

    #[test]
    fn a_crashed_page_loads_again_once() {
        let now = Instant::now();
        assert_eq!(page_action(true, None, now), PageAction::Reload);
        assert_eq!(page_action(true, Some(now - Duration::from_secs(5)), now), PageAction::Tell);
        assert_eq!(page_action(true, now.checked_sub(AGAIN + Duration::from_secs(1)), now), PageAction::Reload);
        assert_eq!(page_action(false, None, now), PageAction::Sleep);
        assert_eq!(page_action(false, Some(now), now), PageAction::Sleep);
    }

    #[test]
    fn bars_and_arguments() {
        assert!(crash_text(&failure(1, Some(5), None)).contains("ran out of memory"));
        assert!(crash_text(&failure(1, Some(3), None)).starts_with("This page stopped working again"));
        assert_eq!(hung_text(None), "This page isn't responding.");
        assert!(hung_text(Some(5)).contains("processor limit is on (5 %)"));
        assert_eq!(after_pid(&["--engine-restarted", "--after=4321"]), Some(4321));
        assert_eq!(after_pid(&["--after=x", "https://example.com"]), None);
        assert_eq!(after_pid::<&str>(&[]), None);
    }
}
