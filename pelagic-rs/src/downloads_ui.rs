//! How downloads show up (Settings → "When a download starts", setting "downloads_ui"):
//! - "overlay" (default): a Chrome-style bubble under the toolbar's downloads button, listing recent downloads; it
//!   closes when you click anywhere else.
//! - "tab": the full downloads page in a new tab (like the Python Pelagic's page).
//! - "window": a small separate Downloads window (like the Python Pelagic's downloads window).
//! The toolbar's downloads button and Ctrl+J follow the same setting.

use crate::{App, Ev, chrome_rect_with, pages_glue};
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event_loop::EventLoopWindowTarget;
use tao::window::{Window, WindowBuilder, WindowId};
use wry::http::Request;
use wry::{Rect, WebView, WebViewBuilder};

pub const OVERLAY_W: f64 = 380.0;
pub const OVERLAY_H: f64 = 330.0;

/// The separate Downloads window ("window" mode).
pub struct DownloadsWindow {
    pub window: Window,
    pub view: WebView,
}

pub fn mode(app: &App) -> String {
    mode_of(&app.store.lock().unwrap())
}

pub fn mode_of(store: &crate::store::Store) -> String {
    let m = store.get_str("downloads_ui");
    match m.as_str() {
        "tab" | "window" | "overlay" => m,
        _ => "overlay".into(),
    }
}

impl App {
    /// Shows downloads the way the setting asks. `started` = a download just began (vs. the button / Ctrl+J).
    pub fn show_downloads(&mut self, started: bool) {
        match mode(self).as_str() {
            "tab" => {
                // reuse an open downloads tab instead of piling up new ones
                if let Some(i) = self.tabs.iter().position(|t| t.url.starts_with(&format!("{}downloads", crate::store::INTERNAL_PREFIX))) {
                    self.select(i);
                    let _ = self.tabs[i].view.reload();
                } else {
                    self.open("pelagic://downloads", true);
                }
            }
            "window" => {
                if let Some(w) = &self.downloads_window {
                    let _ = w.view.reload();
                    if !started {
                        w.window.set_focus();
                    }
                    w.window.set_visible(true);
                } else {
                    self.want_downloads_window = true; // made in the event loop, which owns the window target
                }
            }
            _ => self.show_overlay(),
        }
    }

    fn overlay_rect(&self) -> Rect {
        let scale = self.window.scale_factor();
        let size = self.window.inner_size().to_logical::<f64>(scale);
        let top = chrome_rect_with(&self.window, self.bar_visible(), self.infobar_open.get()).size.to_logical::<f64>(scale).height;
        let w = OVERLAY_W.min(size.width - 16.0).max(200.0);
        let h = OVERLAY_H.min(size.height - top - 8.0).max(120.0);
        Rect { position: LogicalPosition::new((size.width - w - 8.0).max(0.0), top + 2.0).into(), size: LogicalSize::new(w, h).into() }
    }

    /// The bubble: a small webview over the page, made fresh each time so it sits above every tab.
    pub fn show_overlay(&mut self) {
        self.overlay = None;
        let store = self.store.clone();
        let downloads = self.downloads.clone();
        let p = self.proxy.clone();
        let bounds = self.overlay_rect();
        let view = WebViewBuilder::new_with_web_context(&mut self.context)
            .with_url(format!("{}downloads-mini", crate::store::INTERNAL_PREFIX))
            .with_bounds(bounds)
            .with_custom_protocol("pelagic".into(), move |_id, req: Request<Vec<u8>>| pages_glue::serve(&store, &downloads, &req))
            .with_ipc_handler(move |req: Request<String>| {
                let _ = p.send_event(Ev::Ipc { tab: Some(OVERLAY_TAB), origin: req.uri().to_string(), body: req.body().clone() });
            })
            .build_as_child(&self.window);
        match view {
            Ok(v) => {
                let _ = v.focus();
                self.overlay = Some(v);
            }
            Err(e) => eprintln!("could not show the downloads bubble: {e}"),
        }
    }

    pub fn hide_overlay(&mut self) {
        self.overlay = None;
    }

    /// Keeps the bubble in place when the window resizes.
    pub fn layout_overlay(&self) {
        if let Some(o) = &self.overlay {
            let _ = o.set_bounds(self.overlay_rect());
        }
    }

    /// Downloads changed: refresh whatever is showing them.
    pub fn refresh_downloads_views(&self) {
        if let Some(o) = &self.overlay {
            let _ = o.reload();
        }
        if let Some(w) = &self.downloads_window {
            let _ = w.view.reload();
        }
    }

    /// "window" mode: makes the Downloads window (called from the event loop, which has the window target).
    pub fn open_downloads_window(&mut self, target: &EventLoopWindowTarget<Ev>) {
        self.want_downloads_window = false;
        if self.downloads_window.is_some() {
            return;
        }
        let mut wb = WindowBuilder::new()
            .with_title("Downloads - Pelagic")
            .with_inner_size(LogicalSize::new(560.0, 520.0))
            .with_min_inner_size(LogicalSize::new(360.0, 260.0));
        if std::env::var("PELAGIC_TEST_OFFSCREEN").is_ok_and(|v| !v.is_empty() && v != "0") {
            wb = wb.with_position(LogicalPosition::new(-32000.0, -32000.0)).with_focused(false);
            #[cfg(windows)]
            {
                use tao::platform::windows::WindowBuilderExtWindows;
                wb = wb.with_skip_taskbar(true);
            }
        }
        #[cfg(windows)]
        {
            use tao::platform::windows::IconExtWindows;
            if let Ok(icon) = tao::window::Icon::from_resource(1, None) {
                wb = wb.with_window_icon(Some(icon));
            }
        }
        let Ok(window) = wb.build(target) else { return };
        let store = self.store.clone();
        let downloads = self.downloads.clone();
        let p = self.proxy.clone();
        let view = WebViewBuilder::new_with_web_context(&mut self.context)
            .with_url(format!("{}downloads", crate::store::INTERNAL_PREFIX))
            .with_custom_protocol("pelagic".into(), move |_id, req: Request<Vec<u8>>| pages_glue::serve(&store, &downloads, &req))
            .with_ipc_handler(move |req: Request<String>| {
                let _ = p.send_event(Ev::Ipc { tab: Some(OVERLAY_TAB), origin: req.uri().to_string(), body: req.body().clone() });
            })
            .build(&window);
        match view {
            Ok(view) => self.downloads_window = Some(DownloadsWindow { window, view }),
            Err(e) => eprintln!("could not open the Downloads window: {e}"),
        }
    }

