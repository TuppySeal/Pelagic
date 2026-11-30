//! Pelagic Local: a rule-based command interpreter for basic browser tasks. No model, no network, zero tokens.
//! Port of `localai.py`: `parse(text, current_url)` → [`Plan`].

use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

use crate::pyjson::{take, title};

pub const SITES: &[(&str, &str)] = &[
    ("youtube", "https://www.youtube.com"), ("google", "https://www.google.com"), ("gmail", "https://mail.google.com"),
    ("github", "https://github.com"), ("reddit", "https://www.reddit.com"), ("wikipedia", "https://en.wikipedia.org"),
    ("amazon", "https://www.amazon.com"), ("twitter", "https://x.com"), ("x", "https://x.com"),
    ("facebook", "https://www.facebook.com"), ("instagram", "https://www.instagram.com"),
    ("netflix", "https://www.netflix.com"), ("twitch", "https://www.twitch.tv"), ("linkedin", "https://www.linkedin.com"),
    ("ebay", "https://www.ebay.com"), ("stackoverflow", "https://stackoverflow.com"),
    ("stack overflow", "https://stackoverflow.com"), ("hacker news", "https://news.ycombinator.com"),
    ("hackernews", "https://news.ycombinator.com"), ("maps", "https://maps.google.com"),
    ("google maps", "https://maps.google.com"), ("chatgpt", "https://chatgpt.com"), ("claude", "https://claude.ai"),
    ("gemini", "https://gemini.google.com"), ("spotify", "https://open.spotify.com"),
    ("discord", "https://discord.com/app"), ("drive", "https://drive.google.com"),
    ("google drive", "https://drive.google.com"), ("calendar", "https://calendar.google.com"),
    ("news", "https://news.google.com"), ("weather", "https://weather.com"), ("roblox", "https://www.roblox.com"),
    ("duckduckgo", "https://duckduckgo.com"), ("bing", "https://www.bing.com"),
];

pub const SEARCH_SITES: &[(&str, &str)] = &[
    ("youtube", "https://www.youtube.com/results?search_query=%s"), ("amazon", "https://www.amazon.com/s?k=%s"),
    ("wikipedia", "https://en.wikipedia.org/w/index.php?search=%s"), ("github", "https://github.com/search?q=%s"),
    ("reddit", "https://www.reddit.com/search/?q=%s"), ("google", "https://www.google.com/search?q=%s"),
    ("ebay", "https://www.ebay.com/sch/i.html?_nkw=%s"), ("maps", "https://www.google.com/maps/search/%s"),
    ("google maps", "https://www.google.com/maps/search/%s"), ("stackoverflow", "https://stackoverflow.com/search?q=%s"),
    ("stack overflow", "https://stackoverflow.com/search?q=%s"), ("bing", "https://www.bing.com/search?q=%s"),
    ("duckduckgo", "https://duckduckgo.com/?q=%s"), ("twitter", "https://x.com/search?q=%s"),
    ("x", "https://x.com/search?q=%s"),
];

pub const HELP: &str = "**Pelagic Local** runs simple commands with no AI and no tokens. Chain steps with \u{201c}then\u{201d}.

- `open youtube` · `go to example.com` · `search for cute cats` · `search cats on youtube`
- `click Sign in` · `type hello in Search` · `fill Email with me@x.com and submit` · `select Two in Size`
- `scroll down` · `scroll up 2` · `scroll to bottom` · `back` · `forward` · `reload`
- `press Enter` · `wait 3 seconds` · `new tab` · `close tab` · `bookmark this` · `zoom in` · `read this page`
- `find price on this page`

**Repeat until something happens** (runs quietly in the background, wakes you only when it matches):
- `refresh every 30 seconds until \"in stock\" appears and notify me`
- `watch this page every 5 minutes for \"sale\"`
- `check https://example.com every 10 minutes when price drops below 50`
- `reload every minute until the page changes`
- `click Refresh every 20 seconds until \"Confirmed\" appears and open the page`
- Add `and ask ai` to have the AI look at the page once, only after the match.";

/// One local step: `action` is a Step action name or one of reload, bookmark, zoom, find.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalStep {
    pub action: String,
    pub args: Map<String, Value>,
}

