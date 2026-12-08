//! Reading model replies: one action or an `{"actions": [...]}` plan, pulled out of any surrounding prose, plus the
//! compact history record of an executed reply. Arguments keep the model's key order (see [`crate::ojson`]).
//! Actions written as function-call markup (`<invoke name="search">…`) instead of JSON are read too.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::ojson::{OMap, OValue, map_to_value, raw_decode};
use crate::pyjson::{Dumps, clen, tail, take};

/// One action as the model wrote it: lower-cased name and its arguments (in the model's order).
pub type RawStep = (String, OMap);

/// The arguments as a serde map (for [`crate::step::Step::from_action`]).
pub fn args_map(args: &OMap) -> Map<String, Value> {
    map_to_value(args)
}

/// Every JSON object that starts at some `{` in the text, in order (Python's `raw_decode` at each brace), with where
/// it starts.
fn objects(text: &str) -> impl Iterator<Item = (usize, OMap)> + '_ {
    text.match_indices('{').filter_map(move |(i, _)| match raw_decode(&text[i..]) {
        Some((OValue::Object(m), _)) => Some((i, m)),
        _ => None,
    })
}

// Some models, Claude's especially, may ask for an action in their own function-call markup instead of the JSON the
// prompt asks for: <invoke name="search"><parameter name="query">cats</parameter></invoke>
static INVOKE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<(?:antml:)?invoke\s+name\s*=\s*"([^"]*)"\s*>(.*?)</(?:antml:)?invoke\s*>"#).unwrap()
});
static PARAMETER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<(?:antml:)?parameter\s+name\s*=\s*"([^"]*)"[^<>]*>(.*?)</(?:antml:)?parameter\s*>"#).unwrap()
});
static CALL_START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<(?:antml:)?(?:invoke|function_calls|tool_call|tool_use)\b").unwrap());

/// Arguments that are words even when they look like a number or `true`.
const TEXT_ARGS: [&str; 17] = ["url", "query", "text", "value", "answer", "summary", "question", "name", "key",
    "target", "label", "direction", "color", "format", "ask", "task", "thought"];

/// Whether the markup at `at` is the model asking for something rather than quoting it: it starts a line (or follows
/// another call's tag on it) and isn't inside a ``` block.
fn asked(text: &str, at: usize) -> bool {
    let before = &text[..at];
    let line = before.rsplit('\n').next().unwrap_or(before).trim();
    (line.is_empty() || line.ends_with("function_calls>") || line.ends_with("invoke>"))
        && before.matches("```").count() % 2 == 0
}

/// A markup parameter is written bare: words stay words, the rest (numbers, true, lists, objects) is read as JSON.
fn markup_value(key: &str, raw: &str) -> OValue {
    let s = raw.strip_prefix('\n').unwrap_or(raw);
    let s = s.strip_suffix('\n').unwrap_or(s);
    if TEXT_ARGS.contains(&key) {
        return OValue::Str(s.to_string());
    }
    let t = s.trim();
    match raw_decode(t) {
        Some((v, end)) if end == t.len() => v,
        _ => OValue::Str(t.to_string()),
    }
}

/// The actions written as markup: where the first one starts, and the steps.
fn markup_calls(text: &str) -> Option<(usize, Vec<RawStep>)> {
    let mut first = None;
    let mut steps = vec![];
    for call in INVOKE.captures_iter(text) {
        let at = call.get(0)?.start();
        if !asked(text, at) {
            continue;
        }
        let name = match call[1].trim().to_lowercase() {
            n if n == "web_search" => "search".to_string(),
            n => n,
        };
        let args = PARAMETER.captures_iter(&call[2]).map(|p| {
            let key = p[1].trim().to_string();
            let value = markup_value(&key, &p[2]);
            (key, value)
        }).collect();
        first.get_or_insert(at);
        steps.push((name, args));
    }
    Some((first?, steps))
}

/// Call markup in a reply that gave no action (cut short, or a kind that isn't read): not an answer to show the user.
pub fn unread_call(text: &str) -> bool {
    CALL_START.find_iter(text).any(|m| asked(text, m.start()))
}

const NOT_ARGS: [&str; 5] = ["action", "tool", "name", "thought", "args"];

/// Python `a or b or c`: the first truthy value, else the last one.
fn or<'a>(vals: [Option<&'a OValue>; 3]) -> Option<&'a OValue> {
    let mut last = None;
    for v in vals {
        last = v;
        if v.is_some_and(|x| x.truthy()) {
            return v;
        }
    }
    last
}

fn norm_step(obj: &OMap) -> Option<RawStep> {
    let g = |k| OValue::get(obj, k);
    let OValue::Str(action) = or([g("action"), g("tool"), g("name")])? else { return None };
    let args = match or([g("args"), g("arguments"), g("parameters")]) {
        Some(OValue::Object(m)) => m.clone(),
        _ => obj.iter().filter(|(k, _)| !NOT_ARGS.contains(&k.as_str())).cloned().collect(),
    };
    Some((action.trim().to_lowercase(), args))
}

fn thought_of(obj: &OMap) -> String {
    OValue::get(obj, "thought").map(|t| t.py_str()).unwrap_or_default()
}

