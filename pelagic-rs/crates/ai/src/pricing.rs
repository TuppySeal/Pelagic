//! Conservative USD token estimates; unknown models never imply a free call (port of `pricing.py`).
//!
//! Rates use USD per million tokens. Custom rates override the table; reported per-call USD costs override both.

use serde_json::Value;

pub const PRICING_CHECKED: &str = "2026-10-05";

/// USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    pub cache_input: f64,
    pub cache_write: f64,
    pub cache_write_long: f64,
}

const fn rate(inp: f64, out: f64, cached: Option<f64>, write: Option<f64>, long_write: Option<f64>) -> Rates {
    Rates {
        input: inp,
        output: out,
        cache_input: match cached { Some(v) => v, None => inp },
        cache_write: match write { Some(v) => v, None => inp },
        cache_write_long: match long_write { Some(v) => v, None => inp },
    }
}

const fn r3(inp: f64, out: f64, cached: f64) -> Rates {
    rate(inp, out, Some(cached), None, None)
}

const fn r5(inp: f64, out: f64, cached: f64, write: f64, long_write: f64) -> Rates {
    rate(inp, out, Some(cached), Some(write), Some(long_write))
}

const OPENAI: &[(&str, Rates)] = &[
    ("gpt-4o-mini", r3(0.15, 0.60, 0.075)),
    ("gpt-4o-mini-2024-07-18", r3(0.15, 0.60, 0.075)),
    ("gpt-4o", r3(2.50, 10.0, 1.25)),
    ("gpt-4.1", r3(2.0, 8.0, 0.50)),
    ("gpt-4.1-2025-04-14", r3(2.0, 8.0, 0.50)),
    ("gpt-4.1-mini", r3(0.40, 1.60, 0.10)),
    ("gpt-4.1-mini-2025-04-14", r3(0.40, 1.60, 0.10)),
];

const ANTHROPIC: &[(&str, Rates)] = &[
    ("claude-fable-5-1", r5(10.0, 50.0, 0.25, 12.50, 20.0)),
    ("claude-fable-5", r5(10.0, 50.0, 1.00, 12.50, 20.0)),
    ("claude-opus-5", r5(5.0, 25.0, 0.50, 6.25, 10.0)),
    ("claude-opus-4-8", r5(5.0, 25.0, 0.50, 6.25, 10.0)),
    ("claude-opus-4-7", r5(5.0, 25.0, 0.50, 6.25, 10.0)),
    ("claude-haiku-5-5", r5(0.10, 0.50, 0.01, 0.125, 0.20)), // prompts up to 100K tokens
    ("claude-sonnet-5-5", r5(2.0, 10.0, 0.20, 2.50, 4.0)),
    ("claude-sonnet-5", r5(2.0, 10.0, 0.20, 2.50, 4.0)),
    ("claude-sonnet-4-6", r5(3.0, 15.0, 0.30, 3.75, 6.0)),
    ("claude-sonnet-4-5", r5(3.0, 15.0, 0.30, 3.75, 6.0)),
    ("claude-opus-5-5", r5(4.0, 20.0, 0.20, 5.0, 8.0)),
    ("claude-opus-4-6", r5(5.0, 25.0, 0.50, 6.25, 10.0)),
    ("claude-opus-4-5", r5(5.0, 25.0, 0.50, 6.25, 10.0)),
    ("claude-haiku-4-5", r5(1.0, 5.0, 0.10, 1.25, 2.0)),
    ("claude-haiku-4-5-20251001", r5(1.0, 5.0, 0.10, 1.25, 2.0)),
];

const GEMINI: &[(&str, Rates)] = &[
    ("gemini-3.5-flash", r3(1.50, 9.0, 0.15)),
    ("gemini-3.5-flash-lite", r3(0.30, 2.50, 0.03)),
    ("gemini-3.1-flash-lite", r3(0.25, 1.50, 0.025)),
    ("gemini-2.5-flash", r3(0.30, 2.50, 0.03)),
    ("gemini-2.5-flash-lite", r3(0.10, 0.40, 0.01)),
];

