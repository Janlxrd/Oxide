use crate::json::{flag, int, list, text};
use crate::store::{Entry, Progress, watched_key};
use crate::addon::Meta;
use anyhow::{Result, anyhow, bail};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::sync::Mutex;

pub const OFFICIAL: &str = "https://api.nuvio.tv";

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub index: i64,
    pub name: String,
    pub color: String,
    pub primary_addons: bool,
    pub locked: bool,
}

#[derive(Debug, Default)]
pub struct Pulled {
    pub addons: Vec<Entry>,
    pub library: Vec<Meta>,
    pub progress: Vec<Progress>,
    pub watched: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct Tokens {
    access: String,
    refresh: String,
}

pub struct Account {
    http: reqwest::Client,
    base: String,
    key: String,
    tokens: Mutex<Tokens>,
    on_refresh: Box<dyn Fn(&str) + Send + Sync>,
}

#[derive(Debug)]
pub struct SignInNeeded;

impl std::fmt::Display for SignInNeeded {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Your session ended. Sign in again.")
    }
}

impl std::error::Error for SignInNeeded {}

impl Account {
    pub async fn connect(http: reqwest::Client, server: &str, on_refresh: impl Fn(&str) + Send + Sync + 'static) -> Result<Self> {
        let server = server.trim().trim_end_matches('/');
        let doc: Value = http.get(format!("{server}/.well-known/nuvio")).send().await?.error_for_status()?.json().await?;
        if text(&doc, "service").as_deref() != Some("nuvio") || int(&doc, "version") != Some(1) {
            bail!("this address is not a Nuvio server");
        }
        let key = text(&doc, "publishable_key").ok_or_else(|| anyhow!("the server did not publish a client key"))?;
        let base = text(&doc, "backend_url").unwrap_or_else(|| server.to_string());
        if server.starts_with("https://") && !base.starts_with("https://") {
            bail!("the server asked for an unencrypted connection");
        }
        Ok(Self {
            http,
            base: base.trim_end_matches('/').to_string(),
            key,
            tokens: Mutex::default(),
            on_refresh: Box::new(on_refresh),
        })
    }

