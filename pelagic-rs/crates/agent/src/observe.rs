//! The CURRENT PAGE observation sent to the model, built from a `pagejs::SNAPSHOT` result.

use serde_json::{Map, Value};

use crate::pyjson::{Dumps, dumps, py_eq, py_str, take, truthy, truthy_opt};
use crate::step::{PageState, TabId};

pub const EXCERPT_MARKER: &str = "Page text excerpt:\n";
pub const NO_SCREENSHOT_NOTE: &str = "No screenshot attached this turn; rely on current DOM, not earlier visuals.";

/// The parsed SNAPSHOT JSON (None when the page gave nothing usable).
pub fn parse_snapshot(raw: Option<&str>) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(raw?).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

fn get<'a>(snap: &'a Map<String, Value>, k: &str) -> &'a Value {
    snap.get(k).unwrap_or(&Value::Null)
}

fn num(v: &Value) -> f64 {
    match v {
        Value::Bool(b) => *b as i64 as f64,
        _ => v.as_f64().unwrap_or(0.0),
    }
}

/// The tabs line plus the page: URL, title, scroll position, numbered interactive elements and a text excerpt.
/// `tab` is the agent's live tab (marked `*`); its URL is used when there is no snapshot.
pub fn format_observation(snap: Option<&Map<String, Value>>, page: &PageState, tab: TabId, token_saver: bool) -> String {
    let tabs: Vec<String> = page.tabs.iter().enumerate().map(|(i, t)| {
        let title = take(&t.title, 40);
        let group = match &t.group {
            Some(g) => format!(" {{group: {}}}", if g.is_empty() { "unnamed" } else { g }),
            None => String::new(),
        };
        format!("[{i}]{} {}{group}", if t.id == tab { "*" } else { "" }, if title.is_empty() { "New tab" } else { title })
    }).collect();
    let mut lines = vec!["CURRENT PAGE".to_string(), format!("Tabs: {}", tabs.join(" | "))];
    let snap = match snap {
        Some(s) if !s.is_empty() => s,
        _ => {
            lines.push(format!("URL: {}", page.get(tab).map(|t| t.url.as_str()).unwrap_or("")));
            lines.push("(This page has no readable content yet \u{2014} it may still be loading, or is a built-in \
                        viewer. Try wait, navigate, or another approach.)".into());
            return lines.join("\n");
        }
    };
    lines.push(format!("URL: {}", py_str(get(snap, "url"))));
    lines.push(format!("Title: {}", py_str(get(snap, "title"))));
    let (y, max) = (get(snap, "scrollY"), get(snap, "scrollMax"));
    lines.push(format!("Scroll: {}px of {}px{}", py_str(y), py_str(max),
                       if num(y) < num(max) - 8.0 { " (more below)" } else { " (bottom)" }));
    let empty = Vec::new();
    let items = get(snap, "items").as_array().unwrap_or(&empty);
    lines.push(if items.is_empty() { "Interactive elements: (none visible)" } else { "Interactive elements:" }.into());
    let opts = if token_saver { Dumps::COMPACT } else { Dumps::UNICODE };
    for it in items {
        let Some(it) = it.as_object() else { continue };
        let text = it.get("text").unwrap_or(&Value::Null);
        let mut bits = vec![format!("[{}] <{}>", py_str(get(it, "i")), py_str(get(it, "tag")))];
        if truthy(text) {
            bits.push(format!("\"{}\"", py_str(text)));
        }
        for k in ["placeholder", "value", "checked", "href", "options", "disabled"] {
            let Some(v) = it.get(k) else { continue };
            if v.is_null() || v.as_str() == Some("") {
                continue;
            }
            // The label already carries these strings. Keep booleans/options and every element id.
            if token_saver && (k == "placeholder" || k == "value") && py_eq(v, text) {
                continue;
            }
            bits.push(format!("{k}={}", dumps(v, opts)));
        }
        if truthy_opt(it.get("secret")) {
            bits.push("(secret field: its value is hidden from you; use ask_user to have the user fill it)".into());
        }
        if !truthy_opt(it.get("inView")) {
            bits.push("(offscreen)".into());
        }
        lines.push(bits.join(" "));
    }
    let text = get(snap, "text");
    lines.push(format!("{EXCERPT_MARKER}{}", if truthy(text) { py_str(text) } else { "(empty)".into() }));
    lines.join("\n")
}

/// What adaptive vision compares between screenshots: (tab, url, scrollY).
pub type VisionState = (TabId, Value, Value);

pub fn vision_state(snap: &Map<String, Value>, tab: TabId) -> VisionState {
    (tab, get(snap, "url").clone(), get(snap, "scrollY").clone())
}

/// Inputs of the adaptive-vision decision.
#[derive(Debug, Clone, Copy)]
pub struct VisionInputs<'a> {
    pub token_saver: bool,
    pub vision_every_step: bool,
    /// Invalid replies in a row.
    pub bad: u32,
    pub last_ok: bool,
    pub obs_retries: u32,
    pub last_state: Option<&'a VisionState>,
}

/// Adaptive vision avoids redundant form screenshots without omitting visual-only pages.
pub fn needs_screenshot(v: VisionInputs, snap: Option<&Map<String, Value>>, tab: TabId) -> bool {
    if !v.token_saver || v.vision_every_step {
        return true;
    }
    let Some(snap) = snap else { return true };
    if truthy_opt(snap.get("visual")) || !truthy_opt(snap.get("text")) || !truthy_opt(snap.get("items")) {
        return true;
    }
    if v.bad > 0 || !v.last_ok || v.obs_retries > 0 {
        return true;
    }
    Some(&vision_state(snap, tab)) != v.last_state
}

/// Rectangles `[left, top, width, height]` to black out in the screenshot (visible secret fields).
pub fn masks(snap: Option<&Map<String, Value>>) -> Vec<[f64; 4]> {
    let Some(Value::Array(list)) = snap.and_then(|s| s.get("masks")) else { return vec![] };
    list.iter().filter_map(|m| {
        let a = m.as_array()?;
        (a.len() == 4).then(|| [num(&a[0]), num(&a[1]), num(&a[2]), num(&a[3])])
    }).collect()
}
