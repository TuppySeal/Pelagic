//! Provider checks from tests/selftest.py, against a local mock HTTP server.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::*;

#[derive(Debug, Clone)]
struct Req {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Value,
}

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

fn resp(status: u16, body: Value) -> Resp {
    Resp { status, headers: vec![], body: body.to_string() }
}

struct Mock {
    base: String,
    reqs: Arc<Mutex<Vec<Req>>>,
}

impl Mock {
    fn reqs(&self) -> Vec<Req> {
        self.reqs.lock().unwrap().clone()
    }
}

fn serve(handler: impl Fn(&Req) -> Resp + Send + Sync + 'static) -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let reqs = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(handler);
    let log = reqs.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (handler, log) = (handler.clone(), log.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let path = parts.next().unwrap_or("").to_string();
                let mut headers = HashMap::new();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                let mut buf = vec![0; len];
                reader.read_exact(&mut buf).unwrap();
                let body = serde_json::from_slice(&buf).unwrap_or(Value::Null);
                let req = Req { method, path, headers, body };
                log.lock().unwrap().push(req.clone());
                let r = handler(&req);
                let mut out = format!("HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                                       Connection: close\r\n", r.status, r.body.len());
                for (k, v) in &r.headers {
                    out += &format!("{k}: {v}\r\n");
                }
                out += "\r\n";
                out += &r.body;
                let _ = stream.write_all(out.as_bytes());
                let _ = stream.flush();
            });
        }
    });
    Mock { base, reqs }
}

