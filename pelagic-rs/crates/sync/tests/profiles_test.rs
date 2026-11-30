//! The profile registry (the parts of tests/profiles_test.py that don't need a browser).

mod common;

use std::fs;

use common::temp_dir;
use sync::profiles::{COLORS, DEFAULT_ID, Profiles};

#[test]
fn registry() {
    let root = temp_dir("profiles");
    let mut p = Profiles::load(&root);
    assert_eq!(p.items.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Personal"], "existing data becomes the first profile");
    assert_eq!(p.folder(DEFAULT_ID), root, "the first profile is the main data folder");
    assert!(!p.many());

    let work = p.add("  Work ", None).unwrap();
    assert_eq!(work.name, "Work");
    assert_eq!(work.id.len(), 10);
    assert_eq!(work.color, COLORS[1], "first unused colour");
    assert_eq!(p.folder(&work.id), root.join("profiles").join(&work.id), "work profile has its own folder");
    assert_eq!(p.add("", None).unwrap().name, "Profile");
    assert!(p.many());

    p.set_last(&work.id).unwrap();
    assert_eq!(Profiles::load(&root).last, work.id, "last used profile remembered");
    p.set_last("nope").unwrap();
    assert_eq!(p.last, work.id);

    p.update(&work.id, Some("Job"), Some("#2f9e6e")).unwrap();
    p.update(&work.id, Some(""), None).unwrap();
    let again = Profiles::load(&root);
    let job = again.get(&work.id).unwrap();
    assert_eq!((job.name.as_str(), job.color.as_str()), ("Job", "#2f9e6e"), "rename / recolour persist");

    // delete
    let folder = p.folder(&work.id);
    fs::create_dir_all(folder.join("sub")).unwrap();
    fs::write(folder.join("sub").join("file.txt"), "x").unwrap();
    p.remove(&work.id).unwrap();
    assert!(p.get(&work.id).is_none(), "deleted profile disappears");
    assert_eq!(p.last, DEFAULT_ID, "and is no longer the last used");
    let mut next_start = Profiles::load(&root);
    assert_eq!(next_start.pending_delete, vec![work.id.clone()]);
    next_start.purge_pending().unwrap();
    assert!(!folder.exists(), "its folder is erased on next start");
    assert!(Profiles::load(&root).pending_delete.is_empty());
    assert!(p.remove(DEFAULT_ID).is_err(), "first profile can't be deleted");
}

#[test]
fn unsafe_queued_ids_never_touch_the_disk() {
    let root = temp_dir("profiles_unsafe");
    fs::write(root.join("keep.txt"), "x").unwrap();
    let mut p = Profiles::load(&root);
    p.pending_delete = vec!["..".into(), "a/b".into(), DEFAULT_ID.into()];
    p.save().unwrap();
    let mut p = Profiles::load(&root);
    p.purge_pending().unwrap();
    assert!(root.join("keep.txt").exists());
    assert!(p.pending_delete.is_empty());
}

#[test]
fn reads_python_file_and_writes_its_format() {
    let root = temp_dir("profiles_py");
    let py = "{\n  \"profiles\": [\n    {\n      \"id\": \"default\",\n      \"name\": \"Personal\",\n      \"color\": \"#2FB3B4\"\n    },\n    {\n      \"id\": \"0123456789\",\n      \"name\": \"Caf\u{e9}\",\n      \"color\": \"#2f9e6e\"\n    }\n  ],\n  \"last\": \"0123456789\",\n  \"delete\": []\n}";
    fs::write(root.join("profiles.json"), py).unwrap();
    let p = Profiles::load(&root);
    assert_eq!(p.last, "0123456789");
    assert_eq!(p.items[1].name, "Caf\u{e9}");
    p.save().unwrap();
    // Python writes ensure_ascii JSON with indent=2
    assert_eq!(fs::read_to_string(root.join("profiles.json")).unwrap(), py.replace('\u{e9}', "\\u00e9"));
    // a broken file falls back to the first profile, and a missing last profile to the default
    fs::write(root.join("profiles.json"), "{\"last\": \"gone\"}").unwrap();
    let p = Profiles::load(&root);
    assert_eq!((p.items.len(), p.last.as_str()), (1, DEFAULT_ID));
}
