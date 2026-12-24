use crate::core::{Core, Line, ROW_ITEMS, Target, Which, airs, catalog_key, feed_line, find_meta, kind_name, now_ms, post, poster, released};
use crate::{FeedRow, HomeLine, Poster, Theme, folder};
use nuvio::addon::{Catalog, Manifest, Meta};
use nuvio::calendar;
use nuvio::collections::Collection;
use nuvio::store::{Change, Progress, set_secret};
use slint::{ComponentHandle, Model, ModelRc};
use std::collections::{HashMap, HashSet};

pub const CONTINUE: &str = "continue";
pub const UPCOMING: &str = "upcoming";
const BANNER_LISTS: usize = 2;
const POSTERS: [f32; 4] = [146., 176., 206., 236.];
const LANDSCAPE: f32 = 1.64;
const SECTIONS: [(&str, &str); 6] = [("episodes", "Seasons and episodes"), ("cast", "Cast"), ("trailers", "Trailers"), ("details", "Details"), ("series", "Film series"), ("alike", "More like this")];
const RATING_POSTERS: [&str; 4] = ["ratingposterdb.com", "aioratings.com", "top-posters.com", "btttr.cc"];

pub fn own_poster(link: &str, id: &str, kind: &str, wide: bool) -> Option<String> {
    if link.is_empty() || (wide && !link.contains("{shape}")) {
        return None;
    }
    let (space, raw) = if id.starts_with("tt") { ("imdb", id) } else { id.split_once(':')? };
    let kind = if kind == "movie" { "movie" } else { "series" };
    let typed = if matches!(space, "tmdb" | "tvdb") { format!("{kind}-{raw}") } else { raw.to_string() };
    if link.contains("{imdb_id}") && matches!(space, "tmdb" | "tvdb") && RATING_POSTERS.iter().any(|s| link.contains(s)) {
        return own_poster(&link.replace("/imdb/", &format!("/{space}/")).replace("{imdb_id}", &typed), id, kind, wide);
    }
    let value = |name: &str| match name {
        "id" => Some(id),
        "id_type" => Some(space),
        "typed_id" => Some(typed.as_str()),
        "type" => Some(kind),
        "shape" => Some(if wide { "landscape" } else { "poster" }),
        _ => name.strip_suffix("_id").filter(|n| *n == space).map(|_| raw),
    };
    let mut out = String::new();
    let mut rest = link;
    while let Some((before, after)) = rest.split_once('{') {
        let (names, end) = after.split_once('}')?;
        let needed = names.strip_suffix('?');
        out.push_str(before);
        match names.trim_end_matches('?').split('|').find_map(value) {
            Some(v) => out.push_str(v),
            None if needed.is_some() => {}
            None => return None,
        }
        rest = end;
    }
    Some(out + rest)
}

fn sections(saved: &[(String, bool)]) -> Vec<(&'static str, &'static str, bool)> {
    let known = |key: &str| SECTIONS.iter().find(|s| s.0 == key);
    let mut all: Vec<_> = saved.iter().filter_map(|(key, on)| known(key).map(|s| (s.0, s.1, *on))).collect();
    all.extend(SECTIONS.iter().filter(|s| !saved.iter().any(|(key, _)| key == s.0)).map(|s| (s.0, s.1, true)));
    all
}
const CORNERS: [f32; 5] = [0., 4., 8., 12., 18.];

enum Source {
    List(Manifest, Catalog),
    Folders(Collection),
}

struct Row {
    key: String,
    usual: String,
    name: String,
    from: String,
    on: bool,
    source: Source,
}

impl Row {
    fn pinned(&self) -> bool {
        matches!(&self.source, Source::Folders(c) if c.pinned)
    }

    fn title(&self) -> &str {
        if self.name.is_empty() { &self.usual } else { &self.name }
    }
}

struct Watching {
    at: i64,
    airs: Option<i64>,
    item: Poster,
    meta: Meta,
}

