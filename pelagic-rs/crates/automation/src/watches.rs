//! The set of watchers and their scheduling state (Python's `Watcher` + `Watches`, without Qt). The app owns the
//! timer and the background tabs; this type decides what runs when, and what a result means.

use std::collections::HashMap;
use std::path::Path;

use serde_json::{Map, Value};

use crate::condition::{Snapshot, check_condition, describe_condition};
use crate::spec::{Then, WatchSpec};
use crate::step::Step;
use crate::util::{fmt_g, take_chars, truthy, utc_clock};

pub type WatchId = String;

/// At most this many enabled watchers.
pub const MAX_WATCHERS: usize = 10;
/// Consecutive failed runs before a watcher pauses itself.
pub const MAX_ERRORS: u32 = 4;
/// Seconds from `create(.., start=true)` to the first check.
pub const START_DELAY: f64 = 0.8;
/// Seconds from `resume` to the next check.
pub const RESUME_DELAY: f64 = 0.5;
/// How long the initial page load of a run may take.
pub const LOAD_TIMEOUT: f64 = 25.0;

/// A desktop/in-app notification to show (Python `Watches.notify`).
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub title: String,
    pub message: String,
}

/// What a match asks the app to do. The notification is always shown; the rest follow `then`.
#[derive(Clone, Debug, PartialEq)]
pub struct Wake {
    pub id: WatchId,
    pub name: String,
    pub url: String,
    pub reason: String,
    pub then: Vec<Then>,
    /// "Pelagic: {name}" / "{reason} — {url}".
    pub notice: Notice,
    /// Play the system beep.
    pub beep: bool,
    /// Open `url` in a normal tab.
    pub open_url: bool,
    /// The single user message to send to the AI (chat system prompt, ~700 max tokens); on a reply show it and
    /// notify "Pelagic AI: {name}" with its first 200 characters.
    pub ask_prompt: Option<String>,
    /// Open `url`, switch the panel to agent mode and start this task (skip with a notice if the AI is busy).
    pub agent_task: Option<String>,
}

/// The result of [`Watches::check`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// The condition holds now.
    pub met: bool,
    /// The watch fired (met, and either repeating after a false check or the first time).
    pub matched: bool,
    /// The condition's reason ("found “IN STOCK”", "Price is 30", "no condition", ...).
    pub summary: String,
    /// The watch stopped for good (one-shot match): close its background tab and save.
    pub stopped: bool,
    pub wake: Option<Wake>,
}

/// Result of [`Watches::begin`].
#[derive(Clone, Debug, PartialEq)]
pub enum Begin {
    /// Run these steps in the watch's background tab, then snapshot the page and call `check` (or `fail`).
    Run(Vec<Step>),
    /// The run/time limit was reached: the watch stopped. Show the notice, close its tab, save.
    Ended(Notice),
    /// Nothing to do (unknown id, already running, or disabled).
    Skip,
}

/// One watcher: its spec plus runtime state (runtime state is not persisted, as in Python).
#[derive(Clone, Debug)]
pub struct Watcher {
    pub spec: WatchSpec,
    pub enabled: bool,
    pub runs: u32,
    pub matches: u32,
    pub errors: u32,
    pub status: String,
    /// Unix time of the last finished check (0 if none).
    pub last_check: f64,
    /// Unix time of the next scheduled check, if any.
    pub next_run: Option<f64>,
    busy: bool,
    forced: bool,
    was_met: bool,
    fresh_tab: bool,
    state: HashMap<String, String>,
}

impl Watcher {
    fn new(spec: WatchSpec) -> Watcher {
        Watcher {
            spec,
            enabled: true,
            runs: 0,
            matches: 0,
            errors: 0,
            status: "waiting for first check".into(),
            last_check: 0.0,
            next_run: None,
            busy: false,
            forced: false,
            was_met: false,
            fresh_tab: true,
            state: HashMap::new(),
        }
    }

    pub fn id(&self) -> &str {
        &self.spec.id
    }

    pub fn name(&self) -> &str {
        &self.spec.name
    }

