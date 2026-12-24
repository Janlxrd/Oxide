use crate::json::{list, text};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const BAD_KEY: &str = "MDBList didn't accept your API key";

const SITES: [(&str, &str, u32); 8] = [
    ("imdb", "IMDb", 0xf5c518),
    ("tmdb", "TMDB", 0x01b4e4),
    ("tomatoes", "Rotten Tomatoes", 0xfa5a3c),
    ("metacritic", "Metacritic", 0xffcc33),
    ("trakt", "Trakt", 0xf0484e),
    ("letterboxd", "Letterboxd", 0x00e054),
    ("audience", "Audience", 0xfa5a3c),
    ("mal", "MyAnimeList", 0x6f92e8),
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rating {
    pub site: String,
    pub name: String,
    pub color: u32,
    pub value: String,
}

fn site(source: &str) -> &str {
    match source {
        "popcorn" | "tomatoesaudience" => "audience",
        "myanimelist" => "mal",
        other => other,
    }
}

fn read(v: &Value) -> Vec<Rating> {
    let one = |&(key, name, color): &(&str, &str, u32)| {
        let r = list(v, "ratings").iter().find(|r| text(r, "source").is_some_and(|s| site(&s) == key))?;
        let mut value = r["value"].as_f64()?;
        if key == "letterboxd"
            && let Some(score) = r["score"].as_f64()
        {
            value = score / 20.0;
        }
        let (most, value) = match key {
            "imdb" | "mal" => (10.0, (value, format!("{value:.1}"))),
            "letterboxd" => (5.0, (value, format!("{value:.1}"))),
            "tomatoes" | "audience" => (100.0, (value, format!("{value:.0}%"))),
            _ => (100.0, (value, format!("{value:.0}"))),
        };
        (value.0 > 0.0 && value.0 <= most).then(|| Rating { site: key.into(), name: name.into(), color, value: value.1 })
    };
    SITES.iter().filter_map(one).collect()
}

pub fn known(id: &str) -> bool {
    id.strip_prefix("tt").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

pub async fn find(http: &reqwest::Client, base: &str, key: &str, kind: &str, id: &str) -> Result<Vec<Rating>> {
    let kind = if kind == "movie" { "movie" } else { "show" };
    let got = http.get(format!("{base}/imdb/{kind}/{id}/")).query(&[("apikey", key)]).send().await.map_err(|e| e.without_url())?;
    match got.status().as_u16() {
        200 => Ok(read(&got.json().await.map_err(|e| e.without_url())?)),
        401 | 403 => bail!(BAD_KEY),
        n => bail!("MDBList answered with HTTP {n}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_ratings_in_order() {
        let v = json!({ "ratings": [
            { "source": "popcorn", "value": 91 }, { "source": "letterboxd", "value": 4.1, "score": 84 },
            { "source": "tomatoes", "value": 87.0 }, { "source": "imdb", "value": 8.75 }, { "source": "metacritic", "value": null },
            { "source": "trakt", "value": 250 }, { "source": "rogerebert", "value": 4 }, { "source": "tmdb", "value": 0 }
        ] });
        let got: Vec<(String, String)> = read(&v).into_iter().map(|r| (r.name, r.value)).collect();
        let want = [("IMDb", "8.8"), ("Rotten Tomatoes", "87%"), ("Letterboxd", "4.2"), ("Audience", "91%")];
        assert_eq!(got, want.map(|(a, b)| (a.to_string(), b.to_string())));
        assert!(read(&json!({ "ratings": null })).is_empty());
    }

    #[test]
    fn only_asks_about_imdb_titles() {
        assert!(known("tt0111161"));
        assert!(!known("tt") && !known("kitsu:1") && !known("tt12/../x"));
    }
}
