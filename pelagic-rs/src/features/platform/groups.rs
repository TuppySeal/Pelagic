//! Tab groups (tabstrip.py): a name, a colour, collapsed or not, and member tabs by id. The tab strip draws the
//! group's colour on each member (tab_group); the agent's group_tabs / group_by_site / ungroup_tabs land here.

use crate::App;
use crate::store::is_internal;
use agent::step::GROUP_COLORS;
use agent::{ActionResult, Step, msg};
use std::collections::HashSet;

/// Group names for sites whose address doesn't spell their name nicely.
const SITE_NAMES: [(&str, &str); 11] = [("youtube", "YouTube"), ("github", "GitHub"), ("myopenmath", "MyOpenMath"),
    ("chatgpt", "ChatGPT"), ("openai", "OpenAI"), ("linkedin", "LinkedIn"), ("tiktok", "TikTok"),
    ("edmentum", "Edmentum"), ("cloudflare", "Cloudflare"), ("stackoverflow", "Stack Overflow"),
    ("wikipedia", "Wikipedia")];
const FALLBACK_COLOR: &str = "#8a8fa3";

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub color: String,
    pub collapsed: bool,
    /// Made by "group by site": the site it stands for.
    pub auto: Option<String>,
    pub members: Vec<u32>,
}

#[derive(Default, Debug)]
pub struct Groups {
    /// In creation order.
    pub items: Vec<Group>,
    /// Tabs taken out of an automatic group by hand: group-by-site leaves them alone.
    pub no_auto: HashSet<u32>,
}

/// The site a page belongs to: classroom.google.com and docs.google.com are both "google.com".
pub fn site_of(url: &str) -> String {
    if !(url.starts_with("http://") || url.starts_with("https://")) || is_internal(url) {
        return String::new();
    }
    let host = crate::intercept::host_of(url);
    let parts: Vec<&str> = host.split('.').collect();
    let n = parts.len();
    if n >= 3 && parts[n - 2].len() <= 3 && parts[n - 1].len() == 2 {
        return parts[n - 3..].join("."); // bbc.co.uk-style names
    }
    parts[n.saturating_sub(2)..].join(".")
}

pub fn site_name(site: &str) -> String {
    let label = site.split('.').next().unwrap_or("");
    if let Some((_, n)) = SITE_NAMES.iter().find(|(k, _)| *k == label) {
        return n.to_string();
    }
    let mut c = label.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// A colour name the agent may use ("Blue") → its hex value.
pub fn color_hex(name: &str) -> Option<&'static str> {
    GROUP_COLORS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, c)| *c)
}

impl Groups {
    fn of(&self, tab: u32) -> Option<&Group> {
        self.items.iter().find(|g| g.members.contains(&tab))
    }

    pub fn color_of(&self, tab: u32) -> Option<String> {
        self.of(tab).map(|g| g.color.clone())
    }

    pub fn name_of(&self, tab: u32) -> Option<String> {
        self.of(tab).map(|g| g.name.clone())
    }

    fn free_color(&self) -> String {
        GROUP_COLORS.iter().map(|(_, c)| *c).find(|c| !self.items.iter().any(|g| g.color == *c))
            .unwrap_or(FALLBACK_COLOR).to_string()
    }

    fn take_out(&mut self, tabs: &[u32]) {
        for g in &mut self.items {
            g.members.retain(|t| !tabs.contains(t));
        }
    }

    /// A new group of `tabs` (taken out of any other group). Returns its id.
    pub fn new_group(&mut self, tabs: &[u32], name: &str, color: Option<&str>) -> String {
        self.take_out(tabs);
        let id = sync::util::random_hex(8);
        let color = color.map(String::from).unwrap_or_else(|| self.free_color());
        self.items.push(Group { id: id.clone(), name: name.into(), color, collapsed: false, auto: None, members: tabs.to_vec() });
        self.drop_empty();
        id
    }

