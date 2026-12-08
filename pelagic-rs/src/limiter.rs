//! The resource limiter (gauge button, Ctrl+Shift+L): a panel on the right, along the lines of Opera GX's control
//! panel, with limits on memory, processor time and network speed, the tab sleeping settings, and what each tab costs.
//!
//! - Memory: while Pelagic is over the limit, tabs off screen are put to sleep (rest.rs), longest unseen first.
//! - Processor: the web engine's processes share a hard cap (a Windows job, resources.rs).
//! - Network: each tab's connection is slowed to the chosen speeds through the engine's DevTools protocol.

use crate::rest::Asked;
use crate::store::{Store, display_url};
use crate::{App, Ev, devtools, resources};
use extensions::sleeper;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use wry::{WebView, WebViewBuilder, http::Request};

pub const MIN_MEMORY_MB: u64 = 256;
const DEFAULT_MEMORY_MB: u64 = 2048;
const DEFAULT_CPU_PERCENT: u64 = 50;
/// Without "hard", a tab seen this recently is not closed for the memory limit.
const RECENT: Duration = Duration::from_secs(60);
/// Closing a page frees its memory over a few seconds: look again before closing the next one.
const BETWEEN_SLEEPS: Duration = Duration::from_secs(5);

/// The chosen limits (settings keys `limit_*`). Network speeds are in kilobits per second; 0 means unlimited.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub memory_on: bool,
    pub memory_mb: u64,
    pub memory_hard: bool,
    pub cpu_on: bool,
    pub cpu_percent: u32,
    pub net_on: bool,
    pub down_kbps: u64,
    pub up_kbps: u64,
}

impl Limits {
    pub fn read(store: &Store) -> Limits {
        let number = |key: &str, default: u64| store.get(key).as_u64().unwrap_or(default);
        Limits {
            memory_on: store.get_bool("limit_ram_on", false),
            memory_mb: number("limit_ram_mb", DEFAULT_MEMORY_MB).max(MIN_MEMORY_MB),
            memory_hard: store.get_bool("limit_ram_hard", false),
            cpu_on: store.get_bool("limit_cpu_on", false),
            cpu_percent: number("limit_cpu_percent", DEFAULT_CPU_PERCENT).clamp(5, 100) as u32,
            net_on: store.get_bool("limit_net_on", false),
            down_kbps: number("limit_net_down", 0),
            up_kbps: number("limit_net_up", 0),
        }
    }

    pub fn any(&self) -> bool {
        self.memory_on || self.cpu_on || self.net_on
    }

    /// Parameters for the engine's network emulation, or None when the network is not limited.
    pub fn network(&self) -> Option<Value> {
        if !self.net_on || (self.down_kbps == 0 && self.up_kbps == 0) {
            return None;
        }
        // the engine wants bytes per second, and -1 for no limit
        let bytes = |kbps: u64| if kbps == 0 { -1.0 } else { kbps as f64 * 1000.0 / 8.0 };
        Some(json!({"offline": false, "latency": 0, "downloadThroughput": bytes(self.down_kbps),
                    "uploadThroughput": bytes(self.up_kbps)}))
    }
}

/// Saves one setting from the panel. Anything that isn't one of its settings, or has the wrong type, is ignored.
fn save_setting(store: &mut Store, key: &str, value: &Value) -> bool {
    let fits = match key {
        "limit_ram_on" | "limit_ram_hard" | "limit_cpu_on" | "limit_net_on" | sleeper::SETTING_ON => value.is_boolean(),
        "limit_ram_mb" | "limit_cpu_percent" | "limit_net_down" | "limit_net_up" | sleeper::SETTING_MINUTES => value.is_u64(),
        _ => false,
    };
    if fits {
        store.set(key, value.clone());
    }
    fits
}

/// A tab that could be closed to get under the memory limit.
#[derive(Debug, Clone, Copy)]
pub struct Candidate {
    pub id: u32,
    pub unseen: Duration,
    pub audible: bool,
}

