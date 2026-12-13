//! Runs the browsing agent (the `agent` crate's state machine) in this window: page scripts through
//! evaluate_script_with_callback, real clicks and keys through the DevTools protocol, AI calls on worker threads.
//! Every callback comes back to the UI thread as `Ev::Agent { run, ev }`; `run` drops callbacks from a stopped task.

use crate::{App, Ev, devtools};
use agent::msg;
use agent::pagejs::{self, call};
use agent::{ActionResult, Agent, AgentSettings, ClickAt, Next, Observation, Observed, PageState, Step, TabId, TabView, Target, TextFormat, Think};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[derive(Debug)]
pub enum AgentEv {
    Captcha(Option<String>),
    Snapshot(Option<String>),
    Reply(u64, Result<String, String>),
    /// Continue after a timer.
    Wake(Box<Next>),
    /// A label target was resolved to an element id (or -1).
    Resolved { tab: TabId, step: Step, label: String, idx: i64 },
    /// PREPARE_CLICK / PREPARE_COORDINATE_CLICK came back.
    ClickReady { tab: TabId, step: Step, element: Option<i64>, raw: Option<String>, approval: Approval },
    /// The short pause before a planned step is over.
    Go { tab: TabId, step: Step },
    /// The user answered a confirmation.
    Confirmed { pending: Box<Pending>, yes: bool },
    /// A type step's text is in (Ok: what to report), or didn't get there.
    Typed { tab: TabId, submit: bool, result: Result<String, String> },
    /// KEY_TARGET came back: what the key would reach. `typed`: the key ends a type step.
    KeyReady { tab: TabId, key: String, done: String, typed: bool, raw: Option<String>, approval: Approval },
    /// Poll whether `tab` is still loading.
    SettlePoll { tab: TabId, waited_ms: u64 },
    /// The page has settled: ask the agent what's next.
    AfterSettle,
    Result(ActionResult),
    /// The secret-field masks are painted over the page (the script returned the viewport geometry, or failed).
    Masked { obs: Box<Observation>, info: Option<String> },
    /// The screenshot for this observation (base64 PNG), or None.
    Shot { obs: Box<Observation>, png: Option<String> },
}

/// What the user's "Yes" covers.
#[derive(Debug, Clone, PartialEq)]
pub enum Approval {
    /// Nobody was asked.
    None,
    /// "Ask before every action": the action as the agent described it, not what it turns out to touch.
    Action,
    /// The user was told what would be clicked, or what would receive the key: only that.
    Target(String),
}

#[derive(Debug)]
pub enum Act {
    Step(Step),
    /// A key press; `typed`: it ends a type step, whose text is already in the page.
    Key { key: String, done: String, typed: bool },
}

/// A question on the panel, and exactly what it was asked about. Its answer is good for nothing else.
#[derive(Debug)]
pub struct Pending {
    /// The buttons under the question carry this, so old ones answer nothing.
    id: u64,
    tab: TabId,
    act: Act,
    approval: Approval,
    /// The tab's page when the question was put (see App::page_mark).
    page: (u64, String),
}

const CHANGED_NOTE: &str = "That page changed after I asked, so I didn't go ahead.";

/// Widest screenshot sent to the model, in pixels (Python `grab_png_b64(max_width=1024)`).
const SHOT_MAX_WIDTH: f64 = 1024.0;

/// Paints black boxes over `masks` (viewport CSS-pixel rects of secret fields that show their text) in a top-most
/// overlay, so the screenshot never contains them, and returns the viewport geometry. The overlay removes itself
/// after a few seconds in case the app never gets to remove it.
const MASK_JS: &str = r#"(function(masks){
  const old = document.getElementById('__pelagicShotMask'); if (old) old.remove();
  const vv = window.visualViewport;
  const info = {vw: innerWidth, vh: innerHeight, dpr: devicePixelRatio || 1,
                x: vv ? vv.pageLeft : scrollX, y: vv ? vv.pageTop : scrollY, masked: 0};
  if (masks && masks.length) {
    const d = document.createElement('div');
    d.id = '__pelagicShotMask';
    d.setAttribute('style', 'all:initial;position:fixed;left:0;top:0;right:auto;bottom:auto;margin:0;padding:0;border:0;' +
                            'width:0;height:0;overflow:visible;background:transparent;pointer-events:none;' +
                            'z-index:2147483647;display:block');
    for (const m of masks) {
      const b = document.createElement('div');
      b.setAttribute('style', 'all:initial;position:fixed;display:block;background:#000;pointer-events:none;' +
        'z-index:2147483647;left:' + (m[0] - 2) + 'px;top:' + (m[1] - 2) + 'px;width:' + (m[2] + 4) + 'px;height:' + (m[3] + 4) + 'px');
      d.appendChild(b);
    }
    document.documentElement.appendChild(d);
    // the top layer paints above everything and outside filters on <html> (dark mode inverts the page)
    try { d.popover = 'manual'; d.showPopover(); } catch (e) {}
    setTimeout(() => d.remove(), 5000);
    info.masked = masks.length;
  }
  return JSON.stringify(info);
})(%s)"#;

