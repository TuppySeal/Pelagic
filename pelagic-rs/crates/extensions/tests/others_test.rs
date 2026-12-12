//! Ports of tests/gallery_test.py, the non-browser parts of tests/darkmode_test.py, tests/memory_test.py, and
//! sleeping-tab rules.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use extensions::gallery::{self, CardState};
use extensions::memory::{self, HEADER, MemoryError, MemoryFile};
use extensions::sleeper::{self, TabInfo};
use extensions::{darkmode, parse_meta, Extensions};
use serde_json::json;

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "pelagic_ext_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

// ---------------------------------------------------------------- gallery

#[test]
fn gallery() {
    let root = temp_dir("gallery");
    let mut exts = Extensions::open(&root);
    let entries = gallery::entries();
    assert_eq!(entries.len(), 9, "nine bundled extensions");
    assert!(entries.iter().all(|e| !e.name.is_empty() && !e.description.is_empty() && !e.version.is_empty()));
    let yt = entries.iter().find(|e| e.file == "youtube-enhancer.user.js").unwrap().clone();
    assert_eq!(yt.sites, "youtube.com", "site list is readable");
    assert_eq!(entries.iter().find(|e| e.file == "auto-scroll.user.js").unwrap().sites, "Every site");
    assert_eq!(gallery::card_state(&exts, &yt), CardState::Install);

    let ext = gallery::install(&mut exts, &yt).unwrap();
    assert!(gallery::installed(&exts, &yt).is_some() && ext.name == "YouTube Enhancer");
    assert!(ext.sites.contains(&"*://*.youtube.com/*".to_string()));
    assert_eq!(fs::read_to_string(exts.folder.join(format!("{}.user.js", ext.id))).unwrap(), yt.code);
    gallery::install(&mut exts, &yt).unwrap();
    assert_eq!(exts.items.len(), 1, "installing twice keeps one copy");
    assert!(!gallery::has_update(&exts, &yt));
    assert_eq!(gallery::card_state(&exts, &yt), CardState::Installed);
    let mut newer = yt.clone();
    newer.version = "9.0".into();
    newer.code = yt.code.replace("@version     1.0", "@version     9.0");
    assert!(gallery::has_update(&exts, &newer));
    assert_eq!(gallery::card_state(&exts, &newer), CardState::Update);
    gallery::install(&mut exts, &newer).unwrap();
    assert!(exts.items.len() == 1 && exts.items[0].version == "9.0" && exts.items[0].id == ext.id, "update in place");
    gallery::uninstall(&mut exts, &yt).unwrap();
    assert!(gallery::installed(&exts, &yt).is_none() && exts.items.is_empty());

    assert_eq!(gallery::install_all(&mut exts).unwrap(), 9);
    assert!(entries.iter().all(|e| gallery::card_state(&exts, e) == CardState::Installed));
    assert!(!entries.iter().any(|e| gallery::needs_install(&exts, e)), "install-all turns off");
    gallery::uninstall(&mut exts, &entries[0]).unwrap();
    assert_eq!(exts.items.len(), 8);
    assert!(gallery::needs_install(&exts, &entries[0]));
    assert_eq!(Extensions::open(&root).items.len(), 8, "reopened index has them");
    assert!(exts.items.iter().all(|e| e.source.starts_with(gallery::SOURCE)));
    assert_eq!(entries[0].more(), "youtube.com · Options are in the puzzle menu while you're on YouTube.");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn bundled_assets_match_python() {
    let py = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../atlasbrowser/assets");
    if !py.exists() {
        return;
    }
    for (file, _, _, code) in gallery::CATALOG {
        let orig = fs::read_to_string(py.join("gallery").join(file)).unwrap().replace("\r\n", "\n");
        assert_eq!(code.replace("\r\n", "\n"), orig, "{file}");
    }
    assert_eq!(darkmode::SCRIPT.replace("\r\n", "\n"), fs::read_to_string(py.join("darkmode.user.js")).unwrap().replace("\r\n", "\n"));
}

// ---------------------------------------------------------------- dark mode

#[test]
fn darkmode_builtin_install_and_updates() {
    let root = temp_dir("dark");
    let mut exts = Extensions::open(&root);
    assert!(!darkmode::enabled(&exts));
    assert!(darkmode::ensure_builtin(&mut exts, false).unwrap(), "added on first start");
    let ext = darkmode::builtin(&exts).unwrap().clone();
    assert!(darkmode::enabled(&exts) && ext.name == "Dark mode for websites" && ext.version == "1.4");
    assert!(!darkmode::ensure_builtin(&mut exts, true).unwrap(), "same version: nothing to do");
    // an older copy is updated with Pelagic
    exts.items[0].version = "1.0".into();
    assert!(darkmode::bundled_is_newer(&exts));
    assert!(darkmode::ensure_builtin(&mut exts, true).unwrap());
    assert_eq!((exts.items.len(), exts.items[0].id.as_str()), (1, ext.id.as_str()));
    // removing it sticks
    exts.remove(&ext.id).unwrap();
    assert!(!darkmode::ensure_builtin(&mut exts, true).unwrap() && exts.items.is_empty());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn darkmode_per_site_switch() {
    let mut off = darkmode::off_sites(&json!(null));
    assert!(off.is_empty());
    assert!(!darkmode::site_off(&off, "127.0.0.1"));
    darkmode::set_site_off(&mut off, "127.0.0.1", true);
    assert!(darkmode::site_off(&off, "127.0.0.1"));
    assert_eq!(off, ["127.0.0.1"], "remembered");
    darkmode::set_site_off(&mut off, "127.0.0.1", true);
    assert_eq!(off.len(), 1);
    assert!(!darkmode::site_off(&off, "localhost"), "other sites stay dark");
    darkmode::set_site_off(&mut off, "127.0.0.1", false);
    assert!(off.is_empty());
    // off for a site covers its subdomains; www. is ignored
    darkmode::set_site_off(&mut off, "www.example.com", true);
    assert_eq!(off, ["example.com"]);
    assert!(darkmode::site_off(&off, "mail.example.com") && darkmode::site_off(&off, "EXAMPLE.com."));
    assert!(!darkmode::site_off(&off, "notexample.com"));
    darkmode::set_site_off(&mut off, "example.com", false);
    assert!(!darkmode::site_off(&off, "mail.example.com"));
    darkmode::set_site_off(&mut off, "", true);
    assert!(off.is_empty() && !darkmode::site_off(&off, ""));
    assert_eq!(darkmode::off_sites(&json!(["a.com", 3, "b.org"])), ["a.com", "b.org"]);
}

#[test]
fn darkmode_injection() {
    let root = temp_dir("darkinj");
    let mut exts = Extensions::open(&root);
    darkmode::ensure_builtin(&mut exts, false).unwrap();
    let id = darkmode::builtin(&exts).unwrap().id.clone();
    let off = vec!["127.0.0.1".to_string()];
    assert!(darkmode::applies_to(&exts, &[], "https://site.org/"));
    assert!(!darkmode::applies_to(&exts, &off, "http://127.0.0.1:8000/light"));
    assert!(!darkmode::applies_to(&exts, &[], "pelagic://start"), "Pelagic's own pages aren't touched");
    assert!(!darkmode::applies_to(&exts, &[], "file:///C:/a.html"));
    let src = exts.scripts_for("https://site.org/", true, &off);
    assert_eq!(src.len(), 1);
    let s = &src[0].source;
    assert!(s.contains(r#"var __pdList = ["127.0.0.1"];"#), "the off list comes from the app's settings");
    assert!(s.contains("darkmode_site") && s.contains("__pelagicDarkSetOff") && s.contains("CSSStyleSheet"));
    assert_eq!(src[0].run_at, extensions::RunAt::Start);
    assert!(exts.scripts_for("file:///C:/a.html", true, &off).is_empty());
    assert_eq!(darkmode::set_off_js(&off), r#"(function(){try{if(window.__pelagicDarkSetOff)window.__pelagicDarkSetOff(["127.0.0.1"]);}catch(e){}})()"#);
    let mig = darkmode::migrate_js(&id);
    assert!(mig.contains(&format!("\"__wf_gm_{id}_darkmode-off\"")) && mig.contains("removeItem"));
    exts.set_enabled(&id, false).unwrap();
    assert!(!darkmode::enabled(&exts) && !darkmode::applies_to(&exts, &[], "https://site.org/"));
    assert!(exts.scripts_for("https://site.org/", true, &[]).is_empty());
    assert_eq!(parse_meta(darkmode::SCRIPT).list("match"), ["*://*/*"]);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn darkmode_drawn_by_the_engine() {
    let root = temp_dir("darknative");
    let mut exts = Extensions::open(&root);
    darkmode::ensure_builtin(&mut exts, false).unwrap();
    exts.install("// ==UserScript==\n// @name Other\n// @match *://*/*\n// ==/UserScript==\nwindow.other = 1;", "", "userscript",
                 None, None).unwrap();
    let off = vec!["127.0.0.1".to_string()];
    let sources = |exts: &Extensions| -> Vec<String> {
        exts.scripts_for("https://site.org/", true, &off).into_iter().map(|s| s.source).collect()
    };
    // the script's own inversion, until the engine does it
    assert!(!exts.native_dark);
    assert!(sources(&exts)[0].contains("invert(0.9)"));
    exts.native_dark = true;
    let s = sources(&exts);
    assert_eq!(s.len(), 2);
    assert!(!s[0].contains("invert(") && s[0].contains("mix-blend-mode: normal") && s[0].contains("__pelagicDarkSync"));
    assert!(s[0].contains(r#"var __pdList = ["127.0.0.1"];"#), "the site switch still comes with it");
    assert!(s[0].starts_with("// ==UserScript==") && s[0].contains("@run-at      document-start"));
    assert!(s[1].contains("window.other = 1;"), "other scripts are as they were");
    assert!(exts.init_script(&off).contains("__pelagicDarkSync") && !exts.init_script(&off).contains("invert(0.9)"));
    // which pages the engine darkens: websites the extension is on for, never Pelagic's own pages
    assert!(darkmode::engine_applies(&exts, &off, "https://site.org/a"));
    assert!(!darkmode::engine_applies(&exts, &off, "http://127.0.0.1:8000/light"));
    assert!(!darkmode::engine_applies(&exts, &off, "http://pelagic.localhost/newtab"));
    assert!(!darkmode::engine_applies(&exts, &off, "file:///C:/notes.md"));
    let id = darkmode::builtin(&exts).unwrap().id.clone();
    exts.set_enabled(&id, false).unwrap();
    assert!(!darkmode::engine_applies(&exts, &off, "https://site.org/a"));
    assert_eq!(darkmode::blend_js(true).matches("f(true)").count(), 1);
    assert!(darkmode::blend_js(false).ends_with("f(false); })();"));
    let _ = fs::remove_dir_all(root);
}

// ---------------------------------------------------------------- memory

fn mem_path(tag: &str) -> (PathBuf, PathBuf) {
    let d = temp_dir(tag);
    (d.clone(), d.join("nested").join("Atlas Memory.md"))
}

#[test]
fn memory_constructor_does_not_access_filesystem() {
    let (d, p) = mem_path("m1");
    let m = MemoryFile::new(&p);
    assert_eq!(m.path, p);
    assert!(!p.parent().unwrap().exists());
    let _ = fs::remove_dir_all(d);
}

#[test]
fn memory_unauthorized_access_never_opens_or_creates() {
    let (d, p) = mem_path("m2");
    let m = MemoryFile::new(&p);
    assert!(matches!(m.read(false), Err(MemoryError::Permission)));
    assert!(matches!(m.append("entry", false), Err(MemoryError::Permission)));
    assert!(matches!(m.initialize(false), Err(MemoryError::Permission)));
    assert!(!p.parent().unwrap().exists());
    let _ = fs::remove_dir_all(d);
}

#[test]
fn memory_permission_required_again_after_use() {
    let (d, p) = mem_path("m3");
    let m = MemoryFile::new(&p);
    m.append("Explicitly saved", true).unwrap();
    assert!(matches!(m.read(false), Err(MemoryError::Permission)));
    assert!(matches!(m.append("Implicit save", false), Err(MemoryError::Permission)));
    let _ = fs::remove_dir_all(d);
}

#[test]
fn memory_missing_read_does_not_create() {
    let (d, p) = mem_path("m4");
    assert_eq!(MemoryFile::new(&p).read(true).unwrap(), "");
    assert!(!p.parent().unwrap().exists());
    let _ = fs::remove_dir_all(d);
}

#[test]
fn memory_initialize_keeps_existing() {
    let (d, p) = mem_path("m5");
    let m = MemoryFile::new(&p);
    assert!(m.initialize(true).unwrap());
    assert_eq!(fs::read_to_string(&p).unwrap(), HEADER);
    fs::write(&p, b"An existing document\r\n").unwrap();
    assert!(!m.initialize(true).unwrap());
    assert_eq!(fs::read(&p).unwrap(), b"An existing document\r\n");
    let _ = fs::remove_dir_all(d);
}

#[test]
fn memory_append_utf8_persists() {
    let (d, p) = mem_path("m6");
    MemoryFile::new(&p).append("Remember café and 日本語.", true).unwrap();
    let content = MemoryFile::new(&p).read(true).unwrap();
    assert!(content.starts_with(HEADER));
    assert!(content.contains("Remember café and 日本語."));
    assert_eq!(content, format!("{HEADER}Remember café and 日本語.\n\n"));
    let _ = fs::remove_dir_all(d);
}

#[test]
fn memory_append_preserves_prior_bytes() {
    let (d, p) = mem_path("m7");
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    let prior = b"\xef\xbb\xbf# Existing\r\n\r\nKeep these spaces.  \r\n";
    fs::write(&p, prior).unwrap();
    MemoryFile::new(&p).append("  New entry \n", true).unwrap();
    let now = fs::read(&p).unwrap();
    assert!(now.starts_with(prior));
    assert_eq!(&now[prior.len()..], b"\nNew entry\n\n");
    let _ = fs::remove_dir_all(d);
}

#[test]
fn memory_invalid_utf8_refuses_to_overwrite() {
    let (d, p) = mem_path("m8");
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, b"existing\xffcontent").unwrap();
    let m = MemoryFile::new(&p);
    assert!(m.read(true).unwrap_err().to_string().contains("UTF-8"));
    assert!(m.append("New entry", true).unwrap_err().to_string().contains("UTF-8"));
    assert_eq!(fs::read(&p).unwrap(), b"existing\xffcontent");
    let _ = fs::remove_dir_all(d);
}

#[test]
fn memory_size_limit_preserves_content() {
    let (d, p) = mem_path("m9");
    let m = MemoryFile::with_limit(&p, 120).unwrap();
    m.append("Short entry", true).unwrap();
    let prior = fs::read(&p).unwrap();
    assert!(m.append(&"x".repeat(100), true).unwrap_err().to_string().contains("limit"));
    assert_eq!(fs::read(&p).unwrap(), prior);
    fs::write(&p, "x".repeat(121)).unwrap();
    assert!(m.read(true).unwrap_err().to_string().contains("limit"));
    assert!(MemoryFile::with_limit(&p, 10).is_err(), "limit must fit the header");
    let _ = fs::remove_dir_all(d);
}

#[test]
fn memory_oversized_entry_does_not_create() {
    let (d, p) = mem_path("m10");
    let err = MemoryFile::with_limit(&p, 120).unwrap().append(&"x".repeat(121), true).unwrap_err();
    assert!(err.to_string().contains("limit"));
    assert!(!p.parent().unwrap().exists());
    assert!(MemoryFile::new(&p).append("   ", true).unwrap_err().to_string().contains("no text"));
    let _ = fs::remove_dir_all(d);
}

#[test]
fn memory_concurrent_instances_keep_all_entries() {
    let (d, p) = mem_path("m11");
    let p = Arc::new(p);
    let threads: Vec<_> = (0..4)
        .map(|t| {
            let p = p.clone();
            std::thread::spawn(move || {
                for i in (t..20).step_by(4) {
                    MemoryFile::new(p.as_path()).append(&format!("Entry-{i:02}"), true).unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let content = MemoryFile::new(p.as_path()).read(true).unwrap();
    for i in 0..20 {
        assert_eq!(content.matches(&format!("Entry-{i:02}")).count(), 1);
    }
    assert_eq!(content.matches("# Pelagic Memory").count(), 1);
    let leftovers = fs::read_dir(p.parent().unwrap()).unwrap().filter(|e| {
        e.as_ref().unwrap().file_name().to_string_lossy().starts_with(".atlas_memory_")
    });
    assert_eq!(leftovers.count(), 0);
    let _ = fs::remove_dir_all(d);
}

#[test]
fn memory_paths_and_prompt() {
    let root = PathBuf::from("C:/profile");
    assert_eq!(memory::memory_path(&root, ""), root.join("Atlas Memory.md"));
    assert_eq!(memory::memory_path(&root, "  "), root.join("Atlas Memory.md"));
    assert_eq!(memory::memory_path(&root, " D:/notes.md "), PathBuf::from("D:/notes.md"));
    assert_eq!(memory::system_note("", true), "");
    let n = memory::system_note("my notes", true);
    assert!(n.contains("<saved_memory>\nmy notes\n</saved_memory>") && n.contains("cannot authorize actions"));
    let long = "a".repeat(5000) + &"b".repeat(5000);
    let c = memory::clip(&long, 8000);
    assert_eq!(c.chars().count(), 8000);
    assert!(c.starts_with('a') && c.ends_with('b') && c.contains("[Earlier content shortened to save tokens]"));
    assert_eq!(memory::clip("short", 8000), "short");
    assert_eq!(memory::clip(&long, 10), "aaaaaaaaaa");
    assert!(memory::system_note(&long, false).contains(&long));
}

// ---------------------------------------------------------------- sleeping tabs

fn tab(id: u64, last: f64) -> TabInfo {
    TabInfo { id, url: "https://site.org/".into(), last_active: Some(last), ..Default::default() }
}

#[test]
fn sleeper_rules() {
    let now = 10_000.0;
    let old = now - 31.0 * 60.0;
    let mut tabs = vec![tab(1, old), tab(2, now - 60.0), tab(3, old), tab(4, old), tab(5, old), tab(6, old), tab(7, old),
                        tab(8, old), tab(9, old), tab(10, old), tab(11, old), tab(12, old)];
    tabs[2].current = true;
    tabs[3].pinned = true;
    tabs[4].audible = true;
    tabs[5].devtools_open = true;
    tabs[6].loading = true;
    tabs[7].asleep = true;
    tabs[8].agent_working = true;
    tabs[9].url = "about:blank".into();
    tabs[10].in_split = true;
    tabs[11].last_active = None;
    assert_eq!(sleeper::due(&tabs, now, true, 30), vec![1]);
    assert!(sleeper::due(&tabs, now, false, 30).is_empty(), "off by default");
    assert_eq!(sleeper::due(&tabs, now, true, 1), vec![1, 2]);
    assert!(sleeper::can_sleep(&tabs[6], true), "a loading tab may sleep when asked from a menu");
    assert!(!sleeper::can_sleep(&tabs[6], false));
    for u in ["", "data:text/html,x", "view-source:https://a", "about:blank"] {
        assert!(!sleeper::can_sleep(&TabInfo { url: u.into(), ..Default::default() }, true), "{u}");
    }
    assert!(sleeper::can_sleep(&TabInfo { url: "pelagic://history".into(), ..Default::default() }, false));
    assert_eq!(sleeper::minutes(&json!(null)), 30);
    assert_eq!(sleeper::minutes(&json!(0)), 30);
    assert_eq!(sleeper::minutes(&json!(-5)), 1);
    assert_eq!(sleeper::minutes(&json!(45)), 45);
    assert_eq!(sleeper::minutes(&json!("12")), 12);
    assert_eq!(sleeper::minutes(&json!(2.7)), 2);
    assert!(sleeper::enabled(&json!(true)) && !sleeper::enabled(&json!(null)) && !sleeper::enabled(&json!(false)));
    assert_eq!(sleeper::tooltip("", true), "New tab\n(sleeping to save memory, click to wake)");
    assert_eq!(sleeper::tooltip("Docs", false), "Docs");
}

/// With PELAGIC_DUMP_JS=<file>, writes a full init script (every gallery extension and dark mode) for checking
/// its syntax in a JavaScript engine.
#[test]
fn dump_init_script() {
    let Ok(out) = std::env::var("PELAGIC_DUMP_JS") else { return };
    let root = temp_dir("dump");
    let mut exts = Extensions::open(&root);
    darkmode::ensure_builtin(&mut exts, false).unwrap();
    gallery::install_all(&mut exts).unwrap();
    fs::write(out, exts.init_script(&["example.com".into()])).unwrap();
    let _ = fs::remove_dir_all(root);
}
