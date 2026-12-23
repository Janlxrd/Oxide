use crate::addon::{Manifest, Meta, Video};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub url: String,
    pub enabled: bool,
    pub manifest: Option<Manifest>,
    #[serde(default)]
    pub local: bool,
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
    pub library_added: HashSet<String>,
    pub library_removed: HashSet<String>,
    pub addons_removed: HashSet<String>,
    pub progress: HashMap<String, Progress>,
    pub watched: HashSet<String>,
    pub unwatched: HashSet<String>,
    pub dismissed: HashMap<String, i64>,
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
        let old = std::mem::take(&mut self.addons);
        for mut a in incoming {
            a.url = crate::addon::normalize_url(&a.url);
            if self.addons_removed.contains(&a.url) || self.addons.iter().any(|x| x.url == a.url) {
                continue;
            }
            if let Some(o) = old.iter().find(|o| o.url == a.url) {
                a = o.clone();
            }
            self.addons.push(a);
        }
        for a in old {
            if a.local && !self.addons.iter().any(|x| x.url == a.url) {
                self.addons.push(a);
            }
        }
    }

    pub fn merge_library(&mut self, incoming: Vec<Meta>) {
        let mut out: Vec<Meta> = incoming.into_iter().filter(|m| !self.library_removed.contains(&m.id)).collect();
        for m in self.library.drain(..) {
            if self.library_added.contains(&m.id) && !out.iter().any(|x| x.id == m.id) {
                out.push(m);
            }
        }
        self.library = out;
    }

    pub fn manifests(&self) -> Vec<Manifest> {
        self.addons.iter().filter(|a| a.enabled).filter_map(|a| a.manifest.clone()).collect()
    }

    pub fn recent(&self) -> Vec<&Progress> {
        let mut latest: HashMap<&str, &Progress> = HashMap::new();
        for p in self.progress.values().filter(|p| p.position_ms > 0) {
            let slot = latest.entry(&p.content_id).or_insert(p);
            if p.updated_ms > slot.updated_ms {
                *slot = p;
            }
        }
        let mut out: Vec<_> = latest.into_values().filter(|p| !(p.finished() && p.kind == "movie") && self.dismissed.get(&p.content_id).is_none_or(|at| p.updated_ms > *at)).collect();
        out.sort_by_key(|p| std::cmp::Reverse(p.updated_ms));
        out
    }

    pub fn mark(&mut self, key: String, video_id: &str, on: bool, now: i64) {
        let progress = self.progress.get_mut(video_id);
        if on {
            if let Some(p) = progress.filter(|p| !p.finished()) {
                p.duration_ms = p.duration_ms.max(1);
                p.position_ms = p.duration_ms;
                p.updated_ms = now;
            }
            self.unwatched.remove(&key);
            self.watched.insert(key);
        } else {
            if let Some(p) = progress {
                p.position_ms = 0;
                p.updated_ms = now;
            }
            self.watched.remove(&key);
            self.unwatched.insert(key);
        }
    }

    pub fn merge_watched(&mut self, incoming: Vec<String>) {
        self.watched.extend(incoming.into_iter().filter(|k| !self.unwatched.contains(k)));
    }

    pub fn next_after<'a>(&self, meta: &'a Meta, video_id: &str) -> Option<&'a Video> {
        let mut next = meta.next_video(video_id)?;
        while self.is_watched(&meta.id, next.season, next.episode) {
            next = meta.next_video(&next.id)?;
        }
        Some(next)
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
    fn unwatching_sticks_after_sync_and_clears_progress() {
        let mut s = State::fresh();
        s.merge_progress([p("a", "a:1", 1, 95)]);
        s.watched.insert("a|1|1".into());
        s.mark("a|1|1".into(), "a:1", false, 10);
        s.merge_watched(vec!["a|1|1".into(), "a|1|2".into()]);
        s.merge_progress([p("a", "a:1", 1, 95)]);
        assert!(!s.is_watched("a", 1, 1) && s.is_watched("a", 1, 2));
        assert_eq!(s.progress["a:1"].position_ms, 0);
        assert!(s.recent().is_empty());
        s.mark("a|1|1".into(), "a:1", true, 11);
        assert!(s.is_watched("a", 1, 1) && s.progress["a:1"].finished());
    }

    #[test]
    fn removed_title_returns_only_when_watched_again() {
        let mut s = State::fresh();
        s.merge_progress([p("a", "a:1", 5, 50)]);
        s.dismissed.insert("a".into(), 5);
        s.merge_progress([p("a", "a:1", 5, 50)]);
        assert!(s.recent().is_empty());
        s.merge_progress([p("a", "a:1", 6, 60)]);
        assert_eq!(s.recent().len(), 1);
    }

    #[test]
    fn next_episode_skips_watched_ones() {
        let mut s = State::fresh();
        let videos = (1..=4).map(|e| Video { id: format!("a:{e}"), season: 1, episode: e, ..Default::default() }).collect();
        let meta = Meta { id: "a".into(), videos, ..Default::default() };
        s.mark("a|1|2".into(), "a:2", true, 1);
        assert_eq!(s.next_after(&meta, "a:1").unwrap().id, "a:3");
        s.mark("a|1|3".into(), "a:3", true, 1);
        s.mark("a|1|4".into(), "a:4", true, 1);
        assert!(s.next_after(&meta, "a:1").is_none());
    }

    #[test]
    fn sync_keeps_choices_made_on_this_pc() {
        let entry = |url: &str, enabled, local| Entry { url: url.into(), enabled, manifest: None, local };
        let mut s = State::fresh();
        s.addons = vec![entry("https://a/manifest.json", false, false), entry("https://gone/manifest.json", true, false), entry("https://mine/manifest.json", true, true)];
        s.addons_removed.insert("https://b/manifest.json".into());
        s.set_addons(vec![entry("https://b", true, false), entry("https://a", true, false)]);
        let got: Vec<_> = s.addons.iter().map(|a| (a.url.as_str(), a.enabled)).collect();
        assert_eq!(got, [("https://a/manifest.json", false), ("https://mine/manifest.json", true)]);
        let title = |id: &str| Meta { id: id.into(), ..Default::default() };
        s.library = vec![title("old"), title("mine")];
        s.library_added.insert("mine".into());
        s.library_removed.insert("hidden".into());
        s.merge_library(vec![title("server"), title("hidden")]);
        assert_eq!(s.library.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["server", "mine"]);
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
