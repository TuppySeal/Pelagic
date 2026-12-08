//! AI provider registry and clients (port of `providers.py`).
//!
//! Three wire formats cover everything: OpenAI-compatible chat/completions (the large majority of vendors and
//! local servers), Anthropic Messages, and Google Gemini generateContent. Everything is synchronous; call it from
//! worker threads.

use std::collections::HashMap;
use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::Message;
use crate::context::{Settings, py_str};
use crate::pricing::truthy;
use crate::usage::{CallUsage, Meter};

pub const USER_AGENT: &str = "Pelagic/1.0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError(pub String);

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProviderError {}

fn err<T>(msg: impl Into<String>) -> Result<T, ProviderError> {
    Err(ProviderError(msg.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    OpenAI,
    Anthropic,
    Gemini,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::OpenAI => "openai",
            Kind::Anthropic => "anthropic",
            Kind::Gemini => "gemini",
        }
    }

    /// Unknown kinds use the OpenAI-compatible format, as the Python client does.
    pub fn parse(s: &str) -> Kind {
        match s {
            "anthropic" => Kind::Anthropic,
            "gemini" => Kind::Gemini,
            _ => Kind::OpenAI,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub base_url: String,
    pub model: String,
    /// Environment variables that may hold the key.
    pub env: Vec<String>,
    pub needs_key: bool,
    pub custom: bool,
    pub vision: bool,
    pub token_saver: bool,
    /// Custom USD rates object for this provider:model, or `{"unavailable": true}` when billing is unknown.
    pub rates: Option<Value>,
}

impl Provider {
    pub fn new(id: &str, name: &str, kind: Kind, base_url: &str, model: &str) -> Provider {
        Provider { id: id.into(), name: name.into(), kind, base_url: base_url.into(), model: model.into(), env: vec![],
                   needs_key: true, custom: false, vision: true, token_saver: true, rates: None }
    }
}

fn p(id: &str, name: &str, base: &str, model: &str, env: &[&str], kind: Kind, needs_key: bool) -> Provider {
    Provider { env: env.iter().map(|s| s.to_string()).collect(), needs_key, ..Provider::new(id, name, kind, base, model) }
}

use Kind::{Anthropic as AN, Gemini as GE, OpenAI as OA};

pub static PRESETS: LazyLock<Vec<Provider>> = LazyLock::new(|| {
    vec![
        p("gemini", "Google Gemini", "https://generativelanguage.googleapis.com/v1beta", "gemini-3.8-flash",
          &["GEMINI_API_KEY", "GOOGLE_API_KEY"], GE, true),
        p("anthropic", "Anthropic Claude", "https://api.anthropic.com", "claude-sonnet-5-5", &["ANTHROPIC_API_KEY"], AN,
          true),
        p("openai", "OpenAI", "https://api.openai.com/v1", "gpt-4o-mini", &["OPENAI_API_KEY"], OA, true),
        p("openrouter", "OpenRouter (hundreds of models)", "https://openrouter.ai/api/v1", "openai/gpt-4o-mini",
          &["OPENROUTER_API_KEY"], OA, true),
        p("groq", "Groq", "https://api.groq.com/openai/v1", "llama-3.3-70b-versatile", &["GROQ_API_KEY"], OA, true),
        p("mistral", "Mistral AI", "https://api.mistral.ai/v1", "mistral-small-latest", &["MISTRAL_API_KEY"], OA, true),
        p("deepseek", "DeepSeek", "https://api.deepseek.com/v1", "deepseek-chat", &["DEEPSEEK_API_KEY"], OA, true),
        p("xai", "xAI Grok", "https://api.x.ai/v1", "grok-3-mini", &["XAI_API_KEY"], OA, true),
        p("together", "Together AI", "https://api.together.xyz/v1", "meta-llama/Llama-3.3-70B-Instruct-Turbo",
          &["TOGETHER_API_KEY"], OA, true),
        p("fireworks", "Fireworks AI", "https://api.fireworks.ai/inference/v1",
          "accounts/fireworks/models/llama-v3p3-70b-instruct", &["FIREWORKS_API_KEY"], OA, true),
        p("cerebras", "Cerebras", "https://api.cerebras.ai/v1", "llama-3.3-70b", &["CEREBRAS_API_KEY"], OA, true),
        p("sambanova", "SambaNova", "https://api.sambanova.ai/v1", "Meta-Llama-3.3-70B-Instruct",
          &["SAMBANOVA_API_KEY"], OA, true),
        p("nvidia", "NVIDIA NIM", "https://integrate.api.nvidia.com/v1", "meta/llama-3.3-70b-instruct",
          &["NVIDIA_API_KEY"], OA, true),
        p("perplexity", "Perplexity", "https://api.perplexity.ai", "sonar", &["PERPLEXITY_API_KEY"], OA, true),
        p("cohere", "Cohere", "https://api.cohere.ai/compatibility/v1", "command-r-plus", &["COHERE_API_KEY"], OA, true),
        p("huggingface", "Hugging Face Router", "https://router.huggingface.co/v1", "meta-llama/Llama-3.3-70B-Instruct",
          &["HF_TOKEN", "HUGGINGFACE_API_KEY"], OA, true),
        p("github", "GitHub Models", "https://models.github.ai/inference", "openai/gpt-4o-mini", &["GITHUB_TOKEN"], OA,
          true),
        p("hyperbolic", "Hyperbolic", "https://api.hyperbolic.xyz/v1", "meta-llama/Llama-3.3-70B-Instruct",
          &["HYPERBOLIC_API_KEY"], OA, true),
        p("nebius", "Nebius AI Studio", "https://api.studio.nebius.com/v1", "meta-llama/Llama-3.3-70B-Instruct",
          &["NEBIUS_API_KEY"], OA, true),
        p("siliconflow", "SiliconFlow", "https://api.siliconflow.com/v1", "Qwen/Qwen2.5-72B-Instruct",
          &["SILICONFLOW_API_KEY"], OA, true),
        p("novita", "Novita AI", "https://api.novita.ai/v3/openai", "meta-llama/llama-3.3-70b-instruct",
          &["NOVITA_API_KEY"], OA, true),
        p("moonshot", "Moonshot (Kimi)", "https://api.moonshot.ai/v1", "kimi-latest", &["MOONSHOT_API_KEY"], OA, true),
        p("zhipu", "Zhipu GLM", "https://open.bigmodel.cn/api/paas/v4", "glm-4-flash", &["ZHIPUAI_API_KEY"], OA, true),
        p("dashscope", "Alibaba Qwen (DashScope)", "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
          "qwen-plus", &["DASHSCOPE_API_KEY"], OA, true),
        p("ollama", "Ollama (local)", "http://localhost:11434/v1", "llama3.2", &[], OA, false),
        p("lmstudio", "LM Studio (local)", "http://localhost:1234/v1", "local-model", &[], OA, false),
    ]
});

// ---------------------------------------------------------------- configuration (plain data)

/// A user override of a preset's model or base URL (empty = keep the preset's).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderOverride {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
}

fn default_kind() -> String {
    "openai".into()
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomProvider {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    #[serde(default = "yes")]
    pub needs_key: bool,
}

/// The settings `all_providers` reads: "overrides", "custom", "token_saver" and "price_overrides".
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderConfig {
    pub overrides: HashMap<String, ProviderOverride>,
    pub custom: Vec<CustomProvider>,
    pub token_saver: bool,
    /// "provider_id:model" -> rates object (`{"input": .., "output": .., "cache_input": ..}`).
    pub price_overrides: HashMap<String, Value>,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        ProviderConfig { overrides: HashMap::new(), custom: vec![], token_saver: true, price_overrides: HashMap::new() }
    }
}

impl ProviderConfig {
    /// Read the configuration from the app's settings JSON, skipping malformed entries.
    pub fn from_settings(store: &dyn Settings) -> ProviderConfig {
        let mut cfg = ProviderConfig::default();
        if let Some(Value::Object(o)) = store.get("overrides") {
            for (k, v) in o {
                if let Ok(ov) = serde_json::from_value::<ProviderOverride>(v) {
                    cfg.overrides.insert(k, ov);
                }
            }
        }
        if let Some(Value::Array(items)) = store.get("custom") {
            cfg.custom = items.into_iter().filter_map(|c| serde_json::from_value(c).ok()).collect();
        }
        cfg.token_saver = store.get("token_saver") != Some(Value::Bool(false));
        if let Some(Value::Object(o)) = store.get("price_overrides") {
            cfg.price_overrides = o.into_iter().collect();
        }
        cfg
    }
}

/// Lowercased host of a URL (Python `urlparse(url).hostname`).
pub(crate) fn hostname(url: &str) -> Option<String> {
    let rest = &url[url.find("//")? + 2..];
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = auth.rsplit('@').next().unwrap_or("");
    let host = if let Some(h) = host.strip_prefix('[') {
        h.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Presets with user overrides applied, followed by custom providers.
pub fn all_providers(cfg: &ProviderConfig) -> Vec<Provider> {
    let mut out: Vec<Provider> = PRESETS
        .iter()
        .map(|preset| {
            let mut p = preset.clone();
            if let Some(ov) = cfg.overrides.get(&p.id) {
                if let Some(m) = ov.model.as_ref().filter(|m| !m.is_empty()) {
                    p.model = m.clone();
                }
                if let Some(b) = ov.base_url.as_ref().filter(|b| !b.is_empty()) {
                    p.base_url = b.clone();
                }
            }
            p
        })
        .collect();
    for c in &cfg.custom {
        let mut p = Provider::new(&c.id, c.name.as_deref().unwrap_or(&c.id), Kind::parse(&c.kind), &c.base_url,
                                  &c.model);
        p.needs_key = c.needs_key;
        p.custom = true;
        out.push(p);
    }
    for p in &mut out {
        p.token_saver = cfg.token_saver;
        p.rates = cfg.price_overrides.get(&format!("{}:{}", p.id, p.model)).cloned();
        let host = hostname(&p.base_url);
        let direct = match p.id.as_str() {
            "openai" => Some("api.openai.com"),
            "anthropic" => Some("api.anthropic.com"),
            "gemini" => Some("generativelanguage.googleapis.com"),
            _ => None,
        };
        let moved = match direct {
            Some(d) => host.as_deref() != Some(d),
            None => matches!(p.id.as_str(), "ollama" | "lmstudio")
                && !matches!(host.as_deref(), Some("localhost" | "127.0.0.1" | "::1")),
        };
        if p.rates.is_none() && moved {
            p.rates = Some(json!({"unavailable": true})); // A different endpoint may have different billing.
        }
    }
    out
}

pub fn find_provider(cfg: &ProviderConfig, id: &str) -> Option<Provider> {
    all_providers(cfg).into_iter().find(|p| p.id == id)
}

/// The explicit (saved) key if any, else the first non-empty environment variable listed for the provider.
pub fn resolve_key(explicit: Option<&str>, p: &Provider) -> String {
    if let Some(k) = explicit.filter(|k| !k.is_empty()) {
        return k.to_string();
    }
    p.env.iter().filter_map(|v| std::env::var(v).ok()).find(|v| !v.is_empty()).unwrap_or_default()
}

pub fn is_configured(explicit: Option<&str>, p: &Provider) -> bool {
    !resolve_key(explicit, p).is_empty() || !p.needs_key
}

// ---------------------------------------------------------------- HTTP

const RETRY_STATUS: [u16; 9] = [408, 409, 425, 429, 500, 502, 503, 504, 529];

fn backoff(attempt: u32) -> Duration {
    Duration::from_secs_f64(1.5 * 2f64.powi(attempt as i32))
}

/// GET when `body` is None, else POST JSON. Retries listed statuses (honouring Retry-After, capped at 20 s) and,
/// for GETs only, network errors.
fn http(url: &str, headers: &[(&str, String)], body: Option<&Value>, timeout: Duration, retries: u32)
        -> Result<Value, ProviderError> {
    let data = body.map(|b| serde_json::to_vec(b).unwrap_or_default());
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .user_agent(USER_AGENT)
        .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .build()
        .into();
    let mut last = String::new();
    for attempt in 0..=retries {
        let result = match &data {
            Some(d) => {
                let mut req = agent.post(url).header("Content-Type", "application/json");
                for (k, v) in headers {
                    req = req.header(*k, v.as_str());
                }
                req.send(&d[..])
            }
            None => {
                let mut req = agent.get(url).header("Content-Type", "application/json");
                for (k, v) in headers {
                    req = req.header(*k, v.as_str());
                }
                req.call()
            }
        };
        let mut resp = match result {
            Ok(r) => r,
            Err(e) => {
                last = format!("Network error: {e}");
                if data.is_some() {
                    return err(last + " (not retried: the server may already have processed this paid request)");
                }
                if attempt < retries {
                    std::thread::sleep(backoff(attempt));
                    continue;
                }
                return err(last);
            }
        };
        let status = resp.status().as_u16();
        let retry_after = resp.headers().get("Retry-After").and_then(|v| v.to_str().ok()).map(str::to_string);
        let raw = match resp.body_mut().with_config().limit(64 * 1024 * 1024).read_to_vec() {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) if status < 400 => return err(format!("Network error: {e}")),
            Err(_) => String::new(),
        };
        if status >= 400 {
            last = format!("HTTP {status}: {}", extract_error(&raw));
            if RETRY_STATUS.contains(&status) && attempt < retries {
                let wait = retry_after
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .filter(|f| f.is_finite())
                    .map(|f| Duration::from_secs_f64(f.clamp(0.0, 20.0)))
                    .unwrap_or_else(|| backoff(attempt));
                std::thread::sleep(wait);
                continue;
            }
            if status == 401 || status == 403 {
                last += "  (check the API key)";
            }
            return err(last);
        }
        let text = if raw.trim().is_empty() { "{}" } else { raw.as_str() };
        return serde_json::from_str(text).or_else(|_| err("The server returned a response that is not JSON."));
    }
    err(if last.is_empty() { "Request failed".to_string() } else { last })
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn extract_error(raw: &str) -> String {
    let Ok(data) = serde_json::from_str::<Value>(raw) else {
        let t = cut(raw, 300);
        let t = t.trim();
        return if t.is_empty() { "(empty response)".into() } else { t.into() };
    };
    let e = match &data {
        Value::Object(o) => o.get("error").unwrap_or(&data),
        _ => &data,
    };
    match e {
        Value::Object(o) => {
            let m = o.get("message").filter(|v| truthy(v)).or_else(|| o.get("detail").filter(|v| truthy(v)));
            cut(&m.map(py_str).unwrap_or_else(|| e.to_string()), 400)
        }
        Value::Array(a) if !a.is_empty() => cut(&py_str(&a[0]), 400),
        other => cut(&py_str(other), 400),
    }
}

// ---------------------------------------------------------------- call listeners

/// One request and its raw reply (the AI panel's Raw view).
#[derive(Debug, Clone, Serialize)]
pub struct CallEntry {
    /// Start time, seconds since the Unix epoch.
    pub time: f64,
    pub seconds: f64,
    pub provider: String,
    pub model: String,
    pub system: String,
    pub messages: Vec<Message>,
    pub images: usize,
    pub reply: Option<String>,
    pub error: Option<String>,
}

pub type CallListener = Arc<dyn Fn(&CallEntry) + Send + Sync>;

static CALL_LISTENERS: Mutex<Vec<(u64, CallListener)>> = Mutex::new(Vec::new());
static NEXT_LISTENER: AtomicU64 = AtomicU64::new(1);

/// Register a listener for every request and raw reply. Called on worker threads. Returns an id for removal.
pub fn add_call_listener(f: impl Fn(&CallEntry) + Send + Sync + 'static) -> u64 {
    let id = NEXT_LISTENER.fetch_add(1, Ordering::Relaxed);
    CALL_LISTENERS.lock().unwrap_or_else(|e| e.into_inner()).push((id, Arc::new(f)));
    id
}

pub fn remove_call_listener(id: u64) -> bool {
    let mut l = CALL_LISTENERS.lock().unwrap_or_else(|e| e.into_inner());
    let n = l.len();
    l.retain(|(i, _)| *i != id);
    l.len() != n
}

#[allow(clippy::too_many_arguments)]
fn report(p: &Provider, system: &str, messages: &[Message], images: usize, text: Option<&str>,
          error: Option<&ProviderError>, started: SystemTime, clock: Instant) {
    let listeners: Vec<CallListener> =
        CALL_LISTENERS.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(_, f)| f.clone()).collect();
    if listeners.is_empty() {
        return;
    }
    let entry = CallEntry {
        time: started.duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0),
        seconds: clock.elapsed().as_secs_f64(),
        provider: p.name.clone(),
        model: p.model.clone(),
        system: system.to_string(),
        messages: messages.to_vec(),
        images,
        reply: text.map(str::to_string),
        error: error.map(|e| e.to_string()),
    };
    for f in listeners {
        let _ = catch_unwind(AssertUnwindSafe(|| f(&entry))); // a closed window's listener
    }
}

// ---------------------------------------------------------------- chat

/// Claude models that support Anthropic's automatic hand-off to another model when their safety filter declines.
pub const FALLBACK_MODELS: [&str; 4] = ["claude-fable-5-1", "claude-opus-5-5", "claude-opus-5", "claude-sonnet-5-5"];

/// Everything `chat_with` accepts beyond the provider, key and messages.
pub struct ChatOptions<'a> {
    pub system: &'a str,
    /// Base64 PNGs attached to the last user turn.
    pub images: &'a [String],
    pub timeout: Duration,
    pub max_tokens: u32,
    pub meter: Option<&'a Meter>,
    // The rest only decides what a provider's prompt cache is asked to keep (with Save tokens on); the model reads
    // the same text either way.
    /// The first message that, with everything after it, will be different in the next request.
    pub fresh_from: Option<usize>,
    /// Nothing follows this request.
    pub once: bool,
    /// A random id ([`new_session_id`]) shared by the requests of one task or conversation, so providers that route
    /// by it reach the server that already holds their beginning. "" for none.
    pub session: &'a str,
}