/// The AI vendor endpoints of selftest.py's mock server, plus a few extra cases.
fn ai_server() -> Mock {
    let flaky = Arc::new(AtomicUsize::new(0));
    let empty = Arc::new(AtomicUsize::new(0));
    serve(move |r| {
        let path = r.path.as_str();
        if r.method == "GET" {
            return if path.starts_with("/oa/v1/models") {
                resp(200, json!({"data": [{"id": "m-b"}, {"id": "m-a"}]}))
            } else if path.starts_with("/an/v1/models") {
                resp(200, json!({"data": [{"id": "claude-x"}]}))
            } else if path.starts_with("/ge/models") {
                if path.contains("pageToken=p2") {
                    resp(200, json!({"models": [{"name": "models/gem-2", "supportedGenerationMethods": ["generateContent"]}]}))
                } else {
                    resp(200, json!({"models": [
                        {"name": "models/gem-1", "supportedGenerationMethods": ["generateContent"]},
                        {"name": "models/emb", "supportedGenerationMethods": ["embedContent"]}],
                        "nextPageToken": "p2"}))
                }
            } else {
                resp(404, json!({"error": {"message": "nope"}}))
            };
        }
        let b = &r.body;
        if path == "/oa/v1/chat/completions" {
            if r.headers.get("authorization").map(String::as_str) != Some("Bearer test-key") {
                return resp(401, json!({"error": {"message": "Incorrect API key"}}));
            }
            let model = b["model"].as_str().unwrap_or("");
            if model == "flaky" && flaky.fetch_add(1, Ordering::SeqCst) < 1 {
                return resp(429, json!({"error": {"message": "slow down"}}));
            }
            if model == "down" && flaky.fetch_add(1, Ordering::SeqCst) < 1 {
                return Resp { status: 503, headers: vec![("Retry-After".into(), "0".into())],
                              body: json!({"error": {"message": "busy"}}).to_string() };
            }
            if model == "bad" {
                return resp(400, json!({"error": {"message": "bad request"}}));
            }
            if model == "notjson" {
                return Resp { status: 200, headers: vec![], body: "<html>".into() };
            }
            let msgs = b["messages"].as_array().unwrap();
            let mut last = msgs.last().unwrap()["content"].clone();
            if let Value::Array(parts) = &last {
                last = parts.iter().find(|p| p["type"] == "text").unwrap()["text"].clone();
            }
            let system = if msgs[0]["role"] == "system" { msgs[0]["content"].as_str().unwrap() } else { "" };
            let last: String = last.as_str().unwrap().chars().take(60).collect();
            let text = format!("<think>hidden</think>Echo[{model}]: {last}{}",
                               if system.contains("Page text") { " CTX" } else { "" });
            let mut out = json!({"choices": [{"message": {"role": "assistant", "content": text}}]});
            if model != "nousage" {
                out["usage"] = json!({"prompt_tokens": 100, "completion_tokens": 10});
            }
            return resp(200, out);
        }
        if path == "/an/v1/messages" {
            if r.headers.get("x-api-key").map(String::as_str) != Some("test-key")
                || !r.headers.contains_key("anthropic-version")
            {
                return resp(401, json!({"type": "error", "error": {"message": "bad key"}}));
            }
            assert_eq!(b["messages"][0]["role"], "user");
            match b["model"].as_str().unwrap() {
                "empty-then" if empty.fetch_add(1, Ordering::SeqCst) == 0 => {
                    return resp(200, json!({"content": [{"type": "thinking", "thinking": ""}], "stop_reason": "end_turn",
                                            "usage": {"input_tokens": 7, "output_tokens": 3}}));
                }
                "refuser" => {
                    return resp(200, json!({"content": [], "stop_reason": "refusal",
                                            "stop_details": {"category": "cyber", "explanation": "Nope."}}));
                }
                "thinker" => {
                    return resp(200, json!({"content": [{"type": "thinking", "thinking": ""}], "stop_reason": "max_tokens"}));
                }
                _ => {}
            }
            return resp(200, json!({"content": [{"type": "text", "text": "Claude says hi"}],
                                    "usage": {"input_tokens": 50, "output_tokens": 5}}));
        }
        if let Some(rest) = path.strip_prefix("/ge/models/") {
            if r.headers.get("x-goog-api-key").map(String::as_str) != Some("test-key") {
                return resp(403, json!({"error": {"message": "API key not valid"}}));
            }
            let model = rest.strip_suffix(":generateContent").unwrap();
            if model == "old-gem" {
                return resp(404, json!({"error": {"message": "This model is no longer available to new users."}}));
            }
            if model == "blocked" {
                return resp(200, json!({"promptFeedback": {"blockReason": "SAFETY"}}));
            }
            return resp(200, json!({"candidates": [{"content": {"parts": [{"text": "thinking...", "thought": true},
                                                                         {"text": "Gemini says hi"}]},
                                                    "finishReason": "STOP"}],
                                    "usageMetadata": {"promptTokenCount": 40, "candidatesTokenCount": 4,
                                                      "thoughtsTokenCount": 6}}));
        }
        resp(404, json!({"error": {"message": "unknown"}}))
    })
}

fn prov(kind: Kind, base: &str, model: &str, id: &str) -> Provider {
    Provider::new(id, "T", kind, base, model)
}

fn hi() -> Vec<Message> {
    vec![Message::user("hi")]
}

#[test]
fn openai_compatible_chat_and_think_stripping() {
    let s = ai_server();
    let p = prov(Kind::OpenAI, &format!("{}/oa/v1", s.base), "m", "t");
    let out = chat(&p, "test-key", &hi(), "", 4096, None).unwrap();
    assert!(out.contains("Echo[m]: hi"), "{out}");
    assert!(!out.contains("hidden") && !out.contains("<think>"));
    let out = chat(&p, "test-key", &hi(), "Page text: x", 77, None).unwrap();
    assert!(out.ends_with(" CTX"));
    let req = s.reqs().pop().unwrap();
    assert_eq!(req.body["max_tokens"], 77); // not api.openai.com: max_tokens rather than max_completion_tokens
    assert_eq!(req.body["messages"][0], json!({"role": "system", "content": "Page text: x"}));
    assert_eq!(req.headers["user-agent"], "Pelagic/1.0");
}