/// The first JSON object with an "action" in a reply → (action, args, thought).
pub fn parse_action(text: &str) -> Option<(String, OMap, String)> {
    objects(text).find_map(|(_, obj)| norm_step(&obj).map(|(a, g)| (a, g, thought_of(&obj))))
}

/// Reply → (thought, steps). Accepts one action or `{"actions": [...]}` for a batch (at most `max_steps`), or the same
/// written as call markup; whichever comes first in the reply counts (either can hold the other as text).
pub fn parse_plan_max(text: &str, max_steps: usize) -> Option<(String, Vec<RawStep>)> {
    let markup = markup_calls(text);
    let markup_at = markup.as_ref().map_or(usize::MAX, |m| m.0);
    for (_, obj) in objects(text).take_while(|(at, _)| *at < markup_at) {
        if let Some(OValue::Array(list)) = OValue::get(&obj, "actions") {
            let steps: Vec<RawStep> = list.iter()
                .filter_map(|a| if let OValue::Object(m) = a { norm_step(m) } else { None }).collect();
            if !steps.is_empty() {
                return Some((thought_of(&obj), steps.into_iter().take(max_steps).collect()));
            }
        }
        if let Some(one) = norm_step(&obj) {
            return Some((thought_of(&obj), vec![one]));
        }
    }
    markup.map(|(_, steps)| (String::new(), steps.into_iter().take(max_steps).collect()))
}

pub fn parse_plan(text: &str) -> Option<(String, Vec<RawStep>)> {
    parse_plan_max(text, 6)
}

/// Bound old context without silently presenting a cut excerpt as complete.
pub fn head_tail(text: &str, limit: usize) -> String {
    if clen(text) <= limit {
        return text.to_string();
    }
    let marker = "\n[older text shortened; extract again for exact details]\n";
    let available = limit.saturating_sub(clen(marker));
    let head = available * 3 / 4;
    format!("{}{}{}", take(text, head), marker, tail(text, available - head))
}