const UNMASK_JS: &str = "(function(){const d=document.getElementById('__pelagicShotMask'); if (d) d.remove();})()";

/// The JSON a page script returned, unwrapped once: wry hands results back JSON-encoded, and the scripts
/// mostly return JSON.stringify(...) strings themselves.
fn unwrap(raw: &str) -> Option<String> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::String(s)) => Some(s),
        Ok(Value::Null) | Err(_) => None,
        Ok(v) => Some(v.to_string()),
    }
}

fn md_to_html(md: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let inline = |s: &str| {
        let s = esc(s);
        let bold = regex_lite_replace(&s, "**", "<strong>", "</strong>");
        regex_lite_replace(&bold, "*", "<em>", "</em>")
    };
    let mut out = String::new();
    let mut list = false;
    for block in md.replace("\r\n", "\n").split("\n\n") {
        for line in block.lines() {
            let t = line.trim();
            if let Some(item) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
                if !list { out += "<ul>"; list = true; }
                out += &format!("<li>{}</li>", inline(item));
                continue;
            }
            if list { out += "</ul>"; list = false; }
            if t.is_empty() { continue; }
            let level = t.chars().take_while(|c| *c == '#').count();
            if (1..=6).contains(&level) && t[level..].starts_with(' ') {
                out += &format!("<h{level}>{}</h{level}>", inline(t[level..].trim()));
            } else {
                out += &format!("<p>{}</p>", inline(t));
            }
        }
        if list { out += "</ul>"; list = false; }
    }
    out
}

/// Replaces pairs of `mark` with open/close tags (for **bold** and *italic*); an unpaired mark stays as text.
fn regex_lite_replace(s: &str, mark: &str, open: &str, close: &str) -> String {
    let parts: Vec<&str> = s.split(mark).collect();
    let pairs = (parts.len() - 1) / 2;
    let mut out = String::from(parts[0]);
    for (i, p) in parts.iter().enumerate().skip(1) {
        out += if i <= pairs * 2 { if i % 2 == 1 { open } else { close } } else { mark };
        out += p;
    }
    out
}

fn html_to_plain(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.replace("</p>", "\n").replace("</li>", "\n").replace("</h", "\n</h").chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&").trim().to_string()
}

impl App {
    pub fn page_state(&self) -> PageState {
        PageState {
            tabs: self.tabs.iter().map(|t| TabView { id: t.id as TabId, title: t.title.clone(), url: t.url.clone(),
                                    group: crate::features::platform::group_name(self, t.id) }).collect(),
            selected: self.tabs.get(self.active).map(|t| t.id as TabId).unwrap_or(0),
        }
    }

    fn tab_view(&self, tab: TabId) -> Option<&wry::WebView> {
        self.tabs.iter().find(|t| t.id as TabId == tab).and_then(|t| t.view.as_ref())
    }

    /// The agent is about to work in a tab: a sleeping one loads again (the page then settles as after any load).
    fn wake_for_agent(&mut self, tab: TabId) {
        if let Some(i) = self.tabs.iter().position(|t| t.id as TabId == tab) {
            self.wake(i);
        }
    }

    fn agent_send(&self, ev: AgentEv) {
        let _ = self.proxy.send_event(Ev::Agent { run: self.agent_run, ev });
    }