#[test]
fn openai_images_attach_to_last_user_turn() {
    let s = ai_server();
    let p = prov(Kind::OpenAI, &format!("{}/oa/v1", s.base), "m", "t");
    let imgs = vec!["QUJD".to_string()];
    let msgs = vec![Message::user("a"), Message::assistant("b"), Message::user("look")];
    let out = chat_with(&p, "test-key", &msgs, &ChatOptions { images: &imgs, ..Default::default() }).unwrap();
    assert!(out.contains("Echo[m]: look"));
    let body = &s.reqs()[0].body;
    assert_eq!(body["messages"][2]["content"][1]["image_url"]["url"], "data:image/png;base64,QUJD");
    assert_eq!(body["messages"][0], json!({"role": "user", "content": "a"}));
}

#[test]
fn anthropic_chat_merges_roles() {
    let s = ai_server();
    let p = prov(Kind::Anthropic, &format!("{}/an", s.base), "m", "t");
    let msgs = vec![Message::user("a"), Message::user("b")];
    assert_eq!(chat(&p, "test-key", &msgs, "sys", 4096, None).unwrap(), "Claude says hi");
    let body = &s.reqs()[0].body;
    assert_eq!(body["messages"], json!([{"role": "user", "content": "a\n\nb"}]));
    assert_eq!(body["system"], "sys"); // not api.anthropic.com: no cache_control
    assert!(body.get("cache_control").is_none());
    // base URL ending in /v1 and a leading assistant turn
    let p = prov(Kind::Anthropic, &format!("{}/an/v1/", s.base), "m", "t");
    let imgs = vec!["SU1H".to_string()];
    let msgs = vec![Message::assistant("hello"), Message::user("see")];
    chat_with(&p, "test-key", &msgs, &ChatOptions { images: &imgs, ..Default::default() }).unwrap();
    let body = &s.reqs()[1].body;
    assert_eq!(body["messages"][0], json!({"role": "user", "content": "(start)"}));
    assert_eq!(body["messages"][2]["content"][0]["source"]["data"], "SU1H");
    assert_eq!(body["messages"][2]["content"][1], json!({"type": "text", "text": "see"}));
}

#[test]
fn anthropic_empty_answer_retried_and_failures_explained() {
    let s = ai_server();
    let base = format!("{}/an", s.base);
    let meter = Meter::new();
    let out = chat(&prov(Kind::Anthropic, &base, "empty-then", "t"), "test-key", &hi(), "", 4096, Some(&meter)).unwrap();
    assert_eq!(out, "Claude says hi");
    assert_eq!((meter.inp(), meter.out(), meter.calls()), (57, 8, 1)); // both requests are billed
    let retry = &s.reqs()[1].body["messages"];
    assert_eq!(retry[1]["role"], "assistant");
    assert!(retry[2]["content"].as_str().unwrap().contains("no visible text"));

    let e = chat(&prov(Kind::Anthropic, &base, "refuser", "t"), "test-key", &hi(), "", 4096, None).unwrap_err();
    assert!(e.0.starts_with("refuser declined to answer: its safety filter stopped this request (cyber). Nope. Try"),
            "{e}");
    let e = chat(&prov(Kind::Anthropic, &base, "thinker", "t"), "test-key", &hi(), "", 100, None).unwrap_err();
    assert!(e.0.contains("whole output limit (100 tokens)"), "{e}");
}

#[test]
fn gemini_chat() {
    let s = ai_server();
    let p = prov(Kind::Gemini, &format!("{}/ge", s.base), "models/m", "t");
    assert_eq!(chat(&p, "test-key", &[Message::user("x")], "s", 4096, None).unwrap(), "Gemini says hi");
    let req = &s.reqs()[0];
    assert_eq!(req.path, "/ge/models/m:generateContent");
    assert_eq!(req.body["systemInstruction"], json!({"parts": [{"text": "s"}]}));
    assert_eq!(req.body["generationConfig"], json!({"maxOutputTokens": 4096}));
    let e = chat(&prov(Kind::Gemini, &format!("{}/ge", s.base), "blocked", "t"), "test-key", &hi(), "", 10, None)
        .unwrap_err();
    assert_eq!(e.0, "Gemini returned no answer (SAFETY).");
    let e = chat(&prov(Kind::Gemini, &format!("{}/ge", s.base), "old-gem", "t"), "test-key", &hi(), "", 10, None)
        .unwrap_err();
    assert!(is_model_gone(&e.0), "{e}");
}