    pub fn add_to_group(&mut self, tabs: &[u32], id: &str) {
        self.take_out(tabs);
        if let Some(g) = self.items.iter_mut().find(|g| g.id == id) {
            g.members.extend_from_slice(tabs);
        }
        self.drop_empty();
    }

    pub fn find_by_name(&self, name: &str) -> Vec<String> {
        let n = name.trim().to_lowercase();
        self.items.iter().filter(|g| g.name.to_lowercase() == n).map(|g| g.id.clone()).collect()
    }

    pub fn ungroup(&mut self, id: &str) {
        self.items.retain(|g| g.id != id);
    }

    pub fn set_color(&mut self, id: &str, color: &str) {
        if let Some(g) = self.items.iter_mut().find(|g| g.id == id) {
            g.color = color.into();
        }
    }

    fn drop_empty(&mut self) {
        self.items.retain(|g| !g.members.is_empty());
    }

    /// Forget closed tabs; true when something changed.
    pub fn prune(&mut self, live: &[u32]) -> bool {
        let before = self.items.clone();
        for g in &mut self.items {
            g.members.retain(|t| live.contains(t));
        }
        self.drop_empty();
        self.no_auto.retain(|t| live.contains(t));
        before != self.items
    }

    /// Sort tabs (id, url) into groups by site: two or more tabs from one site get a group named after it. Groups
    /// made by hand and tabs taken out of an automatic group are left alone. Returns how many tabs moved.
    pub fn group_by_site(&mut self, tabs: &[(u32, String)]) -> usize {
        let mut by_site: Vec<(String, Vec<u32>)> = Vec::new();
        for (id, url) in tabs {
            let gi = self.items.iter().position(|g| g.members.contains(id));
            if let Some(i) = gi {
                if self.items[i].auto.is_none() {
                    continue; // in a group you made: yours to arrange
                }
            }
            let site = site_of(url);
            if let Some(i) = gi {
                if self.items[i].auto.as_deref() != Some(site.as_str()) {
                    self.items[i].members.retain(|t| t != id); // went to another site
                }
            }
            if !site.is_empty() && !self.no_auto.contains(id) {
                match by_site.iter_mut().find(|(s, _)| *s == site) {
                    Some((_, v)) => v.push(*id),
                    None => by_site.push((site, vec![*id])),
                }
            }
        }
        let mut moved = 0;
        for (site, members) in by_site {
            let existing = self.items.iter().position(|g| g.auto.as_deref() == Some(site.as_str()));
            if existing.is_none() && members.len() < 2 {
                continue;
            }
            let i = match existing {
                Some(i) => i,
                None => {
                    let color = self.free_color();
                    self.items.push(Group { id: sync::util::random_hex(8), name: site_name(&site), color,
                                            collapsed: false, auto: Some(site.clone()), members: vec![] });
                    self.items.len() - 1
                }
            };
            for t in members {
                if !self.items[i].members.contains(&t) {
                    for (j, g) in self.items.iter_mut().enumerate() {
                        if j != i {
                            g.members.retain(|m| *m != t);
                        }
                    }
                    self.items[i].members.push(t);
                    moved += 1;
                }
            }
        }
        // a site group left with one tab isn't a group any more
        for g in &mut self.items {
            if g.auto.is_some() && g.members.len() < 2 {
                g.members.clear();
            }
        }
        self.drop_empty();
        moved
    }
}

