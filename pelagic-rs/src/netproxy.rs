//! Settings -> Proxy and VPN.
//!
//! Pelagic reaches the network in two ways, and a proxy has to be set up for each:
//!  - web pages and downloads go through the browser engine, which takes command-line switches (WebView2);
//!  - Pelagic's own requests (site logos, Pelagic AI, ad and safety lists, password checks, sign-in, extension
//!    updates) use the ureq library, which takes the HTTP_PROXY family of environment variables.
//! ureq has no SOCKS support in this build (it would go direct for a socks:// address), so for SOCKS5 a small relay
//! on this computer accepts ureq's HTTP CONNECT requests and passes them to the SOCKS5 proxy, names unresolved.

use base64::Engine;
use serde_json::Value;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

/// Only the Windows engine (WebView2) takes the switches; elsewhere the setting is shown as unsupported.
pub const SUPPORTED: bool = cfg!(windows);

const ENGINE_ARGS: &str = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS";
const VARS: [&str; 8] =
    ["ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "NO_PROXY", "no_proxy"];
/// Reached directly whatever proxy is chosen, as the browser engine does: a local AI model, for one.
const LOCAL: &str = "localhost,.localhost,127.0.0.1,::1,[::1]";
/// Where own requests are sent if the SOCKS5 relay can't start: nothing listens there, so they fail, not go direct.
const NOWHERE: &str = "http://127.0.0.1:1";
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Debug, PartialEq)]
pub enum Choice {
    /// The computer's settings (also what an unfinished proxy entry means).
    System,
    Direct,
    Http(String, u16),
    Socks5(String, u16),
}

/// The saved setting: {mode: system|direct|http|socks5, host, port}.
pub fn choice(cfg: &Value) -> Choice {
    let mode = cfg["mode"].as_str().unwrap_or("system");
    if mode == "direct" {
        return Choice::Direct;
    }
    let host = cfg["host"].as_str().unwrap_or("").trim();
    let port = cfg["port"].as_str().map(|s| s.trim().to_string()).or_else(|| cfg["port"].as_u64().map(|n| n.to_string()))
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p > 0);
    let valid = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-_[]:".contains(c));
    let Some(port) = port.filter(|_| valid) else { return Choice::System };
    // a bare IPv6 address needs brackets before a port can follow it
    let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_string() };
    match mode {
        "http" => Choice::Http(host, port),
        "socks5" => Choice::Socks5(host, port),
        _ => Choice::System,
    }
}

fn engine_switches(choice: &Choice) -> Option<String> {
    let through = |scheme: &str, host: &str, port: u16| {
        format!("--proxy-server={scheme}://{host}:{port} --force-webrtc-ip-handling-policy=disable_non_proxied_udp")
    };
    match choice {
        Choice::System => None,
        Choice::Direct => Some("--no-proxy-server".into()),
        Choice::Http(h, p) => Some(through("http", h, *p)),
        Choice::Socks5(h, p) => Some(through("socks5", h, *p)),
    }
}