impl Core {
    fn usual_rows(&self) -> Vec<Row> {
        let mut seen = HashSet::new();
        let mut rows = vec![];
        for m in self.state.manifests() {
            for c in m.home_catalogs() {
                let key = catalog_key(&m, c);
                if seen.insert(key.clone()) {
                    let from = format!("{} • {}", m.name, kind_name(&c.kind));
                    rows.push(Row { key, usual: self.titled(&c.name, &c.kind), name: String::new(), from, on: true, source: Source::List(m.clone(), c.clone()) });
                }
            }
        }
        rows.extend(self.state.collections.iter().map(|c| Row {
            key: format!("collection_{}", c.id),
            usual: c.title.clone(),
            name: String::new(),
            from: "Collection".into(),
            on: true,
            source: Source::Folders(c.clone()),
        }));
        rows
    }

    fn home_rows(&self) -> Vec<Row> {
        let mut rows = self.usual_rows();
        let saved: HashMap<&str, usize> = self.state.rows.iter().enumerate().map(|(i, r)| (r.0.as_str(), i)).collect();
        for row in &mut rows {
            if let Some(i) = saved.get(row.key.as_str()) {
                (row.on, row.name) = (self.state.rows[*i].1, self.state.rows[*i].2.clone());
            }
        }
        rows.sort_by_key(|r| (!r.pinned(), saved.get(r.key.as_str()).copied().unwrap_or(usize::MAX)));
        rows
    }

    pub fn rebuild_home(&mut self) {
        self.ui.set_empty(self.state.addons.is_empty());
        let wanted = self.home_rows();
        let mut old: Vec<Line> = std::mem::take(&mut self.home.lines);
        let mut rows = vec![];
        let take = |old: &mut Vec<Line>, key: &str| old.iter().position(|l| l.key == key).map(|i| old.swap_remove(i));
        for (key, title) in [(CONTINUE, "Continue Watching"), (UPCOMING, "Upcoming")] {
            if let Some(line) = take(&mut old, key) {
                rows.push(FeedRow { title: title.into(), wide: true, items: ModelRc::from(line.items.clone()), ..Default::default() });
                self.home.lines.push(line);
            }
        }
        for row in wanted.into_iter().filter(|r| r.on) {
            let title = row.title().to_string();
            let mut line = take(&mut old, &row.key).unwrap_or_else(|| feed_line(row.key));
            match row.source {
                Source::List(m, c) => {
                    line.source = Some((m, c));
                    rows.push(FeedRow { title: title.into(), more: true, items: ModelRc::from(line.items.clone()), ..Default::default() });
                }
                Source::Folders(c) => {
                    line.covers = folder::covers(&c.folders);
                    line.items.set_vec(folder::cards(&c.id, &c.folders));
                    line.images = false;
                    rows.push(folder::row(&title, &line.items));
                }
            }
            self.home.lines.push(line);
        }
        self.home.rows.set_vec(rows);
        self.refresh_continue();
        self.home_visible(0, 1000);
        for i in 0..self.home.lines.len() {
            if self.state.home.banner.contains(&self.home.lines[i].key) {
                self.load_line(i);
            }
        }
        self.pick_heroes();
    }