fn obj(entries: Vec<(&str, OValue)>) -> OValue {
    OValue::Object(entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn step_obj((action, args): &RawStep) -> OValue {
    obj(vec![("action", OValue::Str(action.clone())), ("args", OValue::Object(args.clone()))])
}

/// Keep executed arguments, but do not pay again for the model's private planning prose.
pub fn compact_action(text: &str) -> String {
    let Some((_, steps)) = parse_plan(text) else {
        return head_tail(text, 600);
    };
    let record = if steps.len() == 1 {
        step_obj(&steps[0])
    } else {
        obj(vec![("actions", OValue::Array(steps.iter().map(step_obj).collect()))])
    };
    record.dumps(Dumps::COMPACT)
}

/// The history record of an executed reply (Python `json.dumps(..., ensure_ascii=False)`).
pub fn record(thought: &str, steps: &[RawStep]) -> String {
    let t = ("thought", OValue::Str(thought.to_string()));
    let v = if steps.len() == 1 {
        obj(vec![t, ("action", OValue::Str(steps[0].0.clone())), ("args", OValue::Object(steps[0].1.clone()))])
    } else {
        obj(vec![t, ("actions", OValue::Array(steps.iter().map(step_obj).collect()))])
    };
    v.dumps(Dumps::UNICODE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn first(text: &str) -> (String, Map<String, Value>) {
        let (_, steps) = parse_plan(text).unwrap();
        (steps[0].0.clone(), args_map(&steps[0].1))
    }

    #[test]
    fn single_action_in_prose() {
        let (t, steps) = parse_plan("Sure! {\"thought\": \"go\", \"action\": \"Click \", \"args\": {\"id\": 4}} done").unwrap();
        assert_eq!(t, "go");
        assert_eq!(steps.len(), 1);
        assert_eq!(first("Sure! {\"action\": \"Click \", \"args\": {\"id\": 4}}"), ("click".into(), args(json!({"id": 4}))));
    }

    #[test]
    fn plan_is_capped_and_skips_bad_entries() {
        let acts: Vec<String> = (0..9).map(|i| format!(r#"{{"action": "type", "args": {{"id": {i}}}}}"#)).collect();
        let text = format!(r#"{{"thought": "fill", "actions": ["junk", {{"no": "action"}}, {}]}}"#, acts.join(", "));
        let (_, steps) = parse_plan(&text).unwrap();
        assert_eq!(steps.len(), 6);
        assert_eq!(args_map(&steps[0].1), args(json!({"id": 0})));
    }

    #[test]
    fn tool_name_and_flat_args() {
        assert_eq!(first(r#"{"tool": "navigate", "url": "https://a.test", "thought": "x"}"#),
                   ("navigate".into(), args(json!({"url": "https://a.test"}))));
        assert_eq!(first(r#"{"name": "scroll", "parameters": {"pages": 2}}"#).1, args(json!({"pages": 2})));
        // An empty "action" falls through to "tool", like Python's `or`.
        assert_eq!(first(r#"{"action": "", "tool": "back"}"#).0, "back");
    }

    #[test]
    fn nested_object_found_after_outer_without_action() {
        assert_eq!(first(r#"{"thought": "x", "wrap": {"action": "wait", "args": {"seconds": 1}}}"#).0, "wait");
    }

    #[test]
    fn a_search_written_as_call_markup_is_an_action() {
        let call = "<invoke name=\"search\">\n<parameter name=\"query\">RTX 5090 under $1000</parameter>\n</invoke>";
        let want = ("search".to_string(), args(json!({"query": "RTX 5090 under $1000"})));
        assert_eq!(first(call), want);
        assert_eq!(first(&format!("I'll look.\n\n<function_calls>\n{call}\n</function_calls>")), want);
        assert_eq!(first(&format!("<function_calls>{call}")), want);
        let ns = "antml:";
        let prefixed = format!("<{ns}invoke name=\"web_search\">\n<{ns}parameter name=\"query\">\nRTX 5090 under $1000\n\
                                </{ns}parameter>\n</{ns}invoke>");
        assert_eq!(first(&prefixed), want);
    }

    #[test]
    fn markup_arguments_get_their_types() {
        let text = "<invoke name=\"type\"><parameter name=\"id\">4</parameter><parameter name=\"text\">5090</parameter>\
                    <parameter name=\"submit\">true</parameter></invoke><invoke name=\"group_tabs\">\
                    <parameter name=\"tabs\">[0, 2]</parameter><parameter name=\"name\">2026</parameter></invoke>\
                    \n<invoke name=\"extract\">\n</invoke>";
        let (thought, steps) = parse_plan(text).unwrap();
        assert_eq!(thought, "");
        assert_eq!(steps.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["type", "group_tabs", "extract"]);
        assert_eq!(args_map(&steps[0].1), args(json!({"id": 4, "text": "5090", "submit": true})));
        assert_eq!(args_map(&steps[1].1), args(json!({"tabs": [0, 2], "name": "2026"})));
        assert!(steps[2].1.is_empty());
        assert_eq!(parse_plan_max(text, 1).unwrap().1.len(), 1);
    }

    #[test]
    fn whichever_comes_first_counts() {
        // JSON inside a markup argument is text, and so is markup inside a JSON answer
        let watch = "<invoke name=\"watch\">\n<parameter name=\"when\">{\"type\": \"text\", \"name\": \"x\"}</parameter>\n</invoke>";
        assert_eq!(first(watch), ("watch".into(), args(json!({"when": {"type": "text", "name": "x"}}))));
        let done = "{\"action\": \"done\", \"args\": {\"answer\": \"like this:\\n<invoke name=\\\"back\\\"></invoke>\"}}";
        assert_eq!(first(done).0, "done");
        let raw = "{\"action\": \"done\", \"answer\": \"x\"}\n<invoke name=\"back\"></invoke>";
        assert_eq!(first(raw).0, "done");
    }

    #[test]
    fn quoted_or_cut_markup_is_not_run() {
        let quoted = "A call looks like <invoke name=\"back\"></invoke> in some tools.";
        assert!(parse_plan(quoted).is_none() && !unread_call(quoted));
        let fenced = "For example:\n```\n<invoke name=\"back\"></invoke>\n```";
        assert!(parse_plan(fenced).is_none() && !unread_call(fenced));
        let cut = "<invoke name=\"search\">\n<parameter name=\"query\">RTX 50";
        assert!(parse_plan(cut).is_none() && unread_call(cut));
        assert!(unread_call("<function_calls>\n"));
        assert!(!unread_call("The <invoker> pattern is unrelated."));
    }

    #[test]
    fn truncated_or_prose_is_none() {
        assert!(parse_plan(r#"{"thought":"long unfinished analysis"#).is_none());
        assert!(parse_plan("I think I should click the button.").is_none());
        assert!(parse_plan("").is_none());
        assert!(parse_action(r#"{"action": 5}"#).is_none());
        let (a, g, t) = parse_action(r#"x {"action":"done","answer":"hi","thought":"ok"}"#).unwrap();
        assert_eq!((a.as_str(), t.as_str()), ("done", "ok"));
        assert_eq!(args_map(&g), args(json!({"answer": "hi"})));
    }

    #[test]
    fn records_keep_the_model_key_order() {
        let rec = r#"{"thought": "long planning", "action": "type", "args": {"text": "Ada", "id": 2}}"#;
        assert_eq!(compact_action(rec), r#"{"action":"type","args":{"text":"Ada","id":2}}"#);
        let (t, steps) = parse_plan(rec).unwrap();
        assert_eq!(record(&t, &steps), rec);
        assert_eq!(compact_action("{}"), "{}");
        let long = "x".repeat(700);
        let c = compact_action(&long);
        assert_eq!(clen(&c), 600);
        assert!(c.contains("older text shortened"));
    }

    #[test]
    fn head_tail_bounds() {
        let s: String = (0..1000).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
        let out = head_tail(&s, 200);
        assert_eq!(clen(&out), 200);
        assert!(out.starts_with("abc"));
        assert!(out.ends_with(&s[s.len() - 10..]));
        assert_eq!(head_tail("short", 200), "short");
    }
}
