use crate::json::{int, list, text};
use anyhow::{Result, anyhow, bail};
use reqwest::{Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Service {
    TorBox,
    RealDebrid,
    Premiumize,
}

pub const SERVICES: [Service; 3] = [Service::TorBox, Service::RealDebrid, Service::Premiumize];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub id: String,
    pub service: Service,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub accounts: Vec<Saved>,
    pub off: bool,
}

#[derive(Clone)]
pub struct Debrid {
    pub http: Client,
    pub base: String,
    pub service: Service,
    pub key: String,
}

pub struct Wanted {
    pub hash: String,
    pub trackers: Vec<String>,
    pub filename: Option<String>,
    pub file_idx: Option<i64>,
    pub episode: Option<(i64, i64)>,
}

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Service::TorBox => "TorBox",
            Service::RealDebrid => "Real-Debrid",
            Service::Premiumize => "Premiumize",
        }
    }

    pub fn key_page(self) -> &'static str {
        match self {
            Service::TorBox => "torbox.app/settings",
            Service::RealDebrid => "real-debrid.com/apitoken",
            Service::Premiumize => "premiumize.me/account",
        }
    }

    pub fn knows_ready(self) -> bool {
        self != Service::RealDebrid
    }

    pub fn server(self) -> String {
        std::env::var("NUVIO_RS_DEBRID").ok().filter(|_| cfg!(debug_assertions)).unwrap_or_else(|| {
            match self {
                Service::TorBox => "https://api.torbox.app/v1/api",
                Service::RealDebrid => "https://api.real-debrid.com/rest/1.0",
                Service::Premiumize => "https://www.premiumize.me/api",
            }
            .into()
        })
    }
}

const VIDEO: [&str; 10] = [".mp4", ".mkv", ".webm", ".avi", ".mov", ".m4v", ".ts", ".m2ts", ".wmv", ".flv"];

fn is_video(path: &str) -> bool {
    let path = path.to_lowercase();
    VIDEO.iter().any(|e| path.ends_with(e))
}

fn base(path: &str) -> String {
    path.replace('\\', "/").rsplit('/').next().unwrap_or_default().trim().replace(" & ", " and ").to_lowercase()
}

fn stem(name: &str) -> &str {
    VIDEO.iter().find_map(|e| name.strip_suffix(e)).unwrap_or(name)
}

fn number(s: &str) -> Option<(i64, &str)> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    Some((s[..end].parse().ok()?, &s[end..]))
}

fn is_episode(name: &str, season: i64, episode: i64) -> bool {
    name.char_indices().any(|(i, _)| {
        if name[..i].chars().next_back().is_some_and(char::is_alphanumeric) {
            return false;
        }
        let at = &name[i..];
        let found = match at.strip_prefix('s') {
            Some(rest) => number(rest).and_then(|(s, r)| Some((s, number(r.strip_prefix('e')?)?.0))),
            None => number(at).and_then(|(s, r)| Some((s, number(r.strip_prefix('x')?)?.0))),
        };
        found == Some((season, episode))
    })
}

fn choose(files: &[(String, i64)], want: &Wanted) -> Option<usize> {
    let playable: Vec<usize> = (0..files.len()).filter(|i| is_video(&files[*i].0)).collect();
    let only = |found: Vec<usize>| (found.len() == 1).then(|| found[0]);
    let matching = |fits: &dyn Fn(&str) -> bool| playable.iter().copied().filter(|i| fits(&base(&files[*i].0))).collect::<Vec<_>>();
    if let Some(name) = want.filename.as_deref().map(base).filter(|n| !n.is_empty()) {
        if let Some(i) = only(matching(&|f| f == name)).or_else(|| only(matching(&|f| stem(f) == name))) {
            return Some(i);
        }
    }
    if let Some((season, episode)) = want.episode {
        let found = matching(&|f| is_episode(f, season, episode));
        if !found.is_empty() {
            return only(found);
        }
        return only(playable).filter(|_| want.filename.is_none());
    }
    let given = want.file_idx.and_then(|i| usize::try_from(i).ok()).filter(|i| playable.contains(i));
    given.or_else(|| playable.iter().copied().max_by_key(|i| files[*i].1))
}

fn magnet(want: &Wanted) -> String {
    let mut url = reqwest::Url::parse("magnet:").unwrap();
    url.query_pairs_mut().extend_pairs(want.trackers.iter().map(|t| ("tr", t)));
    let trackers = url.query().filter(|q| !q.is_empty()).map(|q| format!("&{q}")).unwrap_or_default();
    format!("magnet:?xt=urn:btih:{}{trackers}", want.hash)
}

