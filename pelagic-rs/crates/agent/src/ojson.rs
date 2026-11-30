//! An order-preserving JSON value with Python's `json` reading rules (`raw_decode` at a position; NaN, Infinity,
//! duplicate keys keep their first position with the last value). Model replies are re-serialised from this so
//! history records keep the model's key order, exactly as Python's dicts did.

use serde_json::{Map, Number, Value};

use crate::pyjson::{Dumps, float_repr};

#[derive(Debug, Clone, PartialEq)]
pub enum OValue {
    Null,
    Bool(bool),
    Int(i64),
    /// Also integers too large for i64.
    Float(f64),
    Str(String),
    Array(Vec<OValue>),
    Object(OMap),
}

pub type OMap = Vec<(String, OValue)>;

impl OValue {
    pub fn get<'a>(map: &'a OMap, key: &str) -> Option<&'a OValue> {
        map.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// Python truthiness.
    pub fn truthy(&self) -> bool {
        match self {
            OValue::Null => false,
            OValue::Bool(b) => *b,
            OValue::Int(i) => *i != 0,
            OValue::Float(f) => *f != 0.0,
            OValue::Str(s) => !s.is_empty(),
            OValue::Array(a) => !a.is_empty(),
            OValue::Object(m) => !m.is_empty(),
        }
    }

    /// A serde value (key order is lost; non-finite floats become null).
    pub fn to_value(&self) -> Value {
        match self {
            OValue::Null => Value::Null,
            OValue::Bool(b) => Value::Bool(*b),
            OValue::Int(i) => Value::from(*i),
            OValue::Float(f) => Number::from_f64(*f).map(Value::Number).unwrap_or(Value::Null),
            OValue::Str(s) => Value::String(s.clone()),
            OValue::Array(a) => Value::Array(a.iter().map(OValue::to_value).collect()),
            OValue::Object(m) => Value::Object(map_to_value(m)),
        }
    }

    pub fn from_value(v: &Value) -> OValue {
        match v {
            Value::Null => OValue::Null,
            Value::Bool(b) => OValue::Bool(*b),
            Value::Number(n) => n.as_i64().map(OValue::Int).unwrap_or_else(|| OValue::Float(n.as_f64().unwrap_or(0.0))),
            Value::String(s) => OValue::Str(s.clone()),
            Value::Array(a) => OValue::Array(a.iter().map(OValue::from_value).collect()),
            Value::Object(m) => OValue::Object(m.iter().map(|(k, v)| (k.clone(), OValue::from_value(v))).collect()),
        }
    }

    /// Python `str()` of the value.
    pub fn py_str(&self) -> String {
        match self {
            OValue::Str(s) => s.clone(),
            OValue::Float(f) if !f.is_finite() => float_repr(*f),
            other => crate::pyjson::py_str(&other.to_value()),
        }
    }

    /// Python `json.dumps` with these options (keys in their original order unless `sort_keys`).
    pub fn dumps(&self, o: Dumps) -> String {
        let mut out = String::new();
        self.write(&mut out, o);
        out
    }

    fn write(&self, out: &mut String, o: Dumps) {
        let (item, key) = if o.compact { (",", ":") } else { (", ", ": ") };
        match self {
            OValue::Float(f) if f.is_nan() => out.push_str("NaN"),
            OValue::Float(f) if f.is_infinite() => out.push_str(if *f > 0.0 { "Infinity" } else { "-Infinity" }),
            OValue::Float(f) => out.push_str(&float_repr(*f)),
            OValue::Array(a) => {
                out.push('[');
                for (n, x) in a.iter().enumerate() {
                    if n > 0 {
                        out.push_str(item);
                    }
                    x.write(out, o);
                }
                out.push(']');
            }
            OValue::Object(m) => {
                let mut entries: Vec<&(String, OValue)> = m.iter().collect();
                if o.sort_keys {
                    entries.sort_by(|a, b| a.0.cmp(&b.0));
                }
                out.push('{');
                for (n, (k, x)) in entries.into_iter().enumerate() {
                    if n > 0 {
                        out.push_str(item);
                    }
                    out.push_str(&crate::pyjson::dumps(&Value::String(k.clone()), o));
                    out.push_str(key);
                    x.write(out, o);
                }
                out.push('}');
            }
            scalar => out.push_str(&crate::pyjson::dumps(&scalar.to_value(), o)),
        }
    }
}

pub fn map_to_value(m: &OMap) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in m {
        out.insert(k.clone(), v.to_value());
    }
    out
}

/// Python `json.JSONDecoder().raw_decode(text)`: the value at the start of `text` (no leading whitespace allowed)
/// and the byte offset after it.
pub fn raw_decode(text: &str) -> Option<(OValue, usize)> {
    let mut p = Parser { s: text.as_bytes(), text, i: 0, depth: 0 };
    let v = p.value()?;
    Some((v, p.i))
}

