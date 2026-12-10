//! Session restore, pinned tabs and the window's size and place (`save_session` and `closeEvent` in window.py,
//! `open_profile` in profiles.py, `layout_state` / `restore_layout` / `set_pinned` in tabstrip.py).
//!
//! What is kept (in the settings, as the Python Pelagic does): "session" (the web pages that are open, as addresses),
//! "session_layout" (pins and groups, in the Python Pelagic's shape), "session_titles" and "session_active" (so the
//! restored strip reads well and the page that was in front comes back first), "running" (set while the app is open:
//! still set at the next start means it didn't close properly) and "window_state" (size, place, maximized).
//!
//! Restored tabs start asleep (their titles are in the strip, their pages load when they are opened), except the one
//! that was in front: a long session comes back at once and without loading everything.

use crate::store::is_internal;
use crate::{App, Tab};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const KEY: &str = "session";
pub const LAYOUT_KEY: &str = "session_layout";
pub const TITLES_KEY: &str = "session_titles";
pub const ACTIVE_KEY: &str = "session_active";
pub const RUNNING_KEY: &str = "running";
pub const WINDOW_KEY: &str = "window_state";

/// Titles change often on some pages: written at most this often when nothing else did.
const TITLE_WRITE_EVERY: Duration = Duration::from_secs(30);

/// A page worth bringing back: a web page, not one of Pelagic's own.
pub fn restorable(url: &str) -> bool {
    (url.starts_with("http://") || url.starts_with("https://")) && !is_internal(url)
}

/// One tab as the strip has it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TabInfo {
    pub url: String,
    pub title: String,
    pub pinned: bool,
    /// Its group's id.
    pub group: Option<String>,
    pub active: bool,
}

/// One tab group as the strip has it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GroupInfo {
    pub id: String,
    pub name: String,
    pub color: String,
    pub collapsed: bool,
    /// The site of a group made by "group by site".
    pub auto: Option<String>,
}

/// What is written for the next start.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Saved {
    pub urls: Vec<String>,
    pub titles: Vec<String>,
    /// Which of `urls` was in front.
    pub active: usize,
    pub layout: Value,
}

/// The tabs worth keeping, with their pins and groups (only the groups they are in).
pub fn snapshot(tabs: &[TabInfo], groups: &[GroupInfo]) -> Saved {
    let kept: Vec<&TabInfo> = tabs.iter().filter(|t| restorable(&t.url)).collect();
    // in front: that tab; if it isn't kept (a Pelagic page), the nearest kept one before it
    let front = tabs.iter().position(|t| t.active).unwrap_or(0);
    let active = tabs[..(front + 1).min(tabs.len())].iter().filter(|t| restorable(&t.url)).count().saturating_sub(1);
    let used: Vec<&GroupInfo> = groups.iter().filter(|g| kept.iter().any(|t| t.group.as_deref() == Some(&g.id))).collect();
    let mut group_map = serde_json::Map::new();
    for g in &used {
        let mut o = json!({"name": g.name, "color": g.color, "collapsed": g.collapsed});
        if let Some(site) = &g.auto {
            o["auto"] = json!(site);
        }
        group_map.insert(g.id.clone(), o);
    }
    Saved {
        urls: kept.iter().map(|t| t.url.clone()).collect(),
        titles: kept.iter().map(|t| t.title.chars().take(200).collect()).collect(),
        active: active.min(kept.len().saturating_sub(1)),
        layout: json!({
            "tabs": kept.iter().map(|t| json!({"pinned": t.pinned, "group": t.group.as_ref().filter(|g| group_map.contains_key(*g))}))
                .collect::<Vec<_>>(),
            "groups": group_map,
            "split": Value::Null,
        }),
    }
}

/// The pins and groups of a saved layout, if it fits `count` tabs: (pinned, group id) per tab and the groups.
#[allow(clippy::type_complexity)]
pub fn read_layout(layout: &Value, count: usize) -> Option<(Vec<(bool, Option<String>)>, Vec<GroupInfo>)> {
    let rows = layout["tabs"].as_array().filter(|r| r.len() == count)?;
    let groups: Vec<GroupInfo> = layout["groups"].as_object().into_iter().flatten().filter_map(|(id, g)| {
        g.as_object().map(|_| GroupInfo {
            id: id.clone(),
            name: g["name"].as_str().unwrap_or("").to_string(),
            color: g["color"].as_str().unwrap_or("#8a8fa3").to_string(),
            collapsed: g["collapsed"].as_bool().unwrap_or(false),
            auto: g["auto"].as_str().map(String::from),
        })
    }).collect();
    let rows = rows.iter().map(|r| {
        let group = r["group"].as_str().filter(|g| groups.iter().any(|x| x.id == *g)).map(String::from);
        (r["pinned"].as_bool().unwrap_or(false) && group.is_none(), group)
    }).collect();
    Some((rows, groups))
}