impl Default for ChatOptions<'_> {
    fn default() -> Self {
        ChatOptions { system: "", images: &[], timeout: Duration::from_secs(120), max_tokens: 4096, meter: None,
                      fresh_from: None, once: false, session: "" }
    }
}

/// A random id for one task or conversation (from std's randomly keyed hasher; not a secret).
pub fn new_session_id() -> String {
    let (a, b) = (RandomState::new().hash_one(0u8), RandomState::new().hash_one(1u8));
    format!("pelagic-{a:016x}{b:016x}")
}

/// Chat with the default 120 s timeout and no images.
pub fn chat(p: &Provider, key: &str, messages: &[Message], system: &str, max_tokens: u32, meter: Option<&Meter>)
            -> Result<String, ProviderError> {
    chat_with(p, key, messages, &ChatOptions { system, max_tokens, meter, ..Default::default() })
}

/// Messages are `user`/`assistant` turns; images attach to the last user turn. The meter records provider-reported
/// token usage, or a chars/4 estimate when none is reported.
pub fn chat_with(p: &Provider, key: &str, messages: &[Message], o: &ChatOptions) -> Result<String, ProviderError> {
    if p.base_url.is_empty() {
        return err("No base URL configured for this provider.");
    }
    if p.needs_key && key.is_empty() {
        return err(format!("No API key set for {}. Add one in Settings → AI.", p.name));
    }
    if p.model.trim().is_empty() {
        return err(format!("No model selected for {}.", p.name));
    }
    let (messages, changing, mark) = merge_marked(messages, o.fresh_from);
    let reuse = Reuse { once: o.once, changing, mark, session: o.session };
    let (started, clock) = (SystemTime::now(), Instant::now());
    let result = match p.kind {
        Kind::Anthropic => chat_anthropic(p, key, &messages, o, &reuse),
        Kind::Gemini => chat_gemini(p, key, &messages, o),
        Kind::OpenAI => chat_openai(p, key, &messages, o, &reuse),
    };
    let (text, usage) = match result {
        Ok(r) => r,
        Err(e) => {
            report(p, o.system, &messages, o.images.len(), None, Some(&e), started, clock);
            return Err(e);
        }
    };
    report(p, o.system, &messages, o.images.len(), Some(&text), None, started, clock);
    if let Some(meter) = o.meter {
        match usage {
            None => {
                let sent = o.system.chars().count()
                    + messages.iter().map(|m| m.content.chars().count()).sum::<usize>()
                    + 800 * o.images.len();
                let est = CallUsage { inp: (sent / 4).max(1) as i64, out: (text.chars().count() / 4) as i64,
                                      ..Default::default() };
                meter.add(&p.id, &p.model, &est, true, p.rates.as_ref());
            }
            Some(u) => meter.add(&p.id, &p.model, &u, false, p.rates.as_ref()),
        }
    }
    Ok(text)
}

