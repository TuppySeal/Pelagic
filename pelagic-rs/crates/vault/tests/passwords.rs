//! Port of the store part of tests/passwords_test.py, plus the save/fill decisions the Qt part exercised.
//! Uses a temp dir and the basic key-file mode (never the real profile or keyring).

mod common;

use std::sync::Arc;

use base64::Engine as _;
use vault::passwords::{GoogleImport, display_site, matches, origin_of, shred};
use vault::{LoginChanges, LoginFlow, PageContext, PageMessage, PasswordStore, SaveDecision, SecretBox};

fn setup() -> (common::TempDir, Arc<SecretBox>, PasswordStore) {
    let dir = common::tempdir();
    let sb = Arc::new(SecretBox::sealed(dir.path(), None, true));
    let ps = PasswordStore::new(dir.path(), sb.clone());
    (dir, sb, ps)
}

const CTX: PageContext = PageContext { enabled: true, private: false, agent_busy: false, current_tab: true };

#[test]
fn origins() {
    assert_eq!(origin_of("HTTPS://Example.com:443/login?x"), "https://example.com");
    assert_eq!(origin_of("example.com/x"), "https://example.com");
    assert_eq!(origin_of("http://127.0.0.1:8080/a"), "http://127.0.0.1:8080");
    assert_eq!(origin_of("android://abc@com.app/"), "");
    assert_eq!(origin_of("file:///c:/x"), "");
    assert!(matches("https://www.example.com", "https://example.com"), "www twin");
    assert!(!matches("https://example.com", "http://example.com"), "https login never offered to http page");
    assert!(matches("http://example.com", "https://example.com"), "http login on the https page");
    assert!(!matches("https://example.com", "https://evil-example.com"));
    assert!(!matches("http://127.0.0.1:8080", "http://127.0.0.1:9090"));
    assert_eq!(display_site("https://www.example.com"), "example.com");
}

#[test]
fn store() {
    let (dir, sb, ps) = setup();
    let a = ps.add("https://example.com", "me@x.com", "hunter2", "").unwrap();
    let users: Vec<String> = ps.for_origin("https://www.example.com").into_iter().map(|x| x.username).collect();
    assert_eq!(users, ["me@x.com"]);
    assert_eq!(PasswordStore::new(dir.path(), sb.clone()).get(&a.id).unwrap().password, "hunter2", "survives reload");
    let text = std::fs::read(dir.path().join("passwords.dat")).unwrap();
    let raw = base64::engine::general_purpose::STANDARD.decode(&text).unwrap();
    assert!(!raw.windows(7).any(|w| w == b"hunter2"), "file is encrypted");
    ps.update(&a.id, LoginChanges { password: Some("new-pass".into()), ..Default::default() }).unwrap();
    assert_eq!(PasswordStore::new(dir.path(), sb.clone()).get(&a.id).unwrap().password, "new-pass");
    ps.add_never("https://bank.test").unwrap();
    assert!(ps.is_never("https://bank.test") && !ps.is_never("https://example.com"));
    ps.remove_never("https://bank.test").unwrap();
    assert!(!ps.is_never("https://bank.test"));

    let csv_path = dir.path().join("Google Passwords.csv");
    std::fs::write(
        &csv_path,
        "\u{feff}name,url,username,password,note\n\
         example.com,https://example.com/,me@x.com,new-pass,\n\
         github.com,https://github.com/login,octo,gh-secret,work\n\
         app,android://abc@com.app/,u,p,\n",
    )
    .unwrap();
    assert_eq!(ps.import_csv(&csv_path).unwrap(), (1, 0, 2), "Google CSV import");
    let gh = ps.find("https://github.com", "octo").unwrap();
    assert_eq!((gh.password.as_str(), gh.note.as_str()), ("gh-secret", "work"));
    // Firefox's columns, and a changed password updates
    let ff = "\"url\",\"username\",\"password\",\"httpRealm\",\"formActionOrigin\",\"guid\"\n\
              \"https://github.com\",\"octo\",\"gh-new\",,\"https://github.com\",\"{x}\"\n";
    assert_eq!(ps.import_csv_str(ff).unwrap(), (0, 1, 0));
    assert_eq!(ps.find("https://github.com", "octo").unwrap().password, "gh-new");

    // export, then import into an empty store: the same logins
    let exported = ps.export_csv_string();
    assert!(exported.starts_with("name,url,username,password,note\r\n"));
    let dir2 = common::tempdir();
    let ps2 = PasswordStore::new(dir2.path(), Arc::new(SecretBox::sealed(dir2.path(), None, true)));
    assert_eq!(ps2.import_csv_str(&exported).unwrap(), (2, 0, 0));
    assert_eq!(ps2.find("https://example.com", "me@x.com").unwrap().password, "new-pass");

    ps.delete(&a.id).unwrap();
    assert!(ps.find("https://example.com", "me@x.com").is_none());
    shred(&csv_path).unwrap();
    assert!(!csv_path.exists());
    shred(&csv_path).unwrap(); // already gone is as good as removed
}

#[cfg(windows)]
#[test]
fn an_export_that_cannot_be_removed_is_reported() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = common::tempdir();
    let path = dir.path().join("held.csv");
    std::fs::write(&path, "secret").unwrap();
    let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap(); // others may only read
    assert!(shred(&path).is_err());
    assert!(path.exists());
    drop(held);
    shred(&path).unwrap();
}

