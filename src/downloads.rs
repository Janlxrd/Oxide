use crate::addon::{Meta, Video};
use crate::engine::Engine;
use crate::store::watched_key;
use crate::stream::{Source, Stream, Subtitle};
use anyhow::{Result, anyhow, bail};
use reqwest::StatusCode;
use reqwest::header::{ACCEPT_ENCODING, CONTENT_RANGE, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, RANGE};
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const TRIES: u32 = 10;
const VIDEO: &[&str] = &["mkv", "mp4", "m4v", "avi", "mov", "webm", "ts", "m2ts", "mpg", "mpeg", "wmv", "flv"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Status {
    Downloading,
    #[default]
    Paused,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Download {
    pub id: i64,
    pub meta: Meta,
    pub video: Option<Video>,
    pub stream: Stream,
    pub file: String,
    pub status: Status,
    pub bytes: u64,
    pub total: Option<u64>,
    pub error: String,
    pub subtitles: Vec<Subtitle>,
}

impl Download {
    pub fn new(id: i64, meta: &Meta, video: Option<&Video>, stream: Stream) -> Self {
        let file = file_name(id, meta, video, &stream);
        Self {
            id,
            meta: Meta { videos: vec![], ..meta.clone() },
            video: video.cloned(),
            stream,
            file,
            status: Status::Downloading,
            bytes: 0,
            total: None,
            error: String::new(),
            subtitles: vec![],
        }
    }

    pub fn is_for(&self, meta: &Meta, video: Option<&Video>) -> bool {
        key(&self.meta, self.video.as_ref()) == key(meta, video)
    }

    pub fn path(&self, dir: &Path) -> PathBuf {
        folder(dir).join(&self.file)
    }

    pub fn remove_files(&self, dir: &Path) {
        let path = self.path(dir);
        let _ = std::fs::remove_file(part(&path));
        let _ = std::fs::remove_dir_all(path.with_extension("subs"));
        let _ = std::fs::remove_file(path);
    }
}

fn key(meta: &Meta, video: Option<&Video>) -> String {
    watched_key(&meta.id, video.map(|v| v.season), video.map(|v| v.episode))
}

pub fn recover(items: &mut Vec<Download>, dir: &Path) {
    for d in items.iter_mut() {
        let path = d.path(dir);
        if let Ok(file) = std::fs::metadata(&path) {
            (d.status, d.bytes) = (Status::Done, file.len());
        } else if d.status != Status::Done {
            d.bytes = have(&part(&path));
            if d.status == Status::Downloading {
                d.status = Status::Paused;
            }
        }
    }
    items.retain(|d| d.status != Status::Done || d.path(dir).is_file());
}

pub fn folder(dir: &Path) -> PathBuf {
    dir.join("downloads")
}

fn part(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    name.into()
}

fn extension(text: &str) -> Option<String> {
    let end = text.split(['?', '#']).next()?.rsplit_once('.')?.1.to_lowercase();
    VIDEO.contains(&end.as_str()).then_some(end)
}

fn file_name(id: i64, meta: &Meta, video: Option<&Video>, stream: &Stream) -> String {
    let title = video.map_or(meta.name.clone(), |v| format!("{} S{:02}E{:02} {}", meta.name, v.season, v.episode, v.title));
    let safe: String = title.chars().map(|c| if c.is_alphanumeric() || " ._-".contains(c) { c } else { '_' }).take(92).collect();
    let safe = safe.trim();
    let url = if let Source::Direct(url) = &stream.source { extension(url) } else { None };
    let end = url.or_else(|| extension(stream.filename.as_deref()?)).unwrap_or_else(|| "mp4".into());
    format!("{}_{id}.{end}", if safe.is_empty() { "download" } else { safe })
}

pub fn supported(url: &str) -> bool {
    let url = url.trim().to_lowercase();
    let path = url.split(['?', '#']).next().unwrap_or_default();
    (url.starts_with("http://") || url.starts_with("https://")) && ![".m3u8", ".mpd", ".torrent"].iter().any(|e| path.ends_with(e))
}

pub fn size(bytes: u64) -> String {
    match bytes as f64 {
        b if b >= 1e9 => format!("{:.1} GB", b / 1e9),
        b if (1e6..1e7).contains(&b) => format!("{:.1} MB", b / 1e6),
        b if b >= 1e6 => format!("{:.0} MB", b / 1e6),
        b => format!("{:.0} KB", b / 1e3),
    }
}

pub fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().user_agent("NuvioRs/0.1").no_gzip().no_brotli().no_deflate().connect_timeout(Duration::from_secs(10)).read_timeout(Duration::from_secs(60)).build()?)
}

enum Stop {
    Retry(String),
    Fail(String),
}

fn have(part: &Path) -> u64 {
    std::fs::metadata(part).map_or(0, |m| m.len())
}

