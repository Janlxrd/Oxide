use crate::addon::Meta;
use crate::json::{flag, int, list, text, texts};
use crate::store::{Entry, Progress, watched_key};
use crate::sync::Pulled;
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub fn nuvio_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Nuvio")
}

pub fn parse_properties(src: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in src.lines() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with(['#', '!']) {
            continue;
        }
        let (mut key, mut value, mut in_value) = (Vec::new(), Vec::new(), false);
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            let target = if in_value { &mut value } else { &mut key };
            let unit = match c {
                '\\' => match chars.next() {
                    Some('u') => {
                        let hex: String = chars.by_ref().take(4).collect();
                        target.push(u16::from_str_radix(&hex, 16).unwrap_or(0xFFFD));
                        continue;
                    }
                    Some('n') => '\n',
                    Some('t') => '\t',
                    Some('r') => '\r',
                    Some('f') => '\u{c}',
                    Some(other) => other,
                    None => break,
                },
                '=' if !in_value => {
                    in_value = true;
                    continue;
                }
                other => other,
            };
            target.extend_from_slice(unit.encode_utf16(&mut [0; 2]));
        }
        out.insert(String::from_utf16_lossy(&key), String::from_utf16_lossy(&value));
    }
    out
}

fn load(dir: &Path, file: &str, key: &str) -> Result<Option<String>> {
    let path = dir.join(format!("{file}.properties"));
    if !path.exists() {
        return Ok(None);
    }
    let bytes = std::fs::read(&path).with_context(|| format!("can't read {file}"))?;
    let src: String = bytes.iter().map(|b| *b as char).collect();
    Ok(parse_properties(&src).remove(key))
}

pub fn read(dir: &Path, profile: i64) -> Result<Pulled> {
    let json = |file: &str, key: &str| -> Result<Value> {
        Ok(load(dir, file, &format!("{key}_{profile}"))?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null))
    };
    let urls = json("nuvio_addons", "installed_addon_urls")?;
    let states = json("nuvio_addons", "addon_enabled_states")?;
    let addons = urls
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|url| Entry { url: url.to_string(), enabled: states.get(url).and_then(Value::as_bool).unwrap_or(true), manifest: None, local: false })
        .collect();
    let library = list(&json("nuvio_library", "library")?, "items")
        .iter()
        .filter_map(|l| {
            Some(Meta {
                id: text(l, "id")?,
                kind: text(l, "type")?,
                name: text(l, "name").unwrap_or_default(),
                poster: text(l, "poster"),
                background: text(l, "banner"),
                logo: text(l, "logo"),
                description: text(l, "description"),
                release_info: text(l, "releaseInfo"),
                rating: text(l, "imdbRating"),
                genres: texts(l, "genres"),
                ..Meta::default()
            })
        })
        .collect();
    let progress = list(&json("nuvio_watch_progress", "watch_progress")?, "entries")
        .iter()
        .filter_map(|p| {
            Some(Progress {
                content_id: text(p, "parentMetaId")?,
                kind: text(p, "contentType")?,
                video_id: text(p, "videoId")?,
                key: text(p, "progressKey").unwrap_or_default(),
                name: text(p, "title").unwrap_or_default(),
                poster: text(p, "poster"),
                background: text(p, "background"),
                season: int(p, "seasonNumber"),
                episode: int(p, "episodeNumber"),
                episode_title: text(p, "episodeTitle"),
                position_ms: int(p, "lastPositionMs").unwrap_or(0),
                duration_ms: int(p, "durationMs").unwrap_or(0),
                updated_ms: int(p, "lastUpdatedEpochMs").unwrap_or(0),
            })
        })
        .collect();
    let watched = list(&json("nuvio_watched", "watched")?, "items")
        .iter()
        .filter_map(|w| Some(watched_key(&text(w, "id")?, int(w, "season"), int(w, "episode"))))
        .collect();
    let settings = json("nuvio_home_catalog_settings", "home_catalog_settings")?;
    let mut rows: Vec<_> = list(&settings, "items").iter().filter_map(|r| Some((int(r, "order").unwrap_or(0), text(r, "key")?, flag(r, "enabled"), text(r, "customTitle").unwrap_or_default()))).collect();
    rows.sort_by_key(|r| r.0);
    let rows = rows.into_iter().map(|(_, key, on, title)| (key, on, title)).collect();
    let collections = Some(json("nuvio_collections", "collections")?).filter(Value::is_array).map(|c| crate::collections::parse(&c));
    Ok(Pulled { addons, library, progress, watched, collections, rows, ..Pulled::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_java_escapes() {
        let p = parse_properties("#c\nkey_1=[\"https\\://a.b/x?y\\=1\"]\nn=caf\\u00E9 \\uD83D\\uDE00\\\\\n");
        assert_eq!(p["key_1"], "[\"https://a.b/x?y=1\"]");
        assert_eq!(p["n"], "café 😀\\");
    }
}
