use nuvio::addon::{Client, Manifest};
use nuvio::sync::{Account, Profile, SignInNeeded};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type Log = Arc<Mutex<Vec<(String, String, String)>>>;

async fn serve(answer: impl Fn(&str, &str, &str) -> (u16, String) + Send + Sync + 'static) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let (seen, answer) = (log.clone(), Arc::new(answer));
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let (seen, answer) = (seen.clone(), answer.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let (head, body) = loop {
                    let mut chunk = [0; 8192];
                    let n = sock.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let all = String::from_utf8_lossy(&buf).to_string();
                    if let Some((head, body)) = all.split_once("\r\n\r\n") {
                        let len = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                        if body.len() >= len {
                            break (head.to_string(), body.to_string());
                        }
                    }
                };
                let line = head.lines().next().unwrap().rsplit_once(' ').unwrap().0.to_string();
                let auth = head.lines().find_map(|l| l.to_lowercase().starts_with("authorization:").then(|| l[14..].trim().to_string())).unwrap_or_default();
                seen.lock().unwrap().push((line.clone(), auth.clone(), body.clone()));
                let (status, out) = answer(&line, &auth, &body);
                let _ = sock.write_all(format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{out}", out.len()).as_bytes()).await;
            });
        }
    });
    (base, log)
}

fn nuvio_server(refresh_works: bool) -> impl Fn(&str, &str, &str) -> (u16, String) {
    move |line, auth, body| {
        let ok = |v: Value| (200, v.to_string());
        if line.contains(".well-known") {
            return ok(json!({"version":1,"service":"nuvio","publishable_key":"pub"}));
        }
        if line.contains("grant_type=password") {
            return if body.contains("\"good\"") { ok(json!({"access_token":"old","refresh_token":"r1"})) } else { (400, "{}".into()) };
        }
        if line.contains("grant_type=refresh_token") {
            return if refresh_works { ok(json!({"access_token":"new","refresh_token":"r2"})) } else { (400, "{}".into()) };
        }
        if auth != "Bearer new" {
            return (401, "{}".into());
        }
        if line.contains("/addons?") {
            return ok(json!([{"url":"https://a/manifest.json","enabled":false},{"enabled":true}]));
        }
        if line.ends_with("sync_pull_library") {
            let offset = serde_json::from_str::<Value>(body).unwrap()["p_offset"].as_u64().unwrap();
            let n = if offset == 0 { 500 } else { 2 };
            return ok(Value::Array((0..n).map(|i| json!({"content_id":format!("tt{}", offset + i),"content_type":"movie","name":"x","imdb_rating":7.5})).collect()));
        }
        if line.ends_with("sync_pull_watch_progress") {
            return ok(json!([{"content_id":"tt1","content_type":"series","video_id":"tt1:1:2","season":1,"episode":2,"position":5000,"duration":10000,"last_watched":9}]));
        }
        if line.ends_with("sync_pull_watched_items") {
            return ok(json!([{"content_id":"tt1","season":1,"episode":1},{"content_id":"tt9"}]));
        }
        ok(json!([{"profile_index":1,"name":"Jan"}]))
    }
}

#[tokio::test]
async fn expired_token_refreshes_once_and_pull_is_read_only() {
    let (base, log) = serve(nuvio_server(true)).await;
    let saved: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = saved.clone();
    let acc = Account::connect(reqwest::Client::new(), &base, move |t| sink.lock().unwrap().push(t.into())).await.unwrap();
    assert!(acc.sign_in("a@b.c", "bad").await.unwrap_err().to_string().contains("wrong"));
    acc.sign_in("a@b.c", "good").await.unwrap();
    let got = acc.pull(&Profile { index: 2, name: String::new(), color: String::new(), primary_addons: true, locked: false }).await.unwrap();
    assert_eq!((got.library.len(), got.addons.len(), got.progress[0].position_ms), (502, 1, 5000));
    assert_eq!(got.watched, ["tt1|1|1", "tt9"]);
    assert_eq!(*saved.lock().unwrap(), ["r1", "r2"]);
    let log = log.lock().unwrap();
    assert_eq!(log.iter().filter(|r| r.0.contains("grant_type=refresh_token")).count(), 1);
    assert!(log.iter().any(|r| r.0.contains("profile_id=eq.1")));
    for (line, ..) in log.iter().filter(|r| r.0.contains("/rest/v1/")) {
        assert!(line.starts_with("GET ") || line.contains("/rpc/sync_pull_"), "{line}");
    }
}

#[tokio::test]
async fn dead_session_asks_for_sign_in() {
    let (base, _) = serve(nuvio_server(false)).await;
    let acc = Account::connect(reqwest::Client::new(), &base, |_| {}).await.unwrap();
    acc.sign_in("a@b.c", "good").await.unwrap();
    assert!(acc.profiles().await.unwrap_err().is::<SignInNeeded>());
}

#[tokio::test]
async fn html_and_errors_do_not_leak_the_addon_url() {
    let (base, _) = serve(|line, _, _| if line.contains("html") { (200, "<html>".into()) } else { (500, String::new()) }).await;
    let c = Client::new(reqwest::Client::new());
    let e = c.manifest(&format!("{base}/SECRET/html/manifest.json")).await.unwrap_err();
    assert_eq!(e.to_string(), "response is not valid JSON");
    let m = Manifest { url: "http://127.0.0.1:1/SECRET/manifest.json".into(), ..Default::default() };
    let e = c.streams(&m, "movie", "tt1").await.unwrap_err();
    assert!(!format!("{e:?}").contains("SECRET"), "{e:?}");
}
