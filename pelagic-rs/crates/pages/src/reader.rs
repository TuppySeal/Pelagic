//! Reader view, ported from `build_reader` in `atlasbrowser/tools.py`: the article alone, with a toolbar for
//! exit, AI summary, text size, serif/sans and dark/sepia/light themes.
//!
//! The app runs [`READER_JS`] in the page (it returns a JSON string, deserialize it into [`ReaderArticle`] and
//! check `ok`), then shows [`reader_page`]. The article HTML comes from that script, which keeps only a short
//! list of text tags, `http(s)` links and images; the page's Content-Security-Policy blocks any script in it.
//! Size, font and theme change on the page at once (no reload) and are reported for saving.
//!
//! ## IPC commands
//! - `{cmd:"reader_exit", url}` — back to the normal page (F9); `url` is the article's source address.
//! - `{cmd:"reader_summarize", url}` — open the AI panel and ask it about the page.
//! - `{cmd:"reader_prefs", prefs:{reader_theme, reader_size, reader_font}}` — save the new look.
//!
//! ## `window.pelagicUpdate(json)`
//! `{prefs: ReaderPrefs}` applies another look (e.g. changed in another tab).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{COMMON_JS, csp, escape, js_data, nonce};

/// The article-extraction script from tools.py (`READER_JS`); evaluates to a JSON string.
pub const READER_JS: &str = include_str!("reader.js");

/// What [`READER_JS`] returns.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReaderArticle {
    pub ok: bool,
    pub title: String,
    pub byline: String,
    pub site: String,
    /// Cleaned article markup (trusted as produced by `READER_JS`).
    pub html: String,
    /// The page the article came from.
    pub url: String,
    pub words: u64,
}

/// Reader settings, with the store's keys: `reader_theme` ("dark" | "sepia" | "light"), `reader_size`
/// (13–32 px, default 19) and `reader_font` ("serif" | "sans").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "RawPrefs")]
pub struct ReaderPrefs {
    pub reader_theme: String,
    pub reader_size: i64,
    pub reader_font: String,
}