// ---------------------------------------------------------------- the window

/// Where the window was: size in logical pixels (so another screen scale doesn't change it), place in screen pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowState {
    pub x: i32,
    pub y: i32,
    pub w: f64,
    pub h: f64,
    pub maximized: bool,
}

impl WindowState {
    pub fn to_json(self) -> Value {
        json!({"x": self.x, "y": self.y, "w": self.w.round(), "h": self.h.round(), "max": self.maximized})
    }

    pub fn from_json(v: &Value) -> Option<WindowState> {
        let (w, h) = (v["w"].as_f64()?, v["h"].as_f64()?);
        if !(480.0..=20000.0).contains(&w) || !(320.0..=20000.0).contains(&h) {
            return None;
        }
        Some(WindowState { x: v["x"].as_i64()? as i32, y: v["y"].as_i64()? as i32, w, h,
                           maximized: v["max"].as_bool().unwrap_or(false) })
    }

    /// Whether the title bar would be on one of the screens (x, y, width, height of each): a window saved on a screen
    /// that has since been unplugged starts on the main one instead.
    pub fn on_a_screen(&self, screens: &[(i32, i32, u32, u32)]) -> bool {
        let (px, py) = (self.x + 120, self.y + 16);
        screens.iter().any(|&(x, y, w, h)| px >= x && px < x + w as i32 && py >= y && py < y + h as i32)
    }
}

impl App {
    pub(crate) fn session_snapshot(&self) -> Saved {
        let groups = &self.features.platform.groups;
        let tabs: Vec<TabInfo> = self.tabs.iter().enumerate().map(|(n, t)| TabInfo {
            url: t.url.clone(),
            title: t.title.clone(),
            pinned: t.pinned,
            group: groups.of(t.id).map(|g| g.id.clone()),
            active: n == self.active,
        }).collect();
        let infos: Vec<GroupInfo> = groups.items.iter().map(|g| GroupInfo {
            id: g.id.clone(), name: g.name.clone(), color: g.color.clone(), collapsed: g.collapsed, auto: g.auto.clone(),
        }).collect();
        snapshot(&tabs, &infos)
    }

    /// Writes the open tabs for the next start, if they changed (every tick, and at exit).
    pub(crate) fn session_save(&mut self) {
        if !self.more.session_on {
            return;
        }
        let s = self.session_snapshot();
        let (urls, active) = (json!(s.urls), json!(s.active));
        let mut store = self.store.lock().unwrap();
        let moved = store.get(KEY) != urls || store.get(LAYOUT_KEY) != s.layout || store.get(ACTIVE_KEY) != active;
        let titles = json!(s.titles);
        let titles_due = store.get(TITLES_KEY) != titles && self.more.titles_written.is_none_or(|t| t.elapsed() >= TITLE_WRITE_EVERY);
        if moved || titles_due {
            self.more.titles_written = Some(Instant::now());
            store.set(TITLES_KEY, titles);
        }
        if moved {
            store.set(KEY, urls);
            store.set(LAYOUT_KEY, s.layout);
            store.set(ACTIVE_KEY, active);
        }
    }

    /// The window's size and place for the next start (not while it is minimized or full screen).
    pub(crate) fn window_save(&mut self) {
        if !self.more.session_on || crate::test_offscreen() || self.window.is_minimized() || self.page_fs.is_some()
            || self.window.fullscreen().is_some()
        {
            return;
        }
        let saved = self.store.lock().unwrap().get(WINDOW_KEY);
        let scale = self.window.scale_factor();
        let now = if self.window.is_maximized() {
            // the place to come back to when it is made smaller again stays what it was
            let before = WindowState::from_json(&saved);
            before.map(|b| WindowState { maximized: true, ..b })
        } else {
            let (Ok(pos), size) = (self.window.outer_position(), self.window.inner_size().to_logical::<f64>(scale)) else { return };
            Some(WindowState { x: pos.x, y: pos.y, w: size.width, h: size.height, maximized: false })
        };
        if let Some(now) = now.map(WindowState::to_json).filter(|n| *n != saved) {
            self.store.lock().unwrap().set(WINDOW_KEY, now);
        }
    }

