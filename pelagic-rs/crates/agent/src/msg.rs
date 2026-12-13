//! The exact result texts the Python agent recorded, for the app's step executor, plus the pure decision helpers
//! for clicks, checkbox read-back, typing refusals and the guard.

use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

use crate::pyjson::{Dumps, dumps, fmt_g, py_str, py_str_or, take, truthy_opt};
use crate::step::TextFormat;

/// Words that look irreversible or cost money (buy, order, book, cancel a subscription, send, delete, post...). Each
/// of a control's names is tried on its own, so `^...$` means the whole name.
pub static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"(?ix)
    \b(
        # buying and paying
        buy | purchase | pay | checkout | check\s+out | donate | give\s+now | subscribe | redeem
      | order\s+now | rent\s+now | bid\s+now | book\s+(now|it)
      | (place|complete|finish|finali[sz]e) \s+ (\w+\s+){0,2}? (order|booking|reservation|bid|bet|trade)
      | (complete|finish|finali[sz]e) \s+ (\w+\s+){0,2}? payment
      | book \s+ (a|an|this|the|your|my) \s+ (\w+\s+)? (room|flight|trip|table|tickets?|stay|appointment|hotel|car)
      | reserve
      | start \s+ (\w+\s+){0,2}? (trial|membership|subscription)
        # cancelling and closing
      | (cancel|end|stop) \s+ (\w+\s+){0,2}? (subscription|membership)
      | cancel \s+ (\w+\s+){0,2}? (order|booking|reservation|plan|account)
      | (close|deactivate|terminate) \s+ (\w+\s+)? account | deactivate
        # deleting, sending, moving money
      | delete | erase | empty\s+(the\s+)?(trash|bin) | remove\s+account | send | post | publish | tweet | submit
      | confirm | transfer | withdraw | unsubscribe | authori[sz]e | approve
        # a few of the same in other languages
      | kaufen | bestellen | bezahlen | zahlungspflichtig | acheter | commander | payer | réserver
      | comprar | pagar | reservar | acquista | betalen | afrekenen
    )\b
      # a button that says only Order or Book, perhaps with a price
    | ^ \W* (order|book) (\W* [$€£¥] \s? [\d.,]+)? \W* $
    | 購入 | 支払 | 注文する | 购买 | 下单 | 支付
    ",
).unwrap());

pub fn is_sensitive(text: &str) -> bool {
    SENSITIVE.is_match(text)
}

/// What would receive a key press (pagejs::KEY_TARGET's reply).
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct KeyTarget {
    /// "field", "button" (anything pressed rather than typed into), "frame" (one that can't be looked into) or "page".
    pub kind: String,
    /// The field's or button's own words.
    pub label: String,
    /// The words on the button that Enter would press in this field's form ("" without one).
    pub submit: String,
    /// Every name of what the key would press: the button itself, or the submit button of the field's form.
    pub words: Vec<String>,
    /// It sends a form that pays or places an order (one on a checkout page, or with card fields).
    pub buys: bool,
    pub form: bool,
    /// The form sends its contents (method=post).
    pub post: bool,
    pub search: bool,
    /// A box for writing a message: several lines, or formatted text.
    pub composer: bool,
    /// The page, the element and what's in it, as one string: to see that nothing changed between question and answer.
    pub state: String,
}

pub fn key_target(raw: Option<&str>) -> Option<KeyTarget> {
    raw.and_then(|r| serde_json::from_str::<KeyTarget>(r).ok()).filter(|t| !t.kind.is_empty())
}

/// (is Enter, is Space, with Shift) for a key spec such as "Control+Enter".
fn key_parts(spec: &str) -> (bool, bool, bool) {
    let mut parts: Vec<String> = spec.split('+').map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).collect();
    let key = parts.pop().unwrap_or_default();
    (key == "enter" || key == "return", key == "space" || spec == " ", parts.iter().any(|m| m == "shift"))
}