#[test]
fn errors_wrong_key_missing_key_and_non_retryable() {
    let s = ai_server();
    let p = prov(Kind::OpenAI, &format!("{}/oa/v1", s.base), "m", "t");
    let e = chat(&p, "wrong", &hi(), "", 4096, None).unwrap_err();
    assert_eq!(e.0, "HTTP 401: Incorrect API key  (check the API key)");
    let e = chat(&p, "", &hi(), "", 4096, None).unwrap_err();
    assert!(e.0.contains("API key"));
    let g = prov(Kind::Gemini, &format!("{}/ge", s.base), "m", "t");
    assert!(chat(&g, "nope", &hi(), "", 4096, None).unwrap_err().0.contains("check the API key"));
    let before = s.reqs().len();
    let e = chat(&prov(Kind::OpenAI, &p.base_url, "bad", "t"), "test-key", &hi(), "", 1, None).unwrap_err();
    assert_eq!(e.0, "HTTP 400: bad request");
    assert_eq!(s.reqs().len(), before + 1, "400 is not retried");
    let e = chat(&prov(Kind::OpenAI, &p.base_url, "notjson", "t"), "test-key", &hi(), "", 1, None).unwrap_err();
    assert_eq!(e.0, "The server returned a response that is not JSON.");
    let mut nomodel = p.clone();
    nomodel.model = " ".into();
    assert_eq!(chat(&nomodel, "k", &hi(), "", 1, None).unwrap_err().0, "No model selected for T.");
    let mut local = p.clone();
    local.needs_key = false;
    local.base_url = String::new();
    assert_eq!(chat(&local, "", &hi(), "", 1, None).unwrap_err().0, "No base URL configured for this provider.");
}

#[test]
fn network_error_on_post_is_not_retried() {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(); // closed again at once
    let p = prov(Kind::OpenAI, &format!("http://127.0.0.1:{port}/v1"), "m", "t");
    let t0 = Instant::now();
    let e = chat(&p, "k", &hi(), "", 1, None).unwrap_err();
    assert!(e.0.starts_with("Network error:") && e.0.contains("not retried"), "{e}");
    assert!(t0.elapsed() < Duration::from_secs(5));
}

#[test]
fn flaky_429_and_5xx_are_retried() {
    let s = ai_server();
    let t0 = Instant::now();
    let out = chat(&prov(Kind::OpenAI, &format!("{}/oa/v1", s.base), "flaky", "t"), "test-key", &hi(), "", 10, None)
        .unwrap();
    assert!(out.contains("Echo[flaky]") && t0.elapsed() < Duration::from_secs(10));
    assert_eq!(s.reqs().len(), 2);
    let s = ai_server();
    let t0 = Instant::now();
    let out = chat(&prov(Kind::OpenAI, &format!("{}/oa/v1", s.base), "down", "t"), "test-key", &hi(), "", 10, None)
        .unwrap();
    assert!(out.contains("Echo[down]") && t0.elapsed() < Duration::from_secs(1), "Retry-After: 0 honoured");
}

#[test]
fn usage_metering_all_vendors_and_estimate() {
    let s = ai_server();
    let session = Arc::new(Meter::new());
    let task = Meter::with_parent(session.clone());
    for (kind, base, id) in [(Kind::OpenAI, "/oa/v1", "openai"), (Kind::Anthropic, "/an", "anthropic"),
                             (Kind::Gemini, "/ge", "gemini")] {
        chat(&prov(kind, &format!("{}{base}", s.base), "m", id), "test-key", &hi(), "", 4096, Some(&task)).unwrap();
    }
    assert_eq!((task.inp(), task.out(), task.calls()), (190, 25, 3));
    assert_eq!(session.total(), task.total());
    assert!(!task.estimated());
    assert_eq!(task.cost_usd(), None); // model "m" has no known price
    let est = Meter::new();
    chat(&prov(Kind::OpenAI, &format!("{}/oa/v1", s.base), "nousage", "t"), "test-key", &[Message::user("x".repeat(400))],
         "", 4096, Some(&est)).unwrap();
    assert!(est.estimated() && est.inp() >= 100 && est.summary().contains('~'), "{}", est.summary());
}

