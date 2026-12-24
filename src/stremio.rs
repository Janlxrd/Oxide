use crate::addon::{Manifest, Meta};
use crate::calendar::day_number;
use crate::json::{flag, int, list, text};
use crate::store::{Entry, Progress, watched_key};
use crate::sync::Pulled;
use anyhow::{Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::Client;
use serde_json::{Value, json};
use std::io::Read;
use std::time::Duration;

const LINK: &str = "https://link.stremio.com";
const API: &str = "https://api.strem.io";

pub struct Show {
    pub id: String,
    pub kind: String,
    pub watched: String,
}

pub fn test_server() -> Option<String> {
    std::env::var("NUVIO_RS_STREMIO").ok().filter(|_| cfg!(debug_assertions))
}

pub async fn code(http: &Client) -> Result<(String, String)> {
    let base = test_server().unwrap_or(LINK.into());
    let v: Value = http.get(format!("{base}/api/v2/create?type=Create")).timeout(Duration::from_secs(15)).send().await?.error_for_status()?.json().await?;
    let code = text(&v["result"], "code").filter(|c| c.chars().all(|c| c.is_ascii_alphanumeric()));
    let link = text(&v["result"], "link").filter(|l| l.starts_with(&format!("{base}/")));
    code.zip(link).ok_or_else(|| anyhow!("Stremio didn't give a code"))
}

pub async fn wait(http: &Client, code: &str) -> Result<String> {
    let base = test_server().unwrap_or(LINK.into());
    for _ in 0..150 {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let ask = http.get(format!("{base}/api/v2/read")).query(&[("type", "Read"), ("code", code)]).timeout(Duration::from_secs(15));
        let got = async { ask.send().await?.json::<Value>().await }.await;
        if let Some(key) = got.ok().and_then(|v| text(&v["result"], "authKey")) {
            return Ok(key);
        }
    }
    bail!("the code wasn't approved in time")
}

async fn ask(http: &Client, path: &str, body: Value) -> Result<Value> {
    let base = test_server().unwrap_or(API.into());
    let mut v: Value = http.post(format!("{base}/api/{path}")).json(&body).timeout(Duration::from_secs(60)).send().await?.error_for_status()?.json().await?;
    match text(&v["error"], "message") {
        Some(why) => bail!("Stremio says: {why}"),
        None => Ok(v["result"].take()),
    }
}

pub async fn pull(http: &Client, key: &str) -> Result<(Pulled, Vec<Show>)> {
    let addons = ask(http, "addonCollectionGet", json!({"type": "AddonCollectionGet", "authKey": key, "update": true})).await?;
    let items = ask(http, "datastoreGet", json!({"authKey": key, "collection": "libraryItem", "ids": [], "all": true})).await?;
    if !addons["addons"].is_array() || !items.is_array() {
        bail!("Stremio sent something Oxide can't read");
    }
    Ok(read(&addons, &items))
}

fn moment(date: &str) -> Option<i64> {
    let day = day_number(date.get(..10)?)?;
    let clock = |at: usize| date.get(at..at + 2).and_then(|n| n.parse::<i64>().ok()).unwrap_or(0);
    Some((day * 86_400 + clock(11) * 3600 + clock(14) * 60 + clock(17)) * 1000)
}

fn numbers(show: &str, video: &str) -> Option<(i64, i64)> {
    let mut rest = video.strip_prefix(show)?.strip_prefix(':')?.split(':').map(|n| n.parse::<i64>().ok());
    match (rest.next()??, rest.next()) {
        (season, Some(episode)) => Some((season, episode?)),
        (episode, None) => Some((1, episode)),
    }
}

pub fn read(addons: &Value, items: &Value) -> (Pulled, Vec<Show>) {
    let mut out = Pulled::default();
    let mut shows = vec![];
    for a in list(addons, "addons") {
        let Some(url) = text(a, "transportUrl").filter(|u| u.starts_with("http") && !u.contains("://127.0.0.1:11470") && !u.contains("://localhost:11470")) else { continue };
        let manifest = Manifest::parse(&url, &a["manifest"]).ok();
        out.addons.push(Entry { url, enabled: true, manifest, local: true });
    }
    let mut items: Vec<_> = items.as_array().into_iter().flatten().filter_map(|i| Some((text(i, "_mtime").and_then(|d| moment(&d)).unwrap_or(0), text(i, "_id")?, text(i, "type")?, i))).collect();
    items.sort_by_key(|i| -i.0);
    for (changed, id, kind, item) in items.into_iter().filter(|i| i.2 != "other") {
        let (name, poster, state) = (text(item, "name").unwrap_or_default(), text(item, "poster"), &item["state"]);
        let (removed, temporary) = (flag(item, "removed"), flag(item, "temp"));
        if !removed && !temporary {
            out.library.push(Meta { id: id.clone(), kind: kind.clone(), name: name.clone(), poster: poster.clone(), ..Meta::default() });
        }
        let count = |key: &str| int(state, key).unwrap_or(0);
        let field = text(state, "watched");
        if kind == "movie" && (count("flaggedWatched") > 0 || count("timesWatched") > 0) {
            out.watched.push(watched_key(&id, None, None));
        }
        let video_id = text(state, "video_id").unwrap_or(id.clone());
        let episode = numbers(&id, &video_id);
        if count("timeOffset") > 0 && (!removed || temporary) && (kind == "movie" || episode.is_some()) {
            out.progress.push(Progress {
                content_id: id.clone(),
                kind: kind.clone(),
                video_id,
                name,
                poster,
                season: episode.map(|e| e.0),
                episode: episode.map(|e| e.1),
                position_ms: count("timeOffset"),
                duration_ms: count("duration"),
                updated_ms: text(state, "lastWatched").and_then(|d| moment(&d)).unwrap_or(changed),
                ..Progress::default()
            });
        }
        if let Some(watched) = field.filter(|_| kind != "movie") {
            shows.push(Show { id, kind, watched });
        }
    }
    (out, shows)
}

pub fn watched(field: &str, meta: &Meta) -> Vec<String> {
    let bits = || {
        let mut parts = field.rsplitn(3, ':');
        let (packed, length, anchor) = (parts.next()?, parts.next()?.parse::<i64>().ok()?, parts.next()?);
        let mut bits = vec![];
        flate2::read::ZlibDecoder::new(STANDARD.decode(packed).ok()?.as_slice()).take(1 << 20).read_to_end(&mut bits).ok()?;
        Some((bits, length, anchor))
    };
    let Some((bits, length, anchor)) = bits() else { return vec![] };
    let mut videos: Vec<_> = meta.videos.iter().collect();
    videos.sort_by_key(|v| (v.season, v.episode, v.released.as_deref().and_then(moment)));
    let Some(place) = videos.iter().position(|v| v.id == anchor) else { return vec![] };
    let shift = length - place as i64 - 1;
    let seen = |i: usize| usize::try_from(i as i64 + shift).is_ok_and(|i| bits.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 == 1));
    videos.iter().enumerate().filter(|(i, _)| seen(*i)).map(|(_, v)| watched_key(&meta.id, Some(v.season), Some(v.episode))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon::Video;
    use std::io::Write;

    fn field(anchor: &str, length: usize, bits: &[u8]) -> String {
        let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        z.write_all(bits).unwrap();
        format!("{anchor}:{length}:{}", STANDARD.encode(z.finish().unwrap()))
    }

    fn show(episodes: &[(i64, i64)]) -> Meta {
        let videos = episodes.iter().map(|(s, e)| Video { id: format!("tt1:{s}:{e}"), season: *s, episode: *e, ..Video::default() }).collect();
        Meta { id: "tt1".into(), kind: "series".into(), videos, ..Meta::default() }
    }

    #[test]
    fn library_progress_and_addons_are_read() {
        let addons = json!({"addons": [
            {"transportUrl": "https://a/manifest.json", "manifest": {"id": "a", "name": "A", "types": [], "resources": []}},
            {"transportUrl": "http://127.0.0.1:11470/local-addon/manifest.json", "manifest": {}},
        ]});
        let item = |id: &str, kind: &str, removed: bool, temp: bool, state: Value| json!({"_id": id, "type": kind, "name": "N", "removed": removed, "temp": temp, "_mtime": "2025-01-02T03:04:05.000Z", "state": state});
        let items = json!([
            item("tt1", "movie", false, false, json!({"timeOffset": 0, "duration": 0, "timesWatched": 1, "flaggedWatched": 1})),
            item("tt2", "series", true, true, json!({"timeOffset": 5000, "duration": 9000, "video_id": "tt2:3:4", "lastWatched": "1970-01-02T00:00:01Z", "watched": "tt2:3:4:9:x"})),
            item("tt3", "movie", true, false, json!({"timeOffset": 5000, "duration": 9000})),
            item("x", "other", false, false, json!({})),
        ]);
        let (got, shows) = read(&addons, &items);
        assert_eq!(got.addons.iter().map(|a| a.url.as_str()).collect::<Vec<_>>(), ["https://a/manifest.json"]);
        assert_eq!(got.library.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["tt1"]);
        assert_eq!(got.watched, [watched_key("tt1", None, None)]);
        assert_eq!(got.progress.len(), 1);
        assert_eq!((got.progress[0].season, got.progress[0].episode, got.progress[0].updated_ms), (Some(3), Some(4), 86_401_000));
        assert_eq!(shows.len(), 1);
        assert_eq!(moment("2025-01-02T03:04:05.000Z"), Some(1_735_787_045_000));
        assert_eq!(numbers("kitsu:12", "kitsu:12:5"), Some((1, 5)));
    }

    #[test]
    fn watched_episodes_follow_the_anchor() {
        let key = |s, e| watched_key("tt1", Some(s), Some(e));
        let meta = show(&[(1, 1), (1, 2), (1, 3), (2, 1), (0, 1)]);
        assert_eq!(watched(&field("tt1:1:3", 4, &[0b1010]), &meta), [key(1, 1), key(1, 3)]);
        assert_eq!(watched(&field("tt1:1:3", 3, &[0b101]), &meta), [key(1, 1), key(1, 3)]);
        let sample = watched("tt1:1:5:5:eJyTZwAAAEAAIA==", &show(&[(1, 1), (1, 2), (1, 3), (1, 4), (1, 5), (1, 6)]));
        assert!(sample.contains(&key(1, 5)) && !sample.contains(&key(1, 6)));
        for bad in ["", "a:b", "tt1:1:3:4:???", "gone:4:eJxjYAAAAAIAAQ=="] {
            assert!(watched(bad, &meta).is_empty(), "{bad}");
        }
    }
}