    /// At start: opens the tabs of last time. True if there were some. Notes whether the last run didn't close
    /// properly (the notice comes once the toolbar is up).
    pub(crate) fn session_restore(&mut self) -> bool {
        let (urls, titles, layout, active, crashed) = {
            let mut store = self.store.lock().unwrap();
            let crashed = store.get_bool(RUNNING_KEY, false);
            store.set(RUNNING_KEY, json!(true));
            let list = |k: &str| -> Vec<String> {
                store.get(k).as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
            };
            let urls: Vec<String> = list(KEY).into_iter().filter(|u| restorable(u)).take(200).collect();
            // (titles only fit the addresses if nothing was dropped)
            let all = list(KEY);
            let titles = if all.len() == urls.len() { list(TITLES_KEY) } else { vec![] };
            (urls, titles, store.get(LAYOUT_KEY), store.get(ACTIVE_KEY).as_u64().unwrap_or(0) as usize, crashed)
        };
        self.more.crashed = crashed;
        if urls.is_empty() {
            return false;
        }
        let ids = self.open_saved(&urls, &titles, &layout);
        let front = ids.get(active).or(ids.first()).and_then(|id| self.index_of(*id)).unwrap_or(0);
        // (a collapsed group can't hold the page in front: that tab is shown anyway)
        self.select(front);
        true
    }

    /// Puts the tabs of a saved state in the strip, after the ones that are there: asleep, with the titles they had
    /// (their pages load when they are opened), pinned and grouped as saved. Returns their ids, in order.
    pub(crate) fn open_saved(&mut self, urls: &[String], titles: &[String], layout: &Value) -> Vec<u32> {
        let layout = read_layout(layout, urls.len());
        let mut ids = vec![];
        for (n, url) in urls.iter().enumerate() {
            let id = self.next_id;
            self.next_id += 1;
            let pinned = layout.as_ref().is_some_and(|(rows, _)| rows[n].0);
            self.tabs.push(Tab {
                id, view: None, rest: Default::default(), title: titles.get(n).cloned().unwrap_or_default(), url: url.clone(),
                loading: false, loads: 0, blocked: 0, zoom: 1.0, page_url: Arc::new(Mutex::new(url.clone())),
                blocked_target: None, came_from: None, shown: true, pinned, muted: false, playing: false,
            });
            ids.push(id);
        }
        if let Some((rows, groups)) = &layout {
            for g in groups {
                let members: Vec<u32> = rows.iter().zip(&ids).filter(|((_, gid), _)| gid.as_deref() == Some(&g.id))
                    .map(|(_, id)| *id).collect();
                if members.is_empty() {
                    continue;
                }
                let plat = &mut self.features.platform.groups;
                let new = plat.new_group(&members, &g.name, Some(&g.color));
                if let Some(made) = plat.get_mut(&new) {
                    made.collapsed = g.collapsed;
                    made.auto = g.auto.clone();
                }
            }
        }
        self.reorder_pins();
        ids
    }

    /// Swaps every tab for the tabs of a saved state (a workspace). The old tabs are closed without being kept for
    /// "Reopen closed tab"; with nothing saved a new tab opens.
    pub(crate) fn replace_tabs(&mut self, urls: &[String], titles: &[String], layout: &Value, active: usize) {
        self.find_close();
        if self.page_fs.is_some() {
            self.end_page_fullscreen(true);
        }
        self.marked.clear();
        let kept = self.closed.len();
        let old: Vec<u32> = self.tabs.iter().map(|t| t.id).collect();
        let ids = self.open_saved(urls, titles, layout);
        for id in old {
            if let Some(i) = self.index_of(id) {
                let tab = self.tabs.remove(i);
                self.more.tab_gone(tab.id);
                self.retire(tab);
            }
        }
        self.closed.truncate(kept);
        if ids.is_empty() {
            self.active = 0;
            self.new_tab(None, false);
            return;
        }
        let front = ids.get(active).or(ids.first()).and_then(|id| self.index_of(*id)).unwrap_or(0);
        self.select(front);
    }

    /// Says (a moment after the toolbar is up) that the last run didn't close properly.
    pub(crate) fn session_crash_notice(&mut self, restored: bool) {
        if !std::mem::take(&mut self.more.crashed) || !restored {
            return;
        }
        self.ui().later(1500, |app| {
            app.show_infobar("crashed", "Pelagic didn't close properly last time, so your tabs have been brought back.",
                             &[("", "OK")]);
        });
    }

