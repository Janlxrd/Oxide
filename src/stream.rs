use crate::json::{int, list, text, texts};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Source {
    Direct(String),
    Torrent { hash: String, file_idx: Option<i64>, trackers: Vec<String> },
    External(String),
    Unsupported(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Subtitle {
    pub url: String,
    pub lang: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stream {
    pub addon: String,
    pub name: String,
    pub description: String,
    pub source: Source,
    pub filename: Option<String>,
    pub binge_group: Option<String>,
    pub size: Option<i64>,
    pub headers: Vec<(String, String)>,
    pub subtitles: Vec<Subtitle>,
}

impl Subtitle {
    pub fn parse(v: &Value) -> Option<Self> {
        Some(Self {
            url: text(v, "url")?,
            lang: text(v, "lang").or_else(|| text(v, "language")).unwrap_or_else(|| "und".into()),
        })
    }
}

impl Stream {
    pub fn parse(v: &Value, addon: &str) -> Option<Self> {
        let source = if let Some(url) = text(v, "url") {
            if url.starts_with("magnet:") { magnet(&url)? } else { Source::Direct(url) }
        } else if let Some(hash) = text(v, "infoHash") {
            Source::Torrent { hash: hash.to_lowercase(), file_idx: int(v, "fileIdx"), trackers: trackers(&texts(v, "sources")) }
        } else if let Some(id) = text(v, "ytId") {
            Source::External(format!("https://www.youtube.com/watch?v={id}"))
        } else if let Some(url) = text(v, "externalUrl") {
            Source::External(url)
        } else if text(v, "nzbUrl").is_some() {
            Source::Unsupported("Usenet streams aren't supported yet".into())
        } else {
            return None;
        };
        let empty = Value::Null;
        let hints = v.get("behaviorHints").unwrap_or(&empty);
        let headers = hints
            .get("proxyHeaders")
            .and_then(|h| h.get("request"))
            .and_then(Value::as_object)
            .map(|h| h.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect())
            .unwrap_or_default();
        Some(Self {
            addon: addon.to_string(),
            name: text(v, "name").unwrap_or_else(|| addon.to_string()),
            description: text(v, "description").or_else(|| text(v, "title")).unwrap_or_default(),
            source,
            filename: text(hints, "filename"),
            binge_group: text(hints, "bingeGroup"),
            size: int(hints, "videoSize"),
            headers,
            subtitles: list(v, "subtitles").iter().filter_map(Subtitle::parse).collect(),
        })
    }
}

fn trackers(sources: &[String]) -> Vec<String> {
    sources.iter().filter_map(|s| s.strip_prefix("tracker:").map(str::to_string)).collect()
}

fn magnet(url: &str) -> Option<Source> {
    let hash = url.split(['?', '&']).find_map(|p| p.strip_prefix("xt=urn:btih:"))?;
    Some(Source::Torrent { hash: hash.to_lowercase(), file_idx: None, trackers: vec![] })
}

pub fn next_match<'a>(streams: &'a [Stream], previous: &Stream) -> Option<&'a Stream> {
    let playable = |s: &&Stream| matches!(s.source, Source::Direct(_) | Source::Torrent { .. });
    streams
        .iter()
        .filter(playable)
        .find(|s| s.binge_group.is_some() && s.binge_group == previous.binge_group && s.addon == previous.addon)
        .or_else(|| streams.iter().filter(playable).find(|s| s.addon == previous.addon && s.name == previous.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(v: Value) -> Option<Stream> {
        Stream::parse(&v, "A")
    }

    #[test]
    fn picks_the_right_source() {
        assert_eq!(p(json!({"url":"https://x/v.mkv","infoHash":"AB"})).unwrap().source, Source::Direct("https://x/v.mkv".into()));
        assert_eq!(
            p(json!({"infoHash":"ABC","fileIdx":"3","sources":["tracker:udp://t","dht:ABC"]})).unwrap().source,
            Source::Torrent { hash: "abc".into(), file_idx: Some(3), trackers: vec!["udp://t".into()] }
        );
        assert_eq!(p(json!({"url":"magnet:?xt=urn:btih:ABC&dn=x"})).unwrap().source, Source::Torrent { hash: "abc".into(), file_idx: None, trackers: vec![] });
        assert!(matches!(p(json!({"ytId":"q"})).unwrap().source, Source::External(_)));
        assert!(p(json!({"name":"info only"})).is_none());
    }

    #[test]
    fn reads_headers_and_falls_back_to_title() {
        let s = p(json!({"url":"https://x","title":"T","behaviorHints":{"proxyHeaders":{"request":{"Referer":"r","Bad":1}}}})).unwrap();
        assert_eq!(s.headers, [("Referer".to_string(), "r".to_string())]);
        assert_eq!(s.description, "T");
    }

    #[test]
    fn next_episode_prefers_the_same_binge_group() {
        let s = |n: &str, g: &str| p(json!({"url":"https://x","name":n,"behaviorHints":{"bingeGroup":g}})).unwrap();
        let list = [s("4K", "a"), s("1080p", "b")];
        assert_eq!(next_match(&list, &s("4K", "b")).unwrap().name, "1080p");
        assert_eq!(next_match(&list, &s("4K", "z")).unwrap().name, "4K");
    }
}
