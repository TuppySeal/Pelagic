//! The watch definition: validation (`new_spec`), its JSON form (identical to Python's, so saved watches load),
//! and `describe_spec`.

use std::sync::atomic::{AtomicU32, Ordering};

use regex::Regex;
use serde_json::{Map, Value};

use crate::condition::{Condition, describe_condition, normalize_condition};
use crate::step::{RawStep, WATCH_ACTIONS};
use crate::util::{fmt_g, now_secs, py_float, py_json, py_str, take_chars, truthy};

pub const MIN_INTERVAL_USER: f64 = 5.0;
/// An AI-created watcher may not hammer a site.
pub const MIN_INTERVAL_AI: f64 = 15.0;
pub const DEFAULT_MAX_RUNS: u32 = 2000;
/// AI-created watchers stop after this many hours unless told otherwise.
pub const AI_MAX_HOURS: f64 = 24.0;
pub const MAX_STEPS: usize = 12;

/// What happens when a watch matches. A notification is always shown regardless (as in Python).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Then {
    Notify,
    Beep,
    /// Open the watched page in a normal tab.
    Open,
    /// Ask the AI once about the page (see `Wake::ask_prompt`).
    AskAi,
    /// Start the agent on `task` (see `Wake::agent_task`).
    Agent,
}

impl Then {
    pub const ALL: [Then; 5] = [Then::Notify, Then::Beep, Then::Open, Then::AskAi, Then::Agent];

    pub fn name(self) -> &'static str {
        match self {
            Then::Notify => "notify",
            Then::Beep => "beep",
            Then::Open => "open",
            Then::AskAi => "ask_ai",
            Then::Agent => "agent",
        }
    }

    pub fn parse(s: &str) -> Option<Then> {
        Then::ALL.into_iter().find(|t| t.name() == s)
    }
}

/// A saved watch definition. Field names and JSON layout follow Python's spec dict; unknown keys are kept in
/// `extra` and written back.
#[derive(Clone, Debug, PartialEq)]
pub struct WatchSpec {
    pub id: String,
    pub name: String,
    pub url: String,
    /// Seconds between checks.
    pub every: f64,
    pub condition: Option<Condition>,
    pub steps: Vec<RawStep>,
    pub then: Vec<Then>,
    /// Question for the AI when `then` has ask_ai (empty: a default question).
    pub ask: String,
    /// Agent task when `then` has agent.
    pub task: String,
    /// Keep watching after a match; fires on every check where the condition holds (as in Python).
    /// Without it the watch stops after its first match.
    pub repeat: bool,
    /// Reload the URL before every check (otherwise only before the first; steps refresh the page).
    pub reload: bool,
    /// "user" or "ai".
    pub source: String,
    pub max_runs: u32,
    /// Unix time it was created.
    pub created: f64,
    /// Unix time after which it stops.
    pub until: Option<f64>,
    pub extra: Map<String, Value>,
}

/// Arguments for [`new_spec`], with Python's defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct NewSpec {
    pub name: String,
    pub url: String,
    pub every: f64,
    /// Any condition form `normalize_condition` accepts (null for "repeat only").
    pub condition: Value,
    /// Raw step objects `{"action": ..., "args": {...}}`.
    pub steps: Vec<Value>,
    /// Then-action names; unknown names are dropped, empty means ["notify"].
    pub then: Vec<String>,
    pub ask: String,
    pub task: String,
    pub repeat: bool,
    pub reload: bool,
    pub source: String,
    pub max_runs: i64,
    pub until_hours: Option<f64>,
}

impl NewSpec {
    pub fn new(name: &str, url: &str, every: f64) -> NewSpec {
        NewSpec {
            name: name.into(),
            url: url.into(),
            every,
            condition: Value::Null,
            steps: Vec::new(),
            then: Vec::new(),
            ask: String::new(),
            task: String::new(),
            repeat: false,
            reload: true,
            source: "user".into(),
            max_runs: DEFAULT_MAX_RUNS as i64,
            until_hours: None,
        }
    }

    pub fn condition(mut self, c: Value) -> Self {
        self.condition = c;
        self
    }

