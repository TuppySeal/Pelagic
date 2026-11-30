//! JSON written exactly like Python's `json.dumps` (ensure_ascii, `", "`/`": "` separators, float `repr`), so files
//! and digests match what the Python app produces, and Python-style value equality (`1 == 1.0 == True`).

use serde_json::Value;

/// `json.dumps(v)` (or `sort_keys=True`).
pub fn dumps(v: &Value, sort_keys: bool) -> String {
    let mut out = String::new();
    write(&mut out, v, sort_keys, None, 0);
    out
}

/// `json.dumps(v, indent=n)`.
pub fn dumps_indent(v: &Value, indent: usize) -> String {
    let mut out = String::new();
    write(&mut out, v, false, Some(indent), 0);
    out
}

/// Ordered object for writing (serde_json's own Map is sorted here); keys keep insertion order.
pub type Object = Vec<(String, Value)>;

/// Writes an ordered object like `json.dumps` would write the equivalent Python dict.
pub fn dumps_object(obj: &[(String, Value)], indent: Option<usize>) -> String {
    let mut out = String::new();
    write_object(&mut out, obj.iter().map(|(k, v)| (k.as_str(), v)), indent, 0, false);
    out
}

/// A JSON string literal, escaped like Python's ensure_ascii.
pub fn dumps_str(s: &str) -> String {
    let mut out = String::new();
    write_str(&mut out, s);
    out
}

/// An object with the keys in `order` first (those present), then any others.
pub fn dumps_keyed(m: &serde_json::Map<String, Value>, order: &[&str]) -> String {
    let mut items: Vec<(&str, &Value)> = order.iter().filter_map(|k| m.get_key_value(*k)).map(|(k, v)| (k.as_str(), v)).collect();
    items.extend(m.iter().filter(|(k, _)| !order.contains(&k.as_str())).map(|(k, v)| (k.as_str(), v)));
    let mut out = String::new();
    write_object(&mut out, items.into_iter(), None, 0, false);
    out
}

fn newline(out: &mut String, indent: Option<usize>, level: usize) {
    if let Some(n) = indent {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', n * level));
    }
}

fn write_object<'a>(
    out: &mut String,
    items: impl Iterator<Item = (&'a str, &'a Value)>,
    indent: Option<usize>,
    level: usize,
    sort_keys: bool,
) {
    let items: Vec<_> = items.collect();
    if items.is_empty() {
        out.push_str("{}");
        return;
    }
    out.push('{');
    for (i, (k, v)) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(if indent.is_some() { "," } else { ", " });
        }
        newline(out, indent, level + 1);
        write_str(out, k);
        out.push_str(": ");
        write(out, v, sort_keys, indent, level + 1);
    }
    newline(out, indent, level);
    out.push('}');
}

fn write(out: &mut String, v: &Value, sort_keys: bool, indent: Option<usize>, level: usize) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.push_str(&i.to_string());
            } else if let Some(u) = n.as_u64() {
                out.push_str(&u.to_string());
            } else {
                out.push_str(&float_repr(n.as_f64().unwrap_or(0.0)));
            }
        }
        Value::String(s) => write_str(out, s),
        Value::Array(a) => {
            if a.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(if indent.is_some() { "," } else { ", " });
                }
                newline(out, indent, level + 1);
                write(out, x, sort_keys, indent, level + 1);
            }
            newline(out, indent, level);
            out.push(']');
        }
        Value::Object(m) => {
            // serde_json's Map (without preserve_order) iterates sorted, which is also what sort_keys wants.
            write_object(out, m.iter().map(|(k, v)| (k.as_str(), v)), indent, level, sort_keys)
        }
    }
}

fn write_str(out: &mut String, s: &str) {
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
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
        }
    }
    out.push('"');
}

/// Python's `repr(float)`: shortest round-trip digits, fixed notation for 1e-4 <= |x| < 1e16, else `1e+16` style.
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let e = format!("{f:e}"); // shortest digits, e.g. "-1.2345e9"
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let decpt = exp + 1;
    let n = digits.len() as i32;
    let mut s = String::from(if neg { "-" } else { "" });
    if -4 < decpt && decpt <= 16 {
        if decpt <= 0 {
            s.push_str("0.");
            s.extend(std::iter::repeat_n('0', (-decpt) as usize));
            s.push_str(&digits);
        } else if decpt >= n {
            s.push_str(&digits);
            s.extend(std::iter::repeat_n('0', (decpt - n) as usize));
            s.push_str(".0");
        } else {
            s.push_str(&digits[..decpt as usize]);
            s.push('.');
            s.push_str(&digits[decpt as usize..]);
        }
    } else {
        s.push_str(&digits[..1]);
        if n > 1 {
            s.push('.');
            s.push_str(&digits[1..]);
        }
        let x = decpt - 1;
        s.push_str(&format!("e{}{:02}", if x < 0 { '-' } else { '+' }, x.abs()));
    }
    s
}

fn as_num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Python `==` on JSON values: numbers (and bools) compare by value, dicts by key set, lists element-wise.
pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        (Value::Bool(x), Value::Bool(y)) => x == y,
        _ => match (as_num(a), as_num(b)) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        },
    }
}

/// Python truthiness of a JSON value.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// A float JSON value (never an integer, matching Python floats such as `time.time()`).
pub fn float(f: f64) -> Value {
    serde_json::Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null)
}
