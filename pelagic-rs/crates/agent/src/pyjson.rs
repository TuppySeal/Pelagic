//! Python-compatible helpers: `json.dumps` output, `str()`, truthiness, `{:g}`, and code-point slicing, so prompts and
//! history records are byte-for-byte what the Python agent produced.

use serde_json::Value;

/// `json.dumps` options.
#[derive(Debug, Clone, Copy)]
pub struct Dumps {
    pub ensure_ascii: bool,
    /// `separators=(",", ":")` instead of the default `(", ", ": ")`.
    pub compact: bool,
    pub sort_keys: bool,
}

impl Dumps {
    /// `json.dumps(v)`
    pub const PY: Dumps = Dumps { ensure_ascii: true, compact: false, sort_keys: false };
    /// `json.dumps(v, ensure_ascii=False)`
    pub const UNICODE: Dumps = Dumps { ensure_ascii: false, compact: false, sort_keys: false };
    /// `json.dumps(v, ensure_ascii=False, separators=(",", ":"))`
    pub const COMPACT: Dumps = Dumps { ensure_ascii: false, compact: true, sort_keys: false };
}

pub fn dumps(v: &Value, o: Dumps) -> String {
    let mut out = String::new();
    write_value(&mut out, v, o);
    out
}

fn write_value(out: &mut String, v: &Value, o: Dumps) {
    let (item, key) = if o.compact { (",", ":") } else { (", ", ": ") };
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&number_repr(n)),
        Value::String(s) => write_str(out, s, o.ensure_ascii),
        Value::Array(a) => {
            out.push('[');
            for (n, x) in a.iter().enumerate() {
                if n > 0 {
                    out.push_str(item);
                }
                write_value(out, x, o);
            }
            out.push(']');
        }
        Value::Object(m) => {
            out.push('{');
            let mut entries: Vec<(&String, &Value)> = m.iter().collect();
            if o.sort_keys {
                entries.sort_by(|a, b| a.0.cmp(b.0));
            }
            for (n, (k, x)) in entries.into_iter().enumerate() {
                if n > 0 {
                    out.push_str(item);
                }
                write_str(out, k, o.ensure_ascii);
                out.push_str(key);
                write_value(out, x, o);
            }
            out.push('}');
        }
    }
}

fn write_str(out: &mut String, s: &str, ascii: bool) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (ascii && (c as u32) > 0x7e) => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{:04x}", unit));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn number_repr(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    float_repr(n.as_f64().unwrap_or(0.0))
}

/// Python `repr(float)`.
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let a = x.abs();
    if (1e-4..1e16).contains(&a) {
        let s = format!("{}", x);
        if s.contains('.') { s } else { s + ".0" }
    } else {
        let s = format!("{:e}", x); // 1e16, 1.5e-5
        let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let e: i32 = exp.parse().unwrap_or(0);
        format!("{}e{}{:02}", mant, if e < 0 { '-' } else { '+' }, e.abs())
    }
}

/// Python `format(x, "g")`.
pub fn fmt_g(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let sci = format!("{:.5e}", x);
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let e: i32 = exp.parse().unwrap_or(0);
    let strip = |s: String| -> String {
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
    };
    if (-4..6).contains(&e) {
        strip(format!("{:.*}", (5 - e) as usize, x))
    } else {
        format!("{}e{}{:02}", strip(mant.to_string()), if e < 0 { '-' } else { '+' }, e.abs())
    }
}

/// Python `str(value)` for a decoded JSON value.
pub fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True".into() } else { "False".into() },
        Value::Number(n) => number_repr(n),
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// `str(v)` for an optional value (missing → `default`).
pub fn py_str_or(v: Option<&Value>, default: &str) -> String {
    v.map(py_str).unwrap_or_else(|| default.to_string())
}

/// Python `repr()` of lists and dicts (single-quoted strings).
fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => {
            let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
            let mut out = String::from(q);
            for c in s.chars() {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if c == q => {
                        out.push('\\');
                        out.push(c)
                    }
                    c => out.push(c),
                }
            }
            out.push(q);
            out
        }
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!("{{{}}}", m.iter()
            .map(|(k, x)| format!("{}: {}", py_repr(&Value::String(k.clone())), py_repr(x)))
            .collect::<Vec<_>>().join(", ")),
        other => py_str(other),
    }
}

/// Python truthiness.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

/// Truthiness of an optional value (missing is falsy).
pub fn truthy_opt(v: Option<&Value>) -> bool {
    v.is_some_and(truthy)
}

/// `a or b or c ...`: the first truthy value, else the last one (None when that one is missing).
pub fn py_or<'a>(vals: &[Option<&'a Value>]) -> Option<&'a Value> {
    let mut last = None;
    for v in vals {
        last = *v;
        if let Some(x) = v {
            if truthy(x) {
                return Some(x);
            }
        }
    }
    last
}

/// Python `==` between JSON values (1 == 1.0 == True).
pub fn py_eq(a: &Value, b: &Value) -> bool {
    let num = |v: &Value| match v {
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        _ => None,
    };
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x == y,
        (None, None) => match (a, b) {
            (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q)),
            (Value::Object(x), Value::Object(y)) =>
                x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w))),
            _ => a == b,
        },
        _ => false,
    }
}

