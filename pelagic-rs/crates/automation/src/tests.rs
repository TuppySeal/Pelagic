use std::collections::HashMap;

use serde_json::{Value, json};

use crate::util::{fmt_g, py_json, sha1_hex};
use crate::*;

fn cond(v: Value) -> Condition {
    normalize_condition(&v).unwrap().unwrap()
}

fn snap() -> Snapshot {
    serde_json::from_value(json!({
        "url": "https://x.test/p", "title": "Deal", "text": "Console\nPrice: $1,249.99 today\nStatus: Out of stock",
        "items": [{"text": "Add to cart", "tag": "button"}]
    }))
    .unwrap()
}

fn met(c: Value, s: &Snapshot) -> bool {
    cond(c).check(s, &mut HashMap::new()).0
}

const T0: f64 = 1_700_000_000.0;

// ---------------------------------------------------------------- ported from tests/automation_test.py

#[test]
fn text_condition() {
    assert!(met(json!({"type": "text", "value": "out of stock"}), &snap()));
}

#[test]
fn gone_condition() {
    assert!(met(json!({"type": "gone", "value": "in stock"}), &snap()));
}

#[test]
fn number_below_with_comma_and_decimals() {
    assert!(met(json!({"type": "number", "op": "<", "num": 1300, "near": "Price"}), &snap()));
}

#[test]
fn number_above_fails() {
    assert!(!met(json!({"type": "number", "op": ">", "num": 1300, "near": "Price"}), &snap()));
}

#[test]
fn element_condition() {
    assert!(met(json!({"type": "element", "value": "add to cart"}), &snap()));
}

#[test]
fn change_detection() {
    let c = cond(json!({"type": "changed"}));
    let mut st = HashMap::new();
    let first = c.check(&snap(), &mut st);
    let same = c.check(&snap(), &mut st);
    let mut other = snap();
    other.text = "different".into();
    let changed = c.check(&other, &mut st);
    assert_eq!((first.0, same.0, changed.0), (false, false, true));
    assert_eq!(first.1, "baseline recorded");
    assert_eq!(same.1, "no change");
    assert_eq!(changed.1, "the page changed");
}

#[test]
fn all_any_combine() {
    let s = snap();
    assert!(!met(json!({"all": [{"type": "text", "value": "console"}, {"type": "text", "value": "nope"}]}), &s));
    assert!(met(json!({"any": [{"type": "text", "value": "console"}, {"type": "text", "value": "nope"}]}), &s));
}

#[test]
fn rejects_bad_conditions() {
    for bad in [json!({"type": "bogus"}), json!({"type": "number", "op": "~", "num": 1}), json!({"type": "text"})] {
        assert!(normalize_condition(&bad).is_err(), "{bad}");
    }
}

#[test]
fn watcher_refuses_non_http_urls() {
    assert!(new_spec(&NewSpec::new("x", "file:///etc/passwd", 60.0)).is_err());
}

#[test]
fn ai_watcher_interval_floor() {
    let mut a = NewSpec::new("x", "https://a.test", 3.0);
    a.source = "ai".into();
    assert_eq!(new_spec(&a).unwrap_err(), "'every' must be at least 15 seconds");
}

#[test]
fn watcher_steps_are_whitelisted() {
    let mut a = NewSpec::new("x", "https://a.test", 60.0);
    a.steps = vec![json!({"action": "extract"})];
    assert_eq!(new_spec(&a).unwrap_err(), "step 'extract' is not allowed in a watcher");
}

// ---------------------------------------------------------------- conditions

