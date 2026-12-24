use crate::core::{Core, FOLDER, Slot, Which, feed_line, now_ms, post, poster, read_cache, write_cache};
use crate::{FeedRow, Page, Poster};
use futures_util::StreamExt;
use nuvio::about::Maker;
use nuvio::addon::{Catalog, Client, Manifest, Meta};
use nuvio::calendar::date;
use nuvio::collections::{Folder, Shape, Source, Tmdb, find_catalog, imdb_id, merge, tmdb};
use nuvio::store::set_secret;
use serde_json::json;
use slint::{Image, Model, ModelRc, SharedString, VecModel};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

const NO_KEY: &str = "This list comes from TMDB. Add your TMDB API key in Settings, under Addons.";

pub fn tmdb_server() -> String {
    std::env::var("NUVIO_RS_TMDB").ok().filter(|_| cfg!(debug_assertions)).unwrap_or_else(|| "https://api.themoviedb.org/3".into())
}

#[derive(Clone)]
enum From {
    Addon(Manifest, Catalog, Option<String>),
    Tmdb(Tmdb),
    Nothing(String),
}

#[derive(Clone, Default, PartialEq)]
pub enum Place {
    #[default]
    Nowhere,
    Collection(String),
    Maker(Maker),
}

struct Tab {
    label: String,
    from: From,
    metas: Vec<Meta>,
    next: Option<usize>,
    busy: bool,
    error: String,
}

#[derive(Default)]
pub struct Opened {
    id: u64,
    pub grid: u64,
    tabs: Vec<Tab>,
    all: bool,
    rows: bool,
    current: usize,
    pub place: Place,
    pub key: Option<String>,
}

pub struct Lists {
    pub client: Client,
    pub http: reqwest::Client,
    pub key: Option<String>,
    pub dir: PathBuf,
}

impl Lists {
    async fn load(&self, from: &From, at: usize) -> Result<(Vec<Meta>, Option<usize>), String> {
        match from {
            From::Nothing(why) => Err(why.clone()),
            From::Addon(m, c, genre) => {
                let skip = at.to_string();
                let mut extra: Vec<(&str, &str)> = genre.iter().map(|g| ("genre", g.as_str())).collect();
                if at > 0 {
                    extra.push(("skip", &skip));
                }
                let metas = self.client.catalog(m, c, &extra).await.map_err(|e| format!("Couldn't load this list: {e}"))?;
                let more = !metas.is_empty() && c.extras.iter().any(|e| e == "skip");
                let next = more.then_some(at + metas.len());
                Ok((metas, next))
            }
            From::Tmdb(t) => {
                let key = self.key.as_deref().ok_or(NO_KEY)?;
                let page = at.max(1);
                let base = tmdb_server();
                let (path, query) = t.request(page).map_err(|e| e.to_string())?;
                let v = tmdb(&self.http, &base, key, &path, &query).await.map_err(|e| format!("Couldn't load this list: {e}"))?;
                let (metas, next) = t.read(&v, page);
                Ok((self.with_imdb_ids(metas, &base, key).await, next))
            }
        }
    }

    pub async fn with_imdb_ids(&self, metas: Vec<Meta>, base: &str, key: &str) -> Vec<Meta> {
        futures_util::stream::iter(metas)
            .map(|mut m| async move {
                let name = format!("imdb:{}:{}", m.kind, m.id);
                let known: Option<String> = read_cache(&self.dir, &name);
                let found = match known {
                    Some(id) => Some(id),
                    None => imdb_id(&self.http, base, key, &m.kind, &m.id).await.ok().inspect(|id| write_cache(&self.dir, &name, id)),
                };
                m.id = found.unwrap_or(m.id);
                m
            })
            .buffered(10)
            .collect()
            .await
    }
}

fn size(shape: Shape) -> (f32, f32) {
    match shape {
        Shape::Poster => (176.0, 260.0),
        Shape::Wide => (288.0, 163.0),
        Shape::Square => (176.0, 176.0),
    }
}

pub fn covers(folders: &[Folder]) -> Vec<Vec<String>> {
    folders.iter().map(|f| f.cover.iter().chain(&f.gif).cloned().collect()).collect()
}

pub fn cards(collection: &str, folders: &[Folder]) -> Vec<Poster> {
    folders
        .iter()
        .map(|f| {
            let (w, h) = size(f.shape);
            Poster {
                id: format!("{collection}\u{1f}{}", f.id).into(),
                kind: FOLDER.into(),
                title: if f.hide_title { "".into() } else { f.title.as_str().into() },
                over: f.emoji.clone().unwrap_or_else(|| f.title.chars().take(2).flat_map(char::to_uppercase).collect()).into(),
                w,
                h,
                ..Default::default()
            }
        })
        .collect()
}