/// Could this key press send or submit something? (Then the page is asked what would receive it.)
pub fn may_submit(spec: &str) -> bool {
    let (enter, space, _) = key_parts(spec);
    enter || space
}

/// Why the guard asks before `spec` goes to `target` (None: it needn't). `target` None: the page couldn't say.
pub fn key_risk(spec: &str, target: Option<&KeyTarget>) -> Option<String> {
    let (enter, space, shift) = key_parts(spec);
    if !enter && !space {
        return None;
    }
    let Some(t) = target else { return Some(format!("press {spec} (the page didn't say what has the keyboard)")) };
    let name = take(&t.label, 60);
    let risky = t.words.iter().find(|w| is_sensitive(w));
    match t.kind.as_str() {
        "frame" => Some(format!("press {spec} inside a frame Pelagic can't see into")),
        "button" => {
            let name = match risky {
                Some(word) if !is_sensitive(&t.label) => take(word, 60),
                _ => name,
            };
            (is_sensitive(&t.label) || risky.is_some() || t.buys).then(|| format!("press {spec} on \"{name}\""))
        }
        "field" if enter => {
            let named = || format!("press {spec} in \"{name}\"");
            if is_sensitive(&t.submit) {
                Some(format!("{} (its button says \"{}\")", named(), take(&t.submit, 60)))
            } else if t.buys {
                Some(format!("{} (this pays or places an order)", named()))
            } else if t.search {
                None // searching changes nothing
            } else if let Some(word) = risky {
                Some(format!("{} (its button says \"{}\")", named(), take(word, 60)))
            } else if t.composer {
                (!shift).then(|| format!("{} (this may send what is written there)", named())) // Shift+Enter: a new line
            } else if t.form && t.post {
                Some(format!("{} (this sends the form)", named()))
            } else {
                is_sensitive(&t.label).then(named)
            }
        }
        _ => None,
    }
}

pub const CHANGED_SINCE_ASKED: &str = "The page changed after the user was asked, so nothing was done. Look at the page \
    again before deciding what to do.";
pub const DECLINED_ENTER: &str = "The text was typed, but the user declined pressing the key that could send it. Ask \
    them how to proceed.";
pub const DECLINED_ACTION: &str = "The user declined this action. Try another approach or ask them.";
pub const DECLINED_CLICK: &str = "The user declined this click. Ask them how to proceed.";
pub const NO_PASSWORDS: &str = "I never type passwords. Use ask_user so the user can enter it themselves.";
pub const NO_CARDS: &str = "I never type card details. Use ask_user so the user can enter them.";
pub const DROPDOWN: &str = "That is a dropdown; use the select action instead.";
pub const CLICK_NO_RESPONSE: &str = "Could not click: the page did not respond.";
pub const TYPE_NO_RESPONSE: &str = "Typing failed: the page did not respond.";
pub const NO_RESPONSE: &str = "The page did not respond.";
pub const NOTHING_FOCUSED_TYPE: &str = "Nothing has the keyboard to type into. Click into the field first (by id, or by \
    x/y for an editor that has no id), then type again without an id.";
pub const NOTHING_FOCUSED_PASTE: &str = "Nothing has the keyboard to paste into. Click into the field first (by id, or \
    by x/y for an editor that has no id), then type again.";
pub const WENT_BACK: &str = "Went back.";
pub const WENT_FORWARD: &str = "Went forward.";
pub const OPENED_TAB: &str = "Opened a new tab.";
pub const CLOSED_TAB: &str = "Closed the tab.";
pub const SCROLL_FAILED: &str = "Scroll failed.";
pub const EXTRACT_FAILED: &str = "Could not read the page text.";
pub const NO_WATCHER: &str = "No watcher with that name.";