struct Parser<'a> {
    s: &'a [u8],
    text: &'a str,
    i: usize,
    depth: u32,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn lit(&mut self, word: &str) -> bool {
        if self.text[self.i..].starts_with(word) {
            self.i += word.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self) -> Option<OValue> {
        match *self.s.get(self.i)? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string().map(OValue::Str),
            b'n' if self.lit("null") => Some(OValue::Null),
            b't' if self.lit("true") => Some(OValue::Bool(true)),
            b'f' if self.lit("false") => Some(OValue::Bool(false)),
            b'N' if self.lit("NaN") => Some(OValue::Float(f64::NAN)),
            b'I' if self.lit("Infinity") => Some(OValue::Float(f64::INFINITY)),
            b'-' if self.text[self.i..].starts_with("-Infinity") => {
                self.i += 9;
                Some(OValue::Float(f64::NEG_INFINITY))
            }
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn object(&mut self) -> Option<OValue> {
        self.depth += 1;
        if self.depth > 500 {
            return None;
        }
        self.i += 1;
        let mut map: OMap = vec![];
        self.ws();
        if self.s.get(self.i) == Some(&b'}') {
            self.i += 1;
            self.depth -= 1;
            return Some(OValue::Object(map));
        }
        loop {
            self.ws();
            if self.s.get(self.i) != Some(&b'"') {
                return None;
            }
            let k = self.string()?;
            self.ws();
            if self.s.get(self.i) != Some(&b':') {
                return None;
            }
            self.i += 1;
            self.ws();
            let v = self.value()?;
            match map.iter_mut().find(|(key, _)| *key == k) {
                Some(slot) => slot.1 = v,
                None => map.push((k, v)),
            }
            self.ws();
            match self.s.get(self.i)? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    self.depth -= 1;
                    return Some(OValue::Object(map));
                }
                _ => return None,
            }
        }
    }

    fn array(&mut self) -> Option<OValue> {
        self.depth += 1;
        if self.depth > 500 {
            return None;
        }
        self.i += 1;
        let mut out = vec![];
        self.ws();
        if self.s.get(self.i) == Some(&b']') {
            self.i += 1;
            self.depth -= 1;
            return Some(OValue::Array(out));
        }
        loop {
            self.ws();
            out.push(self.value()?);
            self.ws();
            match self.s.get(self.i)? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    self.depth -= 1;
                    return Some(OValue::Array(out));
                }
                _ => return None,
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let h = self.text.get(self.i..self.i + 4)?;
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.i += 4;
        u32::from_str_radix(h, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        self.i += 1;
        let mut out = String::new();
        loop {
            let start = self.i;
            while self.i < self.s.len() && !matches!(self.s[self.i], b'"' | b'\\') && self.s[self.i] >= 0x20 {
                self.i += 1;
            }
            out.push_str(&self.text[start..self.i]);
            match *self.s.get(self.i)? {
                b'"' => {
                    self.i += 1;
                    return Some(out);
                }
                b'\\' => {
                    self.i += 1;
                    let c = *self.s.get(self.i)?;
                    self.i += 1;
                    match c {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let mut u = self.hex4()?;
                            if (0xd800..0xdc00).contains(&u) && self.text[self.i..].starts_with("\\u") {
                                let save = self.i;
                                self.i += 2;
                                match self.hex4() {
                                    Some(lo) if (0xdc00..0xe000).contains(&lo) =>
                                        u = 0x10000 + ((u - 0xd800) << 10) + (lo - 0xdc00),
                                    _ => self.i = save,
                                }
                            }
                            out.push(char::from_u32(u).unwrap_or('\u{fffd}'));
                        }
                        _ => return None,
                    }
                }
                _ => return None, // a raw control character (strict mode)
            }
        }
    }

    fn number(&mut self) -> Option<OValue> {
        let start = self.i;
        if self.s[self.i] == b'-' {
            self.i += 1;
        }
        let digits = |p: &mut Self| {
            let s = p.i;
            while p.i < p.s.len() && p.s[p.i].is_ascii_digit() {
                p.i += 1;
            }
            p.i - s
        };
        match self.s.get(self.i) {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                digits(self);
            }
            _ => return None,
        }
        let mut float = false;
        if self.s.get(self.i) == Some(&b'.') && self.s.get(self.i + 1).is_some_and(|b| b.is_ascii_digit()) {
            self.i += 1;
            digits(self);
            float = true;
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            let save = self.i;
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if digits(self) == 0 {
                self.i = save;
            } else {
                float = true;
            }
        }
        let t = &self.text[start..self.i];
        if !float {
            if let Ok(i) = t.parse::<i64>() {
                return Some(OValue::Int(i));
            }
        }
        t.parse::<f64>().ok().map(OValue::Float)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_order_and_python_rules() {
        let text = r#"{"b": 1, "a": [1.0, -2e3, "é😀"], "b": 2} tail"#;
        let (v, end) = raw_decode(text).unwrap();
        assert_eq!(&text[end..], " tail");
        assert_eq!(v.dumps(Dumps::COMPACT), r#"{"b":2,"a":[1.0,-2000.0,"é😀"]}"#);
        assert_eq!(raw_decode("{\"x\": 1e999}").unwrap().0.dumps(Dumps::PY), r#"{"x": Infinity}"#);
        assert_eq!(raw_decode("[NaN, -Infinity]").unwrap().0.dumps(Dumps::PY), "[NaN, -Infinity]");
        assert!(raw_decode(r#"{"thought":"long unfinished"#).is_none());
        assert!(raw_decode("{\"a\": \"x\ny\"}").is_none());
        assert!(raw_decode("{'a': 1}").is_none());
        assert!(raw_decode("[01]").is_none());
        assert_eq!(raw_decode("\"\\u00e9\\ud83d\\ude00\\n\"").unwrap().0, OValue::Str("\u{e9}\u{1f600}\n".into()));
        assert_eq!(raw_decode("123456789012345678901234").unwrap().0, OValue::Float(1.2345678901234568e23));
    }
}