impl Default for ReaderPrefs {
    fn default() -> Self {
        ReaderPrefs { reader_theme: "dark".into(), reader_size: 19, reader_font: "serif".into() }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawPrefs {
    reader_theme: Option<Value>,
    reader_size: Option<Value>,
    reader_font: Option<Value>,
}

impl From<RawPrefs> for ReaderPrefs {
    fn from(r: RawPrefs) -> Self {
        let d = ReaderPrefs::default();
        let s = |v: Option<Value>, d: String| match v {
            Some(Value::String(s)) if !s.is_empty() => s,
            _ => d,
        };
        let size = match r.reader_size {
            Some(Value::Number(n)) => n.as_f64().map(|f| f as i64).filter(|&v| v != 0).unwrap_or(d.reader_size),
            Some(Value::String(t)) => t.trim().parse().ok().filter(|&v| v != 0).unwrap_or(d.reader_size),
            _ => d.reader_size,
        };
        ReaderPrefs {
            reader_theme: s(r.reader_theme, d.reader_theme),
            reader_size: size,
            reader_font: s(r.reader_font, d.reader_font),
        }
    }
}

/// (background, text, link) of each theme.
const THEMES: [(&str, &str, &str, &str); 3] = [
    ("dark", "#16181d", "#e6e8ee", "#8fd8cf"),
    ("light", "#ffffff", "#1d1f24", "#1B8C9A"),
    ("sepia", "#f4ecd8", "#3b3024", "#8a5a2b"),
];

/// Collapses whitespace runs holding two or more line breaks into one (`(\s*\n\s*){2,}` → `\n`).
fn squeeze_blank_lines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.matches('\n').count() >= 2 {
            out.push('\n');
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in s.chars() {
        if c.is_whitespace() {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

fn strip_tags_unescape(s: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

/// Drops a leading `<h1>` that repeats the title (it's already shown above the article).
fn drop_title_h1(body: &str, title: &str) -> String {
    let trimmed = body.trim_start();
    if let Some(rest) = trimmed.strip_prefix("<h1>") {
        if let Some(end) = rest.find("</h1>") {
            if strip_tags_unescape(&rest[..end]).trim() == title {
                return rest[end + 5..].to_string();
            }
        }
    }
    body.to_string()
}

/// The reader view of `art` in the look of `prefs`.
pub fn reader_page(art: &ReaderArticle, prefs: &ReaderPrefs) -> String {
    let theme = if THEMES.iter().any(|t| t.0 == prefs.reader_theme) { prefs.reader_theme.as_str() } else { "dark" };
    let size = prefs.reader_size.clamp(13, 32);
    let serif = prefs.reader_font != "sans";
    let title = art.title.trim();
    let body = drop_title_h1(&squeeze_blank_lines(&art.html), title);
    let minutes = ((art.words as f64 / 230.0).round() as u64).max(1);
    let mut meta = escape(&art.site);
    if !art.byline.is_empty() {
        meta.push_str(" · ");
        meta.push_str(&escape(&art.byline));
    }
    let btn = |act: &str, text: &str, tip: &str| {
        format!("<button class=\"b\" data-act=\"{act}\" title=\"{tip}\">{text}</button>")
    };
    let bar = [
        btn("exit", "✕ Exit reader", "Back to the normal page (F9)"),
        "<span class=\"sp\"></span>".into(),
        btn("summarize", "✦ Summarize with AI", "Ask Pelagic AI for the key points"),
        btn("smaller", "A−", "Smaller text"),
        btn("bigger", "A+", "Bigger text"),
        btn("font", if serif { "Sans" } else { "Serif" }, "Switch font"),
        btn("theme-dark", "Dark", "Dark background"),
        btn("theme-sepia", "Sepia", "Warm paper background"),
        btn("theme-light", "Light", "White background"),
    ]
    .concat();
    let themes: serde_json::Map<String, Value> =
        THEMES.iter().map(|t| (t.0.to_string(), serde_json::json!([t.1, t.2, t.3]))).collect();
    let prefs_now = ReaderPrefs { reader_theme: theme.into(), reader_size: size, reader_font: if serif { "serif" } else { "sans" }.into() };
    let n = nonce();
    let page_title = if art.title.is_empty() { "Reader" } else { art.title.as_str() };
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8">{csp}<title>{page_title}</title>
<meta name="pelagic-source" content="{source}">
<style>
:root{{--bg:#16181d;--fg:#e6e8ee;--link:#8fd8cf;--size:19px;--font:Georgia,'Times New Roman',serif}}
body{{margin:0;background:var(--bg);color:var(--fg);font:var(--size)/1.7 var(--font)}}
.bar{{position:sticky;top:0;display:flex;gap:6px;align-items:center;padding:8px 14px;background:color-mix(in srgb,var(--bg) 93%,transparent);
border-bottom:1px solid color-mix(in srgb,var(--fg) 13%,transparent);font:13px 'Segoe UI',sans-serif;backdrop-filter:blur(6px);flex-wrap:wrap}}.sp{{flex:1}}
.b{{color:var(--fg);background:none;font:inherit;cursor:pointer;padding:5px 10px;border-radius:8px;border:1px solid color-mix(in srgb,var(--fg) 13%,transparent)}}
.b:hover{{background:color-mix(in srgb,var(--fg) 8%,transparent)}}
.b.on{{border-color:var(--link);color:var(--link)}}
main{{max-width:700px;margin:0 auto;padding:36px 22px 90px}}
h1.t{{font-size:1.9em;line-height:1.25;margin:0 0 10px}}.meta{{opacity:.65;font:14px 'Segoe UI',sans-serif;margin-bottom:28px}}
a{{color:var(--link)}}img{{max-width:100%;height:auto;border-radius:6px;margin:12px 0}}
pre{{overflow:auto;background:color-mix(in srgb,var(--fg) 6%,transparent);padding:12px;border-radius:8px;font-size:.8em}}
blockquote{{border-left:3px solid var(--link);margin:1em 0;padding:.2em 1em;opacity:.9}}
table{{border-collapse:collapse}}td,th{{border:1px solid color-mix(in srgb,var(--fg) 20%,transparent);padding:4px 8px}}
</style></head><body>
<div class="bar">{bar}</div>
<main><h1 class="t">{title}</h1>
<div class="meta">{meta} · {minutes} min read</div>
{body}</main>
<script nonce="{n}">{common}
var P={prefs},T={themes},SRC={src};
function apply(){{var t=T[P.reader_theme]||T.dark,r=document.documentElement.style;r.setProperty('--bg',t[0]);r.setProperty('--fg',t[1]);r.setProperty('--link',t[2]);
 r.setProperty('--size',P.reader_size+'px');r.setProperty('--font',P.reader_font==='sans'?"'Segoe UI',sans-serif":"Georgia,'Times New Roman',serif");
 document.querySelectorAll('[data-act^="theme-"]').forEach(function(b){{b.classList.toggle('on',b.getAttribute('data-act')==='theme-'+P.reader_theme);}});
 $('[data-act=font]').textContent=P.reader_font==='sans'?'Serif':'Sans';}}
function save(){{apply();pelagicIpc({{cmd:'reader_prefs',prefs:P}});}}
document.querySelectorAll('[data-act]').forEach(function(b){{b.addEventListener('click',function(){{var a=b.getAttribute('data-act');
 if(a==='exit')pelagicIpc({{cmd:'reader_exit',url:SRC}});else if(a==='summarize')pelagicIpc({{cmd:'reader_summarize',url:SRC}});
 else if(a==='bigger'||a==='smaller'){{P.reader_size=Math.max(13,Math.min(32,P.reader_size+(a==='bigger'?1:-1)));save();}}
 else if(a==='font'){{P.reader_font=P.reader_font==='sans'?'serif':'sans';save();}}
 else if(a.indexOf('theme-')===0){{P.reader_theme=a.slice(6);save();}}}});}});
document.addEventListener('keydown',function(ev){{if(ev.key==='F9'){{ev.preventDefault();pelagicIpc({{cmd:'reader_exit',url:SRC}});}}}});
window.pelagicUpdate=function(u){{if(typeof u==='string')u=JSON.parse(u);if(u&&u.prefs){{for(var k in u.prefs)P[k]=u.prefs[k];apply();}}}};
apply();
</script></body></html>"#,
        csp = csp(&n),
        page_title = escape(page_title),
        source = escape(&art.url),
        title = escape(&art.title),
        common = COMMON_JS,
        prefs = js_data(&prefs_now),
        themes = js_data(&themes),
        src = js_data(&art.url),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn article() -> ReaderArticle {
        ReaderArticle {
            ok: true,
            title: "Tides & <Moons>".into(),
            byline: "By <A. Writer>".into(),
            site: "Ocean News".into(),
            html: "  <h1>Tides &amp; &lt;Moons&gt;</h1>\n\n\n<p>First</p>\n \n<p>Second</p>".into(),
            url: "https://news.example/tides?a=1&b=2".into(),
            words: 1000,
        }
    }

    #[test]
    fn renders_article() {
        let html = reader_page(&article(), &ReaderPrefs::default());
        assert!(html.contains("<title>Tides &amp; &lt;Moons&gt;</title>"));
        assert!(html.contains("<h1 class=\"t\">Tides &amp; &lt;Moons&gt;</h1>"));
        assert!(!html.contains("<h1>Tides")); // duplicate heading dropped
        assert!(html.contains("<p>First</p>\n<p>Second</p>"));
        assert!(html.contains("Ocean News · By &lt;A. Writer&gt; · 4 min read"));
        assert!(html.contains("content=\"https://news.example/tides?a=1&amp;b=2\""));
        assert!(html.contains("cmd:'reader_exit'") && html.contains("cmd:'reader_prefs'"));
        assert!(html.contains("script-src 'nonce-"));
    }

    #[test]
    fn prefs_from_store() {
        let p: ReaderPrefs = serde_json::from_str(r#"{"reader_theme":"sepia","reader_size":24,"reader_font":null,"other":1}"#).unwrap();
        assert_eq!(p, ReaderPrefs { reader_theme: "sepia".into(), reader_size: 24, reader_font: "serif".into() });
        let html = reader_page(&article(), &ReaderPrefs { reader_theme: "bogus".into(), reader_size: 99, reader_font: "sans".into() });
        assert!(html.contains("\"reader_theme\":\"dark\"") && html.contains("\"reader_size\":32") && html.contains("data-act=\"font\" title=\"Switch font\">Serif"));
    }

    #[test]
    fn reader_js_is_the_extractor() {
        assert!(READER_JS.contains("JSON.stringify({ ok: true"));
        let a: ReaderArticle = serde_json::from_str(r#"{"ok":false}"#).unwrap();
        assert!(!a.ok);
    }
}