    /// A run is in progress (between `begin` and `check`/`fail`).
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// The two-line entry of the Automations window.
    pub fn list_line(&self) -> String {
        let s = &self.spec;
        format!(
            "{} {} — every {}s — {}\n    {}   ·   {} checks, {} matches   ·   {}",
            if self.enabled { "●" } else { "○" },
            s.name,
            fmt_g(s.every),
            describe_condition(s.condition.as_ref()),
            self.status,
            self.runs,
            self.matches,
            take_chars(&s.url, 70)
        )
    }

    fn schedule(&mut self, now: f64) {
        self.next_run = if self.enabled { Some(now + self.spec.every) } else { None };
    }

    fn finish(&mut self, status: String, now: f64) {
        self.busy = false;
        self.status = status;
        self.last_check = now;
        self.schedule(now);
    }

    fn halt(&mut self, why: &str) {
        self.enabled = false;
        self.busy = false;
        self.forced = false;
        self.next_run = None;
        self.fresh_tab = true;
        self.status = why.to_string();
    }

    fn steps(&self) -> Vec<Step> {
        let first = if self.busy { self.runs <= 1 } else { self.runs == 0 };
        let mut out = Vec::new();
        if self.spec.reload || first || self.fresh_tab {
            out.push(Step::Load { url: self.spec.url.clone(), timeout_secs: LOAD_TIMEOUT });
        }
        out.extend(self.spec.steps.iter().map(Step::from_raw));
        out
    }
}

/// Every watcher, in creation order.
#[derive(Clone, Debug)]
pub struct Watches {
    items: Vec<Watcher>,
    closing: bool,
    /// Formats a Unix time for status lines ("12:00:05 — not met (...)"). Defaults to UTC; give it local time.
    pub clock: fn(f64) -> String,
}

impl Default for Watches {
    fn default() -> Self {
        Watches { items: Vec::new(), closing: false, clock: utc_clock }
    }
}

impl Watches {
    pub fn new() -> Watches {
        Watches::default()
    }

    // ---------------------------------------------------------------- persistence

