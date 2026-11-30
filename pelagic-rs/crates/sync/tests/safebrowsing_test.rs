//! Threat list lookup with local fixture lists (no network, except the #[ignore]d download test).

mod common;

use std::fs;

use common::temp_dir;
use sync::safebrowsing::{Guard, ThreatKind, ThreatLists};

fn fixture() -> std::sync::Arc<ThreatLists> {
    let dir = temp_dir("threats");
    fs::write(
        dir.join("phishing-army.txt"),
        "# Phishing Army\n\nbad-bank.example\nwww.Fake-Login.Example.\nlocalhost\nnodots\ndocs.google.com\nevil.github.io\n",
    )
    .unwrap();
    fs::write(
        dir.join("openphish.txt"),
        "https://sites.google.com/view/steal-login/\nhttp://shared.example/phish/page.html\nnot a url\nhttps://bad-bank.example/x\n",
    )
    .unwrap();
    fs::write(dir.join("urlhaus-hosts.txt"), "! URLhaus\n127.0.0.1\tmalware.example\n127.0.0.1 bad-bank.example\n").unwrap();
    let lists = ThreatLists::new(&dir);
    lists.index();
    lists
}

#[test]
fn lookup() {
    let l = fixture();
    assert_eq!(l.verdict("https://bad-bank.example/login"), Some(ThreatKind::Phishing));
    assert_eq!(l.verdict("http://www.bad-bank.example/"), Some(ThreatKind::Phishing), "www. is ignored");
    assert_eq!(l.verdict("https://fake-login.example/"), Some(ThreatKind::Phishing), "case and dots normalised");
    assert_eq!(l.verdict("https://malware.example/a.exe"), Some(ThreatKind::Malware));
    assert_eq!(l.verdict("https://BAD-BANK.example:8443/"), Some(ThreatKind::Phishing), "first list wins, port ignored");
    assert_eq!(l.verdict("https://good.example/"), None);
    assert_eq!(l.verdict("https://sub.bad-bank.example/"), None, "only the exact host");
    assert_eq!(l.verdict("ftp://bad-bank.example/"), None, "only http(s)");
    assert_eq!(l.verdict("https://localhost/"), None);
    // shared hosting: never the host, only the listed address
    assert_eq!(l.verdict("https://evil.github.io/"), None);
    assert_eq!(l.verdict("https://docs.google.com/"), None);
    assert_eq!(l.verdict("https://sites.google.com/view/steal-login"), Some(ThreatKind::Phishing));
    assert_eq!(l.verdict("https://sites.google.com/view/steal-login/next?x=1"), Some(ThreatKind::Phishing));
    assert_eq!(l.verdict("https://sites.google.com/view/steal-login-other"), None, "prefix stops at a path segment");
    assert_eq!(l.verdict("https://sites.google.com/view/"), None);
    assert_eq!(l.verdict("http://shared.example/phish/page.html"), Some(ThreatKind::Phishing));
    assert_eq!(l.verdict("http://shared.example/phish/page.html/"), Some(ThreatKind::Phishing));
    assert_eq!(l.verdict("http://shared.example/"), None);
    assert_eq!(l.counts(), (3, 3));
    assert!(l.updated() > 0.0 && !l.stale());
}

#[test]
fn guard_switch_and_visit_anyway() {
    let g = Guard::new(fixture());
    assert_eq!(g.check("https://malware.example/"), Some(ThreatKind::Malware));
    assert_eq!(g.check("https://malware.example/").unwrap().as_str(), "malware");
    g.allow("https://www.malware.example/other");
    assert!(g.is_allowed("https://malware.example/x"));
    assert_eq!(g.check("https://malware.example/"), None, "visit anyway lasts for the session");
    assert_eq!(g.check("https://bad-bank.example/"), Some(ThreatKind::Phishing), "only for that site");
    g.set_enabled(false);
    assert_eq!(g.check("https://bad-bank.example/"), None, "setting off");
}

#[test]
fn missing_lists_are_harmless() {
    let l = ThreatLists::new(temp_dir("threats_empty"));
    l.index();
    assert_eq!(l.verdict("https://bad-bank.example/"), None);
    assert_eq!(l.updated(), 0.0);
}

#[test]
#[ignore = "downloads the real lists"]
fn download_real_lists() {
    let l = ThreatLists::new(temp_dir("threats_net"));
    l.refresh(true);
    let (hosts, urls) = l.counts();
    assert!(hosts > 1000 && urls > 10, "{hosts} hosts, {urls} urls");
}
