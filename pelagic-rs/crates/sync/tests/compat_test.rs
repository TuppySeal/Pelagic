//! Byte-compatibility with Python's json.dumps and sync.py's digest (reference values produced by CPython 3.12).

use serde_json::json;
use sync::pyjson;

#[test]
fn dumps_like_python() {
    let v = json!({"title": "Caf\u{e9} \u{1F600} \"q\"\n", "folder": "Work", "added": 1764500000.123, "big": 1e16,
                   "small": 1e-05, "n": 3, "f": 3.0, "neg": -0.5, "l": [1, null, true]});
    let want = concat!(
        "{\"added\": 1764500000.123, \"big\": 1e+16, \"f\": 3.0, \"folder\": \"Work\", \"l\": [1, null, true], ",
        "\"n\": 3, \"neg\": -0.5, \"small\": 1e-05, \"title\": \"Caf\\u00e9 \\ud83d\\ude00 \\\"q\\\"\\n\"}"
    );
    assert_eq!(pyjson::dumps(&v, true), want);
    assert_eq!(sync::sync::digest(&v), "2708147407012d0d85e9");
}

#[test]
fn float_repr_cases() {
    for (f, s) in [(0.1, "0.1"), (1e-4, "0.0001"), (123456789012345680.0, "1.2345678901234568e+17"), (1.5e-7, "1.5e-07"),
                   (1e15, "1000000000000000.0"), (-2.0, "-2.0"), (1764500000.124, "1764500000.124")] {
        assert_eq!(pyjson::float_repr(f), s);
    }
}

#[test]
fn indent_like_python() {
    let doc = vec![
        ("profiles".to_string(), json!([{"color": "#2FB3B4"}])),
        ("last".to_string(), json!("default")),
        ("delete".to_string(), json!([])),
    ];
    assert_eq!(
        pyjson::dumps_object(&doc, Some(2)),
        "{\n  \"profiles\": [\n    {\n      \"color\": \"#2FB3B4\"\n    }\n  ],\n  \"last\": \"default\",\n  \"delete\": []\n}"
    );
}

#[test]
fn python_equality() {
    assert!(pyjson::py_eq(&json!({"a": 1, "b": [true]}), &json!({"b": [1.0], "a": 1.0})));
    assert!(!pyjson::py_eq(&json!({"a": "1"}), &json!({"a": 1})));
}