    pub fn refresh_continue(&mut self) {
        if self.state.home.no_watching {
            self.show_watching(CONTINUE, "Continue Watching", vec![]);
            return self.show_watching(UPCOMING, "Upcoming", vec![]);
        }
        let recent: Vec<Progress> = self.state.recent().into_iter().take(ROW_ITEMS).cloned().collect();
        let (hide_art, no_upcoming) = (self.state.home.hide_spoilers, self.state.home.no_upcoming);
        let mut all = vec![];
        let mut lookup = vec![];
        for p in recent {
            let cached = self.known_meta(&p.kind, &p.content_id);
            if cached.is_none() {
                lookup.push((p.kind.clone(), p.content_id.clone()));
                if p.finished() || p.name.is_empty() {
                    continue;
                }
            }
            let mut meta = Meta { id: p.content_id.clone(), kind: p.kind.clone(), name: p.name.clone(), poster: p.poster.clone(), background: p.background.clone().or(p.poster.clone()), ..Default::default() };
            if let Some(c) = &cached {
                meta.name = c.name.clone();
                meta.poster = c.poster.clone().or(meta.poster);
                meta.background = c.background.clone().or(meta.background);
            }
            let mut item = Poster { progress: if p.finished() { 0.0 } else { p.fraction() }, ..poster(&meta, &self.state) };
            item.note = p.episode_title.clone().unwrap_or_default().into();
            if let (Some(s), Some(e)) = (p.season, p.episode) {
                item.over = format!("S{s} E{e}").into();
            }
            let mut later = None;
            let video = if p.finished() {
                let Some(next) = cached.as_ref().and_then(|c| self.state.next_after(c, &p.video_id)) else { continue };
                item.tag = if released(next) {
                    "Next up".into()
                } else if let Some(when) = airs(next).filter(|_| !no_upcoming) {
                    later = next.released.as_deref().and_then(calendar::air).map(|a| a.1);
                    when.into()
                } else {
                    continue;
                };
                Some(next)
            } else {
                let left = (p.duration_ms - p.position_ms).max(0) / 60_000;
                if p.duration_ms > 0 {
                    item.tag = if left >= 60 { format!("{}h {}m left", left / 60, left % 60) } else { format!("{left}m left") }.into();
                }
                cached.as_ref().and_then(|c| c.videos.iter().find(|v| v.id == p.video_id))
            };
            if let Some(v) = video {
                item.over = format!("S{} E{}", v.season, v.episode).into();
                item.note = v.title.as_str().into();
                meta.background = v.thumbnail.clone().filter(|_| !(hide_art && p.finished())).or(meta.background);
            }
            all.push(Watching { at: p.updated_ms, airs: later, item, meta });
        }
        self.add_premieres(&mut all);
        all.sort_by_key(|w| std::cmp::Reverse(w.at));
        let mut upcoming = vec![];
        if self.state.home.watching_order > 0 {
            (upcoming, all) = all.into_iter().partition(|w| w.airs.is_some());
            upcoming.sort_by_key(|w| w.airs);
        }
        if self.state.home.watching_order == 1 {
            all.append(&mut upcoming);
        }
        self.show_watching(CONTINUE, "Continue Watching", all);
        self.show_watching(UPCOMING, "Upcoming", upcoming);
        if !lookup.is_empty() {
            let (client, manifests, dir) = (self.client.clone(), self.state.manifests(), self.dir.clone());
            self.rt.spawn(async move {
                let jobs = lookup.iter().map(|(kind, id)| find_meta(&client, &manifests, &dir, kind, id));
                let got = futures_util::future::join_all(jobs).await;
                if got.iter().any(Result::is_ok) {
                    post(Core::refresh_continue);
                }
            });
        }
    }

    fn add_premieres(&self, all: &mut Vec<Watching>) {
        if self.state.home.no_premieres {
            return;
        }
        let now = now_ms();
        let started = |id: &str| self.state.progress.values().any(|p| p.content_id == id) || self.state.dismissed.contains_key(id);
        for s in self.shows.iter().filter(|s| self.state.library.iter().any(|m| m.id == s.id)) {
            let Some((v, at)) = s.premiere(now) else { continue };
            if started(&s.id) || self.state.is_watched(&s.id, 1, 1) || (at > now && self.state.home.no_upcoming) {
                continue;
            }
            let art = v.thumbnail.clone().filter(|_| !self.state.home.hide_spoilers);
            let meta = Meta { id: s.id.clone(), kind: s.kind.clone(), name: s.name.clone(), poster: s.poster.clone(), background: art.or(s.background.clone()), ..Default::default() };
            let tag = if at > now { airs(v).unwrap_or_default().replacen("Airs", "Premieres", 1) } else { "Premiere".into() };
            let item = Poster { over: "S1 E1".into(), note: v.title.as_str().into(), tag: tag.into(), ..poster(&meta, &self.state) };
            all.push(Watching { at: if at > now { 0 } else { at }, airs: Some(at).filter(|at| *at > now), item, meta });
        }
    }