pub fn agent_step(app: &mut App, step: &Step) -> Option<ActionResult> {
    let r = match step {
        Step::GroupTabs { tabs, name, color } => {
            let live: Vec<u32> = app.tabs.iter().map(|t| t.id).collect();
            let chosen: Vec<u32> = tabs.iter().map(|t| *t as u32).filter(|t| live.contains(t)).collect();
            if chosen.is_empty() {
                return Some(ActionResult::failed("group_tabs needs \"tabs\": a list of tab indexes from Tabs."));
            }
            let hex = color.as_deref().and_then(color_hex);
            let g = &mut app.features.platform.groups;
            let existing = if name.is_empty() { None } else { g.find_by_name(name).into_iter().next() };
            let added = existing.is_some();
            match existing {
                Some(id) => {
                    g.add_to_group(&chosen, &id);
                    if let Some(c) = hex {
                        g.set_color(&id, c);
                    }
                }
                None => {
                    g.new_group(&chosen, name, hex);
                }
            }
            ActionResult::instant(msg::grouped(added, chosen.len(), name))
        }
        Step::GroupBySite => {
            let tabs: Vec<(u32, String)> = app.tabs.iter().map(|t| (t.id, t.url.clone())).collect();
            let moved = app.features.platform.groups.group_by_site(&tabs);
            ActionResult::instant(msg::grouped_by_site(moved))
        }
        Step::UngroupTabs { name } => {
            let g = &mut app.features.platform.groups;
            let ids = g.find_by_name(name);
            if ids.is_empty() {
                return Some(ActionResult::failed(msg::no_group(name)));
            }
            for id in ids {
                g.ungroup(&id);
            }
            ActionResult::instant(msg::ungrouped(name))
        }
        _ => return None,
    };
    app.render();
    Some(r)
}

/// The same actions from Pelagic's own pages (and, once chrome.html routes them, the tab strip's menu):
/// {cmd:"group_tabs", tabs:[tab ids], name, color}, {cmd:"group_by_site"}, {cmd:"ungroup_tabs", name}.
pub fn command(app: &mut App, cmd: &str, m: &serde_json::Value) -> Option<crate::pages_glue::Effect> {
    let step = match cmd {
        "group_tabs" => Step::GroupTabs {
            tabs: m["tabs"].as_array().into_iter().flatten().filter_map(|v| v.as_u64()).collect(),
            name: m["name"].as_str().unwrap_or("").trim().chars().take(40).collect(),
            color: m["color"].as_str().filter(|c| color_hex(c).is_some()).map(String::from),
        },
        "group_by_site" => Step::GroupBySite,
        "ungroup_tabs" => Step::UngroupTabs { name: m["name"].as_str().unwrap_or("").to_string() },
        _ => return None,
    };
    agent_step(app, &step);
    Some(crate::pages_glue::Effect::None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites() {
        assert_eq!(site_of("https://classroom.google.com/x"), "google.com");
        assert_eq!(site_of("https://www.bbc.co.uk/news"), "bbc.co.uk");
        assert_eq!(site_of("http://pelagic.localhost/start"), "");
        assert_eq!(site_name("github.com"), "GitHub");
        assert_eq!(site_name("example.org"), "Example");
    }

    #[test]
    fn groups_by_site_and_by_hand() {
        let mut g = Groups::default();
        let tabs = vec![(1, "https://a.example.com/".to_string()), (2, "https://b.example.com/".into()),
                        (3, "https://github.com/x".into()), (4, "https://other.org/".into())];
        assert_eq!(g.group_by_site(&tabs), 2);
        assert_eq!(g.name_of(1).as_deref(), Some("Example"));
        assert_eq!(g.color_of(2).as_deref(), Some("#5b8def"));
        assert!(g.color_of(3).is_none());
        let id = g.new_group(&[3, 4], "Research", color_hex("green"));
        assert_eq!(g.color_of(4).as_deref(), Some("#4fae6e"));
        assert_eq!(g.find_by_name(" research "), vec![id.clone()]);
        // hand-made groups are left alone; the site group keeps its two
        assert_eq!(g.group_by_site(&tabs), 0);
        g.add_to_group(&[2], &id);
        g.group_by_site(&tabs); // a site group of one isn't a group any more
        assert!(g.name_of(1).is_none());
        g.ungroup(&id);
        assert!(g.color_of(3).is_none());
        assert!(g.prune(&[1]) || g.items.is_empty());
    }
}