/// The body [`chat_with`] sends to an OpenAI-compatible or Anthropic service, for tests of services at addresses a
/// test can't stand in for.
#[cfg(test)]
pub(crate) fn request_body(p: &Provider, messages: &[Message], o: &ChatOptions) -> Value {
    let (messages, changing, mark) = merge_marked(messages, o.fresh_from);
    let reuse = Reuse { once: o.once, changing, mark, session: o.session };
    match p.kind {
        Kind::Anthropic => anthropic_body(p, &messages, o, &reuse),
        _ => openai_body(p, &messages, o, &reuse),
    }
}

/// Merge consecutive same-role turns (anything not "assistant" is "user") and make the first turn a user turn.
pub fn merge_roles(messages: &[Message]) -> Vec<Message> {
    merge_marked(messages, None).0
}

/// A place in the merged conversation: (message, bytes of its content).
type Mark = (usize, usize);

/// [`merge_roles`], also finding where the part that comes back next time ends when the messages from `fresh_from` on
/// will be different: (merged, whether the end changes, where the repeated part ends if anything but the system
/// prompt is repeated).
fn merge_marked(messages: &[Message], fresh_from: Option<usize>) -> (Vec<Message>, bool, Option<Mark>) {
    let mut out: Vec<Message> = Vec::new();
    let mut start: Option<Mark> = None;
    for (n, m) in messages.iter().enumerate() {
        let role = if m.role == "assistant" { "assistant" } else { "user" };
        let starts = fresh_from == Some(n);
        match out.last_mut() {
            Some(last) if last.role == role => {
                if starts {
                    start = Some((out.len() - 1, out[out.len() - 1].content.len()));
                }
                let last = out.last_mut().expect("just matched");
                last.content.push_str("\n\n");
                last.content.push_str(&m.content);
            }
            _ => {
                if starts {
                    start = Some((out.len(), 0));
                }
                out.push(Message { role: role.into(), content: m.content.clone() });
            }
        }
    }
    if out.first().is_some_and(|m| m.role != "user") {
        out.insert(0, Message { role: "user".into(), content: "(start)".into() });
        start = start.map(|(i, at)| (i + 1, at));
    }
    let mark = match start {
        Some((i, at)) if at > 0 => Some((i, at)),
        Some((i, _)) if i > 0 => Some((i - 1, out[i - 1].content.len())),
        _ => None,
    };
    (out, start.is_some(), mark)
}

