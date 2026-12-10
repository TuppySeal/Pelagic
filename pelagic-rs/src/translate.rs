//! Translate page (`translate_page` in the Python Pelagic's tools.py): the text of the page on screen is translated
//! in place by the AI service chosen in the panel, a batch at a time, and "Show the original page" puts it back.
//!
//! The page script collects the text nodes (the same ones every time, so the answer can be put back node by node);
//! each different string is sent once. The service gets a JSON array of strings and must answer with an array of the
//! same length. Nothing is sent until a language is picked, and only text that is on the page is.

use crate::App;
use ai::{ChatOptions, Message, Meter, ProviderConfig};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// The languages the menu offers (as in the Python Pelagic).
pub const LANGUAGES: [&str; 18] = [
    "English", "Spanish", "French", "German", "Portuguese", "Italian", "Chinese (Simplified)", "Japanese", "Korean",
    "Arabic", "Hindi", "Russian", "Vietnamese", "Tagalog", "Dutch", "Polish", "Turkish", "Ukrainian",
];

/// About this many characters go to the service in one request.
const BATCH_CHARS: usize = 6000;
/// Requests to the service at the same time.
const PARALLEL: usize = 3;

/// Collects the page's text nodes (not scripts, code, fields) and keeps them for `APPLY_JS`; evaluates to a JSON
/// string holding the texts.
const COLLECT_JS: &str = r#"(function () {
  var SKIP = { SCRIPT:1, STYLE:1, NOSCRIPT:1, CODE:1, PRE:1, TEXTAREA:1, INPUT:1, SELECT:1, OPTION:1, SVG:1 };
  if (!document.body) return '[]';
  var w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, { acceptNode: function (n) {
    var p = n.parentElement; if (!p || SKIP[p.tagName] || p.isContentEditable) return NodeFilter.FILTER_REJECT;
    var t = n.textContent.trim(); if (t.length < 2 || !/[A-Za-zÀ-ɏͰ-῿぀-￯]/.test(t)) return NodeFilter.FILTER_REJECT;
    return NodeFilter.FILTER_ACCEPT; } });
  var nodes = [], texts = [], total = 0;
  while (w.nextNode() && total < 60000) { nodes.push(w.currentNode); texts.push(w.currentNode.textContent); total += w.currentNode.textContent.length; }
  window.__pelagicTr = { nodes: nodes, orig: texts.slice() };
  return JSON.stringify(texts);
})()"#;

/// Puts translated strings in their nodes (keeping each node's own leading and trailing space): `[[node, text], ...]`.
const APPLY_JS: &str = r#"function (changes) {
  var s = window.__pelagicTr; if (!s) return 0;
  for (var i = 0; i < changes.length; i++) {
    var at = changes[i][0], out = changes[i][1], n = s.nodes[at]; if (!n || typeof out !== 'string' || !out.trim()) continue;
    var o = s.orig[at], lead = o.match(/^\s*/)[0], tail = o.match(/\s*$/)[0];
    n.textContent = lead + out.trim() + tail;
  }
  document.documentElement.dataset.pelagicTranslated = '1';
  return changes.length;
}"#;

const RESTORE_JS: &str = r#"(function () { var s = window.__pelagicTr; if (!s) return false;
  for (var i = 0; i < s.nodes.length; i++) s.nodes[i].textContent = s.orig[i];
  delete document.documentElement.dataset.pelagicTranslated; return true; })()"#;

pub fn system_prompt(lang: &str) -> String {
    format!("You translate web page text into {lang}. You get a JSON array of strings. Reply with ONLY a JSON array of \
             the same length, in the same order, each string translated into {lang}. Keep names, numbers, URLs and emoji. \
             Strings already in {lang} stay as they are.")
}

/// The array in the service's answer (it may wrap it in words or a code block), if it has `n` entries.
pub fn parse_array(text: &str, n: usize) -> Option<Vec<String>> {
    let (start, end) = (text.find('[')?, text.rfind(']')?);
    if end < start {
        return None;
    }
    let items: Vec<Value> = serde_json::from_str(&text[start..=end]).ok()?;
    (items.len() == n).then(|| {
        items.into_iter().map(|v| match v {
            Value::String(s) => s,
            Value::Null => String::new(),
            other => other.to_string(),
        }).collect()
    })
}

/// A text without the page source's indentation: trimmed, and no spaces around line breaks.
fn flatten(text: &str) -> String {
    text.trim().split('\n').map(|l| l.trim_matches([' ', '\t', '\r'])).collect::<Vec<_>>().join("\n")
}

