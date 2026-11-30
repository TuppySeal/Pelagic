//! Watch conditions: validation/normalisation of user or AI input, a human description, and local evaluation
//! against a page snapshot (no AI). Ported from `normalize_condition`, `describe_condition` and `check_condition`.

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::util::{fmt_g, py_float, py_json_sorted, py_str, sha1_hex, take_chars, truthy};

/// The leaf condition kinds, in the order Python lists them in error messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CondKind {
    /// The page text contains `value` (or matches it as a regex).
    Text,
    /// The page text no longer contains `value`.
    Gone,
    /// The page text (or the 300 characters after `near`) changed since the previous check.
    Changed,
    /// The first number after `near` (or anywhere) compares true against `num` with `op`.
    Number,
    /// A visible control whose label or placeholder contains `value` is present.
    Element,
    /// The page URL contains `value`.
    Url,
    /// The page title contains `value`.
    Title,
}

impl CondKind {
    pub const ALL: [CondKind; 7] = [
        CondKind::Text, CondKind::Gone, CondKind::Changed, CondKind::Number, CondKind::Element, CondKind::Url,
        CondKind::Title,
    ];

    pub fn name(self) -> &'static str {
        match self {
            CondKind::Text => "text",
            CondKind::Gone => "gone",
            CondKind::Changed => "changed",
            CondKind::Number => "number",
            CondKind::Element => "element",
            CondKind::Url => "url",
            CondKind::Title => "title",
        }
    }

    /// Parse a type name, accepting Python's aliases (contains, missing, price, button, ...).
    pub fn parse(name: &str) -> Option<CondKind> {
        let n = name.to_lowercase();
        let n = match n.as_str() {
            "contains" | "appears" => "text",
            "missing" | "disappears" => "gone",
            "change" => "changed",
            "price" | "num" => "number",
            "button" | "link" => "element",
            other => other,
        };
        CondKind::ALL.into_iter().find(|k| k.name() == n)
    }

    fn needs_value(self) -> bool {
        matches!(self, CondKind::Text | CondKind::Gone | CondKind::Element | CondKind::Url | CondKind::Title)
    }
}

/// Comparison operator of a number condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

impl Op {
    pub fn symbol(self) -> &'static str {
        match self {
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::Eq => "==",
            Op::Ne => "!=",
        }
    }

    pub fn parse(s: &str) -> Option<Op> {
        Some(match s.trim() {
            "<" => Op::Lt,
            "<=" => Op::Le,
            ">" => Op::Gt,
            ">=" => Op::Ge,
            "==" => Op::Eq,
            "!=" => Op::Ne,
            _ => return None,
        })
    }

    pub fn apply(self, a: f64, b: f64) -> bool {
        match self {
            Op::Lt => a < b,
            Op::Le => a <= b,
            Op::Gt => a > b,
            Op::Ge => a >= b,
            Op::Eq => a == b,
            Op::Ne => a != b,
        }
    }
}

/// One normalised leaf condition. `value` is set for text/gone/element/url/title; `op`/`num` for number.
#[derive(Clone, Debug, PartialEq)]
pub struct Leaf {
    pub kind: CondKind,
    pub value: String,
    pub regex: bool,
    pub op: Option<Op>,
    pub num: Option<f64>,
    pub near: Option<String>,
}

/// A normalised condition: a leaf, or up to six sub-conditions combined with AND / OR.
#[derive(Clone, Debug, PartialEq)]
pub enum Condition {
    All(Vec<Condition>),
    Any(Vec<Condition>),
    Leaf(Leaf),
}

impl Condition {
    pub fn text(value: &str) -> Condition {
        Condition::Leaf(Leaf { kind: CondKind::Text, value: value.into(), regex: false, op: None, num: None, near: None })
    }

    /// Validate and normalise; see [`normalize_condition`].
    pub fn from_value(v: &Value) -> Result<Option<Condition>, String> {
        normalize_condition(v)
    }