impl Debrid {
    fn name(&self) -> &'static str {
        self.service.name()
    }

    async fn send(&self, req: RequestBuilder) -> Result<Value> {
        let res = req.bearer_auth(&self.key).timeout(Duration::from_secs(25)).send().await;
        let res = res.map_err(|e| anyhow!("Couldn't reach {}{}", self.name(), if e.is_timeout() { " in time" } else { "" }))?;
        let status = res.status().as_u16();
        let body: Value = res.json().await.unwrap_or(Value::Null);
        match status {
            200..=299 => {}
            401 | 403 => bail!("{} didn't accept your key", self.name()),
            429 => bail!("{} is getting too many requests. Try again in a minute", self.name()),
            _ => bail!(self.not_ready()),
        }
        let failed = body.get("success") == Some(&json!(false)) || body.get("status") == Some(&json!("error"));
        if failed { bail!(self.not_ready()) } else { Ok(body) }
    }

    fn not_ready(&self) -> String {
        format!("{} doesn't have this file ready", self.name())
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.http.get(format!("{}{path}", self.base))
    }

    fn post(&self, path: &str) -> RequestBuilder {
        self.http.post(format!("{}{path}", self.base))
    }

    pub async fn check_key(&self) -> Result<()> {
        let path = match self.service {
            Service::TorBox => "/user/me",
            Service::RealDebrid => "/user",
            Service::Premiumize => "/account/info",
        };
        match self.send(self.get(path)).await {
            Ok(v) if v.is_object() => Ok(()),
            Err(e) if e.to_string() != self.not_ready() => Err(e),
            _ => bail!("{} didn't accept your key", self.name()),
        }
    }

    pub async fn ready(&self, hashes: &[String]) -> Result<HashMap<String, bool>> {
        let mut out = HashMap::new();
        for some in hashes.chunks(100) {
            match self.service {
                Service::RealDebrid => {}
                Service::TorBox => {
                    let got = self.send(self.post("/torrents/checkcached?format=object").json(&json!({ "hashes": some }))).await?;
                    let have: Vec<String> = got.get("data").and_then(Value::as_object).map(|d| d.keys().map(|k| k.to_lowercase()).collect()).unwrap_or_default();
                    out.extend(some.iter().map(|h| (h.clone(), have.contains(h))));
                }
                Service::Premiumize => {
                    let form: Vec<_> = some.iter().map(|h| ("items[]", h)).collect();
                    let got = self.send(self.post("/cache/check").form(&form)).await?;
                    let have = list(&got, "response");
                    if have.len() != some.len() {
                        bail!("Couldn't read the answer from Premiumize");
                    }
                    out.extend(some.iter().zip(have).map(|(h, v)| (h.clone(), v.as_bool().unwrap_or(false))));
                }
            }
        }
        Ok(out)
    }

    pub async fn link(&self, want: &Wanted) -> Result<String> {
        let url = match self.service {
            Service::TorBox => self.torbox(want).await?,
            Service::RealDebrid => self.real_debrid(want).await?,
            Service::Premiumize => self.premiumize(want).await?,
        };
        let own = cfg!(debug_assertions) && url.starts_with("http://127.0.0.1");
        if url.starts_with("https://") || own { Ok(url) } else { bail!(self.not_ready()) }
    }

    fn pick(&self, files: &[(String, i64)], want: &Wanted) -> Result<usize> {
        choose(files, want).ok_or_else(|| anyhow!("Couldn't tell which file in this torrent is the right one"))
    }

    async fn torbox(&self, want: &Wanted) -> Result<String> {
        let form = reqwest::multipart::Form::new().text("magnet", magnet(want)).text("add_only_if_cached", "true").text("allow_zip", "false");
        let made = self.send(self.post("/torrents/createtorrent").multipart(form)).await?;
        let id = made.get("data").and_then(|d| int(d, "torrent_id")).ok_or_else(|| anyhow!(self.not_ready()))?.to_string();
        let got = self.send(self.get("/torrents/mylist").query(&[("id", id.as_str()), ("bypass_cache", "true")])).await?;
        let all = got.get("data").map(|d| list(d, "files")).unwrap_or_default();
        let files: Vec<_> = all.iter().map(|f| (text(f, "name").or_else(|| text(f, "short_name")).unwrap_or_default(), int(f, "size").unwrap_or(0))).collect();
        let file = int(&all[self.pick(&files, want)?], "id").ok_or_else(|| anyhow!(self.not_ready()))?.to_string();
        let link = self.send(self.get("/torrents/requestdl").query(&[("token", self.key.as_str()), ("torrent_id", &id), ("file_id", &file), ("redirect", "false")])).await?;
        text(&link, "data").ok_or_else(|| anyhow!(self.not_ready()))
    }

    async fn real_debrid(&self, want: &Wanted) -> Result<String> {
        let made = self.send(self.post("/torrents/addMagnet").form(&[("magnet", magnet(want))])).await?;
        let id = text(&made, "id").filter(|id| id.chars().all(char::is_alphanumeric)).ok_or_else(|| anyhow!(self.not_ready()))?;
        let got = self.real_debrid_link(&id, want).await;
        if got.is_err() {
            let _ = self.send(self.http.delete(format!("{}/torrents/delete/{id}", self.base))).await;
        }
        got
    }

    async fn real_debrid_info(&self, id: &str, status: &str) -> Result<Value> {
        for _ in 0..6 {
            let info = self.send(self.get(&format!("/torrents/info/{id}"))).await?;
            match text(&info, "status").unwrap_or_default() {
                s if s == status => return Ok(info),
                s if ["magnet_conversion", "waiting_files_selection", "queued", "compressing"].contains(&s.as_str()) => {}
                _ => break,
            }
            tokio::time::sleep(Duration::from_millis(700)).await;
        }
        bail!(self.not_ready())
    }

    async fn real_debrid_link(&self, id: &str, want: &Wanted) -> Result<String> {
        let info = self.real_debrid_info(id, "waiting_files_selection").await?;
        let all = list(&info, "files");
        let files: Vec<_> = all.iter().map(|f| (text(f, "path").unwrap_or_default(), int(f, "bytes").unwrap_or(0))).collect();
        let file = int(&all[self.pick(&files, want)?], "id").ok_or_else(|| anyhow!(self.not_ready()))?;
        self.send(self.post(&format!("/torrents/selectFiles/{id}")).form(&[("files", file.to_string())])).await?;
        let info = self.real_debrid_info(id, "downloaded").await?;
        let link = list(&info, "links").first().and_then(Value::as_str).ok_or_else(|| anyhow!(self.not_ready()))?;
        let got = self.send(self.post("/unrestrict/link").form(&[("link", link)])).await?;
        text(&got, "download").ok_or_else(|| anyhow!(self.not_ready()))
    }

    async fn premiumize(&self, want: &Wanted) -> Result<String> {
        let got = self.send(self.post("/transfer/directdl").form(&[("src", magnet(want))])).await?;
        let all: Vec<&Value> = list(&got, "content").iter().filter(|f| text(f, "link").is_some()).collect();
        if all.is_empty() {
            bail!(self.not_ready());
        }
        let files: Vec<_> = all.iter().map(|f| (text(f, "path").unwrap_or_default(), int(f, "size").unwrap_or(0))).collect();
        text(all[self.pick(&files, want)?], "link").ok_or_else(|| anyhow!(self.not_ready()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn want(filename: Option<&str>, file_idx: Option<i64>, episode: Option<(i64, i64)>) -> Wanted {
        Wanted { hash: "abc".into(), trackers: vec!["udp://t:1/a".into()], filename: filename.map(Into::into), file_idx, episode }
    }

    fn files(names: &[&str]) -> Vec<(String, i64)> {
        names.iter().enumerate().map(|(i, n)| (n.to_string(), i as i64)).collect()
    }

    #[test]
    fn chooses_the_right_file() {
        let show = files(&["P/Show.S01E01.mkv", "P/Show.S01E02.mkv", "P/Show.S01E12.mkv", "P/info.nfo"]);
        assert_eq!(choose(&show, &want(None, None, Some((1, 2)))), Some(1));
        assert_eq!(choose(&show, &want(Some("show.s01e12.mkv"), None, Some((1, 12)))), Some(2));
        assert_eq!(choose(&show, &want(Some("Show.S01E01"), None, None)), Some(0));
        assert_eq!(choose(&show, &want(None, Some(0), Some((1, 3)))), None);
        let film = files(&["Film/sample.mkv", "Film/film.mkv", "Film/readme.txt"]);
        assert_eq!(choose(&film, &want(Some("other.mkv"), None, None)), Some(1));
        assert_eq!(choose(&film, &want(None, Some(0), None)), Some(0));
        assert_eq!(choose(&film, &want(None, Some(2), None)), Some(1));
        assert_eq!(choose(&files(&["a.txt"]), &want(None, None, None)), None);
    }

    #[test]
    fn reads_episode_numbers() {
        assert!(is_episode("show.s01e02e03.mkv", 1, 2) && is_episode("show 1x02.mkv", 1, 2) && is_episode("[g] show s1e2", 1, 2));
        assert!(!is_episode("show.s01e20.mkv", 1, 2) && !is_episode("shows01e02.mkv", 1, 2) && !is_episode("1920x1080", 20, 1080));
    }

    #[test]
    fn magnet_has_the_trackers() {
        assert_eq!(magnet(&want(None, None, None)), "magnet:?xt=urn:btih:abc&tr=udp%3A%2F%2Ft%3A1%2Fa");
        assert_eq!(magnet(&Wanted { trackers: vec![], ..want(None, None, None) }), "magnet:?xt=urn:btih:abc");
    }
}
