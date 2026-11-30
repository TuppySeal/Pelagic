//! The unsafe-site warning, ported from `build_page` in `atlasbrowser/safebrowsing.py`: a red page saying
//! Pelagic stopped the site, with "Back to safety" and, under Details, a way to visit anyway.
//!
//! ## IPC commands
//! - `{cmd:"unsafe_back"}` — go back (or to the home page when there is no history).
//! - `{cmd:"unsafe_continue", url}` — allow the site's host until Pelagic closes and load `url`. The app should
//!   use the target it remembered for this tab rather than trust `url` blindly.
//!
//! No `pelagicUpdate` hook.

use crate::{COMMON_JS, csp, escape, favicon_link, nonce, split_url};

/// Why the site was blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnsafeKind {
    #[default]
    Phishing,
    Malware,
}

impl UnsafeKind {
    /// `"phishing"` / `"malware"` as used by the Python guard; anything else is phishing.
    pub fn from_name(s: &str) -> Self {
        if s.eq_ignore_ascii_case("malware") { UnsafeKind::Malware } else { UnsafeKind::Phishing }
    }

    fn text(self) -> (&'static str, &'static str) {
        match self {
            UnsafeKind::Phishing => (
                "Deceptive site ahead",
                "This site is on public lists of phishing sites. It may try to trick you into giving away \
                 passwords, card numbers or other personal details, often by pretending to be a site you trust.",
            ),
            UnsafeKind::Malware => (
                "Dangerous site ahead",
                "This site is on public lists of sites that spread malware. Visiting it or downloading from it \
                 could harm your computer or steal your information.",
            ),
        }
    }
}

/// The warning page for `url` (the blocked address).
pub fn unsafe_site_page(url: &str, kind: UnsafeKind) -> String {
    let (title, body) = kind.text();
    let (_, host, _) = split_url(url);
    let host = if host.is_empty() { url } else { host.as_str() };
    let n = nonce();
    format!(
        r##"<!doctype html><html lang="en"><head><meta charset="utf-8">{csp}<title>{title}</title>{icon}<style>
body{{margin:0;background:#a3281f;color:#fff;font:15px/1.55 "Segoe UI",system-ui,sans-serif}}
main{{max-width:620px;margin:12vh auto 0;padding:0 24px}}
.icon{{font-size:46px;line-height:1}} h1{{font-size:26px;font-weight:600;margin:14px 0 10px}}
p{{margin:0 0 14px;color:#ffe9e6}} .host{{font-weight:600;color:#fff;word-break:break-all}}
.row{{display:flex;gap:12px;align-items:center;margin-top:26px;flex-wrap:wrap}}
a.b{{background:#fff;color:#a3281f;padding:9px 18px;border-radius:6px;text-decoration:none;font-weight:600}}
details{{margin-top:28px;color:#ffe9e6}} summary{{cursor:pointer}} details a{{color:#fff}}
small{{display:block;margin-top:18px;opacity:.75}}
</style></head><body><main>
<div class="icon">⚠</div><h1>{title}</h1>
<p>Pelagic stopped <span class="host">{host}</span> from opening.</p><p>{body}</p>
<div class="row"><a class="b" href="#" id="back">Back to safety</a></div>
<details><summary>Details</summary><p>If you understand the risks, you can
<a href="#" id="go">visit this unsafe site anyway</a> (until Pelagic closes).</p>
<small>Checked on this computer against public threat lists (Phishing Army, OpenPhish, URLhaus). The address was
not sent anywhere.</small></details>
</main><script nonce="{n}">{common}
var U={url_js};
$('#back').addEventListener('click',function(ev){{ev.preventDefault();pelagicIpc({{cmd:'unsafe_back'}});}});
$('#go').addEventListener('click',function(ev){{ev.preventDefault();pelagicIpc({{cmd:'unsafe_continue',url:U}});}});
$('#back').focus();
</script></body></html>"##,
        csp = csp(&n),
        icon = favicon_link(),
        host = escape(host),
        common = COMMON_JS,
        url_js = crate::js_data(url),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_warning() {
        let html = unsafe_site_page("https://evil.example.com/login?x=1", UnsafeKind::Phishing);
        assert!(html.contains("<title>Deceptive site ahead</title>"));
        assert!(html.contains("<span class=\"host\">evil.example.com</span>"));
        assert!(html.contains("cmd:'unsafe_back'") && html.contains("cmd:'unsafe_continue'"));
        let html = unsafe_site_page("http://bad.test/", UnsafeKind::from_name("malware"));
        assert!(html.contains("Dangerous site ahead"));
    }

    #[test]
    fn escapes_url() {
        let html = unsafe_site_page("<script>alert(1)</script>", UnsafeKind::Malware);
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert_eq!(html.matches("</script>").count(), 1);
    }
}
