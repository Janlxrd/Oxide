use crate::addon::{Manifest, Meta};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub url: String,
    pub enabled: bool,
    pub manifest: Option<Manifest>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    pub content_id: String,
    pub kind: String,
    pub video_id: String,
    pub name: String,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub episode_title: Option<String>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub updated_ms: i64,
}

impl Progress {
    pub fn fraction(&self) -> f32 {
        if self.duration_ms <= 0 { 0.0 } else { (self.position_ms as f32 / self.duration_ms as f32).clamp(0.0, 1.0) }
    }

    pub fn finished(&self) -> bool {
        self.fraction() >= 0.9
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub email: Option<String>,
    pub profile: i64,
    pub volume: f64,
    pub audio_lang: String,
    pub sub_lang: String,
    pub sub_size: i64,
    pub autoplay_next: bool,
    pub allow_torrents: bool,
    pub rows: Vec<(String, bool, String)>,
    pub addons: Vec<Entry>,
    pub library: Vec<Meta>,
    pub progress: HashMap<String, Progress>,
    pub watched: HashSet<String>,
}

pub fn watched_key(id: &str, season: Option<i64>, episode: Option<i64>) -> String {
    match (season, episode) {
        (Some(s), Some(e)) => format!("{id}|{s}|{e}"),
        _ => id.to_string(),
    }
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("NUVIO_RS_DATA").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("NuvioRs")
    })
}

impl State {
    pub fn fresh() -> Self {
        Self { profile: 1, volume: 100.0, audio_lang: "en".into(), sub_lang: "en".into(), sub_size: 44, autoplay_next: true, ..Self::default() }
    }

    pub fn load(dir: &Path) -> Self {
        let path = dir.join("state.json");
        let Ok(bytes) = std::fs::read(&path) else { return Self::fresh() };
        serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            let _ = std::fs::rename(&path, dir.join("state.broken.json"));
            Self::fresh()
        })
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join("state.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(self)?)?;
        std::fs::rename(tmp, dir.join("state.json"))?;
        Ok(())
    }

    pub fn merge_progress(&mut self, incoming: impl IntoIterator<Item = Progress>) {
        for mut p in incoming {
            if let Some(old) = self.progress.get(&p.video_id) {
                if old.updated_ms > p.updated_ms {
                    continue;
                }
                if p.name.is_empty() {
                    p.name = old.name.clone();
                    p.poster = old.poster.clone();
                    p.background = old.background.clone();
                    p.episode_title = old.episode_title.clone();
                }
            }
            self.progress.insert(p.video_id.clone(), p);
        }
    }

    pub fn set_addons(&mut self, incoming: Vec<Entry>) {
        let mut old: HashMap<_, _> = self.addons.drain(..).filter_map(|a| Some((a.url, a.manifest?))).collect();
        for mut a in incoming {
            a.url = crate::addon::normalize_url(&a.url);
            if self.addons.iter().any(|x| x.url == a.url) {
                continue;
            }
            a.manifest = a.manifest.or_else(|| old.remove(&a.url));
            self.addons.push(a);
        }
    }

    pub fn manifests(&self) -> Vec<Manifest> {
        self.addons.iter().filter(|a| a.enabled).filter_map(|a| a.manifest.clone()).collect()
    }

    pub fn recent(&self) -> Vec<&Progress> {
        let mut latest: HashMap<&str, &Progress> = HashMap::new();
        for p in self.progress.values() {
            let slot = latest.entry(&p.content_id).or_insert(p);
            if p.updated_ms > slot.updated_ms {
                *slot = p;
            }
        }
        let mut out: Vec<_> = latest.into_values().filter(|p| !(p.finished() && p.kind == "movie")).collect();
        out.sort_by_key(|p| std::cmp::Reverse(p.updated_ms));
        out
    }

    pub fn is_watched(&self, id: &str, season: i64, episode: i64) -> bool {
        self.watched.contains(&watched_key(id, Some(season), Some(episode)))
    }
}

pub fn secret(name: &str) -> Option<String> {
    keyring::Entry::new("NuvioRs", name).ok()?.get_password().ok()
}

pub fn set_secret(name: &str, value: Option<&str>) -> Result<()> {
    let entry = keyring::Entry::new("NuvioRs", name)?;
    match value {
        Some(v) => entry.set_password(v)?,
        None => match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(e) => return Err(e.into()),
        },
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str, video: &str, at: i64, pos: i64) -> Progress {
        Progress { content_id: id.into(), kind: "series".into(), video_id: video.into(), position_ms: pos, duration_ms: 100, updated_ms: at, name: "N".into(), ..Default::default() }
    }

    #[test]
    fn older_server_progress_never_replaces_newer_local() {
        let mut s = State::fresh();
        s.merge_progress([p("a", "a:1", 10, 50)]);
        s.merge_progress([p("a", "a:1", 5, 1)]);
        assert_eq!(s.progress["a:1"].position_ms, 50);
        s.merge_progress([Progress { name: String::new(), ..p("a", "a:1", 20, 70) }]);
        assert_eq!((s.progress["a:1"].position_ms, s.progress["a:1"].name.as_str()), (70, "N"));
    }

    #[test]
    fn recent_shows_one_entry_per_title() {
        let mut s = State::fresh();
        s.merge_progress([p("a", "a:1", 1, 5), p("a", "a:2", 9, 5), p("b", "b:1", 4, 5)]);
        assert_eq!(s.recent().iter().map(|p| p.video_id.as_str()).collect::<Vec<_>>(), ["a:2", "b:1"]);
    }

    #[test]
    fn broken_state_is_kept_aside() {
        let dir = std::env::temp_dir().join(format!("nuvio-rs-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("state.json"), "{oops").unwrap();
        assert_eq!(State::load(&dir).profile, 1);
        assert!(dir.join("state.broken.json").exists());
        State::fresh().save(&dir).unwrap();
        assert!(State::load(&dir).autoplay_next);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