/// What of a request will be sent again, for the providers' prompt caches.
struct Reuse<'a> {
    /// Nothing follows.
    once: bool,
    /// The end of the request will differ next time...
    changing: bool,
    /// ...and this is where the repeated part ends.
    mark: Option<Mark>,
    session: &'a str,
}

/// A message cut where its repeated part ends: [repeated] or [repeated, new].
fn pieces(content: &str, at: usize) -> Vec<&str> {
    let rest = content[at..].trim_start_matches('\n');
    if rest.is_empty() { vec![&content[..at]] } else { vec![&content[..at], rest] }
}

/// OpenAI models from GPT-5.6 on charge 1.25x to write their cache and let the request say where to write it.
fn openai_takes_breakpoints(model: &str) -> bool {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^gpt-(\d+)(?:\.(\d+))?").unwrap());
    VERSION.captures(model).is_some_and(|c| {
        let n = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<u64>().ok()).unwrap_or(0);
        (n(1), n(2)) >= (5, 6)
    })
}

fn ephemeral() -> Value {
    json!({"type": "ephemeral"})
}

fn as_int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Bool(b)) => *b as i64,
        _ => 0,
    }
}

fn present(v: Option<&Value>) -> bool {
    v.is_some_and(|v| !v.is_null())
}

fn unexpected(data: &Value) -> ProviderError {
    ProviderError(format!("Unexpected response: {}", cut(&data.to_string(), 300)))
}

