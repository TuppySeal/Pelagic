//! Ports of tests/agent_reply_test.py, tests/token_efficiency_test.py (context and adaptive-vision parts),
//! tests/coordinate_click_test.py (agent part) and tests/no_context_test.py (agent_checks), plus flow tests.

use serde_json::{Map, Value, json};

use crate::agent::*;
use crate::msg;
use crate::observe::{VisionInputs, format_observation, needs_screenshot, vision_state};
use crate::pagejs;
use crate::reply::{compact_action, parse_plan};
use crate::step::{ClickAt, PageState, Step, TabView};
use ai::Message;

fn page_at(url: &str) -> PageState {
    PageState { tabs: vec![TabView { id: 1, title: "Form".into(), url: url.into(), group: None }], selected: 1 }
}

fn page() -> PageState {
    page_at("https://example.test/")
}

fn snap_json(url: &str) -> String {
    json!({"url": url, "title": "Form", "ready": "complete", "scrollY": 0, "scrollMax": 0, "vw": 800, "vh": 600,
           "text": "A readable form", "items": [{"i": 0, "tag": "button", "text": "Continue", "inView": true}],
           "visual": false, "masks": []}).to_string()
}

fn settings() -> AgentSettings {
    AgentSettings::default()
}

/// Drive start → captcha → snapshot → think and return the request.
fn request(agent: &mut Agent, page: &PageState) -> ChatRequest {
    agent.observe(page);
    assert!(matches!(agent.on_captcha("", page), Next::Snapshot { .. }));
    let Observed::Ready(obs) = agent.on_snapshot(Some(&snap_json(&page.tabs[0].url)), page) else { panic!() };
    match agent.think(obs, None) {
        Think::Request(r) => r,
        other => panic!("{other:?}"),
    }
}

fn started(s: AgentSettings) -> Agent {
    let mut a = Agent::new("Compare sources.", s);
    assert!(matches!(a.start(&page()), Next::Observe { tab: 1, .. }));
    a
}

fn text(msgs: &[Message]) -> String {
    msgs.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n")
}

fn len(msgs: &[Message]) -> usize {
    msgs.iter().map(|m| m.content.chars().count()).sum()
}

