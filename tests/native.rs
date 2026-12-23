use nuvio::downloads;
use nuvio::engine::Engine;
use nuvio::player::{Command, Media, Mpv, Snapshot};
use nuvio::stream::{Source, Stream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn runtime(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime").join(name)
}

fn until(rx: &Receiver<Snapshot>, what: &str, test: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let end = Instant::now() + Duration::from_secs(20);
    let mut last = Snapshot::default();
    while Instant::now() < end {
        if let Ok(s) = rx.recv_timeout(Duration::from_millis(500)) {
            if test(&s) {
                return s;
            }
            last = s;
        }
    }
    panic!("{what}: {last:?}");
}

#[test]
fn plays_seeks_switches_tracks_and_reports_errors() {
    let dir = std::env::temp_dir().join(format!("nuvio-native-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (srt, video) = (dir.join("s.srt"), dir.join("v.mkv"));
    std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:20,000\nhello\n").unwrap();
    let ok = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=d=20:s=320x180:r=24", "-f", "lavfi", "-i", "sine=440:d=20", "-f", "lavfi", "-i", "sine=880:d=20"])
        .args(["-map", "0", "-map", "1", "-map", "2", "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-metadata:s:a:0", "language=ger", "-metadata:s:a:1", "language=eng"])
        .arg(&video)
        .status()
        .unwrap();
    assert!(ok.success());
    let mpv = Mpv::open_with(&runtime("libmpv-2.dll"), &[("vo", "null"), ("ao", "null")]).unwrap();
    let (tx, rx) = channel();
    let remote = mpv.spawn(move |s| drop(tx.send(s)));
    remote.send(Command::Load(Media { url: video.to_string_lossy().into(), start_ms: 5000, audio_lang: "en,eng".into(), ..Default::default() }));
    let s = until(&rx, "resume", |s| s.loaded && s.position >= 5.0 && s.tracks.len() == 3);
    assert!(s.position < 9.0 && (s.duration - 20.0).abs() < 0.5, "{s:?}");
    assert!(s.tracks.iter().any(|t| t.kind == "audio" && t.id == 2 && t.selected), "{s:?}");
    remote.send(Command::Audio(1));
    until(&rx, "audio switch", |s| s.tracks.iter().any(|t| t.kind == "audio" && t.id == 1 && t.selected));
    remote.send(Command::AddSubtitle(srt.to_string_lossy().into(), "en".into()));
    until(&rx, "subtitle", |s| s.tracks.iter().any(|t| t.kind == "sub" && t.selected));
    remote.send(Command::Pause(true));
    until(&rx, "pause", |s| s.paused);
    remote.send(Command::Seek(19.5));
    remote.send(Command::Pause(false));
    until(&rx, "end", |s| s.ended);
    remote.send(Command::Load(Media { url: dir.join("missing.mkv").to_string_lossy().into(), ..Default::default() }));
    until(&rx, "error", |s| s.error.is_some());
    drop(remote);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn torrent_engine_loads_and_refuses_bad_ids() {
    let dir = std::env::temp_dir().join(format!("nuvio-engine-{}", std::process::id()));
    let engine = Engine::open(&runtime("nuvio_engine.dll"), &dir).unwrap();
    assert!(engine.start("nope", None, None, &[], &|| false).unwrap_err().to_string().contains("invalid"));
    engine.stop();
    drop(engine);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "needs the internet"]
fn a_real_torrent_starts_and_serves_video() {
    let dir = std::env::temp_dir().join(format!("nuvio-sintel-{}", std::process::id()));
    let engine = Engine::open(&runtime("nuvio_engine.dll"), &dir).unwrap();
    let sintel = "08ada5a7a6183aae1e09d831df6748d566095a10";
    for _ in 0..2 {
        let url = engine.start(sintel, None, None, &[], &|| false).unwrap();
        let bytes = tokio::runtime::Runtime::new().unwrap().block_on(async {
            let get = reqwest::Client::new().get(&url).header("Range", "bytes=0-99999").timeout(Duration::from_secs(60)).send();
            get.await.unwrap().bytes().await.unwrap()
        });
        assert_eq!((bytes.len(), &bytes[4..8]), (100_000, &b"ftyp"[..]));
        engine.stop();
    }
    drop(engine);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "needs the internet"]
fn a_torrent_downloads_while_another_stream_is_open() {
    let dir = std::env::temp_dir().join(format!("nuvio-download-{}", std::process::id()));
    let engine = Arc::new(Engine::open(&runtime("nuvio_engine.dll"), &dir).unwrap());
    let sintel = "08ada5a7a6183aae1e09d831df6748d566095a10";
    let get = |url: &str| -> usize {
        let url = url.to_string();
        tokio::runtime::Runtime::new().unwrap().block_on(async move { reqwest::Client::new().get(url).header("Range", "bytes=0-99999").timeout(Duration::from_secs(60)).send().await.unwrap().bytes().await.unwrap().len() })
    };
    let first = engine.open_download(sintel, None, None, &[], &|| false).unwrap();
    assert!(!engine.is_playing(sintel));
    assert_eq!(get(&first.url), 100_000);
    let second = engine.open_download(sintel, Some(0), None, &[], &|| false).unwrap();
    drop(first);
    assert!(get(&second.url) > 0);
    drop(second);
    engine.start(sintel, None, None, &[], &|| false).unwrap();
    assert!(engine.is_playing(sintel));
    engine.stop();
    assert!(!engine.is_playing(sintel));
    drop(engine);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore = "needs the internet"]
fn a_torrent_download_steps_aside_while_the_same_torrent_plays() {
    let dir = std::env::temp_dir().join(format!("nuvio-aside-{}", std::process::id()));
    let engine = Arc::new(Engine::open(&runtime("nuvio_engine.dll"), &dir).unwrap());
    let sintel = "08ada5a7a6183aae1e09d831df6748d566095a10";
    let source = Source::Torrent { hash: sintel.into(), file_idx: None, trackers: vec![] };
    let stream = Stream { addon: String::new(), name: String::new(), description: String::new(), source, filename: None, binge_group: None, size: None, headers: vec![], subtitles: vec![] };
    let (tx, rx) = channel();
    let (path, worker) = (dir.join("sintel.mp4"), engine.clone());
    let file = path.clone();
    let job = std::thread::spawn(move || {
        let tx = std::sync::Mutex::new(tx);
        let http = downloads::client().unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(downloads::run(&http, Some(&worker), &stream, &file, None, &|at, total| tx.lock().unwrap().send((at, total)).unwrap()))
    });
    rx.recv_timeout(Duration::from_secs(60)).unwrap();
    engine.start(sintel, None, None, &[], &|| false).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let part = dir.join("sintel.mp4.part");
    let size = || std::fs::metadata(&part).map_or(0, |m| m.len());
    let before = size();
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(size(), before);
    engine.stop();
    job.join().unwrap().unwrap();
    let total = rx.try_iter().last().unwrap().1.unwrap();
    assert!(before < total);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), total);
    drop(engine);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_player_accepts_every_choice() {
    use nuvio::tune::{TUNES, settings};
    let mut all = 0;
    for t in TUNES {
        for i in 0..t.options.len() {
            for (key, value) in settings(&[(t.key.to_string(), i)].into()) {
                let mpv = Mpv::open_with(&runtime("libmpv-2.dll"), &[("vo", "null"), ("ao", "null"), (key, &value)]).unwrap();
                let got = mpv.get(key).unwrap_or_default();
                let same = got.parse::<f64>().ok().zip(value.parse::<f64>().ok()).map_or(got == value || got == value.replace('#', "#FF"), |(a, b)| (a - b).abs() < 0.01);
                assert!(same || (key == "af" && got.contains("lavfi") == value.contains("lavfi")), "{key}: sent {value}, got {got}");
                all += 1;
            }
        }
    }
    assert!(all > 100);
}
