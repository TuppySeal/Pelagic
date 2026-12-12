//! Giving memory back. A tab that isn't on screen is first told to keep its memory small, then paused (it keeps its
//! page but stops running), and after "tab_sleep_minutes" put to sleep: its page is closed, while its title and place
//! stay in the tab strip, and it loads again when opened. A minimized window pauses the tab on screen too, and one
//! left unused (in the background, or nobody at the computer) has what's on screen keep its memory small.
//!
//! Tabs that are busy are left alone (see `Facts`): sound playing, a download, something typed into the page, the AI
//! or an automation working in it, or a site allowed to send notifications or use the camera or microphone.

use crate::{App, Tab, resources};
use extensions::sleeper;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// How long a tab is off screen before it is told to keep its memory small.
const LOW_AFTER: Duration = Duration::from_secs(10);
/// ... before it is paused.
const PAUSE_AFTER: Duration = Duration::from_secs(5 * 60);
/// ... before a minimized window's tabs (the one on screen too) are paused.
const PAUSE_MINIMIZED_AFTER: Duration = Duration::from_secs(60);
/// A tab that played sound this recently still counts as playing (between two songs, say).
const SOUND_LINGERS: Duration = Duration::from_secs(60);
/// How long a window on screen goes unused before its toolbar and tab are told to keep their memory small.
const UNUSED_AFTER: Duration = Duration::from_secs(3 * 60);

/// What the sleeper remembers about a tab.
#[derive(Debug, Default)]
pub struct Rest {
    /// When the tab left the screen; None while it's on it.
    hidden: Option<Instant>,
    /// Told to keep its memory small.
    low: bool,
    /// Paused, or about to be.
    pausing: bool,
    pub paused: bool,
    /// The user typed into the page on show: closing it would lose that.
    pub typed: bool,
    /// DevTools were opened on it.
    pub devtools: bool,
    /// Loading again after sleep: not a new visit for the history.
    pub quiet_load: bool,
    last_sound: Option<Instant>,
}

impl Rest {
    pub fn hidden_for(&self, now: Instant) -> Duration {
        self.hidden.map(|h| now.saturating_duration_since(h)).unwrap_or_default()
    }

    /// Told to keep its memory small.
    pub fn is_low(&self) -> bool {
        self.low
    }
}

/// The reasons a tab might have to stay awake.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    pub url: String,
    pub on_screen: bool,
    pub loading: bool,
    pub asleep: bool,
    pub audible: bool,
    pub devtools: bool,
    pub agent: bool,
    pub downloading: bool,
    pub automation: bool,
    /// The site may notify you, or use the camera or microphone.
    pub trusted: bool,
    pub typed: bool,
}

/// Who wants the tab to sleep.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Asked {
    /// The timer, or the memory limit.
    ByTime,
    /// The user, from a menu or the limiter panel.
    ByUser,
    /// The "hard" memory limit: sound and site permissions don't hold it back.
    ByHardLimit,
}

impl Facts {
    /// Why the tab can't be closed to save memory (None: it can). The words are shown in the limiter panel.
    pub fn stays_awake(&self, asked: Asked) -> Option<&'static str> {
        let scheme = self.url.split_once(':').map(|s| s.0.to_ascii_lowercase()).unwrap_or_default();
        if self.asleep {
            Some("already asleep")
        } else if self.on_screen {
            Some("on screen")
        } else if self.typed {
            Some("you typed in it")
        } else if self.downloading {
            Some("downloading")
        } else if self.agent {
            Some("the AI is working")
        } else if self.automation {
            Some("an automation is using it")
        } else if self.devtools {
            Some("DevTools were opened")
        } else if self.audible && asked != Asked::ByHardLimit {
            Some("playing sound")
        } else if self.trusted && asked == Asked::ByTime {
            Some("may notify you or use camera/mic")
        } else if self.loading && asked != Asked::ByUser {
            Some("loading")
        } else if scheme == "blob" {
            Some("can't be loaded again")
        } else {
            // the shared rules (sleeper.py) have the last word, e.g. blank and data: pages can't come back
            let info = sleeper::TabInfo { url: self.url.clone(), ..Default::default() };
            (!sleeper::can_sleep(&info, true)).then_some("can't be loaded again")
        }
    }

    /// Doing something, so that the tab on screen should be left alone even while nobody uses the window.
    pub fn busy_on_screen(&self) -> bool {
        self.loading || self.audible || self.devtools || self.agent || self.automation || self.trusted
    }

    /// May be paused: nothing it's doing would stop. (Typed text survives a pause.)
    pub fn may_pause(&self) -> bool {
        !(self.asleep || self.on_screen || self.loading || self.audible || self.devtools || self.agent
            || self.downloading || self.automation || self.trusted
            // Pelagic's own pages are kept up to date from outside, and cost little
            || crate::store::is_internal(&self.url))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Nothing,
    Lower,
    Pause,
    Sleep,
}

