use crate::json::{int, list, text, texts};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Source {
    Direct(String),
    Torrent { hash: String, file_idx: Option<i64>, trackers: Vec<String> },
    Usenet { nzb: String, servers: Vec<String>, file_idx: Option<i64>, must_include: Option<String> },
    External(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Subtitle {
    pub url: String,
    pub lang: String,
    #[serde(default)]
    pub addon: String,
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
            addon: String::new(),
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
        } else if let Some(nzb) = text(v, "nzbUrl") {
            Source::Usenet { nzb, servers: texts(v, "servers"), file_idx: int(v, "fileIdx"), must_include: text(v, "fileMustInclude") }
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

const GRAY: u32 = 0x4a4d52;

const TAGS: [&[(&str, u32, &str)]; 9] = [
    &[("4K", 0x7b3fd1, "2160p|4k|uhd"), ("1440p", 0x2f6fd6, "1440p"), ("1080p", 0x1f8f4d, "1080p|1080i"), ("720p", 0x2b7a8c, "720p"), ("480p", GRAY, "480p|576p")],
    &[("CAM", 0xb3261e, "cam|hdcam|camrip|hdts|telesync")],
    &[("Remux", 0xc2500f, "remux|bdremux")],
    &[("BluRay", 0xb7791f, "bluray|blu ray|bdrip|brrip|bdremux"), ("WebRip", 0x9a7b00, "webrip|web rip"), ("WebDL", 0x9a7b00, "webdl|web dl|web h264|web h265|web x264|web x265")],
    &[("Dolby Vision", GRAY, "dv|dovi|dolby vision")],
    &[("HDR10+", GRAY, "hdr10+|hdr10plus"), ("HDR", GRAY, "hdr|hdr10")],
    &[
        ("TrueHD", GRAY, "truehd|true hd"),
        ("DTS:X", GRAY, "dtsx|dts x"),
        ("DTS-HD MA", GRAY, "dts hd ma|dtshd ma|dts ma"),
        ("DTS-HD", GRAY, "dts hd|dtshd"),
        ("DTS", GRAY, "dts"),
        ("DD+", GRAY, "ddp|dd+|eac3|e ac3|dolby digital plus"),
        ("DD", GRAY, "dd|ac3|dolby digital"),
    ],
    &[("Atmos", GRAY, "atmos|ddpa")],
    &[
        ("Prime Video", 0x1a6fb5, "amzn"),
        ("Netflix", 0xa81d24, "nf"),
        ("Disney+", 0x1b3f9c, "dsnp"),
        ("Apple TV+", GRAY, "atvp"),
        ("Max", 0x3b2fb3, "hmax"),
        ("Hulu", 0x178a54, "hulu"),
    ],
];

#[derive(Clone, Debug, PartialEq)]
pub struct Tag {
    pub label: String,
    pub color: u32,
}

pub fn any_way(words: &[String], ways: &str) -> bool {
    ways.split('|').any(|way| {
        let way: Vec<&str> = way.split(' ').collect();
        words.windows(way.len()).any(|w| w == way)
    })
}

pub fn words(src: &str) -> Vec<String> {
    let mut out = vec![];
    for w in src.to_lowercase().split(|c: char| !c.is_alphanumeric() && c != '+').filter(|w| !w.is_empty()) {
        match ["ddpa", "ddp", "dd+", "dd", "eac3", "ac3", "truehd", "dts"].iter().find(|a| w.strip_prefix(**a).is_some_and(|r| r.len() == 1 && r.as_bytes()[0].is_ascii_digit())) {
            Some(a) => out.extend([a.to_string(), w[a.len()..].to_string()]),
            None => out.push(w.to_string()),
        }
    }
    out
}

fn channels(src: &str) -> Option<&'static str> {
    ["7.1", "5.1", "2.0"].into_iter().find(|c| {
        src.match_indices(c).any(|(i, _)| {
            let before = src[..i].as_bytes();
            let mut after = src[i + 3..].chars();
            let part_of_number = matches!(before, [.., d, b'.' | b' '] if d.is_ascii_digit()) || before.last().is_some_and(u8::is_ascii_digit);
            !part_of_number && !after.next().is_some_and(|c| c.is_ascii_alphanumeric()) && !after.next().is_some_and(|c| c.is_ascii_digit())
        })
    })
}

impl Stream {
    pub fn tags(&self) -> Vec<Tag> {
        let src = format!("{}\n{}\n{}", self.filename.as_deref().unwrap_or_default(), self.name, self.description);
        let words = words(&src);
        let tag = |label: &str, color| Tag { label: label.into(), color };
        let mut out: Vec<Tag> = TAGS
            .iter()
            .filter_map(|group| group.iter().find(|(_, _, ways)| any_way(&words, ways)))
            .map(|(label, color, _)| tag(label, *color))
            .collect();
        out.extend(channels(&src).map(|c| tag(c, GRAY)));
        match self.source {
            Source::Torrent { .. } => out.push(tag("Torrent", GRAY)),
            Source::External(_) => out.push(tag("Opens in browser", GRAY)),
            Source::Usenet { .. } => out.push(tag("Usenet", GRAY)),
            Source::Direct(_) => {}
        }
        if let Some(size) = self.size.filter(|b| *b > 0) {
            out.push(tag(&format!("SIZE {:.1} GB", size as f64 / 1e9), 0));
        }
        out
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
    let playable = |s: &&Stream| matches!(s.source, Source::Direct(_) | Source::Torrent { .. } | Source::Usenet { .. });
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
    fn tags_come_from_the_release_name() {
        let tags = |name: &str| p(json!({"url":"https://x","name":"A","behaviorHints":{"filename":name}})).unwrap().tags().into_iter().map(|t| t.label).collect::<Vec<_>>();
        assert_eq!(tags("Show.S01E01.1080p.BluRay.REMUX.AVC.DTS-HD.MA.5.1-GRP.mkv"), ["1080p", "Remux", "BluRay", "DTS-HD MA", "5.1"]);
        assert_eq!(tags("Show.S01E01.2160p.AMZN.WEB-DL.DDP5.1.Atmos.DV.HDR10+.H.265.mkv"), ["4K", "WebDL", "Dolby Vision", "HDR10+", "DD+", "Atmos", "Prime Video", "5.1"]);
        assert_eq!(tags("Movie 2020 720p WEBRip x264 AAC2.0•é"), ["720p", "WebRip", "2.0"]);
        assert_eq!(tags("Camera.Max.Remuxed.v1.5.1.Version.2.0.1.mkv"), Vec::<String>::new());
        let sized = p(json!({"infoHash":"ab","behaviorHints":{"videoSize":6_100_000_000i64}})).unwrap().tags();
        assert_eq!(sized.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(), ["Torrent", "SIZE 6.1 GB"]);
    }

    #[test]
    fn next_episode_prefers_the_same_binge_group() {
        let s = |n: &str, g: &str| p(json!({"url":"https://x","name":n,"behaviorHints":{"bingeGroup":g}})).unwrap();
        let list = [s("4K", "a"), s("1080p", "b")];
        assert_eq!(next_match(&list, &s("4K", "b")).unwrap().name, "1080p");
        assert_eq!(next_match(&list, &s("4K", "z")).unwrap().name, "4K");
    }
}
