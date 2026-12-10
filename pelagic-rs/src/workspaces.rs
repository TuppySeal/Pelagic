//! Workspaces: named sets of tabs you switch between (tabviews.py in the Python Pelagic).
//!
//! Kept in the settings the way the Python Pelagic keeps them, so a profile moves between the two: "workspaces"
//! (`{name: {"tabs": [addresses], "layout": pins and groups, "current": which one was in front}}`) and "workspace" (the
//! name of the one in use; "Main" until another is made). Manta also keeps each workspace's tab titles ("titles"), so a
//! workspace that is switched to reads well in the strip before its pages load.
//!
//! Switching saves the tabs that are open into the workspace being left and brings up the other one's, asleep (their
//! pages load when they are opened, as after a restart).

use crate::App;
use crate::session::Saved;
use serde_json::{Map, Value, json};

pub const KEY: &str = "workspaces";
pub const CURRENT_KEY: &str = "workspace";
pub const DEFAULT: &str = "Main";
/// A name is cut to this many characters; there are at most this many workspaces.
const NAME_CHARS: usize = 40;
const MAX: usize = 50;
/// How long the "Workspace: …" notice stays up.
const NOTICE_MS: u64 = 2500;

/// What was typed, made fit to be a workspace's name: no control characters, spaces trimmed, not too long.
pub fn clean_name(raw: &str) -> String {
    let one_line: String = raw.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    one_line.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(NAME_CHARS).collect::<String>().trim().to_string()
}

/// The saved workspaces: an object, whatever else is in the settings.
pub fn all(saved: &Value) -> Map<String, Value> {
    saved.as_object().cloned().unwrap_or_default()
}

/// The name of the workspace in use.
pub fn current(saved: &Value) -> String {
    saved.as_str().map(clean_name).filter(|n| !n.is_empty()).unwrap_or_else(|| DEFAULT.to_string())
}

/// The names to offer: the saved ones and the one in use, alphabetically (capitals don't count).
pub fn names(saved: &Map<String, Value>, current: &str) -> Vec<String> {
    let mut names: Vec<String> = saved.keys().cloned().collect();
    if !names.iter().any(|n| n == current) {
        names.push(current.to_string());
    }
    names.sort_by_key(|n| n.to_lowercase());
    names
}

/// A workspace as it is stored.
pub fn entry(saved: &Saved) -> Value {
    json!({"tabs": saved.urls, "titles": saved.titles, "layout": saved.layout, "current": saved.active})
}

/// What a stored workspace holds: the addresses, their titles (only if they fit), the layout and the tab in front.
pub fn contents(entry: &Value) -> (Vec<String>, Vec<String>, Value, usize) {
    let strings = |k: &str| -> Vec<String> {
        entry[k].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
    };
    let urls: Vec<String> = strings("tabs").into_iter().filter(|u| crate::session::restorable(u)).collect();
    let all = strings("tabs").len();
    let titles = if all == urls.len() { strings("titles") } else { vec![] };
    (urls, titles, entry["layout"].clone(), entry["current"].as_u64().unwrap_or(0) as usize)
}

impl App {
    /// The tabs that are open, kept in the workspace in use.
    fn workspace_save(&mut self) {
        let snapshot = entry(&self.session_snapshot());
        let mut store = self.store.lock().unwrap();
        let (mut saved, now) = (all(&store.get(KEY)), current(&store.get(CURRENT_KEY)));
        saved.insert(now, snapshot);
        store.set(KEY, Value::Object(saved));
    }

    fn workspace_notice(&mut self, text: &str) {
        self.show_infobar("workspace", text, &[("", "OK")]);
        self.ui().later(NOTICE_MS, |app| app.hide_infobar("workspace"));
    }

    /// Switches to the workspace `name`: the open tabs stay in the one being left, the other one's come up.
    pub(crate) fn workspace_switch(&mut self, name: &str) {
        let name = clean_name(name);
        let (saved, now) = {
            let store = self.store.lock().unwrap();
            (all(&store.get(KEY)), current(&store.get(CURRENT_KEY)))
        };
        if name.is_empty() || name == now || !(saved.contains_key(&name)) {
            return;
        }
        self.workspace_save();
        let target = all(&self.store.lock().unwrap().get(KEY)).remove(&name).unwrap_or(Value::Null);
        let (urls, titles, layout, front) = contents(&target);
        self.replace_tabs(&urls, &titles, &layout, front);
        {
            let mut store = self.store.lock().unwrap();
            store.set(CURRENT_KEY, json!(name));
        }
        self.session_save();
        self.render();
        self.workspace_notice(&format!("Workspace: {name}"));
    }