/// Each different string once, and the text nodes it stands for. Menus, buttons and table cells repeat.
pub fn distinct_texts(texts: &[String]) -> (Vec<String>, Vec<Vec<usize>>) {
    let mut at: HashMap<String, usize> = HashMap::new();
    let (mut unique, mut nodes): (Vec<String>, Vec<Vec<usize>>) = (vec![], vec![]);
    for (i, t) in texts.iter().enumerate() {
        let key = flatten(t);
        match at.get(&key) {
            Some(&k) => nodes[k].push(i),
            None => {
                at.insert(key.clone(), unique.len());
                unique.push(key);
                nodes.push(vec![i]);
            }
        }
    }
    (unique, nodes)
}

/// The strings in groups of about `BATCH_CHARS` characters: (index of the first, the group).
pub fn batches(texts: &[String]) -> Vec<(usize, Vec<String>)> {
    let (mut out, mut start, mut cur, mut size) = (vec![], 0, Vec::<String>::new(), 0);
    for (i, t) in texts.iter().enumerate() {
        let len = t.chars().count();
        if !cur.is_empty() && size + len > BATCH_CHARS {
            out.push((start, std::mem::take(&mut cur)));
            start = i;
            size = 0;
        }
        cur.push(t.clone());
        size += len;
    }
    if !cur.is_empty() {
        out.push((start, cur));
    }
    out
}

impl App {
    fn notice(&self, text: &str) {
        self.show_infobar("translate", text, &[("", "OK")]);
    }

    /// The menu's "Translate page" (`lang` is the language) and "Show the original page" (`lang` empty).
    pub(crate) fn translate_page(&mut self, lang: &str) {
        let Some((tab, url)) = self.current().map(|t| (t.id, t.url.clone())) else { return };
        let lang = lang.trim().to_string();
        let was = self.more.translated.contains(&tab);
        if lang.is_empty() || was {
            if was {
                self.more.translated.remove(&tab);
                self.more.translate_gen.remove(&tab);
                if let Some(v) = self.tab_webview(tab) {
                    let _ = v.evaluate_script(RESTORE_JS);
                }
                self.render();
                if lang.is_empty() {
                    return self.notice("Showing the original page.");
                }
            } else {
                return self.notice("This page isn't translated.");
            }
        }
        if !(url.starts_with("http://") || url.starts_with("https://")) || url.starts_with(crate::store::INTERNAL_PREFIX) {
            return self.notice("Only web pages can be translated.");
        }
        let (provider, key) = match self.translator() {
            Ok(p) => p,
            Err(e) => return self.notice(&e),
        };
        self.store.lock().unwrap().set("translate_to", json!(lang));
        self.notice(&format!("Translating to {lang} with {}…", provider.name));
        let ui = self.ui();
        let asked = self.tab_webview(tab).is_some_and(|v| {
            v.evaluate_script_with_callback(COLLECT_JS, move |raw| {
                // the script returns JSON.stringify(...), which the web view hands back JSON-encoded once more
                let texts: Vec<String> = serde_json::from_str::<String>(&raw).ok()
                    .and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
                // (the callback can be called again, so it hands over copies)
                let (lang, provider, key) = (lang.clone(), provider.clone(), key.clone());
                ui.run(move |app| app.translate_start(tab, lang, texts, provider, key));
            }).is_ok()
        });
        if !asked {
            self.notice("This page can't be read for translation.");
        }
    }

    /// The service to translate with (the one picked in the panel) and its key.
    fn translator(&self) -> Result<(ai::Provider, String), String> {
        let store = self.store.lock().unwrap();
        if store.get_bool("panel_local", false) {
            return Err("Translating uses an AI service: pick one in the AI panel (Ctrl+Shift+A), not Pelagic Local.".into());
        }
        let cfg = ProviderConfig::from_settings(&store.settings);
        let selected = store.get_str("selected");
        drop(store);
        let Some(p) = ai::find_provider(&cfg, if selected.is_empty() { "gemini" } else { &selected }) else {
            return Err("Pick an AI provider in the AI panel (Ctrl+Shift+A) first.".into());
        };
        let key = ai::resolve_key(self.key_lookup()(&p.id).as_deref(), &p);
        if p.needs_key && key.is_empty() {
            return Err("Translating uses your AI service. Open the AI panel (Ctrl+Shift+A) and add an API key first.".into());
        }
        Ok((p, key))
    }

