mod common;

use common::temp_dir;
use sync::sitesettings::{Decision, Permission, SitePermissions, origin_of, site_of};

#[test]
fn decisions_persist_and_list() {
    let dir = temp_dir("siteperms");
    let mut s = SitePermissions::load(&dir);
    assert!(s.is_empty());
    assert_eq!(s.get("https://maps.example/x", Permission::Location), Decision::Ask);
    s.set("https://maps.example/x", Permission::Location, Decision::Allow).unwrap();
    s.set("https://maps.example", Permission::Notifications, Decision::Block).unwrap();
    s.set("https://cam.example:8443/", Permission::Camera, Decision::Allow).unwrap();
    let s2 = SitePermissions::load(&dir);
    assert_eq!(s2.get("https://maps.example/other", Permission::Location), Decision::Allow, "any page of the origin");
    assert_eq!(s2.get("https://maps.example:443/", Permission::Notifications), Decision::Block);
    let list = s2.list("");
    assert_eq!(list.iter().map(|e| e.site.as_str()).collect::<Vec<_>>(), ["https://cam.example:8443", "https://maps.example"]);
    assert_eq!(list[1].permissions, vec![(Permission::Location, Decision::Allow), (Permission::Notifications, Decision::Block)]);
    assert_eq!(s2.list("MAPS").len(), 1, "search");
    s.set("https://maps.example", Permission::Location, Decision::Ask).unwrap();
    assert_eq!(SitePermissions::load(&dir).get("https://maps.example", Permission::Location), Decision::Ask, "ask again");
    s.reset_site("https://maps.example").unwrap();
    assert_eq!(SitePermissions::load(&dir).list("").len(), 1, "reset this site");
}

#[test]
fn scheme_and_port_make_a_different_origin() {
    let dir = temp_dir("siteorigins");
    let mut s = SitePermissions::load(&dir);
    s.set("https://a.example/", Permission::Camera, Decision::Allow).unwrap();
    assert_eq!(s.get("http://a.example/", Permission::Camera), Decision::Ask);
    assert_eq!(s.get("https://a.example:8443/", Permission::Camera), Decision::Ask);
    assert_eq!(s.get("https://sub.a.example/", Permission::Camera), Decision::Ask);
}

#[test]
fn host_only_entries_of_earlier_files() {
    let dir = temp_dir("sitelegacy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("site_permissions.json"), r#"{"old.example": {"camera": "allow", "geolocation": "block"}}"#).unwrap();
    let mut s = SitePermissions::load(&dir);
    assert_eq!(s.get("https://old.example/x", Permission::Camera), Decision::Allow);
    assert_eq!(s.get("http://old.example/", Permission::Camera), Decision::Ask, "never carried over to http");
    assert_eq!(s.get("https://old.example:8443/", Permission::Camera), Decision::Ask, "or to another port");
    s.set("https://old.example/", Permission::Camera, Decision::Ask).unwrap();
    let mut s = SitePermissions::load(&dir);
    assert_eq!(s.get("https://old.example/", Permission::Camera), Decision::Ask, "forgetting reaches the old entry");
    assert_eq!(s.get("https://old.example/", Permission::Location), Decision::Block);
    s.reset_site("old.example").unwrap();
    assert!(SitePermissions::load(&dir).is_empty());
}

#[test]
fn helpers() {
    assert_eq!(site_of("https://Example.com:443/a"), "example.com");
    assert_eq!(site_of("file:///C:/x.html"), "file:///C:/x.html");
    assert_eq!(origin_of("https://Example.com:443/a?b"), "https://example.com");
    assert_eq!(origin_of("http://[::1]:8080/"), "http://[::1]:8080");
    assert_eq!(origin_of("file:///C:/x.html"), "file:///C:/x.html");
    assert_eq!(Permission::Location.prompt("maps.example").unwrap(), "maps.example wants to access your location. Allow?");
    assert_eq!(Permission::Camera.prompt("").unwrap(), "This page wants to access your camera. Allow?");
    assert!(Permission::ScreenSharing.prompt("x").is_none());
    for p in Permission::ALL {
        assert_eq!(Permission::from_key(p.key()), Some(p));
    }
}