    /// A new, empty workspace (its name given), and a switch to it. One that exists is just switched to.
    pub(crate) fn workspace_new(&mut self, raw: &str) {
        let name = clean_name(raw);
        if name.is_empty() {
            return;
        }
        let (saved, now) = {
            let store = self.store.lock().unwrap();
            (all(&store.get(KEY)), current(&store.get(CURRENT_KEY)))
        };
        if name == now {
            return;
        }
        if saved.contains_key(&name) {
            return self.workspace_switch(&name);
        }
        if saved.len() >= MAX {
            return self.workspace_notice(&format!("That's as many workspaces as there is room for ({MAX})."));
        }
        self.workspace_save();
        {
            let mut store = self.store.lock().unwrap();
            let mut saved = all(&store.get(KEY));
            saved.insert(name.clone(), json!({"tabs": [], "titles": [], "layout": Value::Null, "current": 0}));
            store.set(KEY, Value::Object(saved));
        }
        self.workspace_switch(&name);
    }

    /// The workspace in use gets another name.
    pub(crate) fn workspace_rename(&mut self, raw: &str) {
        let name = clean_name(raw);
        let (mut saved, now) = {
            let store = self.store.lock().unwrap();
            (all(&store.get(KEY)), current(&store.get(CURRENT_KEY)))
        };
        if name.is_empty() || name == now {
            return;
        }
        if saved.contains_key(&name) {
            return self.workspace_notice(&format!("There's already a workspace called \u{201c}{name}\u{201d}."));
        }
        let kept = saved.remove(&now).unwrap_or_else(|| entry(&self.session_snapshot()));
        saved.insert(name.clone(), kept);
        let mut store = self.store.lock().unwrap();
        store.set(KEY, Value::Object(saved));
        store.set(CURRENT_KEY, json!(name));
        drop(store);
        self.render();
    }

    /// Deletes another workspace and the tabs it holds (the one in use can't be deleted).
    pub(crate) fn workspace_delete(&mut self, raw: &str) {
        let name = clean_name(raw);
        let mut store = self.store.lock().unwrap();
        let (mut saved, now) = (all(&store.get(KEY)), current(&store.get(CURRENT_KEY)));
        if name == now || saved.remove(&name).is_none() {
            return;
        }
        store.set(KEY, Value::Object(saved));
        drop(store);
        self.render();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_fit() {
        assert_eq!(clean_name("  School \n work  "), "School work");
        assert_eq!(clean_name("a\u{0}b\tc"), "a b c");
        assert_eq!(clean_name(&"x".repeat(100)).chars().count(), NAME_CHARS);
        assert_eq!(clean_name("   "), "");
        assert_eq!(clean_name("日本語 ワークスペース"), "日本語 ワークスペース");
    }

    #[test]
    fn the_one_in_use_is_main_until_another_is_made() {
        assert_eq!(current(&Value::Null), DEFAULT);
        assert_eq!(current(&json!("")), DEFAULT);
        assert_eq!(current(&json!(5)), DEFAULT);
        assert_eq!(current(&json!("Games")), "Games");
    }

    #[test]
    fn the_names_include_the_one_in_use_and_sort_without_capitals_counting() {
        let saved = all(&json!({"school": {}, "Games": {}, "alpha": {}}));
        assert_eq!(names(&saved, "Main"), ["alpha", "Games", "Main", "school"]);
        assert_eq!(names(&saved, "Games"), ["alpha", "Games", "school"]);
        assert_eq!(names(&all(&Value::Null), "Main"), ["Main"]);
        assert!(all(&json!([1, 2])).is_empty());
    }

    #[test]
    fn a_workspace_keeps_its_tabs_titles_layout_and_front_tab() {
        let saved = Saved {
            urls: vec!["https://a.example/".into(), "https://b.example/".into()],
            titles: vec!["A".into(), "B".into()],
            active: 1,
            layout: json!({"tabs": [{"pinned": true, "group": null}, {"pinned": false, "group": null}], "groups": {}, "split": null}),
        };
        let e = entry(&saved);
        // the Python Pelagic's keys are all there
        assert_eq!(e["tabs"][1], "https://b.example/");
        assert_eq!(e["current"], 1);
        assert_eq!(e["layout"]["tabs"][0]["pinned"], true);
        let (urls, titles, layout, front) = contents(&e);
        assert_eq!((urls.len(), titles.len(), front), (2, 2, 1));
        assert_eq!(layout["tabs"].as_array().map(|t| t.len()), Some(2));
    }

    #[test]
    fn a_workspace_from_the_python_pelagic_has_no_titles_and_only_web_pages_come_back() {
        let python = json!({"tabs": ["https://a.example/", "atlas://settings", "file:///C:/x", 5, "http://b.example/"],
                            "layout": {"tabs": [], "groups": {}}, "current": 2});
        let (urls, titles, _, front) = contents(&python);
        assert_eq!(urls, ["https://a.example/", "http://b.example/"]);
        assert!(titles.is_empty(), "titles only fit addresses if none was dropped");
        assert_eq!(front, 2);
        let (none, ..) = contents(&Value::Null);
        assert!(none.is_empty());
    }
}