/// The environment changes for Pelagic's own requests, in order: whatever was there goes, then the chosen proxy.
/// (Removals come first because Windows treats ALL_PROXY and all_proxy as one variable.)
fn changes(address: Option<&str>) -> Vec<(&'static str, Option<String>)> {
    let mut list: Vec<(&'static str, Option<String>)> = VARS.iter().map(|v| (*v, None)).collect();
    if let Some(a) = address {
        for name in ["ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY"] {
            list.push((name, Some(a.to_string())));
        }
        list.push(("NO_PROXY", Some(LOCAL.to_string())));
    }
    list
}

static STARTED_WITH: OnceLock<Vec<(OsString, OsString)>> = OnceLock::new();

/// Puts the setting into effect. Call once, on the main thread, before any other thread or web view starts: it
/// changes this process's environment.
pub fn apply(cfg: &Value) {
    if !SUPPORTED {
        return;
    }
    let choice = choice(cfg);
    let Some(switches) = engine_switches(&choice) else { return };
    let mut relay = None;
    let address = match &choice {
        Choice::System | Choice::Direct => None,
        Choice::Http(h, p) => Some(format!("http://{h}:{p}")),
        Choice::Socks5(h, p) => Some(match Relay::bind(h, *p) {
            Ok(r) => relay.insert(r).address(),
            Err(e) => {
                eprintln!("pelagic: the SOCKS5 relay could not start ({e}); Pelagic's own requests are switched off");
                NOWHERE.to_string()
            }
        }),
    };
    let _ = STARTED_WITH.set(std::env::vars_os()
        .filter(|(k, _)| VARS.iter().any(|v| k.eq_ignore_ascii_case(v))).collect());
    let old = std::env::var(ENGINE_ARGS).unwrap_or_default();
    // SAFETY: the caller guarantees no other thread exists yet.
    unsafe {
        std::env::set_var(ENGINE_ARGS, format!("{old} {switches}").trim());
        for (name, value) in changes(address.as_deref()) {
            match value {
                Some(v) => std::env::set_var(name, v),
                None => std::env::remove_var(name),
            }
        }
    }
    if let Some(r) = relay {
        r.start();
    }
}

/// A program Pelagic starts gets the proxy variables Pelagic itself was started with, not the ones set above (the
/// relay address would stop working when Pelagic closes).
pub fn clean_child(cmd: &mut Command) {
    if let Some(original) = STARTED_WITH.get() {
        restore(cmd, original);
    }
}

fn restore(cmd: &mut Command, original: &[(OsString, OsString)]) {
    for name in VARS {
        cmd.env_remove(name);
    }
    for (name, value) in original {
        cmd.env(name, value);
    }
}

/// HTTP CONNECT on this computer in, SOCKS5 out.
struct Relay {
    listener: TcpListener,
    port: u16,
    token: String,
    server: (String, u16),
}

impl Relay {
    fn bind(host: &str, port: u16) -> io::Result<Relay> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let local = listener.local_addr()?.port();
        let server = (host.trim_matches(['[', ']']).to_string(), port);
        Ok(Relay { listener, port: local, token: sync::util::random_hex(32), server })
    }

    /// The proxy address for ureq; the random password keeps others from using the relay.
    fn address(&self) -> String {
        format!("http://pelagic:{}@127.0.0.1:{}", self.token, self.port)
    }

    fn start(self) {
        let expect = format!("Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("pelagic:{}", self.token)));
        std::thread::spawn(move || {
            for client in self.listener.incoming().flatten() {
                let (expect, server) = (expect.clone(), self.server.clone());
                std::thread::spawn(move || serve(client, &expect, &server));
            }
        });
    }
}

fn serve(mut client: TcpStream, expect: &str, server: &(String, u16)) {
    let _ = client.set_read_timeout(Some(PATIENCE));
    let Ok(head) = read_head(&mut client) else { return };
    let refuse = |client: &mut TcpStream, status: &str| {
        let _ = write!(client, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    };
    let (host, port) = match connect_request(&head, expect) {
        Ok(target) => target,
        Err(status) => return refuse(&mut client, status),
    };
    let Ok(tunnel) = socks5(server, &host, port) else { return refuse(&mut client, "502 Bad Gateway") };
    if client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").is_err() {
        return;
    }
    let _ = client.set_read_timeout(None);
    pipe(client, tunnel);
}

fn read_head(from: &mut TcpStream) -> io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 8192 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        from.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// The target of an authorised CONNECT request, or the status to refuse it with.
fn connect_request(head: &str, expect: &str) -> Result<(String, u16), &'static str> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    if first.next() != Some("CONNECT") {
        return Err("405 Method Not Allowed");
    }
    let authorised = lines.filter_map(|l| l.split_once(':'))
        .any(|(name, value)| name.eq_ignore_ascii_case("proxy-authorization") && value.trim() == expect);
    if !authorised {
        return Err("407 Proxy Authentication Required");
    }
    let target = first.next().and_then(|t| t.rsplit_once(':'));
    match target.and_then(|(h, p)| Some((h.trim_matches(['[', ']']), p.parse::<u16>().ok()?))) {
        Some((h, p)) if !h.is_empty() && h.len() <= 255 => Ok((h.to_string(), p)),
        _ => Err("400 Bad Request"),
    }
}

