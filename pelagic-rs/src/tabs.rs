//! Selecting several tabs and closing them together: Ctrl+click adds or removes a tab, Shift+click selects a run of
//! them, and the tab's right-click menu closes the selection, the others, or those to the right.

use crate::App;
use std::collections::HashSet;

/// The tab on screen is always part of a selection: `marked` holds the ones picked besides it.
pub fn selection(order: &[u32], active: u32, marked: &HashSet<u32>) -> HashSet<u32> {
    let mut out: HashSet<u32> = order.iter().copied().filter(|id| marked.contains(id)).collect();
    if !out.is_empty() {
        out.insert(active);
    }
    out
}

/// Shift+click: the tabs from `from` to `to`, both included. Tabs the strip doesn't show (`hidden`: inside a
/// collapsed group) are left alone, so nothing unseen gets closed.
pub fn run_between(order: &[(u32, bool)], from: u32, to: u32) -> HashSet<u32> {
    let at = |id: u32| order.iter().position(|t| t.0 == id);
    let (Some(a), Some(b)) = (at(from), at(to)) else { return HashSet::new() };
    order[a.min(b)..=a.max(b)].iter().filter(|t| !t.1).map(|t| t.0).collect()
}

/// "Close other tabs": everything but this tab, or but the whole selection when it is part of one.
pub fn others(order: &[u32], keep: u32, selected: &HashSet<u32>) -> HashSet<u32> {
    order.iter().copied().filter(|id| *id != keep && !(selected.contains(&keep) && selected.contains(id))).collect()
}

pub fn to_the_right(order: &[u32], of: u32) -> HashSet<u32> {
    order.iter().copied().skip_while(|id| *id != of).skip(1).collect()
}

/// The tab to show once `closing` are gone: the active one if it stays, else the nearest that stays to its right,
/// else to its left. None: no tab stays.
pub fn land_on(order: &[u32], active: usize, closing: &HashSet<u32>) -> Option<u32> {
    let stays = |id: &&u32| !closing.contains(*id);
    let active = active.min(order.len().saturating_sub(1));
    order.get(active..).unwrap_or_default().iter().find(stays)
        .or_else(|| order.get(..active).unwrap_or_default().iter().rev().find(stays))
        .copied()
}

impl App {
    fn tab_order(&self) -> Vec<u32> {
        self.tabs.iter().map(|t| t.id).collect()
    }

    pub(crate) fn selected_tabs(&self) -> HashSet<u32> {
        let Some(active) = self.active_tab_id() else { return HashSet::new() };
        selection(&self.tab_order(), active, &self.marked)
    }

    /// Ctrl+click.
    pub(crate) fn tab_mark(&mut self, id: u32) {
        if self.active_tab_id() != Some(id) && !self.marked.remove(&id) {
            self.marked.insert(id);
        }
        self.render();
    }

    /// Shift+click.
    pub(crate) fn tab_mark_run(&mut self, id: u32) {
        let Some(active) = self.active_tab_id() else { return };
        let order: Vec<(u32, bool)> = self.tabs.iter().map(|t| {
            (t.id, t.id != active && self.features.platform.groups.of(t.id).is_some_and(|g| g.collapsed))
        }).collect();
        self.marked = run_between(&order, active, id);
        self.marked.remove(&active);
        self.render();
    }

    pub(crate) fn tab_unmark(&mut self) {
        if !self.marked.is_empty() {
            self.marked.clear();
            self.render();
        }
    }

    pub(crate) fn close_selected(&mut self) {
        let closing = self.selected_tabs();
        self.close_many(&closing);
    }

    pub(crate) fn close_others(&mut self, keep: u32) {
        let mut closing = others(&self.tab_order(), keep, &self.selected_tabs());
        closing.retain(|id| !self.tabs.iter().any(|t| t.id == *id && t.pinned)); // pinned tabs stay
        self.close_many(&closing);
    }

    pub(crate) fn close_to_the_right(&mut self, of: u32) {
        let mut closing = to_the_right(&self.tab_order(), of);
        closing.retain(|id| !self.tabs.iter().any(|t| t.id == *id && t.pinned));
        self.close_many(&closing);
    }

    /// Closes several tabs at once, without showing (or waking) the ones on the way out.
    pub(crate) fn close_many(&mut self, closing: &HashSet<u32>) {
        if closing.is_empty() {
            return;
        }
        let land = land_on(&self.tab_order(), self.active, closing);
        self.marked.clear();
        let mut kept = vec![];
        for tab in std::mem::take(&mut self.tabs) {
            if closing.contains(&tab.id) {
                self.retire(tab); // left to right: "reopen closed tab" brings back the rightmost first
            } else {
                kept.push(tab);
            }
        }
        self.tabs = kept;
        match land.and_then(|id| self.index_of(id)) {
            Some(i) => self.select(i),
            None => self.new_tab(None, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &[u32]) -> HashSet<u32> {
        ids.iter().copied().collect()
    }

    #[test]
    fn selecting_tabs() {
        let order = [1, 2, 3, 4, 5];
        assert_eq!(selection(&order, 2, &set(&[])), set(&[]), "one tab alone isn't a selection");
        assert_eq!(selection(&order, 2, &set(&[4, 9])), set(&[2, 4]), "gone tabs drop out, the active one is in");
        let strip = [(1, false), (2, false), (3, true), (4, false), (5, false)];
        assert_eq!(run_between(&strip, 4, 2), set(&[2, 4]), "a collapsed group's hidden tab isn't picked up");
        assert_eq!(run_between(&strip, 4, 9), set(&[]));
        assert_eq!(others(&order, 3, &set(&[])), set(&[1, 2, 4, 5]));
        assert_eq!(others(&order, 3, &set(&[3, 5])), set(&[1, 2, 4]), "the selection stays together");
        assert_eq!(others(&order, 1, &set(&[3, 5])), set(&[2, 3, 4, 5]), "a tab outside the selection stays alone");
        assert_eq!(to_the_right(&order, 3), set(&[4, 5]));
        assert_eq!(to_the_right(&order, 5), set(&[]));
    }

    #[test]
    fn landing_after_closing_several() {
        let order = [1, 2, 3, 4, 5];
        assert_eq!(land_on(&order, 2, &set(&[1, 5])), Some(3), "the tab on screen stays");
        assert_eq!(land_on(&order, 2, &set(&[3, 4])), Some(5), "next to the right");
        assert_eq!(land_on(&order, 2, &set(&[3, 4, 5])), Some(2), "else to the left");
        assert_eq!(land_on(&order, 0, &set(&order)), None);
    }
}
