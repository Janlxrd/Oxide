use crate::about::{self, About};
use crate::json::{flag, int, list, text, texts};
use crate::seasons::{Posters, from_addon};
use crate::stream::{Stream, Subtitle};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

const MAX_BODY: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Resource {
    pub name: String,
    pub types: Option<Vec<String>>,
    pub id_prefixes: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub extras: Vec<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    pub required: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub url: String,
    pub id: String,
    pub name: String,
    pub logo: Option<String>,
    pub types: Vec<String>,
    pub id_prefixes: Vec<String>,
    pub resources: Vec<Resource>,
    pub catalogs: Vec<Catalog>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Video {
    pub id: String,
    pub title: String,
    pub season: i64,
    pub episode: i64,
    pub released: Option<String>,
    pub overview: Option<String>,
    pub thumbnail: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub logo: Option<String>,
    pub description: Option<String>,
    pub release_info: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<String>,
    pub rating: Option<String>,
    pub runtime: Option<String>,
    pub genres: Vec<String>,
    pub videos: Vec<Video>,
    #[serde(default)]
    pub season_posters: Posters,
    #[serde(default, skip_serializing_if = "About::is_empty")]
    pub about: About,
}

pub fn normalize_url(input: &str) -> String {
    let url = input.trim();
    let url = match url.strip_prefix("stremio://") {
        Some(rest) => format!("https://{rest}"),
        None => url.to_string(),
    };
    let (path, query) = url.split_once('?').map_or((url.as_str(), None), |(p, q)| (p, Some(q)));
    let path = path.trim_end_matches('/');
    let path = if path.ends_with("/manifest.json") { path.to_string() } else { format!("{path}/manifest.json") };
    match query {
        Some(q) if !q.is_empty() => format!("{path}?{q}"),
        _ => path,
    }
}

pub fn encode_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn resource_url(manifest_url: &str, resource: &str, kind: &str, id: &str, extra: &[(&str, &str)]) -> String {
    let (path, query) = manifest_url.split_once('?').unwrap_or((manifest_url, ""));
    let base = path.strip_suffix("/manifest.json").unwrap_or(path);
    let mut url = format!("{base}/{resource}/{}/{}", encode_segment(kind), encode_segment(id));
    if !extra.is_empty() {
        let pairs: Vec<_> = extra.iter().map(|(k, v)| format!("{k}={}", encode_segment(v))).collect();
        url.push('/');
        url.push_str(&pairs.join("&"));
    }
    url.push_str(".json");
    if !query.is_empty() {
        url.push('?');
        url.push_str(query);
    }
    url
}

impl Manifest {
    pub fn parse(url: &str, v: &Value) -> Result<Self> {
        let id = text(v, "id").ok_or_else(|| anyhow!("manifest has no id"))?;
        let resources = list(v, "resources")
            .iter()
            .filter_map(|r| match r {
                Value::String(name) => Some(Resource { name: name.clone(), types: None, id_prefixes: None }),
                Value::Object(_) => Some(Resource {
                    name: text(r, "name")?,
                    types: r.get("types").and_then(Value::as_array).map(|_| texts(r, "types")),
                    id_prefixes: r.get("idPrefixes").and_then(Value::as_array).map(|_| texts(r, "idPrefixes")),
                }),
                _ => None,
            })
            .collect();
        let catalogs = list(v, "catalogs")
            .iter()
            .filter_map(|c| {
                let (id, kind) = (text(c, "id")?, text(c, "type")?);
                let mut extras = texts(c, "extraSupported");
                let mut required = texts(c, "extraRequired");
                let mut genres = vec![];
                for e in list(c, "extra") {
                    if let Some(name) = text(e, "name") {
                        if name == "genre" {
                            genres = texts(e, "options");
                        }
                        if flag(e, "isRequired") {
                            required.push(name.clone());
                        }
                        extras.push(name);
                    }
                }
                Some(Catalog { name: text(c, "name").unwrap_or_else(|| id.clone()), id, kind, extras, genres, required })
            })
            .collect();
        Ok(Self {
            url: url.to_string(),
            name: text(v, "name").unwrap_or_else(|| id.clone()),
            id,
            logo: text(v, "logo"),
            types: texts(v, "types"),
            id_prefixes: texts(v, "idPrefixes"),
            resources,
            catalogs,
        })
    }

    pub fn supports(&self, resource: &str, kind: &str, id: &str) -> bool {
        self.resources.iter().filter(|r| r.name == resource).any(|r| {
            let types = r.types.as_ref().unwrap_or(&self.types);
            let prefixes = r.id_prefixes.as_ref().unwrap_or(&self.id_prefixes);
            (types.is_empty() || types.iter().any(|t| t == kind))
                && (prefixes.is_empty() || prefixes.iter().any(|p| id.starts_with(p.as_str())))
        })
    }

    pub fn home_catalogs(&self) -> impl Iterator<Item = &Catalog> {
        self.catalogs.iter().filter(|c| c.required.is_empty())
    }

    pub fn search_catalogs(&self) -> impl Iterator<Item = &Catalog> {
        self.catalogs
            .iter()
            .filter(|c| c.extras.iter().any(|e| e == "search") && c.required.iter().all(|r| r == "search"))
    }
}

impl Meta {
    pub fn parse(v: &Value) -> Option<Self> {
        let id = text(v, "id").or_else(|| text(v, "imdb_id"))?;
        let mut videos: Vec<Video> = list(v, "videos")
            .iter()
            .filter_map(|x| {
                let episode = int(x, "episode").or_else(|| int(x, "number")).unwrap_or(0);
                Some(Video {
                    id: text(x, "id")?,
                    title: text(x, "title").or_else(|| text(x, "name")).unwrap_or_else(|| format!("Episode {episode}")),
                    season: int(x, "season").unwrap_or(0),
                    episode,
                    released: text(x, "released").or_else(|| text(x, "firstAired")),
                    overview: text(x, "overview").or_else(|| text(x, "description")),
                    thumbnail: text(x, "thumbnail"),
                })
            })
            .collect();
        videos.sort_by_key(|x| (x.season == 0, x.season, x.episode));
        let mut genres = texts(v, "genres");
        if genres.is_empty() {
            genres = texts(v, "genre");
        }
        Some(Self {
            name: text(v, "name").unwrap_or_else(|| id.clone()),
            id,
            kind: text(v, "type").unwrap_or_default(),
            poster: text(v, "poster"),
            background: text(v, "background"),
            logo: text(v, "logo"),
            description: text(v, "description"),
            release_info: text(v, "releaseInfo").or_else(|| text(v, "year")),
            released: text(v, "released"),
            rating: text(v, "imdbRating"),
            runtime: text(v, "runtime"),
            genres,
            season_posters: from_addon(v, &videos),
            about: about::from_addon(v),
            videos,
        })
    }

    pub fn next_video(&self, video_id: &str) -> Option<&Video> {
        let at = self.videos.iter().position(|v| v.id == video_id)?;
        self.videos[at + 1..].iter().find(|v| v.season != 0)
    }
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
}

impl Client {
    pub fn new(http: reqwest::Client) -> Self {
        Self { http }
    }

    async fn get(&self, url: &str, timeout: u64) -> Result<Value> {
        let run = async {
            let mut res = self.http.get(url).send().await?;
            if !res.status().is_success() {
                bail!("HTTP {}", res.status().as_u16());
            }
            let mut body = Vec::new();
            while let Some(chunk) = res.chunk().await? {
                if body.len() + chunk.len() > MAX_BODY {
                    bail!("response is too large");
                }
                body.extend_from_slice(&chunk);
            }
            serde_json::from_slice(&body).map_err(|_| anyhow!("response is not valid JSON"))
        };
        match tokio::time::timeout(Duration::from_secs(timeout), run).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(match e.downcast::<reqwest::Error>() {
                Ok(e) => anyhow!("{}", e.without_url()),
                Err(e) => e,
            }),
            Err(_) => bail!("no answer within {timeout} s"),
        }
    }

    pub async fn manifest(&self, url: &str) -> Result<Manifest> {
        let url = normalize_url(url);
        Manifest::parse(&url, &self.get(&url, 15).await?)
    }

    pub async fn catalog(&self, m: &Manifest, c: &Catalog, extra: &[(&str, &str)]) -> Result<Vec<Meta>> {
        let v = self.get(&resource_url(&m.url, "catalog", &c.kind, &c.id, extra), 20).await?;
        Ok(list(&v, "metas")
            .iter()
            .filter_map(Meta::parse)
            .map(|mut meta| {
                if meta.kind.is_empty() {
                    meta.kind = c.kind.clone();
                }
                meta
            })
            .collect())
    }

    pub async fn meta(&self, m: &Manifest, kind: &str, id: &str) -> Result<Meta> {
        let v = self.get(&resource_url(&m.url, "meta", kind, id, &[]), 20).await?;
        let mut meta = v.get("meta").and_then(Meta::parse).ok_or_else(|| anyhow!("no details for this title"))?;
        if meta.kind.is_empty() {
            meta.kind = kind.to_string();
        }
        Ok(meta)
    }

    pub async fn streams(&self, m: &Manifest, kind: &str, id: &str) -> Result<Vec<Stream>> {
        let v = self.get(&resource_url(&m.url, "stream", kind, id, &[]), 45).await?;
        Ok(list(&v, "streams").iter().filter_map(|s| Stream::parse(s, &m.name)).collect())
    }

    pub async fn subtitles(&self, m: &Manifest, kind: &str, id: &str) -> Result<Vec<Subtitle>> {
        let v = self.get(&resource_url(&m.url, "subtitles", kind, id, &[]), 20).await?;
        Ok(list(&v, "subtitles").iter().filter_map(Subtitle::parse).map(|s| Subtitle { addon: m.name.clone(), ..s }).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn urls_keep_config_query_and_encode_ids() {
        assert_eq!(
            resource_url("https://a.b/cfg/manifest.json?k=1", "stream", "series", "tt1:2:3", &[]),
            "https://a.b/cfg/stream/series/tt1%3A2%3A3.json?k=1"
        );
        assert_eq!(
            resource_url("https://a.b/manifest.json", "catalog", "movie", "top", &[("search", "a & b"), ("skip", "100")]),
            "https://a.b/catalog/movie/top/search=a%20%26%20b&skip=100.json"
        );
    }

    #[test]
    fn normalizes_pasted_urls() {
        assert_eq!(normalize_url(" stremio://a.b/x/manifest.json "), "https://a.b/x/manifest.json");
        assert_eq!(normalize_url("https://a.b/x/"), "https://a.b/x/manifest.json");
        assert_eq!(normalize_url("https://a.b/manifest.json?t=1"), "https://a.b/manifest.json?t=1");
    }

    #[test]
    fn resource_rules_override_manifest_rules() {
        let m = Manifest::parse("u", &json!({"id":"x","types":["movie"],"idPrefixes":["tt"],
            "resources":["meta",{"name":"stream","types":["series"],"idPrefixes":["kitsu:"]}, 5]})).unwrap();
        assert!(m.supports("meta", "movie", "tt1"));
        assert!(!m.supports("meta", "movie", "kitsu:1"));
        assert!(m.supports("stream", "series", "kitsu:1"));
        assert!(!m.supports("stream", "movie", "tt1"));
    }

    #[test]
    fn required_extras_hide_a_catalog_from_home() {
        let m = Manifest::parse("u", &json!({"id":"x","catalogs":[
            {"type":"movie","id":"a","extra":[{"name":"search","isRequired":true}]},
            {"type":"movie","id":"b","extra":[{"name":"genre"}]},
            {"type":"movie"}]})).unwrap();
        assert_eq!(m.home_catalogs().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b"]);
        assert_eq!(m.search_catalogs().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["a"]);
    }

    #[test]
    fn meta_survives_loose_types_and_orders_episodes() {
        let m = Meta::parse(&json!({"id":"tt1","name":"Show","imdbRating":8.1,"genres":null,"videos":[
            {"id":"s","season":0,"episode":1},{"id":"b","season":1,"number":"2"},{"id":"a","season":1,"episode":1},{"season":1}]})).unwrap();
        assert_eq!(m.rating.as_deref(), Some("8.1"));
        assert_eq!(m.videos.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["a", "b", "s"]);
        assert_eq!(m.next_video("a").unwrap().id, "b");
        assert!(m.next_video("b").is_none());
    }
}
