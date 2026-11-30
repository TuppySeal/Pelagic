//! Non-browser checks from tests/extensions_test.py, plus metadata, matching, store-compatibility and update tests.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use extensions::editor;
use extensions::matching::{include_rule, match_rule};
use extensions::store::{KIND_CUSTOM, KIND_STYLE, KIND_USERSCRIPT};
use extensions::updates::{self, Fetch};
use extensions::*;

const USERSCRIPT: &str = "// ==UserScript==
// @name        Test Marker
// @version     1.0
// @description marks pages
// @include     http://127.0.0.1:*/*
// @grant       GM_getValue
// ==/UserScript==
GM_setValue('n', (GM_getValue('n', 0) + 1));
document.documentElement.setAttribute('data-us', 'ran');
GM_registerMenuCommand('Say hi', function () { document.documentElement.setAttribute('data-cmd', 'hi'); });
";

pub fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "pelagic_ext_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn userscript_header_parsed() {
    let m = parse_meta(USERSCRIPT);
    assert_eq!(m.name(), "Test Marker");
    assert_eq!(m.list("include"), ["http://127.0.0.1:*/*"]);
    assert_eq!(m.list("grant"), ["GM_getValue"]);
    assert_eq!(m.version(), "1.0");
    assert_eq!(m.run_at(), RunAt::End);
}

#[test]
fn plain_site_names_become_match_patterns() {
    assert_eq!(site_patterns("youtube.com"), ["*://youtube.com/*", "*://*.youtube.com/*"]);
    assert_eq!(site_patterns(" www.example.org/ "), ["*://example.org/*", "*://*.example.org/*"]);
    assert_eq!(site_patterns("*"), ["*://*/*"]);
    assert_eq!(site_patterns("<all_urls>"), ["*://*/*"]);
    assert_eq!(site_patterns("https://a.b/c*"), ["https://a.b/c*"]);
}

#[test]
fn meta_details() {
    let code = "x\n//   ==UserScript==\r\n// @name   First\r\n// @name   Second\r\n// @name:fr  Premier\r\n\
                // @NoFrames\r\n// @Match *://a.com/*\r\n// @match *://b.com/*\r\n// @run-at document-start\r\n\
                // @require https://x/lib.js\r\n// ==/UserScript==\r\nbody";
    let m = parse_meta(code);
    assert_eq!(m.name(), "First");
    assert_eq!(m.get("name:fr"), Some("Premier"));
    assert!(m.noframes());
    assert_eq!(m.str("noframes"), "", "a bare key doesn't swallow the next line");
    assert_eq!(m.list("match"), ["*://a.com/*", "*://b.com/*"]);
    assert_eq!(m.run_at(), RunAt::Start);
    assert_eq!(m.list("require"), ["https://x/lib.js"]);
    let none = parse_meta("console.log(1)");
    assert!(none.values.is_empty() && none.list("match").is_empty());
}

#[test]
fn header_round_trip() {
    let h = header_for("Mine", &["*://x.com/*".into()], "document-start", "desc");
    let m = parse_meta(&h);
    assert_eq!((m.name(), m.description(), m.run_at()), ("Mine", "desc", RunAt::Start));
    assert_eq!(m.list("match"), ["*://x.com/*"]);
    assert_eq!(parse_meta(&header_for("All", &[], "document-end", "")).list("match"), ["*://*/*"]);
}

#[test]
fn versions() {
    assert!(is_newer("1.10", "1.9"));
    assert!(is_newer("9.0", "1.0"));
    assert!(!is_newer("1.0", "1.0"));
    assert!(is_newer("1.0", ""));
    assert!(is_newer("1.0.1", "1.0"));
    assert!(is_newer("2.0", "2.0-beta") || !is_newer("2.0-beta", "2.0.1"));
}

fn hit(meta_lines: &str, url: &str) -> bool {
    let code = format!("// ==UserScript==\n{meta_lines}// ==/UserScript==\n");
    Matcher::from_meta(&parse_meta(&code)).matches(url)
}