/// Over the memory limit: which tab goes next. The longest unseen one; tabs seen in the last minute are left alone
/// unless the limit is "hard", and then silent tabs still go before ones playing sound.
pub fn pick(candidates: &[Candidate], hard: bool) -> Option<u32> {
    candidates.iter()
        .filter(|c| hard || c.unseen >= RECENT)
        .max_by_key(|c| (!c.audible, c.unseen))
        .map(|c| c.id)
}

/// Processor use between two looks at the processes' running totals.
#[derive(Default)]
pub struct Meter {
    last: Option<(Instant, HashMap<u32, u64>)>,
}

impl Meter {
    /// `cycles`: run so far, for every process there is, the idle one included, so that between two looks they add up
    /// to the whole processor. Returns the percent of it that the processes in `ours` used.
    pub fn percent(&mut self, now: Instant, cycles: HashMap<u32, u64>, ours: &[u32]) -> Option<f64> {
        let before = self.last.replace((now, cycles));
        let (then, old) = before?;
        let (_, new) = self.last.as_ref()?;
        let wall = now.saturating_duration_since(then);
        // after a long gap the average would say nothing about now
        if wall < Duration::from_millis(200) || wall > Duration::from_secs(15) {
            return None;
        }
        // a process that wasn't there before has no starting point
        let ran = |pid: &u32| Some(new.get(pid)?.saturating_sub(*old.get(pid)?));
        let all: u64 = new.keys().filter_map(ran).sum();
        let used: u64 = ours.iter().filter_map(ran).sum();
        (all > 0).then(|| (used as f64 / all as f64 * 100.0).min(100.0))
    }
}

#[derive(Default)]
pub struct Limiter {
    /// The panel, while it's open.
    pub view: Option<WebView>,
    cap: Option<resources::CpuCap>,
    cap_error: Option<String>,
    meter: Meter,
    memory: u64,
    cpu: Option<f64>,
    /// Per tab: memory of the process showing its page, and how many tabs share that process.
    tab_memory: HashMap<u32, (u64, usize)>,
    last_sleep: Option<Instant>,
    /// Over the memory limit with nothing left that may be closed.
    stuck: bool,
    /// The tabs currently have a network limit on them.
    slowed: bool,
    /// What the last button did, when it has something to say.
    note: String,
}

impl App {
    /// A panel (AI or limiter) is taking the right side of the window.
    pub(crate) fn side_open(&self) -> bool {
        self.panel_open || self.limiter.view.is_some()
    }

    /// Once at start, before any page loads: the processor cap has to hold the engine before it starts the processes
    /// that run pages. Then applies the saved limits.
    pub(crate) fn limiter_start(&mut self) {
        self.limiter.cap = resources::CpuCap::new();
        self.apply_cpu_limit();
    }

    pub(crate) fn limiter_exit(&mut self) {
        self.limiter.cap = None; // lifts the cap
    }

    fn limits(&self) -> Limits {
        Limits::read(&self.store.lock().unwrap())
    }

    fn apply_cpu_limit(&mut self) {
        let limits = self.limits();
        let pid = resources::browser_process(&self.chrome);
        let result = match (&mut self.limiter.cap, pid) {
            (Some(cap), Some(pid)) => cap.attach(pid).and_then(|()| cap.set(limits.cpu_on.then_some(limits.cpu_percent))),
            _ => Err("not available on this system".to_string()),
        };
        let error = result.err();
        if error.is_some() && error != self.limiter.cap_error {
            eprintln!("the processor limit is unavailable: {}", error.as_deref().unwrap_or(""));
        }
        self.limiter.cap_error = error;
    }

    /// The network limit, for a web view that was just made.
    pub(crate) fn slow_new_view(&self, view: &WebView) {
        if let Some(conditions) = self.limits().network() {
            slow(view, Some(&conditions));
        }
    }

