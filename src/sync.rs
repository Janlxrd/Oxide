use crate::json::{flag, int, list, text};
use crate::store::{Change, Entry, HomeRow, Progress, watched_key};
use crate::addon::{Meta, normalize_url};
use crate::collections;
use anyhow::{Result, anyhow, bail};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use std::collections::HashSet;
use tokio::sync::Mutex;

const OFFICIAL: &str = "https://api.nuvio.tv";
const HOME: &str = "home_catalog_shared";

#[derive(Debug, Default)]
pub struct Restored {
    pub count: usize,
    pub ids: HashSet<String>,
    pub urls: Vec<String>,
}

fn merge_addons(mut rows: Vec<Value>, changes: &[Change]) -> Vec<Value> {
    let is = |row: &Value, url: &str| text(row, "url").is_some_and(|u| normalize_url(&u) == url);
    for change in changes {
        match change {
            Change::Addon { url, name, enabled, add } => match rows.iter_mut().find(|r| is(r, url)) {
                Some(row) => row["enabled"] = json!(enabled),
                None if *add => rows.push(json!({"url": url, "name": name, "enabled": enabled})),
                None => {}
            },
            Change::DropAddon { url } => rows.retain(|r| !is(r, url)),
            _ => {}
        }
    }
    rows
}

fn row_key(r: &Value) -> Option<String> {
    Some(if flag(r, "is_collection") {
        format!("collection_{}", text(r, "collection_id")?)
    } else {
        format!("{}:{}:{}", text(r, "addon_id")?, text(r, "type")?, text(r, "catalog_id")?)
    })
}

fn new_row(key: &str) -> Value {
    let collection = key.strip_prefix("collection_");
    let mut parts = if collection.is_some() { "" } else { key }.splitn(3, ':');
    let mut part = || parts.next().unwrap_or_default();
    json!({"addon_id": part(), "type": part(), "catalog_id": part(), "is_collection": collection.is_some(), "collection_id": collection.unwrap_or_default(), "key": key})
}

fn merge_home(old: &Value, change: &Change) -> Value {
    let Change::Home { rows, show_type, hide_unreleased } = change else { return old.clone() };
    let items = list(old, "items");
    let known: Vec<_> = items.iter().map(row_key).collect();
    let mut out: Vec<Value> = rows
        .iter()
        .map(|(key, on, title)| {
            let mut row = known.iter().position(|k| k.as_ref() == Some(key)).map_or_else(|| new_row(key), |i| items[i].clone());
            row["enabled"] = json!(on);
            row["custom_title"] = json!(title);
            row
        })
        .collect();
    out.extend(items.iter().zip(&known).filter(|(_, k)| !rows.iter().any(|r| Some(&r.0) == k.as_ref())).map(|(r, _)| r.clone()));
    for (i, row) in out.iter_mut().enumerate() {
        row["order"] = json!(i);
    }
    let mut new = old.clone();
    new["items"] = json!(out);
    new["show_catalog_type"] = json!(show_type);
    new["hide_unreleased_content"] = json!(hide_unreleased);
    new
}

fn home_rows(home: &Value) -> Vec<HomeRow> {
    let mut rows: Vec<_> = list(home, "items")
        .iter()
        .filter_map(|r| {
            let key = row_key(r)?;
            let on = r.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            Some((int(r, "order").unwrap_or(0), (key, on, text(r, "custom_title").unwrap_or_default())))
        })
        .collect();
    rows.sort_by_key(|r| r.0);
    rows.into_iter().map(|r| r.1).collect()
}