#[test]
fn match_patterns() {
    let yt = "// @match *://youtube.com/*\n// @match *://*.youtube.com/*\n";
    assert!(hit(yt, "https://www.youtube.com/watch?v=1"));
    assert!(hit(yt, "http://youtube.com/"));
    assert!(hit(yt, "https://m.youtube.com:8443/x#frag"));
    assert!(!hit(yt, "https://notyoutube.com/"));
    assert!(!hit(yt, "https://youtube.com.evil.net/"));
    assert!(!hit(yt, "ftp://youtube.com/"));
    let all = "// @match *://*/*\n";
    assert!(hit(all, "https://anything.org/a/b?c"));
    assert!(!hit(all, "file:///C:/x.html"));
    assert!(!hit(all, "pelagic://start"), "Pelagic's own pages never get scripts");
    assert!(!hit(all, "about:blank"));
    assert!(hit("// @match <all_urls>\n", "file:///C:/x.html"));
    let path = "// @match https://site.org/docs/*\n";
    assert!(hit(path, "https://site.org/docs/a"));
    assert!(!hit(path, "https://site.org/blog/a"));
    assert!(!hit(path, "http://site.org/docs/a"));
    assert!(hit("// @match http://127.0.0.1:*/*\n", "http://127.0.0.1:5000/x"));
    assert!(!hit("// @match http://127.0.0.1:80/*\n", "http://127.0.0.1:5000/x"));
    assert!(hit("", "https://no.patterns/"), "no @match/@include runs everywhere");
    assert!(match_rule("nonsense").is_none());
}