    /// The network settings changed: tell every tab.
    fn apply_network_limit(&mut self) {
        let conditions = self.limits().network();
        if conditions.is_none() && !self.limiter.slowed {
            return;
        }
        for t in &self.tabs {
            if let Some(v) = &t.view {
                slow(v, conditions.as_ref());
            }
        }
        self.limiter.slowed = conditions.is_some();
    }

    /// Every tick. Costs nothing unless the panel is open or a memory limit is on.
    pub(crate) fn limiter_tick(&mut self) {
        self.apply_cpu_limit();
        let limits = self.limits();
        self.limiter.slowed |= limits.network().is_some();
        if self.limiter.view.is_none() && !limits.memory_on {
            return;
        }
        self.measure();
        self.enforce_memory_limit(&limits);
        if self.limiter.view.is_some() {
            self.measure_tabs();
            self.show_limiter();
        }
    }

    /// Memory and processor time of Pelagic and every process of its web engine.
    fn measure(&mut self) {
        let mut pids = resources::web_processes(&self.chrome);
        pids.push(std::process::id());
        let all = resources::every_process();
        self.limiter.memory = pids.iter().filter_map(|pid| all.get(pid)).map(|u| u.memory).sum();
        let cycles: HashMap<u32, u64> = all.iter().map(|(pid, u)| (*pid, u.cycles)).collect();
        if let Some(p) = self.limiter.meter.percent(Instant::now(), cycles, &pids) {
            self.limiter.cpu = Some(p);
        }
    }

    /// Finds the process behind each tab's page (the answer comes back later).
    fn measure_tabs(&mut self) {
        let frames: Vec<(u32, u32)> = self.tabs.iter()
            .filter_map(|t| Some((t.id, resources::frame_id(t.view.as_ref()?)?))).collect();
        let ui = self.ui();
        resources::page_processes(&self.chrome, move |processes| {
            let pids: Vec<u32> = processes.values().copied().collect();
            let usage = resources::usage_of(&pids);
            let mut by_tab = HashMap::new();
            for (tab, frame) in &frames {
                let Some(pid) = processes.get(frame) else { continue };
                let sharing = frames.iter().filter(|(_, f)| processes.get(f) == Some(pid)).count();
                if let Some(u) = usage.get(pid) {
                    by_tab.insert(*tab, (u.memory, sharing));
                }
            }
            ui.run(move |app| {
                if app.limiter.tab_memory != by_tab {
                    app.limiter.tab_memory = by_tab;
                    app.show_limiter();
                }
            });
        });
    }

