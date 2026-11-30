//! Stops a message to the AI that looks like it has a password in it ("my password is …", "pin: 1234", an API
//! key). Port of atlasbrowser/pwguard.py. It only looks at the text typed, on this computer.

use std::sync::LazyLock;

use regex::Regex;

const WORDS: &str = r"pass(?:word|wd|phrase|code)?|pwd|pin(?:\s*(?:code|number))?|(?:2fa|mfa|otp|one[\s-]?time|verification|security|login|auth(?:entication)?)\s*code|otp|api[\s_-]?key|secret(?:\s*key)?|access\s*token|(?:auth|bearer)\s*token|recovery\s*(?:code|key|phrase)|seed\s*phrase|login\s*details|credentials";

static PHRASE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i)\b(?P<what>{WORDS})\b(?:\s+(?:for|on|to)\s+[\w.@-]+)?\s*(?P<sep>(?:is|was|would\s+be|will\s+be|should\s+be)\s*[:=]?|=|:|-)\s*["'`“‘]?(?P<value>[^\s"'`”’]{{3,}})"#
    ))
    .unwrap()
});

static KEYS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:sk-(?:ant-)?[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{30,}|xox[abpr]-[A-Za-z0-9-]{10,}|glpat-[A-Za-z0-9_-]{16,})",
    )
    .unwrap()
});

/// user:password@ in a link
static URL_LOGIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b[a-z][a-z0-9+.-]*://[^\s/:@]+:[^\s/@]+@").unwrap());

static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

/// Values that follow "password is" in ordinary questions ("my password is wrong").
const NOT_VALUES: &[&str] = &[
    "a", "an", "the", "my", "your", "not", "too", "very", "so", "now", "still", "also", "just", "being", "been", "no",
    "wrong", "incorrect", "correct", "right", "invalid", "expired", "weak", "strong", "secure", "safe", "unsafe",
    "short", "long", "same", "different", "required", "needed", "missing", "forgotten", "lost", "changed", "reset",
    "saved", "stored", "hidden", "shown", "visible", "empty", "blank", "set", "ok", "okay", "fine", "good", "bad",
    "case", "sensitive", "there", "here", "what", "which", "how", "why", "when", "where", "that", "this", "it",
    "stolen", "leaked", "compromised", "breached", "working", "accepted", "rejected", "locked", "manager",
    "generator", "field", "box", "page", "screen", "prompt", "and", "or", "but", "if", "for", "on", "in", "of",
    "to", "with", "you", "me", "i", "we", "they", "should", "would", "could", "can", "will", "must", "need",
];

fn mask(value: &str) -> String {
    let n = value.chars().count();
    let first: String = value.chars().take(1).collect();
    first + &"•".repeat(n.saturating_sub(1).clamp(3, 8))
}

/// A short reason, with the value hidden, when `text` looks like it contains a password; None otherwise.
pub fn check(text: &str) -> Option<String> {
    for m in PHRASE.captures_iter(text) {
        let value = m["value"].trim_end_matches(['.', ',', ';', '!', '?', ')']);
        let sep = &m["sep"];
        // after "is" an ordinary word means a question ("my password is wrong"); after ":" or "=" it's the value
        let after_colon = sep.ends_with(':') || sep.ends_with('=');
        if value.chars().count() < 3 || (!after_colon && NOT_VALUES.contains(&value.to_lowercase().as_str())) {
            continue;
        }
        let what = SPACES.replace_all(&m["what"].to_lowercase(), " ").into_owned();
        let what = match what.as_str() {
            "pass" | "passwd" | "pwd" => "password".to_string(),
            "pin" | "pin code" | "pin number" => "PIN".to_string(),
            "otp" => "one-time code".to_string(),
            _ => what,
        };
        return Some(format!("it looks like it contains a {what} ({what}: {})", mask(value)));
    }
    if let Some(m) = KEYS.find(text) {
        return Some(format!("it looks like it contains an API key or token ({})", mask(m.as_str())));
    }
    if URL_LOGIN.is_match(text) {
        return Some("it has a link with a username and password in it".into());
    }
    None
}
