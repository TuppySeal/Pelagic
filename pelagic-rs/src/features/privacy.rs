//! Delete browsing data (Ctrl+Shift+Del, `pelagic://clear`) and Token usage (the menu, `pelagic://usage`), after the
//! privacy settings and `UsageDialog` of the Python Pelagic.
//!
//! - Delete browsing data takes each kind out where it lives: the history list and the download list are the app's
//!   own, cookies, site data and cached files belong to the web engine. Bookmarks, passwords, settings and the
//!   reading list are never touched.
//! - Token usage shows the totals of this run (one meter counts every AI request: chat, agent, translation) and the
//!   tasks in `usage.log` in the profile folder. The log has the shape the Python Pelagic writes (one JSON object
//!   to a line), so both browsers can add to the same file and read it.

use crate::App;
use crate::pages_glue::Effect;
use crate::resources::Wipe;
use crate::store::{INTERNAL_PREFIX, Store, now};
use ai::{CostData, Meter, MeterSnapshot};
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

/// The log file, in the profile folder.
pub const LOG_FILE: &str = "usage.log";
/// The usage page lists this many of the newest tasks.
const RECENT: usize = 200;
/// A task's description is cut to this many characters in the log (as in the Python Pelagic).
const TASK_CHARS: usize = 80;

/// The meter of everything the AI did since Pelagic started: the meter of each task counts into it.
pub fn session() -> Arc<Meter> {
    static SESSION: OnceLock<Arc<Meter>> = OnceLock::new();
    SESSION.get_or_init(|| Arc::new(Meter::new())).clone()
}

// ---------------------------------------------------------------------------------------------- the log

/// "2026-12-09 14:05:33" in local time, as the Python Pelagic writes it.
fn local_time() -> String {
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: GetLocalTime only fills in the returned struct
        let t = unsafe { GetLocalTime() };
        format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
    }
    #[cfg(not(windows))]
    {
        format!("{}", now() as u64)
    }
}

/// One line of the log: the task and what its meter counted.
fn entry_json(time: &str, mode: &str, provider: &str, model: &str, task: &str, status: &str, snap: &MeterSnapshot) -> String {
    let mut e = Map::new();
    e.insert("time".into(), json!(time));
    e.insert("mode".into(), json!(mode));
    e.insert("provider".into(), json!(provider));
    e.insert("model".into(), json!(model));
    e.insert("task".into(), json!(task.chars().take(TASK_CHARS).collect::<String>()));
    e.insert("status".into(), json!(status));
    e.insert("usage_version".into(), json!(2));
    e.insert("pricing_checked".into(), json!(ai::PRICING_CHECKED));
    if let Ok(Value::Object(counted)) = serde_json::to_value(snap) {
        for (k, v) in counted {
            if k != "total" {
                e.insert(k, v);
            }
        }
    }
    Value::Object(e).to_string()
}

/// Writes a finished task to `usage.log` in `root`. A task that made no request isn't written.
pub fn log_task(root: &Path, mode: &str, provider: &str, model: &str, task: &str, meter: &Meter, status: &str) {
    static WRITING: Mutex<()> = Mutex::new(());
    let snap = meter.snapshot();
    if snap.calls == 0 {
        return;
    }
    let mut line = entry_json(&local_time(), mode, provider, model, task, status, &snap);
    line.push('\n');
    let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(root.join(LOG_FILE)) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// The tasks in the log, oldest first (lines that aren't a task are skipped).
fn read_log(root: &Path) -> Vec<Value> {
    let Ok(bytes) = std::fs::read(root.join(LOG_FILE)) else { return vec![] };
    String::from_utf8_lossy(&bytes).lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim_start_matches('\u{feff}')).ok())
        .filter(|e| e.is_object() && ["calls", "in", "out"].iter().all(|k| e.get(*k).is_some()))
        .collect()
}

/// A whole number from a log field (0 for anything else), like the Python Pelagic's `_count`.
fn count(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.as_u64().or_else(|| n.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map(|f| f as u64)).unwrap_or(0),
        _ => 0,
    }
}