    fn enforce_memory_limit(&mut self, limits: &Limits) {
        self.limiter.stuck = false;
        if !limits.memory_on || self.limiter.memory <= limits.memory_mb << 20 {
            return;
        }
        // the gentle step first: everything off screen keeps its memory small
        let mut lowered = false;
        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            if i != self.active && t.view.is_some() && !t.rest.is_low() {
                self.lower_tab(i);
                lowered = true;
            }
        }
        if lowered || self.limiter.last_sleep.is_some_and(|t| t.elapsed() < BETWEEN_SLEEPS) {
            return;
        }
        let asked = if limits.memory_hard { Asked::ByHardLimit } else { Asked::ByTime };
        let now = Instant::now();
        let candidates: Vec<Candidate> = (0..self.tabs.len())
            .filter_map(|i| {
                let facts = self.tab_facts(i);
                facts.stays_awake(asked).is_none().then(|| Candidate {
                    id: self.tabs[i].id,
                    unseen: self.tabs[i].rest.hidden_for(now) * crate::rest::speed(),
                    audible: facts.audible,
                })
            })
            .collect();
        match pick(&candidates, limits.memory_hard) {
            Some(id) => {
                if self.sleep_tab(id, asked).is_ok() {
                    self.limiter.last_sleep = Some(now);
                }
            }
            // tabs seen a moment ago will qualify soon: only say "stuck" when nothing is left at all
            None => self.limiter.stuck = candidates.is_empty(),
        }
    }

    /// Opens or closes the panel. It is only kept while open: a hidden page would use memory too.
    pub(crate) fn toggle_limiter(&mut self) {
        if self.limiter.view.take().is_some() {
            self.layout();
            if let Some(v) = self.current().and_then(|t| t.view.as_ref()) {
                let _ = v.focus();
            }
            return;
        }
        self.panel_open = false;
        let p = self.proxy.clone();
        let bounds = crate::panel_rect(&self.window, self.bar_visible());
        let view = WebViewBuilder::new_with_web_context(&mut self.context)
            .with_html(include_str!("limiter.html"))
            .with_bounds(bounds)
            .with_ipc_handler(move |req: Request<String>| {
                let _ = p.send_event(Ev::LimiterIpc { body: req.body().clone() });
            })
            .build_as_child(&self.window);
        match view {
            Ok(v) => {
                let _ = v.focus();
                self.limiter.view = Some(v);
                self.limiter.note.clear();
            }
            Err(e) => eprintln!("could not open the resource limiter: {e}"),
        }
        self.layout();
    }

    pub(crate) fn on_limiter_ipc(&mut self, msg: &Value) {
        let id = msg["id"].as_u64().map(|v| v as u32);
        self.limiter.note.clear();
        match msg["cmd"].as_str().unwrap_or("") {
            "ready" => {
                self.measure();
                self.measure_tabs();
            }
            "set" => {
                let key = msg["key"].as_str().unwrap_or("");
                if !save_setting(&mut self.store.lock().unwrap(), key, &msg["value"]) {
                    return;
                }
                self.apply_cpu_limit();
                self.apply_network_limit();
                self.limiter.last_sleep = None;
                self.render();
            }
            "sleep" => {
                if let Some(Err(why)) = id.map(|id| self.sleep_tab(id, Asked::ByUser)) {
                    self.limiter.note = format!("That tab stays awake: {why}.");
                }
            }
            "sleep_all" => {
                let n = self.sleep_background_tabs();
                self.limiter.note = match n {
                    0 => "No tab could be put to sleep.".into(),
                    1 => "Put 1 tab to sleep.".into(),
                    n => format!("Put {n} tabs to sleep."),
                };
            }
            "select" => {
                if let Some(i) = id.and_then(|id| self.index_of(id)) {
                    self.select(i);
                }
            }
            "close_tab" => {
                if let Some(i) = id.and_then(|id| self.index_of(id)) {
                    self.close(i);
                }
            }
            "close" => return self.toggle_limiter(),
            _ => return,
        }
        self.show_limiter();
    }

    fn limiter_state(&self) -> Value {
        let (limits, sleep) = {
            let store = self.store.lock().unwrap();
            (Limits::read(&store), crate::rest::settings_json(&store))
        };
        let tabs: Vec<Value> = (0..self.tabs.len())
            .map(|i| {
                let t = &self.tabs[i];
                let active = i == self.active;
                let state = if active { "active" } else if t.view.is_none() { "asleep" } else if t.rest.paused { "paused" }
                    else { "awake" };
                let awake_why = (!active && t.view.is_some()).then(|| self.tab_facts(i).stays_awake(Asked::ByUser)).flatten();
                let memory = t.view.as_ref().and_then(|_| self.limiter.tab_memory.get(&t.id));
                json!({"id": t.id, "title": if t.title.is_empty() { display_url(&t.url) } else { t.title.clone() },
                       "state": state, "why": awake_why, "memory": memory.map(|m| m.0), "sharing": memory.map(|m| m.1)})
            })
            .collect();
        json!({
            "memory": self.limiter.memory,
            "totalMemory": resources::total_memory(),
            "cpu": self.limiter.cpu,
            "limits": {"ramOn": limits.memory_on, "ramMb": limits.memory_mb, "ramHard": limits.memory_hard,
                       "cpuOn": limits.cpu_on, "cpuPercent": limits.cpu_percent,
                       "netOn": limits.net_on, "down": limits.down_kbps, "up": limits.up_kbps},
            "sleep": sleep,
            "cpuError": self.limiter.cap_error,
            "stuck": self.limiter.stuck,
            "note": self.limiter.note,
            "tabs": tabs,
        })
    }

    pub(crate) fn show_limiter(&self) {
        if let Some(v) = &self.limiter.view {
            let _ = v.evaluate_script(&format!("window.limiter && window.limiter.update({})", self.limiter_state()));
        }
    }
}