pub fn server() -> String {
    std::env::var("NUVIO_RS_SERVER").ok().filter(|_| cfg!(debug_assertions)).unwrap_or_else(|| OFFICIAL.into())
}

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
    pub collections: Option<Vec<Value>>,
    pub rows: Vec<HomeRow>,
    pub show_type: Option<bool>,
    pub hide_unreleased: Option<bool>,
    pub tmdb_key: Option<String>,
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
            let body = res.bytes().await?;
            return Ok(if body.is_empty() { Value::Null } else { serde_json::from_slice(&body)? });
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
        let (collections, home, keys) = tokio::join!(
            self.pull_rpc("collections", json!({"p_profile_id": id})),
            self.raw_home(id),
            self.pull_rpc("provider_credentials", json!({"p_profile_id": id})),
        );
        let home = home.unwrap_or_default();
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
                        key: text(p, "progress_key").unwrap_or_default(),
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
            collections: collections.ok().map(|c| c.first().map(|c| list(c, "collections_json").to_vec()).unwrap_or_default()),
            rows: home_rows(&home),
            show_type: home.get("show_catalog_type").and_then(Value::as_bool),
            hide_unreleased: home.get("hide_unreleased_content").and_then(Value::as_bool),
            tmdb_key: keys.ok().and_then(|k| k.iter().find(|k| text(k, "provider").is_some_and(|p| p.eq_ignore_ascii_case("tmdb"))).and_then(|k| text(k.get("credential_json")?, "api_key"))),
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

    async fn raw_addons(&self, profile: i64) -> Result<Vec<Value>> {
        match self.call(Method::GET, &format!("addons?select=*&profile_id=eq.{profile}&order=sort_order.asc"), None).await? {
            Value::Array(rows) => Ok(rows),
            _ => bail!("Nuvio's addon list couldn't be read"),
        }
    }

    async fn raw_collections(&self, profile: i64) -> Result<Vec<Value>> {
        let rows = self.pull_rpc("collections", json!({"p_profile_id": profile})).await?;
        match rows.first().map(|c| &c["collections_json"]) {
            None | Some(Value::Null) => Ok(vec![]),
            Some(Value::Array(all)) => Ok(all.clone()),
            _ => bail!("Nuvio's collections couldn't be read"),
        }
    }

    async fn raw_home(&self, profile: i64) -> Result<Value> {
        let rows = self.pull_rpc("home_catalog_settings", json!({"p_profile_id": profile, "p_platform": HOME})).await?;
        match rows.first().map(|h| &h["settings_json"]) {
            None | Some(Value::Null) => Ok(json!({})),
            Some(home @ Value::Object(_)) => Ok(home.clone()),
            _ => bail!("Nuvio's Home settings couldn't be read"),
        }
    }

    async fn send(&self, profile: i64, client: &str, name: &str, field: &str, rows: &[Value]) -> Result<()> {
        let mut body = json!({"p_profile_id": profile, "p_origin_client_id": client});
        body[field] = json!(rows);
        self.call(Method::POST, &format!("rpc/{name}"), Some(&body)).await?;
        Ok(())
    }

    async fn send_addons(&self, profile: i64, client: &str, rows: &[Value]) -> Result<()> {
        let rows: Vec<Value> = rows
            .iter()
            .enumerate()
            .map(|(i, a)| json!({"url": a["url"], "name": text(a, "name").unwrap_or_default(), "enabled": a["enabled"] != json!(false), "sort_order": i}))
            .collect();
        self.send(profile, client, "sync_push_addons", "p_addons", &rows).await
    }

    pub async fn restore(&self, profile: &Profile, client: &str, saved: &Value) -> Result<Restored> {
        let id = profile.index;
        let now = self.backup(id).await?;
        let missing = |kind: &str, keys: &[&str]| -> Vec<Value> {
            let key = |row: &Value| keys.iter().map(|k| row.get(*k).cloned().unwrap_or_default()).collect::<Vec<_>>();
            let have: HashSet<_> = list(&now, kind).iter().map(key).collect();
            list(saved, kind).iter().filter(|row| !have.contains(&key(row))).cloned().collect()
        };
        let pick = |rows: &[Value], keys: &[&str]| -> Vec<Value> {
            rows.iter().map(|row| Value::Object(keys.iter().map(|k| (k.to_string(), row.get(*k).cloned().unwrap_or_default())).collect())).collect()
        };
        let library = missing("library", &["content_id"]);
        let progress = missing("progress", &["progress_key", "content_id", "season", "episode"]);
        let watched = missing("watched", &["content_id", "season", "episode"]);
        for (name, field, rows) in [
            ("sync_push_library_items", "p_items", pick(&library, &["content_id", "content_type", "name", "poster", "poster_shape", "background", "logo", "description", "release_info", "imdb_rating", "genres", "addon_base_url", "added_at", "status", "status_updated_at"])),
            ("sync_push_watch_progress", "p_entries", pick(&progress, &["content_id", "content_type", "video_id", "season", "episode", "position", "duration", "last_watched", "progress_key"])),
            ("sync_push_watched_items", "p_items", pick(&watched, &["content_id", "content_type", "title", "season", "episode", "watched_at"])),
        ] {
            for batch in rows.chunks(500) {
                self.send(id, client, name, field, batch).await?;
            }
        }
        let have: Vec<String> = list(&now, "addons").iter().filter_map(|a| Some(normalize_url(&text(a, "url")?))).collect();
        let addons: Vec<Value> = list(saved, "addons").iter().filter(|a| !profile.primary_addons && text(a, "url").is_some_and(|u| !have.contains(&normalize_url(&u)))).cloned().collect();
        if !addons.is_empty() {
            self.send_addons(id, client, &[list(&now, "addons"), &addons].concat()).await?;
        }
        let collections = missing("collections", &["id"]);
        if !collections.is_empty() {
            self.send(id, client, "sync_push_collections", "p_collections_json", &[list(&now, "collections"), &collections].concat()).await?;
        }
        Ok(Restored {
            count: library.len() + progress.len() + watched.len() + addons.len() + collections.len(),
            ids: [library, progress, watched].concat().iter().filter_map(|r| text(r, "content_id")).collect(),
            urls: addons.iter().filter_map(|a| Some(normalize_url(&text(a, "url")?))).collect(),
        })
    }

    pub async fn backup(&self, profile: i64) -> Result<Value> {
        let (home, addons, collections, library, progress, watched) = tokio::try_join!(
            self.raw_home(profile),
            self.raw_addons(profile),
            self.raw_collections(profile),
            self.pages(|page| ("library", json!({"p_profile_id": profile, "p_limit": 500, "p_offset": page * 500})), 500),
            self.pull_rpc("watch_progress", json!({"p_profile_id": profile})),
            self.pages(|page| ("watched_items", json!({"p_profile_id": profile, "p_page": page + 1, "p_page_size": 1000})), 1000),
        )?;
        Ok(json!({"profile": profile, "library": library, "progress": progress, "watched": watched, "addons": addons, "collections": collections, "home": home}))
    }

    pub async fn push(&self, profile: i64, client: &str, changes: &[Change]) -> Result<()> {
        let mut groups: [(&str, &str, Vec<Value>); 6] = [
            ("sync_push_library_items", "p_items", vec![]),
            ("sync_delete_library_items", "p_keys", vec![]),
            ("sync_push_watch_progress", "p_entries", vec![]),
            ("sync_delete_watch_progress", "p_keys", vec![]),
            ("sync_push_watched_items", "p_items", vec![]),
            ("sync_delete_watched_items", "p_keys", vec![]),
        ];
        for change in changes {
            let (group, row) = match change {
                Change::Save { meta: m, at } => (0, json!({
                    "content_id": m.id, "content_type": m.kind, "name": m.name, "poster": m.poster, "poster_shape": "POSTER",
                    "background": m.background, "logo": m.logo, "description": m.description, "release_info": m.release_info,
                    "imdb_rating": m.rating.as_ref().and_then(|r| r.parse::<f32>().ok()), "genres": m.genres,
                    "addon_base_url": null, "added_at": at, "status": null, "status_updated_at": null,
                })),
                Change::Unsave { id, kind } => (1, json!({"content_id": id, "content_type": kind})),
                Change::Progress(p) => (2, json!({
                    "content_id": p.content_id, "content_type": p.kind, "video_id": p.video_id, "season": p.season, "episode": p.episode,
                    "position": p.position_ms, "duration": p.duration_ms, "last_watched": p.updated_ms, "progress_key": p.server_key(),
                })),
                Change::DropProgress { key, .. } => (3, json!(key)),
                Change::Watched { id, kind, title, season, episode, at } => (4, json!({
                    "content_id": id, "content_type": kind, "title": title, "season": season, "episode": episode, "watched_at": at,
                })),
                Change::Unwatched { id, season, episode } => (5, json!({"content_id": id, "season": season, "episode": episode})),
                Change::Addon { .. } | Change::DropAddon { .. } | Change::Collection { .. } | Change::DropCollection { .. } | Change::CollectionOrder { .. } | Change::Home { .. } => continue,
            };
            groups[group].2.push(row);
        }
        for (name, field, rows) in &groups {
            for batch in rows.chunks(500) {
                self.send(profile, client, name, field, batch).await?;
            }
        }
        if changes.iter().any(Change::is_addon) {
            let rows = self.raw_addons(profile).await?;
            let merged = merge_addons(rows.clone(), changes);
            if merged != rows {
                self.send_addons(profile, client, &merged).await?;
            }
        }
        if changes.iter().any(Change::is_collection) {
            let rows = self.raw_collections(profile).await?;
            let changed = collections::change(rows.clone(), changes);
            if changed != rows {
                self.send(profile, client, "sync_push_collections", "p_collections_json", &changed).await?;
            }
        }
        if let Some(change) = changes.iter().find(|c| c.is_home()) {
            let old = self.raw_home(profile).await?;
            let new = merge_home(&old, change);
            if new != old {
                let body = json!({"p_profile_id": profile, "p_platform": HOME, "p_settings_json": new, "p_origin_client_id": client});
                self.call(Method::POST, "rpc/sync_push_home_catalog_settings", Some(&body)).await?;
            }
        }
        Ok(())
    }

    pub async fn verify_pin(&self, profile: i64, pin: &str) -> Result<std::result::Result<(), String>> {
        let answer = self.call(Method::POST, "rpc/verify_profile_pin", Some(&json!({"p_profile_id": profile, "p_pin": pin}))).await?;
        let row = answer.get(0).unwrap_or(&answer);
        Ok(match int(row, "retry_after_seconds") {
            _ if flag(row, "unlocked") => Ok(()),
            Some(wait) if wait > 0 => Err(format!("Too many tries. Wait {wait} seconds.")),
            _ => Err("Wrong PIN.".into()),
        })
    }
}