#[test]
fn normalize_forms() {
    for falsy in [Value::Null, json!(""), json!({}), json!([]), json!(false), json!(0)] {
        assert_eq!(normalize_condition(&falsy).unwrap(), None);
    }
    assert_eq!(cond(json!("in stock")).to_value(), json!({"type": "text", "value": "in stock"}));
    assert_eq!(cond(json!({"type": "Price", "op": ">=", "value": "50", "near": "Total"})).to_value(),
               json!({"type": "number", "num": 50.0, "op": ">=", "near": "Total"}));
    assert_eq!(cond(json!({"type": "missing", "value": "  Sold out "})).to_value(),
               json!({"type": "gone", "value": "Sold out"}));
    assert_eq!(cond(json!({"type": "button", "value": "Buy"})).to_value(), json!({"type": "element", "value": "Buy"}));
    assert_eq!(cond(json!({"type": "change"})).to_value(), json!({"type": "changed"}));
    assert!(normalize_condition(&json!([1])).is_err());
    assert!(normalize_condition(&json!({"type": "number", "num": "abc"})).is_err());
    assert!(normalize_condition(&json!({"type": "text", "value": "(", "regex": true})).is_err());
    let long = "x".repeat(300);
    if let Condition::Leaf(l) = cond(json!({"value": long, "near": "n".repeat(100)})) {
        assert_eq!(l.value.len(), 200);
        assert_eq!(l.near.unwrap().len(), 80);
    } else {
        panic!()
    }
    // all/any keep at most six sub-conditions and drop empty ones
    let many: Vec<Value> = (0..8).map(|i| json!(format!("t{i}"))).collect();
    assert!(matches!(cond(json!({"any": many})), Condition::Any(v) if v.len() == 6));
    assert!(matches!(cond(json!({"all": ["a", null, ""]})), Condition::All(v) if v.len() == 1));
    let err = normalize_condition(&json!({"type": "nope"})).unwrap_err();
    assert_eq!(err, "unknown condition type 'nope' (use text, gone, changed, number, element, url, title)");
}

#[test]
fn describe_conditions() {
    assert_eq!(describe_condition(None), "(repeat only)");
    let d = |v: Value| cond(v).describe();
    assert_eq!(d(json!("IN STOCK")), "page shows “IN STOCK”");
    assert_eq!(d(json!({"type": "gone", "value": "x"})), "“x” disappears");
    assert_eq!(d(json!({"type": "changed", "near": "Price"})), "page changes near “Price”");
    assert_eq!(d(json!({"type": "number", "op": "<", "num": 50, "near": "Price"})), "number near “Price” < 50");
    assert_eq!(d(json!({"type": "number", "num": 1249.5})), "number < 1249.5");
    assert_eq!(d(json!({"type": "element", "value": "Buy"})), "a “Buy” control appears");
    assert_eq!(d(json!({"type": "url", "value": "/done"})), "url contains “/done”");
    assert_eq!(d(json!({"type": "title", "value": "Done"})), "title contains “Done”");
    assert_eq!(d(json!({"all": ["a", "b"]})), "page shows “a” AND page shows “b”");
    assert_eq!(d(json!({"any": ["a", "b"]})), "page shows “a” OR page shows “b”");
}

#[test]
fn url_title_regex_and_reasons() {
    let s = snap();
    assert!(met(json!({"type": "url", "value": "X.TEST/p"}), &s));
    assert!(!met(json!({"type": "title", "value": "nope"}), &s));
    assert!(met(json!({"type": "text", "value": r"\$1,2\d\d", "regex": true}), &s));
    assert!(!met(json!({"type": "text", "value": r"^status", "regex": true}), &s));
    let (_, r) = cond(json!({"type": "number", "op": "<", "num": 1300, "near": "price"})).check(&s, &mut HashMap::new());
    assert_eq!(r, "price is 1249.99");
    let (_, r) = cond(json!({"type": "number", "op": "<", "num": 5, "near": "nothing"})).check(&s, &mut HashMap::new());
    assert_eq!(r, "number not found");
    let (m, r) = cond(json!({"any": ["Console", "nope"]})).check(&s, &mut HashMap::new());
    assert!(m);
    assert_eq!(r, "found “Console”");
    let (m, r) = cond(json!({"all": ["zzz"]})).check(&s, &mut HashMap::new());
    assert!(!m);
    assert_eq!(r, "not met");
    // placeholder counts for element conditions
    let mut s2 = Snapshot::new("https://a.test", "", "");
    s2.items.push(Element { placeholder: "Your name".into(), ..Element::default() });
    assert!(met(json!({"type": "element", "value": "your name"}), &s2));
}