    fn show_watching(&mut self, key: &str, title: &str, all: Vec<Watching>) {
        let at = self.home.lines.iter().position(|l| l.key == key);
        if all.is_empty() {
            if let Some(at) = at {
                self.home.lines.remove(at);
                self.home.rows.remove(at);
            }
            return;
        }
        let at = at.unwrap_or_else(|| {
            let at = usize::from(key == UPCOMING && self.home.lines.first().is_some_and(|l| l.key == CONTINUE));
            let line = Line { fetched: true, ..feed_line(key.into()) };
            self.home.rows.insert(at, FeedRow { title: title.into(), wide: true, items: ModelRc::from(line.items.clone()), ..Default::default() });
            self.home.lines.insert(at, line);
            at
        });
        let (mut items, metas): (Vec<Poster>, Vec<Meta>) = all.into_iter().map(|w| (w.item, w.meta)).unzip();
        let line = &mut self.home.lines[at];
        let same = line.metas.iter().map(|m| (&m.id, &m.background)).eq(metas.iter().map(|m| (&m.id, &m.background)));
        for (i, item) in items.iter_mut().enumerate() {
            if let Some(old) = line.items.row_data(i).filter(|o| same && o.ready) {
                item.image = old.image;
                item.ready = true;
            }
        }
        if line.items.row_count() == items.len() {
            items.into_iter().enumerate().for_each(|(i, item)| line.items.set_row_data(i, item));
        } else {
            line.items.set_vec(items);
        }
        line.metas = metas;
        if !same || !line.images {
            line.images = false;
            self.load_images(Which::Home, at);
        }
    }

    pub fn watching(&mut self, id: &str) -> Option<(Meta, Target, bool)> {
        let shown = self.home.lines.iter().filter(|l| l.key == CONTINUE || l.key == UPCOMING).flat_map(|l| &l.metas).find(|m| m.id == id)?.clone();
        let p = self.state.recent().into_iter().find(|p| p.content_id == id).cloned();
        let meta = self.known_meta(&shown.kind, id).map_or_else(|| shown.clone(), |m| (*m).clone());
        let started = p.as_ref().is_some_and(|p| !p.finished());
        let video = match &p {
            Some(p) if p.finished() => self.state.next_after(&meta, &p.video_id),
            Some(p) => meta.videos.iter().find(|v| v.id == p.video_id),
            None => meta.videos.iter().find(|v| v.season == 1 && v.episode == 1),
        }
        .cloned();
        Some((shown, Target { meta, video }, started))
    }

    pub fn resume(&mut self, item: Poster) {
        if !self.state.home.open_details
            && let Some((shown, target, _)) = self.watching(&item.id)
            && (shown.kind == "movie" || target.video.as_ref().is_some_and(released))
        {
            return self.open_streams(target, false);
        }
        self.open(&item.kind, &item.id, &item.title);
    }