    /// The AI agent's `watch` action arguments (`name, url, every, when|condition, steps, then, ask, task,
    /// repeat`), as Python's `_do_watch` mapped them: source "ai", reload only when there are no steps, and the
    /// current page as the default URL. The agent should still confirm with the user (describe_spec) first.
    pub fn from_agent_args(args: &Value, current_url: &str) -> Result<NewSpec, String> {
        let get = |k: &str| args.get(k).unwrap_or(&Value::Null);
        let every = match args.get("every") {
            None => 60.0,
            Some(v) => py_float(v).ok_or("'every' must be a number of seconds")?,
        };
        let name = if truthy(get("name")) { py_str(get("name")) } else { "AI watcher".into() };
        let url = if truthy(get("url")) { py_str(get("url")) } else { current_url.to_string() };
        let mut spec = NewSpec::new(&name, &url, every);
        spec.condition = if truthy(get("when")) { get("when").clone() } else { get("condition").clone() };
        spec.steps = match get("steps") {
            Value::Array(a) => a.clone(),
            v if !truthy(v) => Vec::new(),
            _ => return Err("each step needs an 'action'".into()),
        };
        spec.then = match get("then") {
            Value::Array(a) => a.iter().map(py_str).collect(),
            Value::String(s) => vec![s.clone()],
            _ => Vec::new(),
        };
        spec.ask = py_str(get("ask"));
        spec.task = py_str(get("task"));
        spec.repeat = truthy(get("repeat"));
        spec.reload = spec.steps.is_empty();
        spec.source = "ai".into();
        Ok(spec)
    }
}

static ID_COUNTER: AtomicU32 = AtomicU32::new(0);

/// "w" + the last 9 digits of the millisecond clock + two pseudo-random digits (Python's id format).
pub fn new_id(now: f64) -> String {
    let ms = (now * 1000.0) as u64;
    let digits = ms.to_string();
    let tail = &digits[digits.len().saturating_sub(9)..];
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let mix = nanos.wrapping_add(ID_COUNTER.fetch_add(7, Ordering::Relaxed)).wrapping_mul(2_654_435_761);
    format!("w{tail}{}", 10 + (mix >> 8) % 90)
}

/// Validate and normalise a watcher definition at the current time; errors are readable reasons.
pub fn new_spec(args: &NewSpec) -> Result<WatchSpec, String> {
    new_spec_at(args, now_secs())
}

/// [`new_spec`] with an explicit clock (Unix seconds).
pub fn new_spec_at(args: &NewSpec, now: f64) -> Result<WatchSpec, String> {
    let url = args.url.trim().to_string();
    let http = Regex::new(r"(?i)^https?://").unwrap();
    if !http.is_match(&url) {
        return Err("a watcher needs an http(s) URL".into());
    }
    let ai = args.source == "ai";
    let lo = if ai { MIN_INTERVAL_AI } else { MIN_INTERVAL_USER };
    if !args.every.is_finite() {
        return Err("'every' must be a number of seconds".into());
    }
    if args.every < lo {
        return Err(format!("'every' must be at least {} seconds", fmt_g(lo)));
    }
    let mut then: Vec<Then> = args.then.iter().filter_map(|t| Then::parse(t)).collect();
    if then.is_empty() {
        then = vec![Then::Notify];
    }
    let mut steps = Vec::new();
    for s in args.steps.iter().take(MAX_STEPS) {
        let action = match s.get("action") {
            Some(Value::String(a)) if s.is_object() => a.to_lowercase(),
            _ => return Err("each step needs an 'action'".into()),
        };
        if !WATCH_ACTIONS.contains(&action.as_str()) {
            return Err(format!("step '{action}' is not allowed in a watcher"));
        }
        let args = match s.get("args") {
            Some(Value::Object(m)) => m.clone(),
            _ => Map::new(),
        };
        steps.push(RawStep { action, args });
    }
    let name = if args.name.is_empty() { "Watcher" } else { args.name.as_str() };
    let mut spec = WatchSpec {
        id: new_id(now),
        name: take_chars(name.trim(), 60),
        url,
        every: args.every,
        condition: normalize_condition(&args.condition)?,
        steps,
        then,
        ask: take_chars(&args.ask, 400),
        task: take_chars(&args.task, 400),
        repeat: args.repeat,
        reload: args.reload,
        source: args.source.clone(),
        max_runs: args.max_runs.clamp(1, 20000) as u32,
        created: now,
        until: None,
        extra: Map::new(),
    };
    let hours = args.until_hours.or(if ai { Some(AI_MAX_HOURS) } else { None });
    if let Some(h) = hours.filter(|h| *h != 0.0) {
        spec.until = Some(now + h * 3600.0);
    }
    if spec.then.contains(&Then::Agent) && spec.task.is_empty() {
        spec.then.retain(|t| *t != Then::Agent);
        if spec.then.is_empty() {
            spec.then = vec![Then::Notify];
        }
    }
    Ok(spec)
}

