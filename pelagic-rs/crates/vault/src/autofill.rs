//! Addresses and payment cards: saved encrypted (like passwords), offered when a form field is focused, and
//! offered for saving after a form is sent. Port of atlasbrowser/autofill.py without the Qt UI.
//!
//! Security codes (CVC) are never saved: they are not a store field, the page script never collects or fills them,
//! and the fill menu is not offered for them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::encfile::{ReadError, now, read_json, write_json};
use crate::passwords::{PageContext, esc};
use crate::secretbox::{SecretBox, SecretError, new_id};

pub const ADDRESS_FIELDS: [&str; 10] =
    ["name", "organization", "street", "street2", "city", "state", "postal", "country", "tel", "email"];
pub const CARD_FIELDS: [&str; 5] = ["cc_name", "cc_number", "cc_month", "cc_year", "nickname"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Addresses,
    Cards,
}

impl Kind {
    /// "addresses" / "cards", the keys in autofill.dat.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Addresses => "addresses",
            Kind::Cards => "cards",
        }
    }

    /// The page script's section name: "address" / "card".
    pub fn section(self) -> &'static str {
        match self {
            Kind::Addresses => "address",
            Kind::Cards => "card",
        }
    }

    pub fn from_section(section: &str) -> Kind {
        if section == "card" { Kind::Cards } else { Kind::Addresses }
    }

    pub fn fields(self) -> &'static [&'static str] {
        match self {
            Kind::Addresses => &ADDRESS_FIELDS,
            Kind::Cards => &CARD_FIELDS,
        }
    }
}

// ---------------------------------------------------------------- cards
pub fn digits(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// A plausible card number (12–19 digits, Luhn checksum).
pub fn luhn_ok(number: &str) -> bool {
    let d = digits(number);
    if !(12..=19).contains(&d.len()) {
        return false;
    }
    let total: u32 = d
        .bytes()
        .rev()
        .enumerate()
        .map(|(i, c)| {
            let n = u32::from(c - b'0') * if i % 2 == 1 { 2 } else { 1 };
            if n > 9 { n - 9 } else { n }
        })
        .sum();
    total % 10 == 0
}

pub fn card_brand(number: &str) -> &'static str {
    static MC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(5[1-5]|2[2-7])").unwrap());
    static AMEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^3[47]").unwrap());
    static DISC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^6(011|5|4[4-9])").unwrap());
    let d = digits(number);
    if d.starts_with('4') {
        "Visa"
    } else if MC.is_match(&d) {
        "Mastercard"
    } else if AMEX.is_match(&d) {
        "Amex"
    } else if DISC.is_match(&d) {
        "Discover"
    } else {
        "Card"
    }
}

// ---------------------------------------------------------------- items
/// One saved address or card, as in autofill.dat: {"id", "created", "updated", "last_used", field: "value"...}.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Item(pub Map<String, Value>);

impl Item {
    pub fn id(&self) -> &str {
        self.field("id")
    }

    /// A text field ("" when missing or not text).
    pub fn field(&self, k: &str) -> &str {
        self.0.get(k).and_then(Value::as_str).unwrap_or("")
    }

    pub fn last_used(&self) -> f64 {
        self.0.get("last_used").and_then(Value::as_f64).unwrap_or(0.0)
    }

    /// The fields of a kind, as strings.
    pub fn fields(&self, kind: Kind) -> HashMap<String, String> {
        kind.fields().iter().map(|k| (k.to_string(), self.field(k).to_string())).collect()
    }
}

/// 'Visa •••• 4242' (the nickname instead of the brand when there is one).
pub fn card_label(card: &HashMap<String, String>) -> String {
    let get = |k: &str| card.get(k).map(String::as_str).unwrap_or("");
    let num = digits(get("cc_number"));
    let last4 = &num[num.len().saturating_sub(4)..];
    let name = if get("nickname").is_empty() { card_brand(&num) } else { get("nickname") };
    format!("{name} •••• {last4}")
}

