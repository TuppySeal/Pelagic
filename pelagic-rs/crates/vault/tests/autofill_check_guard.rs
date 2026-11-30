//! autofill store and offers, the password checkup and the AI-message guard (the pwguard part of
//! tests/secrets_test.py; its fake API key is a deliberate fixture).

mod common;

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::json;
use vault::autofill::{self, AutofillStore, Kind, card_brand, card_label, from_page, luhn_ok};
use vault::passwords::Login;
use vault::{PageContext, SecretBox, pwcheck, pwguard};

const CTX: PageContext = PageContext { enabled: true, private: false, agent_busy: false, current_tab: true };

fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

#[test]
fn cards() {
    assert!(luhn_ok("4242 4242 4242 4242"));
    assert!(!luhn_ok("4242 4242 4242 4241"));
    assert!(!luhn_ok("42"));
    assert_eq!(card_brand("4242"), "Visa");
    assert_eq!(card_brand("5555555555554444"), "Mastercard");
    assert_eq!(card_brand("378282246310005"), "Amex");
    assert_eq!(card_brand("6011111111111117"), "Discover");
    assert_eq!(card_label(&map(&[("cc_number", "4242424242424242")])), "Visa •••• 4242");
    assert_eq!(card_label(&map(&[("cc_number", "4242424242424242"), ("nickname", "Work")])), "Work •••• 4242");
    let (a, c) = from_page(&map(&[("given", "Ann"), ("family", "Lee"), ("cc_exp", "04 / 29"), ("cc_number", "4242-4242-4242-4242")]));
    assert_eq!(a["name"], "Ann Lee");
    assert_eq!((c["cc_month"].as_str(), c["cc_year"].as_str(), c["cc_number"].as_str()), ("4", "2029", "4242424242424242"));
}

#[test]
fn store_and_offers() {
    let dir = common::tempdir();
    let sb = Arc::new(SecretBox::sealed(dir.path(), None, true));
    let st = AutofillStore::new(dir.path(), sb.clone());
    let data = json!({"name": "Ann Lee", "street": "1 High St", "city": "Leeds", "postal": "LS1 1AA",
                      "cc_number": "4242 4242 4242 4242", "cc_exp": "04/29", "cc_csc": "123"});
    let offers = autofill::submitted(&st, data.as_object().unwrap(), CTX);
    assert_eq!(offers.iter().map(|o| o.kind).collect::<Vec<_>>(), [Kind::Cards, Kind::Addresses]);
    assert_eq!(offers[0].text, "Save card <b>Visa •••• 4242</b> for next time? (The security code is never saved.)");
    for o in &offers {
        st.save(o.kind, &o.fields, None).unwrap();
    }
    let card = &st.items(Kind::Cards)[0];
    assert!(!card.0.contains_key("cc_csc"), "the CVC is never saved");
    assert_eq!(card.field("cc_number"), "4242424242424242");
    let raw = std::fs::read_to_string(dir.path().join("autofill.dat")).unwrap();
    assert!(!raw.contains("4242"));
    let again = AutofillStore::new(dir.path(), sb);
    assert_eq!(again.items(Kind::Addresses)[0].field("city"), "Leeds", "survives reload");
    assert!(autofill::submitted(&again, data.as_object().unwrap(), CTX).is_empty(), "known items aren't offered again");
    assert!(autofill::submitted(&again, data.as_object().unwrap(), PageContext { private: true, ..CTX }).is_empty());

    let menu = autofill::fill_menu(&again, "card", CTX);
    assert_eq!(menu[0].label, "Visa •••• 4242   ·  expires 04/29");
    assert_eq!(autofill::fill_menu(&again, "address", CTX)[0].label, "Ann Lee, 1 High St, Leeds");
    let js = autofill::fill_script(&again, Kind::Cards, &menu[0].id).unwrap();
    assert!(js.starts_with(r#"window.__pfFill && window.__pfFill("card", {"#) && !js.contains("123"));
    // a given id that isn't stored yet is kept (sync)
    let it = again.save(Kind::Addresses, &map(&[("street", "2 Low Rd"), ("city", "York"), ("cvc", "x")]), Some("abc")).unwrap();
    assert_eq!(it.id(), "abc");
    assert!(!it.0.contains_key("cvc"));
    again.delete(Kind::Addresses, "abc").unwrap();
    assert!(again.get(Kind::Addresses, "abc").is_none());
}

fn login(id: &str, pw: &str) -> Login {
    serde_json::from_value(json!({"id": id, "origin": "https://a.test", "username": id, "password": pw})).unwrap()
}

#[test]
fn checkup() {
    assert_eq!(pwcheck::sha1_hex("password"), "5BAA61E4C9B93F3F0682250B6CF8331B7EE68FD8");
    assert!(pwcheck::is_weak("short") && !pwcheck::is_weak("Tr0ub4dor&3") && pwcheck::is_weak("Password1") && pwcheck::is_weak("aaaaaaaaaaaa"));
    assert!(pwcheck::is_weak("alllowercase") && !pwcheck::is_weak("alllowercaseandlong"));
    let logins = [login("a", "password"), login("b", "password"), login("c", "Xk9#mQ2!vL7p"), login("d", "")];
    let mut calls = Vec::new();
    let mut fetch = |prefix: &str| {
        calls.push(prefix.to_string());
        Ok(if prefix == "5BAA6" { "1E4C9B93F3F0682250B6CF8331B7EE68FD8:9545824\r\nAAAA:0".into() } else { "BBBB:0".into() })
    };
    let r = pwcheck::checkup(&logins, &mut fetch);
    assert_eq!(calls.len(), 2, "one range request per distinct prefix");
    assert_eq!(r.checked, 3);
    assert_eq!(r.issues["a"], pwcheck::Issue { leaked: 9545824, reused: 1, weak: true });
    assert!(!r.issues.contains_key("c") && r.error.is_empty());
    let r = pwcheck::checkup(&logins, &mut |_: &str| Err("offline".to_string()));
    assert_eq!(r.error, "couldn't reach the breach database (offline)");
    assert_eq!(r.issues["a"].leaked, 0);
}

#[test]
fn guard() {
    let flagged = [
        "my password is hunter2", "Password: Tr0ub4dor&3", "my pin is 4821", "the 2fa code is 492013",
        "the wifi password for home is BlueFish99", "my password is: correct horse", "pwd=abc123",
        "use this key sk-ant-api03-abcdefghijklmnopqrstuv", "open https://bob:s3cret@example.com/admin",
    ];
    let fine = [
        "how do I change my password?", "my password is wrong, how do I reset it?", "what is a strong password?",
        "my password is not working", "Password is case sensitive", "summarize this page", "pin this tab",
        "find me a passport photo booth", "is my password safe in Pelagic?", "the pin for the tab is at the top",
    ];
    let missed: Vec<_> = flagged.iter().filter(|t| pwguard::check(t).is_none()).collect();
    assert!(missed.is_empty(), "not caught: {missed:?}");
    let wrong: Vec<_> = fine.iter().filter_map(|t| pwguard::check(t).map(|w| (t, w))).collect();
    assert!(wrong.is_empty(), "wrongly caught: {wrong:?}");
    let why = pwguard::check("my password is hunter2").unwrap();
    assert!(!why.contains("hunter2") && why.contains("h•"), "{why}");
    assert_eq!(why, "it looks like it contains a password (password: h••••••)");
    assert_eq!(pwguard::check("pin: 4821").unwrap(), "it looks like it contains a PIN (PIN: 4•••)");
}