/// What to do next with a tab that has been off screen for `hidden`. `sleep_after` is None when sleeping is off.
pub fn next_step(facts: &Facts, hidden: Duration, low: bool, paused: bool, minimized: bool,
                 sleep_after: Option<Duration>) -> Step {
    if facts.asleep || facts.on_screen {
        return Step::Nothing;
    }
    if sleep_after.is_some_and(|t| hidden >= t) && facts.stays_awake(Asked::ByTime).is_none() {
        return Step::Sleep;
    }
    let pause_after = if minimized { PAUSE_MINIMIZED_AFTER } else { PAUSE_AFTER };
    if !paused && hidden >= pause_after.min(sleep_after.unwrap_or(pause_after)) && facts.may_pause() {
        return Step::Pause;
    }
    if !low && hidden >= LOW_AFTER {
        return Step::Lower;
    }
    Step::Nothing
}

/// Whether a window that's on screen counts as unused: it has been behind other windows, or nobody has touched the
/// keyboard or mouse, for a while.
pub fn unused(in_background: Duration, away: Duration) -> bool {
    in_background >= UNUSED_AFTER || away >= UNUSED_AFTER
}

/// What is known about the window being used.
#[derive(Debug, Default)]
pub struct Idle {
    /// Since when another window has been in front.
    left: Option<Instant>,
    /// The toolbar and the tab on screen were told to keep their memory small.
    settled: bool,
}

/// Test runs may shorten the waits: PELAGIC_TEST_REST_SPEEDUP=60 makes a minute pass as a second.
pub(crate) fn speed() -> u32 {
    if !crate::test_offscreen() {
        return 1;
    }
    std::env::var("PELAGIC_TEST_REST_SPEEDUP").ok().and_then(|v| v.parse().ok()).filter(|n| *n >= 1).unwrap_or(1)
}

impl App {
    pub(crate) fn tab_facts(&self, i: usize) -> Facts {
        let t = &self.tabs[i];
        Facts {
            url: t.url.clone(),
            on_screen: self.on_screen(i),
            loading: t.loading,
            asleep: t.view.is_none(),
            audible: t.rest.last_sound.is_some_and(|s| s.elapsed() < SOUND_LINGERS),
            devtools: t.rest.devtools,
            agent: self.agent.is_some(),
            downloading: self.tab_is_downloading(t.id),
            automation: crate::features::automations::uses_tab(self, t.id),
            trusted: crate::features::platform::keeps_running(self, &t.url),
            typed: t.rest.typed,
        }
    }

    /// Notes which tabs are playing sound right now, and which paused ones something woke up.
    fn listen_for_sound(&mut self) {
        let mut changed = false;
        for t in &mut self.tabs {
            let Some(v) = &t.view else {
                changed |= std::mem::take(&mut t.playing);
                continue;
            };
            if t.rest.paused && !resources::is_paused(v) {
                t.rest.paused = false; // (a script from the app resumed it)
            }
            // a paused page makes no sound
            let playing = !t.rest.paused && resources::is_playing_audio(v);
            if playing {
                t.rest.last_sound = Some(Instant::now());
            }
            if playing != t.playing {
                t.playing = playing;
                changed = true; // the tab strip shows a speaker on the tab
            }
        }
        if changed {
            self.render();
        }
    }

