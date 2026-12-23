use crate::addon::{Manifest, Catalog, Meta};
use crate::json::{flag, int, list, text};
use crate::store::Change;
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Collection {
    pub id: String,
    pub title: String,
    pub pinned: bool,
    pub rows: bool,
    pub all_tab: bool,
    pub folders: Vec<Folder>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folder {
    pub id: String,
    pub title: String,
    pub cover: Option<String>,
    pub gif: Option<String>,
    pub emoji: Option<String>,
    pub shape: Shape,
    pub hide_title: bool,
    pub sources: Vec<Source>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    #[default]
    Poster,
    Wide,
    Square,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Source {
    Addon { addon: String, kind: String, catalog: String, genre: Option<String> },
    Tmdb(Tmdb),
    Trakt { title: Option<String> },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tmdb {
    pub what: String,
    pub title: Option<String>,
    pub id: Option<i64>,
    pub series: bool,
    pub sort: String,
    pub filters: Value,
}

pub fn parse(v: &Value) -> Vec<Collection> {
    let mut seen = HashSet::new();
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let view = text(c, "viewMode").unwrap_or_default().to_uppercase();
            Some(Collection {
                id: text(c, "id")?,
                title: text(c, "title").unwrap_or_default(),
                pinned: flag(c, "pinToTop"),
                rows: view == "ROWS" || view == "FOLLOW_LAYOUT",
                all_tab: c.get("showAllTab").and_then(Value::as_bool).unwrap_or(true),
                folders: list(c, "folders").iter().filter_map(folder).collect(),
            })
        })
        .filter(|c| !c.folders.is_empty() && seen.insert(c.id.clone()))
        .collect()
}

fn folder(f: &Value) -> Option<Folder> {
    let sources = match list(f, "sources") {
        [] => list(f, "catalogSources"),
        some => some,
    };
    Some(Folder {
        id: text(f, "id")?,
        title: text(f, "title").unwrap_or_default(),
        cover: text(f, "coverImageUrl"),
        gif: text(f, "focusGifUrl"),
        emoji: text(f, "coverEmoji"),
        shape: match text(f, "tileShape").unwrap_or_default().to_lowercase().as_str() {
            "landscape" | "wide" => Shape::Wide,
            "square" => Shape::Square,
            _ => Shape::Poster,
        },
        hide_title: flag(f, "hideTitle"),
        sources: sources.iter().filter_map(source).collect(),
    })
}

pub const TMDB_KINDS: &[(&str, &str)] = &[
    ("LIST", "TMDB list"),
    ("COLLECTION", "Film series"),
    ("COMPANY", "Studio"),
    ("NETWORK", "TV network"),
    ("PERSON", "Actor"),
    ("DIRECTOR", "Director"),
    ("DISCOVER", "Popular on TMDB"),
];

pub const SORTS: &[(&str, &str)] = &[("popularity.desc", "Popular"), ("vote_average.desc", "Top rated"), ("vote_count.desc", "Most votes"), ("primary_release_date.desc", "Newest")];

pub const BLANK_FOLDER: &str = r#"{"title": "", "tileShape": "poster", "hideTitle": false, "sources": [], "catalogSources": []}"#;

pub fn new_id() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::fill(&mut b);
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
    [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-")
}

pub fn new_collection() -> Value {
    serde_json::json!({"id": new_id(), "title": "", "pinToTop": false, "viewMode": "TABBED_GRID", "showAllTab": true, "folders": []})
}

pub fn folder_sources(folder: &Value) -> Vec<Value> {
    let all = list(folder, "sources");
    if all.is_empty() { list(folder, "catalogSources").to_vec() } else { all.to_vec() }
}

pub fn set_sources(folder: &mut Value, all: Vec<Value>) {
    let addon = |s: &&Value| !matches!(text(s, "provider").unwrap_or_default().to_lowercase().as_str(), "tmdb" | "trakt");
    let plain = |s: &Value| {
        let keys = ["addonId", "type", "catalogId", "genre"];
        Value::Object(keys.iter().filter_map(|k| Some((k.to_string(), s.get(*k)?.clone()))).collect())
    };
    folder["catalogSources"] = all.iter().filter(addon).map(plain).collect();
    folder["sources"] = Value::Array(all);
}

pub fn tmdb_number(link: &str) -> Option<i64> {
    let link = link.trim();
    let last = link.split(['?', '#']).next()?.trim_end_matches('/').rsplit('/').find(|p| p.starts_with(|c: char| c.is_ascii_digit()))?;
    last.split('-').next()?.parse().ok().filter(|n| *n > 0)
}

pub fn change(mut rows: Vec<Value>, changes: &[Change]) -> Vec<Value> {
    let is = |row: &Value, id: &str| text(row, "id").as_deref() == Some(id);
    for change in changes {
        match change {
            Change::Collection { id, value } => match rows.iter_mut().find(|r| is(r, id)) {
                Some(row) => *row = value.clone(),
                None => rows.push(value.clone()),
            },
            Change::DropCollection { id } => rows.retain(|r| !is(r, id)),
            Change::CollectionOrder { ids } => rows.sort_by_key(|r| ids.iter().position(|id| is(r, id)).unwrap_or(usize::MAX)),
            _ => {}
        }
    }
    rows
}

fn source(s: &Value) -> Option<Source> {
    match text(s, "provider").unwrap_or_default().to_lowercase().as_str() {
        "tmdb" => Some(Source::Tmdb(Tmdb {
            what: text(s, "tmdbSourceType").unwrap_or_else(|| "DISCOVER".into()).to_uppercase(),
            title: text(s, "title"),
            id: int(s, "tmdbId"),
            series: matches!(text(s, "mediaType").unwrap_or_default().to_lowercase().as_str(), "tv" | "series"),
            sort: text(s, "sortBy").unwrap_or_default(),
            filters: s.get("filters").cloned().unwrap_or_default(),
        })),
        "trakt" => Some(Source::Trakt { title: text(s, "title") }),
        _ => Some(Source::Addon {
            addon: text(s, "addonId")?,
            kind: text(s, "type")?,
            catalog: text(s, "catalogId")?,
            genre: text(s, "genre").filter(|g| !g.eq_ignore_ascii_case("none")),
        }),
    }
}

pub fn find_catalog(manifests: &[Manifest], addon: &str, kind: &str, catalog: &str) -> Option<(Manifest, Catalog)> {
    let pick = |m: &Manifest, id: &str| m.catalogs.iter().find(|c| c.id == id && c.kind == kind).map(|c| (m.clone(), c.clone()));
    let short = catalog.split(',').next().unwrap_or(catalog);
    manifests
        .iter()
        .find(|m| m.id == addon)
        .and_then(|m| pick(m, catalog).or_else(|| pick(m, short)))
        .or_else(|| manifests.iter().find_map(|m| pick(m, catalog)))
}

pub fn merge<'a>(lists: impl Iterator<Item = &'a [Meta]>) -> Vec<Meta> {
    let lists: Vec<&[Meta]> = lists.collect();
    let longest = lists.iter().map(|l| l.len()).max().unwrap_or(0);
    let mut seen = HashSet::new();
    (0..longest)
        .flat_map(|i| lists.iter().filter_map(move |l| l.get(i)))
        .filter(|m| seen.insert((m.kind.clone(), m.id.clone())))
        .cloned()
        .collect()
}