#[test]
fn call_listeners_see_requests_and_errors() {
    let s = ai_server();
    let seen: Arc<Mutex<Vec<CallEntry>>> = Arc::new(Mutex::new(vec![]));
    let sink = seen.clone();
    let id = add_call_listener(move |e| {
        if e.provider == "Listened" {
            sink.lock().unwrap().push(e.clone());
        }
    });
    let panicky = add_call_listener(|_| panic!("closed window"));
    let mut p = prov(Kind::OpenAI, &format!("{}/oa/v1", s.base), "m", "t");
    p.name = "Listened".into();
    chat(&p, "test-key", &hi(), "sys", 10, None).unwrap();
    let _ = chat(&p, "wrong", &hi(), "", 10, None);
    assert!(remove_call_listener(id) && remove_call_listener(panicky));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].reply.as_deref(), Some("Echo[m]: hi"));
    assert_eq!((seen[0].system.as_str(), seen[0].messages.len(), seen[0].images), ("sys", 1, 0));
    assert!(seen[1].reply.is_none() && seen[1].error.as_deref().unwrap().contains("401"));
}

#[test]
fn model_listing() {
    let s = ai_server();
    assert_eq!(list_models(&prov(Kind::OpenAI, &format!("{}/oa/v1", s.base), "m", "t"), "test-key").unwrap(),
               ["m-a", "m-b"]);
    assert_eq!(list_models(&prov(Kind::Anthropic, &format!("{}/an", s.base), "m", "t"), "test-key").unwrap(),
               ["claude-x"]);
    assert_eq!(list_models(&prov(Kind::Gemini, &format!("{}/ge", s.base), "m", "t"), "test-key").unwrap(),
               ["gem-1", "gem-2"]);
    assert_eq!(list_models(&prov(Kind::OpenAI, "http://x", "m", "t"), "").unwrap_err().0, "Add an API key first.");
}

#[test]
fn pick_model_prefers_newest_flash() {
    let names: Vec<String> = ["gemini-2.5-flash", "gemini-3.8-flash", "gemini-3.8-flash-lite", "gemini-3.9-pro-preview",
                              "text-embedding"].iter().map(|s| s.to_string()).collect();
    assert_eq!(pick_model(&Provider::new("g", "G", Kind::Gemini, "", ""), &names), "gemini-3.8-flash");
    let names: Vec<String> = ["gpt-4o", "gpt-4.1-mini", "gpt-4o-mini"].iter().map(|s| s.to_string()).collect();
    assert_eq!(pick_model(&Provider::new("openai", "O", Kind::OpenAI, "", ""), &names), "gpt-4.1-mini");
    assert_eq!(pick_model(&Provider::new("x", "X", Kind::OpenAI, "", ""), &[]), "");
}

#[test]
fn think_and_roles_helpers() {
    assert_eq!(strip_think(" <think>a</think> x <think>b</think>y "), "x y");
    assert_eq!(strip_think("</think> keep <think>"), "</think> keep <think>");
    let merged = merge_roles(&[Message { role: "system".into(), content: "s".into() }, Message::user("u"),
                               Message::assistant("a")]);
    assert_eq!(merged, vec![Message::user("s\n\nu"), Message::assistant("a")]);
}