    /// Every tick: moves the tabs that are off screen further along (memory small, paused, asleep).
    pub(crate) fn rest_tick(&mut self) {
        self.check_minimized();
        self.settle_tick();
        self.listen_for_sound();
        let sleep_after = {
            let store = self.store.lock().unwrap();
            sleeper::enabled(&store.get(sleeper::SETTING_ON))
                .then(|| Duration::from_secs(sleeper::minutes(&store.get(sleeper::SETTING_MINUTES)) * 60))
        };
        let (now, speed) = (Instant::now(), speed());
        let mut slept = false;
        for i in 0..self.tabs.len() {
            let on_screen = self.on_screen(i); // (the tab beside it in a split view is on screen too)
            let rest = &mut self.tabs[i].rest;
            if on_screen {
                rest.hidden = None;
                continue;
            }
            rest.hidden.get_or_insert(now);
            let (hidden, low, paused) = (rest.hidden_for(now) * speed, rest.low, rest.paused || rest.pausing);
            let facts = self.tab_facts(i);
            match next_step(&facts, hidden, low, paused, self.minimized, sleep_after) {
                Step::Nothing => {}
                Step::Lower => self.lower_tab(i),
                Step::Pause => self.pause_tab(i),
                Step::Sleep => slept |= self.close_page(i),
            }
        }
        if slept {
            self.render();
        }
    }

    /// The window on screen but unused: its toolbar and tab are asked to keep their memory small until it's used
    /// again. Nothing is paused: pages go on running and can be seen.
    pub(crate) fn settle_tick(&mut self) {
        if self.minimized {
            return; // handled as a whole in check_minimized
        }
        let now = Instant::now();
        if resources::in_front(&self.window) {
            self.idle.left = None;
        } else {
            self.idle.left.get_or_insert(now);
        }
        let in_background = self.idle.left.map(|t| now.saturating_duration_since(t)).unwrap_or_default();
        // (test runs don't depend on whether someone is at the computer)
        let away = if crate::test_offscreen() { Duration::ZERO } else { resources::away() };
        let busy = self.active >= self.tabs.len() || self.tab_facts(self.active).busy_on_screen();
        let settle = !busy && unused(in_background * speed(), away);
        if settle {
            if !self.idle.settled {
                resources::set_low_memory(&self.chrome, true);
                if let Some(p) = &self.panel {
                    resources::set_low_memory(p, true);
                }
            }
            self.lower_tab(self.active); // (also one that came on screen meanwhile)
        } else if self.idle.settled {
            resources::set_low_memory(&self.chrome, false);
            if let Some(p) = &self.panel {
                resources::set_low_memory(p, !self.panel_open);
            }
            if self.active < self.tabs.len() {
                self.show_tab(self.active);
            }
        }
        self.idle.settled = settle;
    }

    pub(crate) fn lower_tab(&mut self, i: usize) {
        let t = &mut self.tabs[i];
        if let Some(v) = &t.view
            && !t.rest.low
        {
            resources::set_low_memory(v, true);
            t.rest.low = true;
        }
    }

    fn pause_tab(&mut self, i: usize) {
        self.lower_tab(i);
        let ui = self.ui();
        let t = &mut self.tabs[i];
        let id = t.id;
        let Some(v) = &t.view else { return };
        let _ = v.set_visible(false); // only a hidden page can be paused
        t.rest.pausing = true;
        resources::pause(v, move |ok| {
            ui.run(move |app| app.paused_tab(id, ok));
        });
    }

    fn paused_tab(&mut self, id: u32, ok: bool) {
        let Some(i) = self.index_of(id) else { return };
        let shown = self.on_screen(i);
        let t = &mut self.tabs[i];
        t.rest.pausing = false;
        if shown {
            // it came back on screen while the engine was pausing it
            self.show_tab(i);
        } else {
            t.rest.paused = ok;
        }
    }

    /// Gives the tab at `i` everything back, for the screen. (A sleeping tab is woken by `wake` first.)
    pub(crate) fn show_tab(&mut self, i: usize) {
        let t = &mut self.tabs[i];
        t.rest.hidden = None;
        let Some(v) = &t.view else { return };
        if t.rest.paused || t.rest.pausing {
            resources::resume(v);
            t.rest.paused = false;
        }
        if t.rest.low {
            resources::set_low_memory(v, false);
            t.rest.low = false;
        }
        let _ = v.set_visible(true);
    }