type ChatResult = Result<(String, Option<CallUsage>), ProviderError>;

fn openai_body(p: &Provider, messages: &[Message], o: &ChatOptions, reuse: &Reuse) -> Value {
    let host = hostname(&p.base_url);
    let native = host.as_deref() == Some("api.openai.com");
    let router = p.token_saver && host.as_deref() == Some("openrouter.ai");
    // Claude through OpenRouter caches only where it is asked to; so does GPT-5.6+ when part of a request is new
    let claude = router && !reuse.once
        && (p.model.starts_with("anthropic/") || p.model.starts_with("~anthropic/"));
    let gpt = p.token_saver && native && openai_takes_breakpoints(&p.model) && (reuse.once || reuse.changing);
    let note: Option<(&str, Value)> = if claude {
        Some(("cache_control", ephemeral()))
    } else if gpt && !reuse.once {
        Some(("prompt_cache_breakpoint", json!({"mode": "explicit"})))
    } else {
        None
    };
    let whole = |i: usize| (i, messages[i].content.len());
    let mut mark = match &note {
        None => None,
        Some(_) if reuse.changing => reuse.mark,
        // a conversation: all of it comes back with the next question
        Some(_) => (messages.len() > 1).then(|| whole(messages.len() - 1)),
    };
    if gpt && mark.is_some_and(|(i, _)| messages[i].role == "assistant") {
        let end = mark.map_or(0, |(i, _)| i);
        mark = messages[..end].iter().rposition(|m| m.role == "user").map(whole);
    }
    let part = |text: &str, cached: bool| {
        let mut v = json!({"type": "text", "text": text});
        if let (true, Some((field, value))) = (cached, &note) {
            v[*field] = value.clone();
        }
        v
    };

    let mut msgs: Vec<Value> = Vec::new();
    if !o.system.is_empty() {
        let content = if note.is_some() { json!([part(o.system, true)]) } else { json!(o.system) };
        msgs.push(json!({"role": "system", "content": content}));
    }
    for (i, m) in messages.iter().enumerate() {
        let at = mark.filter(|(j, _)| *j == i).map(|(_, at)| at);
        let pictured = !o.images.is_empty() && i == messages.len() - 1 && m.role == "user";
        if at.is_none() && !pictured {
            msgs.push(json!({"role": m.role, "content": m.content}));
            continue;
        }
        let mut parts: Vec<Value> = match at {
            Some(at) => pieces(&m.content, at).into_iter().enumerate().map(|(n, t)| part(t, n == 0)).collect(),
            None => vec![part(&m.content, false)],
        };
        if pictured {
            parts.extend(o.images.iter().map(
                |b| json!({"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{b}")}})));
        }
        msgs.push(json!({"role": m.role, "content": parts}));
    }
    let mut body = json!({"model": p.model, "messages": msgs});
    body[if native { "max_completion_tokens" } else { "max_tokens" }] = json!(o.max_tokens);
    if gpt {
        body["prompt_cache_options"] = json!({"mode": "explicit"}); // cache only at the marks: nothing nobody reads
    }
    if !reuse.session.is_empty() && !reuse.once {
        if p.token_saver && native {
            body["prompt_cache_key"] = json!(reuse.session);
        } else if router {
            body["session_id"] = json!(reuse.session);
        }
    }
    body
}