#[test]
fn registry_overrides_custom_and_keys() {
    assert!(PRESETS.len() >= 25);
    let mut ids: Vec<_> = PRESETS.iter().map(|p| p.id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), PRESETS.len());
    let gem = &PRESETS[0];
    assert_eq!((gem.kind, gem.env.len(), gem.needs_key), (Kind::Gemini, 2, true));
    assert!(!PRESETS.iter().find(|p| p.id == "ollama").unwrap().needs_key);

    let settings = json!({
        "overrides": {"openai": {"model": "gpt-4.1", "base_url": ""}, "anthropic": {"base_url": "https://proxy.example/x"}},
        "custom": [{"id": "mine", "base_url": "http://127.0.0.1:9/v1", "kind": "anthropic", "needs_key": false},
                   {"name": "no id"}],
        "token_saver": false,
        "price_overrides": {"mine:": {"input": 1, "output": 2}},
    });
    let cfg = ProviderConfig::from_settings(&settings);
    let all = all_providers(&cfg);
    assert_eq!(all.len(), PRESETS.len() + 1);
    let openai = find_provider(&cfg, "openai").unwrap();
    assert_eq!((openai.model.as_str(), openai.base_url.as_str()), ("gpt-4.1", "https://api.openai.com/v1"));
    assert!(openai.rates.is_none() && !openai.token_saver);
    assert_eq!(find_provider(&cfg, "anthropic").unwrap().rates, Some(json!({"unavailable": true})));
    let mine = find_provider(&cfg, "mine").unwrap();
    assert_eq!((mine.name.as_str(), mine.kind, mine.custom, mine.needs_key), ("mine", Kind::Anthropic, true, false));
    assert_eq!(mine.rates, Some(json!({"input": 1, "output": 2})));
    assert!(find_provider(&cfg, "nope").is_none());
    let moved = ProviderConfig::from_settings(&json!({"overrides": {"ollama": {"base_url": "http://box:11434/v1"}}}));
    assert_eq!(find_provider(&moved, "ollama").unwrap().rates, Some(json!({"unavailable": true})));
    assert!(find_provider(&ProviderConfig::default(), "ollama").unwrap().rates.is_none());

    let mut p = Provider::new("envtest", "E", Kind::OpenAI, "http://x", "m");
    p.env = vec!["PELAGIC_AI_TEST_UNSET_VAR".into(), "PATH".into()];
    assert_eq!(resolve_key(Some("explicit"), &p), "explicit");
    assert_eq!(resolve_key(None, &p), std::env::var("PATH").unwrap());
    p.env = vec!["PELAGIC_AI_TEST_UNSET_VAR".into()];
    assert_eq!(resolve_key(Some(""), &p), "");
    assert!(!is_configured(None, &p));
    p.needs_key = false;
    assert!(is_configured(None, &p));
}

