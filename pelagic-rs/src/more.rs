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
        if self.split.is_some_and(|pair| pair.contains(&tab)) {
            self.split = None; // one half is gone: the split ends
        }
    }
}
