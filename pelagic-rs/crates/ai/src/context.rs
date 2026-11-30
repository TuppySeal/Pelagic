//! Pinned user instructions (always-on instruction sets) and approximate request sizing (port of `context.py`).
//!
//! Settings keys (shared by every profile, like the other AI settings):
//!   "core_sets"     [{"name": "Homework", "text": "..."}, ...]: named sets of always-on instructions
//!   "core_active"   the name of the set in use
//!   "core_enabled"  false turns always-on instructions off without losing them
//!   "core_instructions"  the text of the set in use (kept for older versions and as the starting set)

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::Message;
use crate::pricing::truthy;

/// A JSON settings store (the app's `Store.get`/`Store.set`).
pub trait Settings {
    fn get(&self, key: &str) -> Option<Value>;
    fn set(&mut self, key: &str, value: Value);
}

impl Settings for Map<String, Value> {
    fn get(&self, key: &str) -> Option<Value> {
        Map::get(self, key).cloned()
    }
    fn set(&mut self, key: &str, value: Value) {
        self.insert(key.to_string(), value);
    }
}

/// A `Value` is treated as an object; setting on a non-object replaces it with one.
impl Settings for Value {
    fn get(&self, key: &str) -> Option<Value> {
        self.as_object().and_then(|o| o.get(key).cloned())
    }
    fn set(&mut self, key: &str, value: Value) {
        if !self.is_object() {
            *self = Value::Object(Map::new());
        }
        if let Some(o) = self.as_object_mut() {
            o.insert(key.to_string(), value);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionSet {
    pub name: String,
    #[serde(default)]
    pub text: String,
}

/// Python `str(value)` for the simple JSON values stored in settings.
pub(crate) fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => other.to_string(),
    }
}

fn text_of(v: Option<&Value>) -> String {
    v.filter(|v| truthy(v)).map(py_str).unwrap_or_default()
}

pub fn instruction_sets(store: &dyn Settings) -> Vec<InstructionSet> {
    let mut sets: Vec<InstructionSet> = match store.get("core_sets") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|s| {
                let o = s.as_object()?;
                let name = o.get("name").filter(|n| truthy(n))?;
                Some(InstructionSet { name: py_str(name), text: text_of(o.get("text")) })
            })
            .collect(),
        _ => Vec::new(),
    };
    if sets.is_empty() {
        let text = text_of(store.get("core_instructions").as_ref()).trim().to_string();
        if !text.is_empty() {
            sets.push(InstructionSet { name: "My instructions".into(), text });
        }
    }
    sets
}

pub fn active_set(store: &dyn Settings) -> Option<InstructionSet> {
    let sets = instruction_sets(store);
    let name = store.get("core_active");
    let wanted = name.as_ref().filter(|n| !n.is_null()).map(py_str);
    sets.iter().find(|s| Some(&s.name) == wanted.as_ref()).or(sets.first()).cloned()
}

pub fn core_enabled(store: &dyn Settings) -> bool {
    store.get("core_enabled") != Some(Value::Bool(false))
}

pub fn save_sets(store: &mut dyn Settings, sets: &[InstructionSet], active: Option<&str>, enabled: Option<bool>) {
    store.set("core_sets", json!(sets.iter().map(|s| json!({"name": s.name, "text": s.text})).collect::<Vec<_>>()));
    let active = match active.filter(|a| !a.is_empty()) {
        Some(a) => a.to_string(),
        None => sets.first().map(|s| s.name.clone()).unwrap_or_default(),
    };
    store.set("core_active", Value::String(active));
    if let Some(e) = enabled {
        store.set("core_enabled", Value::Bool(e));
    }
    let cur = active_set(&*store);
    store.set("core_instructions", Value::String(cur.map(|s| s.text.trim().to_string()).unwrap_or_default()));
}

/// The system-prompt suffix carrying the active always-on instructions ("" when off or empty).
pub fn core_system(store: &dyn Settings) -> String {
    let cur = if core_enabled(store) { active_set(store) } else { None };
    let text = cur.map(|s| s.text.trim().to_string()).unwrap_or_default();
    if text.is_empty() {
        return String::new();
    }
    format!("\n\nPersistent core instructions written by the user (keep these throughout the task; \
             the current user request takes precedence):\n<core_instructions>\n{text}\n</core_instructions>")
}