// ------------------------------------------------------------ token_cache_test.py: what providers are asked to cache
fn agent_shape() -> Vec<Message> {
    vec![Message::user("TASK: find it"), Message::assistant(r#"{"action":"back"}"#), Message::user("RESULT: Went back."),
         Message::user("CURRENT PAGE\n[1] <a> \"Next\"")]
}

fn conversation() -> Vec<Message> {
    vec![Message::user("q1"), Message::assistant("a1"), Message::user("q2")]
}

fn body_of(p: &Provider, messages: &[Message], o: ChatOptions) -> Value {
    crate::providers::request_body(p, messages, &ChatOptions { system: "INSTRUCTIONS", ..o })
}

fn count(body: &Value, word: &str) -> usize {
    body.to_string().matches(word).count()
}

#[test]
fn claude_caches_the_history_but_not_the_page_that_changes() {
    let p = prov(Kind::Anthropic, "https://api.anthropic.com", "claude-sonnet-5-5", "anthropic");
    let ephemeral = json!({"type": "ephemeral"});
    let imgs = vec!["QUJD".to_string()];
    let body = body_of(&p, &agent_shape(),
                       ChatOptions { images: &imgs, fresh_from: Some(3), session: "s1", ..Default::default() });
    assert!(body.get("cache_control").is_none(), "an automatic breakpoint would sit on the changing page");
    assert_eq!(body["system"], json!([{"type": "text", "text": "INSTRUCTIONS", "cache_control": ephemeral}]));
    let last = &body["messages"][2]["content"];
    assert_eq!(last[0], json!({"type": "text", "text": "RESULT: Went back.", "cache_control": ephemeral}));
    assert_eq!(last[1]["type"], "image");
    assert_eq!(last[2], json!({"type": "text", "text": "CURRENT PAGE\n[1] <a> \"Next\""}));
    assert_eq!(count(&body, "cache_control"), 2);
    assert!(body.get("session_id").is_none() && body.get("prompt_cache_key").is_none());
    // nothing of the history comes back: only the instructions are kept
    let body = body_of(&p, &agent_shape(), ChatOptions { fresh_from: Some(0), ..Default::default() });
    assert_eq!(count(&body, "cache_control"), 1);
    assert_eq!(body["system"][0]["cache_control"], ephemeral);
}

#[test]
fn claude_conversation_and_one_off_requests() {
    let p = prov(Kind::Anthropic, "https://api.anthropic.com", "claude-sonnet-5-5", "anthropic");
    let ephemeral = json!({"type": "ephemeral"});
    let body = body_of(&p, &conversation(), ChatOptions::default());
    assert_eq!(body["cache_control"], ephemeral);
    assert_eq!(body["messages"], json!([{"role": "user", "content": "q1"}, {"role": "assistant", "content": "a1"},
                                        {"role": "user", "content": "q2"}]));
    let body = body_of(&p, &conversation()[..1], ChatOptions::default());
    assert!(body.get("cache_control").is_none());
    assert_eq!(body["system"][0]["cache_control"], ephemeral);
    // nothing follows, Save tokens is off, or this isn't Anthropic's own address
    assert_eq!(count(&body_of(&p, &conversation(), ChatOptions { once: true, ..Default::default() }), "cache_control"), 0);
    let mut off = p.clone();
    off.token_saver = false;
    assert_eq!(count(&body_of(&off, &conversation(), ChatOptions::default()), "cache_control"), 0);
    let other = prov(Kind::Anthropic, "http://127.0.0.1:1", "m", "t");
    assert_eq!(count(&body_of(&other, &conversation(), ChatOptions::default()), "cache_control"), 0);
}

#[test]
fn openai_gets_a_cache_key_and_nothing_older_models_do_not_know() {
    let p = prov(Kind::OpenAI, "https://api.openai.com/v1", "gpt-4o-mini", "openai");
    let body = body_of(&p, &agent_shape(), ChatOptions { fresh_from: Some(3), session: "s1", ..Default::default() });
    assert_eq!(body["prompt_cache_key"], "s1");
    assert!(body.get("prompt_cache_options").is_none() && count(&body, "breakpoint") == 0);
    assert_eq!(body["messages"][0], json!({"role": "system", "content": "INSTRUCTIONS"}));
    assert_eq!(body["messages"][3],
               json!({"role": "user", "content": "RESULT: Went back.\n\nCURRENT PAGE\n[1] <a> \"Next\""}));
    let body = body_of(&p, &conversation(), ChatOptions { once: true, session: "s1", ..Default::default() });
    assert!(body.get("prompt_cache_key").is_none());
}

#[test]
fn gpt_5_6_writes_its_cache_only_where_it_will_be_read() {
    let p = prov(Kind::OpenAI, "https://api.openai.com/v1", "gpt-5.6-sol", "openai");
    let mark = json!({"mode": "explicit"});
    let body = body_of(&p, &agent_shape(), ChatOptions { fresh_from: Some(3), ..Default::default() });
    assert_eq!(body["prompt_cache_options"], mark);
    assert_eq!(body["messages"][0]["content"][0]["prompt_cache_breakpoint"], mark);
    let last = &body["messages"][3]["content"];
    assert_eq!(last[0]["prompt_cache_breakpoint"], mark);
    assert!(last[1].get("prompt_cache_breakpoint").is_none());
    // the repeated part ends with the assistant's reply: the mark goes on the user message before it
    let body = body_of(&p, &conversation(), ChatOptions { fresh_from: Some(2), ..Default::default() });
    assert_eq!(body["messages"][1]["content"][0]["prompt_cache_breakpoint"], mark);
    assert_eq!(body["messages"][2], json!({"role": "assistant", "content": "a1"}));
    // a conversation that comes back whole: the service's own placing is right
    let body = body_of(&p, &conversation(), ChatOptions::default());
    assert!(body.get("prompt_cache_options").is_none() && count(&body, "breakpoint") == 0);
    // nothing follows: nothing is written
    let body = body_of(&p, &conversation(), ChatOptions { once: true, ..Default::default() });
    assert_eq!(body["prompt_cache_options"], mark);
    assert_eq!(count(&body, "prompt_cache_breakpoint"), 0);
    for (model, takes) in [("gpt-5.6", true), ("gpt-5.7-mini", true), ("gpt-6", true), ("gpt-5.5", false),
                           ("gpt-5", false), ("gpt-4o", false), ("o3", false)] {
        let p = prov(Kind::OpenAI, "https://api.openai.com/v1", model, "openai");
        let body = body_of(&p, &conversation(), ChatOptions { once: true, ..Default::default() });
        assert_eq!(body.get("prompt_cache_options").is_some(), takes, "{model}");
    }
}

#[test]
fn openrouter_asks_claude_to_cache_and_keeps_a_task_on_one_server() {
    let p = prov(Kind::OpenAI, "https://openrouter.ai/api/v1", "anthropic/claude-sonnet-5.5", "openrouter");
    let ephemeral = json!({"type": "ephemeral"});
    let body = body_of(&p, &agent_shape(), ChatOptions { fresh_from: Some(3), session: "s1", ..Default::default() });
    assert_eq!(body["session_id"], "s1");
    assert_eq!(body["messages"][0]["content"][0]["cache_control"], ephemeral);
    assert_eq!(body["messages"][3]["content"][0]["cache_control"], ephemeral);
    assert_eq!(count(&body, "cache_control"), 2);
    let body = body_of(&p, &conversation(), ChatOptions::default());
    assert_eq!(body["messages"][3]["content"][0]["cache_control"], ephemeral);
    let other = prov(Kind::OpenAI, "https://openrouter.ai/api/v1", "google/gemini-3.8-flash", "openrouter");
    let body = body_of(&other, &conversation(), ChatOptions { session: "s1", ..Default::default() });
    assert_eq!(body["session_id"], "s1");
    assert_eq!(body["messages"][3], json!({"role": "user", "content": "q2"}));
    // any other service gets the request it always got
    let plain = prov(Kind::OpenAI, "http://127.0.0.1:1/v1", "anthropic/claude-sonnet-5.5", "t");
    let body = body_of(&plain, &agent_shape(), ChatOptions { fresh_from: Some(3), session: "s1", ..Default::default() });
    assert!(body.get("session_id").is_none() && body.get("prompt_cache_key").is_none());
    assert_eq!(count(&body, "cache_control") + count(&body, "breakpoint"), 0);
}

#[test]
fn reported_cache_writes_are_counted_and_kept_consistent() {
    let s = serve(|_| resp(200, json!({"choices": [{"message": {"content": "ok"}}], "usage": {
        "prompt_tokens": 100, "completion_tokens": 5,
        "prompt_tokens_details": {"cached_tokens": 60, "cache_write_tokens": 90}}})));
    let mut p = prov(Kind::OpenAI, &s.base, "m", "t");
    p.rates = Some(json!({"input": 1, "output": 0, "cache_input": 0, "cache_write": 2}));
    let meter = Meter::new();
    chat(&p, "test-key", &hi(), "", 16, Some(&meter)).unwrap();
    // 60 read, so at most 40 of the 100 can have been written (40 * $2 per million)
    let cost = meter.snapshot().cost_usd.expect("a consistent breakdown is priced");
    assert!((cost - 80e-6).abs() < 1e-12, "{cost}");
}

#[test]
fn session_ids_are_random_and_short() {
    let (a, b) = (new_session_id(), new_session_id());
    assert!(a != b && a.starts_with("pelagic-") && a.len() == 40, "{a} {b}");
}

#[test]
fn hostnames() {
    use crate::providers::hostname;
    assert_eq!(hostname("https://API.openai.com/v1").as_deref(), Some("api.openai.com"));
    assert_eq!(hostname("http://u:p@[::1]:8080/x").as_deref(), Some("::1"));
    assert_eq!(hostname("http://localhost:11434/v1").as_deref(), Some("localhost"));
    assert_eq!(hostname("nothing"), None);
}