pub fn address_label(a: &HashMap<String, String>) -> String {
    let get = |k: &str| a.get(k).map(String::as_str).unwrap_or("");
    let bits: Vec<&str> = ["name", "street", "city"].iter().map(|k| get(k)).filter(|b| !b.is_empty()).collect();
    if !bits.is_empty() {
        bits.join(", ")
    } else if !get("email").is_empty() {
        get("email").to_string()
    } else {
        "(address)".into()
    }
}

// ---------------------------------------------------------------- the store
enum State {
    Unloaded,
    Ready { addresses: Vec<Item>, cards: Vec<Item> },
    Unreadable(String),
}

const UNREADABLE: &str = "The saved addresses and cards file could not be decrypted, so it was left untouched.";

/// {"addresses": [...], "cards": [...]} in `<root>/autofill.dat`, encrypted like passwords.dat.
pub struct AutofillStore {
    path: PathBuf,
    sb: Arc<SecretBox>,
    state: Mutex<State>,
}

#[derive(Deserialize)]
struct Data {
    #[serde(default)]
    addresses: Vec<Item>,
    #[serde(default)]
    cards: Vec<Item>,
}

impl AutofillStore {
    pub fn new(root: impl AsRef<Path>, sb: Arc<SecretBox>) -> Self {
        AutofillStore { path: root.as_ref().join("autofill.dat"), sb, state: Mutex::new(State::Unloaded) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        let mut st = self.state.lock().unwrap();
        if matches!(*st, State::Unloaded) {
            *st = match read_json(&self.sb, &self.path) {
                Ok(v) => match serde_json::from_value::<Data>(v) {
                    Ok(d) => State::Ready { addresses: d.addresses, cards: d.cards },
                    Err(e) => State::Unreadable(e.to_string()),
                },
                Err(ReadError::Missing) => State::Ready { addresses: vec![], cards: vec![] },
                Err(ReadError::Secret(SecretError::KeyringMissing(_))) => State::Unloaded,
                Err(ReadError::Secret(e)) => State::Unreadable(e.to_string()),
                Err(ReadError::Other(e)) => State::Unreadable(e),
            };
        }
        st
    }

    fn write<T>(&self, kind: Kind, f: impl FnOnce(&mut Vec<Item>) -> (T, bool)) -> Result<T, SecretError> {
        let mut st = self.lock();
        match &mut *st {
            State::Ready { addresses, cards } => {
                let list = if kind == Kind::Cards { &mut *cards } else { &mut *addresses };
                let (out, changed) = f(list);
                if changed {
                    let value = serde_json::json!({"addresses": addresses, "cards": cards});
                    write_json(&self.sb, &self.path, &value)?;
                }
                Ok(out)
            }
            State::Unreadable(_) => Err(SecretError::Invalid(UNREADABLE.into())),
            State::Unloaded => {
                drop(st);
                Err(match read_json(&self.sb, &self.path) {
                    Err(ReadError::Secret(e)) => e,
                    _ => SecretError::Invalid(UNREADABLE.into()),
                })
            }
        }
    }

    pub fn unreadable(&self) -> Option<String> {
        match &*self.lock() {
            State::Unreadable(why) => Some(why.clone()),
            _ => None,
        }
    }

    /// Most recently used first.
    pub fn items(&self, kind: Kind) -> Vec<Item> {
        let mut v = match &*self.lock() {
            State::Ready { addresses, cards } => if kind == Kind::Cards { cards.clone() } else { addresses.clone() },
            _ => Vec::new(),
        };
        v.sort_by(|a, b| b.last_used().partial_cmp(&a.last_used()).unwrap_or(std::cmp::Ordering::Equal));
        v
    }

    pub fn get(&self, kind: Kind, item_id: &str) -> Option<Item> {
        self.items(kind).into_iter().find(|x| x.id() == item_id)
    }

    /// Add or change an item. Only the kind's fields are kept (never a CVC); card numbers are kept as digits.
    /// A given id that isn't here yet is kept (sync brings items with their ids).
    pub fn save(&self, kind: Kind, fields: &HashMap<String, String>, item_id: Option<&str>) -> Result<Item, SecretError> {
        let mut clean: Vec<(String, String)> = kind
            .fields()
            .iter()
            .map(|k| (k.to_string(), fields.get(*k).map(|v| v.trim().to_string()).unwrap_or_default()))
            .collect();
        if kind == Kind::Cards {
            for (k, v) in clean.iter_mut() {
                if k == "cc_number" {
                    *v = digits(v);
                }
            }
        }
        self.write(kind, |items| {
            let pos = item_id.and_then(|id| items.iter().position(|x| x.id() == id));
            let pos = pos.unwrap_or_else(|| {
                let mut m = Map::new();
                m.insert("id".into(), Value::String(item_id.map(str::to_string).unwrap_or_else(new_id)));
                m.insert("created".into(), now().into());
                m.insert("last_used".into(), 0.into());
                items.push(Item(m));
                items.len() - 1
            });
            let it = &mut items[pos];
            for (k, v) in clean {
                it.0.insert(k, Value::String(v));
            }
            it.0.insert("updated".into(), now().into());
            (it.clone(), true)
        })
    }

    pub fn delete(&self, kind: Kind, item_id: &str) -> Result<(), SecretError> {
        self.write(kind, |items| {
            items.retain(|x| x.id() != item_id);
            ((), true)
        })
    }

    pub fn touch(&self, kind: Kind, item_id: &str) -> Result<(), SecretError> {
        self.write(kind, |items| match items.iter_mut().find(|x| x.id() == item_id) {
            Some(x) => {
                x.0.insert("last_used".into(), now().into());
                ((), true)
            }
            None => ((), false),
        })
    }

    /// Already saved (same card number, or same street and postal code)?
    pub fn known(&self, kind: Kind, fields: &HashMap<String, String>) -> bool {
        let get = |k: &str| fields.get(k).map(String::as_str).unwrap_or("").to_string();
        match kind {
            Kind::Cards => {
                let n = digits(&get("cc_number"));
                self.items(kind).iter().any(|x| x.field("cc_number") == n)
            }
            Kind::Addresses => {
                let key = |street: &str, postal: &str| {
                    let d = digits(postal);
                    (street.trim().to_lowercase(), if d.is_empty() { postal.to_lowercase() } else { d })
                };
                let want = key(&get("street"), &get("postal"));
                self.items(kind).iter().any(|x| key(x.field("street"), x.field("postal")) == want)
            }
        }
    }
}

// ---------------------------------------------------------------- what the page sent
/// The page's collected fields -> (address, card), each in the store's shape (card without nickname).
pub fn from_page(data: &HashMap<String, String>) -> (HashMap<String, String>, HashMap<String, String>) {
    static EXP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\d{1,2})\s*[/\-. ]\s*(\d{2,4})").unwrap());
    let get = |k: &str| data.get(k).cloned().unwrap_or_default();
    let mut name = get("name");
    if name.is_empty() {
        name = [get("given"), get("family")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
    }
    let mut address: HashMap<String, String> = HashMap::new();
    address.insert("name".into(), name);
    for k in ["organization", "street", "street2", "city", "state", "postal", "country", "tel", "email"] {
        address.insert(k.into(), get(k));
    }
    let (mut month, mut year) = (get("cc_month"), get("cc_year"));
    let exp = get("cc_exp");
    if let Some(c) = EXP.captures(&exp) {
        month = c[1].to_string();
        year = c[2].to_string();
    }
    let mut year = digits(&year);
    if year.len() == 2 {
        year = format!("20{year}");
    }
    let m = digits(&month);
    let month = if m.is_empty() {
        String::new()
    } else {
        let t = m.trim_start_matches('0');
        if t.is_empty() { "0".into() } else { t.to_string() }
    };
    let mut card: HashMap<String, String> = HashMap::new();
    card.insert("cc_name".into(), get("cc_name"));
    card.insert("cc_number".into(), digits(&get("cc_number")));
    card.insert("cc_month".into(), month);
    card.insert("cc_year".into(), year);
    (address, card)
}

/// Something to offer saving after a form was sent: show `text` (HTML) with a "Save" button; on Save call
/// `store.save(kind, &fields, None)` and then offer the next one (a card and an address in one form).
#[derive(Clone, Debug, PartialEq)]
pub struct AutofillOffer {
    pub kind: Kind,
    pub fields: HashMap<String, String>,
    pub text: String,
}

/// `af.submit` from the page: what to offer to save, in order (card first). Empty: nothing.
pub fn submitted(store: &AutofillStore, data: &Map<String, Value>, ctx: PageContext) -> Vec<AutofillOffer> {
    if !ctx.enabled || ctx.private || ctx.agent_busy {
        return Vec::new();
    }
    let data: HashMap<String, String> = data
        .iter()
        .map(|(k, v)| (k.clone(), match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        }))
        .collect();
    let (address, card) = from_page(&data);
    let mut offers = Vec::new();
    if luhn_ok(&card["cc_number"]) && !store.known(Kind::Cards, &card) {
        offers.push(AutofillOffer {
            kind: Kind::Cards,
            text: format!("Save card <b>{}</b> for next time? (The security code is never saved.)", esc(&card_label(&card))),
            fields: card,
        });
    }
    if !address["street"].is_empty()
        && (!address["city"].is_empty() || !address["postal"].is_empty())
        && !store.known(Kind::Addresses, &address)
    {
        offers.push(AutofillOffer {
            kind: Kind::Addresses,
            text: format!("Save address <b>{}</b>?", esc(&address_label(&address))),
            fields: address,
        });
    }
    offers
}

