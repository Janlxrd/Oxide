use crate::addon::Meta;
use crate::collections::{self, merge, tmdb, tmdb_id};
use crate::json::{flag, int, list, text, texts};
use crate::seasons;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

const PEOPLE: usize = 30;
const TRAILERS: usize = 24;
const SEASONS: i64 = 10;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Person {
    pub id: Option<i64>,
    pub name: String,
    pub role: String,
    pub photo: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Trailer {
    pub key: String,
    pub name: String,
    pub kind: String,
    pub season: Option<i64>,
    pub date: String,
    pub official: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct About {
    pub people: Vec<Person>,
    pub trailers: Vec<Trailer>,
    pub facts: Vec<(String, String)>,
    pub series: String,
    pub films: Vec<Meta>,
    pub alike: Vec<Meta>,
    pub makers: Vec<Maker>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Maker {
    pub id: i64,
    pub name: String,
    pub network: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub name: String,
    pub photo: Option<String>,
    pub text: String,
    pub facts: Vec<(String, String)>,
    pub movies: Vec<Meta>,
    pub shows: Vec<Meta>,
}

fn valid(key: &str) -> bool {
    key.len() == 11 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

impl Trailer {
    pub fn page(&self) -> String {
        format!("https://www.youtube.com/watch?v={}", self.key)
    }

    pub fn pictures(&self) -> Vec<String> {
        ["hq720", "mqdefault"].iter().map(|size| format!("https://i.ytimg.com/vi/{}/{size}.jpg", self.key)).collect()
    }
}

fn join(names: Vec<String>) -> String {
    let mut seen = HashSet::new();
    names.into_iter().filter(|n| seen.insert(n.to_lowercase())).take(4).collect::<Vec<_>>().join(", ")
}

fn names(v: &Value, key: &str) -> Vec<String> {
    let many = texts(v, key);
    if many.is_empty() { text(v, key).into_iter().collect() } else { many }
}

fn facts(all: Vec<(&str, String)>) -> Vec<(String, String)> {
    all.into_iter().filter(|f| !f.1.is_empty()).map(|(k, v)| (k.to_string(), v)).collect()
}

pub fn from_addon(v: &Value) -> About {
    let mut keys: Vec<String> = list(v, "trailers").iter().filter_map(|t| text(t, "source")).collect();
    keys.extend(list(v, "trailerStreams").iter().filter_map(|t| text(t, "ytId")));
    let mut seen = HashSet::new();
    keys.retain(|k| valid(k) && seen.insert(k.clone()));
    let one = keys.len() == 1;
    let trailers = keys.into_iter().enumerate().map(|(i, key)| Trailer { key, name: if one { "Trailer".into() } else { format!("Trailer {}", i + 1) }, ..Default::default() });
    About {
        people: names(v, "cast").into_iter().take(PEOPLE).map(|name| Person { name, ..Default::default() }).collect(),
        trailers: trailers.take(TRAILERS).collect(),
        facts: facts(vec![("Director", join(names(v, "director"))), ("Writer", join(names(v, "writer"))), ("Country", join(names(v, "country"))), ("Awards", text(v, "awards").filter(|a| a != "N/A").unwrap_or_default())]),
        ..Default::default()
    }
}

impl About {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn or(mut self, other: &About) -> About {
        if self.people.is_empty() {
            self.people = other.people.clone();
        }
        if self.trailers.is_empty() {
            self.trailers = other.trailers.clone();
        }
        for f in &other.facts {
            if !self.facts.iter().any(|x| x.0 == f.0) {
                self.facts.push(f.clone());
            }
        }
        self
    }
}

fn image(v: &Value, key: &str) -> Option<String> {
    text(v, key).map(|p| format!("https://image.tmdb.org/t/p/w500{p}"))
}

fn person(v: &Value, role: String) -> Option<Person> {
    Some(Person { id: int(v, "id"), name: text(v, "name")?, role, photo: image(v, "profile_path") })
}

fn crew(v: &Value, credits: &Value, tv: bool) -> Vec<Person> {
    let working = |wanted: fn(&str) -> bool, role: &str| -> Vec<Person> {
        let fits = |c: &&Value| text(c, "job").into_iter().chain(list(c, "jobs").iter().filter_map(|j| text(j, "job"))).any(|j| wanted(&j.to_lowercase()));
        list(credits, "crew").iter().filter(fits).filter_map(|c| person(c, role.into())).collect()
    };
    let first: Vec<Person> = if tv { list(v, "created_by").iter().filter_map(|c| person(c, "Creator".into())).collect() } else { working(|j| j == "director", "Director") };
    let writers = working(|j| j.contains("writer") || j.contains("screenplay"), "Writer");
    first.into_iter().chain(writers).collect()
}

fn cast(credits: &Value) -> Vec<Person> {
    let role = |c: &Value| text(c, "character").or_else(|| text(list(c, "roles").first()?, "character")).unwrap_or_default();
    list(credits, "cast").iter().filter_map(|c| person(c, role(c))).collect()
}

fn people(crew: &[Person], cast: Vec<Person>) -> Vec<Person> {
    let role = crew.first().map(|p| p.role.clone()).unwrap_or_default();
    let mut seen = HashSet::new();
    crew.iter().filter(|p| p.role == role).take(4).cloned().chain(cast).filter(|p| seen.insert((p.name.to_lowercase(), p.role.to_lowercase()))).take(PEOPLE).collect()
}

fn videos(v: &Value, season: Option<i64>) -> Vec<Trailer> {
    let one = |t: &Value| {
        let key = text(t, "key").filter(|k| valid(k) && text(t, "site").is_some_and(|s| s.eq_ignore_ascii_case("youtube")))?;
        let kind = text(t, "type").unwrap_or_else(|| "Trailer".into());
        Some(Trailer { key, name: text(t, "name").unwrap_or_else(|| kind.clone()), kind, season, date: text(t, "published_at").unwrap_or_default(), official: flag(t, "official") })
    };
    list(v, "results").iter().filter_map(one).collect()
}

fn sort_trailers(all: Vec<Trailer>) -> Vec<Trailer> {
    let rank = |t: &Trailer| match t.kind.as_str() {
        "Trailer" => 0,
        "Teaser" => 1,
        _ => 2,
    };
    let mut seen = HashSet::new();
    let mut all: Vec<Trailer> = all.into_iter().filter(|t| seen.insert(t.key.clone())).collect();
    all.sort_by(|a, b| (rank(a), b.season, !a.official).cmp(&(rank(b), a.season, !b.official)).then_with(|| b.date.cmp(&a.date)));
    all.truncate(TRAILERS);
    all
}

fn age(v: &Value, tv: bool) -> String {
    let rows = list(&v[if tv { "content_ratings" } else { "release_dates" }], "results");
    let Some(us) = rows.iter().find(|r| text(r, "iso_3166_1").as_deref() == Some("US")) else { return String::new() };
    if tv { text(us, "rating") } else { list(us, "release_dates").iter().find_map(|d| text(d, "certification")) }.unwrap_or_default()
}

fn read(v: &Value, tv: bool) -> About {
    let credits = &v[if tv { "aggregate_credits" } else { "credits" }];
    let crew = crew(v, credits, tv);
    let named = |key: &str| join(list(v, key).iter().filter_map(|x| text(x, "name")).collect());
    let role = |role: &str| join(crew.iter().filter(|p| p.role == role).map(|p| p.name.clone()).collect());
    let makers = |key: &str, network: bool| list(v, key).iter().filter_map(|x| Some(Maker { id: int(x, "id")?, name: text(x, "name")?, network })).take(4).collect::<Vec<_>>();
    let language = text(v, "original_language").unwrap_or_default();
    let language = list(v, "spoken_languages").iter().find(|l| text(l, "iso_639_1").as_deref() == Some(&language)).and_then(|l| text(l, "english_name")).unwrap_or_default();
    About {
        facts: facts(vec![
            ("Director", role("Director")),
            ("Created by", role("Creator")),
            ("Writer", role("Writer")),
            ("Status", text(v, "status").unwrap_or_default()),
            ("Rated", age(v, tv)),
            ("Country", named("production_countries")),
            ("Language", language),
            ("Network", named("networks")),
            ("Studio", named("production_companies")),
        ]),
        people: people(&crew, cast(credits)),
        trailers: videos(&v["videos"], None),
        alike: list(&v["recommendations"], "results").iter().filter_map(|x| collections::meta(x, tv)).take(12).collect(),
        makers: [makers("networks", true), makers("production_companies", false)].concat(),
        ..Default::default()
    }
}

fn films(v: &Value) -> Vec<Meta> {
    let mut parts: Vec<&Value> = list(v, "parts").iter().collect();
    parts.sort_by_key(|p| text(p, "release_date").unwrap_or_else(|| "9999".into()));
    let metas: Vec<Meta> = parts.into_iter().filter_map(|p| collections::meta(p, false)).collect();
    if metas.len() > 1 { metas } else { vec![] }
}

pub async fn find(http: &reqwest::Client, base: &str, key: &str, kind: &str, id: &str) -> Result<About> {
    let tv = kind == "series";
    let number = tmdb_id(http, base, key, kind, id).await?;
    let path = format!("{}/{number}", if tv { "tv" } else { "movie" });
    let parts = if tv { "aggregate_credits,videos,recommendations,content_ratings" } else { "credits,videos,recommendations,release_dates" };
    let v = tmdb(http, base, key, &path, &[("append_to_response", parts.into()), ("include_video_language", "en,null".into())]).await?;
    let mut about = read(&v, tv);
    let series = &v["belongs_to_collection"];
    if let Some(id) = int(series, "id")
        && let Ok(c) = tmdb(http, base, key, &format!("collection/{id}"), &[]).await
    {
        about.films = films(&c);
        about.series = text(series, "name").unwrap_or_default();
    }
    if tv {
        let last = int(&v, "number_of_seasons").unwrap_or(0);
        let ask = |n: i64| async move { tmdb(http, base, key, &format!("tv/{number}/season/{n}/videos"), &[]).await.map(|v| videos(&v, Some(n))).unwrap_or_default() };
        let more = futures_util::future::join_all(((last - SEASONS).max(0) + 1..=last).map(ask)).await;
        about.trailers.extend(more.into_iter().flatten());
    }
    about.trailers = sort_trailers(about.trailers);
    Ok(about)
}

pub async fn show_cast(http: &reqwest::Client, id: &str) -> Result<Vec<Person>> {
    let number = seasons::tvmaze_id(http, id).await?;
    Ok(tvmaze_cast(&seasons::get(http, &format!("{}/shows/{number}/cast", seasons::TVMAZE)).await?))
}

fn tvmaze_cast(v: &Value) -> Vec<Person> {
    let one = |c: &Value| Some(Person { id: None, name: text(&c["person"], "name")?, role: text(&c["character"], "name").unwrap_or_default(), photo: text(&c["person"]["image"], "medium") });
    v.as_array().into_iter().flatten().filter_map(one).take(PEOPLE).collect()
}

fn credits(v: &Value, tv: bool, crew: bool) -> Vec<Meta> {
    let own = |c: &&Value| {
        let role = text(c, "character").unwrap_or_default().to_lowercase();
        let guest = tv && !crew && (role.starts_with("self") || c["genre_ids"].as_array().is_some_and(|g| g.iter().any(|g| g == 10767 || g == 10763)));
        text(c, "media_type").as_deref() == Some(if tv { "tv" } else { "movie" }) && text(c, "poster_path").is_some() && !guest
    };
    let read = |key: &str| {
        let mut all: Vec<&Value> = list(v, key).iter().filter(own).collect();
        all.sort_by_key(|c| -int(c, "vote_count").unwrap_or(0));
        merge(std::iter::once(all.into_iter().filter_map(|c| collections::meta(c, tv)).collect::<Vec<_>>().as_slice()))
    };
    let (first, second) = if crew { ("crew", "cast") } else { ("cast", "crew") };
    let mut found = read(first);
    if found.is_empty() {
        found = read(second);
    }
    found.truncate(30);
    found
}

pub async fn profile(http: &reqwest::Client, base: &str, key: &str, id: i64) -> Result<Profile> {
    Ok(read_profile(&tmdb(http, base, key, &format!("person/{id}"), &[("append_to_response", "combined_credits".into())]).await?))
}

fn read_profile(v: &Value) -> Profile {
    let known = text(v, "known_for_department").unwrap_or_default();
    let crew = !known.is_empty() && known != "Acting";
    let facts = [("", Some(known.clone())), ("Born ", text(v, "birthday")), ("Died ", text(v, "deathday")), ("", text(v, "place_of_birth"))];
    Profile {
        name: text(v, "name").unwrap_or_default(),
        photo: image(v, "profile_path"),
        text: text(v, "biography").unwrap_or_default(),
        facts: facts.into_iter().filter_map(|(label, x)| x.filter(|x| !x.is_empty()).map(|x| (label.to_string(), x))).collect(),
        movies: credits(&v["combined_credits"], false, crew),
        shows: credits(&v["combined_credits"], true, crew),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn who(p: &[Person]) -> Vec<(&str, &str)> {
        p.iter().map(|p| (p.name.as_str(), p.role.as_str())).collect()
    }

    #[test]
    fn reads_what_addons_know() {
        let a = from_addon(&json!({
            "cast": ["Ann", "Bob"], "director": ["Cy"], "writer": "Di", "awards": "N/A", "country": "France",
            "trailers": [{"source": "cdx31ak4KbQ", "type": "Trailer"}, {"source": "bad id"}],
            "trailerStreams": [{"title": "x", "ytId": "cdx31ak4KbQ"}, {"title": "x", "ytId": "JE9z-gy4De4"}],
        }));
        assert_eq!(who(&a.people), [("Ann", ""), ("Bob", "")]);
        assert_eq!(a.trailers.iter().map(|t| (t.key.as_str(), t.name.as_str())).collect::<Vec<_>>(), [("cdx31ak4KbQ", "Trailer 1"), ("JE9z-gy4De4", "Trailer 2")]);
        assert_eq!(a.facts, [("Director".to_string(), "Cy".to_string()), ("Writer".into(), "Di".into()), ("Country".into(), "France".into())]);
        assert_eq!(a.trailers[1].page(), "https://www.youtube.com/watch?v=JE9z-gy4De4");
        assert!(from_addon(&json!({})).is_empty());
    }

    #[test]
    fn reads_a_movie() {
        let v = json!({
            "status": "Released", "original_language": "fr", "spoken_languages": [{"iso_639_1": "en", "english_name": "English"}, {"iso_639_1": "fr", "english_name": "French"}],
            "production_companies": [{"id": 41077, "name": "A24"}], "release_dates": {"results": [{"iso_3166_1": "US", "release_dates": [{"certification": ""}, {"certification": "R"}]}]},
            "credits": {
                "crew": [{"id": 9, "name": "Di", "job": "Screenplay"}, {"id": 1, "name": "Cy", "job": "Director"}, {"id": 2, "name": "Ed", "job": "Art Director"}],
                "cast": [{"id": 3, "name": "Ann", "character": "Boss", "profile_path": "/a.jpg"}, {"id": 3, "name": "Ann", "character": "Boss"}, {"id": 1, "name": "Cy", "character": "Man"}],
            },
            "recommendations": {"results": [{"id": 5, "title": "Next"}]},
        });
        let a = read(&v, false);
        assert_eq!(who(&a.people), [("Cy", "Director"), ("Ann", "Boss"), ("Cy", "Man")]);
        assert_eq!(a.people[1].photo.as_deref(), Some("https://image.tmdb.org/t/p/w500/a.jpg"));
        assert_eq!(a.alike[0].id, "tmdb:5");
        let facts: Vec<_> = a.facts.iter().map(|f| (f.0.as_str(), f.1.as_str())).collect();
        assert_eq!(facts, [("Director", "Cy"), ("Writer", "Di"), ("Status", "Released"), ("Rated", "R"), ("Language", "French"), ("Studio", "A24")]);
        let both = a.or(&from_addon(&json!({"cast": ["Zed"], "awards": "Won 1 Oscar", "director": "Zed"})));
        assert_eq!((both.people.len(), both.facts.last().unwrap().1.as_str(), both.facts[0].1.as_str()), (3, "Won 1 Oscar", "Cy"));
    }

    #[test]
    fn reads_a_show() {
        let v = json!({
            "created_by": [{"id": 1, "name": "Vi"}], "networks": [{"name": "AMC"}], "content_ratings": {"results": [{"iso_3166_1": "US", "rating": "TV-MA"}]},
            "aggregate_credits": {"cast": [{"id": 2, "name": "Bo", "roles": [{"character": "Walt"}]}], "crew": [{"id": 4, "name": "Wu", "jobs": [{"job": "Writer"}]}]},
        });
        let a = read(&v, true);
        assert_eq!(who(&a.people), [("Vi", "Creator"), ("Bo", "Walt")]);
        assert_eq!(a.facts[1], ("Writer".to_string(), "Wu".to_string()));
        assert_eq!(who(&tvmaze_cast(&json!([{"person": {"name": "Bo", "image": {"medium": "m"}}, "character": {"name": "Walt"}}, {"person": {"name": "Al", "image": null}}]))), [("Bo", "Walt"), ("Al", "")]);
    }

    #[test]
    fn orders_trailers() {
        let t = |key: &str, kind: &str, season, official, date: &str| Trailer { key: key.into(), kind: kind.into(), season, official, date: date.into(), ..Default::default() };
        let all = vec![t("clip", "Clip", None, true, "3"), t("old", "Trailer", None, true, "1"), t("fan", "Trailer", None, false, "9"), t("new", "Trailer", None, true, "2"), t("s2", "Trailer", Some(2), false, "1"), t("s1", "Trailer", Some(1), true, "1"), t("old", "Trailer", None, true, "1")];
        assert_eq!(sort_trailers(all).iter().map(|t| t.key.as_str()).collect::<Vec<_>>(), ["s2", "s1", "new", "old", "fan", "clip"]);
        let v = json!({"results": [{"key": "cdx31ak4KbQ", "site": "YouTube", "name": "A", "type": "Teaser"}, {"key": "cdx31ak4KbQ", "site": "Vimeo"}]});
        assert_eq!(videos(&v, None).len(), 1);
    }

    #[test]
    fn reads_a_person_and_a_film_series() {
        let c = |id: i64, kind: &str, votes: i64, role: &str| json!({"id": id, "media_type": kind, "title": "T", "poster_path": "/p", "vote_count": votes, "character": role});
        let p = read_profile(&json!({
            "name": "Ann", "known_for_department": "Acting", "birthday": "1970-01-02", "place_of_birth": "Oslo",
            "combined_credits": {"cast": [c(1, "movie", 5, "A"), c(2, "movie", 50, "B"), c(2, "movie", 50, "C"), c(3, "tv", 9, "Self - Guest"), c(4, "tv", 1, "Eve")], "crew": [c(7, "movie", 99, "")]},
        }));
        assert_eq!(p.facts.iter().map(|f| format!("{}{}", f.0, f.1)).collect::<Vec<_>>(), ["Acting", "Born 1970-01-02", "Oslo"]);
        assert_eq!(p.movies.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["tmdb:2", "tmdb:1"]);
        assert_eq!(p.shows.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["tmdb:4"]);
        let film = |id: i64, date: &str| json!({"id": id, "title": "T", "release_date": date});
        assert_eq!(films(&json!({"parts": [film(3, ""), film(2, "2005-01-01"), film(1, "2001-01-01")]})).iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["tmdb:1", "tmdb:2", "tmdb:3"]);
        assert!(films(&json!({"parts": [film(1, "2001-01-01")]})).is_empty());
    }
}