    /// Load from a JSON file: either the profile's settings.json (watchers under "watchers", as Python's Store
    /// keeps them) or a bare array of specs. A missing file gives an empty set. Enabled watchers are scheduled
    /// 3 s + 0.7 s × position after `now`; disabled ones are "paused". Invalid entries are skipped.
    pub fn load(path: &Path, now: f64) -> std::io::Result<Watches> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Watches::from_value(&serde_json::from_str(&text).unwrap_or(Value::Null), now)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Watches::new()),
            Err(e) => Err(e),
        }
    }

    /// See [`Watches::load`]; accepts a settings object or an array.
    pub fn from_value(v: &Value, now: f64) -> Watches {
        let list = match v {
            Value::Array(a) => a.as_slice(),
            Value::Object(o) => o.get("watchers").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]),
            _ => &[],
        };
        let mut w = Watches::new();
        for entry in list {
            let Ok(spec) = WatchSpec::from_value(entry) else { continue };
            let enabled = entry.get("_enabled").is_none_or(truthy);
            if w.create(spec, now, false).is_err() {
                continue;
            }
            let n = w.items.len() as f64;
            let last = w.items.last_mut().unwrap();
            if enabled {
                last.next_run = Some(now + 3.0 + 0.7 * n);
            } else {
                last.enabled = false;
                last.status = "paused".into();
            }
        }
        w
    }

    /// The saved list: every watcher with `_enabled`, except ones that stopped for good (done, finished, deleted).
    pub fn to_value(&self) -> Value {
        Value::Array(
            self.items
                .iter()
                .filter(|w| {
                    w.enabled || !["done", "finished", "deleted"].iter().any(|p| w.status.starts_with(p))
                })
                .map(|w| {
                    let mut v = w.spec.to_value();
                    v.as_object_mut().unwrap().insert("_enabled".into(), w.enabled.into());
                    v
                })
                .collect(),
        )
    }

    /// Write the list into `path` under "watchers", keeping every other key of an existing settings object
    /// (a missing or unreadable file becomes `{"watchers": [...]}`; a file holding an array is replaced by the
    /// array). Atomic (writes `<path>.tmp`, then renames). Does nothing after [`Watches::stop_all`], so quitting
    /// keeps the last saved list.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if self.closing {
            return Ok(());
        }
        let existing: Value = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Value::Null);
        let out = match existing {
            Value::Array(_) => self.to_value(),
            Value::Object(mut o) => {
                o.insert("watchers".into(), self.to_value());
                Value::Object(o)
            }
            _ => {
                let mut o = Map::new();
                o.insert("watchers".into(), self.to_value());
                Value::Object(o)
            }
        };
        let text = serde_json::to_string_pretty(&out).map_err(std::io::Error::other)?;
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }

    // ---------------------------------------------------------------- collection

    /// Add a watcher (confirm with the user first using `describe_spec` when the AI created it). Fails when
    /// MAX_WATCHERS are enabled. With `start`, the first check is due START_DELAY after `now`; without it the
    /// watcher is enabled but unscheduled until `resume`/`run_now`. A watcher with the same id is replaced.
    pub fn create(&mut self, spec: WatchSpec, now: f64, start: bool) -> Result<WatchId, String> {
        if self.items.iter().filter(|w| w.enabled).count() >= MAX_WATCHERS {
            return Err(format!("at most {MAX_WATCHERS} watchers can run at once; delete or pause one first"));
        }
        let id = spec.id.clone();
        self.items.retain(|w| w.spec.id != id);
        let mut w = Watcher::new(spec);
        if start {
            w.next_run = Some(now + START_DELAY);
        }
        self.items.push(w);
        Ok(id)
    }

    /// Remove a watcher (the app stops its run and closes its tab). Returns whether it existed.
    pub fn delete(&mut self, id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|w| w.spec.id != id);
        before != self.items.len()
    }

    pub fn get(&self, id: &str) -> Option<&Watcher> {
        self.items.iter().find(|w| w.spec.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Watcher> {
        self.items.iter_mut().find(|w| w.spec.id == id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Watcher> {
        self.items.iter()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// By id, exact name (case-insensitive), or else the first name containing `key`.
    pub fn find(&self, key: &str) -> Option<&Watcher> {
        let key = key.trim().to_lowercase();
        self.items
            .iter()
            .find(|w| w.spec.id == key || w.spec.name.to_lowercase() == key)
            .or_else(|| self.items.iter().find(|w| !key.is_empty() && w.spec.name.to_lowercase().contains(&key)))
    }

    // ---------------------------------------------------------------- scheduling

    /// Watchers whose check is due at `now` (enabled and scheduled, or asked to run now), not already running.
    pub fn due(&self, now: f64) -> Vec<WatchId> {
        self.items
            .iter()
            .filter(|w| !w.busy && (w.forced || (w.enabled && w.next_run.is_some_and(|t| t <= now))))
            .map(|w| w.spec.id.clone())
            .collect()
    }

    /// The earliest scheduled check, so the app can arm a single timer.
    pub fn next_due(&self) -> Option<f64> {
        self.items
            .iter()
            .filter(|w| !w.busy)
            .filter_map(|w| if w.forced { Some(f64::MIN) } else if w.enabled { w.next_run } else { None })
            .reduce(f64::min)
    }

    /// Start a run: checks the run/time limits, marks the watcher busy ("checking…") and returns its steps.
    pub fn begin(&mut self, id: &str, now: f64) -> Begin {
        let Some(w) = self.get_mut(id) else { return Begin::Skip };
        if w.busy || (!w.enabled && !w.forced) {
            return Begin::Skip;
        }
        if w.runs >= w.spec.max_runs || w.spec.until.is_some_and(|u| now > u) {
            let notice = Notice {
                title: format!("Pelagic: {}", w.spec.name),
                message: "Stopped: reached its run/time limit".into(),
            };
            w.halt("finished (limit reached)");
            return Begin::Ended(notice);
        }
        w.busy = true;
        w.forced = false;
        w.runs += 1;
        w.next_run = None;
        w.status = "checking…".into();
        let steps = w.steps();
        w.fresh_tab = false;
        Begin::Run(steps)
    }

    /// The steps of the current run (or of the next one when idle): a `Load` of the URL first when the spec
    /// reloads each time, on the first run, or after the watcher was stopped; then the spec's steps.
    pub fn steps_for(&self, id: &str) -> Vec<Step> {
        self.get(id).map(Watcher::steps).unwrap_or_default()
    }

    /// Record a successful run's page snapshot and decide whether the watch fires.
    pub fn check(&mut self, id: &str, snap: &Snapshot, now: f64) -> Outcome {
        let clock = self.clock;
        let Some(w) = self.get_mut(id) else {
            return Outcome { summary: "unknown watcher".into(), ..Outcome::default() };
        };
        w.errors = 0;
        let Some(cond) = w.spec.condition.clone() else {
            w.finish(format!("ran at {}", clock(now)), now);
            return Outcome { summary: "no condition".into(), ..Outcome::default() };
        };
        let (met, reason) = check_condition(&cond, snap, &mut w.state);
        let fire = met && (w.spec.repeat || !w.was_met);
        w.was_met = met;
        if !fire {
            w.finish(format!("{} — not met ({reason})", clock(now)), now);
            return Outcome { met, summary: reason, ..Outcome::default() };
        }
        w.matches += 1;
        w.busy = false;
        w.last_check = now;
        w.status = format!("MATCHED: {reason}");
        let wake = wake_for(w, &reason, snap);
        let stopped = !w.spec.repeat;
        if stopped {
            w.halt(&format!("done — {reason}"));
        } else {
            w.schedule(now);
        }
        Outcome { met, matched: true, summary: reason, stopped, wake: Some(wake) }
    }

    /// A run failed (a step failed, the page did not load, or it could not be read). Retries at the normal
    /// interval; after MAX_ERRORS consecutive failures the watcher pauses and a notice is returned.
    pub fn fail(&mut self, id: &str, why: &str, now: f64) -> Option<Notice> {
        let w = self.get_mut(id)?;
        w.errors += 1;
        w.busy = false;
        if w.errors >= MAX_ERRORS {
            w.enabled = false;
            w.forced = false;
            w.next_run = None;
            w.status = format!("paused: {why}");
            return Some(Notice {
                title: format!("Pelagic: {}", w.spec.name),
                message: format!("Stopped: paused after repeated errors ({why})"),
            });
        }
        w.finish(format!("error: {why} (retrying)"), now);
        None
    }

    /// Stop for good with a status (e.g. "stopped by the AI"). The app cancels any run and closes its tab.
    pub fn stop(&mut self, id: &str, why: &str) -> bool {
        self.get_mut(id).map(|w| w.halt(why)).is_some()
    }

    pub fn pause(&mut self, id: &str) -> bool {
        self.get_mut(id)
            .map(|w| {
                w.enabled = false;
                w.forced = false;
                w.next_run = None;
                w.status = "paused".into();
            })
            .is_some()
    }

    /// Re-enable (also a stopped or finished watcher) and check again shortly.
    pub fn resume(&mut self, id: &str, now: f64) -> bool {
        self.get_mut(id)
            .map(|w| {
                w.enabled = true;
                w.status = "resumed".into();
                w.next_run = Some(now + RESUME_DELAY);
            })
            .is_some()
    }

    /// "Check now": due immediately even when paused (a paused watcher is not rescheduled afterwards).
    pub fn run_now(&mut self, id: &str) -> bool {
        match self.get_mut(id) {
            Some(w) if !w.busy => {
                w.forced = true;
                true
            }
            _ => false,
        }
    }

    /// The app is quitting: stop everything but keep the saved list as it was (later `save` calls do nothing).
    pub fn stop_all(&mut self) {
        self.closing = true;
        for w in &mut self.items {
            w.halt("app closed");
        }
    }
}

fn wake_for(w: &Watcher, reason: &str, snap: &Snapshot) -> Wake {
    let s = &w.spec;
    let ask_prompt = s.has(Then::AskAi).then(|| {
        let question = if s.ask.is_empty() {
            "Briefly tell me what matters here and what I should do next."
        } else {
            s.ask.as_str()
        };
        format!(
            "An automation I set up (“{}”) just triggered: {reason}.\nPage: {} ({})\n\nPage text:\n{}\n\n{question}",
            s.name,
            snap.title,
            snap.url,
            take_chars(&snap.text, 6000)
        )
    });
    Wake {
        id: s.id.clone(),
        name: s.name.clone(),
        url: s.url.clone(),
        reason: reason.to_string(),
        then: s.then.clone(),
        notice: Notice { title: format!("Pelagic: {}", s.name), message: format!("{reason} — {}", s.url) },
        beep: s.has(Then::Beep),
        open_url: s.has(Then::Open),
        ask_prompt,
        agent_task: (s.has(Then::Agent) && !s.task.is_empty()).then(|| s.task.clone()),
    }
}