#[test]
fn include_exclude() {
    assert!(hit("// @include http://127.0.0.1:*/*\n", "http://127.0.0.1:8080/?4"));
    assert!(!hit("// @include http://127.0.0.1:*/*\n", "http://localhost:8080/"));
    assert!(hit("// @include *\n", "https://a.b/"));
    assert!(hit("// @include https://www.google.tld/*\n", "https://www.google.co.uk/search"));
    assert!(hit("// @include https://www.google.tld/*\n", "https://www.google.de/"));
    assert!(hit("// @include HTTPS://EXAMPLE.COM/*\n", "https://example.com/a"), "includes ignore case");
    assert!(hit(r"// @include /^https:\/\/(www\.)?reddit\.com\/r\/.*$/
","https://www.reddit.com/r/rust"));
    let ex = "// @match *://*.example.com/*\n// @exclude *://*.example.com/private*\n";
    assert!(hit(ex, "https://www.example.com/public"));
    assert!(!hit(ex, "https://www.example.com/private/x"));
    let exm = "// @match *://*/*\n// @exclude-match *://bank.com/*\n";
    assert!(!hit(exm, "https://bank.com/login"));
    assert!(hit(exm, "https://news.com/"));
    let r = include_rule("/abc/i").unwrap();
    assert_eq!((r.source.as_str(), r.flags.as_str()), ("abc", "i"));
}

#[test]
fn store_install_enable_remove() {
    let root = temp_dir("store");
    let mut exts = Extensions::open(&root);
    assert!(exts.items.is_empty() && root.join("extensions").is_dir());
    let src = "https://greasyfork.org/scripts/1/Test.user.js";
    let reqs = vec![("https://z/b.js".to_string(), "var B=1;".to_string()), ("https://a/a.js".to_string(), "var A=2;".to_string())];
    let e = exts.install(USERSCRIPT, src, KIND_USERSCRIPT, Some(&reqs), None).unwrap();
    assert_eq!(e.id.len(), 12);
    assert!(e.id.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!((e.name.as_str(), e.version.as_str(), e.description.as_str()), ("Test Marker", "1.0", "marks pages"));
    assert_eq!(e.sites, ["http://127.0.0.1:*/*"]);
    assert!(e.enabled && e.installed > 0.0);
    assert_eq!(exts.code(&e), USERSCRIPT);
    assert_eq!(exts.requires(&e), reqs, "@require code keeps its order");
    // reinstall from the same address replaces it in place
    let again = exts.install(&USERSCRIPT.replace("1.0", "1.1"), src, KIND_USERSCRIPT, None, None).unwrap();
    assert_eq!((again.id.as_str(), exts.items.len(), again.version.as_str()), (e.id.as_str(), 1, "1.1"));
    assert_eq!(again.installed, e.installed);
    assert_eq!(exts.requires(&again), reqs, "requires kept when not given");
    exts.set_enabled(&e.id, false).unwrap();
    assert!(!Extensions::open(&root).get(&e.id).unwrap().enabled);
    assert!(exts.scripts_for("http://127.0.0.1:9/", true, &[]).is_empty(), "disabled script doesn't run");
    exts.set_enabled(&e.id, true).unwrap();
    assert_eq!(exts.scripts_for("http://127.0.0.1:9/", true, &[]).len(), 1);
    let untitled = exts.install("alert(1)", "", KIND_CUSTOM, None, None).unwrap();
    assert_eq!(untitled.name, "Untitled script");
    assert_eq!(exts.items.len(), 2, "no source: always a new one");
    exts.remove(&e.id).unwrap();
    assert!(exts.get(&e.id).is_none());
    assert!(!root.join("extensions").join(format!("{}.user.js", e.id)).exists());
    assert!(!root.join("extensions").join(format!("{}.requires.json", e.id)).exists());
    assert_eq!(Extensions::open(&root).items.len(), 1);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn store_reads_python_index() {
    let root = temp_dir("py");
    let dir = root.join("extensions");
    fs::create_dir_all(&dir).unwrap();
    // as Python's json.dumps(indent=2) writes it, with an unknown field and an old item without "enabled"
    let index = r#"[
  {
    "id": "a1b2c3d4e5f6",
    "enabled": false,
    "installed": 1732000000.5,
    "name": "Caf\u00e9 helper",
    "description": "",
    "version": "2.0",
    "kind": "userscript",
    "source": "pelagic:darkmode",
    "sites": ["*://*/*"],
    "updated": 1732000001.25,
    "future_field": {"x": 1}
  },
  {"id": "000000000001", "name": "Old", "sites": []}
]"#;
    fs::write(dir.join("index.json"), index).unwrap();
    fs::write(dir.join("a1b2c3d4e5f6.user.js"), "// ==UserScript==\r\n// @name x\r\n// ==/UserScript==\r\n").unwrap();
    fs::write(dir.join("a1b2c3d4e5f6.requires.json"), r#"{"https://z/1.js": "one", "https://a/2.js": "two"}"#).unwrap();
    let exts = Extensions::open(&root);
    assert_eq!(exts.items.len(), 2);
    let e = exts.get("a1b2c3d4e5f6").unwrap().clone();
    assert_eq!(e.name, "Café helper");
    assert!(!e.enabled);
    assert_eq!(e.installed, 1732000000.5);
    assert_eq!(e.extra["future_field"]["x"], 1);
    assert_eq!(exts.requires(&e).iter().map(|(u, _)| u.as_str()).collect::<Vec<_>>(), ["https://z/1.js", "https://a/2.js"]);
    let old = exts.get("000000000001").unwrap();
    assert!(old.enabled && old.kind == "userscript" && old.source.is_empty());
    exts.save().unwrap();
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(dir.join("index.json")).unwrap()).unwrap();
    let keys: Vec<&str> = v[0].as_object().unwrap().keys().map(|k| k.as_str()).collect();
    for k in ["id", "enabled", "installed", "name", "description", "version", "kind", "source", "sites", "updated", "future_field"] {
        assert!(keys.contains(&k), "{k} kept");
    }
    // a broken index gives an empty list rather than an error
    fs::write(dir.join("index.json"), "{not json").unwrap();
    assert!(Extensions::open(&root).items.is_empty());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn injected_source_and_loader() {
    let root = temp_dir("inject");
    let mut exts = Extensions::open(&root);
    let reqs = vec![("https://cdn/lib.js".to_string(), "var LIB = 42;".to_string())];
    let e = exts.install(USERSCRIPT, "https://x/t.user.js", KIND_USERSCRIPT, Some(&reqs), None).unwrap();
    let src = exts.build_source(&e, &[]);
    assert!(src.starts_with("// ==UserScript=="));
    for part in ["__wf_gm_", "function GM_getValue", "function GM_registerMenuCommand", "function GM_xmlhttpRequest",
                 "function GM_addStyle", "var LIB = 42;", "data-us", "[Pelagic] Test Marker failed:"] {
        assert!(src.contains(part), "{part}");
    }
    assert!(src.contains(&serde_json::to_string(&e.id).unwrap()));
    let init = exts.init_script(&[]);
    assert!(init.contains("__pelagicExtDone") && init.contains("document-end") && init.contains(&e.id));
    // never declares a global named ipc (wry owns window.ipc)
    for js in [init.as_str(), src.as_str()] {
        assert!(!js.contains("var ipc") && !js.contains("let ipc") && !js.contains("const ipc") && !js.contains("function ipc"));
    }
    assert!(exts.page_script("http://127.0.0.1:1/", &[]).contains(&e.id));
    assert!(!exts.page_script("https://elsewhere.org/", &[]).contains(&e.id));
    let ps = exts.scripts_for("http://127.0.0.1:1/", true, &[]);
    assert_eq!((ps.len(), ps[0].run_at, ps[0].frames), (1, RunAt::End, true));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn noframes_scripts_skip_frames() {
    let root = temp_dir("frames");
    let mut exts = Extensions::open(&root);
    exts.install("// ==UserScript==\n// @name F\n// @match *://*/*\n// @noframes\n// ==/UserScript==\n", "", KIND_CUSTOM, None, None).unwrap();
    assert_eq!(exts.scripts_for("https://a.com/", true, &[]).len(), 1);
    assert!(exts.scripts_for("https://a.com/", false, &[]).is_empty());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn menu_commands() {
    assert!(menu_commands_js().contains("__wfMenu"));
    assert_eq!(run_menu_command_js("ab\"c", 2), r#"(function(){var c=(window.__wfMenu||{})["ab\"c"];c&&c[2]&&c[2].fn();})()"#);
    let raw = r#"[["abc",0,"Say hi"],["def",3,"Other"]]"#;
    let want = vec![
        MenuCommand { ext_id: "abc".into(), index: 0, caption: "Say hi".into() },
        MenuCommand { ext_id: "def".into(), index: 3, caption: "Other".into() },
    ];
    assert_eq!(parse_menu_commands(raw), want);
    assert_eq!(parse_menu_commands(&serde_json::to_string(raw).unwrap()), want, "double-encoded by wry");
    assert!(parse_menu_commands("garbage").is_empty());
    assert!(parse_menu_commands("null").is_empty());
}

#[test]
fn custom_site_style_and_script() {
    let f = editor::EditorFields { style: true, name: " Hide content ".into(), sites: "127.0.0.1".into(),
                                   body: "#content { visibility: hidden !important; }".into() };
    let (code, kind) = editor::result_code(&f);
    assert_eq!(kind, KIND_STYLE);
    let m = parse_meta(&code);
    assert_eq!((m.name(), m.run_at()), ("Hide content", RunAt::Start));
    assert_eq!(m.list("match"), ["*://127.0.0.1/*", "*://*.127.0.0.1/*"]);
    assert_eq!(editor::style_css(&code).unwrap(), f.body);
    assert!(Matcher::from_meta(&m).matches("http://127.0.0.1:8000/?6"));
    let root = temp_dir("style");
    let mut exts = Extensions::open(&root);
    let e = exts.install(&code, "", kind, None, None).unwrap();
    let back = editor::fields(Some(&e), &code);
    assert_eq!((back.style, back.name.as_str(), back.sites.as_str(), back.body.as_str()), (true, "Hide content", "127.0.0.1", f.body.as_str()));
    let new = editor::fields(None, "");
    assert!(new.style && new.name.is_empty() && new.body.is_empty());
    // editing a downloaded userscript keeps its header and kind
    let u = exts.install(USERSCRIPT, "https://x/u.user.js", KIND_USERSCRIPT, None, None).unwrap();
    let mut uf = editor::fields(Some(&u), USERSCRIPT);
    assert!(!uf.style && uf.body.starts_with("GM_setValue"));
    uf.body = "console.log(2);".into();
    let (ucode, ukind) = editor::save_edit(&u, USERSCRIPT, &uf);
    assert_eq!(ukind, KIND_USERSCRIPT);
    assert!(ucode.ends_with("==/UserScript==\nconsole.log(2);") && parse_meta(&ucode).name() == "Test Marker");
    let sf = editor::EditorFields { style: false, name: "S".into(), sites: "".into(), body: "x()".into() };
    let (scode, skind) = editor::result_code(&sf);
    assert_eq!((skind, parse_meta(&scode).list("match")), (KIND_CUSTOM, &["*://*/*".to_string()][..]));
    assert_eq!(e.list_line(), "Style · *://127.0.0.1/*, *://*.127.0.0.1/*");
    let _ = fs::remove_dir_all(root);
}

struct FakeNet {
    pages: HashMap<String, String>,
    asked: RefCell<Vec<String>>,
}
impl Fetch for FakeNet {
    fn fetch(&self, url: &str) -> Result<String, String> {
        self.asked.borrow_mut().push(url.to_string());
        self.pages.get(url).cloned().ok_or_else(|| format!("404 {url}"))
    }
}

#[test]
fn install_and_update_from_websites() {
    let v1 = "// ==UserScript==\n// @name Up\n// @version 1.0\n// @updateURL https://gf/1.meta.js\n// @downloadURL https://gf/1.user.js\n// @require https://cdn/r1.js\n// ==/UserScript==\nv1";
    let v2 = v1.replace("1.0\n", "2.0\n").replace("\nv1", "\nv2").replace("r1.js", "r2.js");
    let meta2 = v2.split("// ==/UserScript==").next().unwrap().to_string() + "// ==/UserScript==\n";
    let net = FakeNet {
        pages: HashMap::from([
            ("https://gf/1.user.js".to_string(), v1.to_string()),
            ("https://cdn/r1.js".to_string(), "R1".to_string()),
            ("https://cdn/r2.js".to_string(), "R2".to_string()),
            ("https://gf/1.meta.js".to_string(), meta2.clone()),
            ("https://gf/plain.user.js".to_string(), "no header here".to_string()),
        ]),
        asked: RefCell::new(vec![]),
    };
    let (code, reqs) = updates::fetch_with_requires(&net, "https://gf/1.user.js").unwrap();
    assert_eq!((code.as_str(), reqs.clone()), (v1, vec![("https://cdn/r1.js".to_string(), "R1".to_string())]));
    assert!(updates::fetch_with_requires(&net, "https://gf/plain.user.js").unwrap_err().contains("doesn't contain a userscript"));
    let root = temp_dir("upd");
    let mut exts = Extensions::open(&root);
    let sum = updates::install_summary(&exts, &code, "https://gf/1.user.js");
    assert_eq!((sum.existing.clone(), sum.name.as_str(), sum.runs_on.as_str()), (None, "Up", "every site"));
    let e = exts.install(&code, "https://gf/1.user.js", KIND_USERSCRIPT, Some(&reqs), None).unwrap();
    assert_eq!(updates::install_summary(&exts, &code, "https://gf/1.user.js").existing, Some(e.id.clone()));
    // the site now has 2.0: the .meta.js says so, and the full script and its new @require are fetched
    let mut later = net.pages.clone();
    later.insert("https://gf/1.user.js".into(), v2.clone());
    let net2 = FakeNet { pages: later, asked: RefCell::new(vec![]) };
    let found = updates::check_all(&net2, &exts);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].1.code, v2);
    assert_eq!(found[0].1.requires, vec![("https://cdn/r2.js".to_string(), "R2".to_string())]);
    assert_eq!(net2.asked.borrow()[0], "https://gf/1.meta.js", "checks the small .meta.js first");
    // an unchanged .meta.js means no download of the full script
    let same = FakeNet { pages: HashMap::from([("https://gf/1.meta.js".to_string(), meta2.replace("2.0", "1.0"))]), asked: RefCell::new(vec![]) };
    assert!(updates::check_all(&same, &exts).is_empty());
    assert_eq!(same.asked.borrow().len(), 1);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn update_check_details() {
    let v1 = "// ==UserScript==\n// @name Up\n// @version 1.0\n// ==/UserScript==\nv1";
    let v2 = "// ==UserScript==\n// @name Up\n// @version 1.1\n// @require https://cdn/r.js\n// ==/UserScript==\nv2";
    let net = FakeNet {
        pages: HashMap::from([
            ("https://site/s.user.js".to_string(), v2.to_string()),
            ("https://cdn/r.js".to_string(), "R".to_string()),
        ]),
        asked: RefCell::new(vec![]),
    };
    let root = temp_dir("upd2");
    let mut exts = Extensions::open(&root);
    let e = exts.install(v1, "https://site/s.user.js", KIND_USERSCRIPT, None, None).unwrap();
    let local = exts.install(v1, "", KIND_CUSTOM, None, None).unwrap();
    let http = exts.install(v1, "http://insecure/s.user.js", KIND_USERSCRIPT, None, None).unwrap();
    assert!(updates::check_update(&net, &exts, &local).unwrap().is_none());
    assert!(updates::check_update(&net, &exts, &http).unwrap().is_none(), "only https addresses are checked");
    let up = updates::check_update(&net, &exts, &e).unwrap().unwrap();
    assert_eq!(up.requires, vec![("https://cdn/r.js".to_string(), "R".to_string())]);
    let all = updates::check_all(&net, &exts);
    assert_eq!(all.len(), 1);
    let new = updates::apply_update(&mut exts, &all[0].0, &all[0].1).unwrap().unwrap();
    assert_eq!((new.id, new.version.as_str(), exts.items.len()), (e.id.clone(), "1.1", 3));
    assert!(updates::check_all(&net, &exts).is_empty(), "up to date now");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn url_helpers() {
    assert!(is_userscript_url("https://greasyfork.org/scripts/1/My%20Script.user.js"));
    assert!(is_userscript_url("https://greasyfork.org/scripts/1/My Script – HD.user.js"));
    assert!(!is_userscript_url("http://greasyfork.org/x.user.js"));
    assert!(!is_userscript_url("https://greasyfork.org/x.js"));
    // addresses with spaces and dashes are sent percent-encoded, keeping existing %XX
    assert_eq!(
        updates::encode_url("http://127.0.0.1:5/scripts/1/My Script – HD %28Video%2C X%29.user.js"),
        "http://127.0.0.1:5/scripts/1/My%20Script%20%E2%80%93%20HD%20%28Video%2C%20X%29.user.js"
    );
    assert_eq!(updates::base_domain("www.bbc.co.uk"), "bbc.co.uk");
    assert_eq!(updates::base_domain("m.youtube.com"), "youtube.com");
    assert_eq!(updates::base_domain("localhost"), "localhost");
    assert_eq!(updates::greasy_fork_for("www.reddit.com"), "https://greasyfork.org/en/scripts/by-site/reddit.com");
}
