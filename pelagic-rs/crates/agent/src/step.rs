//! Typed agent actions, built from the model's (action, args) with the same validation and normalisation as the
//! Python `_do_*` handlers. Validation errors come back as the exact result text the agent records.

use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

use crate::pyjson::{dedup, py_clamp, py_eq, py_float, py_int, py_or, py_str, py_str_or, take, title, truthy,
                    truthy_opt};

/// An app-chosen tab identifier.
pub type TabId = u64;

/// One open tab as the agent sees it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TabView {
    pub id: TabId,
    pub title: String,
    pub url: String,
    /// `Some(name)` when the tab is in a group (an empty name shows as "unnamed").
    pub group: Option<String>,
}

/// The browser window's tabs, in strip order, and which one is selected.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageState {
    pub tabs: Vec<TabView>,
    pub selected: TabId,
}

impl PageState {
    pub fn ids(&self) -> Vec<TabId> {
        self.tabs.iter().map(|t| t.id).collect()
    }
    pub fn get(&self, id: TabId) -> Option<&TabView> {
        self.tabs.iter().find(|t| t.id == id)
    }
}

/// An element: by id from the latest list, or by visible label (resolve with `pagejs::RESOLVE_TARGET`; a negative
/// index means no match → [`crate::msg::no_match`]).
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Id(i64),
    Label(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClickAt {
    Id(i64),
    Label(String),
    /// CSS viewport pixels (finite, nonnegative).
    Point { x: f64, y: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextFormat {
    Markdown,
    Html,
}

impl TextFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            TextFormat::Markdown => "markdown",
            TextFormat::Html => "html",
        }
    }
}

/// The raw `watch` arguments, split the way `_do_watch` passes them to `automation.new_spec`.
#[derive(Debug, Clone, PartialEq)]
pub struct WatchRequest {
    /// `name or "AI watcher"`
    pub name: String,
    /// `url or <current tab URL>` (already filled in)
    pub url: String,
    pub every: Value,
    /// `when` or `condition`
    pub condition: Option<Value>,
    pub steps: Option<Value>,
    pub then: Option<Value>,
    pub ask: Value,
    pub task: Value,
    pub repeat: bool,
    /// `not steps`: reload the page before each check unless steps drive it.
    pub reload: bool,
    /// The original args (for logging).
    pub args: Map<String, Value>,
}

/// Group colours the model may name (keys of `tabstrip.GROUP_COLORS`).
pub const GROUP_COLORS: [(&str, &str); 9] = [("Blue", "#5b8def"), ("Grey", "#8a8fa3"), ("Red", "#e0605a"),
    ("Yellow", "#e6b84a"), ("Green", "#4fae6e"), ("Pink", "#e36aa8"), ("Purple", "#a36ee6"), ("Cyan", "#2FB3B4"),
    ("Orange", "#e8894a")];

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Normalised http(s) URL. Result: [`crate::msg::navigating`], settle.
    Navigate { url: String },
    /// Search with the user's engine. Result: [`crate::msg::searching`], settle.
    Search { query: String },
    Click { at: ClickAt },
    /// `target: None` types into whatever has the keyboard (any frame). `format` pastes formatted text.
    Type { target: Option<Target>, text: String, submit: bool, format: Option<TextFormat> },
    Select { target: Target, value: String },
    PressKey { key: String },
    Scroll { up: bool, pages: f64 },
    Extract,
    Back,
    Forward,
    /// 0–15 s; after the timer report [`crate::msg::waited`] with settle.
    Wait { seconds: f64 },
    NewTab { url: Option<String> },
    /// Already validated against the tab list.
    SwitchTab { index: usize, tab: TabId },
    /// Already checked that it isn't the only tab.
    CloseTab,
    /// Validated, de-duplicated tabs; `color` is a valid `GROUP_COLORS` name or None.
    GroupTabs { tabs: Vec<TabId>, name: String, color: Option<String> },
    GroupBySite,
    /// `name` is the raw name for messages; match groups by `name.trim().to_lowercase()`.
    UngroupTabs { name: String },
    Watch(WatchRequest),
    StopWatch { name: String },
    AskUser { question: String },
    Done { answer: String, success: bool },
}

/// Every action name the system prompt offers.
pub const ACTIONS: [&str; 21] = ["navigate", "search", "click", "type", "select", "press_key", "scroll", "extract",
    "back", "forward", "wait", "new_tab", "switch_tab", "close_tab", "group_tabs", "group_by_site", "ungroup_tabs",
    "watch", "stop_watch", "ask_user", "done"];

/// Why an action could not become a [`Step`].
#[derive(Debug, Clone, PartialEq)]
pub enum StepError {
    Unknown(String),
    /// The result text to record (the action never touched the page).
    Invalid(String),
}

static DOMAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[\w.-]+\.[a-z]{2,}(/|$)").unwrap());
static HTTP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://").unwrap());

fn element_id(args: &Map<String, Value>) -> Option<i64> {
    py_int(args.get("id"))
}

fn label(args: &Map<String, Value>) -> Option<String> {
    py_or(&[args.get("target"), args.get("label")]).filter(|v| truthy(v)).map(py_str)
}

fn target(args: &Map<String, Value>) -> Option<Target> {
    element_id(args).map(Target::Id).or_else(|| label(args).map(Target::Label))
}

/// Exempt from "Confirm each action": done, ask_user, wait, scroll, extract.
pub fn confirm_exempt(action: &str) -> bool {
    matches!(action, "done" | "ask_user" | "wait" | "scroll" | "extract")
}

impl Step {
    /// The action name as the model writes it.
    pub fn action(&self) -> &'static str {
        match self {
            Step::Navigate { .. } => "navigate",
            Step::Search { .. } => "search",
            Step::Click { .. } => "click",
            Step::Type { .. } => "type",
            Step::Select { .. } => "select",
            Step::PressKey { .. } => "press_key",
            Step::Scroll { .. } => "scroll",
            Step::Extract => "extract",
            Step::Back => "back",
            Step::Forward => "forward",
            Step::Wait { .. } => "wait",
            Step::NewTab { .. } => "new_tab",
            Step::SwitchTab { .. } => "switch_tab",
            Step::CloseTab => "close_tab",
            Step::GroupTabs { .. } => "group_tabs",
            Step::GroupBySite => "group_by_site",
            Step::UngroupTabs { .. } => "ungroup_tabs",
            Step::Watch(_) => "watch",
            Step::StopWatch { .. } => "stop_watch",
            Step::AskUser { .. } => "ask_user",
            Step::Done { .. } => "done",
        }
    }

    /// Build a step. `page` and `tab` (the agent's live tab) are needed for tab actions and watch defaults.
    pub fn from_action(action: &str, args: &Map<String, Value>, page: &PageState, tab: TabId)
                       -> Result<Step, StepError> {
        let invalid = |s: &str| Err(StepError::Invalid(s.to_string()));
        Ok(match action {
            "navigate" => {
                let mut url = py_str_or(args.get("url"), "").trim().to_string();
                if !HTTP.is_match(&url) {
                    if DOMAIN.is_match(&url) {
                        url = format!("https://{url}");
                    } else {
                        return invalid("navigate needs an http(s) URL.");
                    }
                }
                Step::Navigate { url }
            }
            "search" => {
                let query = py_str_or(args.get("query"), "").trim().to_string();
                if query.is_empty() {
                    return invalid("search needs a query.");
                }
                Step::Search { query }
            }
            "click" => {
                if let Some(i) = element_id(args) {
                    Step::Click { at: ClickAt::Id(i) }
                } else if let Some(l) = label(args) {
                    Step::Click { at: ClickAt::Label(l) }
                } else if args.contains_key("x") || args.contains_key("y") {
                    let bad = "click needs finite, nonnegative x and y viewport coordinates.";
                    let (x, y) = (args.get("x"), args.get("y"));
                    if [x, y].iter().any(|v| matches!(v, Some(Value::Bool(_)))) {
                        return invalid(bad);
                    }
                    match (x.and_then(|v| py_float(Some(v))), y.and_then(|v| py_float(Some(v)))) {
                        (Some(x), Some(y)) if x.is_finite() && y.is_finite() && x >= 0.0 && y >= 0.0 =>
                            Step::Click { at: ClickAt::Point { x, y } },
                        _ => return invalid(bad),
                    }
                } else {
                    return invalid("click needs an id, a target label, or x and y viewport coordinates.");
                }
            }
            "type" => {
                let text = match args.get("text") {
                    None | Some(Value::Null) => String::new(),
                    Some(v) => py_str(v),
                };
                let submit = args.get("submit").is_some_and(|v| {
                    matches!(v, Value::String(s) if s == "true" || s == "True") || py_eq(v, &Value::Bool(true))
                });
                let fmt = py_or(&[args.get("format")]).filter(|v| truthy(v)).map(py_str).unwrap_or_default();
                let format = match fmt.to_lowercase().trim() {
                    "markdown" | "md" | "rich" => Some(TextFormat::Markdown),
                    "html" => Some(TextFormat::Html),
                    _ => None,
                };
                Step::Type { target: target(args), text, submit, format }
            }
            "select" => match target(args) {
                Some(t) => Step::Select { target: t, value: py_str_or(args.get("value"), "") },
                None => return invalid("select needs an id or a target label."),
            },
            "press_key" => Step::PressKey { key: py_str_or(args.get("key"), "") },
            "scroll" => {
                let up = py_str_or(args.get("direction"), "down").to_lowercase() == "up";
                let pages = match args.get("pages") {
                    None => 1.0,
                    v => py_float(v).map(|p| py_clamp(p, 0.1, 10.0)).unwrap_or(1.0),
                };
                Step::Scroll { up, pages }
            }
            "extract" => Step::Extract,
            "back" => Step::Back,
            "forward" => Step::Forward,
            "wait" => {
                let seconds = match args.get("seconds") {
                    None => 2.0,
                    v => py_float(v).map(|s| py_clamp(s, 0.0, 15.0)).unwrap_or(2.0),
                };
                Step::Wait { seconds }
            }
            "new_tab" => {
                let mut url = py_str_or(args.get("url"), "").trim().to_string();
                if !url.is_empty() && !HTTP.is_match(&url) {
                    url = format!("https://{url}");
                }
                Step::NewTab { url: if url.is_empty() { None } else { Some(url) } }
            }
            "switch_tab" => {
                let i = py_int(args.get("index"));
                match i {
                    Some(i) if i >= 0 && (i as usize) < page.tabs.len() =>
                        Step::SwitchTab { index: i as usize, tab: page.tabs[i as usize].id },
                    _ => return Err(StepError::Invalid(format!("No tab with index {}.",
                                                                py_str_or(args.get("index"), "None")))),
                }
            }
            "close_tab" => {
                if page.tabs.len() <= 1 {
                    return invalid("Cannot close the only tab.");
                }
                Step::CloseTab
            }
            "group_tabs" => {
                let raw = args.get("tabs").or_else(|| args.get("indexes")).cloned().unwrap_or(Value::Array(vec![]));
                let list = match raw {
                    Value::Array(a) => a,
                    other => vec![other],
                };
                let idx = dedup(list.iter().map(|v| py_int(Some(v))));
                let tabs: Vec<TabId> = idx.into_iter().flatten()
                    .filter(|&i| i >= 0 && (i as usize) < page.tabs.len())
                    .map(|i| page.tabs[i as usize].id).collect();
                if tabs.is_empty() {
                    return invalid("group_tabs needs \"tabs\": a list of tab indexes from Tabs.");
                }
                let name = take(py_or(&[args.get("name")]).filter(|v| truthy(v)).map(py_str).unwrap_or_default()
                                    .trim(), 40).to_string();
                let color = title(py_or(&[args.get("color")]).filter(|v| truthy(v)).map(py_str).unwrap_or_default()
                                      .trim());
                let color = GROUP_COLORS.iter().any(|(c, _)| *c == color).then_some(color);
                Step::GroupTabs { tabs, name, color }
            }
            "group_by_site" => Step::GroupBySite,
            "ungroup_tabs" => Step::UngroupTabs { name: py_str_or(args.get("name"), "None") },
            "watch" => {
                let mut spec = args.clone();
                let cond = match spec.remove("when") {
                    Some(v) if truthy(&v) => Some(v),
                    _ => spec.remove("condition"),
                };
                let name = spec.get("name").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "AI watcher".into());
                let url = spec.get("url").filter(|v| truthy(v)).map(py_str)
                    .unwrap_or_else(|| page.get(tab).map(|t| t.url.clone()).unwrap_or_default());
                Step::Watch(WatchRequest {
                    name,
                    url,
                    every: spec.get("every").cloned().unwrap_or(Value::from(60)),
                    condition: cond,
                    steps: spec.get("steps").cloned(),
                    then: spec.get("then").cloned(),
                    ask: spec.get("ask").cloned().unwrap_or(Value::from("")),
                    task: spec.get("task").cloned().unwrap_or(Value::from("")),
                    repeat: truthy_opt(spec.get("repeat")),
                    reload: !truthy_opt(spec.get("steps")),
                    args: args.clone(),
                })
            }
            "stop_watch" => Step::StopWatch { name: py_str_or(args.get("name"), "") },
            "ask_user" => Step::AskUser {
                question: py_or(&[args.get("question")]).filter(|v| truthy(v)).map(py_str)
                    .unwrap_or_else(|| "What should I do next?".into()),
            },
            "done" => {
                let answer = py_or(&[args.get("answer"), args.get("summary")]).filter(|v| truthy(v)).map(py_str)
                    .unwrap_or_else(|| "Done.".into());
                let success = match args.get("success") {
                    None => true,
                    Some(Value::String(s)) => s != "false" && s != "False",
                    Some(v) => !py_eq(v, &Value::Bool(false)),
                };
                Step::Done { answer, success }
            }
            other => return Err(StepError::Unknown(other.to_string())),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page() -> PageState {
        PageState { tabs: vec![TabView { id: 10, title: "A".into(), url: "https://a.test/".into(), group: None },
                               TabView { id: 11, title: "B".into(), url: "https://b.test/".into(), group: None }],
                    selected: 10 }
    }

    fn step(action: &str, args: Value) -> Result<Step, StepError> {
        Step::from_action(action, args.as_object().unwrap(), &page(), 10)
    }

    #[test]
    fn navigate_normalises() {
        assert_eq!(step("navigate", json!({"url": " example.com/x "})).unwrap(),
                   Step::Navigate { url: "https://example.com/x".into() });
        assert_eq!(step("navigate", json!({"url": "notaurl"})),
                   Err(StepError::Invalid("navigate needs an http(s) URL.".into())));
        assert_eq!(step("search", json!({"query": "  "})), Err(StepError::Invalid("search needs a query.".into())));
    }

    #[test]
    fn click_forms() {
        assert_eq!(step("click", json!({"id": "4"})).unwrap(), Step::Click { at: ClickAt::Id(4) });
        assert_eq!(step("click", json!({"target": "Sign in", "x": 1, "y": 2})).unwrap(),
                   Step::Click { at: ClickAt::Label("Sign in".into()) });
        assert_eq!(step("click", json!({"x": 535, "y": "455"})).unwrap(),
                   Step::Click { at: ClickAt::Point { x: 535.0, y: 455.0 } });
        for bad in [json!({"x": "bad", "y": 2}), json!({"x": 1e308 * 10.0, "y": 2}), json!({"x": "inf", "y": 2}),
                    json!({"x": true, "y": 2}), json!({"x": 2}), json!({"x": -1, "y": 2})] {
            match step("click", bad) {
                Err(StepError::Invalid(t)) => assert!(t.contains("finite")),
                other => panic!("{other:?}"),
            }
        }
        assert!(matches!(step("click", json!({})), Err(StepError::Invalid(t)) if t.contains("target label")));
    }

    #[test]
    fn type_variants() {
        assert_eq!(step("type", json!({"text": "**hi**", "format": "MD", "submit": 1})).unwrap(),
                   Step::Type { target: None, text: "**hi**".into(), submit: true, format: Some(TextFormat::Markdown) });
        assert_eq!(step("type", json!({"id": 3, "text": 5, "submit": "yes"})).unwrap(),
                   Step::Type { target: Some(Target::Id(3)), text: "5".into(), submit: false, format: None });
        assert_eq!(step("type", json!({"label": "Email", "text": null, "submit": "true", "format": "html"})).unwrap(),
                   Step::Type { target: Some(Target::Label("Email".into())), text: "".into(), submit: true,
                                format: Some(TextFormat::Html) });
    }

    #[test]
    fn clamps_and_tabs() {
        assert_eq!(step("scroll", json!({"direction": "UP", "pages": 50})).unwrap(), Step::Scroll { up: true, pages: 10.0 });
        assert_eq!(step("scroll", json!({"pages": "x"})).unwrap(), Step::Scroll { up: false, pages: 1.0 });
        assert_eq!(step("wait", json!({"seconds": 99})).unwrap(), Step::Wait { seconds: 15.0 });
        assert_eq!(step("wait", json!({})).unwrap(), Step::Wait { seconds: 2.0 });
        assert_eq!(step("switch_tab", json!({"index": 1})).unwrap(), Step::SwitchTab { index: 1, tab: 11 });
        assert_eq!(step("switch_tab", json!({"index": 5})), Err(StepError::Invalid("No tab with index 5.".into())));
        assert_eq!(step("switch_tab", json!({})), Err(StepError::Invalid("No tab with index None.".into())));
        assert_eq!(step("group_tabs", json!({"tabs": [1, 1, 0, 9], "name": "Research", "color": "blue"})).unwrap(),
                   Step::GroupTabs { tabs: vec![11, 10], name: "Research".into(), color: Some("Blue".into()) });
        assert!(step("group_tabs", json!({"tabs": [7]})).is_err());
        assert_eq!(step("new_tab", json!({"url": "x.org"})).unwrap(), Step::NewTab { url: Some("https://x.org".into()) });
        assert_eq!(step("fly", json!({})), Err(StepError::Unknown("fly".into())));
    }

    #[test]
    fn done_ask_watch() {
        assert_eq!(step("done", json!({"summary": "S", "success": "False"})).unwrap(),
                   Step::Done { answer: "S".into(), success: false });
        assert_eq!(step("done", json!({"success": 0.0})).unwrap(), Step::Done { answer: "Done.".into(), success: false });
        assert_eq!(step("ask_user", json!({"question": ""})).unwrap(),
                   Step::AskUser { question: "What should I do next?".into() });
        let Step::Watch(w) = step("watch", json!({"when": {"type": "changed"}, "every": 120})).unwrap() else { panic!() };
        assert_eq!((w.name.as_str(), w.url.as_str(), w.reload), ("AI watcher", "https://a.test/", true));
        assert_eq!(w.condition, Some(json!({"type": "changed"})));
    }
}