#[test]
fn unreadable_file_is_never_overwritten() {
    let dir = common::tempdir();
    let first = Arc::new(SecretBox::sealed(dir.path(), None, true));
    PasswordStore::new(dir.path(), first).add("https://a.test", "u", "p", "").unwrap();
    let before = std::fs::read(dir.path().join("passwords.dat")).unwrap();
    std::fs::write(dir.path().join("secretbox.key"), base64::engine::general_purpose::STANDARD.encode([7u8; 64]))
        .unwrap();
    let ps = PasswordStore::new(dir.path(), Arc::new(SecretBox::sealed(dir.path(), None, true)));
    assert!(ps.logins().is_empty() && ps.unreadable().is_some());
    assert!(ps.add("https://b.test", "u", "p", "").is_err());
    assert_eq!(std::fs::read(dir.path().join("passwords.dat")).unwrap(), before);
}

#[test]
fn save_update_never_and_fill() {
    let (_dir, _sb, ps) = setup();
    let flow = LoginFlow::new();
    let site = "http://127.0.0.1:8123";

    let SaveDecision::Offer(offer) = flow.submitted(&ps, site, "alice@test.dev", "s3cret!", CTX) else { panic!() };
    assert_eq!((offer.button(), offer.offers_never()), ("Save", true));
    assert_eq!(offer.text(), "Save password for <b>alice@test.dev</b> for 127.0.0.1?");
    offer.accept(&ps).unwrap();
    let saved = ps.find(site, "alice@test.dev").unwrap();
    assert_eq!(saved.password, "s3cret!");

    // focusing the login field offers the account; choosing it fills both fields
    let menu = flow.fill_menu(&ps, site, CTX);
    assert_eq!(menu.len(), 1);
    assert_eq!(menu[0].label, "alice@test.dev");
    let js = flow.fill_script(&ps, &saved.id, site).unwrap();
    assert_eq!(js, r#"window.__wfFill && window.__wfFill("alice@test.dev", "s3cret!")"#);
    assert!(flow.fill_script(&ps, &saved.id, "https://evil.test").is_none(), "never filled into another site");

    assert!(matches!(flow.submitted(&ps, site, "alice@test.dev", "s3cret!", CTX), SaveDecision::Unchanged(_)));

    let SaveDecision::Offer(up) = flow.submitted(&ps, site, "alice@test.dev", "changed", CTX) else { panic!() };
    assert_eq!((up.button(), up.offers_never()), ("Update", false));
    up.accept(&ps).unwrap();
    assert_eq!(ps.find(site, "alice@test.dev").unwrap().password, "changed");

    let busy = PageContext { agent_busy: true, ..CTX };
    assert_eq!(flow.submitted(&ps, site, "bob", "pw", busy), SaveDecision::Ignore, "agent run: no prompt");
    assert!(flow.fill_menu(&ps, site, busy).is_empty(), "agent run: no fill menu");
    let private = PageContext { private: true, ..CTX };
    assert_eq!(flow.submitted(&ps, site, "carol", "pw", private), SaveDecision::Ignore, "private: never save");
    let off = PageContext { enabled: false, ..CTX };
    assert_eq!(flow.submitted(&ps, site, "carol", "pw", off), SaveDecision::Ignore);

    // two-page login: username first, password on the next page
    flow.username_seen("https://two.test", "zed");
    let SaveDecision::Offer(two) = flow.submitted(&ps, "https://two.test", "", "pw", CTX) else { panic!() };
    assert_eq!(two.username, "zed");

    let SaveDecision::Offer(d) = flow.submitted(&ps, site, "dave", "pw1", CTX) else { panic!() };
    d.never(&ps).unwrap();
    assert_eq!(flow.submitted(&ps, site, "erin", "pw2", CTX), SaveDecision::Ignore, "'Never for this site'");
    assert!(ps.is_never(site));
}

#[test]
fn google_import_window() {
    let g = GoogleImport::default();
    assert!(!g.take("passwords.google.com", "Google Passwords.csv"), "other downloads untouched");
    g.start();
    assert!(!g.take("example.com", "Google Passwords.csv"));
    assert!(g.take("passwords.google.com", "Google Passwords.csv"));
    assert!(!g.take("passwords.google.com", "Google Passwords.csv"), "only once");
}

#[test]
fn page_messages() {
    let m = PageMessage::parse(r#"{"type":"pw.submit","username":"u","password":"p","newPassword":true}"#);
    assert_eq!(m, Some(PageMessage::PasswordSubmit { username: "u".into(), password: "p".into(), new_password: true }));
    let m = PageMessage::parse(r#"{"type":"af.focus","x":1.5,"y":20,"section":"card"}"#);
    assert_eq!(m, Some(PageMessage::AutofillFocus { x: 1.5, y: 20.0, section: "card".into() }));
    assert!(matches!(PageMessage::parse(r#"{"type":"af.submit","data":{"city":"Leeds"}}"#), Some(PageMessage::AutofillSubmit { .. })));
    assert_eq!(PageMessage::parse(r#"{"type":"nav"}"#), None);
    assert_eq!(PageMessage::parse("garbage"), None);
    let js = vault::page_script();
    assert!(js.contains("__wfFill") && js.contains("__pfFill") && js.contains("postMessage"));
    assert!(!js.contains("var ipc") && !js.contains("QWebChannel") && !js.contains("__wfBridge"));
}
