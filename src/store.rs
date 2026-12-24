use crate::collections::Collection;
use crate::downloads::Download;
use crate::addon::{Manifest, Meta, Video};
use crate::sync::Pulled;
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
    pub key: String,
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

    pub fn server_key(&self) -> String {
        match (self.season, self.episode) {
            _ if !self.key.is_empty() => self.key.clone(),
            (Some(s), Some(e)) => format!("{}_s{s}e{e}", self.content_id),
            _ => self.content_id.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Change {
    Save { meta: Meta, at: i64 },
    Unsave { id: String, kind: String },
    Progress(Progress),
    DropProgress { key: String, at: i64 },
    Watched { id: String, kind: String, title: String, season: Option<i64>, episode: Option<i64>, at: i64 },
    Unwatched { id: String, season: Option<i64>, episode: Option<i64> },
    Addon { url: String, name: String, enabled: bool, add: bool },
    DropAddon { url: String },
    Collection { id: String, value: serde_json::Value },
    DropCollection { id: String },
    CollectionOrder { ids: Vec<String> },
    Home { rows: Vec<HomeRow>, show_type: bool, hide_unreleased: bool },
}

impl Change {
    fn slot(&self) -> (u8, String) {
        match self {
            Change::Save { meta, .. } => (0, meta.id.clone()),
            Change::Unsave { id, .. } => (0, id.clone()),
            Change::Progress(p) => (1, p.server_key()),
            Change::DropProgress { key, .. } => (1, key.clone()),
            Change::Watched { id, season, episode, .. } | Change::Unwatched { id, season, episode } => (2, watched_key(id, *season, *episode)),
            Change::Addon { url, .. } | Change::DropAddon { url } => (3, url.clone()),
            Change::Collection { id, .. } | Change::DropCollection { id } => (4, id.clone()),
            Change::CollectionOrder { .. } => (5, String::new()),
            Change::Home { .. } => (6, String::new()),
        }
    }

    pub fn is_collection(&self) -> bool {
        matches!(self.slot().0, 4 | 5)
    }

    pub fn is_home(&self) -> bool {
        self.slot().0 == 6
    }

    pub fn is_addon(&self) -> bool {
        self.slot().0 == 3
    }

    pub fn outdated(&self, server: &[Progress]) -> bool {
        let at = match self {
            Change::Progress(p) => p.updated_ms,
            Change::DropProgress { at, .. } => *at,
            _ => return false,
        };
        let key = self.slot().1;
        server.iter().any(|p| p.updated_ms > at && p.server_key() == key)
    }
}

pub type HomeRow = (String, bool, String);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Home {
    pub no_banner: bool,
    pub banner: Vec<String>,
    pub hide_unreleased: bool,
    pub no_watching: bool,
    pub no_upcoming: bool,
    pub no_premieres: bool,
    pub watching_order: usize,
    pub open_details: bool,
    pub hide_spoilers: bool,
    pub notify: bool,
    pub poster: Option<usize>,
    pub corners: Option<usize>,
    pub landscape: bool,
    pub style: usize,
    pub sections: Vec<(String, bool)>,
    pub own_rows: bool,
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
    pub rows: Vec<HomeRow>,
    pub home: Home,
    pub theme: String,
    pub black: bool,
    pub top_bar: bool,
    pub tray: bool,
    pub hide_type: bool,
    pub no_hover: bool,
    pub season_text: bool,
    pub no_sub_sync: bool,
    pub no_skip_lookup: bool,
    pub outside: String,
    pub auto_skip: Vec<String>,
    pub ask_watching: bool,
    pub tunes: HashMap<String, usize>,
    pub time_left: bool,
    pub usenet: crate::usenet::Settings,
    pub rules: crate::pick::Rules,
    pub debrid: crate::debrid::Settings,
    pub collections: Vec<Collection>,
    pub collection_rows: Vec<serde_json::Value>,
    pub addons: Vec<Entry>,
    pub library: Vec<Meta>,
    pub library_added: HashSet<String>,
    pub library_removed: HashSet<String>,
    pub addons_removed: HashSet<String>,
    pub progress: HashMap<String, Progress>,
    pub watched: HashSet<String>,
    pub unwatched: HashSet<String>,
    pub dismissed: HashMap<String, i64>,
    pub shuffle: HashMap<String, bool>,
    pub locked: bool,
    pub owner: Option<String>,
    pub two_way: bool,
    pub keep_off: bool,
    pub outbox: Vec<Change>,
    pub server_progress: HashSet<String>,
    pub server_watched: HashSet<String>,
    pub server_addons: HashMap<String, bool>,
    pub full_backup: bool,
    pub home_backup: bool,
    pub downloads: Vec<Download>,
}

pub fn watched_key(id: &str, season: Option<i64>, episode: Option<i64>) -> String {
    match (season, episode) {
        (Some(s), Some(e)) => format!("{id}|{s}|{e}"),
        _ => id.to_string(),
    }
}

const LOGIN: &str = if cfg!(debug_assertions) { "NuvioRs-dev" } else { "NuvioRs" };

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
            if let Some(old) = self.progress.get_mut(&p.video_id) {
                if old.updated_ms > p.updated_ms {
                    old.key = p.key;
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

    pub fn follow_addons(&mut self, server: &[Entry]) {
        let seen: HashMap<String, bool> = server.iter().map(|a| (crate::addon::normalize_url(&a.url), a.enabled)).collect();
        for a in &mut self.addons {
            let pending = self.outbox.iter().any(|c| c.slot() == (3, a.url.clone()));
            if let (Some(now), Some(before)) = (seen.get(&a.url), self.server_addons.get(&a.url))
                && now != before
                && !pending
            {
                a.enabled = *now;
            }
        }
        self.server_addons = seen;
    }

    pub fn queue_addon(&mut self, i: usize) {
        if let Some(a) = self.addons.get(i) {
            let name = a.manifest.as_ref().map(|m| m.name.clone()).unwrap_or_default();
            self.queue(Change::Addon { url: a.url.clone(), name, enabled: a.enabled, add: a.local });
        }
    }

    pub fn unhide(&mut self, ids: &HashSet<String>, urls: &[String]) {
        self.library_removed.retain(|id| !ids.contains(id));
        self.dismissed.retain(|id, _| !ids.contains(id));
        self.unwatched.retain(|key| !ids.contains(key.split('|').next().unwrap_or_default()));
        self.addons_removed.retain(|url| !urls.contains(url));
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

    pub fn arrange_rows(&mut self, order: &[String]) {
        let find = |key: &String| self.rows.iter().find(|r| r.0 == *key).cloned().unwrap_or_else(|| (key.clone(), true, String::new()));
        let mut wanted = order.iter().map(find).collect::<Vec<_>>().into_iter();
        for row in &mut self.rows {
            if order.contains(&row.0)
                && let Some(next) = wanted.next()
            {
                *row = next;
            }
        }
        self.rows.extend(wanted);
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

    pub fn queue(&mut self, change: Change) {
        if self.two_way {
            self.outbox.retain(|c| c.slot() != change.slot());
            self.outbox.push(change);
        }
    }

    pub fn mark_video(&mut self, meta: &Meta, video: Option<&Video>, on: bool, now: i64) {
        let (season, episode) = (video.map(|v| v.season), video.map(|v| v.episode));
        let video_id = video.map_or(&meta.id, |v| &v.id);
        self.mark(watched_key(&meta.id, season, episode), video_id, on, now);
        if video.is_none() && meta.kind != "movie" {
            return;
        }
        let progress = self.progress.get(video_id).cloned();
        let id = meta.id.clone();
        if on {
            self.queue(Change::Watched { id, kind: meta.kind.clone(), title: meta.name.clone(), season, episode, at: now });
            if let Some(p) = progress.filter(|p| p.updated_ms == now) {
                self.queue(Change::Progress(p));
            }
        } else {
            self.queue(Change::Unwatched { id, season, episode });
            if let Some(p) = progress {
                self.queue(Change::DropProgress { key: p.server_key(), at: now });
            }
        }
    }

    pub fn dismiss(&mut self, id: String, now: i64) {
        let keys: Vec<_> = self.progress.values().filter(|p| p.content_id == id).map(Progress::server_key).collect();
        for key in keys {
            self.queue(Change::DropProgress { key, at: now });
        }
        self.dismissed.insert(id, now);
    }

    pub fn merge_server(&mut self, library: Vec<Meta>, progress: Vec<Progress>, watched: Vec<String>) {
        let pending: HashSet<_> = self.outbox.iter().map(Change::slot).collect();
        self.merge_library(library);

        let keys: HashSet<_> = progress.iter().map(Progress::server_key).collect();
        if progress.len() < 1000 {
            let known = &self.server_progress;
            self.progress.retain(|_, p| {
                let key = p.server_key();
                !known.contains(&key) || keys.contains(&key) || pending.contains(&(1, key))
            });
        }
        let dropped: HashSet<_> = self.outbox.iter().filter_map(|c| if let Change::DropProgress { key, .. } = c { Some(key.clone()) } else { None }).collect();
        self.merge_progress(progress.into_iter().filter(|p| !dropped.contains(&p.server_key())));
        self.server_progress = keys;

        let keys: HashSet<_> = watched.iter().cloned().collect();
        let known = &self.server_watched;
        self.watched.retain(|k| !known.contains(k) || keys.contains(k) || pending.contains(&(2, k.clone())));
        self.merge_watched(watched);
        self.server_watched = keys;
    }

    pub fn claim(&mut self) -> bool {
        let first = self.owner.is_none() && self.email.is_some();
        if self.owner != self.email {
            self.owner = self.email.clone();
            self.two_way = false;
            self.keep_off = false;
            self.outbox.clear();
            self.server_progress.clear();
            self.server_watched.clear();
            self.server_addons.clear();
            self.full_backup = false;
            self.home_backup = false;
            self.home.own_rows = false;
        }
        first
    }

    fn queue_all(&mut self, new: Vec<Change>) {
        let slots: HashSet<_> = new.iter().map(Change::slot).collect();
        self.outbox.retain(|c| !slots.contains(&c.slot()));
        self.outbox.extend(new);
    }

    fn seen(&self, keys: impl IntoIterator<Item = String>, at: i64) -> Vec<Change> {
        let titles = self.library.iter().map(|m| (&m.id, &m.kind, &m.name));
        let titles: HashMap<_, _> = self.progress.values().map(|p| (&p.content_id, &p.kind, &p.name)).chain(titles).map(|(id, kind, name)| (id.as_str(), (kind, name))).collect();
        keys.into_iter()
            .map(|key| {
                let mut parts = key.split('|');
                let id = parts.next().unwrap_or_default();
                let (season, episode) = (parts.next().and_then(|n| n.parse().ok()), parts.next().and_then(|n| n.parse().ok()));
                let kind = titles.get(id).map_or(if season.is_some() { "series" } else { "movie" }.to_string(), |t| t.0.clone());
                Change::Watched { id: id.into(), kind, title: titles.get(id).map(|t| t.1.clone()).unwrap_or_default(), season, episode, at }
            })
            .collect()
    }

    pub fn offer(&mut self, server: &Pulled, now: i64) {
        let mut new = vec![];
        let urls: HashSet<_> = server.addons.iter().map(|a| crate::addon::normalize_url(&a.url)).collect();
        for a in self.addons.iter_mut().filter(|a| !urls.contains(&a.url)) {
            a.local = true;
            let name = a.manifest.as_ref().map(|m| m.name.clone()).unwrap_or_default();
            new.push(Change::Addon { url: a.url.clone(), name, enabled: a.enabled, add: true });
        }
        let ids: HashSet<_> = server.library.iter().map(|m| &m.id).collect();
        for (i, m) in self.library.iter().enumerate().filter(|(_, m)| !ids.contains(&m.id)) {
            self.library_added.insert(m.id.clone());
            new.push(Change::Save { meta: m.clone(), at: now - i as i64 });
        }
        let there: HashMap<_, _> = server.progress.iter().map(|p| (p.server_key(), p.updated_ms)).collect();
        let newer = |p: &&Progress| !self.dismissed.contains_key(&p.content_id) && there.get(&p.server_key()).is_none_or(|at| *at < p.updated_ms);
        new.extend(self.progress.values().filter(newer).cloned().map(Change::Progress));
        let there: HashSet<_> = server.watched.iter().collect();
        new.extend(self.seen(self.watched.iter().filter(|k| !there.contains(k)).cloned(), now));
        let name = |c: &serde_json::Value| c["id"].as_str().map(String::from);
        let there: HashSet<_> = server.collections.iter().flatten().filter_map(name).collect();
        new.extend(self.collection_rows.iter().filter_map(|c| Some(Change::Collection { id: name(c).filter(|id| !there.contains(id))?, value: c.clone() })));
        self.queue_all(new);
    }

    pub fn take_in(&mut self, got: Pulled, now: i64) -> [usize; 4] {
        let ids = got.library.iter().map(|m| m.id.clone()).chain(got.progress.iter().map(|p| p.content_id.clone())).collect();
        let urls: Vec<_> = got.addons.iter().map(|a| crate::addon::normalize_url(&a.url)).collect();
        self.unhide(&ids, &urls);
        let (mut new, mut counts) = (vec![], [0; 4]);
        for (a, url) in got.addons.into_iter().zip(urls) {
            if self.addons.iter().any(|x| x.url == url) {
                continue;
            }
            let name = a.manifest.as_ref().map(|m| m.name.clone()).unwrap_or_default();
            new.push(Change::Addon { url: url.clone(), name, enabled: a.enabled, add: true });
            self.addons.push(Entry { url, local: true, ..a });
            counts[0] += 1;
        }
        let have: HashSet<_> = self.library.iter().map(|m| m.id.clone()).collect();
        for m in got.library.into_iter().filter(|m| !have.contains(&m.id)) {
            self.library_added.insert(m.id.clone());
            new.push(Change::Save { meta: m.clone(), at: now - counts[1] as i64 });
            self.library.push(m);
            counts[1] += 1;
        }
        for p in got.progress {
            if self.progress.get(&p.video_id).is_none_or(|old| old.updated_ms < p.updated_ms) {
                new.push(Change::Progress(p.clone()));
                self.merge_progress([p]);
                counts[2] += 1;
            }
        }
        let fresh: Vec<_> = got.watched.into_iter().filter(|k| self.watched.insert(k.clone())).collect();
        self.unwatched.retain(|k| !fresh.contains(k));
        counts[3] = fresh.len();
        new.extend(self.seen(fresh, now));
        if self.two_way {
            self.queue_all(new);
        }
        counts
    }

    pub fn settle(&mut self, sent: &[Change]) {
        for change in sent {
            let latest = self.outbox.contains(change);
            self.outbox.retain(|c| c != change);
            let (_, key) = change.slot();
            match change {
                Change::Save { .. } if latest => drop(self.library_added.remove(&key)),
                Change::Unsave { .. } if latest => drop(self.library_removed.remove(&key)),
                Change::Progress(_) => drop(self.server_progress.insert(key)),
                Change::DropProgress { .. } => drop(self.server_progress.remove(&key)),
                Change::Watched { .. } => drop(self.server_watched.insert(key)),
                Change::Addon { enabled, .. } => {
                    if let Some(a) = self.addons.iter_mut().find(|a| a.url == key) {
                        a.local = false;
                    }
                    self.server_addons.insert(key, *enabled);
                }
                Change::DropAddon { .. } if latest => {
                    self.addons_removed.remove(&key);
                    self.server_addons.remove(&key);
                }
                Change::Unwatched { .. } => {
                    self.server_watched.remove(&key);
                    if latest {
                        self.unwatched.remove(&key);
                    }
                }
                _ => {}
            }
        }
    }

    pub fn random_episode<'a>(&self, meta: &'a Meta, current: Option<&str>, shown: &mut HashSet<String>, now: i64) -> Option<&'a Video> {
        let all = self.shuffle.get(&meta.id).copied().unwrap_or(true);
        let done = |v: &Video| self.is_watched(&meta.id, v.season, v.episode) || self.progress.get(&v.id).is_some_and(Progress::finished);
        let out = |v: &Video| v.released.as_deref().and_then(crate::calendar::air).is_none_or(|(_, at)| at <= now);
        let choice: Vec<&Video> = meta.videos.iter().filter(|v| v.season > 0 && v.episode > 0 && Some(v.id.as_str()) != current && out(v) && (all || !done(v))).collect();
        if choice.iter().all(|v| shown.contains(&v.id)) {
            shown.retain(|id| !choice.iter().any(|v| v.id == *id));
        }
        let fresh: Vec<_> = choice.into_iter().filter(|v| !shown.contains(&v.id)).collect();
        let mut dice = [0; 8];
        let _ = getrandom::fill(&mut dice);
        let pick = *fresh.get((u64::from_le_bytes(dice) % fresh.len().max(1) as u64) as usize)?;
        shown.insert(pick.id.clone());
        Some(pick)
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
    keyring::Entry::new(LOGIN, name).ok()?.get_password().ok()
}

pub fn set_secret(name: &str, value: Option<&str>) -> Result<()> {
    let entry = keyring::Entry::new(LOGIN, name)?;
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
    fn addon_changes_go_both_ways() {
        let entry = |url: &str, enabled| Entry { url: format!("https://{url}/manifest.json"), enabled, manifest: None, local: false };
        let mut s = State { two_way: true, ..State::fresh() };
        s.addons = vec![entry("a", false), entry("b", true)];
        s.follow_addons(&[entry("a", true), entry("b", true)]);
        assert!(!s.addons[0].enabled);
        s.follow_addons(&[entry("a", true), entry("b", false)]);
        assert!(!s.addons[0].enabled && !s.addons[1].enabled);

        s.addons.push(Entry { local: true, ..entry("c", true) });
        s.queue_addon(2);
        s.addons[2].enabled = false;
        s.queue_addon(2);
        assert_eq!(s.outbox, [Change::Addon { url: "https://c/manifest.json".into(), name: "".into(), enabled: false, add: true }]);
        s.settle(&s.outbox.clone());
        assert!(!s.addons[2].local && s.outbox.is_empty());

        s.addons_removed.insert("https://a/manifest.json".into());
        s.queue(Change::DropAddon { url: "https://a/manifest.json".into() });
        s.settle(&s.outbox.clone());
        assert!(s.addons_removed.is_empty());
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

    fn title(id: &str, kind: &str) -> Meta {
        Meta { id: id.into(), kind: kind.into(), name: "T".into(), ..Default::default() }
    }

    #[test]
    fn nothing_is_queued_until_two_way_is_on() {
        let mut s = State::fresh();
        s.merge_progress([p("a", "a", 1, 5)]);
        s.mark_video(&title("a", "movie"), None, true, 2);
        s.dismiss("a".into(), 3);
        assert!(s.outbox.is_empty());
    }

    #[test]
    fn only_the_last_change_to_an_item_is_sent() {
        let mut s = State { two_way: true, ..State::fresh() };
        let m = title("a", "movie");
        s.mark_video(&m, None, true, 1);
        s.mark_video(&m, None, false, 2);
        assert_eq!(s.outbox, [Change::Unwatched { id: "a".into(), season: None, episode: None }]);
        s.mark_video(&title("show", "series"), None, false, 3);
        assert_eq!(s.outbox.len(), 1, "a whole show must never be sent as one delete");
    }

    #[test]
    fn removals_on_another_device_arrive_but_local_only_items_stay() {
        let mut s = State::fresh();
        s.watched.insert("mine".into());
        s.merge_progress([p("local", "local", 1, 5)]);
        s.merge_server(vec![], vec![p("a", "a", 1, 5)], vec!["a".into(), "b".into()]);
        s.merge_server(vec![], vec![], vec!["b".into()]);
        assert!(s.watched.contains("mine") && s.watched.contains("b") && !s.watched.contains("a"));
        assert_eq!(s.progress.keys().collect::<Vec<_>>(), ["local"]);
    }

    #[test]
    fn unsent_changes_survive_a_sync_and_sent_ones_follow_the_server() {
        let mut s = State { two_way: true, ..State::fresh() };
        let m = title("a", "movie");
        s.merge_server(vec![], vec![p("a", "a", 1, 50)], vec!["a".into()]);
        s.mark_video(&m, None, false, 5);
        s.merge_server(vec![], vec![p("a", "a", 1, 50)], vec!["a".into()]);
        assert!(!s.watched.contains("a") && s.progress["a"].position_ms == 0);
        let sent = s.outbox.clone();
        s.settle(&sent);
        assert!(s.outbox.is_empty() && s.unwatched.is_empty());
        s.merge_server(vec![], vec![], vec!["a".into()]);
        assert!(s.watched.contains("a"), "marked again on another device");
    }

    #[test]
    fn a_change_made_while_sending_is_kept() {
        let mut s = State { two_way: true, ..State::fresh() };
        let m = title("a", "movie");
        s.mark_video(&m, None, true, 1);
        let sent = s.outbox.clone();
        s.mark_video(&m, None, false, 2);
        s.settle(&sent);
        assert_eq!(s.outbox, [Change::Unwatched { id: "a".into(), season: None, episode: None }]);
        assert!(s.unwatched.contains("a"));
    }

    #[test]
    fn newer_progress_on_the_server_wins() {
        let old = Change::Progress(p("a", "a", 5, 10));
        assert!(old.outdated(&[p("a", "a", 6, 90)]) && !old.outdated(&[p("a", "a", 4, 90)]) && !old.outdated(&[p("b", "b", 9, 90)]));
        let episode = Progress { season: Some(1), episode: Some(2), ..p("a", "x", 1, 1) };
        assert_eq!(episode.server_key(), "a_s1e2");
    }

    #[test]
    fn the_first_sign_in_sends_what_nuvio_is_missing() {
        let mut s = State { email: Some("a".into()), ..State::fresh() };
        let addon = |url: &str| Entry { url: url.into(), enabled: true, manifest: None, local: false };
        s.addons = vec![addon("https://a/manifest.json"), addon("https://b/manifest.json")];
        s.library = vec![title("m1", "movie"), title("m2", "movie")];
        s.merge_progress([p("m1", "m1", 10, 5), p("m2", "m2", 30, 5), p("m3", "m3", 10, 5)]);
        s.dismissed.insert("m3".into(), 20);
        s.watched = ["tt9|1|2".to_string(), "m2".into()].into();
        s.collection_rows = vec![serde_json::json!({"id": "c1"}), serde_json::json!({"id": "c2"})];
        let server = Pulled {
            addons: vec![addon("https://b/manifest.json")],
            library: vec![title("m2", "movie")],
            progress: vec![p("m1", "m1", 20, 9), p("m2", "m2", 20, 9)],
            watched: vec!["m2".into()],
            collections: Some(vec![serde_json::json!({"id": "c2"})]),
            ..Pulled::default()
        };
        assert!(s.claim());
        s.offer(&server, 100);
        let mut slots: Vec<_> = s.outbox.iter().map(Change::slot).collect();
        slots.sort();
        let want = [(0, "m1"), (1, "m2"), (2, "tt9|1|2"), (3, "https://a/manifest.json"), (4, "c1")].map(|(n, k)| (n, k.to_string()));
        assert_eq!(slots, want);
        s.set_addons(server.addons);
        s.merge_server(server.library, server.progress, server.watched);
        assert_eq!((s.addons.len(), s.library.len(), s.watched.len()), (2, 2, 2));
        assert!(!s.claim());
        assert!(!State::fresh().claim());
    }

    #[test]
    fn a_copy_adds_what_is_missing_and_can_be_repeated() {
        let mut s = State { two_way: true, ..State::fresh() };
        s.library = vec![title("m1", "movie")];
        s.merge_progress([p("m1", "m1", 50, 5)]);
        s.library_removed.insert("m2".into());
        let got = || Pulled {
            addons: vec![Entry { url: "https://a".into(), enabled: true, manifest: None, local: true }],
            library: vec![title("m1", "movie"), title("m2", "movie")],
            progress: vec![p("m1", "m1", 10, 5), p("m2", "m2", 10, 5)],
            watched: vec!["m2".into()],
            ..Pulled::default()
        };
        assert_eq!(s.take_in(got(), 100), [1, 1, 1, 1]);
        assert_eq!(s.progress["m1"].updated_ms, 50);
        assert_eq!(s.outbox.len(), 4);
        assert_eq!(s.take_in(got(), 200), [0; 4]);
        assert_eq!(s.outbox.len(), 4);
    }

    #[test]
    fn shuffle_goes_through_every_episode_before_repeating() {
        let video = |season, episode, released: &str| Video { id: format!("s:{season}:{episode}"), season, episode, released: Some(released.into()), ..Video::default() };
        let old = "2020-01-01T00:00:00Z";
        let meta = Meta { id: "s".into(), videos: vec![video(0, 1, old), video(1, 1, old), video(1, 2, old), video(1, 3, old), video(1, 4, "2999-01-01T00:00:00Z")], ..Meta::default() };
        let (mut s, mut shown, now) = (State::fresh(), HashSet::new(), 1_800_000_000_000);
        s.shuffle.insert("s".into(), true);
        s.watched.insert(watched_key("s", Some(1), Some(1)));
        let mut got: Vec<_> = (0..3).filter_map(|_| s.random_episode(&meta, None, &mut shown, now)).map(|v| v.id.clone()).collect();
        got.sort();
        assert_eq!(got, ["s:1:1", "s:1:2", "s:1:3"]);
        assert!(s.random_episode(&meta, None, &mut shown, now).is_some());
        s.shuffle.insert("s".into(), false);
        for _ in 0..9 {
            assert_eq!(s.random_episode(&meta, Some("s:1:2"), &mut shown, now).unwrap().id, "s:1:3");
        }
        s.watched.extend([watched_key("s", Some(1), Some(2)), watched_key("s", Some(1), Some(3))]);
        assert!(s.random_episode(&meta, None, &mut shown, now).is_none());
    }

    #[test]
    fn another_account_never_gets_the_first_ones_changes() {
        let mut s = State { email: Some("a".into()), ..State::fresh() };
        s.claim();
        s.two_way = true;
        s.mark_video(&title("x", "movie"), None, true, 1);
        s.claim();
        assert!(s.two_way && s.outbox.len() == 1);
        s.email = Some("b".into());
        s.claim();
        assert!(!s.two_way && s.outbox.is_empty() && s.watched.contains("x"));
    }

    #[test]
    fn newer_local_progress_keeps_the_servers_key() {
        let mut s = State::fresh();
        s.merge_progress([p("a", "a", 9, 5)]);
        s.merge_progress([Progress { key: "theirs".into(), ..p("a", "a", 1, 1) }]);
        assert!(s.progress["a"].position_ms == 5 && s.progress["a"].server_key() == "theirs");
    }

    #[test]
    fn moving_rows_leaves_unknown_ones_in_place() {
        let mut s = State::fresh();
        s.rows = ["a", "phone", "b"].iter().map(|k| (k.to_string(), *k != "b", format!("{k}!"))).collect();
        s.arrange_rows(&["b".into(), "new".into(), "a".into()]);
        let got: Vec<_> = s.rows.iter().map(|r| (r.0.as_str(), r.1, r.2.as_str())).collect();
        assert_eq!(got, [("b", false, "b!"), ("phone", true, "phone!"), ("new", true, ""), ("a", true, "a!")]);
    }

    #[test]
    fn files_from_older_versions_still_load() {
        let old = r#"{"profile":2,"progress":{"a":{"content_id":"a","kind":"movie","video_id":"a","position_ms":5}},"watched":["b"]}"#;
        let s: State = serde_json::from_str(old).unwrap();
        assert!(s.profile == 2 && s.progress["a"].position_ms == 5 && s.watched.contains("b") && !s.two_way);
    }
}