pub fn unknown_action(action: &str) -> String {
    format!("Unknown action '{action}'. Use one of the listed actions.")
}
pub fn no_match(label: &str) -> String {
    format!("No visible element matches \"{label}\". Pick an id from the list.")
}
pub fn navigating(url: &str) -> String {
    format!("Navigating to {url}")
}
pub fn searching(q: &str) -> String {
    format!("Searching for \u{201c}{q}\u{201d}")
}
pub fn waited(seconds: f64) -> String {
    format!("Waited {}s.", fmt_g(seconds))
}
pub fn pressed(key: &str) -> String {
    format!("Pressed {key}.")
}
/// `press_key` refused by the browser.
pub fn unsupported_key(key: &str) -> String {
    let last = key.split('+').next_back().unwrap_or("");
    let hint = if last.chars().count() > 1 {
        " press_key takes one key name (Enter, Tab, a, Control+A). To enter text use type {\"text\": \"...\"}: \
         without an id it types into the field that has the keyboard."
    } else {
        ""
    };
    format!("Unsupported key '{}'.{hint}", take(key, 40))
}
pub fn switched(index: usize) -> String {
    format!("Switched to tab {index}.")
}
/// `verb` is "Added" when the name matched an existing group, else "Grouped".
pub fn grouped(added: bool, count: usize, name: &str) -> String {
    format!("{} {count} tab(s) in group \u{201c}{}\u{201d}.", if added { "Added" } else { "Grouped" },
            if name.is_empty() { "unnamed" } else { name })
}
pub fn grouped_by_site(moved: usize) -> String {
    format!("Grouped tabs by site ({moved} tab(s) moved).")
}
pub fn no_group(raw_name: &str) -> String {
    format!("No group named \u{201c}{raw_name}\u{201d}.")
}
pub fn ungrouped(raw_name: &str) -> String {
    format!("Ungrouped \u{201c}{raw_name}\u{201d}.")
}
pub fn watch_failed(err: &str) -> String {
    format!("Could not start the watcher: {err}")
}
pub fn watch_started(name: &str, every: f64) -> String {
    format!("Watcher \u{201c}{name}\u{201d} started: it checks every {}s locally and will notify the user when its \
             condition is met. Call done now.", fmt_g(every))
}
pub fn watch_stopped(name: &str) -> String {
    format!("Stopped watcher \u{201c}{name}\u{201d}.")
}
/// The `watch` step was refused by the guard prompt.
pub const WATCH_DECLINED: &str = "the user declined repeating those steps";

/// SELECT_OPTION's JSON reply → (text, ok). ok results settle.
pub fn selected(raw: Option<&str>) -> (String, bool) {
    let info: Value = raw.and_then(|r| serde_json::from_str(r).ok())
        .unwrap_or_else(|| serde_json::json!({"ok": false, "err": NO_RESPONSE}));
    if truthy_opt(info.get("ok")) {
        (format!("Selected \u{201c}{}\u{201d}.", py_str_or(info.get("chosen"), "")), true)
    } else {
        (info.get("err").map(py_str).unwrap_or_else(|| "Select failed.".into()), false)
    }
}

/// SCROLL's reply → Ok(text) (instant, ok) or Err(SCROLL_FAILED).
pub fn scrolled(up: bool, raw: Option<&str>) -> Result<String, String> {
    let info: Value = raw.and_then(|r| serde_json::from_str(r).ok()).ok_or(SCROLL_FAILED.to_string())?;
    match (info.get("y"), info.get("max")) {
        (Some(y), Some(m)) => Ok(format!("Scrolled {}; now at {}px of {}px.", if up { "up" } else { "down" },
                                         py_str(y), py_str(m))),
        _ => Err(SCROLL_FAILED.into()),
    }
}