fn chat_openai(p: &Provider, key: &str, messages: &[Message], o: &ChatOptions, reuse: &Reuse) -> ChatResult {
    let mut headers: Vec<(&str, String)> = Vec::new();
    if !key.is_empty() {
        headers.push(("Authorization", format!("Bearer {key}")));
    }
    if p.id == "openrouter" {
        headers.push(("X-Title", "Pelagic".into()));
    }
    let url = format!("{}/chat/completions", p.base_url.trim_end_matches('/'));
    let body = openai_body(p, messages, o, reuse);
    let data = http(&url, &headers, Some(&body), o.timeout, 3)?;
    let content = data
        .get("choices").and_then(|c| c.get(0)).and_then(|c| c.get("message")).and_then(|m| m.as_object())
        .and_then(|m| m.get("content")).ok_or_else(|| unexpected(&data))?;
    let content = match content {
        Value::Array(parts) => parts.iter().filter_map(|c| c.as_object()).map(|c| text_field(c)).collect(),
        Value::Null => String::new(),
        other => py_str(other),
    };
    let u = data.get("usage").and_then(Value::as_object);
    let usage = u.filter(|u| present(u.get("prompt_tokens"))).map(|u| {
        let detail = |k: &str| as_int(u.get("prompt_tokens_details").and_then(|d| d.get(k)));
        let (inp, cached) = (as_int(u.get("prompt_tokens")), detail("cached_tokens"));
        CallUsage {
            inp,
            out: as_int(u.get("completion_tokens")),
            cached_in: cached,
            cache_write: detail("cache_write_tokens").min(inp - cached).max(0),
            reported_cost: u.get("cost").filter(|v| !v.is_null()).cloned(),
            ..Default::default()
        }
    });
    Ok((strip_think(&content), usage))
}

fn text_field(o: &Map<String, Value>) -> String {
    o.get("text").map(py_str).unwrap_or_default()
}

