//! The new tab / start page (`pelagic://newtab`), ported from `atlasbrowser/homepage.py`: your own shortcuts (or
//! most visited sites), a background (Pelagic's ocean, a colour or your own photo, with dim and blur), and which
//! parts show (logo, tagline, search box, shortcuts, clock, footer).
//!
//! The Python page used `?pelagic=` links caught by the navigation handler, plus Qt dialogs. Here the page does
//! the editing itself (in-page dialogs and a Customize drawer) and reports the result over IPC.
//!
//! ## IPC commands sent by the start page
//! - `{cmd:"search", query}` — the box was submitted (non-empty, trimmed): words to search for, or an address.
//! - `{cmd:"open", url, new_tab}` — a shortcut whose URL isn't a plain http(s)/ftp/file link was clicked
//!   (plain links navigate normally).
//! - `{cmd:"shortcut_add", title, url}` — "+ Add shortcut" dialog saved (url already normalized, title falls back
//!   to the host). The app appends it if there are fewer than [`MAX_SHORTCUTS`].
//! - `{cmd:"shortcut_set", index, title, url}` — the ⋮ dialog of tile `index` saved.
//! - `{cmd:"shortcut_remove", index}` — the ⋮ dialog's Remove.
//! - `{cmd:"home_save", settings}` — the Customize drawer's Save: `settings` is a full [`HomeSettings`] object
//!   with the store's keys (`home_shortcuts`, `home_bg`, …). A photo background without a photo is saved as
//!   `"ocean"`, like the Python settings tab.
//! - `{cmd:"home_pick_image"}` — "Choose photo…" in the drawer: the app shows a file picker, copies the photo into
//!   the profile (`homepage/background.<ext>`) and answers with
//!   `window.pelagicUpdate({home_bg_image: "<saved path>", bg_url: "<URL the page can load it from>"})`.
//! - `{cmd:"open_settings", section:"homepage"}` — "All settings…" in the drawer.
//! - `{cmd:"playground"}` — five quick clicks on the logo (the hidden playground easter egg).
//!
//! After `shortcut_*` and `home_save` the app saves the settings and reloads every open start page.
//!
//! ## `window.pelagicUpdate(json)`
//! `{home_bg_image, bg_url}` sets the drawer's chosen photo (and previews it); `{reload: true}` reloads the page.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{COMMON_JS, LOGO_SVG, MODAL_CSS, csp, css_url, escape, favicon_link, js_data, nonce, safe_href, split_url, take};

/// Most shortcuts the start page holds (homepage.py `MAX_SHORTCUTS`).
pub const MAX_SHORTCUTS: usize = 20;

/// One shortcut tile. Stored in settings as `{"title", "url"}`; `icon` is optional and only for rendering (a
/// `data:` URI or another URL the page may load, e.g. the cached favicon).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Shortcut {
    #[serde(default)]
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// The homepage settings (`HOMEPAGE_DEFAULTS` in store.py), with the same JSON keys, so the app can deserialize
/// its whole `settings.json` into this (unknown keys are ignored; missing or `null` keys take the defaults).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "RawHome")]
pub struct HomeSettings {
    pub home_shortcuts: Vec<Shortcut>,
    /// `"mine"` or `"most_visited"`.
    pub home_shortcuts_mode: String,
    /// `"ocean"`, `"color"` or `"image"`.
    pub home_bg: String,
    pub home_bg_color: String,
    /// A copy kept in the profile's homepage/ folder.
    pub home_bg_image: String,
    /// Percent, 0–90 when drawn.
    pub home_bg_dim: i64,
    /// Pixels, 0–40 when drawn.
    pub home_bg_blur: i64,
    pub home_show_logo: bool,
    pub home_show_tagline: bool,
    pub home_show_search: bool,
    pub home_show_shortcuts: bool,
    pub home_show_clock: bool,
    pub home_show_footer: bool,
}

impl Default for HomeSettings {
    fn default() -> Self {
        HomeSettings {
            home_shortcuts: Vec::new(),
            home_shortcuts_mode: "mine".into(),
            home_bg: "ocean".into(),
            home_bg_color: "#2A1408".into(),
            home_bg_image: String::new(),
            home_bg_dim: 25,
            home_bg_blur: 0,
            home_show_logo: true,
            home_show_tagline: true,
            home_show_search: true,
            home_show_shortcuts: true,
            home_show_clock: false,
            home_show_footer: true,
        }
    }
}

impl HomeSettings {
    /// "My shortcuts" (editable) rather than "Most visited sites".
    pub fn mine(&self) -> bool {
        self.home_shortcuts_mode != "most_visited"
    }
}

/// Lenient form of the settings: Python wrote whatever types it liked, and `None` meant "default".
#[derive(Deserialize, Default)]
#[serde(default)]
struct RawHome {
    home_shortcuts: Option<Value>,
    home_shortcuts_mode: Option<Value>,
    home_bg: Option<Value>,
    home_bg_color: Option<Value>,
    home_bg_image: Option<Value>,
    home_bg_dim: Option<Value>,
    home_bg_blur: Option<Value>,
    home_show_logo: Option<Value>,
    home_show_tagline: Option<Value>,
    home_show_search: Option<Value>,
    home_show_shortcuts: Option<Value>,
    home_show_clock: Option<Value>,
    home_show_footer: Option<Value>,
}