    /// A window other than the main one was closed: true if it was the Downloads window (handled).
    pub fn close_side_window(&mut self, id: WindowId) -> bool {
        if self.downloads_window.as_ref().is_some_and(|w| w.window.id() == id) {
            self.downloads_window = None;
            return true;
        }
        false
    }

    pub fn main_window_id(&self) -> WindowId {
        self.window.id()
    }
}

/// IPC from the bubble or the Downloads window arrives as this "tab" (no real tab has id 0).
pub const OVERLAY_TAB: u32 = 0;

/// The bubble's page (pelagic://downloads-mini): the latest downloads with Open / Show in folder.
pub fn mini_page(items: &[crate::DownloadItem]) -> String {
    let esc = pages::escape;
    let rows: String = items.iter().rev().take(6).map(|d| {
        let name = std::path::Path::new(&d.path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| d.url.clone());
        let exists = std::path::Path::new(&d.path).exists();
        let (state, cls) = match d.state.as_str() {
            "downloading" => ("Downloading…", "run"),
            "failed" => ("Failed", "bad"),
            _ if !exists => ("Deleted", "bad"),
            _ => ("Done", "ok"),
        };
        let size = std::fs::metadata(&d.path).map(|m| pages::human_size(m.len() as f64)).unwrap_or_default();
        let buttons = if d.state == "done" && exists {
            format!("<button data-c=download_open data-id={id}>Open</button><button data-c=download_show data-id={id}>Show in folder</button>", id = d.id)
        } else if d.state == "failed" {
            format!("<button data-c=download_retry data-id={}>Retry</button>", d.id)
        } else { String::new() };
        format!("<div class=row><div class=icon>{ic}</div><div class=txt><div class=n title=\"{t}\">{n}</div>\
                 <div class=\"s {cls}\">{state}{sz}</div></div><div class=b>{buttons}</div></div>",
                ic = if cls == "run" { "<span class=spin></span>" } else { "&#11015;" },
                t = esc(&d.path), n = esc(&name), sz = if size.is_empty() || cls != "ok" { String::new() } else { format!(" · {size}") })
    }).collect();
    let body = if rows.is_empty() { "<div class=empty>No downloads yet.</div>".to_string() } else { rows };
    format!(r#"<!doctype html><html><head><meta charset=utf-8><title>Downloads</title><style>
html,body{{margin:0;height:100%;background:#1d2029;color:#e6e8ee;font:13px/1.35 "Segoe UI",system-ui,sans-serif;overflow:hidden}}
body{{border:1px solid #2f3547;border-radius:10px;box-sizing:border-box;display:flex;flex-direction:column}}
header{{display:flex;align-items:center;padding:10px 12px 6px;font-weight:600;font-size:14px}}
header span{{flex:1}} a{{color:#5FE0CF;text-decoration:none;font-weight:400;cursor:pointer}} a:hover{{text-decoration:underline}}
#list{{flex:1;overflow:auto;padding:0 6px 8px}}
.row{{display:flex;gap:10px;align-items:center;padding:7px 6px;border-radius:8px}} .row:hover{{background:#252935}}
.icon{{width:28px;height:28px;border-radius:8px;background:#14161c;display:grid;place-items:center;color:#c9cfdb;flex:none}}
.txt{{flex:1;min-width:0}} .n{{white-space:nowrap;overflow:hidden;text-overflow:ellipsis}}
.s{{font-size:12px;color:#8b91a3}} .s.bad{{color:#e0605a}} .s.run{{color:#5FE0CF}}
.b{{display:flex;gap:4px;flex:none}}
button{{background:#232734;border:1px solid #2f3547;color:#e6e8ee;border-radius:7px;padding:3px 8px;font:12px "Segoe UI",sans-serif}}
button:hover{{background:#2a2d35;border-color:#3a3e4a}}
.empty{{color:#8b91a3;padding:24px;text-align:center}}
.spin{{width:12px;height:12px;border:2px solid #2FB3B4;border-top-color:transparent;border-radius:50%;animation:s .8s linear infinite}}
@keyframes s{{to{{transform:rotate(360deg)}}}}
</style></head><body><header><span>Recent downloads</span><a id=all>Show all downloads</a></header><div id=list>{body}</div>
<script>
const send=(cmd,x)=>window.ipc.postMessage(JSON.stringify(Object.assign({{cmd}},x||{{}})));
document.querySelectorAll('button[data-c]').forEach(b=>b.addEventListener('click',()=>send(b.dataset.c,{{id:Number(b.dataset.id)}})));
document.getElementById('all').addEventListener('click',()=>{{send('open',{{url:'pelagic://downloads',new_tab:true}});send('overlay_close');}});
// closes when you click anywhere else (the bubble loses focus) or press Esc
window.addEventListener('blur',()=>send('overlay_close'));
document.addEventListener('keydown',e=>{{if(e.key==='Escape')send('overlay_close');}});
</script></body></html>"#)
}