// ------------------------------------------------------------ agent_reply_test.py
#[test]
fn retries_increase_budget_and_request_short_action() {
    let mut a = started(settings());
    let p = page();
    let mut budgets = vec![];
    for bad in 0..3 {
        let r = request(&mut a, &p);
        budgets.push(r.max_tokens);
        if bad > 0 {
            assert!(r.messages.last().unwrap().content.contains("one short action"));
        } else {
            assert!(!r.messages.last().unwrap().content.contains("one short action"));
        }
        if bad < 2 {
            assert!(matches!(a.on_reply(r.generation, Ok(r#"{"thought": "cut off"#.into()), &p), Next::Observe { .. }));
        }
    }
    assert_eq!(budgets, vec![4096, 8192, 16384]);
    assert_eq!(Agent::budget(5), 16384);
}

#[test]
fn plain_first_answer_is_shown_not_retried() {
    let mut a = started(settings());
    let p = page();
    let r = request(&mut a, &p);
    let Next::Finish(f) = a.on_reply(r.generation, Ok("Hi! How can I help you today?".into()), &p) else { panic!() };
    assert_eq!((f.status, f.message.as_str()), (Status::Done, "Hi! How can I help you today?"));
}

#[test]
fn invalid_reply_is_not_replayed_and_does_not_act() {
    let mut a = started(settings());
    let p = page();
    let malformed = r#"{"thought":"long unfinished analysis"#;
    let mut observes = 0;
    let g = a.generation();
    if let Next::Observe { .. } = a.on_reply(g, Ok(malformed.into()), &p) {
        observes += 1;
    }
    assert_eq!(a.turns[0].0, "{}");
    assert!(!format!("{:?}", a.turns).contains("long unfinished analysis"));
    if let Next::Observe { .. } = a.on_reply(g, Ok(String::new()), &p) {
        observes += 1;
    }
    let Next::Finish(f) = a.on_reply(g, Ok(String::new()), &p) else { panic!() };
    assert_eq!(f.status, Status::Error);
    assert!(f.message.contains("empty answer"));
    assert_eq!(observes, 2);
    assert!(!a.is_running());
    // A late reply from the finished run is ignored.
    assert_eq!(a.on_reply(g, Ok(r#"{"action":"back"}"#.into()), &p), Next::Idle);
}

// ------------------------------------------------------------ token_efficiency_test.py: ContextTests
const TASK: &str = "Compare sources. Ask before publishing. Keep prices in USD.";
const OBS: &str = "CURRENT PAGE\nInteractive elements:\n[37] <button> Buy";

fn turns(v: Vec<(Value, &str)>) -> Vec<(String, String)> {
    v.into_iter().map(|(r, t)| (r.to_string(), t.to_string())).collect()
}

#[test]
fn task_decisions_and_fresh_ids_survive_long_run() {
    let mut t = turns(vec![
        (json!({"action": "ask_user", "args": {"question": "Publish?"}}), "The user replied: Save a draft only; use 2026 prices."),
        (json!({"action": "click", "args": {"target": "Publish"}}), "The user declined this click. Ask them how to proceed."),
    ]);
    for i in 0..100 {
        t.push((json!({"thought": "working", "action": "scroll", "args": {"pages": 1}}).to_string(), format!("Scrolled to {i}.")));
    }
    let msgs = compact_messages(TASK, &t, OBS);
    let first = &msgs[0].content;
    assert!(first.contains(&format!("TASK: {TASK}")));
    assert!(first.contains("Save a draft only; use 2026 prices."));
    assert!(first.contains(r#""question":"Publish?""#));
    assert!(first.contains("The user declined this click."));
    assert!(first.contains(r#""target":"Publish""#));
    assert!(msgs.last().unwrap().content.contains("[37] <button> Buy"));
    assert!(text(&msgs).chars().count() < 5000);
}

#[test]
fn savings_strip_old_thoughts_not_executed_arguments() {
    let thought = "This repeats planning that has already been acted on. ".repeat(20);
    let t: Vec<(String, String)> = (0..30).map(|i| {
        (json!({"thought": thought, "action": "type", "args": {"id": i, "text": "Ada"}}).to_string(), format!("Typed into [{i}]."))
    }).collect();
    let saver = compact_messages(TASK, &t, OBS);
    let original = full_messages(TASK, &t, OBS);
    assert!((len(&saver) as f64) < len(&original) as f64 * 0.65);
    assert!(!text(&saver).contains("planning that has already"));
    let (_, steps) = parse_plan(&saver[saver.len() - 3].content).unwrap();
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].0, "type");
    assert_eq!(crate::reply::args_map(&steps[0].1), *json!({"id": 29, "text": "Ada"}).as_object().unwrap());
}

#[test]
fn fresh_extract_appears_once_and_keeps_source() {
    let excerpt = "Exact article facts and the current conclusion.";
    let extract = format!("Page text:\nSource: Report (https://example.test/report)\n{excerpt}");
    let t = vec![(json!({"action": "extract", "args": {}}).to_string(), extract)];
    let obs = format!("CURRENT PAGE\nURL: https://example.test/report\n[9] <button> Continue\nPage text excerpt:\n{excerpt}");
    let msgs = compact_messages(TASK, &t, &obs);
    assert_eq!(text(&msgs).matches(excerpt).count(), 1);
    assert!(msgs[0].content.contains("https://example.test/report"));
    assert!(msgs.last().unwrap().content.contains("[9] <button> Continue"));
}

#[test]
fn extracts_and_long_history_are_bounded_with_honest_omission() {
    let mut t = vec![];
    for i in 0..20 {
        t.push((json!({"action": "extract", "args": {}}).to_string(),
                format!("Page text:\nSource: {i} (https://example.test/{i})\n{}", "long finding ".repeat(1200))));
    }
    for _ in 0..4 {
        t.push((json!({"action": "wait", "args": {}}).to_string(), "Waited.".to_string()));
    }
    let all = text(&compact_messages(TASK, &t, OBS));
    assert!(all.chars().count() < 10000);
    assert!(all.contains("older text shortened; extract again for exact details"));
    for i in 0..20 {
        assert!(all.contains(&format!("https://example.test/{i})")));
    }
}

#[test]
fn repeated_extract_uses_most_recent_source_in_full() {
    let a = format!("Page text:\nSource: A (https://example.test/a)\n{}", "Evidence A ".repeat(900));
    let b = format!("Page text:\nSource: B (https://example.test/b)\n{}", "Evidence B ".repeat(900));
    let rec = json!({"action": "extract", "args": {}}).to_string();
    let msgs = compact_messages(TASK, &[(rec.clone(), a.clone()), (rec.clone(), b), (rec, a.clone())], OBS);
    assert!(msgs[0].content.contains(&a));
    assert_eq!(msgs[0].content.matches("Source: A").count(), 1);
}

#[test]
fn latest_failures_and_invalid_replies_are_retained() {
    let t = vec![("not JSON".to_string(), r#"Invalid reply. Respond with exactly one JSON object: {"action":"wait"}"#.to_string()),
                 (json!({"action": "click", "args": {"id": 2}}).to_string(),
                  "Element 2 is gone. WARNING: repeated action; try something different.".to_string())];
    let all = text(&compact_messages(TASK, &t, OBS));
    assert!(all.contains("Invalid reply"));
    assert!(all.contains("Element 2 is gone"));
    assert!(all.contains("WARNING"));
}

#[test]
fn action_batches_keep_all_arguments() {
    let rec = json!({"thought": "fill and submit", "actions": [
        {"action": "type", "args": {"target": "Email", "text": "test@example.test"}},
        {"action": "click", "args": {"target": "Submit"}}]}).to_string();
    assert_eq!(parse_plan(&rec).unwrap().1, parse_plan(&compact_action(&rec)).unwrap().1);
}

#[test]
fn snapshot_keeps_unique_controls_and_safety_state() {
    let snap = json!({"url": "https://example.test", "title": "Form", "scrollY": 0, "scrollMax": 0, "text": "Form",
        "items": [
            {"i": 0, "tag": "input:text", "text": "Email", "placeholder": "Email", "inView": true},
            {"i": 1, "tag": "input:password", "text": "Password", "inView": true},
            {"i": 2, "tag": "input:checkbox", "text": "Agree", "checked": false, "inView": true},
            {"i": 3, "tag": "button", "text": "Publish", "disabled": true, "inView": true},
            {"i": 4, "tag": "button", "text": "Publish", "inView": false}]});
    let out = format_observation(Some(snap.as_object().unwrap()), &page(), 1, true);
    for i in 0..5 {
        assert!(out.contains(&format!("[{i}]")));
    }
    assert!(out.contains("checked=false"));
    assert!(out.contains("disabled=true"));
    assert!(out.contains("input:password"));
    assert!(out.contains("(offscreen)"));
    assert!(!out.contains("placeholder="));
    assert!(out.starts_with("CURRENT PAGE\nTabs: [0]* Form\nURL: https://example.test\nTitle: Form\nScroll: 0px of 0px (bottom)"));
}

#[test]
fn observation_details() {
    let mut p = page();
    p.tabs.push(TabView { id: 2, title: String::new(), url: "about:blank".into(), group: Some(String::new()) });
    p.tabs[0].group = Some("Research".into());
    let snap = json!({"url": "u", "title": "t", "scrollY": 0, "scrollMax": 900, "text": "",
        "items": [{"i": 0, "tag": "select", "text": "Size", "options": ["S", "M"], "value": "S", "inView": true},
                  {"i": 1, "tag": "input:text", "text": "Code", "secret": true, "inView": true}]});
    let full = format_observation(Some(snap.as_object().unwrap()), &p, 2, false);
    assert!(full.contains("Tabs: [0] Form {group: Research} | [1]* New tab {group: unnamed}"));
    assert!(full.contains("(more below)"));
    assert!(full.contains(r#"[0] <select> "Size" value="S" options=["S", "M"]"#));
    assert!(full.contains("(secret field: its value is hidden"));
    assert!(full.ends_with("Page text excerpt:\n(empty)"));
    let saver = format_observation(Some(snap.as_object().unwrap()), &p, 2, true);
    assert!(saver.contains(r#"options=["S","M"]"#));
    let none = format_observation(None, &p, 1, true);
    assert!(none.contains("URL: https://example.test/\n(This page has no readable content yet"));
}

// ------------------------------------------------------------ token_efficiency_test.py: AdaptiveVisionTests
fn vsnap() -> Map<String, Value> {
    json!({"url": "https://example.test/form", "scrollY": 0, "text": "A readable form", "items": [{"i": 1}],
           "visual": false}).as_object().unwrap().clone()
}

fn inputs(last: Option<&(u64, Value, Value)>) -> VisionInputs<'_> {
    VisionInputs { token_saver: true, vision_every_step: false, bad: 0, last_ok: true, obs_retries: 0, last_state: last }
}

fn with(mut s: Map<String, Value>, k: &str, v: Value) -> Map<String, Value> {
    s.insert(k.into(), v);
    s
}

#[test]
fn first_new_url_scroll_and_tab_capture_then_textual_progress_skips() {
    let s = vsnap();
    assert!(needs_screenshot(inputs(None), Some(&s), 1));
    let last = vision_state(&s, 1);
    let i = inputs(Some(&last));
    assert!(!needs_screenshot(i, Some(&s), 1));
    let typed = with(with(s.clone(), "text", json!("Form typed")), "items", json!([{"i": 19}]));
    assert!(!needs_screenshot(i, Some(&typed), 1));
    assert!(needs_screenshot(i, Some(&with(s.clone(), "url", json!("https://example.test/other"))), 1));
    assert!(needs_screenshot(i, Some(&with(s.clone(), "scrollY", json!(500))), 1));
    assert!(needs_screenshot(i, Some(&s), 2));
}

#[test]
fn visual_content_empty_dom_and_failures_always_capture() {
    let s = vsnap();
    let last = vision_state(&s, 1);
    let i = inputs(Some(&last));
    for snap in [with(s.clone(), "visual", json!(true)), with(s.clone(), "text", json!("")), with(s.clone(), "items", json!([]))] {
        assert!(needs_screenshot(i, Some(&snap), 1));
    }
    assert!(needs_screenshot(VisionInputs { bad: 1, ..i }, Some(&s), 1));
    assert!(needs_screenshot(VisionInputs { last_ok: false, ..i }, Some(&s), 1));
    assert!(needs_screenshot(VisionInputs { obs_retries: 1, ..i }, Some(&s), 1));
    assert!(needs_screenshot(i, None, 1));
}

#[test]
fn explicit_full_mode_and_saver_off_always_capture() {
    let s = vsnap();
    let last = vision_state(&s, 1);
    let i = inputs(Some(&last));
    assert!(needs_screenshot(VisionInputs { vision_every_step: true, ..i }, Some(&s), 1));
    assert!(needs_screenshot(VisionInputs { token_saver: false, ..i }, Some(&s), 1));
}

#[test]
fn skipped_image_observation_explicitly_relies_on_fresh_dom() {
    let mut a = started(AgentSettings { vision: true, ..settings() });
    let p = page();
    // First look: a screenshot is wanted and attached with the viewport note.
    a.on_captcha("", &p);
    let Observed::Ready(obs) = a.on_snapshot(Some(&snap_json("https://example.test/")), &p) else { panic!() };
    assert!(obs.screenshot);
    let Think::Request(r) = a.think(obs, Some("iVBOR".into())) else { panic!() };
    assert_eq!(r.images.len(), 1);
    assert!(r.messages.last().unwrap().content.contains("Screenshot covers the page viewport: 800 x 600 CSS pixels."));
    // Same page, same scroll, successful step: no new screenshot, and the model is told so.
    a.on_reply(r.generation, Ok(r#"{"action":"scroll","args":{}}"#.into()), &p);
    a.on_result(ActionResult::instant("Scrolled down; now at 0px of 0px."), &p);
    a.on_captcha("", &p);
    let Observed::Ready(obs) = a.on_snapshot(Some(&snap_json("https://example.test/")), &p) else { panic!() };
    assert!(!obs.screenshot);
    let Think::Request(r) = a.think(obs, Some("ignored".into())) else { panic!() };
    assert!(r.images.is_empty());
    let last = &r.messages.last().unwrap().content;
    assert!(last.contains("No screenshot attached this turn; rely on current DOM, not earlier visuals.\nPage text excerpt:"));
    assert!(last.contains("[0] <button> \"Continue\""));
    assert!(last.ends_with("A readable form"));
}

#[test]
fn vision_off_or_text_only_provider_adds_no_note() {
    for s in [settings(), AgentSettings { vision: true, provider_vision: false, ..settings() }] {
        let mut a = started(s);
        let r = request(&mut a, &page());
        assert!(!r.messages.last().unwrap().content.contains("No screenshot"));
    }
}

// ------------------------------------------------------------ coordinate_click_test.py (agent part)
#[test]
fn agent_executes_native_click_and_preserves_guard() {
    let a = Agent::new("t", AgentSettings { guard: true, ..settings() });
    let click = Step::Click { at: ClickAt::Point { x: 200.0, y: 200.0 } };
    let found = |label: &str| msg::click_info(Some(&json!({"ok": true, "label": label}).to_string())).unwrap();
    assert_eq!(a.needs_confirmation(&click, Some(&found("canvas"))), None);
    let prompt = a.needs_confirmation(&click, Some(&found("Delete"))).unwrap();
    assert_eq!(prompt, "This looks like an irreversible action.\n\nAllow: click \"Delete\"?");
    let info = msg::click_info(Some(r#"{"ok":true,"x":200,"y":200,"good":true,"kind":"canvas","label":"canvas"}"#)).unwrap();
    assert!(info.good);
    assert_eq!(msg::click_text(&info, None).unwrap(), "Clicked (200, 200) \"canvas\".");
    // Without the guard nothing is asked.
    let off = Agent::new("t", settings());
    assert_eq!(off.needs_confirmation(&click, Some(&found("Delete"))), None);
    // Invalid coordinates never reach the page.
    let mut a = started(settings());
    let p = page();
    for args in [r#"{"x":"bad","y":2}"#, r#"{"x":1e999,"y":2}"#, r#"{"x":true,"y":2}"#, r#"{"x":2}"#] {
        let reply = format!(r#"{{"action":"click","args":{args}}}"#);
        let g = a.generation();
        a.observe(&p);
        assert!(matches!(a.on_reply(g, Ok(reply), &p), Next::Observe { .. }));
        assert!(a.turns.last().unwrap().1.contains("finite"));
    }
}

// ------------------------------------------------------------ no_context_test.py agent_checks
#[test]
fn no_context_keeps_task_last_step_and_page() {
    let mut t: Vec<(String, String)> = (1..9)
        .map(|n| (format!(r#"{{"action": "click", "args": {{"id": {n}}}}}"#), format!("Clicked [{n}] \"Next\"."))).collect();
    t.insert(2, (r#"{"action": "ask_user", "args": {}}"#.into(), "The user replied: use the blue form".into()));
    let mut a = Agent::new("answer each question then press Next", AgentSettings { no_context: true, ..settings() });
    a.turns = t;
    let msgs = a.messages("CURRENT PAGE: question 9");
    let all = text(&msgs);
    assert_eq!(msgs.len(), 4);
    assert!(msgs[0].content.contains("TASK: answer each question"));
    assert!(all.contains("[8]") && !all.contains("[7]"));
    assert_eq!(msgs.last().unwrap().content, "CURRENT PAGE: question 9");
    assert!(msgs[0].content.contains("use the blue form"));
    a.settings.no_context = false;
    let full = text(&a.messages("CURRENT PAGE: question 9"));
    assert!(full.contains("[7]") && full.chars().count() > all.chars().count());
}

// ------------------------------------------------------------ token_cache_test.py: History
/// The text a request begins with that the next one is promised to repeat.
fn kept(r: &ChatRequest) -> Option<Vec<Message>> {
    let from = r.fresh_from?;
    Some(ai::merge_roles(&r.messages[..from]))
}

#[test]
fn what_is_marked_for_the_cache_comes_back_unchanged() {
    let mut a = started(AgentSettings { max_steps: 40, ..settings() });
    let p = page();
    let mut before: Option<Vec<Message>> = None;
    let mut sessions = std::collections::HashSet::new();
    let (mut rewrites, mut reused) = (0, 0);
    for n in 0..30 {
        let r = request(&mut a, &p);
        sessions.insert(r.session.clone());
        let now = ai::merge_roles(&r.messages);
        if let Some(kept) = before.take() {
            for (i, m) in kept.iter().enumerate() {
                assert!(now[i].content.starts_with(&m.content), "step {n}, message {i}");
            }
            reused += 1;
        }
        match kept(&r) {
            Some(k) if !k.is_empty() => before = Some(k),
            _ => rewrites += 1,
        }
        a.on_reply(r.generation, Ok(format!(r#"{{"action":"scroll","args":{{"pages":{}}}}}"#, n % 3 + 1)), &p);
        a.on_result(ActionResult::instant(format!("Scrolled to {n}.")), &p);
    }
    assert_eq!(sessions.len(), 1, "one task, one id");
    assert!(reused >= 20 && rewrites <= 9, "{reused} reused, {rewrites} rewritten");
    let first = sessions.into_iter().next().unwrap();
    a.start(&p);
    assert_ne!(request(&mut a, &p).session, first);
}

#[test]
fn window_keeps_at_least_the_last_four_steps_in_full() {
    for count in 1..20 {
        let t: Vec<(String, String)> = (0..count)
            .map(|n| (json!({"action": "click", "args": {"id": n}}).to_string(), format!("Clicked [{n}]."))).collect();
        let msgs = compact_messages(TASK, &t, OBS);
        let full: Vec<&Message> = msgs.iter().filter(|m| m.role == "assistant").collect();
        assert!(full.len() >= count.min(4) && full.len() <= 7, "{count}: {}", full.len());
        assert!(full.last().unwrap().content.contains(&format!("\"id\":{}", count - 1)));
    }
    assert_eq!([0, 4, 7, 8, 11, 12].map(window_start), [0, 0, 0, 4, 4, 8]);
}

#[test]
fn what_will_not_come_back_is_not_marked() {
    let mut a = started(AgentSettings { no_context: true, ..settings() });
    assert_eq!(request(&mut a, &page()).fresh_from, Some(0));
    let mut a = started(AgentSettings { token_saver: false, ..settings() });
    assert_eq!(request(&mut a, &page()).fresh_from, None);
    // a long extract is cut down once a newer step follows it, so the start of the next request differs
    let mut a = started(settings());
    let long = format!("Page text:\nSource: A (https://example.test/a)\n{}", "Evidence ".repeat(900));
    a.turns = vec![(r#"{"action":"extract"}"#.into(), long), (r#"{"action":"back"}"#.into(), "Went back.".into())];
    assert_eq!(request(&mut a, &page()).fresh_from, Some(0));
    a.turns.push((r#"{"action":"back"}"#.into(), "Went back.".into()));
    let r = request(&mut a, &page());
    assert_eq!(r.fresh_from, Some(r.messages.len() - 1));
}

// ------------------------------------------------------------ flow
#[test]
fn single_mode_runs_only_first_action_and_records_it() {
    let mut a = started(settings());
    let p = page();
    let r = request(&mut a, &p);
    assert!(r.system.contains("Send exactly one action per reply"));
    assert!(!r.system.contains("@@PLAN@@"));
    let reply = r#"Here: {"thought": "fill", "actions": [{"action": "type", "args": {"id": 0, "text": "Ada"}},
                   {"action": "click", "args": {"id": 1}}]}"#;
    let Next::Act { step, confirm, .. } = a.on_reply(r.generation, Ok(reply.into()), &p) else { panic!() };
    assert_eq!(confirm, None);
    assert!(matches!(step, Step::Type { .. }));
    assert_eq!(a.turns[0].0, r#"{"thought": "fill", "action": "type", "args": {"id": 0, "text": "Ada"}}"#);
    assert_eq!(a.on_result(ActionResult::settled(msg::typed(0, false)), &p), Next::Settle { tab: 1 });
    assert!(matches!(a.after_settle(&p), Next::Observe { tab: 1, select: false }));
    assert_eq!(a.turns[0].1, "Typed into [0].");
    let log = a.take_log();
    assert!(log.contains(&"💭 fill".to_string()));
    assert!(log.iter().any(|l| l.starts_with("▶ type {\"id\": 0")));
}

#[test]
fn batch_runs_in_order_and_stops_when_page_changes() {
    let mut a = started(AgentSettings { batch: true, ..settings() });
    let p = page();
    let r = request(&mut a, &p);
    assert!(r.system.contains("Several in one go (max 6"));
    let reply = json!({"thought": "go", "actions": [
        {"action": "type", "args": {"id": 0, "text": "Ada"}},
        {"action": "click", "args": {"id": 1}},
        {"action": "click", "args": {"id": 2}}]}).to_string();
    assert!(matches!(a.on_reply(r.generation, Ok(reply), &p), Next::Act { delay_ms: 0, .. }));
    a.on_result(ActionResult::settled("Typed into [0]."), &p);
    let Next::Act { step, delay_ms, .. } = a.after_settle(&p) else { panic!() };
    assert_eq!((step, delay_ms), (Step::Click { at: ClickAt::Id(1) }, 100));
    a.on_result(ActionResult::settled("Clicked [1] \"Next\"."), &p);
    // The click navigated: the rest of the plan is skipped.
    let moved = page_at("https://example.test/next");
    assert!(matches!(a.after_settle(&moved), Next::Observe { .. }));
    assert_eq!(a.turns[0].1, "1) Typed into [0]. | 2) Clicked [1] \"Next\". | 3) Skipped 1 remaining action(s) \
                              because the page changed.");
    assert!(a.take_log().contains(&"📋 plan: 3 actions in one go".to_string()));
}

#[test]
fn failed_step_skips_rest_of_batch() {
    let mut a = started(AgentSettings { batch: true, ..settings() });
    let p = page();
    let r = request(&mut a, &p);
    let reply = json!({"actions": [{"action": "click", "args": {"id": 9}}, {"action": "back"}]}).to_string();
    a.on_reply(r.generation, Ok(reply), &p);
    assert!(matches!(a.on_result(ActionResult::failed("Element 9 is gone."), &p), Next::Observe { .. }));
    assert!(a.turns[0].1.ends_with("2) Skipped 1 remaining action(s) because an action failed."));
}

#[test]
fn new_tab_after_settle_is_followed() {
    let mut a = started(settings());
    let p = page();
    let r = request(&mut a, &p);
    a.on_reply(r.generation, Ok(r#"{"action":"click","args":{"id":0}}"#.into()), &p);
    a.on_result(ActionResult::settled("Clicked [0] \"Open\"."), &p);
    let mut two = p.clone();
    two.tabs.push(TabView { id: 7, title: "New".into(), url: "https://n.test/".into(), group: None });
    assert_eq!(a.after_settle(&two), Next::Observe { tab: 7, select: true });
    assert_eq!(a.turns[0].1, "Clicked [0] \"Open\". A new tab opened and is now the current tab.");
    assert_eq!(a.tab(), Some(7));
    // A closed agent tab falls back to the selected one.
    assert_eq!(a.observe(&p), Next::Observe { tab: 1, select: false });
}

#[test]
fn ask_user_reply_is_recorded_and_pinned() {
    let mut a = started(settings());
    let p = page();
    let r = request(&mut a, &p);
    let Next::Ask { question, .. } = a.on_reply(r.generation, Ok(r#"{"action":"ask_user","args":{"question":"Publish?"}}"#.into()), &p)
    else { panic!() };
    assert_eq!(question, "Publish?");
    assert!(a.waiting_for_user());
    assert!(matches!(a.user_replied("No, save a draft", &p), Next::Observe { .. }));
    assert_eq!(a.turns[0].1, "The user replied: No, save a draft");
    let r = request(&mut a, &p);
    assert!(r.messages[0].content.contains("User decisions (still apply):\n{\"action\":\"ask_user\""));
    assert_eq!(a.user_replied("again", &p), Next::Idle);
}

#[test]
fn captcha_is_handed_to_the_user_once_per_page() {
    let mut a = started(settings());
    let p = page();
    let Next::Ask { question, select } = a.on_captcha("reCAPTCHA", &p) else { panic!() };
    assert!(question.starts_with("This page is showing a reCAPTCHA. I don't solve CAPTCHAs"));
    assert_eq!(select, Some(1));
    assert!(matches!(a.user_replied("done", &p), Next::Observe { .. }));
    assert!(a.turns.is_empty());
    assert_eq!(a.on_captcha("reCAPTCHA", &p), Next::Snapshot { tab: 1 });
}

#[test]
fn loading_page_retries_then_gives_up_waiting() {
    let mut a = started(settings());
    let p = page();
    for _ in 0..12 {
        assert_eq!(a.on_snapshot(Some(r#"{"ready":"loading"}"#), &p), Observed::Retry { delay_ms: 400 });
    }
    let Observed::Ready(obs) = a.on_snapshot(None, &p) else { panic!() };
    assert!(obs.text.contains("no readable content yet"));
}

#[test]
fn step_limit_done_and_stop() {
    let mut a = started(AgentSettings { max_steps: 1, ..settings() });
    let p = page();
    let r = request(&mut a, &p);
    a.on_reply(r.generation, Ok(r#"{"action":"wait","args":{"seconds":1}}"#.into()), &p);
    a.on_result(ActionResult::settled(msg::waited(1.0)), &p);
    a.after_settle(&p);
    a.on_captcha("", &p);
    let Observed::Ready(obs) = a.on_snapshot(Some(&snap_json("https://example.test/")), &p) else { panic!() };
    let Think::Finish(f) = a.think(obs, None) else { panic!() };
    assert_eq!(f.status, Status::Limit);
    assert!(f.message.starts_with("I reached the step limit (1)"));

    let mut a = started(settings());
    let r = request(&mut a, &p);
    let next = a.on_reply(r.generation, Ok(r#"{"action":"done","args":{"answer":"42","success":false}}"#.into()), &p);
    assert_eq!(next, Next::Finish(Finish { status: Status::Failed, message: "42".into() }));

    let mut a = started(settings());
    assert_eq!(a.stop(), Next::Finish(Finish { status: Status::Stopped, message: "Stopped.".into() }));
    assert_eq!(a.stop(), Next::Idle);
}

#[test]
fn a_search_written_as_call_markup_runs_instead_of_being_shown() {
    let mut a = started(settings());
    let p = page();
    let r = request(&mut a, &p);
    let reply = "<invoke name=\"search\">\n<parameter name=\"query\">RTX 5090 under $1000</parameter>\n</invoke>";
    let next = a.on_reply(r.generation, Ok(reply.into()), &p);
    assert!(matches!(&next, Next::Act { step: Step::Search { query }, .. } if query == "RTX 5090 under $1000"),
            "{next:?}");
}

#[test]
fn cut_off_call_markup_is_retried_not_shown() {
    let mut a = started(settings());
    let p = page();
    let r = request(&mut a, &p);
    let next = a.on_reply(r.generation, Ok("<invoke name=\"search\">\n<parameter name=\"query\">RTX".into()), &p);
    assert!(matches!(next, Next::Observe { .. }), "{next:?}");
}

#[test]
fn repeated_action_warns_then_stops() {
    let mut a = started(settings());
    let p = page();
    for n in 1..=6 {
        let r = request(&mut a, &p);
        let next = a.on_reply(r.generation, Ok(r#"{"action":"scroll","args":{"pages":1}}"#.into()), &p);
        if n == 6 {
            let Next::Finish(f) = next else { panic!() };
            assert_eq!(f.message, "I'm stuck repeating the same action, so I stopped.");
            break;
        }
        a.on_result(ActionResult::instant("Scrolled down; now at 0px of 0px."), &p);
        assert_eq!(a.turns.last().unwrap().1.contains("WARNING: you have repeated"), n >= 3);
    }
}

#[test]
fn confirm_all_and_unknown_actions() {
    let mut a = started(AgentSettings { confirm_all: true, ..settings() });
    let p = page();
    let r = request(&mut a, &p);
    let Next::Act { confirm, .. } = a.on_reply(r.generation, Ok(r#"{"action":"back"}"#.into()), &p) else { panic!() };
    assert_eq!(confirm.as_deref(), Some("Confirm each action is on.\n\nAllow: back {}?"));
    assert!(matches!(a.declined(&p), Next::Observe { .. }));
    assert_eq!(a.turns[0].1, msg::DECLINED_ACTION);
    let r = request(&mut a, &p);
    let Next::Act { confirm, .. } = a.on_reply(r.generation, Ok(r#"{"action":"scroll"}"#.into()), &p) else { panic!() };
    assert_eq!(confirm, None);
    a.on_result(ActionResult::instant("Scrolled."), &p);
    let r = request(&mut a, &p);
    assert!(matches!(a.on_reply(r.generation, Ok(r#"{"action":"fly"}"#.into()), &p), Next::Observe { .. }));
    assert_eq!(a.turns.last().unwrap().1, "Unknown action 'fly'. Use one of the listed actions.");
    // The declined action is pinned as a user decision.
    let r = request(&mut a, &p);
    assert!(r.messages[0].content.contains("{\"action\":\"back\",\"args\":{}} -> The user declined this action."));
}

#[test]
fn switch_tab_result_moves_agent() {
    let mut a = started(settings());
    let mut p = page();
    p.tabs.push(TabView { id: 5, title: "B".into(), url: "https://b.test/".into(), group: None });
    let r = request(&mut a, &p);
    let Next::Act { step, .. } = a.on_reply(r.generation, Ok(r#"{"action":"switch_tab","args":{"index":1}}"#.into()), &p)
    else { panic!() };
    let Step::SwitchTab { index, tab } = step else { panic!() };
    assert_eq!(a.on_result(ActionResult::instant(msg::switched(index)).with_tab(tab), &p),
               Next::Observe { tab: 5, select: false });
}

#[test]
fn watch_guard() {
    let a = Agent::new("t", AgentSettings { guard: true, ..settings() });
    let p = page();
    let args = json!({"name": "Stock", "every": 60, "steps": [{"action": "click", "args": {"target": "Buy now"}}]});
    let step = Step::from_action("watch", args.as_object().unwrap(), &p, 1).unwrap();
    let q = a.needs_confirmation(&step, None).unwrap();
    assert!(q.contains("repeat risky steps: [{\"action\": \"click\", \"args\": {\"target\": \"Buy now\"}}]"));
    assert!(Agent::watch_prompt("x").starts_with("The AI wants to run this in the background"));
}

#[test]
fn settings_from_store() {
    let store = json!({"guard": 1, "batch": true, "token_saver": false, "max_steps": "12", "core_sets": [],
                       "core_instructions": "Answer in French."});
    let p = ai::Provider::new("x", "X", ai::Kind::OpenAI, "http://localhost", "m");
    let s = AgentSettings::from_store(&store, &p);
    assert!(s.guard && s.batch && !s.token_saver && !s.no_context && s.confirm_watch);
    assert_eq!(s.max_steps, 12);
    let d = AgentSettings::from_store(&json!({}), &p);
    assert!(d.token_saver && d.max_steps == 30);
    assert!(d.guard && !d.confirm_all, "the guard is on unless turned off");
    assert!(!AgentSettings::from_store(&json!({"guard": false}), &p).guard);
}

#[test]
fn keyboard_guard() {
    let message = msg::KeyTarget { kind: "field".into(), label: "Message".into(), composer: true, ..Default::default() };
    let on = Agent::new("t", AgentSettings { guard: true, ..settings() });
    assert_eq!(on.needs_key_confirmation("Enter", Some(&message)).unwrap(),
               "This could send or submit something.\n\nAllow: press Enter in \"Message\" (this may send what is written there)?");
    assert_eq!(on.needs_key_confirmation("Tab", Some(&message)), None);
    assert_eq!(Agent::new("t", settings()).needs_key_confirmation("Enter", Some(&message)), None);
}

// ------------------------------------------------------------ pagejs / prompt
#[test]
fn pagejs_call_encodes_like_python() {
    assert!(pagejs::call(pagejs::PREPARE_COORDINATE_CLICK, &[json!(200), json!(200.5)]).trim_end().ends_with("})(200, 200.5)"));
    assert!(pagejs::call(pagejs::RESOLVE_TARGET, &[json!("Caf\u{e9} \"x\"")]).contains("})(\"Caf\\u00e9 \\\"x\\\"\")"));
    assert!(crate::js_call!(pagejs::TYPE_TEXT, 3, "hi", true).trim_end().ends_with(r#"})(3, "hi", true)"#));
    for s in [pagejs::SNAPSHOT, pagejs::FULL_TEXT, pagejs::PREPARE_CLICK, pagejs::TYPE_TEXT, pagejs::FOCUSED_FIELD] {
        assert!(!s.contains("@@"));
    }
    assert!(pagejs::SNAPSHOT.contains("const cleanText") && pagejs::SNAPSHOT.contains("const isSecret"));
}

#[test]
fn no_script_declares_ipc() {
    let re = regex::Regex::new(r"\bipc\b").unwrap();
    for s in [pagejs::SNAPSHOT, pagejs::FULL_TEXT, pagejs::SELECTION_AND_TEXT, pagejs::PREPARE_CLICK,
              pagejs::PREPARE_COORDINATE_CLICK, pagejs::CHECK_STATE, pagejs::TOGGLE_LAST, pagejs::RESOLVE_TARGET,
              pagejs::FALLBACK_CLICK, pagejs::TYPE_TEXT, pagejs::SELECT_OPTION, pagejs::SCROLL, pagejs::AGENT_BADGE,
              pagejs::AGENT_BADGE_OFF, pagejs::ELEMENT_RECT, pagejs::FOCUS_CLEAR, pagejs::READ_VALUE,
              pagejs::INSERT_CHAR, pagejs::FOCUSED_FIELD, pagejs::KEY_TARGET, pagejs::PASTE_HTML, pagejs::CURSOR_MOVE,
              pagejs::CURSOR_CLICK, pagejs::CAPTCHA] {
        assert!(!re.is_match(s));
    }
}

#[test]
fn system_prompt_variants() {
    let one = crate::system_prompt(false);
    let many = crate::system_prompt(true);
    assert!(one.starts_with("You are Pelagic, an AI agent that operates a real web browser on the user's behalf. Each turn"));
    assert!(many.contains("{\"thought\": \"<short>\", \"actions\": [{\"action\": \"type\""));
    for a in crate::step::ACTIONS {
        assert!(one.contains(&format!("- {a} ")) || one.contains(&format!("| {a} ")), "{a}");
    }
    assert!(one.contains(r#"{"text": "**Summary:** two parts\n\n- first\n- second", "format": "markdown"}"#));
    assert!(one.contains("Never try to solve or get around a CAPTCHA"));
}
