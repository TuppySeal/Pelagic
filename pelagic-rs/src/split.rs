//! Split view: two tabs side by side (Ctrl+Shift+E; `split_view` in tabstrip.py of the Python Pelagic).
//!
//! The pair stays a pair while you visit other tabs: coming back to either of them shows both again. Clicking into the
//! other half makes it the tab you are on (its address in the address bar, its page for the AI panel). Closing either
//! of them ends the split.

use crate::App;
use tao::dpi::{LogicalPosition, LogicalSize};
use wry::Rect;

/// The space between the two pages (the window's own colour shows through).
const GAP: f64 = 4.0;

/// The left and the right half of `r` (a page's place), `GAP` apart.
pub fn halves(r: Rect, scale: f64) -> (Rect, Rect) {
    let (pos, size) = (r.position.to_logical::<f64>(scale), r.size.to_logical::<f64>(scale));
    let half = ((size.width - GAP) / 2.0).max(0.0);
    let at = |x: f64| Rect { position: LogicalPosition::new(x, pos.y).into(), size: LogicalSize::new(half, size.height).into() };
    (at(pos.x), at(pos.x + half + GAP))
}

/// The tab to put beside the one in front: the next one that is shown, else the one before it. None if there is no other.
pub fn pick_partner(order: &[(u32, bool)], front: u32) -> Option<u32> {
    let at = order.iter().position(|t| t.0 == front)?;
    let shown = |t: &&(u32, bool)| t.1 && t.0 != front;
    order[at + 1..].iter().find(shown).or_else(|| order[..at].iter().rev().find(shown)).map(|t| t.0)
}

impl App {
    /// The tab beside tab `i` (an index) when it is one of a split pair.
    pub(crate) fn split_partner(&self, i: usize) -> Option<usize> {
        let id = self.tabs.get(i)?.id;
        let [a, b] = self.more.split?;
        let other = if id == a { b } else if id == b { a } else { return None };
        self.index_of(other)
    }

    /// Whether tab `i`'s page can be seen: it is the one in front, or beside it in a split.
    pub(crate) fn on_screen(&self, i: usize) -> bool {
        !self.minimized && (i == self.active || self.split_partner(self.active) == Some(i))
    }

    /// The pair that is on screen (the tab in front is in it), as tab ids: left, right.
    pub(crate) fn split_on_screen(&self) -> Option<[u32; 2]> {
        let front = self.tabs.get(self.active)?.id;
        self.more.split.filter(|p| p.contains(&front))
    }

    /// Ctrl+Shift+E: shows the tab in front and the next one side by side, or puts them apart again.
    pub(crate) fn split_toggle(&mut self) {
        if self.more.split.is_some() {
            return self.split_end();
        }
        let Some(front) = self.tabs.get(self.active).map(|t| t.id) else { return };
        let order: Vec<(u32, bool)> = self.tabs.iter().map(|t| (t.id, t.shown)).collect();
        let other = pick_partner(&order, front).or_else(|| self.open_tab(None, true));
        if let Some(other) = other {
            self.split_set(front, other);
        }
    }

    /// "Show side by side with this tab": the tab in front and tab `id`.
    pub(crate) fn split_with(&mut self, id: u32) {
        match self.tabs.get(self.active).map(|t| t.id) {
            Some(front) if front != id => self.split_set(front, id),
            _ => self.split_toggle(),
        }
    }

    /// Shows tabs `left` and `right` side by side; the tab in front stays the one you are on if it is one of them,
    /// else it is `left`.
    pub(crate) fn split_set(&mut self, left: u32, right: u32) {
        let (Some(l), Some(_)) = (self.index_of(left), self.index_of(right)) else { return };
        if left == right {
            return;
        }
        self.more.split = Some([left, right]);
        let front = self.tabs.get(self.active).map(|t| t.id).filter(|id| [left, right].contains(id));
        let at = front.and_then(|id| self.index_of(id)).unwrap_or(l);
        self.select(at); // (shows both halves)
        self.layout();
        self.render();
    }

    /// The pair is put apart: only the tab you are on stays on screen.
    pub(crate) fn split_end(&mut self) {
        let Some(pair) = self.more.split.take() else { return };
        if let Some(front) = self.tabs.get(self.active).map(|t| t.id) {
            for id in pair.into_iter().filter(|id| *id != front) {
                if let Some(i) = self.index_of(id)
                    && let Some(v) = &self.tabs[i].view
                {
                    let _ = v.set_visible(false);
                }
            }
        }
        self.layout();
        self.render();
    }

    /// The engine says tab `id`'s page took the keyboard (it was clicked): in a split, that is the tab you are on now.
    pub(crate) fn tab_focused(&mut self, id: u32) {
        if self.minimized || self.split_on_screen().is_none_or(|p| !p.contains(&id)) {
            return;
        }
        if self.tabs.get(self.active).is_some_and(|t| t.id != id)
            && let Some(i) = self.index_of(id)
        {
            self.select(i);
        }
    }
}

/// Has the engine tell the app when this tab's page takes the keyboard.
#[cfg(windows)]
pub(crate) fn watch_focus(view: &wry::WebView, tab: u32, ui: crate::Ui) -> Result<(), String> {
    use webview2_com::FocusChangedEventHandler;
    use wry::WebViewExtWindows;
    let handler = FocusChangedEventHandler::create(Box::new(move |_, _| {
        ui.run(move |app| app.tab_focused(tab));
        Ok(())
    }));
    let mut token = Default::default();
    // SAFETY: called on the UI thread, which owns the web view
    unsafe { view.controller().add_GotFocus(&handler, &mut token) }.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_partner_is_the_next_tab_that_is_shown() {
        let order = [(1, true), (2, false), (3, true), (4, true)];
        assert_eq!(pick_partner(&order, 1), Some(3), "a tab in a collapsed group isn't offered");
        assert_eq!(pick_partner(&order, 3), Some(4));
        assert_eq!(pick_partner(&order, 4), Some(3), "none after: the one before");
        assert_eq!(pick_partner(&[(1, true)], 1), None);
        assert_eq!(pick_partner(&[(1, true), (2, false)], 1), None);
        assert_eq!(pick_partner(&order, 9), None);
    }

    #[test]
    fn the_halves_share_the_page_with_a_gap() {
        let page = Rect { position: LogicalPosition::new(0.0, 100.0).into(), size: LogicalSize::new(1004.0, 500.0).into() };
        let (a, b) = halves(page, 1.0);
        let (pa, sa) = (a.position.to_logical::<f64>(1.0), a.size.to_logical::<f64>(1.0));
        let (pb, sb) = (b.position.to_logical::<f64>(1.0), b.size.to_logical::<f64>(1.0));
        assert_eq!((pa.x, pa.y, sa.width, sa.height), (0.0, 100.0, 500.0, 500.0));
        assert_eq!((pb.x, pb.y, sb.width, sb.height), (504.0, 100.0, 500.0, 500.0));
        // a window too narrow for the gap doesn't go negative
        let thin = Rect { position: LogicalPosition::new(0.0, 0.0).into(), size: LogicalSize::new(2.0, 10.0).into() };
        assert_eq!(halves(thin, 1.0).0.size.to_logical::<f64>(1.0).width, 0.0);
    }
}
