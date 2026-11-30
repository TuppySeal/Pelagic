mod common;

use common::temp_dir;
use sync::sitesettings::{Decision, Permission, SitePermissions, site_of};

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
    assert_eq!(s2.get("https://maps.example/other", Permission::Location), Decision::Allow, "per host");
    assert_eq!(s2.get("https://maps.example", Permission::Notifications), Decision::Block);
    let list = s2.list("");
    assert_eq!(list.iter().map(|e| e.site.as_str()).collect::<Vec<_>>(), ["cam.example", "maps.example"]);
    assert_eq!(list[1].permissions, vec![(Permission::Location, Decision::Allow), (Permission::Notifications, Decision::Block)]);
    assert_eq!(s2.list("MAPS").len(), 1, "search");
    s.set("https://maps.example", Permission::Location, Decision::Ask).unwrap();
    assert_eq!(SitePermissions::load(&dir).get("https://maps.example", Permission::Location), Decision::Ask, "ask again");
    s.reset_site("maps.example").unwrap();
    assert_eq!(SitePermissions::load(&dir).list("").len(), 1, "reset this site");
}

#[test]
fn helpers() {
    assert_eq!(site_of("https://Example.com:443/a"), "example.com");
    assert_eq!(site_of("file:///C:/x.html"), "file:///C:/x.html");
    assert_eq!(Permission::Location.prompt("maps.example").unwrap(), "maps.example wants to access your location. Allow?");
    assert_eq!(Permission::Camera.prompt("").unwrap(), "This page wants to access your camera. Allow?");
    assert!(Permission::ScreenSharing.prompt("x").is_none());
    for p in Permission::ALL {
        assert_eq!(Permission::from_key(p.key()), Some(p));
    }
}
