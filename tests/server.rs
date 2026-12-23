use nuvio::addon::{Client, Manifest, Meta};
use nuvio::store::{Change, Progress};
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

#[tokio::test]
async fn sends_only_the_given_changes_in_nuvio_format() {
    let (base, log) = serve(|line, auth, body| if line.contains("/rest/v1/") && auth == "Bearer new" { (200, String::new()) } else { nuvio_server(true)(line, auth, body) }).await;
    let acc = Account::connect(reqwest::Client::new(), &base, |_| {}).await.unwrap();
    acc.sign_in("a@b.c", "good").await.unwrap();
    let meta = Meta { id: "tt1".into(), kind: "movie".into(), name: "Film".into(), rating: Some("7.5".into()), ..Default::default() };
    let progress = Progress { content_id: "tt2".into(), kind: "series".into(), video_id: "tt2:1:3".into(), season: Some(1), episode: Some(3), position_ms: 5, duration_ms: 10, updated_ms: 77, ..Default::default() };
    let mut changes = vec![
        Change::Save { meta, at: 9 },
        Change::Unsave { id: "tt3".into(), kind: "series".into() },
        Change::Progress(progress),
        Change::DropProgress { key: "tt4_s1e1".into(), at: 1 },
        Change::Watched { id: "tt5".into(), kind: "movie".into(), title: "W".into(), season: None, episode: None, at: 8 },
    ];
    changes.extend((0..501).map(|e| Change::Unwatched { id: "tt6".into(), season: Some(1), episode: Some(e) }));
    acc.push(3, "oxide-test-client", &changes).await.unwrap();
    let sent: Vec<(String, Value)> = log.lock().unwrap().iter().filter(|r| r.0.contains("/rpc/") && r.1 == "Bearer new").map(|r| (r.0.rsplit('/').next().unwrap().into(), serde_json::from_str(&r.2).unwrap())).collect();
    let names: Vec<_> = sent.iter().map(|s| s.0.as_str()).collect();
    assert_eq!(names, ["sync_push_library_items", "sync_delete_library_items", "sync_push_watch_progress", "sync_delete_watch_progress", "sync_push_watched_items", "sync_delete_watched_items", "sync_delete_watched_items"]);
    assert!(sent.iter().all(|s| s.1["p_profile_id"] == 3 && s.1["p_origin_client_id"] == "oxide-test-client"));
    let item = &sent[0].1["p_items"][0];
    assert_eq!((&item["content_id"], &item["imdb_rating"], &item["added_at"], &item["poster_shape"]), (&json!("tt1"), &json!(7.5), &json!(9), &json!("POSTER")));
    assert_eq!(sent[1].1["p_keys"], json!([{"content_id":"tt3","content_type":"series"}]));
    assert_eq!(sent[2].1["p_entries"], json!([{"content_id":"tt2","content_type":"series","video_id":"tt2:1:3","season":1,"episode":3,"position":5,"duration":10,"last_watched":77,"progress_key":"tt2_s1e3"}]));
    assert_eq!(sent[3].1["p_keys"], json!(["tt4_s1e1"]));
    assert_eq!(sent[4].1["p_items"], json!([{"content_id":"tt5","content_type":"movie","title":"W","season":null,"episode":null,"watched_at":8}]));
    assert_eq!((sent[5].1["p_keys"].as_array().unwrap().len(), sent[6].1["p_keys"].as_array().unwrap().len()), (500, 1));
}

#[tokio::test]
async fn pin_answers_are_understood() {
    let (base, _) = serve(|line, auth, body| {
        if !line.ends_with("verify_profile_pin") || auth != "Bearer new" {
            return nuvio_server(true)(line, auth, body);
        }
        let pin = serde_json::from_str::<Value>(body).unwrap()["p_pin"].clone();
        (200, if pin == "1234" { json!([{"unlocked":true}]) } else if pin == "9999" { json!([{"unlocked":false,"retry_after_seconds":30}]) } else { json!([{"unlocked":false,"retry_after_seconds":0}]) }.to_string())
    })
    .await;
    let acc = Account::connect(reqwest::Client::new(), &base, |_| {}).await.unwrap();
    acc.sign_in("a@b.c", "good").await.unwrap();
    assert_eq!(acc.verify_pin(2, "1234").await.unwrap(), Ok(()));
    assert_eq!(acc.verify_pin(2, "0000").await.unwrap(), Err("Wrong PIN.".into()));
    assert!(acc.verify_pin(2, "9999").await.unwrap().unwrap_err().contains("30 seconds"));
}

fn sent(log: &Log) -> Vec<(String, Value)> {
    log.lock().unwrap().iter().filter(|r| r.0.contains("/rpc/sync_push") || r.0.contains("/rpc/sync_delete")).map(|r| (r.0.rsplit('/').next().unwrap().into(), serde_json::from_str(&r.2).unwrap())).collect()
}

async fn addon_server(rows: Value) -> (Account, Log) {
    let (base, log) = serve(move |line, auth, body| {
        if auth != "Bearer new" || !line.contains("/rest/v1/") {
            return nuvio_server(true)(line, auth, body);
        }
        let page = serde_json::from_str::<Value>(body).ok().and_then(|b| b["p_page"].as_u64()).unwrap_or(1);
        let out = match line.rsplit('/').next().unwrap() {
            l if l.starts_with("addons?") => rows["addons"].clone(),
            "sync_pull_library" => rows["library"].clone(),
            "sync_pull_watch_progress" => rows["progress"].clone(),
            "sync_pull_watched_items" if page == 1 => rows["watched"].clone(),
            "sync_pull_collections" => json!([{"collections_json": rows["collections"]}]),
            _ => json!([]),
        };
        if out == json!("broken") { (500, "{}".into()) } else { (200, out.to_string()) }
    })
    .await;
    let acc = Account::connect(reqwest::Client::new(), &base, |_| {}).await.unwrap();
    acc.sign_in("a@b.c", "good").await.unwrap();
    (acc, log)
}