/// An entry of the fill menu under a focused address or card field.
#[derive(Clone, Debug, PartialEq)]
pub struct AutofillChoice {
    pub id: String,
    pub label: String,
}

/// `af.focus` from the page: up to 6 saved items of that section; empty means show no menu. Add a
/// "Manage addresses and cards…" item after them.
pub fn fill_menu(store: &AutofillStore, section: &str, ctx: PageContext) -> Vec<AutofillChoice> {
    if !ctx.enabled || ctx.agent_busy || !ctx.current_tab {
        return Vec::new();
    }
    let kind = Kind::from_section(section);
    store
        .items(kind)
        .into_iter()
        .take(6)
        .map(|it| {
            let f = it.fields(kind);
            let mut label = if kind == Kind::Cards { card_label(&f) } else { address_label(&f) };
            if kind == Kind::Cards && !it.field("cc_month").is_empty() {
                let m: u32 = digits(it.field("cc_month")).parse().unwrap_or(0);
                let y = it.field("cc_year");
                let yy: String = y.chars().rev().take(2).collect::<Vec<_>>().into_iter().rev().collect();
                label += &format!("   ·  expires {m:02}/{yy}");
            }
            AutofillChoice { id: it.id().to_string(), label }
        })
        .collect()
}

/// The user chose an item: the script to run in the tab. Marks the item as used.
pub fn fill_script(store: &AutofillStore, kind: Kind, item_id: &str) -> Option<String> {
    let it = store.get(kind, item_id)?;
    let _ = store.touch(kind, item_id);
    Some(fill_call(kind, &it))
}