    fn translate_start(&mut self, tab: u32, lang: String, texts: Vec<String>, provider: ai::Provider, key: String) {
        if self.tab_webview(tab).is_none() {
            return;
        }
        if texts.is_empty() {
            return self.notice("There's no text to translate on this page.");
        }
        let job = self.more.next_gen();
        self.more.translate_gen.insert(tab, job);
        let (unique, nodes) = distinct_texts(&texts);
        let jobs = batches(&unique);
        // (the whole translation is one task in the usage log; its requests count into it and into the session)
        let task_meter = Arc::new(Meter::with_parent(crate::features::privacy::session()));
        let root = self.store.lock().unwrap().root.clone();
        let logged = format!("Translate the page to {lang}");
        let system = system_prompt(&lang);
        let ui = self.ui();
        std::thread::spawn(move || {
            let (total, mut failed) = (jobs.len(), 0usize);
            for group in jobs.chunks(PARALLEL) {
                let answers: Vec<(usize, Option<Vec<String>>)> = std::thread::scope(|scope| {
                    let running: Vec<_> = group.iter().map(|(start, chunk)| {
                        let (provider, key, system, session) = (&provider, &key, &system, &task_meter);
                        scope.spawn(move || {
                            let meter = Meter::with_parent(session.clone());
                            let payload = serde_json::to_string(chunk).unwrap_or_default();
                            let out = ai::chat_with(provider, key, &[Message::user(payload)], &ChatOptions {
                                system, max_tokens: 8000, meter: Some(&meter), once: true, ..Default::default()
                            });
                            (*start, out.ok().and_then(|t| parse_array(&t, chunk.len())))
                        })
                    }).collect();
                    running.into_iter().map(|h| h.join().unwrap_or((0, None))).collect()
                });
                for (start, arr) in answers {
                    match arr {
                        None => failed += 1,
                        Some(arr) => {
                            let changes: Vec<Value> = arr.iter().enumerate()
                                .flat_map(|(k, new)| nodes[start + k].iter().map(move |n| json!([n, new]))).collect();
                            ui.run(move |app| app.translate_apply(tab, job, changes));
                        }
                    }
                }
            }
            let status = if failed == 0 { "done" } else if failed == total { "error" } else { "partial" };
            crate::features::privacy::log_task(&root, "translate", &provider.id, &provider.model, &logged, &task_meter, status);
            ui.run(move |app| app.translate_done(tab, job, &lang, total, failed));
        });
    }

    fn translate_apply(&mut self, tab: u32, job: u64, changes: Vec<Value>) {
        if self.more.translate_gen.get(&tab) != Some(&job) {
            return; // another page, another language, or the original was asked for
        }
        if let Some(v) = self.tab_webview(tab) {
            let _ = v.evaluate_script(&format!("({APPLY_JS})({})", Value::Array(changes)));
            self.more.translated.insert(tab);
            self.render();
        }
    }

    fn translate_done(&mut self, tab: u32, job: u64, lang: &str, total: usize, failed: usize) {
        if self.more.translate_gen.get(&tab) != Some(&job) {
            return;
        }
        self.notice(&if failed == 0 {
            format!("Translated to {lang}. Choose Show the original page in the menu to see it again.")
        } else if failed == total {
            "The translation didn't work: the AI service's answers couldn't be used.".to_string()
        } else {
            format!("Translated most of the page to {lang} ({failed} part(s) failed).")
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_answer_is_found_in_the_service_reply() {
        assert_eq!(parse_array(r#"["Hola","mundo"]"#, 2), Some(s(&["Hola", "mundo"])));
        assert_eq!(parse_array("Here you go:\n```json\n[\"a\", \"b\"]\n```", 2), Some(s(&["a", "b"])));
        assert_eq!(parse_array(r#"["only one"]"#, 2), None, "wrong length");
        assert_eq!(parse_array("no array", 1), None);
        assert_eq!(parse_array(r#"["a", 5, null]"#, 3), Some(s(&["a", "5", ""])));
        assert_eq!(parse_array("] [", 1), None);
    }

    #[test]
    fn each_text_is_sent_once() {
        let texts = s(&["  Home  ", "About", "Home", "About us\n    team", "About us\nteam"]);
        let (unique, nodes) = distinct_texts(&texts);
        assert_eq!(unique, s(&["Home", "About", "About us\nteam"]));
        assert_eq!(nodes, vec![vec![0, 2], vec![1], vec![3, 4]]);
    }

    #[test]
    fn batches_keep_their_places() {
        let one = "x".repeat(2500);
        let texts = vec![one.clone(), one.clone(), one.clone(), "tail".to_string()];
        let b = batches(&texts);
        assert_eq!(b.iter().map(|(start, g)| (*start, g.len())).collect::<Vec<_>>(), vec![(0, 2), (2, 2)]);
        assert!(batches(&[]).is_empty());
        let huge = vec!["y".repeat(BATCH_CHARS * 2), "z".into()];
        assert_eq!(batches(&huge).len(), 2, "a text over the limit gets a request of its own");
    }

    #[test]
    fn scripts_are_what_the_app_calls() {
        assert!(COLLECT_JS.trim_start().starts_with("(function") && COLLECT_JS.trim_end().ends_with("()"));
        assert!(APPLY_JS.trim_start().starts_with("function"), "wrapped in parentheses to be called");
        assert!(system_prompt("French").contains("into French"));
        assert!(LANGUAGES.contains(&"English") && LANGUAGES.len() == 18);
    }
}