    /// The app is closing for good: the last state of the tabs and window is written, and the run is marked as ended.
    pub(crate) fn session_exit(&mut self) {
        if !self.more.session_on {
            return;
        }
        self.session_save();
        self.window_save();
        self.store.lock().unwrap().set(RUNNING_KEY, json!(false));
    }

    // ---------------------------------------------------------------- pinned tabs

    /// Pinned tabs first, the others in the order they had, and each group's tabs together.
    pub(crate) fn reorder_pins(&mut self) {
        let front = self.tabs.get(self.active).map(|t| t.id);
        self.tabs.sort_by_key(|t| !t.pinned); // (a stable sort)
        if let Some(i) = front.and_then(|id| self.index_of(id)) {
            self.active = i;
        }
        crate::features::platform::normalize_groups(self);
    }

    pub(crate) fn pin_tab(&mut self, id: u32, on: bool) {
        let Some(i) = self.index_of(id) else { return };
        if self.tabs[i].pinned == on {
            return;
        }
        self.tabs[i].pinned = on;
        if on {
            self.features.platform.groups.remove_tab(id); // a pinned tab isn't in a group
        }
        // pinned: the end of the pinned ones; unpinned: right after them
        let front = self.tabs.get(self.active).map(|t| t.id);
        let tab = self.tabs.remove(i);
        let pins = self.tabs.iter().filter(|t| t.pinned).count();
        self.tabs.insert(pins, tab);
        if let Some(i) = front.and_then(|id| self.index_of(id)) {
            self.active = i;
        }
        self.render();
    }

    /// A tab that was put in a group is no longer pinned.
    pub(crate) fn unpin_grouped(&mut self) {
        let grouped: Vec<u32> = self.tabs.iter().filter(|t| t.pinned && self.features.platform.groups.of(t.id).is_some())
            .map(|t| t.id).collect();
        for id in grouped {
            self.pin_tab(id, false);
        }
    }