pub fn row(title: &str, items: &Rc<VecModel<Poster>>) -> FeedRow {
    let tall = items.iter().map(|p| p.h).fold(0.0, f32::max);
    let long = items.iter().map(|p| p.w + 10.0).sum();
    FeedRow { title: title.into(), tall, long, items: ModelRc::from(items.clone()), ..Default::default() }
}

impl Opened {
    pub fn new(key: Option<String>) -> Self {
        Self { key, ..Self::default() }
    }

    pub fn is(&self, id: u64) -> bool {
        self.id == id
    }
}

impl Core {
    pub fn open_collection(&mut self, id: &str) {
        let Some((collection, folder)) = id.split_once('\u{1f}') else { return };
        let Some(c) = self.state.collections.iter().find(|c| c.id == collection) else { return };
        let Some(f) = c.folders.iter().find(|f| f.id == folder).cloned() else { return };
        let (rows, all) = (c.rows, c.all_tab && !c.rows && f.sources.len() > 1);
        let manifests = self.state.manifests();
        let tabs = f
            .sources
            .iter()
            .map(|s| {
                let (label, from) = match s {
                    Source::Tmdb(t) => (t.title.clone().unwrap_or_else(|| "TMDB".into()), From::Tmdb(t.clone())),
                    Source::Trakt { title } => (title.clone().unwrap_or_else(|| "Trakt".into()), From::Nothing("This list comes from Trakt. Oxide doesn't support Trakt yet.".into())),
                    Source::Addon { addon, kind, catalog, genre } => match find_catalog(&manifests, addon, kind, catalog) {
                        Some((m, c)) => {
                            let name = genre.as_ref().map_or(c.name.clone(), |g| format!("{} \u{b7} {g}", c.name));
                            (self.titled(&name, kind), From::Addon(m, c, genre.clone()))
                        }
                        None => (catalog.clone(), From::Nothing("The addon for this list isn't installed or is turned off.".into())),
                    },
                };
                (label, from)
            })
            .collect();
        self.show_lists(Place::Collection(id.into()), &f.title, tabs, rows, all, covers(&[f.clone()]).remove(0));
    }

    pub fn show_maker(&mut self, m: Maker) {
        let (y, mo, d) = date(now_ms() / 86_400_000);
        let today = format!("{y}-{mo:02}-{d:02}");
        let list = |label: &str, series: bool, sort: &str| {
            let filters = match sort {
                "vote_average.desc" => json!({ "voteCountGte": "200" }),
                "popularity.desc" => json!({}),
                _ => json!({ "releaseDateLte": today }),
            };
            let what = if m.network { "NETWORK" } else { "COMPANY" };
            (label.to_string(), From::Tmdb(Tmdb { what: what.into(), id: Some(m.id), series, sort: sort.into(), filters, ..Default::default() }))
        };
        let shows = vec![list("Popular shows", true, "popularity.desc"), list("Top rated shows", true, "vote_average.desc"), list("New shows", true, "first_air_date.desc")];
        let movies = vec![list("Popular movies", false, "popularity.desc"), list("Top rated movies", false, "vote_average.desc"), list("New movies", false, "primary_release_date.desc")];
        let tabs = if m.network { shows } else { [movies, shows].concat() };
        self.show_lists(Place::Maker(m.clone()), &m.name, tabs, true, false, vec![]);
    }

    pub fn show_place(&mut self, place: Place) {
        match place {
            Place::Collection(id) => self.open_collection(&id),
            Place::Maker(m) => self.show_maker(m),
            Place::Nowhere => {}
        }
    }

    fn show_lists(&mut self, place: Place, title: &str, tabs: Vec<(String, From)>, rows: bool, all: bool, cover: Vec<String>) {
        let tabs = tabs.into_iter().map(|(label, from)| Tab { label, from, metas: vec![], next: Some(0), busy: false, error: String::new() }).collect();
        self.go(Page::Folder);
        let id = self.next_gen();
        self.folder = Opened { id, tabs, all, rows, current: 0, grid: 0, place, key: self.folder.key.take() };
        self.ui.set_folder_title(title.into());
        self.ui.set_folder_rows(rows);
        self.ui.set_folder_covered(false);
        self.first_image(cover, (640, 360), Slot::Cover(id));
        let labels: Vec<SharedString> = all.then(|| "All".into()).into_iter().chain(self.folder.tabs.iter().map(|t| t.label.as_str().into())).collect();
        self.ui.set_folder_tabs(ModelRc::new(VecModel::from(if labels.len() > 1 && !rows { labels } else { vec![] })));
        self.shelf.lines = (0..self.folder.tabs.len()).map(|i| feed_line(i.to_string())).collect();
        let shelf = self.shelf.lines.iter().zip(&self.folder.tabs).map(|(l, t)| FeedRow { title: t.label.as_str().into(), more: true, loading: true, items: ModelRc::from(l.items.clone()), ..Default::default() });
        self.shelf.rows.set_vec(shelf.collect::<Vec<_>>());
        self.pick_tab(0);
        for i in 0..self.folder.tabs.len() {
            self.load_tab(i);
        }
        self.show_folder();
    }