/// `window.__pfFill(section, item)`, safely quoted.
pub fn fill_call(kind: Kind, item: &Item) -> String {
    format!(
        "window.__pfFill && window.__pfFill({}, {})",
        serde_json::to_string(kind.section()).unwrap(),
        serde_json::to_string(&item.0).unwrap()
    )
}

// ---------------------------------------------------------------- page side
/// Injected after [`crate::passwords::PAGE_JS`] (top frame, document start). Messages to the app through
/// `window.ipc.postMessage(JSON)`:
///
/// - `{"type":"af.focus","x":left,"y":bottom,"section":"address"|"card"}`: an address/card field got focus
///   (never for a security-code field, nor in a form with a password field)
/// - `{"type":"af.submit","data":{kind: value…}}`: a form with address/card fields was sent. Kinds: name, given,
///   family, organization, street, street2, city, state, postal, country, tel, email, cc_name, cc_number,
///   cc_exp, cc_month, cc_year (the security code is never included)
///
/// Defines `window.__pfFill(section, item)` (read-only), called by [`fill_call`].
pub const PAGE_JS: &str = r#"
(function () {
  if (window.top !== window || window.__pfAf) return;
  Object.defineProperty(window, '__pfAf', { value: true });
  var host = window.ipc, send = host && host.postMessage, toJson = JSON.stringify;
  function post(m) { try { if (send) send.call(host, toJson(m)); } catch (e) {} }
  var AC = { 'name': 'name', 'given-name': 'given', 'family-name': 'family', 'organization': 'organization',
    'street-address': 'street', 'address-line1': 'street', 'address-line2': 'street2', 'address-level2': 'city',
    'address-level1': 'state', 'postal-code': 'postal', 'country': 'country', 'country-name': 'country',
    'tel': 'tel', 'tel-national': 'tel', 'email': 'email', 'cc-name': 'cc_name', 'cc-number': 'cc_number',
    'cc-exp': 'cc_exp', 'cc-exp-month': 'cc_month', 'cc-exp-year': 'cc_year', 'cc-csc': 'cc_csc' };
  var RULES = [
    [/cvc|cvv|csc|security.?code|card.?code|verification/, 'cc_csc'],
    [/card.?num|cc.?num|cardnumber|credit.?card|ccnum|card.?no\b/, 'cc_number'],
    [/name.?on.?card|card.?holder|cc.?name|cardname/, 'cc_name'],
    [/exp\w*.?month|cc.?mo|card.?month/, 'cc_month'],
    [/exp\w*.?year|cc.?y|card.?year/, 'cc_year'],
    [/expir|exp.?date|mm.?\/?.?yy/, 'cc_exp'],
    [/e.?mail/, 'email'],
    [/phone|mobile|\btel\b|telephone/, 'tel'],
    [/zip|postal|post.?code|postcode/, 'postal'],
    [/city|town|locality|suburb/, 'city'],
    [/state|province|region|county/, 'state'],
    [/country/, 'country'],
    [/address.?(line)?.?2|apt|apartment|suite|unit\b|flat/, 'street2'],
    [/address|street|addr/, 'street'],
    [/company|organi[sz]ation|business/, 'organization'],
    [/first.?name|given.?name|fname|forename/, 'given'],
    [/last.?name|surname|family.?name|lname/, 'family'],
    [/full.?name|^name$|your.?name|\bname\b/, 'name']
  ];
  function visible(el) { var r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0 && !el.disabled && !el.readOnly; }
  function kindOf(el) {
    if (!el || !/^(INPUT|SELECT|TEXTAREA)$/.test(el.tagName)) return '';
    var t = (el.type || 'text').toLowerCase();
    if (/^(password|hidden|checkbox|radio|submit|button|file|image|search|date|number|range|color)$/.test(t) && !(t === 'number' && /cc|card/i.test(el.name + el.id))) return '';
    var ac = (el.getAttribute('autocomplete') || '').toLowerCase().trim().split(/\s+/).pop();
    if (ac === 'off' || ac === 'one-time-code' || ac === 'username' || ac === 'new-password' || ac === 'current-password') ac = '';
    if (AC[ac]) return AC[ac];
    if (t === 'email') return 'email';
    if (t === 'tel') return 'tel';
    var label = (el.labels && el.labels[0]) ? el.labels[0].innerText : '';
    var hay = [el.name, el.id, el.placeholder, el.getAttribute('aria-label'), label].join(' ').toLowerCase();
    for (var i = 0; i < RULES.length; i++) if (RULES[i][0].test(hay)) return RULES[i][1];
    return '';
  }
  function section(k) { return k.indexOf('cc_') === 0 ? 'card' : 'address'; }
  function scope(el) { return (el && el.form) || document; }
  function hasPassword(root) { return !!root.querySelector('input[type=password]'); }
  function fieldsIn(root, sec) {
    return Array.prototype.slice.call(root.querySelectorAll('input, select, textarea')).filter(function (el) {
      var k = kindOf(el); return k && visible(el) && section(k) === sec;
    });
  }
  var inputSetter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  var areaSetter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
  function setValue(el, v) {
    if (el.tagName === 'SELECT') {
      var want = String(v).toLowerCase(), best = -1;
      for (var i = 0; i < el.options.length; i++) {
        var o = el.options[i], ov = o.value.toLowerCase(), ot = o.text.trim().toLowerCase();
        if (ov === want || ot === want) { best = i; break; }
        if (best < 0 && want.length > 2 && (ot.indexOf(want) === 0 || want.indexOf(ot) === 0) && ot.length > 1) best = i;
        if (best < 0 && /^\d+$/.test(want) && /^\d+$/.test(ov) && +ov === +want) best = i;
      }
      if (best < 0) return;
      el.selectedIndex = best;
    } else {
      (el.tagName === 'TEXTAREA' ? areaSetter : inputSetter).call(el, v);
      el.dispatchEvent(new Event('input', { bubbles: true }));
    }
    el.dispatchEvent(new Event('change', { bubbles: true }));
  }
  function valueFor(el, k, d) {
    var parts = (d.name || '').trim().split(/\s+/);
    var yy = (d.cc_year || '').slice(-2), mm = ('0' + (d.cc_month || '')).slice(-2);
    switch (k) {
      case 'given': return parts.length > 1 ? parts.slice(0, -1).join(' ') : (d.name || '');
      case 'family': return parts.length > 1 ? parts[parts.length - 1] : '';
      case 'cc_month': return el.tagName === 'SELECT' ? String(+d.cc_month || '') : mm;
      case 'cc_year':
        if (el.tagName === 'SELECT') return d.cc_year || '';
        return (el.maxLength > 0 && el.maxLength <= 2) || /yy(?!yy)/i.test(el.placeholder || '') ? yy : (d.cc_year || '');
      case 'cc_exp': return d.cc_month ? mm + '/' + ((el.maxLength > 0 && el.maxLength < 7) || !/yyyy/i.test(el.placeholder || '') ? yy : d.cc_year) : '';
      case 'cc_csc': return '';
      default: return d[k] || '';
    }
  }
  Object.defineProperty(window, '__pfFill', { value: function (sec, d) {
    var a = document.activeElement, root = scope(kindOf(a) ? a : null);
    fieldsIn(root, sec).forEach(function (el) {
      var v = valueFor(el, kindOf(el), d);
      if (v && !(el.value && el !== a && el.tagName !== 'SELECT')) setValue(el, v);
    });
  } });
  function collect(root) {
    var out = {};
    ['address', 'card'].forEach(function (sec) {
      fieldsIn(root, sec).forEach(function (el) {
        var k = kindOf(el), v = el.tagName === 'SELECT' ? (el.selectedOptions[0] ? el.selectedOptions[0].text : '') : el.value;
        if (k === 'cc_csc' || !v || !v.trim()) return;
        if (el.tagName === 'SELECT' && /^(cc_month|cc_year)$/.test(k)) v = el.value;
        if (!out[k]) out[k] = v.trim();
      });
    });
    return out;
  }
  var lastSent = '';
  function sent(root) {
    if (!root || hasPassword(root)) return;
    var data = collect(root), key = toJson(data);
    if (key === '{}' || key === lastSent) return;
    lastSent = key;
    post({ type: 'af.submit', data: data });
  }
  document.addEventListener('focusin', function (e) {
    var el = e.target, k = kindOf(el);
    if (!e.isTrusted || !k || k === 'cc_csc' || hasPassword(scope(el))) return;
    var r = el.getBoundingClientRect();
    post({ type: 'af.focus', x: r.left, y: r.bottom, section: section(k) });
  }, true);
  document.addEventListener('submit', function (e) { sent(e.target); }, true);
  document.addEventListener('click', function (e) {
    var btn = e.target && e.target.closest && e.target.closest('button, input[type=submit]');
    if (btn && btn.form && (btn.type || 'submit').toLowerCase() === 'submit') sent(btn.form);
  }, true);
})();
"#;