impl WatchSpec {
    /// Python's JSON layout: id, name, url, every, condition, steps, then, ask, task, repeat, reload, source,
    /// max_runs, created, [until], then any extra keys.
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), self.id.clone().into());
        m.insert("name".into(), self.name.clone().into());
        m.insert("url".into(), self.url.clone().into());
        m.insert("every".into(), self.every.into());
        m.insert("condition".into(), self.condition.as_ref().map(Condition::to_value).unwrap_or(Value::Null));
        m.insert(
            "steps".into(),
            Value::Array(
                self.steps
                    .iter()
                    .map(|s| serde_json::json!({"action": s.action, "args": Value::Object(s.args.clone())}))
                    .collect(),
            ),
        );
        m.insert("then".into(), Value::Array(self.then.iter().map(|t| t.name().into()).collect()));
        m.insert("ask".into(), self.ask.clone().into());
        m.insert("task".into(), self.task.clone().into());
        m.insert("repeat".into(), self.repeat.into());
        m.insert("reload".into(), self.reload.into());
        m.insert("source".into(), self.source.clone().into());
        m.insert("max_runs".into(), self.max_runs.into());
        m.insert("created".into(), self.created.into());
        if let Some(u) = self.until {
            m.insert("until".into(), u.into());
        }
        for (k, v) in &self.extra {
            m.entry(k.clone()).or_insert_with(|| v.clone());
        }
        Value::Object(m)
    }

    /// Read a saved spec (leniently, like Python which used the dict as-is). `_enabled` is ignored here.
    /// Fails when id, name, url or every is missing, or the condition is invalid.
    pub fn from_value(v: &Value) -> Result<WatchSpec, String> {
        let o = v.as_object().ok_or("a watcher must be an object")?;
        let req = |k: &str| match o.get(k) {
            Some(x) if !x.is_null() => Ok(py_str(x)),
            _ => Err(format!("watcher is missing '{k}'")),
        };
        let every = o.get("every").and_then(py_float).filter(|e| e.is_finite() && *e > 0.0);
        let every = every.ok_or("watcher is missing 'every'")?;
        let steps = match o.get("steps") {
            Some(Value::Array(a)) => a
                .iter()
                .map(|s| RawStep {
                    action: s.get("action").map(py_str).unwrap_or_default(),
                    args: s.get("args").and_then(Value::as_object).cloned().unwrap_or_default(),
                })
                .collect(),
            _ => Vec::new(),
        };
        let then = match o.get("then") {
            None => vec![Then::Notify],
            Some(Value::Array(a)) => a.iter().filter_map(|t| t.as_str().and_then(Then::parse)).collect(),
            Some(Value::String(s)) => Then::parse(s).into_iter().collect(),
            Some(_) => Vec::new(),
        };
        let known = [
            "id", "name", "url", "every", "condition", "steps", "then", "ask", "task", "repeat", "reload", "source",
            "max_runs", "created", "until", "_enabled",
        ];
        Ok(WatchSpec {
            id: req("id")?,
            name: req("name")?,
            url: req("url")?,
            every,
            condition: normalize_condition(o.get("condition").unwrap_or(&Value::Null))?,
            steps,
            then,
            ask: o.get("ask").map(py_str).unwrap_or_default(),
            task: o.get("task").map(py_str).unwrap_or_default(),
            repeat: o.get("repeat").is_some_and(truthy),
            reload: o.get("reload").is_none_or(truthy),
            source: o.get("source").map(py_str).filter(|s| !s.is_empty()).unwrap_or_else(|| "user".into()),
            max_runs: o
                .get("max_runs")
                .and_then(py_float)
                .filter(|f| f.is_finite())
                .map(|f| f.clamp(0.0, u32::MAX as f64) as u32)
                .unwrap_or(DEFAULT_MAX_RUNS),
            created: o.get("created").and_then(py_float).unwrap_or(0.0),
            until: o.get("until").and_then(py_float),
            extra: o.iter().filter(|(k, _)| !known.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect(),
        })
    }

    pub fn has(&self, t: Then) -> bool {
        self.then.contains(&t)
    }
}

/// Multi-line summary shown when confirming a watch (Python `describe_spec`).
pub fn describe_spec(spec: &WatchSpec) -> String {
    let steps: Vec<String> = spec
        .steps
        .iter()
        .map(|s| format!("{} {}", s.action, take_chars(&py_json(&Value::Object(s.args.clone())), 60)))
        .collect();
    let then: Vec<&str> = spec.then.iter().map(|t| t.name()).collect();
    let mut out = format!(
        "“{}”: every {}s on {}\n  when: {}\n  then: {}",
        spec.name,
        fmt_g(spec.every),
        spec.url,
        describe_condition(spec.condition.as_ref()),
        then.join(", ")
    );
    if !steps.is_empty() {
        out += &format!("\n  each time first: {}", steps.join(", "));
    }
    if spec.has(Then::AskAi) && !spec.ask.is_empty() {
        out += &format!("\n  AI question: {}", spec.ask);
    }
    if spec.has(Then::Agent) {
        out += &format!("\n  AI task: {}", spec.task);
    }
    out
}