/// FULL_TEXT's reply → Ok("Page text:\nSource: ...") (instant, ok) or Err(EXTRACT_FAILED).
pub fn extracted(raw: Option<&str>, tab_url: &str) -> Result<String, String> {
    let info: Value = raw.and_then(|r| serde_json::from_str(r).ok()).ok_or(EXTRACT_FAILED.to_string())?;
    let text = info.get("text").ok_or(EXTRACT_FAILED.to_string())?;
    let url = info.get("url").map(py_str).unwrap_or_else(|| tab_url.to_string());
    Ok(format!("Page text:\nSource: {} ({url})\n{}", py_str_or(info.get("title"), ""), py_str(text)))
}

/// Parsed PREPARE_CLICK / PREPARE_COORDINATE_CLICK reply.
#[derive(Debug, Clone, PartialEq)]
pub struct ClickInfo {
    pub x: f64,
    pub y: f64,
    /// The point hits the element: send a real (native) click; otherwise run FALLBACK_CLICK.
    pub good: bool,
    pub label: String,
    pub kind: String,
    pub checkable: bool,
    /// Checked state before the click (true/false/"mixed"/null).
    pub before: Value,
    /// Every name of what is there to be clicked: a page can keep them apart from the label.
    pub words: Vec<String>,
    /// The click sends a form that pays or places an order, or goes into a payment frame.
    pub buys: bool,
}

/// Why the guard asks before this click, and what to call it in the question (None: it needn't).
pub fn click_risk(info: &ClickInfo) -> Option<(&'static str, String)> {
    let names = || std::iter::once(&info.label).chain(&info.words);
    let quoted = |name: &String| format!("\"{}\"", take(name, 80));
    if let Some(word) = names().find(|w| is_sensitive(w)) {
        return Some(("This looks like an irreversible action.", quoted(word)));
    }
    info.buys.then(|| {
        let what = match names().find(|w| !w.is_empty()) {
            Some(name) => quoted(name),
            None if info.kind.starts_with("iframe") => "inside a frame Pelagic can't see into".to_string(),
            None => "this button".to_string(),
        };
        ("This looks like it pays or places an order.", what)
    })
}

/// PREPARE_CLICK reply → Ok(info) or Err(result text, a failure).
pub fn click_info(raw: Option<&str>) -> Result<ClickInfo, String> {
    let info: Value = raw.and_then(|r| serde_json::from_str(r).ok()).ok_or(CLICK_NO_RESPONSE.to_string())?;
    if !truthy_opt(info.get("ok")) {
        return Err(info.get("err").map(py_str).unwrap_or_else(|| "Click failed.".into()));
    }
    let num = |k: &str| info.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
    Ok(ClickInfo { x: num("x"), y: num("y"), good: truthy_opt(info.get("good")),
                   label: info.get("label").map(py_str).unwrap_or_default(),
                   kind: info.get("kind").map(py_str).unwrap_or_default(),
                   checkable: truthy_opt(info.get("checkable")),
                   before: info.get("before").cloned().unwrap_or(Value::Null),
                   words: info.get("words").and_then(Value::as_array)
                       .map(|list| list.iter().filter_map(|w| w.as_str().map(str::to_string)).collect())
                       .unwrap_or_default(),
                   buys: truthy_opt(info.get("buys")) })
}

/// What the click step does after PREPARE_CLICK, given the guard's answer for a sensitive label.
/// Err(text) is a failed result; Ok(text) is the "Clicked ..." text to report once the click is done.
/// `element`: Some(id) for an id click, None for a coordinate click.
pub fn click_text(info: &ClickInfo, element: Option<i64>) -> Result<String, String> {
    if info.kind.starts_with("select") {
        return Err(DROPDOWN.into());
    }
    let description = match element {
        Some(i) => format!("[{i}]"),
        None => format!("({}, {})", fmt_g(info.x), fmt_g(info.y)),
    };
    Ok(format!("Clicked {description} \"{}\".", take(&info.label, 60)))
}