fn anthropic_body(p: &Provider, messages: &[Message], o: &ChatOptions, reuse: &Reuse) -> Value {
    let direct = hostname(&p.base_url).as_deref() == Some("api.anthropic.com");
    let caching = p.token_saver && direct && !reuse.once;
    let mark = reuse.mark.filter(|_| caching);
    let mut msgs: Vec<Value> = Vec::new();
    for (i, m) in messages.iter().enumerate() {
        let at = mark.filter(|(j, _)| *j == i).map(|(_, at)| at);
        let pictured = !o.images.is_empty() && i == messages.len() - 1 && m.role == "user";
        if at.is_none() && !pictured {
            msgs.push(json!({"role": m.role, "content": m.content}));
            continue;
        }
        let texts = at.map_or_else(|| vec![m.content.as_str()], |at| pieces(&m.content, at));
        let mut parts: Vec<Value> = texts.iter().map(|t| json!({"type": "text", "text": t})).collect();
        if at.is_some() {
            parts[0]["cache_control"] = ephemeral();
        }
        if pictured {
            // the picture is new every time, so it goes after anything that is cached
            let first = usize::from(at.is_some() && parts.len() > 1);
            parts.splice(first..first, o.images.iter().map(
                |b| json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": b}})));
        }
        msgs.push(json!({"role": m.role, "content": parts}));
    }
    let mut body = json!({"model": p.model, "max_tokens": o.max_tokens, "messages": msgs});
    if !o.system.is_empty() {
        body["system"] = json!(o.system);
    }
    if caching {
        if !o.system.is_empty() {
            body["system"] = json!([{"type": "text", "text": o.system, "cache_control": ephemeral()}]);
        }
        // A conversation comes back whole, so Anthropic may cache up to its end. Where the end changes (the agent's
        // view of the page) the mark above stops before it: cache writes cost 25% extra and would never be read.
        if !reuse.changing && messages.len() > 1 {
            body["cache_control"] = ephemeral();
        }
    }
    if p.model.starts_with("claude-fable") {
        // thinking is always on for Fable models and counts toward max_tokens; leave room for the answer too
        body["max_tokens"] = json!(o.max_tokens.max(16000));
    }
    body
}

fn chat_anthropic(p: &Provider, key: &str, messages: &[Message], o: &ChatOptions, reuse: &Reuse) -> ChatResult {
    let direct = hostname(&p.base_url).as_deref() == Some("api.anthropic.com");
    let body = anthropic_body(p, messages, o, reuse);
    let base = p.base_url.trim_end_matches('/');
    let url = format!("{base}{}", if base.ends_with("/v1") { "/messages" } else { "/v1/messages" });
    let headers: Vec<(&str, String)> = vec![("x-api-key", key.into()), ("anthropic-version", "2023-06-01".into())];
    let mut use_fallback = FALLBACK_MODELS.contains(&p.model.as_str()) && direct;

    let mut ask = |body: &Value| -> Result<Value, ProviderError> {
        if use_fallback {
            // if this model's safety filter declines, Anthropic answers with a suitable other model instead
            let mut h = headers.clone();
            h.push(("anthropic-beta", "server-side-fallback-2026-07-01".into()));
            let mut b = body.clone();
            b["fallbacks"] = json!("default");
            match http(&url, &h, Some(&b), o.timeout, 3) {
                Ok(v) => return Ok(v),
                Err(e) if !e.0.to_lowercase().contains("fallback") => return Err(e),
                Err(_) => use_fallback = false, // not available for this account: ask without it
            }
        }
        http(&url, &headers, Some(body), o.timeout, 3)
    };
    let text_of = |data: &Value| -> Result<String, ProviderError> {
        let blocks = data.get("content").and_then(Value::as_array).ok_or_else(|| unexpected(data))?;
        let mut s = String::new();
        for b in blocks {
            let b = b.as_object().ok_or_else(|| unexpected(data))?;
            if b.get("type").and_then(Value::as_str) == Some("text") {
                s += &text_field(b);
            }
        }
        Ok(s)
    };

    let mut data = ask(&body)?;
    let mut text = text_of(&data)?;
    let mut stop = data.get("stop_reason").cloned().unwrap_or(Value::Null);
    if text.trim().is_empty() && stop == "end_turn" && data.get("content").is_some_and(truthy) {
        // Newer Claude models think first (hidden, so the thinking block is empty) and occasionally stop there
        // without writing anything. Hand the turn back once and ask for the answer.
        let mut retry = body.clone();
        let mut more = body["messages"].as_array().cloned().unwrap_or_default();
        more.push(json!({"role": "assistant", "content": data["content"]}));
        more.push(json!({"role": "user", "content": "Your last reply had no visible text. Please write your answer now."}));
        retry["messages"] = Value::Array(more);
        let first = data.get("usage").cloned().unwrap_or(json!({}));
        data = ask(&retry)?;
        text = text_of(&data)?;
        if let Some(obj) = data.as_object_mut() {
            let u = obj.entry("usage").or_insert_with(|| json!({}));
            if let Some(u) = u.as_object_mut() {
                for k in ["input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"] {
                    if present(first.get(k)) && present(u.get(k)) {
                        let sum = as_int(u.get(k)) + as_int(first.get(k)); // both requests are billed
                        u.insert(k.into(), json!(sum));
                    }
                }
            }
        }
        stop = data.get("stop_reason").cloned().unwrap_or(Value::Null);
    }
    if stop == "refusal" {
        let d = data.get("stop_details").cloned().unwrap_or(Value::Null);
        let field = |k: &str| d.get(k).filter(|v| truthy(v)).map(py_str);
        let why = field("category").map(|c| format!(" ({c})")).unwrap_or_default();
        let expl = field("explanation").map(|e| format!("{e} ")).unwrap_or_default();
        return err(format!("{} declined to answer: its safety filter stopped this request{why}. {expl}Try \
                            rephrasing, or pick another model (Claude Opus 5.5 or Fable 5.1 automatically hand a \
                            declined request to another model).", p.model));
    }
    if text.trim().is_empty() {
        if stop == "max_tokens" {
            return err(format!("{} used its whole output limit ({} tokens) thinking and didn't get to write an \
                                answer. Ask again, or ask for something shorter.", p.model, body["max_tokens"]));
        }
        return err(format!("{} finished without writing an answer, even when asked again. Send your message again, \
                            or pick another model.", p.model));
    }
    let answered = data.get("model").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| p.model.clone());
    if answered != p.model && !answered.starts_with(&p.model) {
        text += &format!("\n\n_(Answered by {answered}: {} declined this request.)_", p.model);
    }
    let u = data.get("usage").cloned().unwrap_or(Value::Null);
    if !present(u.get("input_tokens")) {
        return Ok((text, None));
    }
    // cached input is billed/counted separately by Anthropic; include it so the total reflects the full prompt
    let cached = as_int(u.get("cache_read_input_tokens"));
    let write = as_int(u.get("cache_creation_input_tokens"));
    Ok((text, Some(CallUsage {
        inp: as_int(u.get("input_tokens")) + cached + write,
        out: as_int(u.get("output_tokens")),
        cached_in: cached,
        cache_write: write,
        cache_write_long: as_int(u.get("cache_creation").and_then(|c| c.get("ephemeral_1h_input_tokens"))),
        reported_cost: None,
    })))
}

static GEMINI_THINKING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(models/)?gemini-[3-9]").unwrap());

fn chat_gemini(p: &Provider, key: &str, messages: &[Message], o: &ChatOptions) -> ChatResult {
    let contents: Vec<Value> = messages
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let mut parts = vec![json!({"text": m.content})];
            if !o.images.is_empty() && i == messages.len() - 1 && m.role == "user" {
                let mut imgs: Vec<Value> =
                    o.images.iter().map(|b| json!({"inline_data": {"mime_type": "image/png", "data": b}})).collect();
                imgs.append(&mut parts);
                parts = imgs;
            }
            json!({"role": if m.role == "assistant" { "model" } else { "user" }, "parts": parts})
        })
        .collect();
    let mut body = json!({"contents": contents, "generationConfig": {"maxOutputTokens": o.max_tokens}});
    if p.token_saver && hostname(&p.base_url).as_deref() == Some("generativelanguage.googleapis.com")
        && GEMINI_THINKING.is_match(&p.model)
    {
        body["generationConfig"]["thinkingConfig"] = json!({"thinkingLevel": "low"});
    }
    if !o.system.is_empty() {
        body["systemInstruction"] = json!({"parts": [{"text": o.system}]});
    }
    let model = p.model.strip_prefix("models/").unwrap_or(&p.model);
    let url = format!("{}/models/{model}:generateContent", p.base_url.trim_end_matches('/'));
    let data = http(&url, &[("x-goog-api-key", key.into())], Some(&body), o.timeout, 3)?;
    let cands = data.get("candidates").and_then(Value::as_array).cloned().unwrap_or_default();
    let Some(c0) = cands.first() else {
        let reason = data.get("promptFeedback").and_then(|f| f.get("blockReason")).map(py_str)
            .unwrap_or_else(|| "no candidates returned".into());
        return err(format!("Gemini returned no answer ({reason})."));
    };
    let parts = c0.get("content").and_then(|c| c.get("parts")).and_then(Value::as_array).cloned().unwrap_or_default();
    let text: String = parts
        .iter()
        .filter_map(Value::as_object)
        .filter(|x| !x.get("thought").is_some_and(truthy))
        .map(text_field)
        .collect();
    let finish = c0.get("finishReason").filter(|v| !v.is_null());
    if text.is_empty() && finish.is_some_and(|f| f != "STOP") {
        return err(format!("Gemini stopped: {}", py_str(finish.unwrap())));
    }
    let u = data.get("usageMetadata").cloned().unwrap_or(Value::Null);
    if !present(u.get("promptTokenCount")) {
        return Ok((text, None));
    }
    let out = as_int(u.get("candidatesTokenCount")) + as_int(u.get("thoughtsTokenCount")); // thinking is billed
    Ok((text, Some(CallUsage { inp: as_int(u.get("promptTokenCount")), out,
                               cached_in: as_int(u.get("cachedContentTokenCount")), ..Default::default() })))
}