impl Tmdb {
    fn tv(&self) -> bool {
        self.series || self.what == "NETWORK"
    }

    fn sort_by(&self) -> &str {
        match (self.sort.as_str(), self.tv()) {
            ("" | "original", _) => "popularity.desc",
            ("first_air_date.desc", false) => "primary_release_date.desc",
            ("primary_release_date.desc", true) => "first_air_date.desc",
            (other, _) => other,
        }
    }

    pub fn request(&self, page: usize) -> Result<(String, Vec<(&'static str, String)>)> {
        let mut q = vec![("language", "en".to_string())];
        let id = || self.id.ok_or_else(|| anyhow!("This source has no TMDB id"));
        let path = match self.what.as_str() {
            "LIST" => {
                q.push(("page", page.to_string()));
                format!("list/{}", id()?)
            }
            "COLLECTION" => format!("collection/{}", id()?),
            "PERSON" | "DIRECTOR" => format!("person/{}/combined_credits", id()?),
            _ => {
                q.push(("page", page.to_string()));
                q.push(("sort_by", self.sort_by().to_string()));
                self.filter(&mut q);
                format!("discover/{}", if self.tv() { "tv" } else { "movie" })
            }
        };
        Ok((path, q))
    }

    fn filter(&self, q: &mut Vec<(&'static str, String)>) {
        let f = &self.filters;
        let tv = self.tv();
        let own = |what: &str| self.id.filter(|_| self.what == what).map(|i| i.to_string());
        let mut add = |name, value: Option<String>| q.extend(value.map(|v| (name, v)));
        add("with_companies", own("COMPANY").or(text(f, "withCompanies")));
        add("with_networks", own("NETWORK").or(text(f, "withNetworks")));
        for (name, key) in [
            ("without_companies", "withoutCompanies"),
            ("with_genres", "withGenres"),
            ("without_genres", "withoutGenres"),
            ("vote_count.gte", "voteCountGte"),
            ("vote_average.gte", "voteAverageGte"),
            ("vote_average.lte", "voteAverageLte"),
            ("with_original_language", "withOriginalLanguage"),
            ("with_origin_country", "withOriginCountry"),
            ("with_keywords", "withKeywords"),
            ("without_keywords", "withoutKeywords"),
            (if tv { "first_air_date_year" } else { "year" }, "year"),
            (if tv { "first_air_date.gte" } else { "primary_release_date.gte" }, "releaseDateGte"),
            (if tv { "first_air_date.lte" } else { "primary_release_date.lte" }, "releaseDateLte"),
        ] {
            add(name, text(f, key));
        }
        let (with, without) = (text(f, "withWatchProviders"), text(f, "withoutWatchProviders"));
        if with.is_some() || without.is_some() {
            add("watch_region", Some(text(f, "watchRegion").unwrap_or_else(|| "US".into())));
            add("with_watch_monetization_types", with.as_ref().map(|_| "flatrate|free|ads|rent|buy".into()));
            add("with_watch_providers", with);
            add("without_watch_providers", without);
        }
    }

    pub fn read(&self, v: &Value, page: usize) -> (Vec<Meta>, Option<usize>) {
        let director = |x: &&Value| text(x, "job").is_some_and(|j| j.eq_ignore_ascii_case("Director"));
        let wanted = |x: &&Value| text(x, "media_type").as_deref() == Some(if self.series { "tv" } else { "movie" });
        let items: Vec<&Value> = match self.what.as_str() {
            "LIST" => list(v, "items").iter().collect(),
            "COLLECTION" => list(v, "parts").iter().collect(),
            "PERSON" => list(v, "cast").iter().filter(wanted).collect(),
            "DIRECTOR" => list(v, "crew").iter().filter(director).filter(wanted).collect(),
            _ => list(v, "results").iter().collect(),
        };
        let mut found: Vec<(&Value, Meta)> = items
            .into_iter()
            .filter_map(|x| {
                let tv = match self.what.as_str() {
                    "LIST" => text(x, "media_type").as_deref() == Some("tv"),
                    "COLLECTION" => false,
                    _ => self.tv(),
                };
                Some((x, meta(x, tv)?))
            })
            .collect();
        if matches!(self.what.as_str(), "LIST" | "COLLECTION" | "PERSON" | "DIRECTOR") {
            let number = |x: &Value, key: &str| x.get(key).and_then(Value::as_f64).unwrap_or(0.0);
            let date = |x: &Value| text(x, "release_date").or(text(x, "first_air_date")).unwrap_or_default();
            match self.sort.as_str() {
                "vote_average.desc" => found.sort_by(|a, b| number(b.0, "vote_average").total_cmp(&number(a.0, "vote_average")).then_with(|| date(b.0).cmp(&date(a.0)))),
                "vote_count.desc" => found.sort_by(|a, b| number(b.0, "vote_count").total_cmp(&number(a.0, "vote_count"))),
                "primary_release_date.desc" | "first_air_date.desc" => found.sort_by_key(|a| std::cmp::Reverse(date(a.0))),
                _ => {}
            }
        }
        let metas = merge(std::iter::once(found.into_iter().map(|f| f.1).collect::<Vec<_>>().as_slice()));
        let more = !metas.is_empty() && (page as i64) < int(v, "total_pages").unwrap_or(0);
        (metas, more.then_some(page + 1))
    }
}

pub fn meta(x: &Value, tv: bool) -> Option<Meta> {
    let image = |key: &str, size: &str| text(x, key).map(|p| format!("https://image.tmdb.org/t/p/{size}{p}"));
    Some(Meta {
        id: format!("tmdb:{}", int(x, "id")?),
        kind: if tv { "series" } else { "movie" }.into(),
        name: ["title", "name", "original_title", "original_name"].iter().find_map(|k| text(x, k))?,
        poster: image("poster_path", "w500").or(image("backdrop_path", "w780")),
        background: image("backdrop_path", "w1280"),
        description: text(x, "overview"),
        release_info: text(x, if tv { "first_air_date" } else { "release_date" }).map(|d| d.chars().take(4).collect()),
        rating: x.get("vote_average").and_then(Value::as_f64).filter(|r| *r > 0.0).map(|r| format!("{r:.1}")),
        ..Meta::default()
    })
}

pub async fn tmdb(http: &reqwest::Client, base: &str, key: &str, path: &str, query: &[(&str, String)]) -> Result<Value> {
    let got = http.get(format!("{base}/{path}")).query(&[("api_key", key)]).query(query).timeout(std::time::Duration::from_secs(20)).send().await.map_err(|e| e.without_url())?;
    match got.status().as_u16() {
        200 => Ok(got.json().await.map_err(|e| e.without_url())?),
        401 => bail!("TMDB didn't accept your API key"),
        404 => bail!("TMDB doesn't have this list"),
        n => bail!("TMDB answered with HTTP {n}"),
    }
}

pub async fn tmdb_id(http: &reqwest::Client, base: &str, key: &str, kind: &str, id: &str) -> Result<i64> {
    if let Some(n) = id.strip_prefix("tmdb:") {
        return Ok(n.parse()?);
    }
    let found = tmdb(http, base, key, &format!("find/{id}"), &[("external_source", "imdb_id".into())]).await?;
    let list = list(&found, if kind == "series" { "tv_results" } else { "movie_results" });
    list.first().and_then(|s| int(s, "id")).ok_or_else(|| anyhow!("TMDB doesn't have this title"))
}

pub async fn imdb_id(http: &reqwest::Client, base: &str, key: &str, kind: &str, id: &str) -> Result<String> {
    let number = id.trim_start_matches("tmdb:");
    let v = tmdb(http, base, key, &format!("{}/{number}/external_ids", if kind == "series" { "tv" } else { "movie" }), &[]).await?;
    text(&v, "imdb_id").ok_or_else(|| anyhow!("TMDB has no IMDb id for this title"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(m: &[Meta]) -> Vec<&str> {
        m.iter().map(|m| m.name.as_str()).collect()
    }

    #[test]
    fn reads_collections() {
        let got = parse(&json!([
            {"id": "a", "title": "Marvel", "pinToTop": true, "folders": [
                {"id": "f1", "title": "MCU", "tileShape": "LANDSCAPE", "sources": [
                    {"provider": "tmdb", "tmdbSourceType": "COMPANY", "tmdbId": 420, "mediaType": "MOVIE"},
                    {"provider": "trakt", "traktListId": 5, "title": "List"},
                    {"provider": "addon", "addonId": "x"}
                ]},
                {"id": "f2", "title": "Old", "catalogSources": [{"addonId": "c", "type": "movie", "catalogId": "top", "genre": "None"}]}
            ]},
            {"id": "a", "title": "Same id", "folders": [{"id": "z"}]},
            {"id": "b", "title": "Empty", "folders": []}
        ]));
        assert_eq!(got.len(), 1);
        let c = &got[0];
        assert!(c.pinned && c.all_tab && !c.rows);
        assert_eq!(c.folders[0].shape, Shape::Wide);
        assert_eq!(c.folders[0].sources.len(), 2);
        assert_eq!(c.folders[1].sources, [Source::Addon { addon: "c".into(), kind: "movie".into(), catalog: "top".into(), genre: None }]);
        let saved = serde_json::to_string(&got).unwrap();
        assert_eq!(serde_json::from_str::<Vec<Collection>>(&saved).unwrap(), got);
    }

    #[test]
    fn builds_discover_requests() {
        let t = Tmdb { what: "NETWORK".into(), id: Some(213), sort: "primary_release_date.desc".into(), filters: json!({"year": 2020, "withNetworks": "1", "withWatchProviders": "8"}), ..Default::default() };
        let (path, q) = t.request(2).unwrap();
        assert_eq!(path, "discover/tv");
        for want in [("with_networks", "213"), ("sort_by", "first_air_date.desc"), ("first_air_date_year", "2020"), ("page", "2"), ("watch_region", "US")] {
            assert!(q.iter().any(|(k, v)| (*k, v.as_str()) == want), "{want:?} missing in {q:?}");
        }
        assert!(Tmdb { what: "LIST".into(), ..Default::default() }.request(1).is_err());
    }

    #[test]
    fn reads_tmdb_answers() {
        let t = Tmdb { what: "COLLECTION".into(), sort: "primary_release_date.desc".into(), ..Default::default() };
        let (metas, next) = t.read(&json!({"parts": [
            {"id": 1, "title": "First", "release_date": "2002-05-01", "poster_path": "/a.jpg", "vote_average": 7.44},
            {"id": 2, "title": "Second", "release_date": "2004-06-30"},
            {"id": 3}
        ]}), 1);
        assert_eq!(names(&metas), ["Second", "First"]);
        assert_eq!((metas[1].id.as_str(), metas[1].rating.as_deref(), metas[1].release_info.as_deref()), ("tmdb:1", Some("7.4"), Some("2002")));
        assert_eq!(metas[1].poster.as_deref(), Some("https://image.tmdb.org/t/p/w500/a.jpg"));
        assert_eq!(next, None);
        let d = Tmdb { what: "DIRECTOR".into(), ..Default::default() };
        let (metas, _) = d.read(&json!({"crew": [
            {"id": 1, "title": "Directed", "job": "Director", "media_type": "movie"},
            {"id": 2, "title": "Wrote", "job": "Writer", "media_type": "movie"},
            {"id": 3, "name": "Show", "job": "Director", "media_type": "tv"}
        ]}), 1);
        assert_eq!(names(&metas), ["Directed"]);
        let (_, next) = Tmdb { what: "DISCOVER".into(), ..Default::default() }.read(&json!({"results": [{"id": 1, "title": "A"}], "total_pages": 3}), 2);
        assert_eq!(next, Some(3));
    }

    #[test]
    fn edits_keep_everything_else() {
        let rows = vec![json!({"id": "a", "title": "A", "future": 1}), json!({"id": "b"}), json!({"id": "c"})];
        let edit = Change::Collection { id: "b".into(), value: json!({"id": "b", "title": "B"}) };
        let new = Change::Collection { id: "d".into(), value: json!({"id": "d"}) };
        let order = Change::CollectionOrder { ids: vec!["c".into(), "a".into()] };
        let got = change(rows.clone(), &[edit, new, Change::DropCollection { id: "gone".into() }, order]);
        assert_eq!(got, [json!({"id": "c"}), rows[0].clone(), json!({"id": "b", "title": "B"}), json!({"id": "d"})]);
    }

    #[test]
    fn writes_sources_both_ways() {
        let mut f = json!({"id": "f", "catalogSources": [{"addonId": "x", "type": "movie", "catalogId": "top"}]});
        let mut all = folder_sources(&f);
        all.push(json!({"provider": "tmdb", "tmdbId": 5}));
        set_sources(&mut f, all);
        assert_eq!(f["sources"].as_array().unwrap().len(), 2);
        assert_eq!(f["catalogSources"], json!([{"addonId": "x", "type": "movie", "catalogId": "top"}]));
    }

    #[test]
    fn reads_tmdb_links() {
        assert_eq!(tmdb_number("https://www.themoviedb.org/list/8504994-best?language=en"), Some(8504994));
        assert_eq!(tmdb_number("https://www.themoviedb.org/company/420-marvel-studios/movie"), Some(420));
        assert_eq!(tmdb_number(" 213 "), Some(213));
        assert_eq!(tmdb_number("marvel"), None);
        assert_eq!(new_id().len(), 36);
    }

    #[test]
    fn mixes_sources_in_turn() {
        let m = |id: &str| Meta { id: id.into(), kind: "movie".into(), name: id.into(), ..Default::default() };
        let (a, b) = (vec![m("1"), m("2"), m("3")], vec![m("4"), m("1")]);
        assert_eq!(names(&merge([a.as_slice(), b.as_slice()].into_iter())), ["1", "4", "2", "3"]);
    }
}