    /// The Python JSON shape (`{"type": "number", "num": 50.0, "op": "<", "near": "Price"}`, `{"all": [...]}`).
    pub fn to_value(&self) -> Value {
        match self {
            Condition::All(c) => single("all", Value::Array(c.iter().map(Condition::to_value).collect())),
            Condition::Any(c) => single("any", Value::Array(c.iter().map(Condition::to_value).collect())),
            Condition::Leaf(l) => {
                let mut m = Map::new();
                m.insert("type".into(), l.kind.name().into());
                if l.kind.needs_value() {
                    m.insert("value".into(), l.value.clone().into());
                    if l.regex {
                        m.insert("regex".into(), true.into());
                    }
                }
                if l.kind == CondKind::Number {
                    m.insert("num".into(), l.num.unwrap_or(0.0).into());
                    m.insert("op".into(), l.op.unwrap_or(Op::Lt).symbol().into());
                }
                if let Some(n) = &l.near {
                    m.insert("near".into(), n.clone().into());
                }
                Value::Object(m)
            }
        }
    }

    /// Human description, e.g. `number near “Price” < 50` (Python `describe_condition`).
    pub fn describe(&self) -> String {
        match self {
            Condition::All(c) => c.iter().map(Condition::describe).collect::<Vec<_>>().join(" AND "),
            Condition::Any(c) => c.iter().map(Condition::describe).collect::<Vec<_>>().join(" OR "),
            Condition::Leaf(l) => {
                let near = l.near.as_ref().map(|n| format!(" near “{n}”")).unwrap_or_default();
                match l.kind {
                    CondKind::Text => format!("page shows “{}”", l.value),
                    CondKind::Gone => format!("“{}” disappears", l.value),
                    CondKind::Changed => format!("page changes{near}"),
                    CondKind::Number => format!(
                        "number{near} {} {}",
                        l.op.unwrap_or(Op::Lt).symbol(),
                        fmt_g(l.num.unwrap_or(0.0))
                    ),
                    CondKind::Element => format!("a “{}” control appears", l.value),
                    k => format!("{} contains “{}”", k.name(), l.value),
                }
            }
        }
    }

    /// Evaluate locally against a snapshot. `state` carries change-detection hashes between checks of the same
    /// watch. Returns (met, reason).
    pub fn check(&self, snap: &Snapshot, state: &mut HashMap<String, String>) -> (bool, String) {
        check_condition(self, snap, state)
    }
}

fn single(key: &str, v: Value) -> Value {
    let mut m = Map::new();
    m.insert(key.into(), v);
    Value::Object(m)
}

impl Serialize for Condition {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(s)
    }
}

impl<'de> Deserialize<'de> for Condition {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        normalize_condition(&v)
            .map_err(serde::de::Error::custom)?
            .ok_or_else(|| serde::de::Error::custom("empty condition"))
    }
}

/// `describe_condition(None)` included: "(repeat only)" when there is no condition.
pub fn describe_condition(cond: Option<&Condition>) -> String {
    cond.map(Condition::describe).unwrap_or_else(|| "(repeat only)".into())
}

/// Validate a user/AI-supplied condition. `Ok(None)` means "no condition" (null, "", {}, [], false, 0).
/// A bare string means a text condition. Errors are readable reasons, as in Python.
pub fn normalize_condition(cond: &Value) -> Result<Option<Condition>, String> {
    if !truthy(cond) {
        return Ok(None);
    }
    let obj = match cond {
        Value::String(s) => return Ok(Some(Condition::text(s))),
        Value::Object(o) => o,
        _ => return Err("condition must be an object".into()),
    };
    for key in ["all", "any"] {
        if let Some(list) = obj.get(key) {
            let items: &[Value] = match list {
                Value::Array(a) => a,
                Value::Null => &[],
                _ => return Err(format!("'{key}' must be a list of conditions")),
            };
            let mut subs = Vec::new();
            for (i, c) in items.iter().enumerate() {
                let n = normalize_condition(c)?;
                if i < 6 {
                    subs.extend(n);
                }
            }
            return Ok(Some(if key == "all" { Condition::All(subs) } else { Condition::Any(subs) }));
        }
    }
    let tname = obj.get("type").map(|t| py_str(t)).unwrap_or_else(|| "text".into());
    let kind = CondKind::parse(&tname).ok_or_else(|| {
        let names: Vec<&str> = CondKind::ALL.iter().map(|k| k.name()).collect();
        format!("unknown condition type '{}' (use {})", tname.to_lowercase(), names.join(", "))
    })?;
    let mut leaf = Leaf { kind, value: String::new(), regex: false, op: None, num: None, near: None };
    if kind.needs_value() {
        let value = obj.get("value").map(py_str).unwrap_or_default().trim().to_string();
        if value.is_empty() {
            return Err(format!("condition '{}' needs a value", kind.name()));
        }
        leaf.value = take_chars(&value, 200);
        if obj.get("regex").is_some_and(truthy) {
            for pat in [&value, &leaf.value] {
                RegexBuilder::new(pat).case_insensitive(true).build().map_err(|e| format!("bad pattern: {e}"))?;
            }
            leaf.regex = true;
        }
    }
    if kind == CondKind::Number {
        let op = obj.get("op").map(py_str).unwrap_or_else(|| "<".into());
        let op_t = op.trim();
        let parsed = Op::parse(op_t).ok_or_else(|| format!("unknown comparison '{op_t}'"))?;
        let raw = obj.get("num").or_else(|| obj.get("value")).unwrap_or(&Value::Null);
        let num = py_float(raw).ok_or_else(|| "number condition needs a numeric 'num'".to_string())?;
        leaf.num = Some(num);
        leaf.op = Some(parsed);
    }
    if let Some(near) = obj.get("near").filter(|n| truthy(n)) {
        leaf.near = Some(take_chars(&py_str(near), 80));
    }
    Ok(Some(Condition::Leaf(leaf)))
}