    /// Loads a sleeping tab's page again, in the same place in the strip.
    pub(crate) fn wake(&mut self, i: usize) {
        if self.tabs.get(i).is_none_or(|t| t.view.is_some()) {
            return;
        }
        let (id, url, zoom, page_url) =
            (self.tabs[i].id, self.tabs[i].url.clone(), self.tabs[i].zoom, self.tabs[i].page_url.clone());
        let visible = self.on_screen(i);
        let Some(view) = self.build_view(id, &url, visible, page_url) else { return };
        if zoom != 1.0 {
            let _ = view.zoom(zoom);
        }
        if self.tabs[i].muted {
            resources::set_muted(&view, true); // a tab that was muted stays muted after a nap
        }
        let t = &mut self.tabs[i];
        t.view = Some(view);
        t.loading = true;
        t.blocked = 0;
        t.rest = Rest { quiet_load: true, ..Default::default() };
    }

    /// Closes the page of the tab at `i` and keeps the tab. The caller has checked that it may.
    pub(crate) fn close_page(&mut self, i: usize) -> bool {
        crate::features::platform::perms::tab_gone(self, self.tabs[i].id);
        self.more.stuck.remove(&self.tabs[i].id); // (a page that was stuck is gone: it loads afresh when woken)
        let t: &mut Tab = &mut self.tabs[i];
        if t.view.take().is_none() {
            return false;
        }
        t.loading = false;
        t.rest = Rest::default();
        true
    }

    /// Puts a tab to sleep if it may; says why not otherwise.
    pub(crate) fn sleep_tab(&mut self, id: u32, asked: Asked) -> Result<(), &'static str> {
        let i = self.index_of(id).ok_or("the tab is gone")?;
        self.listen_for_sound();
        if let Some(why) = self.tab_facts(i).stays_awake(asked) {
            return Err(why);
        }
        self.close_page(i);
        self.render();
        Ok(())
    }

    /// "Sleep all background tabs": every tab that may.
    pub(crate) fn sleep_background_tabs(&mut self) -> usize {
        let ids: Vec<u32> = self.tabs.iter().map(|t| t.id).collect();
        ids.into_iter().filter(|id| self.sleep_tab(*id, Asked::ByUser).is_ok()).count()
    }

    /// Notices the window being minimized or brought back.
    pub(crate) fn check_minimized(&mut self) {
        let minimized = self.window.is_minimized();
        if minimized == self.minimized {
            return;
        }
        self.minimized = minimized;
        self.idle = Idle::default();
        resources::set_low_memory(&self.chrome, minimized);
        if minimized {
            if let Some(i) = (self.active < self.tabs.len()).then_some(self.active) {
                // nothing can be seen: the tab on screen may rest like the others
                if let Some(v) = &self.tabs[i].view {
                    let _ = v.set_visible(false);
                }
            }
        } else {
            self.show_tab(self.active);
            self.layout();
        }
    }

    /// What a page said about itself: the user typed into it.
    pub(crate) fn page_was_typed_in(&mut self, tab: u32) {
        if let Some(i) = self.index_of(tab) {
            self.tabs[i].rest.typed = true;
        }
    }
}

/// Runs in every page and frame: tells the app, once, that the user has typed text into the page.
pub const TYPED_SCRIPT: &str = r#"
(() => {
  const MARK = '__pelagic_typed';
  let told = false;
  const tell = () => {
    if (told) return;
    told = true;
    if (window.top === window) { if (window.ipc) window.ipc.postMessage(JSON.stringify({cmd: 'typed'})); }
    else window.top.postMessage(MARK, '*');
  };
  if (window.top === window) {
    window.addEventListener('message', (e) => { if (e.data === MARK) { e.stopImmediatePropagation(); tell(); } }, true);
  }
  window.addEventListener('input', (e) => {
    if (!e.isTrusted) return;
    const t = e.composedPath()[0];
    if (!t) return;
    const tag = (t.tagName || '').toLowerCase();
    const kind = (t.type || '').toLowerCase();
    if (t.isContentEditable || tag === 'textarea' ||
        (tag === 'input' && !['search', 'range', 'checkbox', 'radio', 'color', 'button', 'submit', 'file'].includes(kind))) tell();
  }, true);
})();
"#;

