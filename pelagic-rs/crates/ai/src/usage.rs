//! Thread-safe token and USD accounting (port of the `Meter` part of `usage.py`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::Value;

use crate::pricing::estimate_cost;

/// Token usage of one call as the provider reported it (or as estimated).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct CallUsage {
    pub inp: i64,
    pub out: i64,
    pub cached_in: i64,
    pub cache_write: i64,
    pub cache_write_long: i64,
    /// A per-call USD cost reported by the provider (e.g. OpenRouter's `usage.cost`).
    pub reported_cost: Option<Value>,
}

/// The cost part of a snapshot / history entry, for `format_cost`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct CostData {
    pub cost_usd: Option<f64>,
    pub priced_calls: u64,
    pub unpriced_calls: u64,
    pub cost_estimated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MeterSnapshot {
    pub calls: u64,
    #[serde(rename = "in")]
    pub inp: u64,
    pub out: u64,
    pub total: u64,
    pub estimated: bool,
    /// provider id -> [calls, in, out]
    pub by: BTreeMap<String, [u64; 3]>,
    pub cost_usd: Option<f64>,
    pub priced_calls: u64,
    pub unpriced_calls: u64,
    pub cost_estimated: bool,
    pub by_cost: BTreeMap<String, CostData>,
}

impl MeterSnapshot {
    pub fn cost_data(&self) -> CostData {
        CostData { cost_usd: self.cost_usd, priced_calls: self.priced_calls, unpriced_calls: self.unpriced_calls,
                   cost_estimated: self.cost_estimated }
    }
}

pub(crate) fn group_int(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn group_fixed(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    let int = group_int(int.parse().unwrap_or(0));
    if frac.is_empty() { int } else { format!("{int}.{frac}") }
}

/// Never display a zero-dollar total when some or all usage is unpriced.
pub fn format_cost(data: &CostData, compact: bool) -> String {
    let missing = data.unpriced_calls;
    let Some(cost) = data.cost_usd.filter(|c| c.is_finite() && *c >= 0.0) else {
        return if compact { "USD unavailable" } else { "USD cost unavailable (pricing needed)" }.to_string();
    };
    let approx = if data.cost_estimated { "~" } else { "" };
    let amount = if cost > 0.0 && cost < 0.000_000_01 {
        "<$0.00000001".to_string()
    } else if cost >= 0.0001 || cost == 0.0 {
        format!("${}", group_fixed(cost, 4))
    } else {
        format!("${cost:.8}").trim_end_matches('0').to_string()
    };
    let mut result = format!("{approx}{amount}{} USD", if missing > 0 { "+" } else { "" });
    if missing > 0 && !compact {
        result += &format!(" (partial; {missing} unpriced {})", if missing == 1 { "call" } else { "calls" });
    }
    result
}

#[derive(Default)]
struct Inner {
    calls: u64,
    inp: u64,
    out: u64,
    estimated: bool,
    by: BTreeMap<String, [u64; 3]>,
    cost_usd: f64,
    priced_calls: u64,
    unpriced_calls: u64,
    cost_estimated: bool,
    by_cost: BTreeMap<String, CostData>,
}

/// A task meter also contributes each call and its cost to its session parent.
#[derive(Default)]
pub struct Meter {
    parent: Option<Arc<Meter>>,
    inner: Mutex<Inner>,
}

impl Meter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_parent(parent: Arc<Meter>) -> Self {
        Meter { parent: Some(parent), inner: Mutex::default() }
    }

    /// Record one call. `rates` is the provider's custom rates object, if any.
    pub fn add(&self, pid: &str, model: &str, usage: &CallUsage, estimated: bool, rates: Option<&Value>) {
        let inp = usage.inp.max(0);
        let out = usage.out.max(0);
        let (cost, approx_cost) = estimate_cost(pid, model, inp, out, usage.cached_in, usage.cache_write,
                                                usage.cache_write_long, usage.reported_cost.as_ref(), rates, None);
        {
            let mut s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let (inp, out) = (inp as u64, out as u64);
            s.calls += 1;
            s.inp += inp;
            s.out += out;
            s.estimated |= estimated;
            let row = s.by.entry(pid.to_string()).or_default();
            row[0] += 1;
            row[1] += inp;
            row[2] += out;
            match cost {
                None => {
                    s.unpriced_calls += 1;
                    s.by_cost.entry(pid.to_string()).or_insert_with(zero_cost).unpriced_calls += 1;
                }
                Some(c) => {
                    s.cost_usd += c;
                    s.priced_calls += 1;
                    s.cost_estimated |= approx_cost;
                    let b = s.by_cost.entry(pid.to_string()).or_insert_with(zero_cost);
                    b.cost_usd = Some(b.cost_usd.unwrap_or(0.0) + c);
                    b.priced_calls += 1;
                    b.cost_estimated |= approx_cost;
                }
            }
        }
        if let Some(p) = &self.parent {
            let clamped = CallUsage { inp, out, ..usage.clone() };
            p.add(pid, model, &clamped, estimated, rates);
        }
    }

    /// A consistent copy that UI readers can use while calls run.
    pub fn snapshot(&self) -> MeterSnapshot {
        let s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut by_cost = s.by_cost.clone();
        for row in by_cost.values_mut() {
            if row.priced_calls == 0 && row.unpriced_calls > 0 {
                row.cost_usd = None;
            }
        }
        MeterSnapshot {
            calls: s.calls,
            inp: s.inp,
            out: s.out,
            total: s.inp + s.out,
            estimated: s.estimated,
            by: s.by.clone(),
            cost_usd: if s.priced_calls > 0 || s.calls == 0 { Some(s.cost_usd) } else { None },
            priced_calls: s.priced_calls,
            unpriced_calls: s.unpriced_calls,
            cost_estimated: s.cost_estimated,
            by_cost,
        }
    }

    pub fn calls(&self) -> u64 { self.snapshot().calls }
    pub fn inp(&self) -> u64 { self.snapshot().inp }
    pub fn out(&self) -> u64 { self.snapshot().out }
    pub fn total(&self) -> u64 { self.snapshot().total }
    pub fn estimated(&self) -> bool { self.snapshot().estimated }
    pub fn cost_usd(&self) -> Option<f64> { self.snapshot().cost_usd }

    pub fn cost_summary(&self) -> String {
        format_cost(&self.snapshot().cost_data(), false)
    }

    pub fn cost_short(&self) -> String {
        format_cost(&self.snapshot().cost_data(), true)
    }

    pub fn summary(&self) -> String {
        let d = self.snapshot();
        let approx = if d.estimated { "~" } else { "" };
        let plural = if d.calls == 1 { "call" } else { "calls" };
        format!("{} {plural} · {approx}{} in + {approx}{} out = {approx}{} tokens · {}", d.calls, group_int(d.inp),
                group_int(d.out), group_int(d.total), format_cost(&d.cost_data(), false))
    }

    pub fn short(&self) -> String {
        let d = self.snapshot();
        format!("{}{} tokens ({} calls) · {}", if d.estimated { "~" } else { "" }, group_int(d.total), d.calls,
                format_cost(&d.cost_data(), true))
    }
}