// ------------------------------------------------------------------ snapshot

/// What a watch check sees of a page: the agent crate's FULL_TEXT result (url, title, text) plus the visible
/// controls from its SNAPSHOT script (`items`). Deserialises from that JSON; unknown fields are ignored.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default, deserialize_with = "lenient_string")]
    pub url: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub title: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub text: String,
    #[serde(default, alias = "elements", deserialize_with = "lenient_items")]
    pub items: Vec<Element>,
}

/// One visible control from the SNAPSHOT script.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Element {
    #[serde(default, deserialize_with = "lenient_string")]
    pub text: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub placeholder: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub tag: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub href: String,
}

impl Snapshot {
    pub fn new(url: &str, title: &str, text: &str) -> Snapshot {
        Snapshot { url: url.into(), title: title.into(), text: text.into(), items: Vec::new() }
    }

    /// Build from the two script results, like Python's `collect_snapshot`: `full_text_json` is
    /// `{url, title, text}` (None if unreadable), `snapshot_json` is `{items: [...]}` (items default to empty).
    pub fn from_scripts(full_text_json: &str, snapshot_json: &str) -> Option<Snapshot> {
        let mut base: Snapshot = serde_json::from_str(full_text_json).ok()?;
        base.items = serde_json::from_str::<Value>(snapshot_json)
            .ok()
            .and_then(|v| v.get("items").cloned())
            .and_then(|v| lenient_items(v).ok())
            .unwrap_or_default();
        Some(base)
    }
}

fn lenient_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(py_str(&Value::deserialize(d)?))
}

fn lenient_items<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Element>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(match v {
        Value::Array(a) => a.into_iter().filter_map(|x| serde_json::from_value(x).ok()).collect(),
        _ => Vec::new(),
    })
}

// ------------------------------------------------------------------ evaluation

fn num_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Python: (?<![\w.])[$€£]?\s?(\d{1,3}(?:,\d{3})+|\d+)(?:\.(\d+))?  — the lookbehind is checked by hand.
    RE.get_or_init(|| Regex::new(r"[$€£]?\s?([0-9]{1,3}(?:,[0-9]{3})+|[0-9]+)(?:\.([0-9]+))?").unwrap())
}