    pub fn pick_tab(&mut self, i: usize) {
        self.folder.current = i;
        self.ui.set_folder_tab(i as i32);
        self.grid.set_vec(vec![]);
        self.grid_metas.clear();
        self.show_folder();
    }

    fn chosen(&self) -> Vec<usize> {
        match (self.folder.all, self.folder.current) {
            (true, 0) => (0..self.folder.tabs.len()).collect(),
            (true, i) => vec![i - 1],
            (false, i) => vec![i],
        }
    }

    pub fn more_folder(&mut self) {
        for i in self.chosen() {
            self.load_tab(i);
        }
        self.show_folder();
    }

    pub fn open_shelf(&mut self, i: usize) {
        let Some(tab) = self.folder.tabs.get(i) else { return };
        self.ui.set_grid_title(tab.label.as_str().into());
        self.pick_tab(i);
        self.go(Page::Grid);
    }

    fn load_tab(&mut self, i: usize) {
        let lists = self.lists();
        let id = self.folder.id;
        let Some(tab) = self.folder.tabs.get_mut(i) else { return };
        let Some(at) = tab.next.filter(|_| !tab.busy) else { return };
        tab.busy = true;
        let from = tab.from.clone();
        self.rt.spawn(async move {
            let got = lists.load(&from, at).await;
            post(move |c| c.tab_loaded(id, i, got));
        });
    }

    fn tab_loaded(&mut self, id: u64, i: usize, got: Result<(Vec<Meta>, Option<usize>), String>) {
        if self.folder.id != id {
            return;
        }
        let tab = &mut self.folder.tabs[i];
        tab.busy = false;
        match got {
            Ok((metas, next)) => {
                let before = tab.metas.len();
                tab.metas = merge(std::iter::once([std::mem::take(&mut tab.metas), metas].concat().as_slice()));
                tab.next = next.filter(|_| tab.metas.len() > before);
                tab.error.clear();
            }
            Err(e) => {
                if tab.metas.is_empty() {
                    tab.next = None;
                }
                tab.error = e;
            }
        }
        if self.folder.rows {
            let (key, metas, error) = (i.to_string(), tab.metas.clone(), tab.error.clone());
            if error.is_empty() {
                self.set_status(Which::Shelf, &key, "");
                self.fill_line(Which::Shelf, &key, metas);
            } else {
                self.set_status(Which::Shelf, &key, &error);
            }
        }
        if self.folder.rows && self.ui.get_page() == Page::Folder {
            return;
        }
        if self.chosen().contains(&i) {
            self.show_folder();
        }
    }

    fn show_folder(&mut self) {
        let tabs: Vec<&Tab> = self.chosen().into_iter().filter_map(|i| self.folder.tabs.get(i)).collect();
        let metas = merge(tabs.iter().map(|t| t.metas.as_slice()));
        let busy = tabs.iter().any(|t| t.busy);
        let more = !busy && tabs.iter().any(|t| t.next.is_some());
        let error = tabs.iter().map(|t| t.error.as_str()).find(|e| !e.is_empty()).unwrap_or_default();
        let note = match () {
            _ if !error.is_empty() => error,
            _ if !metas.is_empty() => "",
            _ if busy => "Loading",
            _ => "Nothing here right now",
        };
        self.ui.set_folder_note(note.into());
        self.ui.set_grid_more(more && !metas.is_empty());
        let ready: HashMap<SharedString, Image> = self.grid.iter().filter(|p| p.ready).map(|p| (p.id, p.image)).collect();
        let grid = self.next_gen();
        self.grid_source = None;
        self.grid_gen = grid;
        self.folder.grid = grid;
        let mut missing = vec![];
        let items: Vec<Poster> = metas
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let mut p = poster(m, &self.state);
                match ready.get(&p.id) {
                    Some(image) => {
                        p.image = image.clone();
                        p.ready = true;
                    }
                    None => missing.push(i),
                }
                p
            })
            .collect();
        self.grid.set_vec(items);
        for i in missing {
            self.cover(&metas[i], Slot::Grid(grid, i));
        }
        self.grid_metas = metas;
    }

    pub fn set_tmdb_key(&mut self, key: &str) {
        let key = Some(key.trim().to_string()).filter(|k| !k.is_empty());
        if key == self.folder.key {
            return;
        }
        if let Err(e) = set_secret("tmdb_key", key.as_deref()) {
            return self.toast(format!("Couldn't save the TMDB key: {e}"));
        }
        self.folder.key = key;
        self.show_settings();
    }
}
