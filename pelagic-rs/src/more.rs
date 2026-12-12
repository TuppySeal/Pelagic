//! State for the browser features added from the Python Pelagic (translate page, session restore, the private
//! window, ...), kept together so that `App` only carries one field for them.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

#[derive(Default)]
pub struct More {
    /// Tabs whose page is translated (translate.rs).
    pub translated: HashSet<u32>,
    /// The translation each tab is waiting for: results of an older one are ignored.
    pub translate_gen: HashMap<u32, u64>,
    gen_counter: u64,
    /// This is the one Pelagic using the profile and not a private window: its tabs and window are kept for the next
    /// start (session.rs).
    pub session_on: bool,
    /// The last run didn't close properly.
    pub crashed: bool,
    /// When the tab titles were last written to the session.
    pub titles_written: Option<Instant>,
    /// The sites whose logo the toolbar has been sent (it keeps them for the tab strip).
    pub icons_sent: std::cell::RefCell<HashSet<String>>,
    /// What the agent was last asked to do (for the usage log).
    pub agent_task: String,
    /// The two tabs of a split view, left and right (split.rs).
    pub split: Option<[u32; 2]>,
    /// Two pages were last laid out in halves: the next layout has to give them the whole page again.
    pub halved: std::cell::Cell<bool>,
    /// When each tab's page last crashed or was ended (crashes.rs).
    pub page_crashes: HashMap<u32, Instant>,
    /// The tab the crashed or stuck page's bar is about.
    pub crash_bar_tab: Option<u32>,
    /// The stuck page the person chose to wait for, and when (it isn't asked about again for a while).
    pub hung_wait: Option<(u32, Instant)>,
    /// Tabs whose page the engine said stopped responding, and that haven't answered since.
    pub stuck: HashSet<u32>,
    /// The web engine's main process is gone (handled once).
    pub engine_gone: bool,
    /// The last end of a process every web view shares that was written down, and when: each of them reports it.
    pub shared_failure: Option<(String, Instant)>,
    /// When this Pelagic started, if it was started again because the last one's engine stopped.
    pub engine_restarted: Option<Instant>,
    /// Close now, without the usual checks: the engine is gone (the event loop sees to it).
    pub quit_now: bool,
}

impl More {
    pub fn next_gen(&mut self) -> u64 {
        self.gen_counter += 1;
        self.gen_counter
    }

    /// A tab started loading a page: whatever was done to the old one (a translation) is gone.
    pub fn page_changed(&mut self, tab: u32) {
        self.translated.remove(&tab);
        self.translate_gen.remove(&tab);
    }

    /// A tab was closed.
    pub fn tab_gone(&mut self, tab: u32) {
        self.page_changed(tab);
        self.page_crashes.remove(&tab);
        self.stuck.remove(&tab);
        if self.split.is_some_and(|pair| pair.contains(&tab)) {
            self.split = None; // one half is gone: the split ends
        }
    }
}