/// A connection to host:port through the SOCKS5 proxy (no user name or password). A host name is passed on as it is,
/// so the proxy looks it up.
fn socks5(server: &(String, u16), host: &str, port: u16) -> io::Result<TcpStream> {
    let mut last: io::Error = io::ErrorKind::AddrNotAvailable.into();
    let mut stream = None;
    for address in (server.0.as_str(), server.1).to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, PATIENCE / 2) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last = e,
        }
    }
    let Some(mut stream) = stream else { return Err(last) };
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.write_all(&[5, 1, 0])?; // version 5, one method offered: none needed
    let mut method = [0u8; 2];
    stream.read_exact(&mut method)?;
    if method != [5, 0] {
        return Err(io::Error::other("the SOCKS5 proxy wants a sign-in"));
    }
    let mut request = vec![5, 1, 0]; // version 5, connect
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => {
            request.push(1);
            request.extend(a.octets());
        }
        Ok(IpAddr::V6(a)) => {
            request.push(4);
            request.extend(a.octets());
        }
        Err(_) => {
            let length = u8::try_from(host.len()).map_err(|_| io::Error::other("host name too long"))?;
            request.extend([3, length]);
            request.extend(host.as_bytes());
        }
    }
    request.extend(port.to_be_bytes());
    stream.write_all(&request)?;
    let mut reply = [0u8; 4];
    stream.read_exact(&mut reply)?;
    if reply[0] != 5 || reply[1] != 0 {
        return Err(io::Error::other(format!("the SOCKS5 proxy refused the connection ({})", reply[1])));
    }
    // skip the address the proxy says it connected from
    let address = match reply[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut length = [0u8];
            stream.read_exact(&mut length)?;
            length[0] as usize
        }
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    stream.read_exact(&mut vec![0u8; address + 2])?;
    stream.set_read_timeout(None)?;
    Ok(stream)
}

/// Copies both ways until both sides are done.
fn pipe(client: TcpStream, server: TcpStream) {
    let (Ok(mut from_client), Ok(mut to_server)) = (client.try_clone(), server.try_clone()) else { return };
    let up = std::thread::spawn(move || {
        let _ = io::copy(&mut from_client, &mut to_server);
        let _ = to_server.shutdown(Shutdown::Write);
    });
    let (mut from_server, mut to_client) = (server, client);
    let _ = io::copy(&mut from_server, &mut to_client);
    let _ = to_client.shutdown(Shutdown::Both);
    let _ = up.join();
}