/// Python `int(v)` (None when it would raise).
pub fn py_int(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n.as_i64().or_else(|| {
            let f = n.as_f64()?;
            if f.is_finite() && f.abs() < 9.2e18 { Some(f.trunc() as i64) } else { None }
        }),
        Value::String(s) => {
            let t = s.trim();
            if t.starts_with('_') || t.ends_with('_') || t.contains("__") {
                return None;
            }
            t.replace('_', "").parse::<i64>().ok()
        }
        _ => None,
    }
}

/// Python `float(v)` (None when it would raise).
pub fn py_float(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t = s.trim().to_ascii_lowercase();
            let body = t.trim_start_matches(['+', '-']);
            if ["inf", "infinity", "nan"].contains(&body)
                || (!body.is_empty() && body.chars().all(|c| c.is_ascii_digit() || ".e+-_".contains(c))) {
                t.replace('_', "").parse::<f64>().ok()
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Python `max(lo, min(x, hi))`, including its NaN behaviour (NaN falls to `lo`).
pub fn py_clamp(x: f64, lo: f64, hi: f64) -> f64 {
    let m = if hi < x { hi } else { x };
    if m > lo { m } else { lo }
}

/// Number of code points (Python `len`).
pub fn clen(s: &str) -> usize {
    s.chars().count()
}

/// Python `s[:n]` by code points.
pub fn take(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Python `s[-n:]` by code points (`n == 0` gives the whole string, like Python's `s[-0:]`).
pub fn tail(s: &str, n: usize) -> &str {
    let len = clen(s);
    if n == 0 || n >= len {
        return s;
    }
    match s.char_indices().nth(len - n) {
        Some((i, _)) => &s[i..],
        None => "",
    }
}

/// Python `str.splitlines()`.
pub fn splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let brk = matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}'
                              | '\u{2028}' | '\u{2029}');
        if brk {
            out.push(&s[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r' {
                if let Some(&(j, '\n')) = it.peek() {
                    it.next();
                    end = j + 1;
                }
            }
            start = end;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Python `str.title()`.
pub fn title(s: &str) -> String {
    let mut out = String::new();
    let mut prev_cased = false;
    for c in s.chars() {
        if c.is_alphabetic() {
            if prev_cased { out.extend(c.to_lowercase()) } else { out.extend(c.to_uppercase()) }
            prev_cased = true;
        } else {
            out.push(c);
            prev_cased = false;
        }
    }
    out
}

/// Ordered de-duplication (`list(dict.fromkeys(...))`).
pub fn dedup<T: PartialEq>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    for x in items {
        if !out.contains(&x) {
            out.push(x);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dumps_matches_python() {
        // serde maps iterate in key order (crate::ojson keeps the model's order where it matters).
        let v = json!({"action": "type", "args": {"id": 3, "text": "a\"b\n", "x": 1.5, "y": 2.0}, "thought": "é"});
        assert_eq!(dumps(&v, Dumps::UNICODE),
                   r#"{"action": "type", "args": {"id": 3, "text": "a\"b\n", "x": 1.5, "y": 2.0}, "thought": "é"}"#);
        assert_eq!(dumps(&v, Dumps::COMPACT),
                   r#"{"action":"type","args":{"id":3,"text":"a\"b\n","x":1.5,"y":2.0},"thought":"é"}"#);
        assert_eq!(dumps(&json!(["\u{e9}", "\u{1f600}"]), Dumps::PY), "[\"\\u00e9\", \"\\ud83d\\ude00\"]");
        assert_eq!(float_repr(1e16), "1e+16");
        assert_eq!(float_repr(1.5e-5), "1.5e-05");
    }

    #[test]
    fn g_format() {
        for (x, s) in [(2.0, "2"), (1.5, "1.5"), (0.1, "0.1"), (15.0, "15"), (200.0, "200"), (1e-5, "1e-05"),
                       (1234567.0, "1.23457e+06"), (535.25, "535.25")] {
            assert_eq!(fmt_g(x), s);
        }
    }

    #[test]
    fn python_conversions() {
        assert_eq!(py_int(Some(&json!("5"))), Some(5));
        assert_eq!(py_int(Some(&json!(5.7))), Some(5));
        assert_eq!(py_int(Some(&json!("5.0"))), None);
        assert_eq!(py_int(Some(&json!(null))), None);
        assert_eq!(py_float(Some(&json!(" 1.5 "))), Some(1.5));
        assert!(py_float(Some(&json!("inf"))).unwrap().is_infinite());
        assert_eq!(py_float(Some(&json!("bad"))), None);
        assert_eq!(py_clamp(f64::NAN, 0.1, 10.0), 0.1);
        assert_eq!(title("ctrl+a"), "Ctrl+A");
        assert_eq!(splitlines("a\r\nb\nc"), vec!["a", "b", "c"]);
        assert_eq!(take("héllo", 2), "hé");
        assert_eq!(tail("héllo", 3), "llo");
        assert_eq!(py_str(&json!(["a", 1])), "['a', 1]");
    }
}