/// The sleep settings as the limiter panel shows them.
pub fn settings_json(store: &crate::store::Store) -> Value {
    json!({"on": sleeper::enabled(&store.get(sleeper::SETTING_ON)), "minutes": sleeper::minutes(&store.get(sleeper::SETTING_MINUTES))})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab() -> Facts {
        Facts { url: "https://example.com/".into(), ..Default::default() }
    }

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn a_hidden_tab_goes_small_then_pauses_then_sleeps() {
        let sleep = Some(30 * MIN);
        let step = |hidden, low, paused| next_step(&tab(), hidden, low, paused, false, sleep);
        assert_eq!(step(Duration::from_secs(2), false, false), Step::Nothing);
        assert_eq!(step(Duration::from_secs(15), false, false), Step::Lower);
        assert_eq!(step(Duration::from_secs(15), true, false), Step::Nothing);
        assert_eq!(step(6 * MIN, true, false), Step::Pause);
        assert_eq!(step(6 * MIN, true, true), Step::Nothing);
        assert_eq!(step(31 * MIN, true, true), Step::Sleep);
        // sleeping turned off: still paused, never closed
        assert_eq!(next_step(&tab(), 300 * MIN, true, true, false, None), Step::Nothing);
        // a minimized window pauses sooner
        assert_eq!(next_step(&tab(), 2 * MIN, true, false, true, sleep), Step::Pause);
        // a sleep time shorter than the pause time still pauses and sleeps in order
        assert_eq!(next_step(&tab(), 2 * MIN, true, false, false, Some(MIN)), Step::Sleep);
    }

    #[test]
    fn a_window_counts_as_unused_after_a_while_in_the_background_or_with_nobody_there() {
        assert!(!unused(Duration::ZERO, Duration::ZERO));
        assert!(!unused(2 * MIN, 2 * MIN));
        assert!(unused(3 * MIN, Duration::ZERO));
        assert!(unused(Duration::ZERO, 3 * MIN));
        // a page that's doing something is left alone
        assert!(!tab().busy_on_screen());
        assert!(Facts { audible: true, ..tab() }.busy_on_screen());
        assert!(Facts { trusted: true, ..tab() }.busy_on_screen());
        assert!(!Facts { typed: true, ..tab() }.busy_on_screen());
    }

    #[test]
    fn busy_tabs_stay_awake() {
        let long = 300 * MIN;
        let sleep = Some(30 * MIN);
        for (facts, step) in [
            (Facts { audible: true, ..tab() }, Step::Lower),
            (Facts { downloading: true, ..tab() }, Step::Lower),
            (Facts { automation: true, ..tab() }, Step::Lower),
            (Facts { agent: true, ..tab() }, Step::Lower),
            (Facts { trusted: true, ..tab() }, Step::Lower),
            // typed text survives a pause, but not closing the page
            (Facts { typed: true, ..tab() }, Step::Pause),
            (Facts { on_screen: true, ..tab() }, Step::Nothing),
            (Facts { asleep: true, ..tab() }, Step::Nothing),
        ] {
            assert_eq!(next_step(&facts, long, false, false, false, sleep), step, "{facts:?}");
        }
    }

    #[test]
    fn what_each_kind_of_request_may_close() {
        let sound = Facts { audible: true, ..tab() };
        assert!(sound.stays_awake(Asked::ByTime).is_some() && sound.stays_awake(Asked::ByUser).is_some());
        assert_eq!(sound.stays_awake(Asked::ByHardLimit), None);
        let trusted = Facts { trusted: true, ..tab() };
        assert!(trusted.stays_awake(Asked::ByTime).is_some());
        assert_eq!(trusted.stays_awake(Asked::ByUser), None);
        for asked in [Asked::ByTime, Asked::ByUser, Asked::ByHardLimit] {
            assert_eq!(Facts { typed: true, ..tab() }.stays_awake(asked), Some("you typed in it"));
            assert!(Facts { downloading: true, ..tab() }.stays_awake(asked).is_some());
            assert!(Facts { on_screen: true, ..tab() }.stays_awake(asked).is_some());
        }
        for url in ["about:blank", "data:text/html,x", "blob:https://x/1", "view-source:https://x", ""] {
            assert!(Facts { url: url.into(), ..Default::default() }.stays_awake(Asked::ByUser).is_some(), "{url}");
        }
        assert_eq!(Facts { url: "http://pelagic.localhost/history".into(), ..Default::default() }.stays_awake(Asked::ByTime), None);
    }
}