#[test]
fn numbers_near_rules() {
    assert_eq!(numbers_near("abc123 then 45", None), vec![45.0]);
    assert_eq!(numbers_near("v1.5 and 7", None), vec![7.0]);
    assert_eq!(numbers_near("Cost €12.50", None), vec![12.5]);
    assert_eq!(numbers_near("Price: 10. Later price 20", Some("PRICE")), vec![10.0, 20.0]);
    assert_eq!(numbers_near("1,234,567.8 units", None), vec![1234567.8]);
    let far = format!("Price {} 9", "x ".repeat(60));
    assert!(numbers_near(&far, Some("Price")).is_empty());
    assert!(numbers_near("nothing here", None).is_empty());
}

#[test]
fn changed_near_region() {
    let c = cond(json!({"type": "changed", "near": "Price"}));
    let mut st = HashMap::new();
    let a = Snapshot::new("", "", "Header 1\nPrice: 10");
    let b = Snapshot::new("", "", "Header 2\nPrice:   10");
    let d = Snapshot::new("", "", "Header 2\nPrice: 11");
    assert!(!c.check(&a, &mut st).0);
    assert!(!c.check(&b, &mut st).0, "outside the region and whitespace do not count");
    assert!(c.check(&d, &mut st).0);
}

#[test]
fn snapshot_from_scripts() {
    let s = Snapshot::from_scripts(r#"{"url":"https://a.test","title":"T","text":"hi"}"#,
                                   r#"{"items":[{"text":"Go","tag":"button","id":3},{"text":null}]}"#)
        .unwrap();
    assert_eq!(s.items.len(), 2);
    assert_eq!(s.items[0].text, "Go");
    assert!(Snapshot::from_scripts("not json", "{}").is_none());
    assert!(Snapshot::from_scripts(r#"{"text":"x"}"#, "garbage").unwrap().items.is_empty());
}

// ---------------------------------------------------------------- spec

#[test]
fn new_spec_normalises() {
    let mut a = NewSpec::new("  Stock  ", " https://s.test/x ", 30.0);
    a.condition = json!("IN STOCK");
    a.then = vec!["bogus".into(), "beep".into(), "agent".into()];
    a.max_runs = 999_999;
    a.steps = vec![json!({"action": "Click", "args": {"target": "Refresh"}})];
    let s = new_spec_at(&a, T0).unwrap();
    assert_eq!(s.name, "Stock");
    assert_eq!(s.url, "https://s.test/x");
    assert_eq!(s.then, vec![Then::Beep], "agent without a task is dropped");
    assert_eq!(s.max_runs, 20000);
    assert_eq!(s.until, None);
    assert_eq!(s.steps[0].action, "click");
    assert!(s.id.starts_with('w') && s.id.len() == 12, "{}", s.id);
    assert_eq!(new_spec_at(&NewSpec::new("", "https://a.test", 5.0), T0).unwrap().name, "Watcher");
    assert_eq!(new_spec_at(&NewSpec::new("x", "https://a.test", 5.0), T0).unwrap().then, vec![Then::Notify]);
    assert!(new_spec_at(&NewSpec::new("x", "https://a.test", 4.9), T0).is_err());
    assert!(new_spec_at(&NewSpec::new("x", "https://a.test", f64::NAN), T0).is_err());
    let mut bad = NewSpec::new("x", "https://a.test", 60.0);
    bad.steps = vec![json!({"args": {}})];
    assert_eq!(new_spec_at(&bad, T0).unwrap_err(), "each step needs an 'action'");
    let mut hours = NewSpec::new("x", "https://a.test", 60.0);
    hours.until_hours = Some(2.0);
    assert_eq!(new_spec_at(&hours, T0).unwrap().until, Some(T0 + 7200.0));
}

#[test]
fn agent_args() {
    let a = NewSpec::from_agent_args(&json!({"name": "Stock check", "every": "15", "url": "https://s.test/stock",
        "when": {"type": "text", "value": "IN STOCK"}, "then": ["notify"]}), "https://cur.test").unwrap();
    let s = new_spec_at(&a, T0).unwrap();
    assert_eq!((s.source.as_str(), s.every, s.until), ("ai", 15.0, Some(T0 + 24.0 * 3600.0)));
    assert!(s.reload);
    let b = NewSpec::from_agent_args(&json!({"condition": "x", "steps": [{"action": "reload"}],
        "then": ["agent"], "task": "buy it"}), "https://cur.test").unwrap();
    let s = new_spec_at(&b, T0).unwrap();
    assert_eq!((s.name.as_str(), s.url.as_str(), s.every), ("AI watcher", "https://cur.test", 60.0));
    assert!(!s.reload);
    assert_eq!(s.then, vec![Then::Agent]);
    assert!(NewSpec::from_agent_args(&json!({"every": "soon"}), "").is_err());
}

#[test]
fn describe_spec_text() {
    let mut a = NewSpec::new("Stock", "https://s.test/x", 30.0);
    a.condition = json!({"type": "number", "op": "<", "num": 50, "near": "Price"});
    a.steps = vec![json!({"action": "click", "args": {"target": "Refresh", "id": 2}})];
    a.then = vec!["notify".into(), "ask_ai".into(), "agent".into()];
    a.ask = "Should I buy?".into();
    a.task = "Buy one".into();
    let s = new_spec_at(&a, T0).unwrap();
    assert_eq!(describe_spec(&s), "“Stock”: every 30s on https://s.test/x\n  when: number near “Price” < 50\n  \
        then: notify, ask_ai, agent\n  each time first: click {\"id\": 2, \"target\": \"Refresh\"}\n  \
        AI question: Should I buy?\n  AI task: Buy one");
    let plain = new_spec_at(&NewSpec::new("P", "https://a.test", 90.5), T0).unwrap();
    assert_eq!(describe_spec(&plain), "“P”: every 90.5s on https://a.test\n  when: (repeat only)\n  then: notify");
}

#[test]
fn python_json_round_trip() {
    // exactly what Python's Store writes for a watcher (plus an unknown key)
    let py = json!({"id": "w12345678942", "name": "Price", "url": "https://s.test/price", "every": 60.0,
        "condition": {"type": "number", "num": 50.0, "op": "<", "near": "Price"},
        "steps": [{"action": "click", "args": {"target": "Refresh"}}], "then": ["notify", "ask_ai"],
        "ask": "Buy?", "task": "", "repeat": false, "reload": false, "source": "user", "max_runs": 2000,
        "created": 1700000000.5, "until": 1700086400.5, "custom": [1], "_enabled": true});
    let s = WatchSpec::from_value(&py).unwrap();
    let mut back = s.to_value();
    back.as_object_mut().unwrap().insert("_enabled".into(), true.into());
    assert_eq!(back, py);
    // older/hand-written entries: missing then -> notify, missing reload -> true
    let min = WatchSpec::from_value(&json!({"id": "w1", "name": "n", "url": "https://a", "every": 30})).unwrap();
    assert_eq!((min.then.clone(), min.reload, min.max_runs), (vec![Then::Notify], true, 2000));
    assert!(WatchSpec::from_value(&json!({"name": "n", "url": "https://a", "every": 30})).is_err());
}

// ---------------------------------------------------------------- steps

#[test]
fn steps_from_raw() {
    let st = |v: Value| Step::from_raw(&serde_json::from_value::<RawStep>(v).unwrap());
    assert_eq!(st(json!({"action": "wait", "args": {"seconds": 500}})), Step::Wait { seconds: 60.0 });
    assert_eq!(st(json!({"action": "wait", "args": {"seconds": "x"}})), Step::Wait { seconds: 2.0 });
    assert_eq!(st(json!({"action": "wait"})), Step::Wait { seconds: 2.0 });
    assert_eq!(st(json!({"action": "scroll", "args": {"direction": "UP", "pages": 0}})),
               Step::Scroll { up: true, pages: 0.1 });
    assert_eq!(st(json!({"action": "click", "args": {"id": "3"}})), Step::Click { target: Target::Id(3) });
    assert_eq!(st(json!({"action": "click", "args": {"label": "Go"}})),
               Step::Click { target: Target::Label("Go".into()) });
    assert_eq!(st(json!({"action": "click", "args": {"id": "x"}})), Step::Invalid { message: "bad element id".into() });
    assert_eq!(st(json!({"action": "click"})), Step::Invalid { message: "needs a target label".into() });
    assert_eq!(st(json!({"action": "type", "args": {"target": "Name", "text": "Ada", "submit": "true"}})),
               Step::Type { target: Target::Label("Name".into()), text: "Ada".into(), submit: true });
    assert_eq!(st(json!({"action": "type", "args": {"target": "Name", "submit": 0}})),
               Step::Type { target: Target::Label("Name".into()), text: "".into(), submit: false });
    assert_eq!(st(json!({"action": "navigate"})), Step::Invalid { message: "navigate needs a URL".into() });
    assert_eq!(st(json!({"action": "search", "args": {"query": " cats "}})), Step::Search { query: "cats".into() });
    assert_eq!(st(json!({"action": "extract"})), Step::Invalid { message: "I can't do “extract”.".into() });
    assert!(Step::Reload.settles() && !Step::Wait { seconds: 1.0 }.settles());
}

// ---------------------------------------------------------------- scheduling

fn make(w: &mut Watches, cond: Value, repeat: bool, reload: bool) -> WatchId {
    let mut a = NewSpec::new("Stock", "https://s.test/stock", 10.0);
    a.condition = cond;
    a.repeat = repeat;
    a.reload = reload;
    a.then = vec!["notify".into(), "ask_ai".into()];
    a.ask = "Should I buy?".into();
    let spec = new_spec_at(&a, T0).unwrap();
    w.create(spec, T0, true).unwrap()
}

fn run(w: &mut Watches, id: &str, now: f64, text: &str) -> Outcome {
    assert!(matches!(w.begin(id, now), Begin::Run(_)));
    w.check(id, &Snapshot::new("https://s.test/stock", "Shop", text), now)
}

#[test]
fn stock_watch_fires_once_after_several_checks() {
    let mut w = Watches::new();
    let id = make(&mut w, json!({"type": "text", "value": "IN STOCK"}), false, true);
    assert!(w.due(T0).is_empty());
    assert_eq!(w.due(T0 + 0.8), vec![id.clone()]);
    let mut t = T0 + 0.8;
    for _ in 0..2 {
        let o = run(&mut w, &id, t, "Status: Out of stock");
        assert!(!o.matched && o.wake.is_none());
        assert!(w.get(&id).unwrap().status.ends_with("not met (“IN STOCK” not on page)"));
        assert_eq!(w.get(&id).unwrap().next_run, Some(t + 10.0));
        assert!(w.due(t + 9.0).is_empty());
        t += 10.0;
    }
    let o = run(&mut w, &id, t, "Status: IN STOCK now!");
    assert!(o.matched && o.stopped);
    let wake = o.wake.unwrap();
    assert_eq!(wake.notice.title, "Pelagic: Stock");
    assert_eq!(wake.notice.message, "found “IN STOCK” — https://s.test/stock");
    let prompt = wake.ask_prompt.unwrap();
    assert!(prompt.contains("IN STOCK now!") && prompt.ends_with("Should I buy?"));
    assert!(prompt.starts_with("An automation I set up (“Stock”) just triggered: found “IN STOCK”."));
    let wt = w.get(&id).unwrap();
    assert_eq!((wt.runs, wt.matches, wt.enabled), (3, 1, false));
    assert!(wt.status.starts_with("done"));
    assert!(w.due(t + 100.0).is_empty());
    assert_eq!(w.to_value(), json!([]), "finished watchers are not saved");
}

#[test]
fn repeating_watch_fires_on_every_met_check() {
    let mut w = Watches::new();
    let id = make(&mut w, json!({"type": "number", "op": "<", "num": 50, "near": "Price"}), true, true);
    let fired: Vec<bool> = ["Price: $90.00", "Price: $30.00", "Price: $20.00", "Price: $60", "Price: $10"]
        .iter()
        .enumerate()
        .map(|(i, p)| run(&mut w, &id, T0 + 10.0 * i as f64, p).matched)
        .collect();
    assert_eq!(fired, vec![false, true, true, false, true]);
    let wt = w.get(&id).unwrap();
    assert!(wt.enabled && wt.matches == 3);
}

#[test]
fn steps_and_reload() {
    let mut w = Watches::new();
    let mut a = NewSpec::new("S", "https://a.test", 10.0);
    a.steps = vec![json!({"action": "click", "args": {"target": "Refresh"}})];
    a.reload = false;
    let id = w.create(new_spec_at(&a, T0).unwrap(), T0, true).unwrap();
    let load = Step::Load { url: "https://a.test".into(), timeout_secs: 25.0 };
    let click = Step::Click { target: Target::Label("Refresh".into()) };
    assert_eq!(w.steps_for(&id), vec![load.clone(), click.clone()]);
    assert_eq!(w.begin(&id, T0 + 1.0), Begin::Run(vec![load.clone(), click.clone()]));
    let o = w.check(&id, &Snapshot::default(), T0 + 2.0);
    assert_eq!(o.summary, "no condition");
    assert_eq!(w.get(&id).unwrap().status, "ran at 22:13:22");
    assert_eq!(w.begin(&id, T0 + 12.0), Begin::Run(vec![click.clone()]), "no reload after the first run");
    assert_eq!(w.begin(&id, T0 + 12.0), Begin::Skip, "already running");
}

#[test]
fn errors_retry_then_pause() {
    let mut w = Watches::new();
    let id = make(&mut w, json!("x"), false, true);
    for i in 0..3 {
        w.begin(&id, T0 + i as f64 * 10.0);
        assert_eq!(w.fail(&id, "the page did not finish loading", T0 + i as f64 * 10.0), None);
        assert_eq!(w.get(&id).unwrap().status, "error: the page did not finish loading (retrying)");
    }
    w.begin(&id, T0 + 40.0);
    let n = w.fail(&id, "a step failed", T0 + 40.0).unwrap();
    assert_eq!(n.message, "Stopped: paused after repeated errors (a step failed)");
    let wt = w.get(&id).unwrap();
    assert!(!wt.enabled && wt.status == "paused: a step failed");
    assert_eq!(w.to_value()[0]["_enabled"], json!(false), "paused watchers are saved");
    // still at 4 errors after resume: one more failure pauses again; a successful check resets the count
    w.resume(&id, T0 + 50.0);
    w.begin(&id, T0 + 51.0);
    assert!(w.fail(&id, "x", T0 + 51.0).is_some());
    w.resume(&id, T0 + 60.0);
    run(&mut w, &id, T0 + 61.0, "nothing");
    assert_eq!(w.get(&id).unwrap().errors, 0);
}

#[test]
fn limits_end_the_watch() {
    let mut w = Watches::new();
    let mut a = NewSpec::new("L", "https://a.test", 10.0);
    a.max_runs = 2;
    let id = w.create(new_spec_at(&a, T0).unwrap(), T0, true).unwrap();
    run(&mut w, &id, T0 + 1.0, "");
    run(&mut w, &id, T0 + 11.0, "");
    match w.begin(&id, T0 + 21.0) {
        Begin::Ended(n) => assert_eq!(n.message, "Stopped: reached its run/time limit"),
        other => panic!("{other:?}"),
    }
    assert_eq!(w.get(&id).unwrap().status, "finished (limit reached)");
    let mut ai = NewSpec::new("A", "https://a.test", 60.0);
    ai.source = "ai".into();
    let id = w.create(new_spec_at(&ai, T0).unwrap(), T0, true).unwrap();
    assert!(matches!(w.begin(&id, T0 + 25.0 * 3600.0), Begin::Ended(_)));
}

#[test]
fn pause_resume_run_now_stop() {
    let mut w = Watches::new();
    let id = make(&mut w, json!("x"), false, true);
    w.pause(&id);
    assert!(w.due(T0 + 100.0).is_empty());
    assert_eq!(w.next_due(), None);
    assert!(w.run_now(&id));
    assert_eq!(w.due(T0), vec![id.clone()]);
    run(&mut w, &id, T0, "nope");
    assert!(w.due(T0 + 100.0).is_empty(), "a paused watcher is not rescheduled after Check now");
    w.resume(&id, T0 + 100.0);
    assert_eq!(w.get(&id).unwrap().status, "resumed");
    assert_eq!(w.next_due(), Some(T0 + 100.5));
    w.stop(&id, "stopped by the AI");
    assert!(w.due(T0 + 1000.0).is_empty());
    assert_eq!(w.to_value()[0]["_enabled"], json!(false), "a stopped (not done) watcher is still saved");
    w.resume(&id, T0 + 200.0);
    match w.begin(&id, T0 + 201.0) {
        Begin::Run(steps) => assert!(matches!(steps[0], Step::Load { .. }), "a stopped watcher reloads its tab"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn collection_limits_find_delete() {
    let mut w = Watches::new();
    let mut ids = Vec::new();
    for i in 0..MAX_WATCHERS {
        let s = new_spec_at(&NewSpec::new(&format!("Watch {i}"), "https://a.test", 60.0), T0).unwrap();
        ids.push(w.create(WatchSpec { id: format!("w{i}"), ..s }, T0, true).unwrap());
    }
    let extra = new_spec_at(&NewSpec::new("Extra", "https://a.test", 60.0), T0).unwrap();
    assert!(w.create(extra.clone(), T0, true).unwrap_err().starts_with("at most 10 watchers"));
    w.pause(&ids[0]);
    assert!(w.create(extra, T0, true).is_ok());
    assert_eq!(w.find("WATCH 3").unwrap().id(), "w3");
    assert_eq!(w.find("w5").unwrap().name(), "Watch 5");
    assert_eq!(w.find("xtr").unwrap().name(), "Extra");
    assert!(w.find("").is_none());
    assert!(w.delete("w3"));
    assert!(w.get("w3").is_none() && !w.delete("w3"));
    let line = w.get("w1").unwrap().list_line();
    assert!(line.starts_with("● Watch 1 — every 60s — (repeat only)\n    waiting for first check"), "{line}");
}

#[test]
fn persistence_with_settings_file() {
    let dir = std::env::temp_dir().join(format!("pelagic_auto_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    std::fs::write(&path, serde_json::to_string_pretty(&json!({
        "theme": "dark",
        "watchers": [
            {"id": "w1", "name": "On", "url": "https://a.test", "every": 30.0, "condition": "hi", "_enabled": true},
            {"id": "w2", "name": "Off", "url": "https://b.test", "every": 30.0, "condition": null, "then": ["beep"],
             "_enabled": false},
            {"name": "broken"}
        ]
    })).unwrap()).unwrap();
    let mut w = Watches::load(&path, T0).unwrap();
    assert_eq!(w.len(), 2);
    assert_eq!(w.get("w1").unwrap().next_run, Some(T0 + 3.7));
    let off = w.get("w2").unwrap();
    assert!(!off.enabled && off.status == "paused" && off.spec.then == vec![Then::Beep]);
    let spec = new_spec_at(&NewSpec::new("Idle", "https://c.test", 3600.0), T0).unwrap();
    let idle = w.create(spec, T0, false).unwrap();
    w.save(&path).unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved["theme"], "dark", "other settings are kept");
    assert_eq!(saved["watchers"].as_array().unwrap().len(), 3);
    assert_eq!(saved["watchers"][0]["condition"], json!({"type": "text", "value": "hi"}));
    let again = Watches::load(&path, T0).unwrap();
    assert!(again.get(&idle).is_some());
    w.stop_all();
    w.delete(&idle);
    w.save(&path).unwrap();
    let after = Watches::load(&path, T0).unwrap();
    assert_eq!(after.len(), 3, "saving after stop_all keeps the last list");
    assert!(Watches::load(&dir.join("missing.json"), T0).unwrap().is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

// ---------------------------------------------------------------- helpers

#[test]
fn python_formatting_helpers() {
    for (x, s) in [(30.0, "30"), (1249.99, "1249.99"), (0.5, "0.5"), (1234567.0, "1.23457e+06"), (0.00001, "1e-05"),
                   (100000.0, "100000"), (-2.5, "-2.5"), (999999.5, "1e+06"), (0.0, "0")] {
        assert_eq!(fmt_g(x), s, "{x}");
    }
    assert_eq!(py_json(&json!({"b": 1, "a": [true, null, "é"]})), r#"{"a": [true, null, "é"], "b": 1}"#);
    assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
}