/// The first number in `chunk` that is not glued to a word character or a dot.
fn first_number(chunk: &str) -> Option<f64> {
    let re = num_re();
    let mut start = 0;
    while start <= chunk.len() {
        let caps = re.captures_at(chunk, start)?;
        let m = caps.get(0)?;
        let glued = chunk[..m.start()].chars().next_back().is_some_and(|p| p.is_alphanumeric() || p == '_' || p == '.');
        if !glued {
            let int = caps.get(1)?.as_str().replace(',', "");
            let s = match caps.get(2) {
                Some(f) => format!("{int}.{}", f.as_str()),
                None => int,
            };
            return s.parse().ok();
        }
        start = m.start() + chunk[m.start()..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// Numbers on the page: the first number in the 90 characters after each mention of `near` (case-insensitive),
/// or the first number in the whole text when `near` is not given.
pub fn numbers_near(text: &str, near: Option<&str>) -> Vec<f64> {
    match near {
        None | Some("") => first_number(text).into_iter().collect(),
        Some(n) => {
            let re = RegexBuilder::new(&regex::escape(n)).case_insensitive(true).build();
            let Ok(re) = re else { return Vec::new() };
            re.find_iter(text)
                .filter_map(|m| {
                    let chunk: String = take_chars(&text[m.end()..], 90);
                    first_number(&chunk)
                })
                .collect()
        }
    }
}

fn contains(hay: &str, leaf: &Leaf) -> bool {
    if leaf.regex {
        return RegexBuilder::new(&leaf.value)
            .case_insensitive(true)
            .build()
            .map(|re| re.is_match(hay))
            .unwrap_or(false);
    }
    hay.to_lowercase().contains(&leaf.value.to_lowercase())
}

/// Evaluate a condition (Python `check_condition`). Returns (met, reason).
pub fn check_condition(cond: &Condition, snap: &Snapshot, state: &mut HashMap<String, String>) -> (bool, String) {
    let (subs, all) = match cond {
        Condition::All(c) => (c, true),
        Condition::Any(c) => (c, false),
        Condition::Leaf(l) => return check_leaf(cond, l, snap, state),
    };
    let results: Vec<(bool, String)> = subs.iter().map(|c| check_condition(c, snap, state)).collect();
    let met = if all { results.iter().all(|r| r.0) } else { results.iter().any(|r| r.0) };
    let reasons: Vec<&str> = results.iter().filter(|r| r.0).map(|r| r.1.as_str()).collect();
    let reason = if reasons.is_empty() { "not met".to_string() } else { reasons.join("; ") };
    (met, reason)
}

fn check_leaf(cond: &Condition, l: &Leaf, snap: &Snapshot, state: &mut HashMap<String, String>) -> (bool, String) {
    let text = snap.text.as_str();
    let v = &l.value;
    match l.kind {
        CondKind::Text => {
            let hit = contains(text, l);
            (hit, if hit { format!("found “{v}”") } else { format!("“{v}” not on page") })
        }
        CondKind::Gone => {
            let gone = !contains(text, l);
            (gone, if gone { format!("“{v}” is gone") } else { format!("“{v}” still there") })
        }
        CondKind::Url => {
            let hit = snap.url.to_lowercase().contains(&v.to_lowercase());
            (hit, if hit { "URL matches" } else { "URL does not match" }.into())
        }
        CondKind::Title => {
            let hit = snap.title.to_lowercase().contains(&v.to_lowercase());
            (hit, if hit { "title matches" } else { "title does not match" }.into())
        }
        CondKind::Element => {
            let want = v.to_lowercase();
            let hit = snap.items.iter().any(|it| format!("{} {}", it.text, it.placeholder).to_lowercase().contains(&want));
            (hit, if hit { format!("“{v}” is available") } else { format!("no “{v}” control") })
        }
        CondKind::Number => {
            let nums = numbers_near(text, l.near.as_deref());
            if nums.is_empty() {
                return (false, "number not found".into());
            }
            let (op, target) = (l.op.unwrap_or(Op::Lt), l.num.unwrap_or(0.0));
            let ok: Vec<f64> = nums.iter().copied().filter(|n| op.apply(*n, target)).collect();
            let shown = ok.first().copied().unwrap_or(nums[0]);
            (!ok.is_empty(), format!("{} is {}", l.near.as_deref().unwrap_or("value"), fmt_g(shown)))
        }
        CondKind::Changed => {
            let region: String = match &l.near {
                None => text.to_string(),
                Some(n) => match RegexBuilder::new(&regex::escape(n)).case_insensitive(true).build() {
                    Ok(re) => match re.find(text) {
                        Some(m) => format!("{}{}", m.as_str(), take_chars(&text[m.end()..], 300)),
                        None => String::new(),
                    },
                    Err(_) => String::new(),
                },
            };
            let norm = region.split_whitespace().collect::<Vec<_>>().join(" ");
            let digest = sha1_hex(norm.as_bytes());
            let key = format!("last:{}", py_json_sorted(&cond.to_value()));
            match state.insert(key, digest.clone()) {
                None => (false, "baseline recorded".into()),
                Some(prev) if prev != digest => (true, "the page changed".into()),
                Some(_) => (false, "no change".into()),
            }
        }
    }
}
