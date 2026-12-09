//! A page that goes full screen (a video's full-screen button, usually). The web engine only enlarges the page's
//! element to the area of the tab's own web view, so the toolbar, bookmarks bar and side panels stay around it and
//! the video never gets the screen. The engine says when a page enters or leaves full screen; then the tab's web view
//! is given the whole window, everything else is put away, and the window itself goes full screen. Leaving it (Esc or
//! the video's own button, both handled by the engine; F11 asks the page to leave) puts everything back.

use crate::{App, test_offscreen};
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::window::Fullscreen;
use wry::Rect;

/// Asks a page to leave full screen: the engine then tells the app, which puts the window back.
const LEAVE_SCRIPT: &str = "document.fullscreenElement && document.exitFullscreen && document.exitFullscreen()";

impl App {
    /// The whole window, as a rect for a web view.
    pub(crate) fn window_rect(&self) -> Rect {
        let size = self.window.inner_size().to_logical::<f64>(self.window.scale_factor());
        Rect { position: LogicalPosition::new(0.0, 0.0).into(), size: LogicalSize::new(size.width, size.height).into() }
    }

    /// Tab `id`'s page went full screen or left it. Only the tab on screen may go full screen (a page can't ask
    /// without the user's click, so another tab asking means the user already moved on).
    pub(crate) fn page_fullscreen(&mut self, id: u32, on: bool) {
        if !on {
            if self.page_fs == Some(id) {
                self.end_page_fullscreen(false);
            }
            return;
        }
        if self.current().is_none_or(|t| t.id != id) || self.page_fs == Some(id) {
            return;
        }
        self.page_fs = Some(id);
        self.hide_overlay();
        // the window may already be full screen (F11): then it stays that way afterwards
        self.page_fs_window = self.window.fullscreen().is_none() && !test_offscreen();
        if self.page_fs_window {
            // (a test window sits off screen and must not be moved onto a monitor)
            self.window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        let _ = self.chrome.set_visible(false);
        self.layout();
        if let Some(v) = self.current_view() {
            let _ = v.focus();
        }
    }

    /// Everything goes back to how it was before the page took the screen. `ask`: the page is still full screen
    /// and is told to leave (the user moved to another tab, or pressed F11).
    pub(crate) fn end_page_fullscreen(&mut self, ask: bool) {
        let Some(id) = self.page_fs.take() else { return };
        if ask && let Some(v) = self.index_of(id).and_then(|i| self.tabs[i].view.as_ref()) {
            let _ = v.evaluate_script(LEAVE_SCRIPT);
        }
        if std::mem::take(&mut self.page_fs_window) {
            self.window.set_fullscreen(None);
        }
        let _ = self.chrome.set_visible(true);
        self.layout();
        // the toolbar is back: the keyboard returns to the page that was full screen, if it is still the one on screen
        if self.current().is_some_and(|t| t.id == id)
            && let Some(v) = self.current_view()
        {
            let _ = v.focus();
        }
    }
}

/// Has the engine tell the app when this tab's page enters or leaves full screen.
#[cfg(windows)]
pub(crate) fn watch(view: &wry::WebView, tab: u32, ui: crate::Ui) -> Result<(), String> {
    use webview2_com::ContainsFullScreenElementChangedEventHandler;
    use windows::core::BOOL;
    use wry::WebViewExtWindows;
    let core = view.webview();
    let handler = ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _| {
        let Some(core) = sender else { return Ok(()) };
        let mut on = BOOL(0);
        // SAFETY: the sender is the engine's own web view, valid during the call
        unsafe { core.ContainsFullScreenElement(&mut on)? };
        let on = on.as_bool();
        ui.run(move |app| app.page_fullscreen(tab, on));
        Ok(())
    }));
    let mut token = Default::default();
    // SAFETY: called on the UI thread, which owns the web view
    unsafe { core.add_ContainsFullScreenElementChanged(&handler, &mut token) }.map_err(|e| e.to_string())
}