fn text(e: &Value, key: &str) -> String {
    e.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// What a logged task cost. Tasks that were saved with their cost keep it (a model's prices change over time);
/// older ones are worked out from the model's listed prices.
fn cost_data(e: &Value) -> CostData {
    let calls = count(e.get("calls"));
    if e.get("cost_usd").is_some() {
        let cost = e.get("cost_usd").and_then(ai::nonnegative_number);
        let priced = if cost.is_some() { calls.min(count(e.get("priced_calls").or(Some(&json!(calls))))) } else { 0 };
        return CostData {
            cost_usd: cost,
            priced_calls: priced,
            unpriced_calls: calls.saturating_sub(priced).max(count(e.get("unpriced_calls"))),
            cost_estimated: e.get("cost_estimated").and_then(Value::as_bool).unwrap_or(false),
        };
    }
    if calls == 0 {
        return CostData { cost_usd: Some(0.0), ..Default::default() };
    }
    let (inp, out) = (count(e.get("in")), count(e.get("out")));
    let model = text(e, "model");
    // (with several calls, one large total can't show which price tier each request fell in)
    let tier_unknown = text(e, "provider") == "gemini" && model.trim_start_matches("models/") == "gemini-2.5-pro"
        && calls > 1 && inp > 200_000;
    let (cost, estimated) = if tier_unknown {
        (None, false)
    } else {
        ai::estimate_cost(&text(e, "provider"), &model, inp as i64, out as i64, 0, 0, 0, None, None, e.get("time").and_then(Value::as_str))
    };
    CostData {
        cost_usd: cost,
        priced_calls: if cost.is_some() { calls } else { 0 },
        unpriced_calls: if cost.is_none() { calls } else { 0 },
        cost_estimated: estimated,
    }
}

/// The total of every logged task.
fn totals(entries: &[Value]) -> CostData {
    let (mut calls, mut cost, mut priced, mut unpriced, mut estimated) = (0u64, 0.0f64, 0u64, 0u64, false);
    for e in entries {
        let c = cost_data(e);
        calls += count(e.get("calls"));
        priced += c.priced_calls;
        unpriced += c.unpriced_calls;
        cost += c.cost_usd.unwrap_or(0.0);
        estimated |= c.cost_estimated;
    }
    CostData {
        cost_usd: if calls > 0 && priced == 0 { None } else { Some(cost) },
        priced_calls: priced,
        unpriced_calls: unpriced,
        cost_estimated: estimated,
    }
}

/// What the Token usage page shows.
pub fn usage_info(store: &Store) -> pages::UsageInfo {
    let snap = session().snapshot();
    let entries = read_log(&store.root);
    pages::UsageInfo {
        session: if snap.calls > 0 { session().summary() } else { String::new() },
        providers: snap.by.iter().map(|(id, [calls, inp, out])| pages::UsageProvider {
            id: id.clone(), calls: *calls, input: *inp, output: *out,
        }).collect(),
        saved: if entries.is_empty() { String::new() } else { ai::format_cost(&totals(&entries), false) },
        entries: entries.iter().rev().take(RECENT).map(|e| pages::UsageEntry {
            time: text(e, "time"),
            mode: text(e, "mode"),
            status: text(e, "status"),
            task: text(e, "task"),
            model: text(e, "model"),
            calls: count(e.get("calls")),
            input: count(e.get("in")),
            output: count(e.get("out")),
            estimated: e.get("estimated").and_then(Value::as_bool).unwrap_or(false),
            cost: ai::format_cost(&cost_data(e), true),
        }).collect(),
        log_path: store.root.join(LOG_FILE).to_string_lossy().into_owned(),
    }
}

/// What the app serves for `pelagic://clear` and `pelagic://usage`.
pub fn serve(store: &Store, name: &str, _query: &str) -> Option<String> {
    match name {
        "clear" => Some(pages::clear_data_page(&pages::ClearInfo { history: store.history.len() })),
        "usage" => Some(pages::usage_page(&usage_info(store))),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------- deleting

/// What the Delete button asked for.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Selection {
    /// Only what came after this time (Unix seconds); None: everything.
    since: Option<f64>,
    history: bool,
    cookies: bool,
    cache: bool,
    downloads: bool,
}

impl Selection {
    fn from_msg(msg: &Value, at: f64) -> Selection {
        let has = |k: &str| msg["kinds"].as_array().is_some_and(|a| a.iter().any(|v| v.as_str() == Some(k)));
        let ago = match msg["range"].as_str().unwrap_or("all") {
            "hour" => Some(3_600.0),
            "day" => Some(86_400.0),
            "week" => Some(7.0 * 86_400.0),
            "month" => Some(28.0 * 86_400.0),
            _ => None,
        };
        Selection { since: ago.map(|s| at - s), history: has("history"), cookies: has("cookies"), cache: has("cache"), downloads: has("downloads") }
    }

    fn is_empty(&self) -> bool {
        !(self.history || self.cookies || self.cache || self.downloads)
    }

    /// The part the web engine does.
    fn wipe(&self) -> Wipe {
        Wipe { site_data: self.cookies, cache: self.cache, history: self.history }
    }

    fn names(&self) -> Vec<&'static str> {
        let mut v = vec![];
        for (on, name) in [(self.history, "browsing history"), (self.cookies, "cookies and site data"),
                           (self.cache, "cached files"), (self.downloads, "the download list")] {
            if on {
                v.push(name);
            }
        }
        v
    }
}

/// "a", "a and b", "a, b and c".
fn join_and(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Commands from the Delete browsing data page.
pub fn internal_command(app: &mut App, msg: &Value) -> Option<Effect> {
    match msg["cmd"].as_str()? {
        "clear_browsing_data" => {
            app.clear_data(Selection::from_msg(msg, now()));
            Some(Effect::None)
        }
        _ => None,
    }
}

impl App {
    /// Runs a script in every tab that shows the internal page `name`.
    fn page_js(&self, name: &str, script: &str) {
        let target = format!("{INTERNAL_PREFIX}{name}");
        for t in &self.tabs {
            if t.url.starts_with(&target)
                && let Some(v) = &t.view
            {
                let _ = v.evaluate_script(script);
            }
        }
    }

    fn clear_answer(&self, ok: bool, text: &str) {
        self.page_js("clear", &format!("window.pelagicCleared({})", json!({"ok": ok, "text": text})));
    }

    fn clear_data(&mut self, what: Selection) {
        if what.is_empty() {
            return self.clear_answer(false, "Pick something to delete first.");
        }
        if what.history {
            self.store.lock().unwrap().clear_history_since(what.since);
        }
        if what.downloads {
            // (a download that is still running stays on the list)
            self.downloads.lock().unwrap().retain(|d| crate::downloads::is_active(&d.state) || what.since.is_some_and(|t| d.started < t));
        }
        for page in ["history", "downloads", "start"] {
            self.refresh_internal(page);
        }
        let names = join_and(&what.names());
        let wipe = what.wipe();
        if wipe == Wipe::default() {
            return self.clear_answer(true, &format!("Deleted {names}."));
        }
        let ui = self.ui();
        crate::resources::clear_browsing_data(&self.chrome, wipe, what.since, move |ok| {
            ui.run(move |app| {
                if ok {
                    app.clear_answer(true, &format!("Deleted {names}."));
                } else {
                    app.clear_answer(false, "The web engine couldn't delete everything. Close other Pelagic windows and try again.");
                }
            });
        });
    }

    /// Writes a finished AI task to the usage log in the profile folder.
    pub(crate) fn log_ai_task(&self, mode: &str, provider: &ai::Provider, task: &str, meter: &Meter, status: &str) {
        let root = self.store.lock().unwrap().root.clone();
        log_task(&root, mode, &provider.id, &provider.model, task, meter, status);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pelagic-usage-test-{tag}-{}-{}", std::process::id(), now() as u64));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn metered(calls: u64, inp: i64, out: i64) -> Meter {
        let m = Meter::new();
        for _ in 0..calls {
            m.add("openai", "gpt-4o", &ai::CallUsage { inp: inp / calls as i64, out: out / calls as i64, ..Default::default() }, false, None);
        }
        m
    }

    #[test]
    fn the_range_and_the_kinds_come_from_the_page() {
        let at = 1_000_000.0;
        let s = Selection::from_msg(&json!({"range": "hour", "kinds": ["history", "cache"]}), at);
        assert_eq!(s, Selection { since: Some(at - 3_600.0), history: true, cookies: false, cache: true, downloads: false });
        assert_eq!(Selection::from_msg(&json!({"range": "all", "kinds": ["cookies"]}), at).since, None);
        assert_eq!(Selection::from_msg(&json!({"range": "nonsense", "kinds": []}), at).since, None);
        assert_eq!(Selection::from_msg(&json!({"range": "month", "kinds": ["downloads"]}), at).since, Some(at - 28.0 * 86_400.0));
        assert!(Selection::from_msg(&json!({"range": "day"}), at).is_empty());
        let all = Selection::from_msg(&json!({"kinds": ["history", "cookies", "cache", "downloads"]}), at);
        assert_eq!(all.wipe(), Wipe { site_data: true, cache: true, history: true });
        assert_eq!(all.names().len(), 4);
        let only_downloads = Selection::from_msg(&json!({"kinds": ["downloads"]}), at);
        assert_eq!(only_downloads.wipe(), Wipe::default(), "nothing for the web engine to do");
    }

    #[test]
    fn names_are_joined_in_words() {
        assert_eq!(join_and(&[]), "");
        assert_eq!(join_and(&["a"]), "a");
        assert_eq!(join_and(&["a", "b"]), "a and b");
        assert_eq!(join_and(&["a", "b", "c"]), "a, b and c");
    }

    #[test]
    fn a_task_is_logged_in_the_python_shape_and_read_back() {
        let root = temp_root("log");
        let m = metered(2, 1000, 200);
        log_task(&root, "chat", "openai", "gpt-4o", &"x".repeat(200), &m, "done");
        log_task(&root, "chat", "openai", "gpt-4o", "no requests", &Meter::new(), "done");
        let raw = std::fs::read_to_string(root.join(LOG_FILE)).unwrap();
        assert_eq!(raw.lines().count(), 1, "a task without requests isn't logged");
        let e: Value = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
        assert_eq!(e["mode"], "chat");
        assert_eq!(e["provider"], "openai");
        assert_eq!(e["status"], "done");
        assert_eq!(e["usage_version"], 2);
        assert_eq!(e["task"].as_str().unwrap().chars().count(), TASK_CHARS);
        assert_eq!((e["calls"].as_u64(), e["in"].as_u64(), e["out"].as_u64()), (Some(2), Some(1000), Some(200)));
        assert!(e.get("total").is_none(), "the total is worked out when it's read");
        assert!(e.get("cost_usd").is_some() && e.get("by").is_some());
        let back = read_log(&root);
        assert_eq!(back.len(), 1);
        assert_eq!(count(back[0].get("in")), 1000);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn lines_that_are_not_tasks_are_skipped() {
        let root = temp_root("junk");
        std::fs::write(root.join(LOG_FILE), "not json\n{\"calls\":1}\n[1,2]\n\u{feff}{\"calls\":1,\"in\":5,\"out\":6,\"time\":\"t\"}\n\n").unwrap();
        let entries = read_log(&root);
        assert_eq!(entries.len(), 1);
        assert_eq!(text(&entries[0], "time"), "t");
        assert!(read_log(&root.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn saved_costs_are_kept_and_old_entries_are_priced() {
        let saved = json!({"calls": 2, "in": 10, "out": 5, "cost_usd": 0.5, "priced_calls": 2, "cost_estimated": true});
        let c = cost_data(&saved);
        assert_eq!((c.cost_usd, c.priced_calls, c.unpriced_calls, c.cost_estimated), (Some(0.5), 2, 0, true));
        let part = json!({"calls": 3, "in": 10, "out": 5, "cost_usd": 0.5, "priced_calls": 1});
        let c = cost_data(&part);
        assert_eq!((c.priced_calls, c.unpriced_calls), (1, 2));
        let unknown = json!({"calls": 1, "in": 10, "out": 5, "cost_usd": null});
        assert_eq!(cost_data(&unknown).cost_usd, None);
        assert_eq!(cost_data(&unknown).unpriced_calls, 1);
        let none = json!({"calls": 0, "in": 0, "out": 0});
        assert_eq!(cost_data(&none).cost_usd, Some(0.0));
        let nobody = json!({"calls": 2, "in": 100, "out": 50, "provider": "no-such-provider", "model": "nothing"});
        let c = cost_data(&nobody);
        assert_eq!((c.cost_usd, c.unpriced_calls), (None, 2), "a model without listed prices has no cost");
        let t = totals(&[saved.clone(), part.clone(), nobody]);
        assert_eq!((t.priced_calls, t.unpriced_calls), (3, 4));
        assert_eq!(t.cost_usd, Some(1.0));
        assert_eq!(totals(&[json!({"calls": 1, "in": 1, "out": 1, "provider": "x", "model": "y"})]).cost_usd, None);
        assert_eq!(totals(&[]).cost_usd, Some(0.0));
    }

    #[test]
    fn the_usage_page_lists_the_newest_first() {
        let root = temp_root("page");
        let mut store = Store::open(root.clone());
        let page = usage_info(&store);
        assert!(page.entries.is_empty() && page.saved.is_empty());
        assert!(page.log_path.ends_with(LOG_FILE));
        for (i, task) in ["first", "second", "third"].iter().enumerate() {
            log_task(&root, "agent", "openai", "gpt-4o", task, &metered(1 + i as u64, 100, 20), if i == 2 { "failed" } else { "done" });
        }
        let page = usage_info(&store);
        assert_eq!(page.entries.iter().map(|e| e.task.as_str()).collect::<Vec<_>>(), ["third", "second", "first"]);
        assert_eq!(page.entries[0].status, "failed");
        assert_eq!(page.entries[0].calls, 3);
        assert!(!page.saved.is_empty());
        let html = serve(&store, "usage", "").unwrap();
        assert!(html.contains("<title>Token usage</title>") && html.contains("third"));
        assert!(serve(&store, "clear", "").unwrap().contains("Delete browsing data"));
        assert!(serve(&store, "other", "").is_none());
        store.flush();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_session_meter_is_shared() {
        let a = session();
        let b = session();
        assert!(Arc::ptr_eq(&a, &b));
        let child = Meter::with_parent(a.clone());
        let before = a.calls();
        child.add("openai", "gpt-4o", &ai::CallUsage { inp: 10, out: 5, ..Default::default() }, false, None);
        assert_eq!(a.calls(), before + 1, "a task counts into the session");
    }
}
