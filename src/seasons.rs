use crate::addon::Video;
use crate::collections::tmdb;
use crate::json::{int, list, text};
use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

pub type Posters = BTreeMap<i64, String>;

const TVMAZE: &str = "https://api.tvmaze.com";

pub fn from_addon(meta: &Value, videos: &[Video]) -> Posters {
    let Some(extras) = meta.get("app_extras") else { return Posters::new() };
    for key in ["seasonPosters", "seasonPosterByNumber"] {
        let keyed: Posters = extras.get(key).and_then(Value::as_object).into_iter().flatten().filter_map(|(n, v)| Some((n.parse().ok()?, link(v)?))).collect();
        if !keyed.is_empty() {
            return keyed;
        }
    }
    let posters = list(extras, "seasonPosters");
    let mut seasons: Vec<i64> = videos.iter().map(|v| v.season).filter(|s| *s >= 0).collect();
    seasons.sort();
    seasons.dedup();
    let regular: Vec<i64> = seasons.iter().copied().filter(|s| *s > 0).collect();
    let numbers = if seasons.len() == posters.len() {
        seasons
    } else if !regular.is_empty() && posters.len() == regular.len() + 1 && posters[0].is_null() {
        [vec![0], regular].concat()
    } else if regular.len() == posters.len() {
        regular
    } else {
        (1..=posters.len() as i64).collect()
    };
    numbers.into_iter().zip(posters).filter_map(|(n, v)| Some((n, link(v)?))).collect()
}

fn link(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn from_tmdb(show: &Value) -> Posters {
    list(show, "seasons").iter().filter_map(|s| Some((int(s, "season_number")?, format!("https://image.tmdb.org/t/p/w500{}", text(s, "poster_path")?)))).collect()
}

fn from_tvmaze(seasons: &Value) -> Posters {
    seasons.as_array().into_iter().flatten().filter_map(|s| Some((int(s, "number")?, text(s.get("image")?, "original")?))).collect()
}

pub async fn find(http: &reqwest::Client, base: &str, key: Option<&str>, id: &str) -> Result<Posters> {
    if let Some(key) = key
        && let Ok(posters) = ask_tmdb(http, base, key, id).await
        && !posters.is_empty()
    {
        return Ok(posters);
    }
    if !id.starts_with("tt") {
        bail!("no season posters for this title");
    }
    let show = get(http, &format!("{TVMAZE}/lookup/shows?imdb={id}")).await?;
    let number = int(&show, "id").ok_or_else(|| anyhow!("TVmaze doesn't have this show"))?;
    Ok(from_tvmaze(&get(http, &format!("{TVMAZE}/shows/{number}/seasons")).await?))
}

async fn ask_tmdb(http: &reqwest::Client, base: &str, key: &str, id: &str) -> Result<Posters> {
    let number = match id.strip_prefix("tmdb:") {
        Some(n) => n.parse()?,
        None => {
            let found = tmdb(http, base, key, &format!("find/{id}"), &[("external_source", "imdb_id".into())]).await?;
            list(&found, "tv_results").first().and_then(|s| int(s, "id")).ok_or_else(|| anyhow!("TMDB doesn't have this show"))?
        }
    };
    Ok(from_tmdb(&tmdb(http, base, key, &format!("tv/{number}"), &[]).await?))
}

async fn get(http: &reqwest::Client, url: &str) -> Result<Value> {
    Ok(http.get(url).timeout(Duration::from_secs(20)).send().await?.error_for_status()?.json().await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn videos(seasons: &[i64]) -> Vec<Video> {
        seasons.iter().map(|s| Video { season: *s, ..Default::default() }).collect()
    }

    fn numbers(extras: Value, seasons: &[i64]) -> Vec<i64> {
        from_addon(&json!({ "app_extras": extras }), &videos(seasons)).into_keys().collect()
    }

    #[test]
    fn matches_addon_posters_to_seasons() {
        assert_eq!(numbers(json!({"seasonPosters": {"2": "b", "x": "c", "3": " "}}), &[1, 2]), [2]);
        assert_eq!(numbers(json!({"seasonPosterByNumber": {"1": "a"}}), &[1]), [1]);
        assert_eq!(numbers(json!({"seasonPosters": ["s", "a", "b"]}), &[1, 1, 2, 0]), [0, 1, 2]);
        assert_eq!(numbers(json!({"seasonPosters": ["a", "b"]}), &[0, 3, 4]), [3, 4]);
        assert_eq!(numbers(json!({"seasonPosters": [null, "a", "b"]}), &[1, 2]), [1, 2]);
        assert!(numbers(json!({"seasonPosters": []}), &[1]).is_empty());
        assert!(from_addon(&json!({}), &videos(&[1])).is_empty());
    }

    #[test]
    fn reads_tmdb_and_tvmaze() {
        let t = from_tmdb(&json!({"seasons": [{"season_number": 0, "poster_path": null}, {"season_number": 1, "poster_path": "/a.jpg"}]}));
        assert_eq!(t, Posters::from([(1, "https://image.tmdb.org/t/p/w500/a.jpg".into())]));
        let m = from_tvmaze(&json!([{"number": 1, "image": {"original": "https://x/1.jpg"}}, {"number": 2, "image": null}]));
        assert_eq!(m, Posters::from([(1, "https://x/1.jpg".into())]));
    }
}