    pub fn show_home_settings(&self) {
        let h = &self.state.home;
        self.ui.set_show_banner(!h.no_banner);
        self.ui.set_hide_unreleased(h.hide_unreleased);
        self.ui.set_show_kind(!self.state.hide_type);
        self.ui.set_show_watching(!h.no_watching);
        self.ui.set_show_upcoming(!h.no_upcoming);
        self.ui.set_show_premieres(!h.no_premieres);
        self.ui.set_watching_order(h.watching_order as i32);
        self.ui.set_watching_details(h.open_details);
        self.ui.set_hide_spoilers(h.hide_spoilers);
        self.ui.set_notify(h.notify);
        let (size, corners) = (h.poster.unwrap_or(1).min(3), h.corners.unwrap_or(3).min(4));
        self.ui.set_poster_size(size as i32);
        self.ui.set_poster_corners(corners as i32);
        self.ui.set_landscape(h.landscape);
        self.ui.set_poster_source_saved(!self.poster_source.is_empty());
        self.ui.global::<Theme>().set_watching(h.style as i32);
        self.ui.global::<Theme>().set_base(POSTERS[h.poster.unwrap_or(1).min(3)]);
        let all = sections(&h.sections);
        let lines: Vec<HomeLine> = all.iter().enumerate().map(|(i, s)| HomeLine { title: s.1.into(), on: s.2, up: i > 0, down: i + 1 < all.len(), ..Default::default() }).collect();
        self.ui.set_section_lines(ModelRc::from(lines.as_slice()));
        let shown: Vec<slint::SharedString> = all.iter().filter(|s| s.2).map(|s| s.0.into()).collect();
        self.ui.set_sections(ModelRc::from(shown.as_slice()));
        let (wide, tall) = self.poster_size();
        self.ui.global::<Theme>().set_poster(wide);
        self.ui.global::<Theme>().set_tall(tall / wide);
        self.ui.global::<Theme>().set_round(CORNERS[corners]);
        let rows = self.home_rows();
        let pins: Vec<bool> = rows.iter().map(Row::pinned).collect();
        let lines: Vec<HomeLine> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let banner = h.banner.contains(&r.key);
                let extra = if r.pinned() { " • Pinned to top" } else if banner { " • In the banner" } else { "" };
                HomeLine {
                    title: r.title().into(),
                    detail: format!("{}{extra}", r.from).into(),
                    on: r.on,
                    banner,
                    list: matches!(r.source, Source::List(..)),
                    up: i > 0 && pins[i - 1] == pins[i],
                    down: pins.get(i + 1) == Some(&pins[i]),
                }
            })
            .collect();
        if self.home_lines.row_count() == lines.len() {
            for (i, line) in lines.into_iter().enumerate().filter(|(i, l)| self.home_lines.row_data(*i).as_ref() != Some(l)) {
                self.home_lines.set_row_data(i, line);
            }
        } else {
            self.home_lines.set_vec(lines);
        }
    }

    fn home_changed(&mut self) {
        self.state.home.own_rows = !self.state.two_way;
        self.state.queue(Change::Home { rows: self.state.rows.clone(), show_type: !self.state.hide_type, hide_unreleased: self.state.home.hide_unreleased });
        self.save();
        self.show_settings();
        self.rebuild_home();
        self.flush();
    }

    pub fn edit_row(&mut self, action: &str, i: usize, text: &str) {
        let rows = self.home_rows();
        let Some(row) = rows.get(i) else { return };
        let mut order: Vec<String> = rows.iter().map(|r| r.key.clone()).collect();
        match action {
            "banner" => {
                let picked = &mut self.state.home.banner;
                if let Some(at) = picked.iter().position(|k| *k == row.key) {
                    picked.remove(at);
                } else {
                    picked.retain(|k| rows.iter().any(|r| r.key == *k));
                    if picked.len() >= BANNER_LISTS {
                        self.show_home_settings();
                        return self.toast("The banner can use two lists. Turn one of the others off first.");
                    }
                    picked.push(row.key.clone());
                }
                self.save();
                self.show_home_settings();
                return self.rebuild_home();
            }
            "up" if i > 0 => order.swap(i, i - 1),
            "down" if i + 1 < order.len() => order.swap(i, i + 1),
            "addons" => {
                let mut lists = self.usual_rows().into_iter().filter(|r| matches!(r.source, Source::List(..))).map(|r| r.key);
                for (key, r) in order.iter_mut().zip(&rows) {
                    if matches!(r.source, Source::List(..))
                        && let Some(next) = lists.next()
                    {
                        *key = next;
                    }
                }
            }
            _ => {}
        }
        self.state.arrange_rows(&order);
        if let Some(saved) = self.state.rows.iter_mut().find(|r| r.0 == row.key) {
            match action {
                "show" => saved.1 = !row.on,
                "name" => saved.2 = if text.trim() == row.usual { String::new() } else { text.trim().into() },
                _ => {}
            }
        }
        self.home_changed();
    }

    pub fn set_home(&mut self, what: &str, value: i32) {
        let (on, n) = (value != 0, value.max(0) as usize);
        let h = &mut self.state.home;
        match what {
            "banner" => h.no_banner = !on,
            "watching" => h.no_watching = !on,
            "upcoming" => h.no_upcoming = !on,
            "premieres" => h.no_premieres = !on,
            "order" => h.watching_order = n,
            "details" => h.open_details = on,
            "spoilers" => h.hide_spoilers = on,
            "poster" => h.poster = Some(n),
            "corners" => h.corners = Some(n),
            "landscape" => h.landscape = on,
            "style" => h.style = value as usize,
            "notify" => h.notify = on,
            "kind" => {
                self.state.hide_type = !on;
                return self.home_changed();
            }
            "unreleased" => {
                h.hide_unreleased = on;
                for line in self.home.lines.iter_mut().filter(|l| l.source.is_some()) {
                    line.fetched = false;
                    line.metas.clear();
                    line.items.set_vec(vec![]);
                }
                return self.home_changed();
            }
            _ => return,
        }
        self.save();
        self.show_home_settings();
        match what {
            "banner" => self.pick_heroes(),
            "notify" => self.announce(),
            "landscape" => self.redraw_covers(),
            "style" => {
                for line in self.home.lines.iter_mut().filter(|l| l.key == CONTINUE || l.key == UPCOMING) {
                    line.metas.clear();
                }
                self.refresh_continue();
            }
            _ => self.refresh_continue(),
        }
    }

    pub fn row_height(&self, row: &FeedRow) -> f32 {
        if row.wide {
            match self.state.home.style {
                1 => 230.0,
                2 => POSTERS[self.state.home.poster.unwrap_or(1).min(3)] * 1.48 + 105.0,
                _ => 266.0,
            }
        } else if row.tall > 0.0 {
            row.tall + 100.0
        } else {
            self.poster_size().1 + 113.5
        }
    }

    fn poster_size(&self) -> (f32, f32) {
        let wide = POSTERS[self.state.home.poster.unwrap_or(1).min(3)];
        if self.state.home.landscape { (wide * LANDSCAPE, wide * LANDSCAPE * 0.5625) } else { (wide, wide * 1.48) }
    }

    pub fn edit_section(&mut self, action: &str, i: usize) {
        let mut all = sections(&self.state.home.sections);
        match action {
            "up" => all.swap(i, i - 1),
            "down" => all.swap(i, i + 1),
            _ => all[i].2 = !all[i].2,
        }
        self.state.home.sections = all.into_iter().map(|s| (s.0.to_string(), s.2)).collect();
        self.save();
        self.show_home_settings();
    }

    pub fn set_poster_source(&mut self, link: &str) -> bool {
        let link = link.trim().replace("%7B", "{").replace("%7D", "}").replace("%7C", "|");
        if link == self.poster_source {
            return true;
        }
        if !link.is_empty() && (!link.starts_with("http") || !link.contains('{')) {
            self.toast("The link needs a part like {imdb_id} where the title goes.");
            return false;
        }
        if let Err(e) = set_secret("poster_source", Some(link.as_str()).filter(|l| !l.is_empty())) {
            self.toast(format!("Couldn't save the link: {e}"));
            return false;
        }
        self.poster_source = link;
        self.show_home_settings();
        self.redraw_covers();
        true
    }

    fn redraw_covers(&mut self) {
        for which in [Which::Home, Which::Search, Which::Library] {
            for i in 0..self.feed(which).lines.len() {
                let line = &mut self.feed(which).lines[i];
                if line.key == CONTINUE || line.key == UPCOMING || !line.covers.is_empty() {
                    continue;
                }
                line.images = false;
                let blank: Vec<Poster> = line.items.iter().map(|p| Poster { image: Default::default(), ready: false, ..p }).collect();
                line.items.set_vec(blank);
                if !matches!(which, Which::Home) || i < 6 {
                    self.load_images(which, i);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poster_links() {
        let rpdb = "https://api.ratingposterdb.com/k/imdb/poster-default/{imdb_id}.jpg";
        assert_eq!(own_poster(rpdb, "tt1", "movie", false).unwrap(), "https://api.ratingposterdb.com/k/imdb/poster-default/tt1.jpg");
        assert_eq!(own_poster(rpdb, "tmdb:7", "series", false).unwrap(), "https://api.ratingposterdb.com/k/tmdb/poster-default/series-7.jpg");
        assert_eq!(own_poster(rpdb, "kitsu:7", "series", false), None);
        assert_eq!(own_poster(rpdb, "tt1", "movie", true), None);
        assert_eq!(own_poster("", "tt1", "movie", false), None);
        assert_eq!(own_poster("https://x/{type}/{imdb_id|kitsu_id}/{shape}?t={tmdb_id?}", "kitsu:7", "series", true).unwrap(), "https://x/series/7/landscape?t=");
        assert_eq!(own_poster("https://x/{tmdb_id}", "tt1", "movie", false), None);
        assert_eq!(own_poster("https://x/{id}", "plain", "movie", false), None);
    }

    #[test]
    fn section_order() {
        let saved = [("alike".to_string(), true), ("gone".to_string(), true), ("cast".to_string(), false)];
        let keys: Vec<_> = sections(&saved).iter().map(|s| (s.0, s.2)).collect();
        assert_eq!(keys, [("alike", true), ("cast", false), ("episodes", true), ("trailers", true), ("details", true), ("series", true)]);
    }
}
