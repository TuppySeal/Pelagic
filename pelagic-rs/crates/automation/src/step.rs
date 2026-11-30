//! Typed watch steps. Python's `LocalRunner` executed `{"action": ..., "args": {...}}` dicts directly on a tab;
//! here the argument parsing and clamping is done once, and the app executes the resulting [`Step`]s in order,
//! stopping at the first failure and reporting it with `Watches::fail`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::util::{py_float, py_str, truthy};

/// A step exactly as stored in a spec (`{"action": "click", "args": {"target": "Refresh"}}`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RawStep {
    pub action: String,
    #[serde(default)]
    pub args: Map<String, Value>,
}

/// The actions a watch may repeat (Python's whitelist in `new_spec`).
pub const WATCH_ACTIONS: [&str; 11] =
    ["click", "type", "select", "press_key", "scroll", "wait", "navigate", "search", "reload", "back", "forward"];

/// Which element a click/type/select acts on: an index from the latest SNAPSHOT element list, or a visible label
/// to resolve with the RESOLVE_TARGET script (failure message: `no visible element matches “{label}”`).
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Id(i64),
    Label(String),
}

/// One thing the app does in the watch's background tab. "Settle" means: wait until the tab stops loading and
/// `document.readyState == "complete"` (up to 12 s, after a 0.5 s grace), then 250 ms more.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Load the watch URL and wait until ready (up to `timeout_secs`, 0.6 s grace). If it does not finish,
    /// fail with "the page did not finish loading". Only emitted as the first step of a run.
    Load { url: String, timeout_secs: f64 },
    /// Load a URL (the app turns it into a URL like the address bar does), then settle.
    Navigate { url: String },
    /// Search with the default search engine, then settle.
    Search { query: String },
    Reload,
    Back,
    Forward,
    /// Sleep this many seconds (0..=60).
    Wait { seconds: f64 },
    /// Scroll by `pages` viewport heights (0.1..=60) with the SCROLL script.
    Scroll { up: bool, pages: f64 },
    /// Press a key; fail with "unsupported key “{key}”" if the tab cannot. Then settle.
    PressKey { key: String },
    /// Click the element (refuse dropdowns: "that is a dropdown; use “select”"), then settle.
    Click { target: Target },
    /// Type into the element (never into password fields), optionally press Enter, then settle.
    Type { target: Target, text: String, submit: bool },
    /// Choose an option of a `<select>`.
    Select { target: Target, value: String },
    /// The stored step cannot run; the app fails the run with this message.
    Invalid { message: String },
}

impl Step {
    /// Parse a stored step, with Python's defaults, clamps and error messages.
    pub fn from_raw(raw: &RawStep) -> Step {
        let a = &raw.args;
        let get = |k: &str| a.get(k).unwrap_or(&Value::Null);
        let s = |k: &str| py_str(get(k)).trim().to_string();
        let invalid = |m: &str| Step::Invalid { message: m.to_string() };
        match raw.action.as_str() {
            "navigate" => match s("url") {
                u if u.is_empty() => invalid("navigate needs a URL"),
                url => Step::Navigate { url },
            },
            "search" => match s("query") {
                q if q.is_empty() => invalid("search needs a query"),
                query => Step::Search { query },
            },
            "reload" => Step::Reload,
            "back" => Step::Back,
            "forward" => Step::Forward,
            "wait" => {
                let secs = match a.get("seconds") {
                    None => 2.0,
                    Some(v) => py_float(v).filter(|x| !x.is_nan()).unwrap_or(2.0),
                };
                Step::Wait { seconds: secs.clamp(0.0, 60.0) }
            }
            "scroll" => {
                let up = a.get("direction").map(|d| py_str(d).to_lowercase() == "up").unwrap_or(false);
                let pages = match a.get("pages") {
                    None => 1.0,
                    Some(v) => py_float(v).filter(|x| !x.is_nan()).unwrap_or(1.0),
                };
                Step::Scroll { up, pages: pages.clamp(0.1, 60.0) }
            }
            "press_key" => Step::PressKey { key: py_str(get("key")) },
            "click" | "type" | "select" => {
                let target = match target_of(a) {
                    Ok(t) => t,
                    Err(e) => return invalid(e),
                };
                match raw.action.as_str() {
                    "click" => Step::Click { target },
                    "type" => Step::Type {
                        target,
                        text: py_str(get("text")),
                        submit: match get("submit") {
                            Value::Bool(b) => *b,
                            Value::String(x) => x == "true" || x == "True",
                            Value::Number(n) => n.as_f64() == Some(1.0),
                            _ => false,
                        },
                    },
                    _ => Step::Select { target, value: py_str(get("value")) },
                }
            }
            other => Step::Invalid {
                message: format!("I can't do “{}”.", if other.is_empty() { "None" } else { other }),
            },
        }
    }

    /// Whether the app should settle (wait for the page) after this step.
    pub fn settles(&self) -> bool {
        matches!(
            self,
            Step::Navigate { .. } | Step::Search { .. } | Step::Reload | Step::Back | Step::Forward
                | Step::PressKey { .. } | Step::Click { .. } | Step::Type { .. }
        )
    }
}

fn target_of(a: &Map<String, Value>) -> Result<Target, &'static str> {
    if let Some(id) = a.get("id").filter(|v| !v.is_null()) {
        let n = match id {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
            Value::String(s) => s.trim().parse::<i64>().ok(),
            Value::Bool(b) => Some(*b as i64),
            _ => None,
        };
        return n.map(Target::Id).ok_or("bad element id");
    }
    let label = a.get("target").filter(|v| truthy(v)).or_else(|| a.get("label").filter(|v| truthy(v)));
    match label {
        Some(l) => Ok(Target::Label(py_str(l))),
        None => Err("needs a target label"),
    }
}