fn table(t: &[(&str, Rates)], model: &str) -> Option<Rates> {
    t.iter().find(|(m, _)| *m == model).map(|(_, r)| *r)
}

/// Reject booleans, NaN, infinity, negatives and malformed billing values (numbers or numeric strings).
pub fn nonnegative_number(value: &Value) -> Option<f64> {
    let n = match value {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    (n.is_finite() && n >= 0.0).then_some(n)
}

/// Python truthiness of a JSON value (used where the Python code tests `if rates`).
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Custom rates object -> Rates. Missing optional cache rates use the explicit ordinary input rate.
pub fn normalize_rates(rates: &Value) -> Option<Rates> {
    let o = rates.as_object()?;
    let inp = nonnegative_number(o.get("input")?)?;
    let out = nonnegative_number(o.get("output")?)?;
    let get = |k: &str| match o.get(k) {
        Some(v) => nonnegative_number(v),
        None => Some(inp),
    };
    Some(Rates { input: inp, output: out, cache_input: get("cache_input")?, cache_write: get("cache_write")?,
                 cache_write_long: get("cache_write_long")? })
}

/// (year, month, day) for today in UTC.
pub(crate) fn today() -> (i64, u32, u32) {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    civil_from_days((secs / 86_400) as i64)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

/// Strict `YYYY-MM-DD` (Python `date.fromisoformat` on the first 10 characters).
fn parse_date(s: &str) -> Option<(i64, u32, u32)> {
    let s: String = s.chars().take(10).collect();
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let digits = |r: std::ops::Range<usize>| -> Option<u32> {
        let part = &s[r];
        if part.bytes().all(|c| c.is_ascii_digit()) { part.parse().ok() } else { None }
    };
    let (y, m, d) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if y == 0 || !(1..=12).contains(&m) || d == 0 || d > dim[(m - 1) as usize] {
        return None;
    }
    Some((y as i64, m, d))
}

/// Exact known IDs only: a gateway or a similarly named model may cost differently.
/// `on_date` is an ISO date (or timestamp starting with one); None means today.
pub fn lookup_rates(pid: &str, model: &str, inp: u64, on_date: Option<&str>) -> Option<Rates> {
    let model = model.trim();
    match pid {
        "ollama" | "lmstudio" => Some(r5(0.0, 0.0, 0.0, 0.0, 0.0)),
        "openai" => table(OPENAI, model),
        "anthropic" => table(ANTHROPIC, model),
        "gemini" => {
            let model = model.strip_prefix("models/").unwrap_or(model);
            if model == "gemini-2.5-pro" {
                return Some(if inp > 200_000 { r3(2.50, 15.0, 0.25) } else { r3(1.25, 10.0, 0.125) });
            }
            if matches!(model, "gemini-3.8-flash" | "gemini-3.7-flash" | "gemini-3.6-flash") {
                let day = match on_date.filter(|s| !s.is_empty()) {
                    Some(s) => parse_date(s)?,
                    None => today(),
                };
                return Some(if day < (2027, 1, 1) { r3(0.75, 3.75, 0.075) } else { r3(1.50, 7.50, 0.15) });
            }
            table(GEMINI, model)
        }
        _ => None,
    }
}

/// Return (USD, estimated). Input includes all cache buckets; long writes are a subset of all writes.
/// An inconsistent breakdown remains unpriced. `rates` is a custom rates object (or `{"unavailable": true}`).
#[allow(clippy::too_many_arguments)]
pub fn estimate_cost(pid: &str, model: &str, inp: i64, out: i64, cached_in: i64, cache_write: i64,
                     cache_write_long: i64, reported_cost: Option<&Value>, rates: Option<&Value>,
                     on_date: Option<&str>) -> (Option<f64>, bool) {
    if let Some(r) = reported_cost.and_then(nonnegative_number) {
        return (Some(r), false);
    }
    let custom = rates.filter(|r| truthy(r));
    let price = match custom {
        Some(r) => normalize_rates(r),
        None => lookup_rates(pid, model, inp.max(0) as u64, on_date),
    };
    let Some(price) = price else { return (None, false) };
    if [inp, out, cached_in, cache_write, cache_write_long].iter().any(|n| *n < 0) {
        return (None, false);
    }
    let (inp, out, cached_in, cache_write, cache_write_long) =
        (inp as f64, out as f64, cached_in as f64, cache_write as f64, cache_write_long as f64);
    if cached_in + cache_write > inp || cache_write_long > cache_write {
        return (None, false);
    }
    let cost = ((inp - cached_in - cache_write) * price.input + out * price.output + cached_in * price.cache_input
        + (cache_write - cache_write_long) * price.cache_write + cache_write_long * price.cache_write_long)
        / 1_000_000.0;
    if !cost.is_finite() {
        return (None, false);
    }
    (Some(cost), !(matches!(pid, "ollama" | "lmstudio") && custom.is_none()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn civil_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_454), (2026, 1, 1));
        assert_eq!(parse_date("2026-02-29"), None);
        assert_eq!(parse_date("2024-02-29 10:00:00"), Some((2024, 2, 29)));
    }

    #[test]
    fn costs() {
        let (c, est) = estimate_cost("openai", "gpt-4o-mini", 1_000_000, 1_000_000, 0, 0, 0, None, None, None);
        assert!((c.unwrap() - 0.75).abs() < 1e-9 && est);
        assert_eq!(estimate_cost("openai", "unknown", 10, 10, 0, 0, 0, None, None, None), (None, false));
        assert_eq!(estimate_cost("x", "m", 10, 10, 0, 0, 0, Some(&json!(0.5)), None, None), (Some(0.5), false));
        assert_eq!(estimate_cost("x", "m", 10, 10, 0, 0, 0, Some(&json!(true)), None, None), (None, false));
        assert_eq!(estimate_cost("ollama", "any", 10, 10, 0, 0, 0, None, None, None), (Some(0.0), false));
        // unavailable marker blocks the table price
        assert_eq!(estimate_cost("openai", "gpt-4o", 10, 10, 0, 0, 0, None, Some(&json!({"unavailable": true})), None),
                   (None, false));
        let custom = json!({"input": 1, "output": 2});
        let (c, _) = estimate_cost("t", "m", 1_000_000, 1_000_000, 500_000, 0, 0, None, Some(&custom), None);
        assert!((c.unwrap() - 3.0).abs() < 1e-9);
        // inconsistent breakdown
        assert_eq!(estimate_cost("t", "m", 10, 1, 20, 0, 0, None, Some(&custom), None), (None, false));
        let anth = estimate_cost("anthropic", "claude-sonnet-5-5", 1_000_000, 0, 0, 1_000_000, 500_000, None, None, None);
        assert!((anth.0.unwrap() - (0.5 * 2.5 + 0.5 * 4.0)).abs() < 1e-9);
        let early = lookup_rates("gemini", "models/gemini-3.8-flash", 0, Some("2026-12-31")).unwrap();
        let late = lookup_rates("gemini", "gemini-3.8-flash", 0, Some("2027-01-01 00:00:00")).unwrap();
        assert_eq!((early.input, late.input), (0.75, 1.50));
        assert!(lookup_rates("gemini", "gemini-3.8-flash", 0, Some("bad")).is_none());
        assert_eq!(lookup_rates("gemini", "gemini-2.5-pro", 300_000, None).unwrap().input, 2.50);
        assert_eq!(nonnegative_number(&json!("1.5")), Some(1.5));
        assert_eq!(nonnegative_number(&json!(-1)), None);
    }
}
