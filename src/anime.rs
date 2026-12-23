use crate::tune::Part;
use reqwest::Client;
use serde_json::Value;
use std::time::Duration;

pub fn episode(id: &str) -> Option<(&'static str, String, i64)> {
    let mut parts = id.split(':');
    let source = match parts.next()? {
        "kitsu" => "kitsu_id",
        "mal" => "mal_id",
        "anilist" => "anilist_id",
        _ => return None,
    };
    let show = parts.next().filter(|s| s.parse::<u64>().is_ok())?;
    let number = parts.next_back().map_or(Some(1), |n| n.parse().ok())?;
    Some((source, show.into(), number))
}

pub fn parts(found: &Value) -> Vec<Part> {
    let mut all: Vec<Part> = found["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let label = match r["skipType"].as_str()? {
                "op" | "mixed-op" => "Skip intro",
                "ed" | "mixed-ed" => "Skip outro",
                "recap" => "Skip recap",
                _ => return None,
            };
            Some(Part { from: r["interval"]["startTime"].as_f64()?, to: r["interval"]["endTime"].as_f64()?, label })
        })
        .filter(|p| p.from >= 0.0 && p.to > p.from)
        .collect();
    all.sort_by(|a, b| a.from.total_cmp(&b.from));
    all.dedup_by(|b, a| b.label == a.label && b.from < a.to);
    all
}

pub async fn look_up(http: &Client, source: &str, show: &str, number: i64) -> Option<Vec<Part>> {
    let get = |url: String, query: Vec<(&'static str, String)>| async move {
        http.get(url).query(&query).timeout(Duration::from_secs(10)).send().await.ok()?.error_for_status().ok()?.json::<Value>().await.ok()
    };
    let mal = if source == "mal_id" {
        show.parse().ok()?
    } else {
        let key = ["kitsu_id", "anilist_id", "imdb_id"].into_iter().find(|k| *k == source)?;
        get("https://api.ani.zip/mappings".into(), vec![(key, show.into())]).await?["mappings"]["mal_id"].as_u64()?
    };
    let mut query: Vec<_> = ["op", "ed", "mixed-op", "mixed-ed", "recap"].map(|t| ("types", t.to_string())).into();
    query.push(("episodeLength", "0".into()));
    Some(parts(&get(format!("https://api.aniskip.com/v2/skip-times/{mal}/{number}"), query).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    #[ignore = "uses the real AniSkip"]
    async fn times_are_found_online() {
        let http = Client::new();
        for (source, show) in [("mal_id", "16498"), ("kitsu_id", "7442"), ("imdb_id", "tt2560140")] {
            let got = look_up(&http, source, show, 1).await.unwrap();
            assert!(got.iter().any(|p| p.label == "Skip intro"), "{source}");
        }
    }

    #[test]
    fn anime_ids_are_read() {
        assert_eq!(episode("kitsu:12:5"), Some(("kitsu_id", "12".into(), 5)));
        assert_eq!(episode("mal:21:1:7"), Some(("mal_id", "21".into(), 7)));
        assert_eq!(episode("kitsu:99"), Some(("kitsu_id", "99".into(), 1)));
        for bad in ["tt1:1:2", "kitsu:x:1", "kitsu", "mal:21:last"] {
            assert_eq!(episode(bad), None, "{bad}");
        }
    }

    #[test]
    fn skip_times_are_sorted_and_checked() {
        let time = |kind: &str, a: f64, b: f64| json!({"skipType": kind, "interval": {"startTime": a, "endTime": b}});
        let got = parts(&json!({"results": [time("ed", 1300.0, 1390.0), time("op", 47.0, 137.0), time("mixed-op", 48.0, 138.0), time("recap", 9.0, 3.0), time("x", 1.0, 2.0)]}));
        assert_eq!(got, [Part { from: 47.0, to: 137.0, label: "Skip intro" }, Part { from: 1300.0, to: 1390.0, label: "Skip outro" }]);
        assert!(parts(&json!({"found": false})).is_empty());
    }
}