/// The "Proxy and VPN" part of Settings: the choice, and what it does and doesn't cover.
pub fn settings_section(cfg: &Value, supported: bool) -> String {
    let heading = "<h2>Proxy and VPN</h2>";
    if !supported {
        return format!("{heading}\n<div class=muted>Choosing a proxy here isn't supported on this system yet, so \
            Pelagic leaves the connection alone and a proxy saved earlier is not used. Set up a proxy or VPN in the \
            system's network settings instead.</div>");
    }
    let mode = cfg["mode"].as_str().unwrap_or("system");
    let modes: String = [("system", "Use the computer's settings (and any VPN app)"), ("direct", "No proxy"),
                         ("http", "HTTP proxy"), ("socks5", "SOCKS5 proxy (VPN services, Tor)")]
        .iter().map(|(k, n)| format!("<option value={k} {s}>{n}</option>", s = if mode == *k { "selected" } else { "" }))
        .collect();
    let text = |k: &str| pages::escape(cfg[k].as_str().unwrap_or(""));
    format!("{heading}\n\
<label>Connection <select id=pmode>{modes}</select></label>\n\
<label>Server <input id=phost value=\"{host}\" placeholder=\"127.0.0.1\"> Port \
<input id=pport value=\"{port}\" size=6 placeholder=\"1080\"></label>\n\
<div class=muted>Takes effect when Pelagic restarts. A proxy needs both a server and a port; until both are filled \
in, the first choice is used. Proxies that ask for a user name or password aren't supported.</div>\n\
<div class=muted><b>A proxy chosen here covers</b> web pages and downloads, and Pelagic's own requests: site logos, \
Pelagic AI, ad and safety lists, password breach checks, OpenRouter sign-in, extension downloads and updates. \
Addresses on this \
computer, such as a local AI model, are always reached directly. It does not cover other programs on this computer. \
Calls and video chat may not work through a proxy.</div>\n\
<div class=muted><b>With the first choice</b>, web pages follow Windows' proxy settings but Pelagic's own requests \
don't read them (only an HTTP proxy named in the HTTP_PROXY or HTTPS_PROXY environment variables). A VPN app that \
routes all of this computer's traffic covers both.</div>", host = text("host"), port = text("port"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc;

    #[test]
    fn reads_the_setting() {
        assert_eq!(choice(&Value::Null), Choice::System);
        assert_eq!(choice(&json!({"mode": "direct"})), Choice::Direct);
        assert_eq!(choice(&json!({"mode": "http", "host": " proxy.lan ", "port": "8080"})),
                   Choice::Http("proxy.lan".into(), 8080));
        assert_eq!(choice(&json!({"mode": "socks5", "host": "::1", "port": 1080})),
                   Choice::Socks5("[::1]".into(), 1080));
        for unfinished in [json!({"mode": "http", "host": "", "port": "8080"}),
                           json!({"mode": "http", "host": "a b", "port": "8080"}),
                           json!({"mode": "socks5", "host": "a", "port": "0"}),
                           json!({"mode": "socks5", "host": "a", "port": "x"})] {
            assert_eq!(choice(&unfinished), Choice::System, "{unfinished}");
        }
    }

    #[test]
    fn both_kinds_of_traffic_get_the_proxy() {
        assert_eq!(engine_switches(&Choice::System), None);
        assert_eq!(engine_switches(&Choice::Direct).unwrap(), "--no-proxy-server");
        assert!(engine_switches(&Choice::Socks5("h".into(), 1)).unwrap().starts_with("--proxy-server=socks5://h:1 "));
        // no proxy: every variable is removed, nothing set
        assert!(changes(None).iter().all(|(_, v)| v.is_none()));
        let list = changes(Some("http://h:1"));
        let first_set = list.iter().position(|(_, v)| v.is_some()).unwrap();
        assert!(list[first_set..].iter().all(|(_, v)| v.is_some()), "removals come first");
        assert!(list.contains(&("ALL_PROXY", Some("http://h:1".into()))));
        assert!(list.contains(&("NO_PROXY", Some(LOCAL.into()))));
    }

    #[test]
    fn started_programs_get_the_original_variables() {
        let mut cmd = Command::new("x");
        restore(&mut cmd, &[("HTTP_PROXY".into(), "http://mine:1".into())]);
        let envs: Vec<_> = cmd.get_envs().collect();
        let value = |n: &str| envs.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| *v);
        assert_eq!(value("HTTP_PROXY"), Some(Some("http://mine:1".as_ref())));
        assert_eq!(value("NO_PROXY"), Some(None), "ours is taken away");
    }

    /// A SOCKS5 proxy for one connection: reports what it was asked for, then answers like a web server.
    fn fake_socks(result: u8) -> (u16, mpsc::Receiver<(u8, String, u16)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (send, asked) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut greeting = [0u8; 3];
            c.read_exact(&mut greeting).unwrap();
            c.write_all(&[5, 0]).unwrap();
            let mut head = [0u8; 5];
            c.read_exact(&mut head).unwrap();
            let mut name = vec![0u8; head[4] as usize];
            c.read_exact(&mut name).unwrap();
            let mut p = [0u8; 2];
            c.read_exact(&mut p).unwrap();
            send.send((head[3], String::from_utf8(name).unwrap(), u16::from_be_bytes(p))).unwrap();
            c.write_all(&[5, result, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
            if result == 0 {
                read_head(&mut c).unwrap();
                c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nthrough").unwrap();
            }
        });
        (port, asked)
    }

    fn fetch(proxy: &str) -> Result<String, ureq::Error> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(Some(ureq::Proxy::new(proxy).unwrap()))
            .timeout_global(Some(Duration::from_secs(10)))
            .build()
            .into();
        // a name that exists nowhere: it only works if the proxy is the one asked to find it
        agent.get("http://site.invalid:81/page").call()?.body_mut().read_to_string()
    }

    #[test]
    fn own_requests_go_through_socks5_with_the_name_unresolved() {
        let (socks, asked) = fake_socks(0);
        let relay = Relay::bind("127.0.0.1", socks).unwrap();
        let address = relay.address();
        relay.start();
        assert_eq!(fetch(&address).unwrap(), "through");
        assert_eq!(asked.recv_timeout(Duration::from_secs(5)).unwrap(), (3, "site.invalid".to_string(), 81));
    }

    #[test]
    fn a_refusal_or_a_wrong_password_fails_the_request() {
        let (socks, asked) = fake_socks(2);
        let relay = Relay::bind("127.0.0.1", socks).unwrap();
        let address = relay.address();
        let port = relay.port;
        relay.start();
        // someone without the password never reaches the proxy
        assert!(fetch(&format!("http://pelagic:guess@127.0.0.1:{port}")).is_err());
        assert!(asked.try_recv().is_err());
        assert!(fetch(&address).is_err(), "the proxy said no: no direct attempt instead");
        assert!(asked.recv_timeout(Duration::from_secs(5)).is_ok());
    }

    #[test]
    fn settings_say_what_is_covered() {
        let cfg = json!({"mode": "socks5", "host": "\"><x", "port": "1"});
        let shown = settings_section(&cfg, true);
        assert!(shown.contains("<option value=socks5 selected>") && shown.contains("Pelagic's own requests"));
        assert!(!shown.contains("\"><x"));
        let unsupported = settings_section(&cfg, false);
        assert!(unsupported.contains("isn't supported") && !unsupported.contains("pmode"));
    }
}