/// Reasoning models sometimes inline `<think>…</think>`; hide it from answers and JSON parsing.
pub fn strip_think(text: &str) -> String {
    let mut text = text.to_string();
    while let (Some(a), Some(b)) = (text.find("<think>"), text.find("</think>")) {
        let b = b + "</think>".len();
        if b <= a {
            break;
        }
        text.replace_range(a..b, "");
    }
    text.trim().to_string()
}

// ---------------------------------------------------------------- model choice

static MODEL_GONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)no longer available|not found|does not exist|decommission|deprecat|unknown model|invalid model|not supported|HTTP 404").unwrap()
});
static NOT_CHAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)embed|tts|image|imagen|veo|live|audio|vision-only|aqa|whisper|moderation|guard|rerank|transcribe|realtime|lite|8b|preview|exp|latest").unwrap()
});
static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+(?:\.\d+)?").unwrap());

/// Whether a provider error says the saved model was retired / is unknown.
pub fn is_model_gone(error: &str) -> bool {
    MODEL_GONE.is_match(error)
}

/// Best current chat model from a provider's own list (used when the saved model was retired).
pub fn pick_model(p: &Provider, names: &[String]) -> String {
    let version = |n: &str| -> Vec<f64> {
        let v: Vec<f64> = VERSION.find_iter(n).filter_map(|m| m.as_str().parse().ok()).collect();
        if v.is_empty() { vec![0.0] } else { v }
    };
    let mut pool: Vec<&String> = names.iter().filter(|n| !NOT_CHAT.is_match(n)).collect();
    if pool.is_empty() {
        pool = names.iter().collect();
    }
    if pool.is_empty() {
        return String::new();
    }
    let key = if p.kind != Kind::OpenAI { p.kind.as_str() } else { p.id.as_str() };
    let prefer = match key {
        "gemini" => "flash",
        "anthropic" => "sonnet",
        "openai" => "mini",
        _ => "mini|flash|small|haiku",
    };
    let re = Regex::new(&format!("(?i){prefer}")).unwrap();
    let mut cands: Vec<&String> = pool.iter().copied().filter(|n| re.is_match(n)).collect();
    if cands.is_empty() {
        cands = pool;
    }
    let mut keyed: Vec<(Vec<f64>, &String)> = cands.into_iter().map(|n| (version(n), n)).collect();
    keyed.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    keyed[0].1.clone()
}

// ---------------------------------------------------------------- model listing

pub fn list_models(p: &Provider, key: &str) -> Result<Vec<String>, ProviderError> {
    list_models_timeout(p, key, Duration::from_secs(30))
}

pub fn list_models_timeout(p: &Provider, key: &str, timeout: Duration) -> Result<Vec<String>, ProviderError> {
    if p.needs_key && key.is_empty() {
        return err("Add an API key first.");
    }
    let base = p.base_url.trim_end_matches('/');
    let mut out: Vec<String> = Vec::new();
    match p.kind {
        Kind::Anthropic => {
            let url = format!("{base}{}?limit=1000", if base.ends_with("/v1") { "/models" } else { "/v1/models" });
            let h = [("x-api-key", key.to_string()), ("anthropic-version", "2023-06-01".into())];
            let data = http(&url, &h, None, timeout, 1)?;
            for m in data.get("data").and_then(Value::as_array).into_iter().flatten() {
                out.push(m.get("id").map(py_str).ok_or_else(|| unexpected(&data))?);
            }
        }
        Kind::Gemini => {
            let mut token = String::new();
            for _ in 0..5 {
                let mut url = format!("{base}/models?pageSize=1000");
                if !token.is_empty() {
                    url += &format!("&pageToken={token}");
                }
                let data = http(&url, &[("x-goog-api-key", key.into())], None, timeout, 1)?;
                for m in data.get("models").and_then(Value::as_array).into_iter().flatten() {
                    let methods = m.get("supportedGenerationMethods").and_then(Value::as_array);
                    if methods.is_some_and(|a| a.iter().any(|x| x == "generateContent")) {
                        let name = m.get("name").map(py_str).unwrap_or_default();
                        out.push(name.strip_prefix("models/").unwrap_or(&name).to_string());
                    }
                }
                token = data.get("nextPageToken").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
                if token.is_empty() {
                    break;
                }
            }
        }
        Kind::OpenAI => {
            let mut h: Vec<(&str, String)> = Vec::new();
            if !key.is_empty() {
                h.push(("Authorization", format!("Bearer {key}")));
            }
            let data = http(&format!("{base}/models"), &h, None, timeout, 1)?;
            let items = match &data {
                Value::Array(a) => a.clone(),
                Value::Object(o) => o.get("data").and_then(Value::as_array).cloned().unwrap_or_default(),
                _ => vec![],
            };
            for m in items {
                let id = if m.is_object() { m.get("id").map(py_str).ok_or_else(|| unexpected(&data))? } else { py_str(&m) };
                if !id.is_empty() {
                    out.push(id);
                }
            }
        }
    }
    out.sort();
    Ok(out)
}