impl LocalStep {
    fn new(action: &str, args: Value) -> LocalStep {
        LocalStep { action: action.into(), args: args.as_object().cloned().unwrap_or_default() }
    }
    pub fn to_json(&self) -> Value {
        json!({"action": self.action, "args": self.args})
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WatchSpec {
    pub name: String,
    pub url: String,
    pub every: f64,
    pub condition: Option<Value>,
    pub steps: Vec<LocalStep>,
    pub then: Vec<String>,
    pub repeat: bool,
    pub reload: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    Help,
    Unknown { msg: String },
    Steps(Vec<LocalStep>),
    Watch(WatchSpec),
}

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

macro_rules! rx {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| re(&$pat));
    };
}

const Q: &str = r#"["“”'‘’]?"#;
const QUOTES: &[char] = &['"', '“', '”', '\'', '‘', '’'];

fn unit(u: &str) -> Option<f64> {
    Some(match u {
        "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
        "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
        _ => return None,
    })
}

fn key_name(k: &str) -> Option<&'static str> {
    Some(match k {
        "enter" | "return" => "Enter",
        "tab" => "Tab",
        "escape" | "esc" => "Escape",
        "space" => "Space",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "home" => "Home",
        "end" => "End",
        "page down" | "pagedown" => "PageDown",
        "page up" | "pageup" => "PageUp",
        "arrow down" | "down" => "ArrowDown",
        "arrow up" | "up" => "ArrowUp",
        "arrow left" | "left" => "ArrowLeft",
        "arrow right" | "right" => "ArrowRight",
        _ => return None,
    })
}

rx!(EVERY, r"(?i)\bevery\s+(?:(\d+(?:\.\d+)?)\s*)?(seconds?|secs?|s|minutes?|mins?|m|hours?|hrs?|h)\b");
rx!(HOST, r"(?i)^(https?://\S+|localhost(:\d+)?(/\S*)?|(\d{1,3}\.){3}\d{1,3}(:\d+)?(/\S*)?|[\w-]+(\.[\w-]+)+(/\S*)?)$");
rx!(HTTP, r"(?i)^https?://");
rx!(CLEAN_SUFFIX, r"(?i)\s+(?:button|link|field|box|input|bar|tab)$");
rx!(SPLIT, r"(?i)\s*(?:,\s*)?(?:\band\s+then\b|\bthen\b|;|\bafter\s+that\b)\s*|\s+and\s+(?P<kw>(?:click|press|type|scroll|open|go|search|fill|select|wait|reload|refresh)\b)");

fn strip_quotes(s: &str) -> &str {
    s.trim_matches(QUOTES)
}

fn clean(s: &str) -> String {
    let s = strip_quotes(s.trim()).trim();
    CLEAN_SUFFIX.replace(s, "").trim().to_string()
}

/// A known site name or something that looks like a host → its URL.
pub fn site_url(name: &str) -> Option<String> {
    let n = name.trim().to_lowercase();
    let n = n.trim_end_matches('.');
    if let Some((_, u)) = SITES.iter().find(|(k, _)| *k == n) {
        return Some(u.to_string());
    }
    let u = name.trim();
    if HOST.is_match(u) {
        return Some(if HTTP.is_match(u) { u.to_string() } else { format!("https://{u}") });
    }
    None
}

fn split(text: &str) -> Vec<String> {
    let text = text.trim();
    let mut parts = vec![];
    let mut start = 0;
    let mut pos = 0;
    while pos <= text.len() {
        let Some(c) = SPLIT.captures_at(text, pos) else { break };
        let m = c.get(0).unwrap();
        parts.push(&text[start..m.start()]);
        // The keyword after "and" is lookahead in Python: it stays in the next part.
        let end = c.name("kw").map(|k| k.start()).unwrap_or(m.end());
        start = end;
        pos = if end > m.start() { end } else { m.end().max(m.start() + 1) };
    }
    parts.push(&text[start..]);
    parts.into_iter().map(|p| p.trim_matches([' ', ',', '.']).to_string()).filter(|p| !p.is_empty()).collect()
}

