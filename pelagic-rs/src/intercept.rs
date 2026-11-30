//! Request blocking for a tab: blocked domains (Pi-hole style, everything including pages) and the ad blocker
//! (EasyList/EasyPrivacy, page parts only). On Windows this hooks WebView2's WebResourceRequested event; blocked
//! requests get an empty 403 response. Main-frame navigations to blocked domains are also caught earlier by the
//! navigation handler in main.rs, which shows the "This site is blocked" page instead.

use crate::store::Store;
use netfilter::adblock::{FilterLists, ResourceType, paused_on};
use netfilter::blocklist::DomainBlocker;
use std::sync::{Arc, Mutex};

/// Everything the interceptor needs, shared between tabs.
#[derive(Clone)]
pub struct Filters {
    pub store: Arc<Mutex<Store>>,
    pub lists: Arc<FilterLists>,
    pub domains: Arc<Mutex<DomainBlocker>>,
}

pub fn host_of(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or("");
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = if host.starts_with('[') { host.split(']').next().unwrap_or("").trim_start_matches('[') } else { host.split(':').next().unwrap_or("") };
    host.to_ascii_lowercase()
}

impl Filters {
    /// The blocked domain covering this host, if blocked domains are on.
    pub fn blocked_domain(&self, host: &str) -> Option<String> {
        self.domains.lock().ok()?.match_host(host)
    }

    /// Should a request for `url` (of this kind) from the page at `page_url` be blocked?
    pub fn should_block(&self, url: &str, kind: ResourceType, page_url: &str) -> bool {
        if !(url.starts_with("http://") || url.starts_with("https://") || url.starts_with("ws://") || url.starts_with("wss://")) {
            return false;
        }
        let host = host_of(url);
        if host.starts_with("pelagic.") {
            return false; // our own pages
        }
        if self.blocked_domain(&host).is_some() {
            return true;
        }
        if matches!(kind, ResourceType::Document) {
            return false; // pages themselves always open (unless their domain is blocked)
        }
        let page_host = host_of(page_url);
        {
            let Ok(store) = self.store.lock() else { return false };
            if !store.get_bool("adblock", true) {
                return false;
            }
            let allow: Vec<String> = store.get("adblock_allow").as_array().into_iter().flatten()
                .filter_map(|v| v.as_str().map(String::from)).collect();
            if paused_on(&page_host, &allow) {
                return false;
            }
        }
        match self.lists.engine() {
            Some(engine) => engine.should_block(url, &host, kind, &page_host),
            None => false,
        }
    }
}

#[cfg(windows)]
pub fn install(view: &wry::WebView, filters: Filters, page_url: Arc<Mutex<String>>, on_block: impl Fn() + 'static)
               -> Result<(), String> {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::WebResourceRequestedEventHandler;
    use windows::core::{HSTRING, PWSTR};
    use wry::WebViewExtWindows;

    let webview = view.webview();
    let env = view.environment();
    unsafe {
        webview.AddWebResourceRequestedFilter(&HSTRING::from("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
            .map_err(|e| e.to_string())?;
        let mut token = Default::default();
        webview.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let request = args.Request()?;
                let mut uri = PWSTR::null();
                request.Uri(&mut uri)?;
                let url = webview2_com::take_pwstr(uri);
                let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
                args.ResourceContext(&mut ctx)?;
                let kind = match ctx {
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => ResourceType::Document,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => ResourceType::Script,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => ResourceType::Image,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => ResourceType::Stylesheet,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH
                    | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_EVENT_SOURCE => ResourceType::XmlHttpRequest,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_TEXT_TRACK => ResourceType::Media,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => ResourceType::Font,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_CSP_VIOLATION_REPORT => ResourceType::Ping,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => ResourceType::WebSocket,
                    _ => ResourceType::Other,
                };
                let page = page_url.lock().map(|p| p.clone()).unwrap_or_default();
                // a frame's own document counts as a page part (subdocument) unless it's the page itself
                let kind = if matches!(kind, ResourceType::Document) && !page.is_empty() && url != page && host_of(&url) != host_of(&page) {
                    ResourceType::Subdocument
                } else { kind };
                if filters.should_block(&url, kind, &page) {
                    let response = env.CreateWebResourceResponse(None, 403, &HSTRING::from("Blocked"), &HSTRING::from(""))?;
                    args.SetResponse(&response)?;
                    on_block();
                }
                Ok(())
            })),
            &mut token,
        ).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn install(_view: &wry::WebView, _filters: Filters, _page_url: Arc<Mutex<String>>, _on_block: impl Fn() + 'static)
               -> Result<(), String> {
    // WebKitGTK has no request interception through wry yet: blocked domains still work for pages (navigation
    // handler); ads are not blocked on Linux in this build.
    Ok(())
}