    /// Moves a tab to `to` (a place in the strip); pinned tabs stay in front and the others behind them.
    pub(crate) fn move_tab_to(&mut self, id: u32, to: usize) {
        let Some(from) = self.index_of(id) else { return };
        let pinned = self.tabs[from].pinned;
        let pins = self.tabs.iter().filter(|t| t.pinned).count();
        let (lo, hi) = if pinned { (0, pins.saturating_sub(1)) } else { (pins, self.tabs.len() - 1) };
        let to = to.clamp(lo, hi.max(lo));
        if to == from {
            return;
        }
        let front = self.tabs.get(self.active).map(|t| t.id);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to.min(self.tabs.len()), tab);
        if let Some(i) = front.and_then(|id| self.index_of(id)) {
            self.active = i;
        }
        // a tab dropped among a group's tabs doesn't split the group
        crate::features::platform::normalize_groups(self);
        self.render();
    }

    /// A copy of a tab, next to it.
    pub(crate) fn duplicate_tab(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        let url = self.tabs[i].url.clone();
        if let Some(new) = self.open_tab(Some(url), false) {
            self.move_tab_to(new, i + 1);
        }
    }

    /// A new empty tab right after one.
    pub(crate) fn new_tab_after(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        if let Some(new) = self.open_tab(None, false) {
            self.move_tab_to(new, i + 1);
        }
    }

    /// Loads a tab's page again (a sleeping one wakes up).
    pub(crate) fn reload_tab(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        if self.tabs[i].view.is_none() {
            self.wake(i);
        } else if let Some(v) = &self.tabs[i].view {
            let _ = v.reload();
        }
    }

    /// Mutes or unmutes a tab's sound.
    pub(crate) fn mute_tab(&mut self, id: u32, muted: bool) {
        let Some(i) = self.index_of(id) else { return };
        self.tabs[i].muted = muted;
        if let Some(v) = &self.tabs[i].view {
            crate::resources::set_muted(v, muted);
        }
        self.render();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(url: &str, title: &str) -> TabInfo {
        TabInfo { url: url.into(), title: title.into(), ..Default::default() }
    }

    #[test]
    fn only_web_pages_come_back() {
        assert!(restorable("https://example.com/a?b=1"));
        assert!(restorable("http://127.0.0.1:8080/"));
        assert!(!restorable("http://pelagic.localhost/settings"), "Pelagic's own pages");
        assert!(!restorable("pelagic://history"));
        assert!(!restorable("file:///C:/notes.txt"));
        assert!(!restorable("about:blank"));
    }

    #[test]
    fn a_snapshot_keeps_web_pages_pins_and_groups() {
        let mut tabs = vec![tab("https://a.example/", "A"), tab("http://pelagic.localhost/start", "Start"),
                            tab("https://b.example/", "B"), tab("https://c.example/", "C")];
        tabs[0].pinned = true;
        tabs[2].group = Some("g1".into());
        tabs[3].group = Some("gone".into());
        tabs[2].active = true;
        let groups = vec![GroupInfo { id: "g1".into(), name: "Work".into(), color: "#112233".into(), collapsed: true, auto: Some("b.example".into()) },
                          GroupInfo { id: "unused".into(), ..Default::default() }];
        let s = snapshot(&tabs, &groups);
        assert_eq!(s.urls, ["https://a.example/", "https://b.example/", "https://c.example/"]);
        assert_eq!(s.titles, ["A", "B", "C"]);
        assert_eq!(s.active, 1, "counted among the tabs that are kept");
        assert_eq!(s.layout["tabs"][0]["pinned"], true);
        assert_eq!(s.layout["tabs"][1]["group"], "g1");
        assert!(s.layout["tabs"][2]["group"].is_null(), "a group that doesn't exist is dropped");
        assert_eq!(s.layout["groups"]["g1"]["name"], "Work");
        assert_eq!(s.layout["groups"]["g1"]["auto"], "b.example");
        assert!(s.layout["groups"].get("unused").is_none());
    }

    #[test]
    fn the_page_in_front_is_found_when_it_isnt_kept() {
        let mut tabs = vec![tab("https://a.example/", "A"), tab("https://b.example/", "B"), tab("http://pelagic.localhost/start", "")];
        tabs[2].active = true;
        assert_eq!(snapshot(&tabs, &[]).active, 1, "the last web page before it");
        let mut tabs = vec![tab("http://pelagic.localhost/start", ""), tab("https://a.example/", "A")];
        tabs[0].active = true;
        assert_eq!(snapshot(&tabs, &[]).active, 0);
        assert_eq!(snapshot(&[], &[]).urls.len(), 0);
    }

    #[test]
    fn a_layout_comes_back_as_it_was_saved() {
        let mut tabs = vec![tab("https://a.example/", "A"), tab("https://b.example/", "B")];
        tabs[0].pinned = true;
        tabs[1].group = Some("x".into());
        let groups = vec![GroupInfo { id: "x".into(), name: "N".into(), color: "#abcdef".into(), collapsed: true, auto: None }];
        let s = snapshot(&tabs, &groups);
        let (rows, back) = read_layout(&s.layout, 2).unwrap();
        assert_eq!(rows, vec![(true, None), (false, Some("x".to_string()))]);
        assert_eq!(back, groups);
        assert!(read_layout(&s.layout, 3).is_none(), "another number of tabs: the layout doesn't apply");
    }

    #[test]
    fn the_python_pelagics_layout_is_read() {
        let v = json!({"tabs": [{"pinned": true, "group": null}, {"pinned": false, "group": "ab12"}, {"pinned": true, "group": "ab12"}],
                       "groups": {"ab12": {"name": "", "color": "#F0782A", "collapsed": false}}, "split": null});
        let (rows, groups) = read_layout(&v, 3).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].color, "#F0782A");
        assert_eq!(rows[0], (true, None));
        assert_eq!(rows[2], (false, Some("ab12".to_string())), "a tab is pinned or grouped, not both");
        assert!(read_layout(&json!("nonsense"), 1).is_none());
    }

    #[test]
    fn the_window_state_is_checked() {
        let ok = WindowState { x: 100, y: 80, w: 1280.0, h: 820.0, maximized: false };
        assert_eq!(WindowState::from_json(&ok.to_json()), Some(ok));
        assert!(WindowState::from_json(&json!({"x": 0, "y": 0, "w": 10, "h": 10})).is_none(), "too small");
        assert!(WindowState::from_json(&json!({"geom": "AdnQywAD..."})).is_none(), "the Python Pelagic's own format");
        let screens = [(0, 0, 1920, 1080), (1920, 0, 1280, 1024)];
        assert!(ok.on_a_screen(&screens));
        assert!(WindowState { x: 2500, ..ok }.on_a_screen(&screens), "on the second screen");
        assert!(!WindowState { x: 4000, ..ok }.on_a_screen(&screens), "a screen that isn't there any more");
        assert!(!WindowState { y: -500, ..ok }.on_a_screen(&screens));
        assert!(!ok.on_a_screen(&[]));
    }
}
