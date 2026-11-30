//! Sleeping tabs (sleeper.py), as pure functions: which tabs to put to sleep, and when.
//!
//! A tab you haven't looked at for a while is discarded to free its memory; it keeps its title, icon and place and
//! reloads when clicked. Never put to sleep: the tab you're on, tabs in the split view, pinned tabs, tabs playing
//! sound, tabs with DevTools open, tabs still loading (unless you asked from a menu), tabs already asleep, the tab
//! the AI agent is working in, and blank/about:/data:/view-source: tabs.
//! Settings: `tab_sleep` (on/off) and `tab_sleep_minutes` (default 30, at least 1).

use serde_json::Value;

/// How often the app checks, in milliseconds.
pub const CHECK_MS: u64 = 30_000;
pub const SETTING_ON: &str = "tab_sleep";
pub const SETTING_MINUTES: &str = "tab_sleep_minutes";

/// What the sleeper needs to know about a tab.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TabInfo {
    pub id: u64,
    pub url: String,
    /// The tab you're on.
    pub current: bool,
    /// Shown in the split view.
    pub in_split: bool,
    pub pinned: bool,
    pub loading: bool,
    /// Played sound recently.
    pub audible: bool,
    pub devtools_open: bool,
    pub asleep: bool,
    /// The AI agent is running in this tab.
    pub agent_working: bool,
    /// When you last looked at it (any monotonic clock, in seconds); None counts as just now.
    pub last_active: Option<f64>,
}

/// `tab_sleep` setting.
pub fn enabled(setting: &Value) -> bool {
    match setting {
        Value::Bool(b) => *b,
        Value::Null => false,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `tab_sleep_minutes`: a whole number of minutes, 30 if unset or unreadable, at least 1.
pub fn minutes(setting: &Value) -> u64 {
    let n: i64 = match setting {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.trunc() as i64)).unwrap_or(30),
        Value::String(s) if !s.trim().is_empty() => s.trim().parse().unwrap_or(30),
        _ => 30,
    };
    let n = if n == 0 { 30 } else { n }; // `int(x or 30)`: 0 means unset
    n.max(1) as u64
}

fn scheme(url: &str) -> &str {
    match url.split_once(':') {
        Some((s, _)) if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) => s,
        _ => "",
    }
}

/// `manual`: you asked for it (a menu), so a tab that's still loading may sleep too.
pub fn can_sleep(t: &TabInfo, manual: bool) -> bool {
    let s = scheme(&t.url).to_ascii_lowercase();
    !(t.current
        || t.in_split
        || t.pinned
        || (t.loading && !manual)
        || t.audible
        || t.devtools_open
        || t.asleep
        || t.agent_working
        || matches!(s.as_str(), "" | "about" | "data" | "view-source"))
}

/// The tabs to put to sleep now: unused for `minutes` and allowed to sleep. Nothing when the setting is off.
pub fn due(tabs: &[TabInfo], now: f64, enabled: bool, minutes: u64) -> Vec<u64> {
    if !enabled {
        return vec![];
    }
    let limit = minutes.max(1) as f64 * 60.0;
    tabs.iter().filter(|t| now - t.last_active.unwrap_or(now) >= limit && can_sleep(t, false)).map(|t| t.id).collect()
}

/// The tab's tooltip.
pub fn tooltip(title: &str, asleep: bool) -> String {
    let title = if title.is_empty() { "New tab" } else { title };
    if asleep { format!("{title}\n(sleeping to save memory, click to wake)") } else { title.to_string() }
}
