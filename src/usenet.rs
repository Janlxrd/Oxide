use crate::json::text;
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const NO_WINDOW: u32 = 0x0800_0000;
pub const CONNECTIONS: [i64; 6] = [0, 10, 20, 30, 50, 100];
pub const READ_AHEAD: [i64; 13] = [0, 2, 4, 8, 16, 24, 32, 48, 64, 96, 128, 256, 512];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub connections: u16,
    pub priority: u8,
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub providers: Vec<Provider>,
    pub read_ahead: i64,
    pub max_connections: i64,
    pub local: bool,
}

impl Default for Provider {
    fn default() -> Self {
        Self { id: String::new(), name: String::new(), host: String::new(), port: 563, tls: true, connections: 20, priority: 1, enabled: true }
    }
}

impl Provider {
    pub fn valid(&self) -> bool {
        !self.host.is_empty() && !self.host.contains(|c: char| c.is_whitespace() || "/@?#".contains(c)) && self.port > 0 && (1..=4096).contains(&self.connections)
    }

    pub fn url(&self, user: &str, pass: &str) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host.trim_matches(['[', ']'])) } else { self.host.clone() };
        let login = if user.is_empty() && pass.is_empty() { String::new() } else { format!("{}:{}@", encode(user), encode(pass)) };
        format!("{}://{login}{host}:{}/{}?priority={}", if self.tls { "nntps" } else { "nntp" }, self.port, self.connections, self.priority)
    }
}

pub fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[derive(Clone, Debug)]
pub struct Request {
    pub nzb: String,
    pub servers: Vec<String>,
    pub file_idx: Option<i64>,
    pub must_include: Option<String>,
    pub episode: Option<(i64, i64)>,
    pub headers: Vec<(String, String)>,
    pub read_ahead: i64,
    pub max_connections: i64,
    pub local: bool,
}

impl Request {
    fn body(&self) -> Value {
        let mut headers: serde_json::Map<String, Value> = self.headers.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        if !headers.keys().any(|k| k.eq_ignore_ascii_case("user-agent")) {
            headers.insert("User-Agent".into(), json!("Oxide"));
        }
        let mut body = json!({
            "keepSessionId": "",
            "cacheScope": "unscoped",
            "nzbUrl": self.nzb,
            "servers": self.servers,
            "headers": headers,
            "config": {
                "profile": "balanced",
                "readAhead": self.read_ahead,
                "maxConnections": self.max_connections,
                "fastMkvStartup": true,
                "fastNzbFetch": true,
                "cacheNzb": true,
                "allowPrivateNetwork": self.local,
                "holeFilling": false,
                "maxMissingArticles": 5,
                "maxConsecutiveMissing": 2
            }
        });
        if let Some(i) = self.file_idx {
            body["fileIdx"] = json!(i);
        }
        if let Some(m) = &self.must_include {
            body["fileMustInclude"] = json!(m);
        }
        if let Some((season, episode)) = self.episode {
            body["season"] = json!(season);
            body["episode"] = json!(episode);
        }
        body
    }
}

pub struct Usenet {
    child: Child,
    input: Option<ChildStdin>,
    base: String,
    token: String,
    http: reqwest::Client,
}

impl Usenet {
    pub fn open(exe: &Path, data: &Path) -> Result<Self> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(|e| anyhow!("{e}"))?;
        let token: String = secret.iter().map(|b| format!("{b:02x}")).collect();
        let cache = data.join("usenet-nzb");
        std::fs::create_dir_all(&cache)?;
        let mut child = Command::new(exe).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).creation_flags(NO_WINDOW).spawn()?;
        let mut input = child.stdin.take();
        let out = child.stdout.take();
        let mut usenet = Self { child, input: None, base: String::new(), token: token.clone(), http: reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(150)).build()? };
        if let Some(pipe) = &mut input {
            writeln!(pipe, "{}", json!({"token": token, "nzbCacheDir": cache, "memoryMiB": 144, "certificates": []}))?;
            pipe.flush()?;
        }
        usenet.input = input;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            if let Some(out) = out {
                let _ = BufReader::new(out).read_line(&mut line);
            }
            let _ = tx.send(line);
        });
        let line = rx.recv_timeout(Duration::from_secs(15)).map_err(|_| anyhow!("The Usenet engine could not start"))?;
        let ready: Value = serde_json::from_str(&line).map_err(|_| anyhow!("The Usenet engine could not start"))?;
        match (ready["protocol"].as_i64(), ready["port"].as_u64()) {
            (Some(1), Some(port @ 1..=65535)) => usenet.base = format!("http://127.0.0.1:{port}"),
            _ => bail!("The Usenet engine could not start"),
        }
        Ok(usenet)
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub async fn start(&self, request: &Request) -> Result<String> {
        let answer = self.http.post(format!("{}/sessions", self.base)).bearer_auth(&self.token).json(&request.body()).send().await.map_err(|_| anyhow!("Could not reach the Usenet engine"))?;
        let ok = answer.status().is_success();
        let body = answer.text().await.map_err(|_| anyhow!("The Usenet engine stopped answering"))?;
        if !ok {
            bail!("{}", safe(&body));
        }
        let got: Value = serde_json::from_str(&body)?;
        let (Some(id), Some(path)) = (text(&got, "id"), text(&got, "path")) else { bail!("The Usenet engine gave an unknown answer") };
        let Some(name) = path.strip_prefix(&format!("/stream/{id}/")) else { bail!("The Usenet engine gave an unknown answer") };
        let name: Vec<String> = name.split('/').map(encode).collect();
        Ok(format!("{}/stream/{id}/{}", self.base, name.join("/")))
    }
}

impl Drop for Usenet {
    fn drop(&mut self) {
        drop(self.input.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn safe(message: &str) -> String {
    let words: Vec<&str> = message.split_whitespace().map(|w| if w.contains("://") { "(link)" } else { w }).collect();
    let short: String = words.join(" ").chars().take(240).collect();
    if short.is_empty() { "The Usenet engine could not open this release".into() } else { short }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_becomes_a_server_link() {
        let p = Provider { host: "news.example.com".into(), ..Default::default() };
        assert_eq!(p.url("me@x", "p:a/s"), "nntps://me%40x:p%3Aa%2Fs@news.example.com:563/20?priority=1");
        let p = Provider { host: "::1".into(), port: 119, tls: false, connections: 8, priority: 2, ..Default::default() };
        assert_eq!(p.url("", ""), "nntp://[::1]:119/8?priority=2");
        assert!(p.valid());
        assert!(!Provider { host: "a b".into(), ..Default::default() }.valid());
        assert!(!Provider::default().valid());
    }

    #[test]
    fn errors_never_show_links() {
        assert_eq!(safe("could not fetch https://i.example/get?apikey=abc now"), "could not fetch (link) now");
    }

    #[test]
    fn request_carries_the_connection_settings() {
        let r = Request { nzb: "https://x/a.nzb".into(), servers: vec!["nntp://h:119/1".into()], file_idx: Some(2), must_include: None, episode: Some((1, 3)), headers: vec![], read_ahead: 32, max_connections: 50, local: false };
        let b = r.body();
        assert_eq!((b["config"]["readAhead"].as_i64(), b["config"]["maxConnections"].as_i64()), (Some(32), Some(50)));
        assert_eq!((b["fileIdx"].as_i64(), b["season"].as_i64(), b["episode"].as_i64()), (Some(2), Some(1), Some(3)));
        assert!(b.get("fileMustInclude").is_none());
        assert_eq!(b["headers"]["User-Agent"], "Oxide");
    }
}