/// After clicking a checkbox/radio/switch: run CHECK_STATE (250 ms after the click on the first read) and pass
/// its reply here.
#[derive(Debug, Clone, PartialEq)]
pub enum Toggle {
    /// Report this text (settle).
    Finish(String),
    /// Read CHECK_STATE again after `delay_ms`, with `reads = 1`.
    ReadAgain { delay_ms: u64 },
    /// Run TOGGLE_LAST, then read again after `delay_ms` with `reads = 1` and `retry = false`.
    ToggleAndRead { delay_ms: u64 },
}

fn state_word(v: &Value) -> String {
    match v {
        Value::Bool(true) => "checked".into(),
        Value::Bool(false) => "unchecked".into(),
        Value::String(s) if s == "mixed" => "partly checked".into(),
        other => py_str(other),
    }
}

/// `retry` starts as `info.good`; `reads` starts at 0.
pub fn toggle_outcome(text: &str, before: &Value, raw: Option<&str>, retry: bool, reads: u32) -> Toggle {
    let st: Value = raw.filter(|r| !r.is_empty()).and_then(|r| serde_json::from_str(r).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if !truthy_opt(st.get("ok")) {
        return Toggle::Finish(text.to_string());
    }
    let state = st.get("state").cloned().unwrap_or(Value::Null);
    if &state != before {
        return Toggle::Finish(format!("{text} It is now {} (was {}). The click worked; don't click it again unless \
                                       you want to change it back.", state_word(&state), state_word(before)));
    }
    if truthy_opt(st.get("radio")) && state == Value::Bool(true) {
        return Toggle::Finish(format!("{text} It is selected. The click worked."));
    }
    if reads == 0 {
        return Toggle::ReadAgain { delay_ms: 400 };
    }
    if retry {
        return Toggle::ToggleAndRead { delay_ms: 350 };
    }
    Toggle::Finish(format!("{text} It is still {}: the page did not accept the change. Look at the page (it may need \
                            something else first, or show an error) before trying again.", state_word(&state)))
}

/// TYPE_TEXT / ELEMENT_RECT / FOCUS_CLEAR failure reply → result text.
pub fn type_failure(raw: Option<&str>) -> String {
    let info: Option<Value> = raw.and_then(|r| serde_json::from_str(r).ok());
    match info {
        Some(i) if i.get("err").and_then(|e| e.as_str()) == Some("password") => NO_PASSWORDS.into(),
        Some(i) => i.get("err").map(py_str).unwrap_or_else(|| TYPE_NO_RESPONSE.into()),
        None => TYPE_NO_RESPONSE.into(),
    }
}

/// FOCUS_CLEAR failure before a formatted paste.
pub fn paste_focus_failure(raw: Option<&str>) -> String {
    let info: Option<Value> = raw.and_then(|r| serde_json::from_str(r).ok());
    match info {
        Some(i) if i.get("err").and_then(|e| e.as_str()) == Some("password") => NO_PASSWORDS.into(),
        Some(i) => i.get("err").map(py_str).unwrap_or_else(|| NO_RESPONSE.into()),
        None => NO_RESPONSE.into(),
    }
}

/// The focused field (FOCUSED_FIELD from the frame that has focus and a field; None when nothing has the keyboard)
/// → Some(refusal text) when it must not be typed into. `paste` picks the "nothing focused" wording.
pub fn focused_refusal(field: Option<&Value>, paste: bool) -> Option<String> {
    match field {
        None => Some(if paste { NOTHING_FOCUSED_PASTE } else { NOTHING_FOCUSED_TYPE }.into()),
        Some(f) if truthy_opt(f.get("secret")) => Some(NO_PASSWORDS.into()),
        Some(f) if truthy_opt(f.get("card")) => Some(NO_CARDS.into()),
        _ => None,
    }
}

fn field_label(field: &Value) -> String {
    field.get("label").filter(|v| crate::pyjson::truthy(v)).map(py_str).unwrap_or_else(|| "field".into())
}

pub fn typed(id: i64, submit: bool) -> String {
    format!("Typed into [{id}]{}", if submit { " and pressed Enter." } else { "." })
}

pub fn typed_focused(text: &str, field: &Value, submit: bool) -> String {
    format!("Typed {} characters into the focused field \u{201c}{}\u{201d}{}", text.chars().count(), field_label(field),
            if submit { " and pressed Enter." } else { "." })
}

/// PASTE_HTML reply → Ok(text) or Err(text). `plain_len` is the length of the plain-text version.
pub fn pasted(raw: Option<&str>, plain_len: usize, format: TextFormat, field: &Value) -> Result<String, String> {
    let res: Value = raw.and_then(|r| serde_json::from_str(r).ok())
        .unwrap_or_else(|| serde_json::json!({"ok": false, "err": NO_RESPONSE}));
    if !truthy_opt(res.get("ok")) {
        return Err(res.get("err").filter(|v| crate::pyjson::truthy(v)).map(py_str)
            .unwrap_or_else(|| "Pasting failed.".into()));
    }
    let kind = if res.get("how").and_then(|h| h.as_str()) == Some("text") {
        "as plain text (the field has no formatting)".to_string()
    } else {
        format!("with {} formatting", format.as_str())
    };
    Ok(format!("Pasted {plain_len} characters {kind} into \u{201c}{}\u{201d}. Look at the page to check it.",
               field_label(field)))
}

/// Watch steps whose arguments look irreversible (as `_do_watch` lists them for the guard prompt).
pub fn sensitive_watch_steps(steps: Option<&Value>) -> Vec<Value> {
    let Some(Value::Array(list)) = steps else { return vec![] };
    list.iter().take(12).filter_map(|s| {
        let obj = s.as_object()?;
        let action = obj.get("action")?.as_str()?.to_lowercase();
        let args = obj.get("args").and_then(|a| a.as_object()).cloned().unwrap_or_default();
        let args = Value::Object(args);
        is_sensitive(&dumps(&args, Dumps::PY)).then(|| serde_json::json!({"action": action, "args": args}))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sensitive_words() {
        for s in ["Buy now", "Place order", "check out", "Send", "DELETE account", "Post", "Confirm purchase"] {
            assert!(is_sensitive(s), "{s}");
        }
        for s in ["canvas", "Next", "Sender info", "Posting guidelines", "Search"] {
            assert!(!is_sensitive(s), "{s}");
        }
    }

    #[test]
    fn words_that_order_book_or_cancel() {
        for s in ["Place your order", "PLACE YOUR ORDER", "Complete my order", "Finalise booking", "Book now",
                  "Book this room", "Book", "Reserve a table", "Cancel subscription", "Cancel Prime membership",
                  "End membership", "Cancel my order", "Close account", "Start your free trial", "Place bid", "Order",
                  "Order \u{b7} $12.99", "Jetzt kaufen", "Zahlungspflichtig bestellen", "Payer maintenant",
                  "Comprar ya", "今すぐ購入"] {
            assert!(is_sensitive(s), "{s}");
        }
        for s in ["Add to cart", "Cancel", "Close", "Order history", "Your orders", "Sort order", "Track your order",
                  "Bookmark this page", "Books", "Payment methods", "Start shopping", "Deleted items",
                  "All rights reserved"] {
            assert!(!is_sensitive(s), "{s}");
        }
    }

    #[test]
    fn every_name_of_a_control_counts() {
        let click = |label: &str, words: &[&str], buys: bool| {
            click_info(Some(&json!({"ok": true, "label": label, "words": words, "buys": buys}).to_string())).unwrap()
        };
        // Amazon's button: nothing on the element itself, the words in another one
        let (why, what) = click_risk(&click("", &["Place your order"], false)).unwrap();
        assert_eq!((why, what.as_str()), ("This looks like an irreversible action.", "\"Place your order\""));
        assert_eq!(click_risk(&click("Continue", &["Continue", "Buy now"], false)).unwrap().1, "\"Buy now\"");
        // a checkout form's own submit, whatever it says
        let (why, what) = click_risk(&click("Weiter", &["Weiter"], true)).unwrap();
        assert_eq!((why, what.as_str()), ("This looks like it pays or places an order.", "\"Weiter\""));
        assert_eq!(click_risk(&click("", &[], true)).unwrap().1, "this button");
        let frame = ClickInfo { kind: "iframe".into(), ..click("", &[], true) };
        assert_eq!(click_risk(&frame).unwrap().1, "inside a frame Pelagic can't see into");
        assert_eq!(click_risk(&click("Add to cart", &["Add to cart"], false)), None);
    }

    #[test]
    fn keys_that_could_send_something() {
        let field = |f: fn(&mut KeyTarget)| {
            let mut t = KeyTarget { kind: "field".into(), label: "Name".into(), ..Default::default() };
            f(&mut t);
            t
        };
        assert!(may_submit("Enter") && may_submit("Control+Enter") && may_submit("space"));
        assert!(!may_submit("Tab") && !may_submit("a") && !may_submit("Control+A"));
        assert_eq!(key_risk("Enter", Some(&field(|_| {}))), None, "a plain field with no form");
        assert!(key_risk("Enter", Some(&field(|t| { t.form = true; t.post = true; }))).unwrap().contains("sends the form"));
        assert!(key_risk("Enter", Some(&field(|t| t.submit = "Place order".into()))).unwrap().contains("Place order"));
        assert_eq!(key_risk("Enter", Some(&field(|t| { t.search = true; t.composer = true; }))), None, "a search box");
        assert!(key_risk("Enter", Some(&field(|t| t.composer = true))).is_some(), "a message box");
        assert!(key_risk("Control+Enter", Some(&field(|t| t.composer = true))).is_some());
        assert_eq!(key_risk("Shift+Enter", Some(&field(|t| t.composer = true))), None, "a new line");
        assert_eq!(key_risk("Space", Some(&field(|t| t.composer = true))), None, "a space is typed");
        let button = |label: &str| KeyTarget { kind: "button".into(), label: label.into(), ..Default::default() };
        assert!(key_risk("Space", Some(&button("Delete account"))).is_some());
        assert_eq!(key_risk("Enter", Some(&button("Next"))), None);
        let amazon = KeyTarget { words: vec!["Place your order".into()], ..button("placeYourOrder1") };
        assert_eq!(key_risk("Enter", Some(&amazon)).unwrap(), "press Enter on \"Place your order\"");
        assert!(key_risk("Space", Some(&KeyTarget { buys: true, ..button("Weiter") })).is_some());
        assert!(key_risk("Enter", Some(&field(|t| { t.form = true; t.buys = true; }))).unwrap().contains("places an order"));
        assert!(key_risk("Enter", Some(&field(|t| t.words = vec!["Book now".into()]))).unwrap().contains("Book now"));
        assert_eq!(key_risk("Enter", Some(&field(|t| { t.search = true; t.words = vec!["Submit search".into()]; }))), None);
        assert!(key_risk("Enter", Some(&KeyTarget { kind: "frame".into(), ..Default::default() })).is_some());
        assert_eq!(key_risk("Enter", Some(&KeyTarget { kind: "page".into(), ..Default::default() })), None);
        assert!(key_risk("Enter", None).is_some(), "unknown: ask");
        assert_eq!(key_target(Some(r#"{"kind":"button","label":"Go","state":"s"}"#)).unwrap().label, "Go");
        assert_eq!(key_target(Some("{}")), None);
    }

    #[test]
    fn toggle_flow() {
        let t = "Clicked [2] \"Agree\".";
        let before = json!(false);
        match toggle_outcome(t, &before, Some(r#"{"ok":true,"state":true}"#), true, 0) {
            Toggle::Finish(s) => assert!(s.contains("It is now checked (was unchecked)")),
            o => panic!("{o:?}"),
        }
        assert_eq!(toggle_outcome(t, &before, Some(r#"{"ok":true,"state":false}"#), true, 0),
                   Toggle::ReadAgain { delay_ms: 400 });
        assert_eq!(toggle_outcome(t, &before, Some(r#"{"ok":true,"state":false}"#), true, 1),
                   Toggle::ToggleAndRead { delay_ms: 350 });
        match toggle_outcome(t, &before, Some(r#"{"ok":true,"state":false}"#), false, 1) {
            Toggle::Finish(s) => assert!(s.contains("It is still unchecked")),
            o => panic!("{o:?}"),
        }
        assert_eq!(toggle_outcome(t, &before, None, true, 0), Toggle::Finish(t.into()));
        match toggle_outcome(t, &json!(true), Some(r#"{"ok":true,"state":true,"radio":true}"#), true, 0) {
            Toggle::Finish(s) => assert!(s.ends_with("It is selected. The click worked.")),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn click_and_typing_texts() {
        let info = click_info(Some(r#"{"ok":true,"x":200,"y":200.5,"good":true,"kind":"canvas","label":"canvas"}"#))
            .unwrap();
        assert_eq!(click_text(&info, None).unwrap(), "Clicked (200, 200.5) \"canvas\".");
        assert_eq!(click_text(&info, Some(4)).unwrap(), "Clicked [4] \"canvas\".");
        let sel = ClickInfo { kind: "select".into(), ..info };
        assert_eq!(click_text(&sel, Some(1)), Err(DROPDOWN.into()));
        assert_eq!(click_info(Some(r#"{"ok":false,"err":"gone"}"#)), Err("gone".into()));
        assert_eq!(click_info(None), Err(CLICK_NO_RESPONSE.into()));
        assert_eq!(type_failure(Some(r#"{"ok":false,"err":"password"}"#)), NO_PASSWORDS);
        assert_eq!(focused_refusal(Some(&json!({"card": true})), false), Some(NO_CARDS.into()));
        assert_eq!(focused_refusal(Some(&json!({"secret": true})), true), Some(NO_PASSWORDS.into()));
        assert!(focused_refusal(None, false).unwrap().starts_with("Nothing has the keyboard to type"));
        assert_eq!(focused_refusal(Some(&json!({"label": "Body"})), false), None);
        assert_eq!(typed_focused("héllo", &json!({"label": ""}), true),
                   "Typed 5 characters into the focused field \u{201c}field\u{201d} and pressed Enter.");
        assert_eq!(unsupported_key("hello world"), "Unsupported key 'hello world'. press_key takes one key name \
            (Enter, Tab, a, Control+A). To enter text use type {\"text\": \"...\"}: without an id it types into the \
            field that has the keyboard.");
        assert_eq!(unsupported_key("Control+Q"), "Unsupported key 'Control+Q'.");
        assert_eq!(selected(Some(r#"{"ok":true,"chosen":"Two"}"#)), ("Selected \u{201c}Two\u{201d}.".into(), true));
        assert_eq!(scrolled(false, Some(r#"{"y":600,"max":2000}"#)).unwrap(), "Scrolled down; now at 600px of 2000px.");
        assert_eq!(extracted(Some(r#"{"title":"T","url":"https://u.test","text":"body"}"#), "").unwrap(),
                   "Page text:\nSource: T (https://u.test)\nbody");
        assert_eq!(waited(2.0), "Waited 2s.");
        assert_eq!(watch_started("Price", 300.0).split(':').next().unwrap(), "Watcher \u{201c}Price\u{201d} started");
    }

    #[test]
    fn watch_steps_checked() {
        let steps = json!([{"action": "click", "args": {"target": "Refresh"}},
                           {"action": "Click", "args": {"target": "Buy now"}}]);
        assert_eq!(sensitive_watch_steps(Some(&steps)), vec![json!({"action": "click", "args": {"target": "Buy now"}})]);
    }
}
