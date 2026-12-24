use nuvio::addon::Meta;
use nuvio::downloads::{Download, client, run, save_subtitles};
use nuvio::stream::{Source, Stream, Subtitle};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn film() -> Vec<u8> {
    (0..300_000u32).map(|i| (i % 251) as u8).collect()
}

type Seen = Arc<Mutex<Vec<Option<usize>>>>;

async fn serve(answer: impl Fn(usize, Option<usize>) -> (String, Vec<u8>) + Send + Sync + 'static) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/film.mkv", listener.local_addr().unwrap());
    let seen = Seen::default();
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(sock.read_u8().await.unwrap());
            }
            let head = String::from_utf8(head).unwrap().to_lowercase();
            let range = head.lines().find_map(|l| l.strip_prefix("range: bytes=")?.trim_end_matches('-').parse().ok());
            let n = {
                let mut log = log.lock().unwrap();
                log.push(range);
                log.len()
            };
            let (top, body) = answer(n, range);
            let _ = sock.write_all(format!("HTTP/1.1 {top}\r\nconnection: close\r\n\r\n").as_bytes()).await;
            let _ = sock.write_all(&body).await;
            let _ = sock.shutdown().await;
        }
    });
    (base, seen)
}

fn whole() -> (String, Vec<u8>) {
    (format!("200 OK\r\ncontent-length: {}", film().len()), film())
}

fn rest(from: usize) -> (String, Vec<u8>) {
    let all = film();
    (format!("206 X\r\ncontent-length: {}\r\ncontent-range: bytes {from}-{}/{}", all.len() - from, all.len() - 1, all.len()), all[from..].to_vec())
}

fn setup(name: &str, url: &str) -> (PathBuf, Download) {
    let dir = std::env::temp_dir().join(format!("oxide-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("downloads")).unwrap();
    let stream = Stream { addon: "A".into(), name: "x".into(), description: String::new(), source: Source::Direct(url.into()), filename: None, binge_group: None, size: None, headers: vec![], subtitles: vec![] };
    (dir, Download::new(1, &Meta { name: "Film".into(), ..Default::default() }, None, stream))
}

fn part(dir: &PathBuf, d: &Download) -> PathBuf {
    dir.join("downloads").join(format!("{}.part", d.file))
}

async fn go(dir: &PathBuf, d: &Download, total: Option<u64>) -> anyhow::Result<()> {
    run(&client().unwrap(), None, &d.stream, &d.path(dir), total, &|_, _| {}).await
}

#[tokio::test]
async fn a_dropped_connection_continues_where_it_stopped() {
    let (url, seen) = serve(|n, range| if n == 1 { (whole().0, film()[..100_000].to_vec()) } else { rest(range.unwrap()) }).await;
    let (dir, d) = setup("drop", &url);
    go(&dir, &d, None).await.unwrap();
    assert_eq!(std::fs::read(d.path(&dir)).unwrap(), film());
    assert_eq!(*seen.lock().unwrap(), [None, Some(100_000)]);
    assert!(!part(&dir, &d).exists());
    d.remove_files(&dir);
    assert!(!d.path(&dir).exists());
}

#[tokio::test]
async fn servers_without_ranges_start_over() {
    let (url, _) = serve(|_, _| whole()).await;
    let (dir, d) = setup("norange", &url);
    std::fs::write(part(&dir, &d), b"old bytes").unwrap();
    go(&dir, &d, None).await.unwrap();
    assert_eq!(std::fs::read(d.path(&dir)).unwrap(), film());
}

#[tokio::test]
async fn a_changed_file_is_not_glued_to_the_old_one() {
    let (url, seen) = serve(|_, range| range.map_or_else(whole, rest)).await;
    let (dir, d) = setup("changed", &url);
    std::fs::write(part(&dir, &d), b"old bytes").unwrap();
    go(&dir, &d, Some(999)).await.unwrap();
    assert_eq!(std::fs::read(d.path(&dir)).unwrap(), film());
    assert_eq!(*seen.lock().unwrap(), [Some(9), None]);
}

#[tokio::test]
async fn a_finished_part_is_kept() {
    let (url, _) = serve(|_, _| (format!("416 X\r\ncontent-length: 0\r\ncontent-range: bytes */{}", film().len()), vec![])).await;
    let (dir, d) = setup("full", &url);
    std::fs::write(part(&dir, &d), film()).unwrap();
    go(&dir, &d, None).await.unwrap();
    assert_eq!(std::fs::read(d.path(&dir)).unwrap(), film());
}

#[tokio::test]
async fn dead_links_and_playlists_fail_at_once() {
    for (top, why) in [("403 X\r\ncontent-length: 0", "Download failed with HTTP 403"), ("200 X\r\ncontent-type: application/vnd.apple.mpegurl\r\ncontent-length: 1", "Unsupported stream format for downloads")] {
        let (url, seen) = serve(move |_, _| (top.into(), vec![b'x'])).await;
        let (dir, d) = setup("dead", &url);
        assert_eq!(go(&dir, &d, None).await.unwrap_err().to_string(), why);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn subtitles_are_checked_before_saving() {
    let (good, _) = serve(|_, _| ("200 X".into(), b"1\n00:00:01,000 --> 00:00:02,000\nHi".to_vec())).await;
    let (bad, _) = serve(|_, _| ("200 X".into(), b"<html>".to_vec())).await;
    let (dir, d) = setup("subs", &good);
    let sub = |url: &str| Subtitle { url: url.into(), lang: "eng".into(), addon: String::new() };
    let got = save_subtitles(&client().unwrap(), &d.path(&dir), vec![sub(&bad), sub(&good)]).await;
    assert_eq!(got.len(), 1);
    assert!(got[0].url.ends_with("1.srt") && PathBuf::from(&got[0].url).exists());
}