    fn agent_later(&self, ms: u64, ev: AgentEv) {
        let p = self.proxy.clone();
        let run = self.agent_run;
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            let _ = p.send_event(Ev::Agent { run, ev });
        });
    }

    /// Runs a page script in `tab` and delivers its (unwrapped) result as an event built by `make`.
    fn agent_js(&self, tab: TabId, js: &str, make: impl FnOnce(Option<String>) -> AgentEv + Send + 'static) {
        let p = self.proxy.clone();
        let run = self.agent_run;
        let make = std::sync::Mutex::new(Some(make));
        let ok = self.tab_view(tab).map(|v| v.evaluate_script_with_callback(js, move |raw| {
            if let Some(f) = make.lock().ok().and_then(|mut m| m.take()) {
                let _ = p.send_event(Ev::Agent { run, ev: f(unwrap(&raw)) });
            }
        }).is_ok()).unwrap_or(false);
        if !ok {
            self.agent_send(AgentEv::Result(ActionResult::failed("The tab is gone.")));
        }
    }

    fn flush_agent_log(&mut self) {
        let log = self.agent.as_mut().map(|a| a.take_log()).unwrap_or_default();
        for line in log {
            self.panel_js("say", &[json!(""), json!(line), json!("step")]);
        }
    }

    /// Starts the agent on a task from the panel.
    pub fn agent_start(&mut self, task: String) {
        let store = self.store.lock().unwrap();
        let cfg = ai::ProviderConfig::from_settings(&store.settings);
        let selected = store.get_str("selected");
        let Some(provider) = ai::find_provider(&cfg, if selected.is_empty() { "gemini" } else { &selected }) else {
            drop(store);
            self.panel_js("say", &[json!("Pelagic"), json!("Pick an AI provider first."), json!("err")]);
            return;
        };
        let settings = AgentSettings::from_store(&store.settings, &provider);
        drop(store);
        let key = ai::resolve_key(self.key_lookup()(&provider.id).as_deref(), &provider);
        if provider.needs_key && key.is_empty() {
            self.panel_js("say", &[json!("Pelagic"), json!(format!("{} has no API key yet. Paste one under the gear button above, or in Settings → AI.", provider.name)), json!("err")]);
            return;
        }
        self.agent_run += 1;
        self.panel_state.busy = true;
        self.panel_js("busy", &[json!(true), json!(format!("Agent working with {} · {}…", provider.name, provider.model))]);
        self.more.agent_task = task.clone();
        let mut a = Agent::new(task, settings);
        let next = a.start(&self.page_state());
        self.agent = Some(a);
        // (the task's meter counts into the session's, which the Token usage page shows)
        self.agent_provider = Some((provider, key, Arc::new(ai::Meter::with_parent(crate::features::privacy::session()))));
        self.drive(next);
    }

    pub fn agent_stop(&mut self) {
        let next = self.agent.as_mut().map(|a| a.stop()).unwrap_or(Next::Idle);
        self.drive(next);
        self.agent_run += 1;
    }

    pub fn agent_waiting(&self) -> bool {
        self.agent.as_ref().is_some_and(|a| a.waiting_for_user())
    }

    pub fn agent_reply(&mut self, answer: &str) {
        let page = self.page_state();
        let next = self.agent.as_mut().map(|a| a.user_replied(answer, &page)).unwrap_or(Next::Idle);
        self.panel_js("busy", &[json!(true), json!("Agent working…")]);
        self.drive(next);
    }

    pub fn drive(&mut self, next: Next) {
        self.flush_agent_log();
        match next {
            Next::Idle => {}
            Next::Observe { tab, select } => {
                if select {
                    self.select_id(tab);
                }
                self.wake_for_agent(tab);
                if let Some(v) = self.tab_view(tab) {
                    let _ = v.evaluate_script(pagejs::AGENT_BADGE);
                }
                self.agent_js(tab, pagejs::CAPTCHA, AgentEv::Captcha);
            }
            Next::Snapshot { tab } => self.agent_js(tab, pagejs::SNAPSHOT, AgentEv::Snapshot),
            Next::Act { tab, step, confirm, delay_ms } => {
                self.select_id(tab);
                if let Some(question) = confirm {
                    self.ask_to_confirm(tab, Act::Step(step), Approval::Action, question);
                } else if delay_ms > 0 {
                    self.agent_later(delay_ms, AgentEv::Go { tab, step });
                } else {
                    self.execute(tab, step, Approval::None);
                }
            }
            Next::Settle { tab } => self.agent_later(450, AgentEv::SettlePoll { tab, waited_ms: 0 }),
            Next::Ask { question, select } => {
                if let Some(t) = select {
                    self.select_id(t);
                }
                self.panel_js("say", &[json!("Pelagic asks"), json!(question)]);
                self.panel_js("busy", &[json!(false), json!("Waiting for your reply: type it below and press Enter.")]);
            }
            Next::Finish(f) => {
                for v in self.tabs.iter().filter_map(|t| t.view.as_ref()) {
                    let _ = v.evaluate_script(pagejs::AGENT_BADGE_OFF);
                }
                let usage = self.agent_provider.as_ref().map(|(_, _, m)| m.summary()).unwrap_or_default();
                // the finished task goes into the usage log (once: the provider is let go of)
                if let Some((p, _, m)) = self.agent_provider.take() {
                    self.log_ai_task("agent", &p, &self.more.agent_task, &m, f.status.as_str());
                }
                if f.status != agent::Status::Stopped || !f.message.is_empty() {
                    let who = match f.status { agent::Status::Error => "Error", agent::Status::Failed => "Pelagic (couldn't finish)", _ => "Pelagic" };
                    self.panel_js("say", &[json!(who), json!(f.message), json!(if f.status == agent::Status::Error { "err" } else { "" })]);
                }
                self.agent = None;
                self.pending_confirm = None;
                self.panel_js("confirmOff", &[]);
                self.panel_state.busy = false;
                self.panel_js("busy", &[json!(false), json!(usage)]);
            }
        }
    }

    fn select_id(&mut self, tab: TabId) {
        if let Some(i) = self.tabs.iter().position(|t| t.id as TabId == tab) {
            if i != self.active {
                self.select(i);
            }
        }
    }

    pub fn on_agent_ev(&mut self, run: u64, ev: AgentEv) {
        if run != self.agent_run || self.agent.is_none() {
            return;
        }
        let page = self.page_state();
        match ev {
            AgentEv::Captcha(raw) => {
                let kind = raw.unwrap_or_default();
                let next = self.agent.as_mut().unwrap().on_captcha(kind.trim_matches('"'), &page);
                self.drive(next);
            }
            AgentEv::Snapshot(raw) => {
                let observed = self.agent.as_mut().unwrap().on_snapshot(raw.as_deref(), &page);
                match observed {
                    Observed::Retry { delay_ms } => {
                        let next = Box::new(self.agent.as_mut().unwrap().observe(&page));
                        // observe() asks for the badge/CAPTCHA again; give the page a moment first
                        self.agent_later(delay_ms, AgentEv::Wake(next));
                    }
                    Observed::Ready(obs) if obs.screenshot => {
                        // black out visible secret fields, capture, then think
                        let tab = obs.tab;
                        let js = call(MASK_JS, &[json!(obs.masks)]);
                        self.agent_js(tab, &js, move |info| AgentEv::Masked { obs: Box::new(obs), info });
                    }
                    Observed::Ready(obs) => self.agent_think(obs, None),
                    Observed::Idle => {}
                }
            }
            AgentEv::Masked { obs, info } => {
                let geo: Option<Value> = info.as_deref().and_then(|r| serde_json::from_str(r).ok());
                let masked = geo.as_ref().and_then(|g| g["masked"].as_u64()).unwrap_or(0) as usize;
                let Some(geo) = geo.filter(|_| masked >= obs.masks.len()) else {
                    // the masks couldn't be painted: send no picture rather than one showing a secret
                    return self.agent_think(*obs, None);
                };
                let n = |k: &str, d: f64| geo[k].as_f64().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(d);
                let (vw, vh, dpr) = (n("vw", 0.0), n("vh", 0.0), n("dpr", 1.0));
                let (x, y) = (geo["x"].as_f64().unwrap_or(0.0).max(0.0), geo["y"].as_f64().unwrap_or(0.0).max(0.0));
                let Some(view) = self.tab_view(obs.tab).filter(|_| vw > 0.0 && vh > 0.0) else {
                    return self.agent_think(*obs, None);
                };
                // the PNG comes out at clip size x scale x devicePixelRatio; keep it at most SHOT_MAX_WIDTH wide
                let scale = (SHOT_MAX_WIDTH / (vw * dpr)).min(1.0);
                let clip = json!({"x": x, "y": y, "width": vw, "height": vh, "scale": scale});
                let p = self.proxy.clone();
                let run = self.agent_run;
                devtools::screenshot(view, Some(clip), move |png| {
                    let _ = p.send_event(Ev::Agent { run, ev: AgentEv::Shot { obs, png } });
                });
            }
            AgentEv::Shot { obs, png } => {
                if let Some(v) = self.tab_view(obs.tab) {
                    let _ = v.evaluate_script(UNMASK_JS);
                }
                self.agent_think(*obs, png);
            }
            AgentEv::Reply(generation, result) => {
                self.panel_js("busy", &[json!(true), json!("Agent working…")]);
                let next = self.agent.as_mut().unwrap().on_reply(generation, result, &page);
                self.drive(next);
            }
            AgentEv::Wake(next) => self.drive(*next),
            AgentEv::Go { tab, step } => self.execute(tab, step, Approval::None),
            AgentEv::Confirmed { pending, yes } => {
                let Pending { tab, act, approval, page: asked_on, .. } = *pending;
                if !yes {
                    if matches!(act, Act::Key { typed: true, .. }) {
                        return self.agent_result(ActionResult::failed(msg::DECLINED_ENTER));
                    }
                    let next = self.agent.as_mut().unwrap().declined(&page);
                    return self.drive(next);
                }
                if self.page_mark(tab).as_ref() != Some(&asked_on) {
                    return self.changed_since_asked();
                }
                self.select_id(tab); // it happens where the user can see it
                match act {
                    Act::Step(step) => self.execute(tab, step, approval),
                    Act::Key { key, done, typed } => self.press_for_agent(tab, key, done, typed, approval),
                }
            }
            AgentEv::Typed { tab, submit, result } => match result {
                Ok(done) if submit => self.press_for_agent(tab, "Enter".into(), done, true, Approval::None),
                Ok(done) => self.agent_result(ActionResult::settled(done)),
                Err(e) => self.agent_result(ActionResult::failed(e)),
            },
            AgentEv::KeyReady { tab, key, done, typed, raw, approval } => {
                let target = msg::key_target(raw.as_deref());
                let seen = target.as_ref().map(|t| t.state.clone()).unwrap_or_default();
                match approval {
                    Approval::Target(shown) if shown != seen => self.changed_since_asked(),
                    Approval::Target(_) => self.send_key(tab, &key, done),
                    _ => match self.agent.as_ref().unwrap().needs_key_confirmation(&key, target.as_ref()) {
                        Some(q) => self.ask_to_confirm(tab, Act::Key { key, done, typed }, Approval::Target(seen), q),
                        None => self.send_key(tab, &key, done),
                    },
                }
            }
            AgentEv::Resolved { tab, step, label, idx } => {
                if idx < 0 {
                    return self.agent_result(ActionResult::failed(msg::no_match(&label)));
                }
                let step = match step {
                    Step::Click { .. } => Step::Click { at: ClickAt::Id(idx) },
                    Step::Type { text, submit, format, .. } => Step::Type { target: Some(Target::Id(idx)), text, submit, format },
                    Step::Select { value, .. } => Step::Select { target: Target::Id(idx), value },
                    other => other,
                };
                self.execute(tab, step, Approval::None);
            }
            AgentEv::ClickReady { tab, step, element, raw, approval } => {
                let info = match msg::click_info(raw.as_deref()) {
                    Ok(i) => i,
                    Err(e) => return self.agent_result(ActionResult::failed(e)),
                };
                let target = format!("{}|{}|{:?}|{}", info.kind, info.label, info.words, info.buys);
                match approval {
                    Approval::Target(shown) if shown != target => return self.changed_since_asked(),
                    Approval::Target(_) => {}
                    // (a "yes" to the action alone didn't cover what it turns out to click)
                    _ => {
                        if let Some(q) = self.agent.as_ref().unwrap().needs_confirmation(&step, Some(&info)) {
                            return self.ask_to_confirm(tab, Act::Step(step), Approval::Target(target), q);
                        }
                    }
                }
                let text = match msg::click_text(&info, element) {
                    Ok(t) => t,
                    Err(e) => return self.agent_result(ActionResult::failed(e)),
                };
                let Some(view) = self.tab_view(tab) else { return };
                let p = self.proxy.clone();
                let run = self.agent_run;
                devtools::click(view, info.x, info.y, move |r| {
                    let result = match r {
                        Ok(()) => ActionResult::settled(text),
                        Err(e) => ActionResult::failed(format!("The click didn't go through: {e}")),
                    };
                    let _ = p.send_event(Ev::Agent { run, ev: AgentEv::Result(result) });
                });
            }
            AgentEv::SettlePoll { tab, waited_ms } => {
                let loading = self.tabs.iter().find(|t| t.id as TabId == tab).is_some_and(|t| t.loading);
                if loading && waited_ms < 14_000 {
                    self.agent_later(200, AgentEv::SettlePoll { tab, waited_ms: waited_ms + 200 });
                } else {
                    self.agent_later(350, AgentEv::AfterSettle);
                }
            }
            AgentEv::AfterSettle => {
                let next = self.agent.as_mut().unwrap().after_settle(&page);
                self.drive(next);
            }
            AgentEv::Result(r) => self.agent_result(r),
        }
    }

    /// Builds the model request for this observation (with its masked screenshot, if any) and sends it.
    fn agent_think(&mut self, obs: Observation, png: Option<String>) {
        let Some(agent) = self.agent.as_mut() else { return };
        match agent.think(obs, png) {
            Think::Request(req) => {
                let Some((provider, key, session)) = self.agent_provider.clone() else { return };
                let p = self.proxy.clone();
                let run = self.agent_run;
                self.panel_js("busy", &[json!(true), json!("Thinking…")]);
                std::thread::spawn(move || {
                    let meter = ai::Meter::with_parent(session);
                    let out = req.send(&provider, &key, Some(&meter));
                    let _ = p.send_event(Ev::Agent { run, ev: AgentEv::Reply(req.generation, out) });
                });
            }
            Think::Finish(f) => self.drive(Next::Finish(f)),
            Think::Idle => {}
        }
    }

    fn agent_result(&mut self, r: ActionResult) {
        let page = self.page_state();
        let next = self.agent.as_mut().map(|a| a.on_result(r, &page)).unwrap_or(Next::Idle);
        self.drive(next);
    }

    /// A button under the question numbered `id` was pressed.
    pub fn agent_confirm(&mut self, id: u64, yes: bool) {
        if self.pending_confirm.as_ref().is_some_and(|p| p.id == id)
            && let Some(p) = self.pending_confirm.take()
        {
            self.agent_send(AgentEv::Confirmed { pending: Box::new(p), yes });
        }
    }

    /// Which page a tab has: how many it has loaded, and its address. None: the tab is gone or asleep.
    fn page_mark(&self, tab: TabId) -> Option<(u64, String)> {
        self.tabs.iter().find(|t| t.id as TabId == tab && t.view.is_some()).map(|t| (t.loads, t.url.clone()))
    }

    fn ask_to_confirm(&mut self, tab: TabId, act: Act, approval: Approval, question: String) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let Some(page) = self.page_mark(tab) else {
            return self.agent_result(ActionResult::failed("The tab is gone."));
        };
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        self.pending_confirm = Some(Pending { id, tab, act, approval, page });
        if !self.panel_open {
            self.toggle_panel(); // the question has to be seen
        }
        self.panel_js("confirm", &[json!(question), json!(id)]);
    }

    fn changed_since_asked(&mut self) {
        self.panel_js("say", &[json!("Pelagic"), json!(CHANGED_NOTE)]);
        self.agent_result(ActionResult::failed(msg::CHANGED_SINCE_ASKED));
    }

    /// A key for the page: first, if it could send something, find out what would receive it.
    fn press_for_agent(&mut self, tab: TabId, key: String, done: String, typed: bool, approval: Approval) {
        if !msg::may_submit(&key) {
            return self.send_key(tab, &key, done);
        }
        self.agent_js(tab, pagejs::KEY_TARGET, move |raw| AgentEv::KeyReady { tab, key, done, typed, raw, approval });
    }

    fn send_key(&mut self, tab: TabId, key: &str, done: String) {
        let ok = self.tab_view(tab).is_some_and(|v| devtools::press_key(v, key));
        self.agent_result(if ok { ActionResult::settled(done) } else { ActionResult::failed(msg::unsupported_key(key)) });
    }

    /// Carries out one step in `tab` and reports through `AgentEv::Result` (directly or after its callbacks).
    fn execute(&mut self, tab: TabId, step: Step, approval: Approval) {
        // label targets are resolved to element ids first
        if let Some(label) = agent::needs_resolve(&step).map(String::from) {
            let js = call(pagejs::RESOLVE_TARGET, &[json!(label)]);
            return self.agent_js(tab, &js, move |raw| {
                let idx = raw.and_then(|r| r.parse::<f64>().ok()).map(|f| f as i64).unwrap_or(-1);
                AgentEv::Resolved { tab, step, label, idx }
            });
        }
        let url = self.tabs.iter().find(|t| t.id as TabId == tab).map(|t| t.url.clone()).unwrap_or_default();
        match step.clone() {
            Step::Navigate { url } => {
                if let Some(v) = self.tab_view(tab) {
                    let _ = v.load_url(&url);
                }
                self.agent_result(ActionResult::settled(msg::navigating(&url)));
            }
            Step::Search { query } => {
                let target = self.store.lock().unwrap().search_url(&query);
                if let Some(v) = self.tab_view(tab) {
                    let _ = v.load_url(&target);
                }
                self.agent_result(ActionResult::settled(msg::searching(&query)));
            }
            Step::Click { at } => {
                let (js, element) = match at {
                    ClickAt::Id(i) => (call(pagejs::PREPARE_CLICK, &[json!(i)]), Some(i)),
                    ClickAt::Point { x, y } => (call(pagejs::PREPARE_COORDINATE_CLICK, &[json!(x), json!(y)]), None),
                    ClickAt::Label(_) => unreachable!("resolved above"),
                };
                self.agent_js(tab, &js, move |raw| AgentEv::ClickReady { tab, step, element, raw, approval });
            }
            Step::Type { target: Some(Target::Id(i)), text, submit, format: None } => {
                let js = call(pagejs::TYPE_TEXT, &[json!(i), json!(text), json!(true)]);
                // (Enter comes after the text is known to be in, and past the guard: see AgentEv::Typed)
                self.agent_js(tab, &js, move |raw| {
                    let good = raw.as_deref().and_then(|r| serde_json::from_str::<Value>(r).ok())
                        .is_some_and(|v| v["ok"].as_bool().unwrap_or(false));
                    let result = if good { Ok(msg::typed(i, submit)) } else { Err(msg::type_failure(raw.as_deref())) };
                    AgentEv::Typed { tab, submit, result }
                });
            }
            Step::Type { target, text, submit, format } => {
                // into the focused field (any frame), optionally pasting formatted text
                let paste = format.is_some();
                if let Some(Target::Id(i)) = target {
                    if let Some(v) = self.tab_view(tab) {
                        let _ = v.evaluate_script(&call(pagejs::FOCUS_CLEAR, &[json!(i)]));
                    }
                }
                let p = self.proxy.clone();
                let run = self.agent_run;
                let Some(view) = self.tab_view(tab) else { return };
                let html = match format {
                    Some(TextFormat::Html) => text.clone(),
                    Some(TextFormat::Markdown) => md_to_html(&text),
                    None => String::new(),
                };
                let plain = if paste { html_to_plain(&html) } else { text.clone() };
                let paste_js = call(pagejs::PASTE_HTML, &[json!(html), json!(plain)]);
                // the field check runs in the top frame; a focused frame from another site counts as a plain field
                let _ = view.evaluate_script_with_callback(pagejs::FOCUSED_FIELD, move |raw| {
                    let field: Option<Value> = unwrap(&raw).and_then(|r| serde_json::from_str(&r).ok())
                        .filter(|v: &Value| v["focus"].as_bool().unwrap_or(false) && (v["field"].as_bool().unwrap_or(false) || v["frame"].as_bool().unwrap_or(false)));
                    match msg::focused_refusal(field.as_ref(), paste) {
                        Some(refusal) => {
                            let _ = p.send_event(Ev::Agent { run, ev: AgentEv::Result(ActionResult::failed(refusal)) });
                        }
                        None => {
                            let field = field.unwrap_or(json!({}));
                            let _ = p.send_event(Ev::AgentType { run, tab, text: text.clone(), plain: plain.clone(),
                                                                 paste_js: paste_js.clone(), format, submit, field });
                        }
                    }
                });
            }
            Step::Select { target: Target::Id(i), value } => {
                let js = call(pagejs::SELECT_OPTION, &[json!(i), json!(value)]);
                self.agent_js(tab, &js, |raw| {
                    let (text, ok) = msg::selected(raw.as_deref());
                    AgentEv::Result(if ok { ActionResult::settled(text) } else { ActionResult::failed(text) })
                });
            }
            Step::PressKey { key } => {
                let done = msg::pressed(&key);
                self.press_for_agent(tab, key, done, false, approval);
            }
            Step::Scroll { up, pages } => {
                let js = call(pagejs::SCROLL, &[json!(if up { "up" } else { "down" }), json!(pages)]);
                self.agent_js(tab, &js, move |raw| AgentEv::Result(match msg::scrolled(up, raw.as_deref()) {
                    Ok(t) => ActionResult::instant(t),
                    Err(e) => ActionResult::failed(e),
                }));
            }
            Step::Extract => {
                self.agent_js(tab, pagejs::FULL_TEXT, move |raw| AgentEv::Result(match msg::extracted(raw.as_deref(), &url) {
                    Ok(t) => ActionResult::instant(t),
                    Err(e) => ActionResult::failed(e),
                }));
            }
            Step::Back | Step::Forward => {
                let back = matches!(step, Step::Back);
                if let Some(v) = self.tab_view(tab) {
                    let _ = v.evaluate_script(if back { "history.back()" } else { "history.forward()" });
                }
                self.agent_result(ActionResult::settled(if back { "Went back." } else { "Went forward." }));
            }
            Step::Wait { seconds } => {
                self.agent_later((seconds * 1000.0) as u64, AgentEv::Result(ActionResult::settled(msg::waited(seconds))));
            }
            Step::NewTab { url } => {
                let target = url.map(|u| crate::store::to_url(&self.store.lock().unwrap(), &u));
                self.new_tab(target, false);
                let id = self.tabs.last().map(|t| t.id as TabId).unwrap_or(tab);
                self.agent_result(ActionResult::settled("Opened a new tab.").with_tab(id));
            }
            Step::SwitchTab { index, tab: t } => {
                let asleep = self.tab_view(t).is_none();
                self.select_id(t);
                // a tab that was asleep is loading again: wait for it before looking
                let result = if asleep { ActionResult::settled(msg::switched(index)) } else { ActionResult::instant(msg::switched(index)) };
                self.agent_result(result.with_tab(t));
            }
            Step::CloseTab => {
                if let Some(i) = self.tabs.iter().position(|t| t.id as TabId == tab) {
                    self.close(i);
                }
                let now = self.tabs.get(self.active).map(|t| t.id as TabId).unwrap_or(0);
                self.agent_result(ActionResult::instant("Closed the tab.").with_tab(now));
            }
            Step::GroupTabs { .. } | Step::GroupBySite | Step::UngroupTabs { .. } | Step::Watch(_) | Step::StopWatch { .. } => {
                // tab groups and watches are implemented by features (platform, automations)
                let r = self.features_agent_step(tab, &step).unwrap_or_else(|| ActionResult::failed(
                    if matches!(step, Step::Watch(_) | Step::StopWatch { .. }) {
                        "Background automations aren't connected in this version of Pelagic yet."
                    } else {
                        "Tab groups aren't in this version of Pelagic yet; carry on without them."
                    }));
                self.agent_result(r);
            }
            Step::Select { .. } | Step::AskUser { .. } | Step::Done { .. } => {
                self.agent_result(ActionResult::failed("That step can't run here."));
            }
        }
    }

    /// Second half of typing into the focused field: the field passed the safety check.
    pub fn agent_type(&mut self, tab: TabId, text: String, plain: String, paste_js: String, format: Option<TextFormat>,
                      submit: bool, field: Value) {
        let Some(view) = self.tab_view(tab) else { return };
        let p = self.proxy.clone();
        let run = self.agent_run;
        if let Some(fmt) = format {
            let len = plain.chars().count();
            let _ = view.evaluate_script_with_callback(&paste_js, move |raw| {
                let r = match msg::pasted(unwrap(&raw).as_deref(), len, fmt, &field) {
                    Ok(t) => ActionResult::settled(t),
                    Err(e) => ActionResult::failed(e),
                };
                let _ = p.send_event(Ev::Agent { run, ev: AgentEv::Result(r) });
            });
        } else {
            let done_text = msg::typed_focused(&text, &field, submit);
            devtools::insert_text(view, &text, move |r| {
                let result = r.map(|()| done_text).map_err(|e| format!("Typing failed: {e}"));
                let _ = p.send_event(Ev::Agent { run, ev: AgentEv::Typed { tab, submit, result } });
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_for_paste() {
        let h = md_to_html("**Summary:** two parts\n\n- first\n- *second*");
        assert!(h.contains("<strong>Summary:</strong>"), "{h}");
        assert!(h.contains("<li>first</li>") && h.contains("<em>second</em>"), "{h}");
        assert_eq!(html_to_plain("<p>Hello <b>there</b></p>"), "Hello there");
        assert_eq!(unwrap("\"{\\\"ok\\\":true}\""), Some("{\"ok\":true}".into()));
        assert_eq!(unwrap("3"), Some("3".into()));
        assert_eq!(unwrap("null"), None);
    }
}