fn disk(e: std::io::Error) -> Stop {
    Stop::Fail(format!("Couldn't write the file: {e}"))
}

fn content_range(headers: &HeaderMap) -> (Option<u64>, Option<u64>) {
    let text = headers.get(CONTENT_RANGE).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let (range, total) = text.trim_start_matches("bytes").trim().split_once('/').unwrap_or_default();
    (range.split('-').next().and_then(|s| s.trim().parse().ok()), total.trim().parse().ok())
}

async fn attempt(http: &reqwest::Client, url: &str, headers: &HeaderMap, part: &Path, total: &mut Option<u64>, report: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<(), Stop> {
    let mut at = have(part);
    let mut request = http.get(url).headers(headers.clone()).header(ACCEPT_ENCODING, "identity");
    if at > 0 {
        request = request.header(RANGE, format!("bytes={at}-"));
    }
    let mut answer = request.send().await.map_err(|e| Stop::Retry(e.without_url().to_string()))?;
    let restart = || std::fs::remove_file(part).map_err(disk);
    let size = match answer.status() {
        StatusCode::PARTIAL_CONTENT => {
            let (start, size) = content_range(answer.headers());
            if start != Some(at) || (total.is_some() && size != *total) {
                if at > 0 {
                    restart()?;
                }
                return Err(Stop::Retry("The file changed on the server".into()));
            }
            size
        }
        StatusCode::RANGE_NOT_SATISFIABLE if at > 0 => {
            if content_range(answer.headers()).1 == Some(at) {
                return Ok(());
            }
            restart()?;
            return Err(Stop::Retry("The file changed on the server".into()));
        }
        s if s == StatusCode::REQUEST_TIMEOUT || s == StatusCode::TOO_MANY_REQUESTS || s.is_server_error() => return Err(Stop::Retry(format!("Download failed with HTTP {}", s.as_u16()))),
        s if !s.is_success() => return Err(Stop::Fail(format!("Download failed with HTTP {}", s.as_u16()))),
        _ => {
            at = 0;
            answer.content_length()
        }
    };
    let kind = answer.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_lowercase();
    if ["mpegurl", "dash+xml", "text/html"].iter().any(|k| kind.contains(k)) {
        return Err(Stop::Fail("Unsupported stream format for downloads".into()));
    }
    *total = size;
    let mut file = OpenOptions::new().create(true).write(true).append(at > 0).truncate(at == 0).open(part).map_err(disk)?;
    report(at, size);
    let mut told = Instant::now();
    loop {
        match answer.chunk().await {
            Ok(Some(bytes)) => {
                file.write_all(&bytes).map_err(disk)?;
                at += bytes.len() as u64;
                if told.elapsed() >= Duration::from_secs(1) {
                    told = Instant::now();
                    report(at, size);
                }
            }
            Ok(None) => break,
            Err(e) => return Err(Stop::Retry(e.without_url().to_string())),
        }
    }
    report(at, size);
    match size {
        Some(n) if at < n => Err(Stop::Retry(format!("Connection closed after {at} of {n} bytes"))),
        _ if at == 0 => Err(Stop::Fail("The server sent an empty file".into())),
        _ => Ok(()),
    }
}

struct Cancel(Arc<AtomicBool>);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

async fn from_torrent(http: &reqwest::Client, engine: &Arc<Engine>, stream: &Stream, part: &Path, total: &mut Option<u64>, report: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<(), Stop> {
    let Source::Torrent { hash, file_idx, trackers } = stream.source.clone() else { return Err(Stop::Fail("No direct stream link available".into())) };
    loop {
        while engine.is_playing(&hash) {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let cancel = Cancel(Arc::default());
        let (e, flag, h, trackers, name) = (engine.clone(), cancel.0.clone(), hash.clone(), trackers.clone(), stream.filename.clone());
        let opened = tokio::task::spawn_blocking(move || e.open_download(&h, file_idx, name.as_deref(), &trackers, &|| flag.load(Ordering::SeqCst) || e.is_playing(&h))).await;
        let opened = match opened.map_err(|e| Stop::Fail(e.to_string()))? {
            Ok(o) => o,
            Err(_) if engine.is_playing(&hash) => continue,
            Err(e) => return Err(Stop::Retry(e.to_string())),
        };
        let taken = async {
            while !engine.is_playing(&hash) {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        };
        let none = HeaderMap::new();
        tokio::select! {
            got = attempt(http, &opened.url, &none, part, total, report) => return got,
            _ = taken => {}
        }
    }
}

pub async fn run(http: &reqwest::Client, engine: Option<&Arc<Engine>>, stream: &Stream, path: &Path, mut total: Option<u64>, report: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = part(path);
    let headers: HeaderMap = stream.headers.iter().filter_map(|(k, v)| Some((HeaderName::try_from(k).ok()?, HeaderValue::try_from(v).ok()?))).filter(|(k, _)| k != RANGE).collect();
    let mut failures = 0;
    loop {
        let before = have(&part);
        let got = match (&stream.source, engine) {
            (Source::Direct(url), _) => attempt(http, url, &headers, &part, &mut total, report).await,
            (_, Some(engine)) => from_torrent(http, engine, stream, &part, &mut total, report).await,
            _ => bail!("No direct stream link available"),
        };
        match got {
            Ok(()) => return std::fs::rename(&part, path).map_err(|e| anyhow!("Couldn't write the file: {e}")),
            Err(Stop::Fail(why)) => bail!(why),
            Err(Stop::Retry(why)) => {
                failures = if have(&part) > before { 1 } else { failures + 1 };
                if failures > TRIES {
                    bail!(why);
                }
                tokio::time::sleep(Duration::from_secs((1 << failures.min(5)).min(30))).await;
            }
        }
    }
}

fn subtitle_kind(text: &str) -> Option<&'static str> {
    if text.trim_start_matches('\u{feff}').trim_start().starts_with("WEBVTT") {
        Some("vtt")
    } else if text.contains("[Script Info]") {
        Some("ass")
    } else {
        text.contains("-->").then_some("srt")
    }
}

pub async fn save_subtitles(http: &reqwest::Client, path: &Path, wanted: Vec<Subtitle>) -> Vec<Subtitle> {
    let dir = path.with_extension("subs");
    let jobs = wanted.into_iter().enumerate().map(|(i, s)| {
        let dir = &dir;
        async move {
            let answer = http.get(&s.url).timeout(Duration::from_secs(15)).send().await.ok()?.error_for_status().ok()?;
            let text = answer.text().await.ok()?;
            let file = dir.join(format!("{i}.{}", subtitle_kind(&text)?));
            std::fs::create_dir_all(dir).ok()?;
            std::fs::write(&file, text).ok()?;
            Some(Subtitle { url: file.to_string_lossy().into_owned(), lang: s.lang, addon: s.addon })
        }
    });
    futures_util::future::join_all(jobs).await.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(url: &str, filename: Option<&str>) -> Stream {
        Stream { addon: "A".into(), name: "1080p".into(), description: String::new(), source: Source::Direct(url.into()), filename: filename.map(Into::into), binge_group: None, size: None, headers: vec![], subtitles: vec![] }
    }

    #[test]
    fn names_files_safely() {
        let meta = Meta { id: "tt1".into(), name: "A/B: C?".into(), ..Default::default() };
        let video = Video { season: 1, episode: 2, title: "Pilot".into(), ..Default::default() };
        assert_eq!(file_name(7, &meta, Some(&video), &stream("https://x/a.mkv?t=1", None)), "A_B_ C_ S01E02 Pilot_7.mkv");
        assert_eq!(file_name(7, &meta, None, &stream("https://x.com", Some("b.avi"))), "A_B_ C__7.avi");
        assert_eq!(file_name(7, &meta, None, &stream("https://x/evil.exe", Some("evil.bat"))), "A_B_ C__7.mp4");
        assert_eq!(file_name(7, &Meta::default(), None, &stream("https://x/a", None)), "download_7.mp4");
    }

    #[test]
    fn only_plain_files_are_supported() {
        assert!(supported("https://x/a.mkv") && supported("http://x/play?id=1"));
        assert!(!supported("https://x/a.m3u8?k=1") && !supported("https://x/a.mpd") && !supported("magnet:?xt=1") && !supported("file:///c:/a.mkv"));
    }

    #[test]
    fn a_restart_matches_the_files_on_disk() {
        let dir = std::env::temp_dir().join(format!("oxide-recover-{}", std::process::id()));
        std::fs::create_dir_all(folder(&dir)).unwrap();
        let item = |id, status| Download { status, ..Download::new(id, &Meta::default(), None, stream("https://x/a.mkv", None)) };
        let mut all = vec![item(1, Status::Downloading), item(2, Status::Done), item(3, Status::Paused), item(4, Status::Failed)];
        std::fs::write(part(&all[0].path(&dir)), b"half").unwrap();
        std::fs::write(all[2].path(&dir), b"whole").unwrap();
        recover(&mut all, &dir);
        let got: Vec<_> = all.iter().map(|d| (d.id, d.status, d.bytes)).collect();
        assert_eq!(got, [(1, Status::Paused, 4), (3, Status::Done, 5), (4, Status::Failed, 0)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saved_items_load_again() {
        let mut s = stream("https://x/a.mkv", None);
        s.source = Source::Torrent { hash: "a".into(), file_idx: Some(1), trackers: vec![] };
        let d = Download::new(1, &Meta::default(), None, s);
        assert_eq!(serde_json::from_str::<Download>(&serde_json::to_string(&d).unwrap()).unwrap(), d);
    }
}