fn v_str(v: Option<Value>, d: String) -> String {
    match v {
        Some(Value::String(s)) => s,
        _ => d,
    }
}

fn v_int(v: Option<Value>, d: i64) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(d),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(d),
        Some(Value::Bool(b)) => b as i64,
        _ => d,
    }
}

/// Python truthiness, with `None` meaning the default.
fn v_bool(v: Option<Value>, d: bool) -> bool {
    match v {
        None | Some(Value::Null) => d,
        Some(Value::Bool(b)) => b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

impl From<RawHome> for HomeSettings {
    fn from(r: RawHome) -> Self {
        let d = HomeSettings::default();
        let home_shortcuts = match r.home_shortcuts {
            Some(Value::Array(items)) => items
                .into_iter()
                .filter_map(|v| serde_json::from_value::<Shortcut>(v).ok())
                .collect(),
            _ => d.home_shortcuts,
        };
        HomeSettings {
            home_shortcuts,
            home_shortcuts_mode: v_str(r.home_shortcuts_mode, d.home_shortcuts_mode),
            home_bg: v_str(r.home_bg, d.home_bg),
            home_bg_color: v_str(r.home_bg_color, d.home_bg_color),
            home_bg_image: v_str(r.home_bg_image, d.home_bg_image),
            home_bg_dim: v_int(r.home_bg_dim, d.home_bg_dim),
            home_bg_blur: v_int(r.home_bg_blur, d.home_bg_blur),
            home_show_logo: v_bool(r.home_show_logo, d.home_show_logo),
            home_show_tagline: v_bool(r.home_show_tagline, d.home_show_tagline),
            home_show_search: v_bool(r.home_show_search, d.home_show_search),
            home_show_shortcuts: v_bool(r.home_show_shortcuts, d.home_show_shortcuts),
            home_show_clock: v_bool(r.home_show_clock, d.home_show_clock),
            home_show_footer: v_bool(r.home_show_footer, d.home_show_footer),
        }
    }
}

/// What the start page needs besides the settings.
#[derive(Debug, Clone, Default)]
pub struct StartEnv {
    /// The search engine's display name, e.g. "DuckDuckGo".
    pub engine_name: String,
    /// A URL the page can load the background photo from (e.g. `pelagic://home/background?v=<mtime>`), when
    /// `home_bg` is `"image"` and the file exists. `None` falls back to the ocean background.
    pub background_url: Option<String>,
}

/// The host of a URL without `www.`, or the text itself (homepage.py `host_of`).
pub fn host_of(url: &str) -> String {
    let (_, host, _) = split_url(url);
    let h = if host.is_empty() { url.to_string() } else { host };
    h.strip_prefix("www.").map(str::to_string).unwrap_or(h)
}

/// What the user typed in a shortcut's URL field, as a URL ("" when empty). Text with a scheme is kept as is;
/// anything else gets `https://` (Python used Qt's `fromUserInput`, which picks `http://`).
pub fn normalize_url(text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return String::new();
    }
    let (scheme, _, _) = split_url(t);
    if !scheme.is_empty() { t.to_string() } else { format!("https://{t}") }
}

/// Top sites from history, one per host, most visits first (homepage.py `most_visited`). `history` is newest
/// first, as the store returns it (Python used the latest 2000 rows).
pub fn most_visited(history: &[crate::HistoryEntry], n: usize) -> Vec<Shortcut> {
    struct E {
        host: String,
        url: String,
        title: String,
        visits: i64,
    }
    let mut sites: Vec<E> = Vec::new();
    for h in history {
        let (scheme, hostname, path) = split_url(&h.url);
        if !(scheme == "http" || scheme == "https") || hostname.is_empty() {
            continue;
        }
        let host = hostname.strip_prefix("www.").unwrap_or(&hostname).to_string();
        let i = match sites.iter().position(|e| e.host == host) {
            Some(i) => i,
            None => {
                sites.push(E { host: host.clone(), url: format!("{scheme}://{hostname}/"), title: String::new(), visits: 0 });
                sites.len() - 1
            }
        };
        let e = &mut sites[i];
        e.visits += h.visits;
        if e.title.is_empty() || path.is_empty() || path == "/" {
            let t = if h.title.is_empty() { host.as_str() } else { h.title.as_str() };
            let t = t.split(" - ").next().unwrap_or("").split(" | ").next().unwrap_or("");
            e.title = take(t, 40);
        }
    }
    sites.sort_by(|a, b| b.visits.cmp(&a.visits)); // stable, like Python's sorted
    sites.into_iter().take(n).map(|e| Shortcut { title: e.title, url: e.url, icon: None }).collect()
}

/// `#rrggbb` (lower case) and HSL lightness 0..1 of a colour, like `QColor(name).name()` / `lightnessF()`;
/// anything unparsable is black, as with an invalid QColor.
fn parse_color(c: &str) -> (String, f64) {
    let hex = c.trim().trim_start_matches('#');
    let full: String = match hex.len() {
        3 if hex.chars().all(|c| c.is_ascii_hexdigit()) => hex.chars().flat_map(|c| [c, c]).collect(),
        6 if hex.chars().all(|c| c.is_ascii_hexdigit()) => hex.to_string(),
        _ => "000000".into(),
    };
    let full = full.to_ascii_lowercase();
    let ch = |i: usize| u8::from_str_radix(&full[i..i + 2], 16).unwrap_or(0) as f64;
    let (r, g, b) = (ch(0), ch(2), ch(4));
    let l = (r.max(g).max(b) + r.min(g).min(b)) / 2.0 / 255.0;
    (format!("#{full}"), l)
}

fn tile(i: usize, s: &Shortcut, editable: bool) -> String {
    let base = if !s.title.is_empty() {
        s.title.clone()
    } else {
        let h = host_of(&s.url);
        if h.is_empty() { "?".into() } else { h }
    };
    let letter: String = base.chars().next().unwrap_or('?').to_uppercase().collect();
    // the site's logo, with its first letter as the fallback when there's no logo (the page script swaps it in)
    let icon = match &s.icon {
        Some(src) => format!("<img src=\"{}\" alt=\"\" data-l=\"{}\">", escape(src), escape(&letter)),
        None => format!("<span class=\"letter\">{}</span>", escape(&letter)),
    };
    let link = match safe_href(&s.url) {
        Some(u) => format!("href=\"{}\"", escape(u)),
        None => format!("href=\"#\" data-open=\"{}\"", escape(&s.url)),
    };
    let edit = if editable {
        format!("<a class=\"more\" href=\"#\" data-edit=\"{i}\" title=\"Edit shortcut\">⋮</a>")
    } else {
        String::new()
    };
    format!(
        "<div class=\"tile\"><a class=\"go\" {link} title=\"{}\"><span class=\"ic\">{icon}</span>\
         <span class=\"name\">{}</span></a>{edit}</div>",
        escape(&s.url),
        escape(&take(&s.title, 24)),
    )
}

/// The start page. `tiles` are the shortcuts to show: `settings.home_shortcuts` (with icons filled in) when
/// [`HomeSettings::mine`], else the app's [`most_visited`] list. In "mine" mode the tiles' indexes are the
/// indexes of `home_shortcuts`, which the `shortcut_set`/`shortcut_remove` commands refer to.
pub fn start_page(settings: &HomeSettings, tiles: &[Shortcut], env: &StartEnv) -> String {
    let o = settings;
    let mine = o.mine();
    let mut tiles_html: String = tiles.iter().enumerate().map(|(i, s)| tile(i, s, mine)).collect();
    if mine && tiles.len() < MAX_SHORTCUTS {
        tiles_html.push_str(
            "<div class=\"tile\"><a class=\"go\" href=\"#\" data-add title=\"Add shortcut\"><span class=\"ic add\">+\
             </span><span class=\"name\">Add shortcut</span></a></div>",
        );
    }
    let kind = o.home_bg.as_str();
    let image_url = env.background_url.as_deref().filter(|u| kind == "image" && !u.is_empty());
    let (color, lightness) = parse_color(&o.home_bg_color);
    let bg = if let Some(url) = image_url {
        format!("background:#000 url('{}') center/cover no-repeat", css_url(url))
    } else if kind == "color" {
        format!("background:{color}")
    } else {
        "background:radial-gradient(circle at 50% 25%,#6B2E0B,#1F0E06 65%)".into()
    };
    let is_image = image_url.is_some();
    let dim = if is_image { o.home_bg_dim.clamp(0, 90) as f64 / 100.0 } else { 0.0 };
    let blur = if is_image { o.home_bg_blur.clamp(0, 40) } else { 0 };
    let light = kind == "color" && lightness > 0.62;
    let (ink, soft) = if light { ("#23140c", "#3d5560") } else { ("#FBEDE3", "#CDB7A8") };
    let engine = escape(&env.engine_name);

    let mut parts = String::new();
    if o.home_show_clock {
        parts.push_str("<div class=\"clock\" id=\"clock\"></div><div class=\"date\" id=\"date\"></div>");
    }
    if o.home_show_logo {
        parts.push_str(&format!("<div class=\"mark\" id=\"mark\">{LOGO_SVG}</div><h1>Pelagic</h1>"));
    }
    if o.home_show_tagline {
        parts.push_str("<p>Search the web — or press Ctrl+Shift+A and let AI do the browsing.</p>");
    }
    if o.home_show_search {
        parts.push_str(&format!(
            "<form id=\"search\" role=\"search\"><input name=\"q\" placeholder=\"Search {engine} or enter address\" \
             autocomplete=\"off\" spellcheck=\"false\" aria-label=\"Search {engine} or enter address\"></form>"
        ));
    }
    if o.home_show_shortcuts {
        parts.push_str(&format!("<div class=\"tiles\">{tiles_html}</div>"));
    }
    if o.home_show_footer {
        parts.push_str(&format!("<small>Searching with {engine}</small>"));
    }

    let data = serde_json::json!({
        "settings": settings,
        "tiles": tiles.iter().map(|t| serde_json::json!({"title": t.title, "url": t.url})).collect::<Vec<_>>(),
        "bg_url": image_url,
        "max": MAX_SHORTCUTS,
    });
    let n = nonce();
    format!(
        r##"<!doctype html><html lang="en"><head><meta charset="utf-8">{csp}<title>New tab</title>{icon}
<style>
html,body{{margin:0;min-height:100vh}}
body{{display:flex;flex-direction:column;align-items:center;justify-content:center;color:{ink};
font-family:Segoe UI,sans-serif;background:#1F0E06}}
.bg{{position:fixed;inset:-{blur2}px;{bg};filter:blur({blur}px);z-index:-2}}
.dim{{position:fixed;inset:0;background:rgba(0,0,0,{dim});z-index:-1}}
.mark{{margin-bottom:14px;filter:drop-shadow(0 14px 26px rgba(0,0,0,.35));transition:transform .15s}}.mark svg{{width:88px;height:88px}}
h1{{font-weight:600;font-size:46px;letter-spacing:-.5px;margin:0 0 6px;text-shadow:0 2px 12px rgba(0,0,0,.25)}}
p{{color:{soft};margin:0 0 26px}}
.clock{{font-size:64px;font-weight:300;letter-spacing:-1px;text-shadow:0 2px 14px rgba(0,0,0,.3)}}
.date{{color:{soft};margin:0 0 26px}}
form{{width:min(620px,86vw)}}form input{{width:100%;box-sizing:border-box;padding:15px 20px;border-radius:30px;
border:1px solid rgba(255,160,90,.25);background:rgba(40,20,10,.82);color:#fff;font-size:17px;outline:none;
backdrop-filter:blur(8px)}}form input:focus{{border-color:#FFA45C;box-shadow:0 0 0 3px #FFA45C44}}
.tiles{{display:flex;flex-wrap:wrap;gap:8px;justify-content:center;margin-top:30px;max-width:720px}}
.tile{{position:relative;width:104px;border-radius:12px}}.tile:hover{{background:rgba(255,255,255,.08)}}
.go{{display:flex;flex-direction:column;align-items:center;gap:8px;padding:14px 6px 10px;color:inherit;
text-decoration:none}}
.ic{{width:48px;height:48px;border-radius:50%;background:rgba(40,20,10,.85);display:flex;align-items:center;
justify-content:center;border:1px solid rgba(255,160,90,.18)}}.ic img{{width:24px;height:24px}}
.letter{{font-weight:700;font-size:20px;color:#FFB074}}.add{{font-size:26px;color:#FFB074;font-weight:300}}
.name{{font-size:12.5px;max-width:96px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;
text-shadow:0 1px 6px rgba(0,0,0,.35)}}
.more{{position:absolute;top:4px;right:4px;width:22px;height:22px;border-radius:50%;display:none;align-items:center;
justify-content:center;color:{ink};text-decoration:none;font-weight:700}}
.tile:hover .more{{display:flex}}.more:hover{{background:rgba(255,255,255,.15)}}
small{{margin-top:30px;color:{soft};opacity:.8}}
.customize{{position:fixed;right:18px;bottom:16px;padding:8px 14px;border-radius:18px;color:{ink};
background:rgba(40,20,10,.6);text-decoration:none;font-size:13px;border:1px solid rgba(255,160,90,.2)}}
.customize:hover{{border-color:#FFA45C}}
.drawer{{position:fixed;top:0;right:0;bottom:0;width:min(360px,92vw);box-sizing:border-box;overflow:auto;z-index:20;
background:rgba(34,16,7,.96);color:#FBEDE3;border-left:1px solid rgba(255,160,90,.2);padding:18px 20px 24px;
font-size:13.5px;box-shadow:-20px 0 50px rgba(0,0,0,.35);backdrop-filter:blur(10px)}}
.drawer[hidden]{{display:none}}.drawer h2{{margin:0 0 6px;font-size:19px;font-weight:600}}
.drawer h4{{margin:18px 0 8px;font-size:12px;text-transform:uppercase;letter-spacing:.6px;color:#FFB074;font-weight:600}}
.drawer .note{{color:#CDB7A8;margin:0;font-size:12.5px}}
.drawer select{{width:100%;padding:7px 9px;border-radius:8px;border:1px solid rgba(255,160,90,.25);background:#1F0E06;color:#fff;font:inherit}}
.drawer .line{{display:flex;align-items:center;gap:10px;margin:9px 0}}.drawer .line>span:first-child{{width:96px;color:#CDB7A8}}
.drawer input[type=range]{{flex:1;accent-color:#F0782A}}.drawer output{{width:44px;text-align:right;color:#CDB7A8}}
.drawer input[type=color]{{width:44px;height:28px;border:1px solid rgba(255,160,90,.25);border-radius:6px;background:none;padding:1px}}
.drawer .check{{display:flex;gap:8px;align-items:center;margin:6px 0}}.drawer input[type=checkbox]{{accent-color:#F0782A}}
.drawer .off{{opacity:.45;pointer-events:none}}
#c-list{{list-style:none;margin:8px 0;padding:0;max-height:200px;overflow:auto;border:1px solid rgba(255,160,90,.15);border-radius:8px}}
#c-list li{{display:flex;align-items:center;gap:4px;padding:5px 6px 5px 10px;border-bottom:1px solid rgba(255,160,90,.08)}}
#c-list li:last-child{{border-bottom:0}}#c-list .lt{{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;cursor:pointer}}
#c-list .lu{{color:#CDB7A8;font-size:11.5px}}#c-list button{{background:none;border:0;color:#CDB7A8;cursor:pointer;padding:2px 5px;border-radius:5px}}
#c-list button:hover{{background:rgba(255,255,255,.12);color:#fff}}#c-list .none{{color:#CDB7A8;padding:8px 10px}}
.drawer .foot{{display:flex;gap:8px;margin-top:20px;flex-wrap:wrap}}
.drawer a.all{{color:#FFB074;font-size:12.5px;margin-left:auto;align-self:center}}
{modal_css}
</style></head><body>
<div class="bg" id="bg"></div><div class="dim" id="dim"></div>
{parts}
<a class="customize" id="customize" href="#" title="Change the background, shortcuts and what shows here">✎ Customize</a>
<aside class="drawer" id="drawer" hidden aria-label="Customize">
<h2>Customize</h2>
<p class="note">This is the page new tabs open on (and Home, unless Settings → General sets another home page).</p>
<h4>Shortcuts</h4>
<select id="c-mode"><option value="mine">My shortcuts</option><option value="most_visited">Most visited sites</option></select>
<div id="c-mine"><ul id="c-list"></ul><button class="btn" id="c-add">Add…</button></div>
<h4>Background</h4>
<select id="c-bg"><option value="ocean">Rust ember</option><option value="color">Solid color</option><option value="image">My photo</option></select>
<div class="line" id="c-color-row"><span>Color</span><input type="color" id="c-color"></div>
<div class="line" id="c-photo-row"><span>Photo</span><button class="btn" id="c-photo">Choose photo…</button></div>
<div class="note" id="c-photo-name"></div>
<label class="line" id="c-dim-row"><span>Darken photo</span><input type="range" id="c-dim" min="0" max="90"><output id="c-dim-v"></output></label>
<label class="line" id="c-blur-row"><span>Blur photo</span><input type="range" id="c-blur" min="0" max="40"><output id="c-blur-v"></output></label>
<h4>Show on the homepage</h4>
<div id="c-show"></div>
<div class="foot"><button class="btn primary" id="c-save">Save</button><button class="btn" id="c-cancel">Cancel</button>
<a class="all" href="#" id="c-all">All settings…</a></div>
</aside>
<script nonce="{n}">{common}
var D={data};
var S=D.settings;
// a shortcut whose site has no logo (or it hasn't been fetched yet) shows its first letter instead
document.querySelectorAll('.ic img[data-l]').forEach(function(i){{function swap(){{var s=document.createElement('span');
 s.className='letter';s.textContent=i.getAttribute('data-l');i.replaceWith(s);}}
 if(i.complete&&!i.naturalWidth)swap();else i.addEventListener('error',swap);}});
var SHOW=[['home_show_logo','Logo and name'],['home_show_tagline','Tagline'],['home_show_search','Search box'],
 ['home_show_shortcuts','Shortcuts'],['home_show_clock','Clock and date'],['home_show_footer','"Searching with …" line']];
/* search */
var form=$('#search');if(form)form.addEventListener('submit',function(ev){{ev.preventDefault();var q=form.q.value.trim();if(q)pelagicIpc({{cmd:'search',query:q}});}});
/* tiles */
document.querySelectorAll('[data-open]').forEach(function(a){{linkTo(a,a.getAttribute('data-open'));}});
function editor(i){{var s=i>=0?D.tiles[i]:{{title:'',url:''}};var editing=i>=0;
 var btns=[{{label:'Save',value:'save',cls:'primary'}}];if(editing)btns.push({{label:'Remove',value:'remove',cls:'danger'}});
 modal({{title:editing?'Edit shortcut':'Add shortcut',fields:[{{name:'title',label:'Name',value:s.title}},{{name:'url',label:'URL',value:s.url,placeholder:'https://…'}}],buttons:btns}},
 function(v,f,inp){{if(v==='remove'){{pelagicIpc({{cmd:'shortcut_remove',index:i}});return;}}var u=normalizeUrl(f.url);if(!u){{inp.url.focus();return false;}}
  var t=f.title.trim()||hostOf(u);if(editing)pelagicIpc({{cmd:'shortcut_set',index:i,title:t,url:u}});else pelagicIpc({{cmd:'shortcut_add',title:t,url:u}});}});}}
var add=$('[data-add]');if(add)add.addEventListener('click',function(ev){{ev.preventDefault();editor(-1);}});
document.querySelectorAll('[data-edit]').forEach(function(a){{a.addEventListener('click',function(ev){{ev.preventDefault();editor(+a.getAttribute('data-edit'));}});}});
/* clock */
if($('#clock')){{(function(){{function t(){{var d=new Date();
$('#clock').textContent=d.toLocaleTimeString([],{{hour:'numeric',minute:'2-digit'}});
$('#date').textContent=d.toLocaleDateString([],{{weekday:'long',month:'long',day:'numeric'}});}}t();setInterval(t,1000);}})();}}
/* easter egg: five quick clicks on the logo open the playground (each click tilts it a little) */
(function(){{var m=$('#mark'),n=0,t;if(!m)return;m.addEventListener('click',function(){{n++;clearTimeout(t);
m.style.transform='rotate('+(n%2?-1:1)*n*3+'deg)';t=setTimeout(function(){{n=0;m.style.transform='';}},1200);
if(n>=5){{n=0;pelagicIpc({{cmd:'playground'}});}}}});}})();
/* customize drawer */
var draft=null,bgUrl=D.bg_url,bgEl=$('#bg'),dimEl=$('#dim'),origBg=bgEl.getAttribute('style'),origDim=dimEl.getAttribute('style');
function fname(p){{return (p||'').split(/[\\/]/).pop();}}
function preview(){{var k=draft.home_bg,img=k==='image'&&bgUrl,b=img?Math.max(0,Math.min(40,draft.home_bg_blur|0)):0;
 bgEl.style.background=img?"#000 url('"+String(bgUrl).replace(/['\\()\s]/g,function(c){{return '\\'+c.charCodeAt(0).toString(16)+' ';}})+"') center/cover no-repeat"
  :k==='color'?draft.home_bg_color:'radial-gradient(circle at 50% 25%,#6B2E0B,#1F0E06 65%)';
 bgEl.style.filter='blur('+b+'px)';bgEl.style.inset=(-2*b)+'px';
 dimEl.style.background='rgba(0,0,0,'+(img?Math.max(0,Math.min(90,draft.home_bg_dim|0))/100:0)+')';}}
function fillDrawer(){{$('#c-mode').value=draft.home_shortcuts_mode==='most_visited'?'most_visited':'mine';
 $('#c-bg').value=['ocean','color','image'].indexOf(draft.home_bg)>=0?draft.home_bg:'ocean';
 $('#c-color').value=/^#[0-9a-f]{{6}}$/i.test(draft.home_bg_color)?draft.home_bg_color:'#2A1408';
 $('#c-dim').value=draft.home_bg_dim;$('#c-blur').value=draft.home_bg_blur;
 var show=$('#c-show');show.textContent='';SHOW.forEach(function(p){{var l=el('label','check'),c=el('input');c.type='checkbox';
  c.checked=!!draft[p[0]];c.addEventListener('change',function(){{draft[p[0]]=c.checked;}});l.appendChild(c);l.appendChild(el('span',null,p[1]));show.appendChild(l);}});
 sync();}}
function sync(){{var mine=$('#c-mode').value==='mine',k=$('#c-bg').value;$('#c-mine').className=mine?'':'off';
 $('#c-color-row').className='line'+(k==='color'?'':' off');['#c-photo-row','#c-dim-row','#c-blur-row'].forEach(function(s){{$(s).className='line'+(k==='image'?'':' off');}});
 $('#c-photo-name').textContent=draft.home_bg_image?fname(draft.home_bg_image):'No photo chosen';
 $('#c-dim-v').textContent=$('#c-dim').value+'%';$('#c-blur-v').textContent=$('#c-blur').value+' px';
 var ul=$('#c-list');ul.textContent='';var items=draft.home_shortcuts;
 if(!items.length)ul.appendChild(el('li','none','No shortcuts yet. Click Add…'));
 items.forEach(function(s,i){{var li=el('li'),t=el('span','lt');t.appendChild(el('span',null,s.title+'  '));t.appendChild(el('span','lu',s.url));
  t.title=s.url;t.addEventListener('dblclick',function(){{editItem(i);}});li.appendChild(t);
  [['▲','Move up',function(){{move(i,-1);}}],['▼','Move down',function(){{move(i,1);}}],['✎','Edit…',function(){{editItem(i);}}],['✕','Remove',function(){{items.splice(i,1);sync();}}]]
  .forEach(function(b){{var x=el('button',null,b[0]);x.title=b[1];x.addEventListener('click',b[2]);li.appendChild(x);}});ul.appendChild(li);}});
 $('#c-add').disabled=items.length>=D.max;}}
function move(i,d){{var a=draft.home_shortcuts,j=i+d;if(j<0||j>=a.length)return;var t=a[i];a[i]=a[j];a[j]=t;sync();}}
function editItem(i){{var a=draft.home_shortcuts,s=i>=0?a[i]:{{title:'',url:''}};var btns=[{{label:'Save',value:'save',cls:'primary'}}];
 if(i>=0)btns.push({{label:'Remove',value:'remove',cls:'danger'}});
 modal({{title:i>=0?'Edit shortcut':'Add shortcut',fields:[{{name:'title',label:'Name',value:s.title}},{{name:'url',label:'URL',value:s.url,placeholder:'https://…'}}],buttons:btns}},
 function(v,f,inp){{if(v==='remove'){{a.splice(i,1);sync();return;}}var u=normalizeUrl(f.url);if(!u){{inp.url.focus();return false;}}
  var it={{title:f.title.trim()||hostOf(u),url:u}};if(i>=0)a[i]=it;else if(a.length<D.max)a.push(it);sync();}});}}
function openDrawer(){{draft=JSON.parse(JSON.stringify(S));draft.home_shortcuts=(draft.home_shortcuts||[]).map(function(s){{return {{title:s.title,url:s.url}};}});
 bgUrl=D.bg_url;fillDrawer();$('#drawer').hidden=false;$('#c-mode').focus();}}
function closeDrawer(){{$('#drawer').hidden=true;draft=null;bgEl.setAttribute('style',origBg||'');dimEl.setAttribute('style',origDim||'');}}
$('#customize').addEventListener('click',function(ev){{ev.preventDefault();if($('#drawer').hidden)openDrawer();else closeDrawer();}});
$('#c-mode').addEventListener('change',function(){{draft.home_shortcuts_mode=this.value;sync();}});
$('#c-bg').addEventListener('change',function(){{draft.home_bg=this.value;sync();preview();}});
$('#c-color').addEventListener('input',function(){{draft.home_bg_color=this.value;preview();}});
$('#c-dim').addEventListener('input',function(){{draft.home_bg_dim=+this.value;sync();preview();}});
$('#c-blur').addEventListener('input',function(){{draft.home_bg_blur=+this.value;sync();preview();}});
$('#c-photo').addEventListener('click',function(){{var f=document.createElement('input');f.type='file';
 f.accept='image/png,image/jpeg,image/gif,image/webp,image/bmp';
 f.addEventListener('change',function(){{var file=f.files&&f.files[0];if(!file)return;
  if(file.size>15*1024*1024){{$('#c-photo-name').textContent='That photo is over 15 MB. Pick a smaller one.';return;}}
  var r=new FileReader();r.onload=function(){{pelagicIpc({{cmd:'home_set_image',name:file.name,data:String(r.result)}});
   window.pelagicUpdate({{home_bg_image:file.name,bg_url:String(r.result)}});}};r.readAsDataURL(file);}});
 f.click();}});
$('#c-add').addEventListener('click',function(){{editItem(-1);}});
$('#c-cancel').addEventListener('click',closeDrawer);
$('#c-all').addEventListener('click',function(ev){{ev.preventDefault();pelagicIpc({{cmd:'open_settings',section:'homepage'}});}});
$('#c-save').addEventListener('click',function(){{var s=draft;if(s.home_bg==='image'&&!s.home_bg_image)s.home_bg='ocean';
 s.home_bg_dim=Math.max(0,Math.min(90,s.home_bg_dim|0));s.home_bg_blur=Math.max(0,Math.min(40,s.home_bg_blur|0));
 pelagicIpc({{cmd:'home_save',settings:s}});S=s;origBg=bgEl.getAttribute('style');origDim=dimEl.getAttribute('style');$('#drawer').hidden=true;draft=null;}});
document.addEventListener('keydown',function(ev){{if(ev.key==='Escape'&&draft&&!$('.modal-back'))closeDrawer();}});
window.pelagicUpdate=function(u){{if(typeof u==='string')u=JSON.parse(u);if(!u)return;if(u.reload){{location.reload();return;}}
 if(u.home_bg_image!==undefined){{if(!draft)openDrawer();draft.home_bg_image=u.home_bg_image||'';if(u.bg_url!==undefined)bgUrl=u.bg_url;
  if(draft.home_bg_image){{draft.home_bg='image';$('#c-bg').value='image';}}sync();preview();}}}};
</script></body></html>"##,
        csp = csp(&n),
        icon = favicon_link(),
        blur2 = blur * 2,
        modal_css = MODAL_CSS,
        common = COMMON_JS,
        data = js_data(&data),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HistoryEntry;

    fn env() -> StartEnv {
        StartEnv { engine_name: "DuckDuckGo".into(), background_url: None }
    }

    #[test]
    fn defaults_match_python() {
        let d: HomeSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(d, HomeSettings::default());
        assert_eq!(d.home_bg_color, "#2A1408");
        assert_eq!(d.home_bg_dim, 25);
        assert!(!d.home_show_clock && d.home_show_footer);
    }

    #[test]
    fn deserializes_python_settings_json() {
        // a slice of a real settings.json written by the Python store, with other keys mixed in
        let json = r##"{
          "search_engine": "duckduckgo", "tab_sleep": true, "selected": "gemini",
          "home_shortcuts": [{"title": "GitHub", "url": "https://github.com/"},
                             {"title": "Mail", "url": "https://mail.example.com/"}, {"bogus": 1}],
          "home_shortcuts_mode": "most_visited", "home_bg": "image", "home_bg_color": "#ffeedd",
          "home_bg_image": "C:\\Users\\me\\AppData\\Pelagic\\homepage\\background.jpg",
          "home_bg_dim": 40, "home_bg_blur": 12.0, "home_show_logo": false, "home_show_tagline": null,
          "home_show_search": 1, "home_show_shortcuts": true, "home_show_clock": true, "home_show_footer": false
        }"##;
        let s: HomeSettings = serde_json::from_str(json).unwrap();
        assert_eq!(s.home_shortcuts.len(), 2);
        assert_eq!(s.home_shortcuts[0], Shortcut { title: "GitHub".into(), url: "https://github.com/".into(), icon: None });
        assert!(!s.mine());
        assert_eq!(s.home_bg, "image");
        assert_eq!(s.home_bg_blur, 12);
        assert_eq!(s.home_bg_dim, 40);
        assert!(!s.home_show_logo && s.home_show_tagline && s.home_show_search && s.home_show_clock);
        assert!(s.home_bg_image.ends_with("background.jpg"));
        // and round-trips with the same keys, without render-only fields
        let out = serde_json::to_value(&s).unwrap();
        assert_eq!(out["home_bg_dim"], 40);
        assert!(out["home_shortcuts"][0].get("icon").is_none());
        let again: HomeSettings = serde_json::from_value(out).unwrap();
        assert_eq!(again, s);
    }

    #[test]
    fn renders_default_page() {
        let s = HomeSettings::default();
        let tiles = vec![Shortcut { title: "GitHub".into(), url: "https://github.com/".into(), icon: None }];
        let html = start_page(&s, &tiles, &env());
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("<h1>Pelagic</h1>"));
        assert!(html.contains("placeholder=\"Search DuckDuckGo or enter address\""));
        assert!(!html.contains("autofocus"), "a new tab leaves the cursor in the address bar");
        assert!(html.contains("href=\"https://github.com/\""));
        assert!(html.contains("<span class=\"letter\">G</span>"));
        assert!(html.contains("data-edit=\"0\""));
        assert!(html.contains("data-add"));
        assert!(html.contains("Searching with DuckDuckGo"));
        assert!(!html.contains("id=\"clock\""));
        assert!(html.contains("radial-gradient(circle at 50% 25%"));
        assert!(html.contains("cmd:'search'"));
        assert!(html.contains("window.pelagicUpdate"));
    }

    #[test]
    fn options_hide_parts_and_most_visited_is_read_only() {
        let s = HomeSettings {
            home_shortcuts_mode: "most_visited".into(),
            home_show_logo: false,
            home_show_search: false,
            home_show_footer: false,
            home_show_tagline: false,
            home_show_clock: true,
            ..Default::default()
        };
        let tiles = vec![Shortcut { title: "A".into(), url: "https://a.com/".into(), icon: None }];
        let html = start_page(&s, &tiles, &env());
        assert!(!html.contains("<h1>Pelagic</h1>") && !html.contains("<form") && !html.contains("<small>"));
        assert!(html.contains("id=\"clock\""));
        assert!(!html.contains("data-edit=") && !html.contains("data-add "));
    }

    #[test]
    fn add_tile_hidden_when_full() {
        let tiles: Vec<Shortcut> = (0..MAX_SHORTCUTS)
            .map(|i| Shortcut { title: format!("s{i}"), url: format!("https://s{i}.com/"), icon: None })
            .collect();
        let html = start_page(&HomeSettings::default(), &tiles, &env());
        assert!(!html.contains("data-add title"));
    }

    #[test]
    fn backgrounds() {
        let mut s = HomeSettings { home_bg: "color".into(), home_bg_color: "#FFF".into(), ..Default::default() };
        let html = start_page(&s, &[], &env());
        assert!(html.contains("background:#ffffff"));
        assert!(html.contains("color:#23140c")); // light background, dark ink
        s.home_bg = "image".into();
        s.home_bg_dim = 200;
        s.home_bg_blur = 10;
        // no photo available: ocean, no dim/blur
        let html = start_page(&s, &[], &env());
        assert!(html.contains("radial-gradient(circle at 50% 25%") && html.contains("rgba(0,0,0,0)"));
        let e = StartEnv { engine_name: "X".into(), background_url: Some("pelagic://home/bg.jpg?v=1')".into()) };
        let html = start_page(&s, &[], &e);
        assert!(html.contains("url('pelagic://home/bg.jpg?v=1\\27 \\29 ') center/cover"));
        assert!(html.contains("rgba(0,0,0,0.9)") && html.contains("filter:blur(10px)") && html.contains("inset:-20px"));
    }

    #[test]
    fn escapes_user_text() {
        let tiles = vec![
            Shortcut { title: "<b>x</b>\"".into(), url: "https://e.com/?a=1&b=\"2\"".into(), icon: None },
            Shortcut { title: "js".into(), url: "javascript:alert(1)".into(), icon: Some("x\" onerror=\"y".into()) },
        ];
        let e = StartEnv { engine_name: "<Evil>".into(), background_url: None };
        let html = start_page(&HomeSettings::default(), &tiles, &e);
        assert!(!html.contains("<b>x</b>") && !html.contains("<Evil>"));
        assert!(html.contains("&lt;b&gt;x&lt;/b&gt;&quot;"));
        assert!(html.contains("href=\"https://e.com/?a=1&amp;b=&quot;2&quot;\""));
        assert!(!html.contains("href=\"javascript:"));
        assert!(html.contains("data-open=\"javascript:alert(1)\""));
        assert!(html.contains("src=\"x&quot; onerror=&quot;y\""));
        assert!(html.contains("Search &lt;Evil&gt;"));
    }

    #[test]
    fn most_visited_one_per_host() {
        let h = |url: &str, title: &str, visits: i64| HistoryEntry { url: url.into(), title: title.into(), visits, last: 0.0, icon: None };
        let rows = vec![
            h("https://www.example.com/page", "Some page - Example", 2),
            h("https://example.com/", "Example | Home", 3),
            h("http://news.site/a", "", 10),
            h("about:blank", "x", 99),
            h("file:///C:/x.html", "f", 99),
        ];
        let top = most_visited(&rows, 8);
        assert_eq!(top.len(), 2);
        assert_eq!(top[0], Shortcut { title: "news.site".into(), url: "http://news.site/".into(), icon: None });
        assert_eq!(top[1].url, "https://www.example.com/");
        assert_eq!(top[1].title, "Example");
        assert_eq!(most_visited(&rows, 1).len(), 1);
    }

    #[test]
    fn urls() {
        assert_eq!(normalize_url("  example.com "), "https://example.com");
        assert_eq!(normalize_url("http://x.y"), "http://x.y");
        assert_eq!(normalize_url(""), "");
        assert_eq!(host_of("https://www.github.com/x"), "github.com");
        assert_eq!(host_of("not a url"), "not a url");
        assert_eq!(parse_color("#2A1408"), ("#2a1408".into(), (0x2a as f64 + 0x08 as f64) / 2.0 / 255.0));
        assert_eq!(parse_color("nonsense").0, "#000000");
    }
}