fn zero_cost() -> CostData {
    CostData { cost_usd: Some(0.0), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting() {
        assert_eq!(group_int(1_234_567), "1,234,567");
        assert_eq!(group_int(12), "12");
        let c = |v: Option<f64>, miss: u64, est: bool| CostData { cost_usd: v, priced_calls: 1, unpriced_calls: miss,
                                                                  cost_estimated: est };
        assert_eq!(format_cost(&c(Some(1234.5), 0, true), false), "~$1,234.5000 USD");
        assert_eq!(format_cost(&c(Some(0.0), 0, false), false), "$0.0000 USD");
        assert_eq!(format_cost(&c(Some(0.00005), 0, false), false), "$0.00005 USD");
        assert_eq!(format_cost(&c(Some(1e-10), 0, false), false), "<$0.00000001 USD");
        assert_eq!(format_cost(&c(Some(0.5), 2, false), false), "$0.5000+ USD (partial; 2 unpriced calls)");
        assert_eq!(format_cost(&c(Some(0.5), 1, false), true), "$0.5000+ USD");
        assert_eq!(format_cost(&c(None, 1, false), true), "USD unavailable");
        assert_eq!(format_cost(&c(None, 1, false), false), "USD cost unavailable (pricing needed)");
    }

    #[test]
    fn meter_rollup_and_pricing() {
        let session = Arc::new(Meter::new());
        let task = Meter::with_parent(session.clone());
        task.add("openai", "gpt-4o-mini", &CallUsage { inp: 1_000_000, out: 0, ..Default::default() }, false, None);
        task.add("t", "unknown", &CallUsage { inp: 10, out: 5, ..Default::default() }, true, None);
        let s = session.snapshot();
        assert_eq!((s.calls, s.inp, s.out, s.priced_calls, s.unpriced_calls), (2, 1_000_010, 5, 1, 1));
        assert!((s.cost_usd.unwrap() - 0.15).abs() < 1e-9);
        assert!(s.estimated && s.cost_estimated);
        assert_eq!(s.by_cost["t"].cost_usd, None);
        assert_eq!(s.by["openai"], [1, 1_000_000, 0]);
        assert_eq!(task.cost_short(), "~$0.1500+ USD");
        assert!(task.summary().starts_with("2 calls · ~1,000,010 in + ~5 out = ~1,000,015 tokens · ~$0.1500+ USD"));
        let only_unpriced = Meter::new();
        only_unpriced.add("t", "x", &CallUsage { inp: 1, out: 1, ..Default::default() }, false, None);
        assert_eq!(only_unpriced.cost_usd(), None);
        assert_eq!(Meter::new().cost_usd(), Some(0.0));
    }
}