/// Python `urllib.parse.quote` (safe "/").
fn quote(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

rx!(BACK, r"^(?:please\s+)?(?:go\s+)?back$");
rx!(FORWARD, r"^(?:go\s+)?forward$");
rx!(RELOAD, r"^(?:reload|refresh)(?:\s+(?:the\s+)?(?:page|tab|site))?$");
rx!(SCROLL_END, r"^scroll\s+(?:all\s+the\s+way\s+)?(?:to\s+(?:the\s+)?)?(top|bottom)$");
rx!(SCROLL, r"^scroll\s+(down|up)(?:\s+(?:by\s+)?(\d+(?:\.\d+)?)(?:\s*(?:pages?|screens?))?)?$");
rx!(PRESS, r"^press\s+(?:the\s+)?(?:key\s+)?([\w +]+)$");
rx!(COMBO, r"^(?:ctrl|control|shift|alt)\s*\+\s*\w$");
rx!(WAIT, r"^(?:wait|pause|sleep)\s+(?:for\s+)?(\d+(?:\.\d+)?)\s*(\w+)?$");
rx!(NEW_TAB, r"^new\s+tab$");
rx!(NEW_TAB_AT, r"(?i)^(?:new\s+tab|open\s+(?:a\s+)?new\s+tab)\s+(?:with\s+|at\s+|to\s+)?(.+)$");
rx!(CLOSE_TAB, r"^close\s+(?:this\s+)?tab$");
rx!(BOOKMARK, r"^bookmark(?:\s+this)?(?:\s+page)?$");
rx!(ZOOM, r"^zoom\s+(in|out|reset)$");
rx!(EXTRACT, r"^(?:read|extract|get\s+the\s+text\s+of|show\s+me\s+the\s+text\s+of)(?:\s+(?:this|the))?(?:\s+page)?$");
rx!(FIND, format!(r"(?i)^(?:find|search\s+for|look\s+for)\s+{Q}(.+?){Q}\s+(?:on|in)\s+(?:this\s+|the\s+)?page$"));
rx!(SUBMIT, r"(?i)^(.*?)\s+(?:and\s+)?(?:then\s+)?(?:submit|press\s+enter|hit\s+enter)$");
rx!(TYPE, format!(r"(?i)^(?:type|enter|write|input)\s+{Q}(.+?){Q}\s+(?:in|into|on)\s+(?:the\s+)?{Q}(.+?){Q}$"));
rx!(FILL, format!(r"(?i)^fill(?:\s+in)?\s+(?:the\s+)?{Q}(.+?){Q}\s+with\s+{Q}(.+?){Q}$"));
rx!(SELECT, format!(r"(?i)^(?:select|choose|pick)\s+{Q}(.+?){Q}\s+(?:in|from)\s+(?:the\s+)?{Q}(.+?){Q}$"));
rx!(CLICK, format!(r"(?i)^(?:click|tap|hit|press)\s+(?:on\s+)?(?:the\s+)?(?:button\s+|link\s+)?{Q}(.+?){Q}$"));
rx!(SEARCH, format!(r"(?i)^(?:search|look\s+up|google|find)\s+(?:for\s+)?{Q}(.+?){Q}(?:\s+(?:on|in|at)\s+(.+))?$"));
rx!(OPEN, r"(?i)^(?:open|go\s+to|goto|visit|navigate\s+to|launch|load|take\s+me\s+to)\s+(?:the\s+)?(.+)$");

/// One clause → step, or None if not understood.
fn clause(c: &str) -> Option<LocalStep> {
    let low = c.trim().to_lowercase();
    let low = low.as_str();
    if BACK.is_match(low) {
        return Some(LocalStep::new("back", json!({})));
    }
    if FORWARD.is_match(low) {
        return Some(LocalStep::new("forward", json!({})));
    }
    if RELOAD.is_match(low) {
        return Some(LocalStep::new("reload", json!({})));
    }
    if let Some(m) = SCROLL_END.captures(low) {
        return Some(LocalStep::new("scroll", json!({"direction": if &m[1] == "top" { "up" } else { "down" }, "pages": 60})));
    }
    if let Some(m) = SCROLL.captures(low) {
        let pages: f64 = m.get(2).map(|p| p.as_str().parse().unwrap_or(1.0)).unwrap_or(1.0);
        return Some(LocalStep::new("scroll", json!({"direction": &m[1], "pages": pages})));
    }
    if let Some(m) = PRESS.captures(low) {
        let key = m[1].trim();
        if let Some(k) = key_name(key) {
            return Some(LocalStep::new("press_key", json!({"key": k})));
        }
        if COMBO.is_match(key) {
            let k: String = key.chars().filter(|c| !c.is_whitespace()).collect();
            return Some(LocalStep::new("press_key", json!({"key": title(&k).replace("Ctrl", "Control")})));
        }
    }
    if let Some(m) = WAIT.captures(low) {
        let n: f64 = m[1].parse().unwrap_or(0.0);
        let u = m.get(2).map(|u| u.as_str()).unwrap_or("s");
        return Some(LocalStep::new("wait", json!({"seconds": n * unit(u).unwrap_or(1.0)})));
    }
    if NEW_TAB.is_match(low) {
        return Some(LocalStep::new("new_tab", json!({})));
    }
    if let Some(m) = NEW_TAB_AT.captures(c) {
        return site_url(&m[1]).map(|url| LocalStep::new("new_tab", json!({"url": url})));
    }
    if CLOSE_TAB.is_match(low) {
        return Some(LocalStep::new("close_tab", json!({})));
    }
    if BOOKMARK.is_match(low) {
        return Some(LocalStep::new("bookmark", json!({})));
    }
    if let Some(m) = ZOOM.captures(low) {
        return Some(LocalStep::new("zoom", json!({"direction": &m[1]})));
    }
    if EXTRACT.is_match(low) {
        return Some(LocalStep::new("extract", json!({})));
    }
    if let Some(m) = FIND.captures(c) {
        return Some(LocalStep::new("find", json!({"text": &m[1]})));
    }
    // type / fill
    let (mut body, mut submit) = (c.to_string(), false);
    if let Some(m) = SUBMIT.captures(c) {
        body = m[1].to_string();
        submit = true;
    }
    if let Some(m) = TYPE.captures(&body) {
        return Some(LocalStep::new("type", json!({"target": clean(&m[2]), "text": strip_quotes(&m[1]), "submit": submit})));
    }
    if let Some(m) = FILL.captures(&body) {
        return Some(LocalStep::new("type", json!({"target": clean(&m[1]), "text": strip_quotes(&m[2]), "submit": submit})));
    }
    if let Some(m) = SELECT.captures(c) {
        return Some(LocalStep::new("select", json!({"target": clean(&m[2]), "value": strip_quotes(&m[1])})));
    }
    if let Some(m) = CLICK.captures(c) {
        return Some(LocalStep::new("click", json!({"target": clean(&m[1])})));
    }
    // search (with optional site)
    if let Some(m) = SEARCH.captures(c) {
        let q = m[1].trim();
        let site = m.get(2).map(|s| s.as_str().trim().to_lowercase()).unwrap_or_default();
        if let Some((_, tpl)) = SEARCH_SITES.iter().find(|(k, _)| !site.is_empty() && *k == site) {
            return Some(LocalStep::new("navigate", json!({"url": tpl.replace("%s", &quote(q))})));
        }
        let query = if site.is_empty() { q.to_string() } else { format!("{q} {site}") };
        return Some(LocalStep::new("search", json!({"query": query})));
    }
    // open / go to
    if let Some(m) = OPEN.captures(c) {
        let what = strip_quotes(m[1].trim());
        return Some(match site_url(what) {
            Some(url) => LocalStep::new("navigate", json!({"url": url})),
            None => LocalStep::new("search", json!({"query": what})),
        });
    }
    if HOST.is_match(c.trim()) {
        return Some(LocalStep::new("navigate", json!({"url": site_url(c.trim())})));
    }
    None
}

/// Steps for the text, or Err(the clause that was not understood).
pub fn parse_steps(text: &str) -> Result<Vec<LocalStep>, String> {
    split(text).into_iter().map(|part| clause(&part).ok_or(part)).collect()
}

rx!(NUM_BELOW, r"(?i)(?:(\w+)\s+)?(?:drops?\s+|goes?\s+|falls?\s+|gets?\s+|is\s+|becomes?\s+)?(?:below|under|less\s+than|lower\s+than|<)\s*\$?(\d+(?:[.,]\d+)?)");
rx!(NUM_ABOVE, r"(?i)(?:(\w+)\s+)?(?:rises?\s+|goes?\s+|gets?\s+|is\s+|becomes?\s+)?(?:above|over|more\s+than|greater\s+than|higher\s+than|>)\s*\$?(\d+(?:[.,]\d+)?)");
rx!(GONE, format!(r"(?i)(?:until|when|if|for|once)\s+(?:the\s+page\s+(?:shows|says|contains)\s+)?{Q}(.+?){Q}\s+(?:disappears?|is\s+gone|goes\s+away|vanishes)"));
rx!(CHANGED, r"(?i)(?:until|when|if|once)\s+(?:the\s+)?(?:page|site|it|something|anything)\s+(?:changes?|updates?|is\s+different)|\bany\s+change\b|\bchanges?\b");
rx!(APPEARS, format!(r"(?i)(?:until|when|if|once)\s+(?:the\s+page\s+(?:shows|says|contains)\s+)?{Q}(.+?){Q}\s+(?:appears?|shows?(?:\s+up)?|is\s+(?:there|available|visible|in\s+stock|back)|contains?|exists?|comes?\s+up|loads?)"));
rx!(FOR_TEXT, r#"(?i)(?:for|until|when|says)\s+["“”'‘’]?([^"“”'‘’]+?)["“”'‘’]?(?:\s+(?:and|then|,)\b|$)"#);
rx!(ARTICLE, r"(?i)^(?:a|an|the|me|us)\b");

fn number_condition(m: regex::Captures, op: &str) -> Value {
    let near = m.get(1).map(|n| n.as_str())
        .filter(|n| ["price", "cost", "score", "count"].contains(&n.to_lowercase().as_str()));
    let num: f64 = m[2].replace(',', "").parse().unwrap_or(0.0);
    let mut c = json!({"type": "number", "op": op, "num": num});
    if let Some(n) = near {
        c["near"] = json!(n);
    }
    c
}

/// A wake-up condition from the text after (or before) "every N ...".
fn parse_condition(a: &str) -> Option<Value> {
    if let Some(m) = NUM_BELOW.captures(a) {
        return Some(number_condition(m, "<"));
    }
    if let Some(m) = NUM_ABOVE.captures(a) {
        return Some(number_condition(m, ">"));
    }
    if let Some(m) = GONE.captures(a) {
        return Some(json!({"type": "gone", "value": m[1].trim()}));
    }
    if CHANGED.is_match(a) {
        return Some(json!({"type": "changed"}));
    }
    if let Some(m) = APPEARS.captures(a) {
        return Some(json!({"type": "text", "value": m[1].trim()}));
    }
    if let Some(m) = FOR_TEXT.captures(a) {
        if !ARTICLE.is_match(m[1].trim()) {
            return Some(json!({"type": "text", "value": m[1].trim()}));
        }
    }
    None
}

rx!(T_NOTIFY, r"(?i)\b(notify|tell|alert|ping|let\s+me\s+know|message|remind)\b");
rx!(T_BEEP, r"(?i)\b(beep|sound|ring)\b");
rx!(T_OPEN, r"(?i)\b(open\s+(?:it|the\s+page|that|the\s+site)|take\s+me\s+there|show\s+me)\b");
rx!(T_ASK, r"(?i)\b(ask\s+(?:the\s+)?ai|summari[sz]e|explain)\b");

fn parse_then(after: &str) -> Vec<String> {
    [(&*T_NOTIFY, "notify"), (&*T_BEEP, "beep"), (&*T_OPEN, "open"), (&*T_ASK, "ask_ai")].iter()
        .filter(|(r, _)| r.is_match(after)).map(|(_, n)| n.to_string()).collect()
}

rx!(PRE_VERB, r"(?i)^(?:please\s+)?(?:watch|monitor|keep\s+checking|check|keep\s+an\s+eye\s+on|poll)\s*");
rx!(PRE_THIS, r"(?i)^(?:this\s+page|the\s+page|this\s+site|it)\s*");
rx!(PRE_URL, r"^(?:https?://\S+|[\w-]+(?:\.[\w-]+)+\S*)");
rx!(PRE_AND, r"(?i)^(?:and\s+|then\s+)");
rx!(PRE_COND, r"(?i)\s*(?:until|when|if|for)\b.*$");
rx!(REPEAT, r"(?i)\b(every\s+time|each\s+time|keep\s+(?:telling|notifying)|repeatedly)\b");
rx!(WWW, r"^https?://(www\.)?");

pub fn parse(text: &str, current_url: &str) -> Plan {
    let t = text.trim();
    if t.is_empty() || ["help", "?", "commands", "what can you do", "what can you do?"].contains(&t.to_lowercase().as_str()) {
        return Plan::Help;
    }
    if let Some(every) = EVERY.captures(t) {
        let m = every.get(0).unwrap();
        let before = t[..m.start()].trim_matches([' ', ',', '.', '-']);
        let after = t[m.end()..].trim_matches([' ', ',', '.']);
        let n: f64 = every.get(1).map(|n| n.as_str().parse().unwrap_or(1.0)).unwrap_or(1.0);
        let sec = n * unit(&every[2].to_lowercase()).unwrap_or(1.0);
        let mut cond = parse_condition(after).or_else(|| parse_condition(before));
        let mut then = parse_then(after);
        if then.is_empty() {
            then = parse_then(before);
        }
        let pre = PRE_VERB.replace(before, "").trim().to_string();
        let mut pre = PRE_THIS.replace(&pre, "").trim_matches([' ', ',']).to_string();
        let mut url = String::new();
        if let Some(um) = PRE_URL.find(&pre) {
            url = site_url(um.as_str()).unwrap_or_default();
            pre = pre[um.end()..].trim_matches([' ', ',']).to_string();
        }
        let pre = PRE_AND.replace(&pre, "").trim().to_string();
        // words that describe the wait condition are not steps
        let pre = PRE_COND.replace(&pre, "").trim_matches([' ', ',']).to_string();
        let mut steps = if pre.is_empty() { vec![] } else {
            match parse_steps(&pre) {
                Ok(s) => s,
                Err(bad) => return Plan::Unknown { msg: format!("I don't understand \u{201c}{bad}\u{201d}. Say \
                                                                 `help` to see what I can do.") },
            }
        };
        if url.is_empty() && steps.first().is_some_and(|s| s.action == "navigate") {
            url = steps[0].args.get("url").and_then(|u| u.as_str()).unwrap_or("").to_string();
            steps.remove(0);
        }
        steps.retain(|s| s.action != "reload");
        let reload = steps.is_empty(); // with steps (e.g. "click Refresh") stay on the page instead of reloading
        if url.is_empty() {
            url = current_url.to_string();
        }
        if !HTTP.is_match(&url) {
            return Plan::Unknown { msg: "Open the page you want to watch first, or include its address.".into() };
        }
        if cond.is_none() && steps.is_empty() {
            cond = Some(json!({"type": "changed"}));
        }
        if cond.is_some() && then.is_empty() {
            then = vec!["notify".into()];
        }
        let repeat = REPEAT.is_match(t);
        let short = WWW.replace(&url, "").to_string();
        return Plan::Watch(WatchSpec {
            name: format!("Watch {}", take(&short, 30)), url, every: sec, condition: cond, steps,
            then: if then.is_empty() { vec!["notify".into()] } else { then }, repeat, reload,
        });
    }
    match parse_steps(t) {
        Ok(steps) => Plan::Steps(steps),
        Err(bad) => Plan::Unknown { msg: format!("I don't understand \u{201c}{bad}\u{201d}. Say `help` to see what I \
                                                  can do \u{2014} or switch to Agent mode for anything open-ended.") },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actions(p: Plan) -> Vec<String> {
        match p {
            Plan::Steps(s) => s.into_iter().map(|s| s.action).collect(),
            other => panic!("{other:?}"),
        }
    }

    fn steps(text: &str) -> Vec<LocalStep> {
        match parse(text, "") {
            Plan::Steps(s) => s,
            other => panic!("{other:?}"),
        }
    }

    // ---- ported from tests/automation_test.py
    #[test]
    fn repeat_until_parsed() {
        let Plan::Watch(w) = parse("refresh every 30 seconds until \"in stock\" appears and notify me", "https://s.test/x")
        else { panic!() };
        assert_eq!(w.every, 30.0);
        assert_eq!(w.condition, Some(json!({"type": "text", "value": "in stock"})));
        assert_eq!(w.then, vec!["notify"]);
        assert_eq!(w.url, "https://s.test/x");
        assert!(w.reload && w.steps.is_empty());
    }

    #[test]
    fn number_watch_parsed() {
        let Plan::Watch(w) = parse("check https://s.test/a every 10 minutes when price drops below 50", "")
        else { panic!() };
        assert_eq!(w.every, 600.0);
        let c = w.condition.unwrap();
        assert_eq!(c["num"].as_f64(), Some(50.0));
        assert_eq!(c["near"], "price");
        assert_eq!(c["op"], "<");
        assert_eq!(w.url, "https://s.test/a");
        assert_eq!(w.name, "Watch s.test/a");
    }

    #[test]
    fn steps_chain() {
        assert_eq!(actions(parse("open youtube then search cats then scroll down 2", "")),
                   vec!["navigate", "search", "scroll"]);
    }

    #[test]
    fn unknown_and_watch_without_page_refused() {
        assert!(matches!(parse("do my homework", ""), Plan::Unknown { .. }));
        assert!(matches!(parse("watch this page every 1 minute for sale", ""), Plan::Unknown { .. }));
    }

    #[test]
    fn runner_steps() {
        let s = steps("type Ada in Your name then click Refresh");
        assert_eq!(s[0].to_json(), json!({"action": "type", "args": {"target": "Your name", "text": "Ada", "submit": false}}));
        assert_eq!(s[1].to_json(), json!({"action": "click", "args": {"target": "Refresh"}}));
    }

    // ---- more clauses
    #[test]
    fn clauses() {
        assert_eq!(parse("help", ""), Plan::Help);
        assert_eq!(parse("  ", ""), Plan::Help);
        let s = steps("fill Email with me@x.com and submit");
        assert_eq!(s[0].args["submit"], true);
        assert_eq!(s[0].args["target"], "Email");
        assert_eq!(s[0].args["text"], "me@x.com");
        assert_eq!(steps("click the Sign in button")[0].args["target"], "Sign in");
        assert_eq!(steps("press ctrl + a")[0].args["key"], "Control+A");
        assert_eq!(steps("press escape")[0].args["key"], "Escape");
        assert_eq!(steps("wait 2 minutes")[0].args["seconds"].as_f64(), Some(120.0));
        assert_eq!(steps("scroll to bottom")[0].args["pages"], 60);
        assert_eq!(steps("search cute cats on youtube")[0].args["url"],
                   "https://www.youtube.com/results?search_query=cute%20cats");
        assert_eq!(steps("go to example.com")[0].args["url"], "https://example.com");
        assert_eq!(steps("open the weather in Paris")[0].action, "search");
        assert_eq!(steps("find \"price\" on this page")[0].to_json(), json!({"action": "find", "args": {"text": "price"}}));
        assert_eq!(steps("select Two in Size")[0].args["value"], "Two");
        assert_eq!(steps("new tab github")[0].args["url"], "https://github.com");
        assert_eq!(actions(parse("click Next and click Submit, then back", "")), vec!["click", "click", "back"]);
        assert_eq!(actions(parse("zoom in; bookmark this; read this page", "")), vec!["zoom", "bookmark", "extract"]);
        assert_eq!(steps("example.org/a")[0].args["url"], "https://example.org/a");
    }

    #[test]
    fn watch_variants() {
        let Plan::Watch(w) = parse("reload every minute until the page changes", "https://a.test") else { panic!() };
        assert_eq!((w.every, w.condition.clone()), (60.0, Some(json!({"type": "changed"}))));
        let Plan::Watch(w) = parse("click Refresh every 20 seconds until \"Confirmed\" appears and open the page",
                                   "https://a.test") else { panic!() };
        assert_eq!(w.steps[0].action, "click");
        assert!(!w.reload);
        assert_eq!(w.then, vec!["open"]);
        let Plan::Watch(w) = parse("watch this page every 5 minutes for \"sale\" and beep every time", "https://a.test")
        else { panic!() };
        assert_eq!(w.condition, Some(json!({"type": "text", "value": "sale"})));
        assert!(w.repeat);
        let Plan::Watch(w) = parse("check every 2 hours until \"Sold out\" disappears", "https://a.test") else { panic!() };
        assert_eq!(w.condition, Some(json!({"type": "gone", "value": "Sold out"})));
        assert_eq!(w.every, 7200.0);
    }
}