#[tokio::test]
async fn addon_changes_keep_the_rest_of_the_list() {
    let rows = json!({"addons": [
        {"url": "https://a", "name": "My name", "enabled": true, "sort_order": 0},
        {"url": "https://b/manifest.json", "name": "B", "enabled": true, "sort_order": 1},
        {"url": "https://c/manifest.json", "name": null, "enabled": false, "sort_order": 2}]});
    let (acc, log) = addon_server(rows).await;
    let addon = |url: &str, enabled, add| Change::Addon { url: format!("https://{url}/manifest.json"), name: url.to_uppercase(), enabled, add };
    acc.push(1, "me", &[addon("a", false, false), Change::DropAddon { url: "https://b/manifest.json".into() }, addon("new", true, true), addon("gone", false, false)]).await.unwrap();
    let got = sent(&log);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "sync_push_addons");
    assert_eq!(got[0].1["p_addons"], json!([
        {"url": "https://a", "name": "My name", "enabled": false, "sort_order": 0},
        {"url": "https://c/manifest.json", "name": "", "enabled": false, "sort_order": 1},
        {"url": "https://new/manifest.json", "name": "NEW", "enabled": true, "sort_order": 2}]));
    acc.push(1, "me", &[addon("a", true, false)]).await.unwrap();
    assert_eq!(sent(&log).len(), 1);
}

#[tokio::test]
async fn an_unreadable_addon_list_is_never_replaced() {
    let (acc, log) = addon_server(json!({"addons": "broken"})).await;
    let add = Change::Addon { url: "https://a/manifest.json".into(), name: "A".into(), enabled: true, add: true };
    assert!(acc.push(1, "me", &[add]).await.is_err());
    assert!(sent(&log).is_empty());
}

#[tokio::test]
async fn collection_edits_keep_the_rest_of_the_list() {
    let (acc, log) = addon_server(json!({"collections": [{"id": "a", "future": {"x": 1}}, {"id": "b", "title": "old"}]})).await;
    let edit = Change::Collection { id: "b".into(), value: json!({"id": "b", "title": "new"}) };
    acc.push(1, "me", &[edit]).await.unwrap();
    let got = sent(&log);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "sync_push_collections");
    assert_eq!(got[0].1["p_collections_json"], json!([{"id": "a", "future": {"x": 1}}, {"id": "b", "title": "new"}]));

    for bad in [json!("broken"), json!("text")] {
        let (acc, log) = addon_server(json!({"collections": bad})).await;
        assert!(acc.push(1, "me", &[Change::DropCollection { id: "b".into() }]).await.is_err());
        assert!(sent(&log).is_empty());
    }
}

#[tokio::test]
async fn restore_only_puts_back_what_is_missing() {
    let now = json!({
        "addons": [{"url": "https://a", "name": "A", "enabled": true}],
        "library": [{"content_id": "tt1"}],
        "progress": [{"content_id": "tt1", "progress_key": "tt1", "position": 9}],
        "watched": [{"content_id": "tt1", "season": 1, "episode": 1}],
        "collections": [{"id": "x"}]});
    let saved = json!({
        "addons": [{"url": "https://a/manifest.json", "name": "old", "enabled": false}, {"url": "https://b/manifest.json", "name": "B", "enabled": true}],
        "library": [{"content_id": "tt1"}, {"content_id": "tt2", "name": "Two", "extra": 1}],
        "progress": [{"content_id": "tt1", "progress_key": "tt1", "position": 1}],
        "watched": [{"content_id": "tt1", "season": 1, "episode": 1}, {"content_id": "tt1", "season": 1, "episode": 2, "watched_at": 5}],
        "collections": [{"id": "x", "title": "old"}, {"id": "y", "folders": [{"any": true}]}]});
    let (acc, log) = addon_server(now).await;
    let profile = Profile { index: 2, name: String::new(), color: String::new(), primary_addons: false, locked: false };
    let got = acc.restore(&profile, "me", &saved).await.unwrap();
    assert_eq!((got.count, got.urls), (4, vec!["https://b/manifest.json".to_string()]));
    assert!(got.ids.contains("tt1") && got.ids.contains("tt2"));
    let sent = sent(&log);
    let names: Vec<_> = sent.iter().map(|s| s.0.as_str()).collect();
    assert_eq!(names, ["sync_push_library_items", "sync_push_watched_items", "sync_push_addons", "sync_push_collections"]);
    assert_eq!((&sent[0].1["p_items"][0]["name"], sent[0].1["p_items"][0].get("extra")), (&json!("Two"), None));
    assert_eq!(sent[1].1["p_items"], json!([{"content_id": "tt1", "content_type": null, "title": null, "season": 1, "episode": 2, "watched_at": 5}]));
    assert_eq!(sent[2].1["p_addons"].as_array().unwrap().len(), 2);
    assert_eq!(sent[3].1["p_collections_json"], json!([{"id": "x"}, {"id": "y", "folders": [{"any": true}]}]));
}