/// Slows one web view's network to `conditions`, or lifts the limit.
fn slow(view: &WebView, conditions: Option<&Value>) {
    let report = |method: &'static str| move |r: Result<String, String>| {
        if let Err(e) = r {
            eprintln!("network limit: {method} failed: {e}");
        }
    };
    match conditions {
        Some(c) => {
            // (the engine keeps no copies of what passes through: the buffers are set to nothing)
            devtools::call(view, "Network.enable", &json!({"maxTotalBufferSize": 0, "maxResourceBufferSize": 0}),
                           report("Network.enable"));
            devtools::call(view, "Network.emulateNetworkConditions", c, report("Network.emulateNetworkConditions"));
        }
        None => {
            devtools::call(view, "Network.emulateNetworkConditions",
                           &json!({"offline": false, "latency": 0, "downloadThroughput": -1, "uploadThroughput": -1}),
                           report("Network.emulateNetworkConditions"));
            devtools::call(view, "Network.disable", &json!({}), report("Network.disable"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_limits_become_bytes_per_second() {
        let mut l = Limits { memory_on: false, memory_mb: 2048, memory_hard: false, cpu_on: false, cpu_percent: 50,
                             net_on: true, down_kbps: 8000, up_kbps: 0 };
        let c = l.network().unwrap();
        assert_eq!((c["downloadThroughput"].as_f64(), c["uploadThroughput"].as_f64()), (Some(1_000_000.0), Some(-1.0)));
        l.down_kbps = 0;
        assert_eq!(l.network(), None);
        l.up_kbps = 80;
        assert!(l.network().is_some());
        l.net_on = false;
        assert_eq!(l.network(), None);
    }

    #[test]
    fn the_longest_unseen_tab_goes_first() {
        let c = |id, secs, audible| Candidate { id, unseen: Duration::from_secs(secs), audible };
        let tabs = [c(1, 100, false), c(2, 900, true), c(3, 400, false), c(4, 950, false)];
        assert_eq!(pick(&tabs, false), Some(4));
        // silent tabs before the one playing sound, however long that one has been away
        let tabs = [c(1, 100, false), c(2, 900, true), c(3, 400, false), c(4, 5, false)];
        assert_eq!(pick(&tabs, false), Some(3));
        assert_eq!(pick(&tabs, true), Some(3));
        assert_eq!(pick(&[c(2, 900, true)], true), Some(2));
        assert_eq!(pick(&[c(4, 5, false)], false), None);
        assert_eq!(pick(&[c(4, 5, false)], true), Some(4));
        assert_eq!(pick(&[], true), None);
    }

    #[test]
    fn processor_use_is_a_share_of_all_processors() {
        let mut m = Meter::default();
        let t0 = Instant::now();
        // process 0 is the idle one
        assert_eq!(m.percent(t0, HashMap::from([(0, 5000), (1, 100), (7, 40)]), &[1, 2]), None);
        // since then: 600 idle, 100 by someone else, 300 by process 1; process 2 is new, so it has no starting point
        let later = HashMap::from([(0, 5600), (1, 400), (2, 9000), (7, 140)]);
        let p = m.percent(t0 + Duration::from_secs(2), later, &[1, 2]).unwrap();
        assert!((p - 30.0).abs() < 0.01, "{p}");
        // a long gap starts over
        assert_eq!(m.percent(t0 + Duration::from_secs(60), HashMap::new(), &[1]), None);
    }
}