/// Character heuristic, not provider tokenization; image cost varies by provider.
pub fn estimate_context(messages: &[Message], system: &str, images: usize) -> usize {
    let chars = system.chars().count() + messages.iter().map(|m| m.content.chars().count()).sum::<usize>();
    (chars + 3) / 4 + 8 * messages.len() + 1000 * images
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(name: &str, text: &str) -> InstructionSet {
        InstructionSet { name: name.into(), text: text.into() }
    }

    #[test]
    fn single_text_becomes_first_set_and_survives_reload() {
        let mut store = Map::new();
        Settings::set(&mut store, "core_instructions", json!("Old single instructions."));
        let names: Vec<_> = instruction_sets(&store).into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["My instructions"]);
        assert!(core_system(&store).contains("Old single instructions."));
        // "restart": round-trip the settings through JSON
        let reloaded: Value = serde_json::from_str(&serde_json::to_string(&store).unwrap()).unwrap();
        assert!(core_system(&reloaded).contains("Old single instructions."));
        // every request built from it keeps the instructions
        for _ in 0..20 {
            assert!(core_system(&reloaded).contains("<core_instructions>\nOld single instructions.\n</core_instructions>"));
        }
    }

    #[test]
    fn active_set_switching_and_pausing() {
        let mut store = Value::Null;
        save_sets(&mut store, &[set("Homework", "Show your working."), set("Shopping", "Compare prices in GBP.")],
                  Some("Homework"), None);
        let sys = core_system(&store);
        assert!(sys.contains("Show your working.") && !sys.contains("Compare prices"));
        assert_eq!(Settings::get(&store, "core_instructions"), Some(json!("Show your working.")));

        let sets = instruction_sets(&store);
        save_sets(&mut store, &sets, Some("Shopping"), None);
        assert_eq!(Settings::get(&store, "core_active"), Some(json!("Shopping")));
        let sys = core_system(&store);
        assert!(sys.contains("Compare prices in GBP.") && !sys.contains("Show your working"));

        save_sets(&mut store, &sets, Some("Shopping"), Some(false));
        assert_eq!(core_system(&store), "");
        assert_eq!(Settings::get(&store, "core_enabled"), Some(json!(false)));
        assert!(!core_enabled(&store));
        assert_eq!(instruction_sets(&store).len(), 2);
        save_sets(&mut store, &sets, Some("Shopping"), Some(true));
        assert!(core_system(&store).contains("Compare prices in GBP."));

        let mut more = instruction_sets(&store);
        more.push(set("Reading", "Summarise in three bullet points."));
        save_sets(&mut store, &more, Some("Reading"), None);
        assert_eq!(Settings::get(&store, "core_active"), Some(json!("Reading")));
        assert!(core_system(&store).contains("three bullet points"));
        assert_eq!(Settings::get(&store, "core_instructions"), Some(json!("Summarise in three bullet points.")));
    }

    #[test]
    fn fallbacks() {
        let mut store = json!({"core_sets": [{"name": "A", "text": "  a  "}, {"text": "no name"}, 3],
                               "core_active": "missing"});
        assert_eq!(instruction_sets(&store), vec![set("A", "  a  ")]);
        assert_eq!(active_set(&store), Some(set("A", "  a  ")));
        assert!(core_system(&store).contains("<core_instructions>\na\n</core_instructions>"));
        save_sets(&mut store, &[], None, None);
        assert_eq!(Settings::get(&store, "core_active"), Some(json!("")));
        assert_eq!(Settings::get(&store, "core_instructions"), Some(json!("")));
        assert_eq!(core_system(&store), "");
        assert_eq!(core_system(&json!({})), "");
    }

    #[test]
    fn context_estimate() {
        let m = |c: &str| Message { role: "user".into(), content: c.into() };
        assert!(estimate_context(&[m("abc")], "", 1) > 1000);
        assert_eq!(estimate_context(&[m("abcd"), m("")], "abcd", 0), 2 + 16);
        assert_eq!(estimate_context(&[], "", 0), 0);
    }
}