    async fn token(&self, grant: &str, body: Value) -> Result<Tokens> {
        let res = self
            .http
            .post(format!("{}/auth/v1/token?grant_type={grant}", self.base))
            .header("apikey", &self.key)
            .json(&body)
            .send()
            .await?;
        let status = res.status();
        if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
            bail!("the Nuvio server is busy (HTTP {}), try again later", status.as_u16());
        }
        if !status.is_success() {
            return Err(SignInNeeded.into());
        }
        let v: Value = res.json().await?;
        let tokens = Tokens {
            access: text(&v, "access_token").ok_or_else(|| anyhow!("sign-in returned no session"))?,
            refresh: text(&v, "refresh_token").ok_or_else(|| anyhow!("sign-in returned no session"))?,
        };
        (self.on_refresh)(&tokens.refresh);
        Ok(tokens)
    }

    pub async fn sign_in(&self, email: &str, password: &str) -> Result<()> {
        let tokens = self.token("password", json!({"email": email.trim(), "password": password})).await.map_err(|e| {
            if e.is::<SignInNeeded>() { anyhow!("Email or password is wrong.") } else { e }
        })?;
        *self.tokens.lock().await = tokens;
        Ok(())
    }

    pub async fn resume(&self, refresh: &str) -> Result<()> {
        let tokens = self.token("refresh_token", json!({"refresh_token": refresh})).await?;
        *self.tokens.lock().await = tokens;
        Ok(())
    }

    async fn call(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Value> {
        let mut used = self.tokens.lock().await.access.clone();
        for attempt in 0..2 {
            let mut req = self.http.request(method.clone(), format!("{}/rest/v1/{path}", self.base)).header("apikey", &self.key).bearer_auth(&used);
            if let Some(body) = body {
                req = req.json(body);
            }
            let res = req.send().await?;
            if res.status() == StatusCode::UNAUTHORIZED {
                if attempt == 1 {
                    break;
                }
                let mut tokens = self.tokens.lock().await;
                if tokens.access == used {
                    *tokens = self.token("refresh_token", json!({"refresh_token": tokens.refresh})).await?;
                }
                used = tokens.access.clone();
                continue;
            }
            if !res.status().is_success() {
                bail!("Nuvio sync failed (HTTP {})", res.status().as_u16());
            }
            return Ok(res.json().await?);
        }
        Err(SignInNeeded.into())
    }

    async fn pull_rpc(&self, name: &str, body: Value) -> Result<Vec<Value>> {
        match self.call(Method::POST, &format!("rpc/sync_pull_{name}"), Some(&body)).await? {
            Value::Array(rows) => Ok(rows),
            _ => bail!("Nuvio sync returned an unexpected answer"),
        }
    }

    pub async fn profiles(&self) -> Result<Vec<Profile>> {
        let mut out: Vec<_> = self
            .pull_rpc("profiles", json!({}))
            .await?
            .iter()
            .filter_map(|p| {
                let index = int(p, "profile_index")?;
                Some(Profile {
                    index,
                    name: text(p, "name").unwrap_or_else(|| format!("Profile {index}")),
                    color: text(p, "avatar_color_hex").unwrap_or_else(|| "#1E88E5".into()),
                    primary_addons: flag(p, "uses_primary_addons"),
                    locked: flag(p, "pin_enabled"),
                })
            })
            .collect();
        out.sort_by_key(|p| p.index);
        Ok(out)
    }

    pub async fn pull(&self, profile: &Profile) -> Result<Pulled> {
        let id = profile.index;
        let addons_from = if profile.primary_addons { 1 } else { id };
        let path = format!("addons?select=url,enabled&profile_id=eq.{addons_from}&order=sort_order.asc");
        let (addons, library, progress, watched) = tokio::try_join!(
            self.call(Method::GET, &path, None),
            self.pages(|page| ("library", json!({"p_profile_id": id, "p_limit": 500, "p_offset": page * 500})), 500),
            self.pull_rpc("watch_progress", json!({"p_profile_id": id})),
            self.pages(|page| ("watched_items", json!({"p_profile_id": id, "p_page": page + 1, "p_page_size": 1000})), 1000),
        )?;
        let rows = json!({"rows": addons});
        Ok(Pulled {
            addons: list(&rows, "rows")
                .iter()
                .filter_map(|a| Some(Entry { url: text(a, "url")?, enabled: a.get("enabled").and_then(Value::as_bool).unwrap_or(true), manifest: None, local: false }))
                .collect(),
            library: library
                .iter()
                .filter_map(|l| {
                    Some(Meta {
                        id: text(l, "content_id")?,
                        kind: text(l, "content_type")?,
                        name: text(l, "name").unwrap_or_default(),
                        poster: text(l, "poster"),
                        background: text(l, "background"),
                        description: text(l, "description"),
                        release_info: text(l, "release_info"),
                        rating: text(l, "imdb_rating"),
                        genres: crate::json::texts(l, "genres"),
                        ..Meta::default()
                    })
                })
                .collect(),
            progress: progress
                .iter()
                .filter_map(|p| {
                    Some(Progress {
                        content_id: text(p, "content_id")?,
                        kind: text(p, "content_type")?,
                        video_id: text(p, "video_id")?,
                        season: int(p, "season"),
                        episode: int(p, "episode"),
                        position_ms: int(p, "position").unwrap_or(0),
                        duration_ms: int(p, "duration").unwrap_or(0),
                        updated_ms: int(p, "last_watched").unwrap_or(0),
                        ..Progress::default()
                    })
                })
                .collect(),
            watched: watched.iter().filter_map(|w| Some(watched_key(&text(w, "content_id")?, int(w, "season"), int(w, "episode")))).collect(),
        })
    }

    async fn pages(&self, request: impl Fn(usize) -> (&'static str, Value), size: usize) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        for page in 0.. {
            let (name, body) = request(page);
            let rows = self.pull_rpc(name, body).await?;
            let last = rows.len() < size;
            out.extend(rows);
            if last {
                break;
            }
        }
        Ok(out)
    }
}
