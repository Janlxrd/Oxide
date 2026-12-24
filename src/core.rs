use crate::details::Stop;
use crate::home::{self, CONTINUE, UPCOMING};
use crate::schedule::{short_date, today};
use crate::screen::Before;
use crate::sources::Picking;
use crate::{AddonRow, AirRow, HomeLine, App, CastRow, TrailerRow, ProviderForm, Details, Episode, FeedRow, Hero, Hover, Menu, MenuItem, Page, Poster, Season, folder, offline, playback};
use anyhow::{Result, anyhow};
use crate::editor::Draft;
use nuvio::about::About;
use nuvio::addon::{Catalog, Client, Manifest, Meta, Video};
use nuvio::calendar::{self, Show};
use nuvio::collections;
use nuvio::downloads::size;
use nuvio::engine::Engine;
use nuvio::images::{Images, Pixels, blurred, cache_name};
use nuvio::import;
use nuvio::seasons::{self, Posters};
use nuvio::store::{Change, Entry, Progress, State, secret, set_secret};
use nuvio::stream::{Source, Stream, Subtitle};
use nuvio::sync::{Account, Profile, Pulled, SignInNeeded, server};
use nuvio::update::{self, Update};
use nuvio::usenet::{self, Provider, Usenet};
use serde::{Serialize, de::DeserializeOwned};
use slint::{Color, ComponentHandle, Image, Model, ModelRc, SharedPixelBuffer, SharedString, ToSharedString, VecModel};
use std::sync::atomic::Ordering::SeqCst;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::sync::atomic::AtomicU64;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const FOLDER: &str = "nuvio:folder";
const COVER: (u32, u32) = (480, 480);
pub const ROW_ITEMS: usize = 30;
const HEROES: usize = 8;
pub const POSTER: (u32, u32) = (240, 360);
const SCREEN: (u32, u32) = (1920, 1080);

thread_local! {
    static CORE: RefCell<Option<Core>> = const { RefCell::new(None) };
}

pub fn with(f: impl FnOnce(&mut Core)) {
    CORE.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() {
            f(c);
        }
    });
}

pub fn post(f: impl FnOnce(&mut Core) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with(f));
}

#[derive(Clone, Copy, PartialEq)]
pub enum Which {
    Home,
    Search,
    Library,
    Shelf,
    About,
    Person,
}

pub struct Line {
    pub key: String,
    pub source: Option<(Manifest, Catalog)>,
    pub metas: Vec<Meta>,
    pub items: Rc<VecModel<Poster>>,
    pub covers: Vec<Vec<String>>,
    pub fetched: bool,
    pub images: bool,
}

pub struct Feed {
    pub rows: Rc<VecModel<FeedRow>>,
    pub lines: Vec<Line>,
}

#[derive(Clone)]
pub struct Target {
    pub meta: Meta,
    pub video: Option<Video>,
}

impl Target {
    pub fn id(&self) -> &str {
        self.video.as_ref().map_or(&self.meta.id, |v| &v.id)
    }

    pub fn episode(&self) -> String {
        self.video.as_ref().map_or(String::new(), |v| format!("S{} E{} - {}", v.season, v.episode, v.title))
    }
}

fn login(id: &str) -> (String, String) {
    secret(&format!("usenet.{id}")).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub enum Slot {
    Feed(Which, String, usize),
    Grid(u64, usize),
    Episode(u64, usize),
    Season(u64, i64),
    Backdrop(u64),
    Logo(u64),
    Scene(String),
    SceneLogo(String),
    Menu(u64),
    Behind(u64),
    Download(String),
    Cover(u64),
    HoverArt(u64),
    HoverLogo(u64),
    NextUp(u64),
    PlayerEpisode(u64, usize),
    Cast(u64, usize),
    Trailer(u64, usize),
    Person(u64),
    Airing(u64, usize),
}

#[derive(Clone)]
pub enum Action {
    Open(Meta),
    Restart(Target),
    Save(Meta),
    MarkTitle(Meta, bool),
    Mark(Rc<Meta>, Vec<Video>, bool),
    Dismiss(String),
    Play(usize),
    Download(Stream),
    PlayIn(Stream, Option<PathBuf>),
    PlayDownload(i64),
    ToggleDownload(i64),
    DeleteDownload(i64),
}

pub type Choice = (&'static str, String, Action);

pub struct Found {
    pub addon: String,
    pub streams: Vec<Stream>,
}

pub struct Core {
    pub ui: App,
    pub rt: tokio::runtime::Handle,
    pub http: reqwest::Client,
    pub client: Client,
    pub state: State,
    pub dir: PathBuf,
    pub player: Option<playback::Session>,
    pub engine: Arc<Mutex<Option<Arc<Engine>>>>,
    pub usenet: Arc<tokio::sync::Mutex<Option<Usenet>>>,
    pub offline: offline::Offline,
    pub start_id: Arc<AtomicU64>,
    images: Images,
    account: Option<Arc<Account>>,
    pub client_id: String,
    pub unlocked: HashSet<i64>,
    pub pin_for: Option<i64>,
    pub synced: Option<i64>,
    pub flushing: bool,
    pub syncing: bool,
    pub sync_after: bool,
    pub flushed_at: i64,
    profiles: Vec<Profile>,
    pub home: Feed,
    results: Feed,
    history: Vec<Stop>,
    generation: u64,
    pub detail_gen: u64,
    pub about: About,
    pub shown_about: (u64, About),
    pub about_rows: Feed,
    pub poster_source: String,
    pub ratings_key: Option<String>,
    pub shows: Vec<Show>,
    pub checking: bool,
    pub month: i64,
    pub day: i64,
    pub airing: Rc<VecModel<AirRow>>,
    pub airing_gen: u64,
    pub tray: Option<crate::Tray>,
    pub hidden: bool,
    pub home_lines: Rc<VecModel<HomeLine>>,
    pub person: Option<(i64, String)>,
    pub person_gen: u64,
    pub person_rows: Feed,
    pub cast: Rc<VecModel<CastRow>>,
    pub trailers: Rc<VecModel<TrailerRow>>,
    pub grid_gen: u64,
    hero_gen: u64,
    search_gen: u64,
    pub stream_gen: u64,
    toast_gen: u64,
    pub grid: Rc<VecModel<Poster>>,
    pub grid_source: Option<(Manifest, Catalog)>,
    pub folder: folder::Opened,
    pub shelf: Feed,
    grid_genre: Option<String>,
    library: Feed,
    library_sort: i32,
    heroes: Vec<Meta>,
    discover: Vec<(String, Vec<(Manifest, Catalog)>)>,
    pub metas: HashMap<String, Rc<Meta>>,
    pub detail: Option<Meta>,
    seasons: Vec<i64>,
    season_posters: Posters,
    season_rows: Rc<VecModel<Season>>,
    episodes: Rc<VecModel<Episode>>,
    pub player_episodes: Rc<VecModel<Episode>>,
    pub player_gen: u64,
    pub in_a_row: u32,
    pub update: Option<Update>,
    setup: Option<PathBuf>,
    pub draft: Option<Draft>,
    scene: String,
    pub shuffled: HashSet<String>,
    pub next_random: Option<(String, Option<Video>)>,
    pub transfer: Option<tokio::task::JoinHandle<()>>,
    pub players: Vec<PathBuf>,
    pub outside: Option<(u64, PathBuf)>,
    pub before_pip: Option<Before>,
    pub target: Option<Target>,
    pub listed: Option<Target>,
    pub found: Vec<Option<Found>>,
    pub failed: usize,
    pub picking: Picking,
    hover_gen: u64,
    hovered: Option<Meta>,
    pub stream_filter: Option<String>,
    pub shown_streams: Vec<Stream>,
    waiting_torrent: Option<Stream>,
    pub grid_metas: Vec<Meta>,
    menu: Vec<Action>,
    menu_gen: u64,
    pub restart: Option<String>,
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

pub fn pretty_date(date: &str) -> Option<String> {
    let mut parts = date.get(..10)?.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?.parse::<usize>().ok()?, parts.next()?.parse::<u8>().ok()?);
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].get(m.checked_sub(1)?)?;
    Some(format!("{month} {d}, {y}"))
}

fn facts(m: &Meta, genres: usize) -> String {
    let mut out: Vec<String> = m.genres.iter().take(genres).cloned().collect();
    out.extend(m.runtime.as_deref().filter(|r| !r.is_empty()).map(runtime));
    out.extend(m.release_info.clone().filter(|r| !r.is_empty()));
    out.join(" • ")
}

fn runtime(text: &str) -> String {
    match text.trim().trim_end_matches("min").trim_end_matches('m').trim().parse::<u32>() {
        Ok(n) if n >= 60 => format!("{}h {}m", n / 60, n % 60),
        Ok(n) => format!("{n}m"),
        Err(_) => text.into(),
    }
}

fn hex(color: &str) -> Color {
    let n = u32::from_str_radix(color.trim_start_matches('#').get(..6).unwrap_or(""), 16).unwrap_or(0x1e88e5);
    Color::from_argb_encoded(0xff00_0000 | n)
}

async fn save_backup(account: &Account, profile: i64, folder: &Path) -> Result<()> {
    let data = account.backup(profile).await?;
    std::fs::create_dir_all(folder)?;
    Ok(std::fs::write(folder.join(format!("profile-{profile}-{}.json", now_ms())), serde_json::to_vec_pretty(&data)?)?)
}

fn ago(at: i64) -> String {
    let minutes = (now_ms() - at) / 60_000;
    match minutes {
        ..1 => "Just now".into(),
        1..60 => format!("{minutes} min ago"),
        60..1440 => format!("{} h ago", minutes / 60),
        _ => pretty_date(&day(at)).unwrap_or_default(),
    }
}

fn day(ms: i64) -> String {
    let (y, m, d) = calendar::date(ms / calendar::DAY);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn airs(v: &Video) -> Option<String> {
    let on = calendar::air(v.released.as_deref()?)?.0;
    Some(match on - today() {
        ..=0 => "Airs today".into(),
        1 => "Airs tomorrow".into(),
        days @ 2..=7 => format!("Airs in {days} days"),
        _ => format!("Airs {}", short_date(on)),
    })
}

pub fn released(v: &Video) -> bool {
    v.released.as_deref().and_then(calendar::air).is_none_or(|(_, at)| at <= now_ms())
}

fn main_episodes(meta: &Meta) -> Vec<Video> {
    meta.videos.iter().filter(|v| v.season != 0 && released(v)).cloned().collect()
}

pub fn picture(p: Pixels) -> Image {
    Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&p.rgba, p.width, p.height))
}

pub fn read_cache<T: DeserializeOwned>(dir: &Path, key: &str) -> Option<T> {
    serde_json::from_slice(&std::fs::read(dir.join("cache").join(cache_name(key))).ok()?).ok()
}

pub fn quick_cache<T: DeserializeOwned + Send + 'static>(dir: &Path, key: &str) -> Option<T> {
    let (dir, key) = (dir.to_path_buf(), key.to_string());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(read_cache(&dir, &key)));
    rx.recv_timeout(Duration::from_millis(50)).ok().flatten()
}

pub fn write_cache<T: Serialize>(dir: &Path, key: &str, value: &T) {
    let cache = dir.join("cache");
    if std::fs::create_dir_all(&cache).is_ok()
        && let Ok(bytes) = serde_json::to_vec(value)
    {
        let _ = std::fs::write(cache.join(cache_name(key)), bytes);
    }
}

pub fn seen(id: &str, state: &State) -> bool {
    state.watched.contains(id) || state.progress.get(id).is_some_and(Progress::finished)
}

pub fn seasons_of(meta: &Meta) -> Vec<i64> {
    let mut all = vec![];
    for v in &meta.videos {
        if !all.contains(&v.season) {
            all.push(v.season);
        }
    }
    all
}

pub fn season_name(season: i64) -> String {
    if season == 0 { "Specials".into() } else { format!("Season {season}") }
}

pub fn poster(m: &Meta, state: &State) -> Poster {
    let watched = seen(&m.id, state);
    Poster { id: m.id.as_str().into(), kind: m.kind.as_str().into(), title: m.name.as_str().into(), note: m.release_info.clone().unwrap_or_default().into(), watched, ..Default::default() }
}

pub fn catalog_key(m: &Manifest, c: &Catalog) -> String {
    format!("{}:{}:{}", m.id, c.kind, c.id)
}

pub fn kind_name(kind: &str) -> String {
    match kind {
        "movie" => "Movies".into(),
        "series" => "Series".into(),
        other => other.chars().take(1).flat_map(char::to_uppercase).chain(other.chars().skip(1)).collect(),
    }
}

pub async fn find_meta(client: &Client, manifests: &[Manifest], dir: &Path, kind: &str, id: &str) -> Result<Meta> {
    let mut last = anyhow!("None of your addons has details for this title");
    for m in manifests.iter().filter(|m| m.supports("meta", kind, id)) {
        match client.meta(m, kind, id).await {
            Ok(meta) => {
                write_cache(dir, &format!("meta:{kind}:{id}"), &meta);
                return Ok(meta);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

pub fn feed_line(key: String) -> Line {
    Line { key, source: None, metas: vec![], items: Rc::new(VecModel::default()), covers: vec![], fetched: false, images: false }
}

fn feed() -> Feed {
    Feed { rows: Rc::new(VecModel::default()), lines: vec![] }
}

impl Core {
    pub fn install(ui: App, rt: tokio::runtime::Handle, dir: PathBuf, mut state: State) -> Result<()> {
        state.tunes.remove("speed");
        let http = {
            let _guard = rt.enter();
            reqwest::Client::builder().user_agent("NuvioRs/0.1").connect_timeout(std::time::Duration::from_secs(10)).build()?
        };
        let core = Self {
            images: Images::new(http.clone(), &dir.join("images")),
            client: Client::new(http.clone()),
            ui,
            rt,
            http,
            state,
            dir,
            player: None,
            engine: Arc::default(),
            usenet: Arc::default(),
            offline: Default::default(),
            start_id: Arc::default(),
            account: None,
            client_id: format!("oxide-{:016x}{:016x}", RandomState::new().hash_one(0), RandomState::new().hash_one(1)),
            unlocked: HashSet::new(),
            pin_for: None,
            synced: None,
            flushing: false,
            syncing: false,
            sync_after: false,
            flushed_at: 0,
            profiles: vec![],
            home: feed(),
            results: feed(),
            history: vec![],
            generation: 0,
            detail_gen: 0,
            about: About::default(),
            shown_about: Default::default(),
            about_rows: feed(),
            person: None,
            person_gen: 0,
            person_rows: feed(),
            cast: Rc::new(VecModel::default()),
            trailers: Rc::new(VecModel::default()),
            grid_gen: 0,
            hero_gen: 0,
            search_gen: 0,
            stream_gen: 0,
            toast_gen: 0,
            grid: Rc::new(VecModel::default()),
            grid_source: None,
            folder: folder::Opened::new(secret("tmdb_key")),
            poster_source: secret("poster_source").unwrap_or_default(),
            ratings_key: secret("mdblist_key"),
            shelf: feed(),
            grid_genre: None,
            library: feed(),
            library_sort: 0,
            heroes: vec![],
            discover: vec![],
            metas: HashMap::new(),
            detail: None,
            seasons: vec![],
            season_posters: Posters::new(),
            season_rows: Default::default(),
            episodes: Rc::new(VecModel::default()),
            player_episodes: Rc::new(VecModel::default()),
            player_gen: 0,
            in_a_row: 0,
            update: None,
            setup: None,
            draft: None,
            scene: String::new(),
            shuffled: HashSet::new(),
            next_random: None,
            transfer: None,
            players: vec![],
            outside: None,
            before_pip: None,
            target: None,
            listed: None,
            found: vec![],
            failed: 0,
            picking: Picking::default(),
            hover_gen: 0,
            hovered: None,
            stream_filter: None,
            shown_streams: vec![],
            waiting_torrent: None,
            grid_metas: vec![],
            menu: vec![],
            menu_gen: 0,
            shows: vec![],
            checking: false,
            month: 0,
            day: 0,
            airing: Rc::new(VecModel::default()),
            airing_gen: 0,
            tray: None,
            hidden: false,
            home_lines: Rc::new(VecModel::default()),
            restart: None,
        };
        core.ui.set_home(ModelRc::from(core.home.rows.clone()));
        core.ui.set_results(ModelRc::from(core.results.rows.clone()));
        core.ui.set_shelf(ModelRc::from(core.shelf.rows.clone()));
        core.ui.set_grid(ModelRc::from(core.grid.clone()));
        core.ui.set_cast(ModelRc::from(core.cast.clone()));
        core.ui.set_trailers(ModelRc::from(core.trailers.clone()));
        core.ui.set_about_rows(ModelRc::from(core.about_rows.rows.clone()));
        core.ui.set_person_rows(ModelRc::from(core.person_rows.rows.clone()));
        core.ui.set_library(ModelRc::from(core.library.rows.clone()));
        core.ui.set_episodes(ModelRc::from(core.episodes.clone()));
        core.ui.set_player_episodes(ModelRc::from(core.player_episodes.clone()));
        core.ui.set_seasons(ModelRc::from(core.season_rows.clone()));
        core.ui.set_home_lines(ModelRc::from(core.home_lines.clone()));
        core.ui.set_airing(ModelRc::from(core.airing.clone()));
        CORE.with(|c| *c.borrow_mut() = Some(core));
        Ok(())
    }

    pub fn start(&mut self) {
        self.recover_downloads();
        self.ui.set_version(env!("CARGO_PKG_VERSION").into());
        self.ui.set_can_import(import::nuvio_dir().join("nuvio_addons.properties").exists());
        self.show_settings();
        self.rebuild_home();
        self.refresh_manifests();
        self.look_for_update();
        self.watch_schedule();
        self.show_tray();
        let images = self.images.clone();
        self.rt.spawn_blocking(move || images.trim());
        if self.state.locked {
            self.pin_for = Some(self.state.profile);
            self.ui.set_pin_name("this profile".into());
            self.ui.set_pin_cover(true);
            self.ui.set_ask_pin(true);
        }
        if let Some(token) = secret("refresh_token") {
            self.connect(Some(token), None);
        }
    }

    pub fn look_for_update(&self) {
        let http = self.http.clone();
        self.rt.spawn(async move {
            if let Ok(Some(found)) = update::check(&http, env!("CARGO_PKG_VERSION")).await {
                post(move |c| {
                    c.ui.set_update_title(format!("v{} · {}", found.version, size(found.size)).into());
                    c.ui.set_update_note("Update available".into());
                    c.ui.set_update_notes(found.notes.as_str().into());
                    c.ui.set_update_button("Update".into());
                    c.update = Some(found);
                });
            }
        });
    }

    pub fn update_app(&mut self) {
        let Some(found) = self.update.clone() else { return };
        let installed = std::env::current_exe().is_ok_and(|e| e.with_file_name("unins000.exe").is_file());
        if !installed {
            let _ = std::process::Command::new("explorer").arg(&found.page).spawn();
            return;
        }
        if let Some(setup) = self.setup.take() {
            return match std::process::Command::new(setup).args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/RELAUNCH=1"]).spawn() {
                Ok(_) => {
                    self.stop_playback();
                    let _ = slint::quit_event_loop();
                }
                Err(e) => self.ui.set_update_note(format!("Couldn't start the installer: {e}").into()),
            };
        }
        self.ui.set_update_button("".into());
        self.ui.set_update_note("Preparing download".into());
        let (http, dir) = (self.http.clone(), self.dir.join("update"));
        self.rt.spawn(async move {
            let percent = std::sync::atomic::AtomicI32::new(-1);
            let progress = |f: f32| {
                let now = (f * 100.0) as i32;
                if percent.swap(now, SeqCst) != now {
                    post(move |c| {
                        c.ui.set_update_note(format!("Downloading {now}%").into());
                        c.ui.set_update_progress(f);
                    });
                }
            };
            let got = update::download(&http, &found, &dir, progress).await;
            post(move |c| {
                c.ui.set_update_progress(0.0);
                match got {
                    Ok(setup) => {
                        c.setup = Some(setup);
                        c.ui.set_update_note("Ready to install. Oxide will restart.".into());
                        c.ui.set_update_button("Install".into());
                    }
                    Err(e) => {
                        c.ui.set_update_note(format!("Download failed: {e}").into());
                        c.ui.set_update_button("Retry".into());
                    }
                }
            });
        });
    }

    pub fn next_gen(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    pub fn save(&self) {
        if let Err(e) = self.state.save(&self.dir) {
            eprintln!("saving failed: {e}");
        }
    }

    pub fn change(&mut self, f: impl FnOnce(&mut State)) {
        f(&mut self.state);
        self.save();
        self.show_settings();
    }

    pub fn provider_form(&self, index: i32) -> ProviderForm {
        let saved = usize::try_from(index).ok().and_then(|i| self.state.usenet.providers.get(i));
        let p = saved.cloned().unwrap_or_default();
        let (user, pass) = saved.map(|p| login(&p.id)).unwrap_or_default();
        ProviderForm {
            index,
            name: p.name.into(),
            host: p.host.into(),
            port: p.port.to_shared_string(),
            user: user.into(),
            pass: pass.into(),
            connections: p.connections.to_shared_string(),
            priority: p.priority.to_shared_string(),
            tls: p.tls,
        }
    }

    pub fn save_provider(&mut self, f: ProviderForm) -> SharedString {
        let saved = usize::try_from(f.index).ok().filter(|i| *i < self.state.usenet.providers.len());
        let old = saved.map(|i| self.state.usenet.providers[i].clone());
        let (Ok(port), Ok(connections), Ok(priority)) = (f.port.trim().parse(), f.connections.trim().parse(), f.priority.trim().parse()) else {
            return "Port, connections and priority need to be numbers.".into();
        };
        let p = Provider {
            id: old.as_ref().map_or_else(|| now_ms().to_string(), |p| p.id.clone()),
            name: f.name.trim().into(),
            host: f.host.trim().into(),
            port,
            tls: f.tls,
            connections,
            priority,
            enabled: old.is_none_or(|p| p.enabled),
        };
        if !p.valid() {
            return "Check the host, port (1 to 65535) and connections (1 to 4096).".into();
        }
        let login = serde_json::json!([f.user.trim(), f.pass.as_str()]).to_string();
        if let Err(e) = set_secret(&format!("usenet.{}", p.id), Some(&login)) {
            return format!("Couldn't save the login: {e}").into();
        }
        self.change(|s| match saved {
            Some(i) => s.usenet.providers[i] = p,
            None => s.usenet.providers.push(p),
        });
        "".into()
    }

    pub fn remove_provider(&mut self, index: usize) {
        if index < self.state.usenet.providers.len() {
            let id = self.state.usenet.providers[index].id.clone();
            let _ = set_secret(&format!("usenet.{id}"), None);
            self.change(|s| drop(s.usenet.providers.remove(index)));
        }
    }

    pub fn usenet_request(&self, stream: &Stream) -> Option<usenet::Request> {
        let Source::Usenet { nzb, servers, file_idx, must_include } = stream.source.clone() else { return None };
        let s = &self.state.usenet;
        let mine = || s.providers.iter().filter(|p| p.enabled).map(|p| { let (user, pass) = login(&p.id); p.url(&user, &pass) }).collect();
        Some(usenet::Request {
            nzb,
            servers: if servers.is_empty() { mine() } else { servers },
            file_idx,
            must_include,
            episode: self.target.as_ref().and_then(|t| t.video.as_ref()).map(|v| (v.season, v.episode)),
            headers: stream.headers.clone(),
            read_ahead: s.read_ahead,
            max_connections: s.max_connections,
            local: s.local,
        })
    }

    pub fn toast(&mut self, text: impl Into<SharedString>) {
        self.toast_gen = self.next_gen();
        let id = self.toast_gen;
        self.ui.set_toast(text.into());
        self.rt.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            post(move |c| {
                if c.toast_gen == id {
                    c.ui.set_toast("".into());
                }
            });
        });
    }

    pub fn go(&mut self, page: Page) {
        if self.ui.get_page() != page {
            self.history.push(self.here());
        }
        self.ui.set_page(page);
    }

    pub fn nav(&mut self, page: Page) {
        self.history.clear();
        self.ui.set_section(page);
        self.ui.set_page(page);
        match page {
            Page::Library => self.show_library(),
            Page::Home => self.refresh_continue(),
            Page::Search if self.ui.get_searched().is_empty() => self.discover(0, 0, 0),
            _ => {}
        }
    }

    pub fn back(&mut self) {
        let from = self.ui.get_page();
        if from == Page::Downloads && self.offline.show.take().is_some() {
            return self.show_downloads();
        }
        if from == Page::Player {
            self.stop_playback();
        }
        let to = match self.history.pop().unwrap_or(Stop::Page(self.ui.get_section())) {
            Stop::Page(page) => page,
            Stop::Title(kind, id, title) => {
                if self.detail.as_ref().is_none_or(|m| m.id != id) {
                    return self.show_title(&kind, &id, &title);
                }
                Page::Details
            }
            Stop::Folder(place) => {
                self.ui.set_page(Page::Folder);
                if self.folder.place != place {
                    self.show_place(place);
                }
                Page::Folder
            }
            Stop::Person(id, name) => {
                if self.person.as_ref().is_none_or(|p| p.0 != id) {
                    self.show_person(id, &name);
                }
                Page::Person
            }
        };
        self.ui.set_page(to);
        if from == Page::Player && to == Page::Streams {
            match self.target.clone() {
                Some(t) if self.listed.as_ref().map(Target::id) != Some(t.id()) => self.list_streams(t),
                _ => self.show_streams(),
            }
        }
        if to == Page::Details {
            self.show_details();
        }
        if to == Page::Home {
            self.refresh_continue();
        }
        if to == Page::Library {
            self.show_library();
        }
        if to == Page::Calendar {
            self.show_calendar();
        }
        if to == Page::Downloads {
            self.show_downloads();
        }
    }

    pub fn feed(&mut self, which: Which) -> &mut Feed {
        match which {
            Which::Home => &mut self.home,
            Which::Search => &mut self.results,
            Which::Library => &mut self.library,
            Which::Shelf => &mut self.shelf,
            Which::About => &mut self.about_rows,
            Which::Person => &mut self.person_rows,
        }
    }

    pub fn image(&self, url: Option<&String>, size: (u32, u32), slot: Slot) {
        self.first_image(url.cloned().into_iter().collect(), size, slot);
    }

    pub fn cover(&self, m: &Meta, slot: Slot) {
        let wide = m.background.as_ref().filter(|_| self.state.home.landscape).map(|u| u.replace("/t/p/w1280/", "/t/p/w780/"));
        let size = if self.state.home.landscape { (480, 270) } else { POSTER };
        let own = home::own_poster(&self.poster_source, &m.id, &m.kind, self.state.home.landscape);
        self.first_image(own.into_iter().chain(wide).chain(m.poster.clone()).collect(), size, slot);
    }

    pub fn first_image(&self, urls: Vec<String>, size: (u32, u32), slot: Slot) {
        let images = self.images.clone();
        self.rt.spawn(async move {
            for url in urls.iter().filter(|u| u.starts_with("http")) {
                if let Ok(p) = images.get(url, size.0, size.1).await {
                    return post(move |c| c.place(slot, p));
                }
            }
        });
    }

    fn place(&mut self, slot: Slot, p: Pixels) {
        let fill = |model: &VecModel<Poster>, i: usize, p: Pixels| {
            if let Some(mut row) = model.row_data(i) {
                row.image = picture(p);
                row.ready = true;
                model.set_row_data(i, row);
            }
        };
        match slot {
            Slot::Feed(which, key, i) => {
                if let Some(line) = self.feed(which).lines.iter().find(|l| l.key == key && l.images) {
                    fill(&line.items, i, p);
                }
            }
            Slot::Grid(id, i) if id == self.grid_gen => fill(&self.grid, i, p),
            Slot::Airing(id, i) if id == self.airing_gen => {
                if let Some(row) = self.airing.row_data(i) {
                    self.airing.set_row_data(i, AirRow { image: picture(p), ready: true, ..row });
                }
            }
            Slot::Episode(id, i) if id == self.detail_gen => {
                if let Some(mut row) = self.episodes.row_data(i) {
                    row.image = picture(p);
                    row.ready = true;
                    self.episodes.set_row_data(i, row);
                }
            }
            Slot::PlayerEpisode(id, i) if id == self.player_gen => {
                if let Some(mut row) = self.player_episodes.row_data(i) {
                    row.image = picture(p);
                    row.ready = true;
                    self.player_episodes.set_row_data(i, row);
                }
            }
            Slot::Cast(id, i) if id == self.detail_gen => {
                if let Some(mut row) = self.cast.row_data(i) {
                    row.image = picture(p);
                    row.ready = true;
                    self.cast.set_row_data(i, row);
                }
            }
            Slot::Trailer(id, i) if id == self.detail_gen => {
                if let Some(mut row) = self.trailers.row_data(i) {
                    row.image = picture(p);
                    row.ready = true;
                    self.trailers.set_row_data(i, row);
                }
            }
            Slot::Person(id) if id == self.person_gen => {
                let mut view = self.ui.get_person();
                view.image = picture(p);
                view.ready = true;
                self.ui.set_person(view);
            }
            Slot::NextUp(id) if id == self.start_id.load(SeqCst) => {
                let mut next = self.ui.get_next_up();
                next.image = picture(p);
                next.ready = true;
                self.ui.set_next_up(next);
            }
            Slot::Season(id, season) if id == self.detail_gen => {
                if let Some(i) = self.seasons.iter().position(|s| *s == season)
                    && let Some(mut row) = self.season_rows.row_data(i)
                {
                    row.image = picture(p);
                    row.ready = true;
                    self.season_rows.set_row_data(i, row);
                }
            }
            Slot::Backdrop(id) if id == self.detail_gen => {
                self.ui.set_backdrop(picture(p));
                self.ui.set_has_backdrop(true);
            }
            Slot::Logo(id) if id == self.detail_gen => {
                self.ui.set_logo(picture(p));
                self.ui.set_has_logo(true);
            }
            Slot::Scene(id) if id == self.scene => {
                self.ui.set_scene(picture(p));
                self.ui.set_has_scene(true);
            }
            Slot::SceneLogo(id) if id == self.scene => {
                self.ui.set_scene_logo(picture(p));
                self.ui.set_has_scene_logo(true);
            }
            Slot::Download(id) => self.place_download(&id, p),
            Slot::Cover(id) if self.folder.is(id) => {
                if let Some(p) = blurred(p.width, p.height, p.rgba) {
                    self.ui.set_folder_cover(picture(p));
                    self.ui.set_folder_covered(true);
                }
            }
            Slot::HoverArt(id) if id == self.hover_gen => {
                self.ui.global::<Hover>().set_art(picture(p));
                self.ui.global::<Hover>().set_has_art(true);
            }
            Slot::HoverLogo(id) if id == self.hover_gen => {
                self.ui.global::<Hover>().set_logo(picture(p));
                self.ui.global::<Hover>().set_has_logo(true);
            }
            Slot::Behind(id) if id == self.menu_gen => {
                self.ui.global::<Menu>().set_behind(picture(p));
                self.ui.global::<Menu>().set_backdrop(true);
            }
            Slot::Menu(id) if id == self.menu_gen => {
                self.ui.global::<Menu>().set_image(picture(p));
                self.ui.global::<Menu>().set_ready(true);
            }
            _ => {}
        }
    }

    pub fn known_meta(&mut self, kind: &str, id: &str) -> Option<Rc<Meta>> {
        let key = format!("meta:{kind}:{id}");
        if !self.metas.contains_key(&key) {
            self.metas.insert(key.clone(), Rc::new(read_cache(&self.dir, &key)?));
        }
        self.metas.get(&key).cloned()
    }

    pub fn pick_heroes(&mut self) {
        let chosen = |l: &Line| self.state.home.banner.contains(&l.key);
        let any = self.home.lines.iter().any(chosen);
        let used = |l: &&Line| !self.state.home.no_banner && if any { chosen(l) } else { l.source.is_some() };
        let lists: Vec<Vec<&Meta>> = self.home.lines.iter().filter(used).map(|l| l.metas.iter().filter(|m| m.background.is_some() && m.description.is_some()).collect()).filter(|l: &Vec<&Meta>| !l.is_empty()).take(2).collect();
        let mut picked: Vec<Meta> = vec![];
        for i in 0..HEROES {
            for m in lists.iter().filter_map(|l| l.get(i)) {
                if picked.len() < HEROES && picked.iter().all(|p| p.id != m.id) {
                    picked.push((*m).clone());
                }
            }
        }
        if picked.iter().map(|m| &m.id).eq(self.heroes.iter().map(|m| &m.id)) {
            return;
        }
        self.heroes = picked;
        self.show_hero(0);
    }

    pub fn show_hero(&mut self, i: usize) {
        let Some(meta) = self.heroes.get(i).cloned() else { return self.ui.set_hero_count(0) };
        self.hero_gen = self.next_gen();
        let (id, images) = (self.hero_gen, self.images.clone());
        self.rt.spawn(async move {
            let art = images.get(meta.background.as_deref().unwrap_or_default(), SCREEN.0, SCREEN.1);
            let logo = async {
                match &meta.logo {
                    Some(l) => images.get(l, 620, 240).await.ok(),
                    None => None,
                }
            };
            let (art, logo) = tokio::join!(art, logo);
            post(move |c| {
                if c.hero_gen != id {
                    return;
                }
                let second = !c.ui.get_hero_use_second();
                let art = art.map(picture).unwrap_or_default();
                if second { c.ui.set_hero_second(art) } else { c.ui.set_hero_first(art) }
                c.ui.set_hero_use_second(second);
                c.ui.set_hero_has_logo(logo.is_some());
                c.ui.set_hero_logo(logo.map(picture).unwrap_or_default());
                let kind = if meta.kind == "series" { "Series" } else { "Movie" };
                c.ui.set_hero(Hero {
                    id: meta.id.as_str().into(),
                    kind: meta.kind.as_str().into(),
                    title: meta.name.as_str().into(),
                    facts: format!("{kind} • {}", facts(&meta, 2)).trim_end_matches(" • ").replace(" • ", "  •  ").into(),
                    rating: meta.rating.clone().unwrap_or_default().into(),
                    description: meta.description.clone().unwrap_or_default().into(),
                });
                c.ui.set_hero_index(i as i32);
                c.ui.set_hero_count(c.heroes.len() as i32);
            });
        });
    }

    pub fn open_hero(&mut self) {
        let h = self.ui.get_hero();
        self.open(&h.kind, &h.id, &h.title);
    }

    pub fn home_visible(&mut self, top: i32, tall: i32) {
        let (mut y, mut first, mut last) = (0.0, 0, 0);
        for (i, row) in self.home.rows.iter().enumerate() {
            if y <= top as f32 {
                first = i;
            }
            if y <= (top + tall) as f32 {
                last = i;
            }
            y += self.row_height(&row);
        }
        let (from, to) = (first.saturating_sub(1), last + 3);
        for i in 0..self.home.lines.len() {
            if (from..to).contains(&i) {
                self.load_line(i);
            } else if self.home.lines[i].images && (i + 4 < from || i > to + 4) {
                let line = &mut self.home.lines[i];
                line.images = false;
                let blank: Vec<Poster> = line.items.iter().map(|p| Poster { image: Image::default(), ready: false, ..p }).collect();
                line.items.set_vec(blank);
            }
        }
    }

    pub fn load_line(&mut self, i: usize) {
        if !self.home.lines[i].images && !(self.home.lines[i].metas.is_empty() && self.home.lines[i].covers.is_empty()) {
            self.load_images(Which::Home, i);
        }
        let line = &mut self.home.lines[i];
        if line.fetched {
            return;
        }
        let Some((m, c)) = line.source.clone() else { return };
        line.fetched = true;
        let key = line.key.clone();
        if line.metas.is_empty()
            && let Some(cached) = read_cache::<Vec<Meta>>(&self.dir, &format!("row:{key}"))
        {
            self.fill_line(Which::Home, &key, cached);
        }
        self.set_status(Which::Home, &key, "Loading");
        let (client, dir) = (self.client.clone(), self.dir.clone());
        self.rt.spawn(async move {
            let got = client.catalog(&m, &c, &[]).await.map(|mut metas| {
                metas.truncate(ROW_ITEMS);
                for m in &mut metas {
                    m.videos.clear();
                }
                write_cache(&dir, &format!("row:{key}"), &metas);
                metas
            });
            post(move |c| match got {
                Ok(metas) => {
                    c.set_status(Which::Home, &key, "");
                    c.fill_line(Which::Home, &key, metas);
                    c.pick_heroes();
                }
                Err(e) => c.set_status(Which::Home, &key, &format!("Didn't load: {e}")),
            });
        });
    }

    pub fn set_status(&mut self, which: Which, key: &str, status: &str) {
        let feed = self.feed(which);
        let Some(i) = feed.lines.iter().position(|l| l.key == key) else { return };
        let empty = feed.lines[i].metas.is_empty();
        if let Some(mut row) = feed.rows.row_data(i) {
            row.loading = status == "Loading" && empty;
            row.status = if status == "Loading" { "".into() } else { status.into() };
            feed.rows.set_row_data(i, row);
        }
    }

    pub fn fill_line(&mut self, which: Which, key: &str, mut metas: Vec<Meta>) {
        if self.state.home.hide_unreleased && matches!(which, Which::Home | Which::Search | Which::Shelf) {
            metas.retain(|m| !calendar::unreleased(m, now_ms()));
        }
        metas.truncate(ROW_ITEMS);
        let items: Vec<Poster> = metas.iter().map(|m| poster(m, &self.state)).collect();
        let feed = self.feed(which);
        let Some(i) = feed.lines.iter().position(|l| l.key == key) else { return };
        let line = &mut feed.lines[i];
        let brief = |m: &Meta| (m.id.clone(), m.poster.clone(), m.name.clone());
        if !metas.is_empty() && line.metas.iter().map(brief).eq(metas.iter().map(brief)) {
            return;
        }
        if metas.is_empty() {
            if let Some(mut row) = feed.rows.row_data(i) {
                row.status = "Empty right now".into();
                feed.rows.set_row_data(i, row);
            }
        }
        line.items.set_vec(items);
        line.metas = metas;
        line.images = false;
        self.load_images(which, i);
    }

    pub fn load_images(&mut self, which: Which, i: usize) {
        let line = &mut self.feed(which).lines[i];
        line.images = true;
        if !line.covers.is_empty() {
            let (key, covers) = (line.key.clone(), line.covers.clone());
            for (n, urls) in covers.into_iter().enumerate() {
                self.first_image(urls, COVER, Slot::Feed(which, key.clone(), n));
            }
            return;
        }
        let key = line.key.clone();
        if key == CONTINUE || key == UPCOMING {
            let metas = line.metas.clone();
            for (n, m) in metas.into_iter().enumerate() {
                if self.state.home.style == 2 {
                    let own = home::own_poster(&self.poster_source, &m.id, &m.kind, false);
                    self.first_image([own, m.poster, m.background].into_iter().flatten().collect(), POSTER, Slot::Feed(which, key.clone(), n));
                    continue;
                }
                let usual = self.known_meta(&m.kind, &m.id).and_then(|k| k.background.clone());
                self.first_image([m.background, usual, m.poster].into_iter().flatten().collect(), (480, 270), Slot::Feed(which, key.clone(), n));
            }
            return;
        }
        let metas = line.metas.clone();
        for (n, m) in metas.iter().enumerate() {
            self.cover(m, Slot::Feed(which, key.clone(), n));
        }
    }

    pub fn search(&mut self, query: &str) {
        if self.ui.get_searched() == query {
            return;
        }
        self.search_gen = self.next_gen();
        let id = self.search_gen;
        self.ui.set_searched(query.into());
        self.results.lines.clear();
        self.results.rows.set_vec(vec![]);
        if query.is_empty() {
            self.ui.set_search_note("".into());
            return self.discover(0, 0, 0);
        }
        let jobs: Vec<_> = self.state.manifests().into_iter().flat_map(|m| m.search_catalogs().cloned().map(|c| (m.clone(), c)).collect::<Vec<_>>()).collect();
        if jobs.is_empty() {
            self.ui.set_search_note("None of your addons can search.".into());
            return;
        }
        self.ui.set_search_note("Searching".into());
        let (client, query) = (self.client.clone(), query.to_string());
        self.rt.spawn(async move {
            let all = jobs.iter().map(|(m, c)| {
                let (client, query) = (client.clone(), query.clone());
                async move {
                    let metas = client.catalog(m, c, &[("search", &query)]).await.unwrap_or_default();
                    if metas.is_empty() {
                        return false;
                    }
                    let (key, title) = (catalog_key(m, c), format!("{} - {}", m.name, kind_name(&c.kind)));
                    post(move |core| {
                        if core.search_gen != id {
                            return;
                        }
                        let items = Rc::new(VecModel::default());
                        core.results.rows.push(FeedRow { title: title.into(), items: ModelRc::from(items.clone()), ..Default::default() });
                        core.results.lines.push(Line { items, fetched: true, ..feed_line(key.clone()) });
                        core.fill_line(Which::Search, &key, metas);
                    });
                    true
                }
            });
            let any = futures_util::future::join_all(all).await.contains(&true);
            post(move |c| {
                if c.search_gen == id {
                    c.ui.set_search_note(if any { "".into() } else { "Nothing found.".into() });
                }
            });
        });
    }

    pub fn discover(&mut self, kind: usize, list: usize, genre: usize) {
        self.discover.clear();
        for m in self.state.manifests() {
            for c in m.home_catalogs() {
                match self.discover.iter_mut().find(|d| d.0 == c.kind) {
                    Some(d) => d.1.push((m.clone(), c.clone())),
                    None => self.discover.push((c.kind.clone(), vec![(m.clone(), c.clone())])),
                }
            }
        }
        let names = |v: Vec<String>| ModelRc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>()));
        self.ui.set_discover_kinds(names(self.discover.iter().map(|d| kind_name(&d.0)).collect()));
        self.ui.set_discover_kind(kind as i32);
        let lists = self.discover.get(kind).map(|d| d.1.clone()).unwrap_or_default();
        self.ui.set_discover_lists(names(lists.iter().map(|(_, c)| c.name.clone()).collect()));
        self.ui.set_discover_list(list as i32);
        let mut genres = vec!["All Genres".to_string()];
        genres.extend(lists.get(list).map(|l| l.1.genres.clone()).unwrap_or_default());
        self.grid_genre = genres.get(genre).filter(|_| genre > 0).cloned();
        self.ui.set_discover_genres(names(genres));
        self.ui.set_discover_genre(genre as i32);
        self.ui.set_discover_note(lists.get(list).map(|(m, c)| format!("{} • {}", m.name, kind_name(&c.kind))).unwrap_or_default().into());
        self.grid_source = lists.get(list).cloned();
        self.grid_gen = self.next_gen();
        self.grid.set_vec(vec![]);
        self.grid_metas.clear();
        self.load_grid();
    }

    pub fn open_saved(&mut self, row: usize) {
        let Some(line) = self.library.lines.get(row) else { return };
        let metas = self.saved(&line.key);
        self.grid_source = None;
        self.grid_gen = self.next_gen();
        self.grid.set_vec(metas.iter().map(|m| poster(m, &self.state)).collect::<Vec<_>>());
        for (i, m) in metas.iter().enumerate() {
            self.cover(m, Slot::Grid(self.grid_gen, i));
        }
        self.grid_metas = metas;
        self.ui.set_grid_title(self.library.rows.row_data(row).map(|r| r.title).unwrap_or_default());
        self.ui.set_grid_more(false);
        self.go(Page::Grid);
    }

    pub fn open_grid(&mut self, row: usize) {
        let Some(line) = self.home.lines.get(row) else { return };
        self.grid_source = line.source.clone();
        self.grid_genre = None;
        self.grid_gen = self.next_gen();
        self.grid.set_vec(vec![]);
        self.grid_metas.clear();
        self.ui.set_grid_title(self.home.rows.row_data(row).map(|r| r.title).unwrap_or_default());
        self.ui.set_grid_more(false);
        self.go(Page::Grid);
        self.load_grid();
    }

    pub fn load_grid(&mut self) {
        if self.folder.grid == self.grid_gen {
            return self.more_folder();
        }
        let Some((m, c)) = self.grid_source.clone() else { return };
        self.ui.set_grid_more(false);
        let (client, id, skip, genre) = (self.client.clone(), self.grid_gen, self.grid_metas.len(), self.grid_genre.clone());
        self.rt.spawn(async move {
            let at = skip.to_string();
            let mut extra: Vec<(&str, &str)> = genre.iter().map(|g| ("genre", g.as_str())).collect();
            if skip > 0 {
                extra.push(("skip", at.as_str()));
            }
            let got = client.catalog(&m, &c, &extra).await;
            post(move |core| {
                if core.grid_gen != id {
                    return;
                }
                match got {
                    Ok(metas) => {
                        let known: HashSet<String> = core.grid_metas.iter().map(|m| m.id.clone()).collect();
                        let fresh: Vec<Meta> = metas.into_iter().filter(|m| !known.contains(&m.id)).collect();
                        core.ui.set_grid_more(!fresh.is_empty() && c.extras.iter().any(|e| e == "skip"));
                        core.grid_metas.extend(fresh.iter().cloned());
                        let hide = core.state.home.hide_unreleased;
                        for m in fresh.iter().filter(|m| !hide || !calendar::unreleased(m, now_ms())) {
                            core.grid.push(poster(m, &core.state));
                            core.cover(m, Slot::Grid(id, core.grid.row_count() - 1));
                        }
                    }
                    Err(e) => core.toast(format!("Couldn't load this list: {e}")),
                }
            });
        });
    }

    fn saved(&self, kind: &str) -> Vec<Meta> {
        let mut out: Vec<Meta> = self.state.library.iter().filter(|m| m.kind == kind).cloned().collect();
        let number = |t: &Option<String>| t.as_deref().and_then(|t| t.split(|c: char| !c.is_ascii_digit() && c != '.').next()?.parse::<f64>().ok()).unwrap_or(0.0);
        match self.library_sort {
            1 => out.sort_by_key(|m| m.name.to_lowercase()),
            2 => out.sort_by(|a, b| number(&b.release_info).total_cmp(&number(&a.release_info))),
            3 => out.sort_by(|a, b| number(&b.rating).total_cmp(&number(&a.rating))),
            _ => {}
        }
        out
    }

    pub fn sort_library(&mut self, by: i32) {
        self.library_sort = by;
        self.ui.set_library_sort(by);
        self.show_library();
    }

    fn show_library(&mut self) {
        let mut kinds: Vec<String> = vec![];
        for m in &self.state.library {
            if !kinds.contains(&m.kind) {
                kinds.push(m.kind.clone());
            }
        }
        if !self.library.lines.iter().map(|l| &l.key).eq(&kinds) {
            self.library.lines = kinds.iter().map(|k| Line { fetched: true, ..feed_line(k.clone()) }).collect();
            let rows: Vec<FeedRow> = self.library.lines.iter().map(|l| FeedRow { title: kind_name(&l.key).into(), items: ModelRc::from(l.items.clone()), ..Default::default() }).collect();
            self.library.rows.set_vec(rows);
        }
        for (i, kind) in kinds.iter().enumerate() {
            let metas = self.saved(kind);
            if let Some(row) = self.library.rows.row_data(i) {
                self.library.rows.set_row_data(i, FeedRow { more: metas.len() > ROW_ITEMS, ..row });
            }
            self.fill_line(Which::Library, kind, metas);
        }
    }

    pub fn open(&mut self, kind: &str, id: &str, title: &str) {
        if kind == FOLDER {
            return self.open_collection(id);
        }
        let from = self.here();
        if matches!(&from, Stop::Title(_, shown, _) if shown == id) {
            return;
        }
        self.history.push(from);
        self.show_title(kind, id, title);
    }

    fn show_title(&mut self, kind: &str, id: &str, title: &str) {
        self.detail_gen = self.next_gen();
        let generation = self.detail_gen;
        self.ui.set_has_backdrop(false);
        self.ui.set_has_logo(false);
        self.ui.set_season(0);
        let cached: Option<Meta> = quick_cache(&self.dir, &format!("meta:{kind}:{id}"));
        let ready = cached.is_some();
        self.detail = Some(cached.unwrap_or_else(|| {
            let known = self.home.lines.iter().chain(&self.results.lines).chain(&self.about_rows.lines).chain(&self.person_rows.lines).flat_map(|l| &l.metas).chain(&self.grid_metas).chain(&self.state.library).find(|m| m.id == id);
            known.cloned().unwrap_or_else(|| Meta { id: id.into(), kind: kind.into(), name: title.into(), ..Default::default() })
        }));
        self.season_posters = quick_cache(&self.dir, &format!("seasons:{id}")).unwrap_or_default();
        self.ui.set_page(Page::Details);
        self.ui.set_details_top(generation as i32);
        self.load_about();
        self.load_ratings();
        self.prepare_details(true, ready);
        let (http, key) = (self.http.clone(), self.folder.key.clone());
        let (client, manifests, dir) = (self.client.clone(), self.state.manifests(), self.dir.clone());
        let (kind, id) = (kind.to_string(), id.to_string());
        self.rt.spawn(async move {
            let got = find_meta(&client, &manifests, &dir, &kind, &id).await;
            let bare = got.as_ref().is_ok_and(|m| !m.videos.is_empty() && m.season_posters.is_empty());
            post(move |c| {
                if c.detail_gen != generation {
                    return;
                }
                if let Ok(meta) = &got {
                    c.metas.insert(format!("meta:{}:{}", meta.kind, meta.id), Rc::new(meta.clone()));
                }
                match got {
                    Ok(meta) if !ready || c.detail.as_ref() != Some(&meta) => {
                        c.detail = Some(meta);
                        c.prepare_details(!ready, true);
                    }
                    Ok(_) => {}
                    Err(e) if !ready => {
                        c.prepare_details(false, true);
                        c.toast(format!("Couldn't load details: {e}"));
                    }
                    Err(_) => {}
                }
            });
            if !bare {
                return;
            }
            let Ok(posters) = seasons::find(&http, &folder::tmdb_server(), key.as_deref(), &id).await else { return };
            write_cache(&dir, &format!("seasons:{id}"), &posters);
            post(move |c| {
                if c.detail_gen == generation && c.season_posters != posters {
                    c.season_posters = posters;
                    c.show_season_row();
                }
            });
        });
    }

    fn prepare_details(&mut self, reset_season: bool, loaded: bool) {
        let Some(meta) = self.detail.clone() else { return };
        self.seasons = seasons_of(&meta);
        self.show_season_row();
        let season = self.next_up().and_then(|v| self.seasons.iter().position(|s| *s == v.season)).unwrap_or(0);
        let season = if reset_season { season } else { (self.ui.get_season() as usize).min(self.seasons.len().saturating_sub(1)) };
        self.image(meta.background.as_ref().or(meta.poster.as_ref()), SCREEN, Slot::Backdrop(self.detail_gen));
        self.image(meta.logo.as_ref(), (1000, 300), Slot::Logo(self.detail_gen));
        self.show_details();
        self.show_about();
        if !loaded {
            let mut d = self.ui.get_details();
            d.loading = true;
            self.ui.set_details(d);
        }
        self.show_season(season);
    }

    fn latest(&self, id: &str) -> Option<&Progress> {
        self.state.progress.values().filter(|p| p.content_id == id && p.position_ms > 0).max_by_key(|p| p.updated_ms)
    }

    fn next_up(&self) -> Option<Video> {
        let meta = self.detail.as_ref()?;
        match self.latest(&meta.id) {
            Some(p) if p.finished() => self.state.next_after(meta, &p.video_id).or_else(|| meta.videos.iter().find(|v| v.id == p.video_id)).cloned(),
            Some(p) => meta.videos.iter().find(|v| v.id == p.video_id).or(meta.videos.first()).cloned(),
            None => meta.videos.iter().find(|v| v.season != 0 && !self.state.is_watched(&meta.id, v.season, v.episode)).or(meta.videos.first()).cloned(),
        }
    }

    fn show_details(&mut self) {
        let Some(meta) = self.detail.clone() else { return };
        let next = self.next_up();
        let id = next.as_ref().map_or(&meta.id, |v| &v.id);
        let resume = self.state.progress.get(id).is_some_and(|p| p.position_ms > 0 && !p.finished());
        self.ui.set_shuffle(self.state.shuffle.get(&meta.id).map_or(0, |all| 1 + *all as i32));
        let verb = if resume { "Resume" } else { "Play" };
        let action = match &next {
            Some(_) if self.state.shuffle.contains_key(&meta.id) => "Shuffle".into(),
            Some(v) => format!("{verb} S{} E{}", v.season, v.episode),
            None if meta.kind == "series" => String::new(),
            None => verb.to_string(),
        };
        let seasons = self.seasons.iter().filter(|s| **s > 0).count();
        let mut info: Vec<String> = meta.release_info.clone().into_iter().collect();
        if seasons > 0 {
            info.push(format!("{seasons} Season{}", if seasons == 1 { "" } else { "s" }));
        }
        info.extend(meta.runtime.as_deref().filter(|r| !r.is_empty()).map(runtime));
        self.ui.set_details(Details {
            id: meta.id.as_str().into(),
            kind: meta.kind.as_str().into(),
            title: meta.name.as_str().into(),
            facts: info.join("   ").into(),
            rating: meta.rating.clone().unwrap_or_default().into(),
            description: meta.description.clone().unwrap_or_default().into(),
            genres: meta.genres.join(" • ").into(),
            saved: self.state.library.iter().any(|m| m.id == meta.id),
            action: action.into(),
            loading: false,
        });
        for i in 0..self.episodes.row_count() {
            if let Some(mut row) = self.episodes.row_data(i)
                && let Some(v) = meta.videos.iter().find(|v| v.id == row.id.as_str())
            {
                (row.watched, row.progress) = self.episode_state(&meta.id, v);
                self.episodes.set_row_data(i, row);
            }
        }
    }

    pub fn episode_state(&self, id: &str, v: &Video) -> (bool, f32) {
        let p = self.state.progress.get(&v.id);
        let done = self.state.is_watched(id, v.season, v.episode) || p.is_some_and(Progress::finished);
        (done, p.filter(|p| !p.finished()).map_or(0.0, Progress::fraction))
    }

    fn show_season_row(&self) {
        let Some(meta) = &self.detail else { return };
        self.season_rows.set_vec(self.seasons.iter().map(|s| Season { label: season_name(*s).into(), ..Default::default() }).collect::<Vec<_>>());
        let posters = if meta.season_posters.is_empty() { &self.season_posters } else { &meta.season_posters };
        let any = self.seasons.iter().any(|s| posters.contains_key(s));
        self.ui.set_season_posters(any);
        self.ui.set_season_text(self.state.season_text);
        if any {
            for s in &self.seasons {
                self.first_image([posters.get(s), meta.poster.as_ref(), meta.background.as_ref()].into_iter().flatten().cloned().collect(), POSTER, Slot::Season(self.detail_gen, *s));
            }
        }
    }

    pub fn toggle_season_view(&mut self) {
        self.state.season_text = !self.state.season_text;
        self.save();
        self.ui.set_season_text(self.state.season_text);
    }

    pub fn show_season(&mut self, index: usize) {
        let Some(meta) = self.detail.clone() else { return };
        self.ui.set_season(index as i32);
        let season = self.seasons.get(index).copied();
        let videos: Vec<&Video> = meta.videos.iter().filter(|v| Some(v.season) == season).collect();
        let next = self.next_up().and_then(|n| videos.iter().position(|v| v.id == n.id)).unwrap_or(0);
        self.detail_gen_images(&videos, &meta);
        self.ui.set_episode_start(next as i32);
    }

    pub fn episode_rows(&self, videos: &[&Video], meta: &Meta) -> Vec<Episode> {
        videos
            .iter()
            .map(|v| {
                let (watched, progress) = self.episode_state(&meta.id, v);
                let day = v.released.as_deref().and_then(pretty_date).unwrap_or_default();
                let date = if released(v) { day } else { format!("Airs {day}") };
                Episode { id: v.id.as_str().into(), label: format!("S{} E{}", v.season, v.episode).into(), title: v.title.as_str().into(), overview: v.overview.clone().unwrap_or_default().into(), date: date.into(), watched, progress, ..Default::default() }
            })
            .collect()
    }

    fn detail_gen_images(&mut self, videos: &[&Video], meta: &Meta) {
        self.episodes.set_vec(self.episode_rows(videos, meta));
        for (i, v) in videos.iter().enumerate().take(80) {
            let thumb = v.thumbnail.as_ref().filter(|_| !self.state.home.hide_spoilers || self.episode_state(&meta.id, v).0);
            self.first_image([thumb, meta.background.as_ref()].into_iter().flatten().cloned().collect(), (500, 300), Slot::Episode(self.detail_gen, i));
        }
    }

    pub fn toggle_library(&mut self) {
        let Some(meta) = self.detail.clone() else { return };
        self.save_title(meta);
        self.show_details();
    }

    fn save_title(&mut self, meta: Meta) {
        if self.state.library.iter().any(|m| m.id == meta.id) {
            self.state.library.retain(|m| m.id != meta.id);
            self.state.library_added.remove(&meta.id);
            self.state.library_removed.insert(meta.id.clone());
            self.state.queue(Change::Unsave { id: meta.id, kind: meta.kind });
        } else {
            self.state.library_removed.remove(&meta.id);
            self.state.library_added.insert(meta.id.clone());
            let meta = Meta { videos: vec![], about: About::default(), ..meta };
            self.state.queue(Change::Save { meta: meta.clone(), at: now_ms() });
            self.state.library.insert(0, meta);
        }
        self.save();
        self.flush();
    }

    pub fn open_menu(&mut self, title: &str, subtitle: &str, picture: Vec<String>, wide: bool, choices: Vec<Choice>) {
        self.menu_gen = self.next_gen();
        let menu = self.ui.global::<Menu>();
        menu.set_title(title.into());
        menu.set_subtitle(subtitle.into());
        let items: Vec<MenuItem> = choices.iter().map(|(icon, label, _)| MenuItem { icon: (*icon).into(), label: label.into(), danger: *icon == "delete" }).collect();
        menu.set_items(ModelRc::new(VecModel::from(items)));
        self.menu = choices.into_iter().map(|c| c.2).collect();
        menu.set_backdrop(false);
        if let Ok(shot) = self.ui.window().take_snapshot() {
            let id = self.menu_gen;
            self.rt.spawn_blocking(move || {
                if let Some(p) = blurred(shot.width(), shot.height(), shot.as_bytes().to_vec()) {
                    post(move |c| c.place(Slot::Behind(id), p));
                }
            });
        }
        self.first_image(picture, if wide { (900, 510) } else { (500, 750) }, Slot::Menu(self.menu_gen));
        menu.set_shown(true);
    }

    fn shown_meta(&self, p: &Poster) -> Option<Meta> {
        let known = self.home.lines.iter().chain(&self.results.lines).chain(&self.library.lines).chain(&self.shelf.lines).chain(&self.about_rows.lines).chain(&self.person_rows.lines).flat_map(|l| &l.metas).chain(&self.grid_metas).chain(&self.state.library);
        known.into_iter().find(|m| m.id == p.id.as_str() && m.kind == p.kind.as_str()).cloned()
    }

    fn title_choices(&self, meta: &Meta) -> [Choice; 2] {
        let save = if self.state.library.iter().any(|m| m.id == meta.id) { ("delete", "Remove from library".into(), Action::Save(meta.clone())) } else { ("add", "Add to library".into(), Action::Save(meta.clone())) };
        let mark = if seen(&meta.id, &self.state) { ("check-circle", "Mark as unwatched".into(), Action::MarkTitle(meta.clone(), false)) } else { ("check-circle-outline", "Mark as watched".into(), Action::MarkTitle(meta.clone(), true)) };
        [save, mark]
    }

    pub fn hover_title(&mut self, p: Poster) {
        let Some(mut meta) = self.shown_meta(&p) else { return };
        if let Some(full) = self.known_meta(&meta.kind, &meta.id) {
            meta.background = full.background.clone().or(meta.background);
            meta.logo = full.logo.clone().or(meta.logo);
            meta.description = full.description.clone().or(meta.description);
        }
        self.hover_gen = self.next_gen();
        let hover = self.ui.global::<Hover>();
        let kind = if meta.kind == "movie" { "Movie".into() } else { kind_name(&meta.kind) };
        let year = meta.release_info.clone().filter(|r| !r.is_empty());
        let rating = meta.rating.as_ref().filter(|r| !r.is_empty()).map(|r| format!("IMDb {r}"));
        hover.set_facts([Some(kind), year, rating].into_iter().flatten().collect::<Vec<_>>().join(" • ").into());
        hover.set_genres(meta.genres.iter().take(3).cloned().collect::<Vec<_>>().join(" • ").into());
        hover.set_text(meta.description.clone().unwrap_or_default().trim().into());
        hover.set_has_art(false);
        hover.set_has_logo(false);
        self.first_image([meta.background.clone(), meta.poster.clone()].into_iter().flatten().collect(), (840, 472), Slot::HoverArt(self.hover_gen));
        self.first_image(meta.logo.iter().cloned().collect(), (360, 104), Slot::HoverLogo(self.hover_gen));
        self.hovered = Some(meta);
        self.mark_hover();
    }

    fn mark_hover(&self) {
        let Some(meta) = &self.hovered else { return };
        let hover = self.ui.global::<Hover>();
        hover.set_watched(seen(&meta.id, &self.state));
        hover.set_saved(self.state.library.iter().any(|m| m.id == meta.id));
    }

    pub fn pick_hover(&mut self, index: usize) {
        let Some(meta) = self.hovered.clone() else { return };
        self.menu = self.title_choices(&meta).into_iter().map(|c| c.2).collect();
        self.pick_menu(index);
        self.mark_hover();
    }

    pub fn poster_menu(&mut self, p: Poster) {
        let Some(meta) = self.shown_meta(&p) else { return };
        let saved = self.state.library.iter().any(|m| m.id == meta.id);
        let watched = seen(&meta.id, &self.state);
        self.ui.global::<Menu>().set_watched(watched);
        self.ui.global::<Menu>().set_saved(saved && self.ui.get_page() != Page::Library);
        let note = meta.release_info.clone().filter(|r| !r.is_empty()).unwrap_or_else(|| kind_name(&meta.kind));
        let own = home::own_poster(&self.poster_source, &meta.id, &meta.kind, false);
        self.open_menu(&meta.name, &note, own.into_iter().chain(meta.poster.clone()).collect(), false, self.title_choices(&meta).into());
    }

    pub fn continue_menu(&mut self, item: Poster) {
        let Some((shown, target, started)) = self.watching(&item.id) else { return };
        let (meta, video) = (Rc::new(target.meta.clone()), target.video.clone());
        let mut choices: Vec<Choice> = vec![("info", "Go to details".into(), Action::Open(shown.clone()))];
        if shown.kind == "movie" || video.is_some() {
            if started {
                choices.push(("replay", "Start from beginning".into(), Action::Restart(target)));
            }
            if video.as_ref().is_none_or(released) {
                choices.push(("check-circle", "Mark as watched".into(), Action::Mark(meta.clone(), video.into_iter().collect(), true)));
            }
        }
        choices.push(("delete", "Remove".into(), Action::Dismiss(shown.id.clone())));
        self.ui.global::<Menu>().set_watched(false);
        self.ui.global::<Menu>().set_saved(false);
        let note: Vec<&str> = [item.over.as_str(), item.note.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
        let tall = self.state.home.style == 2;
        let own = home::own_poster(&self.poster_source, &shown.id, &shown.kind, false).filter(|_| tall);
        let art = if tall { [own, shown.poster, shown.background] } else { [shown.background, shown.poster, None] };
        self.open_menu(&item.title, &note.join(" • "), art.into_iter().flatten().collect(), !tall, choices);
    }

    fn mark_choice(&self, meta: &Rc<Meta>, videos: Vec<Video>, icon: &'static str, what: &str) -> Choice {
        let on = !videos.iter().all(|v| self.episode_state(&meta.id, v).0);
        (icon, format!("Mark {what}as {}", if on { "watched" } else { "unwatched" }), Action::Mark(meta.clone(), videos, on))
    }

    pub fn episode_menu(&mut self, id: &str) {
        let Some(meta) = self.detail.clone().map(Rc::new) else { return };
        let Some(at) = meta.videos.iter().position(|v| v.id == id) else { return };
        let v = &meta.videos[at];
        let before: Vec<Video> = meta.videos[..at].iter().filter(|o| released(o) && (o.season != 0 || v.season == 0)).cloned().collect();
        let mut choices = vec![self.mark_choice(&meta, vec![v.clone()], "check-circle", "")];
        if !before.is_empty() {
            choices.push(self.mark_choice(&meta, before, "done-all", "previous "));
        }
        choices.extend(self.season_choice(&meta, v.season));
        self.ui.global::<Menu>().set_watched(self.episode_state(&meta.id, v).0);
        self.ui.global::<Menu>().set_saved(false);
        self.open_menu(&v.title, &format!("S{} E{}", v.season, v.episode), [&v.thumbnail, &meta.background].into_iter().flatten().cloned().collect(), true, choices);
    }

    fn season_choice(&self, meta: &Rc<Meta>, season: i64) -> Option<Choice> {
        let videos: Vec<Video> = meta.videos.iter().filter(|v| v.season == season && released(v)).cloned().collect();
        (!videos.is_empty()).then(|| self.mark_choice(meta, videos, "season-check", &format!("{} ", season_name(season))))
    }

    pub fn season_menu(&mut self, index: usize) {
        let (Some(meta), Some(&season)) = (self.detail.clone().map(Rc::new), self.seasons.get(index)) else { return };
        let mut choices: Vec<Choice> = self.season_choice(&meta, season).into_iter().collect();
        let before: Vec<Video> = meta.videos.iter().filter(|v| v.season > 0 && v.season < season && released(v)).cloned().collect();
        if before.iter().any(|v| !self.episode_state(&meta.id, v).0) {
            choices.push(("done-all", "Mark previous as watched".into(), Action::Mark(meta.clone(), before, true)));
        }
        if !choices.is_empty() {
            self.open_menu(&season_name(season), "", vec![], true, choices);
        }
    }

    pub fn pick_menu(&mut self, index: usize) {
        let Some(action) = self.menu.get(index).cloned() else { return };
        match action {
            Action::Open(m) => return self.open(&m.kind, &m.id, &m.name),
            Action::Restart(t) => {
                return self.open_streams(t, true);
            }
            Action::Play(i) => return self.pick_stream(i),
            Action::Download(s) => return self.start_download(s),
            Action::PlayIn(s, player) => {
                self.stop_picking();
                self.target = self.listed.clone();
                return self.play_with(s, player);
            }
            Action::PlayDownload(id) => return self.play_download(id),
            Action::ToggleDownload(id) => return self.toggle_download(id),
            Action::DeleteDownload(id) => return self.ask_delete(id),
            Action::Save(m) => {
                if self.ui.get_page() == Page::Grid
                    && self.grid_source.is_none()
                    && self.folder.grid != self.grid_gen
                    && let Some(i) = self.grid.iter().position(|p| p.id == m.id.as_str())
                {
                    self.grid.remove(i);
                }
                self.save_title(m);
            }
            Action::Dismiss(id) => {
                self.change(|s| s.dismiss(id, now_ms()));
                self.flush();
            }
            Action::Mark(m, videos, on) => self.mark(&m, &videos, on),
            Action::MarkTitle(m, on) if m.kind == "movie" => self.mark(&m, &[], on),
            Action::MarkTitle(m, on) => match self.known_meta(&m.kind, &m.id) {
                Some(full) => self.mark(&full, &main_episodes(&full), on),
                None => {
                    let (client, manifests, dir) = (self.client.clone(), self.state.manifests(), self.dir.clone());
                    self.rt.spawn(async move {
                        let got = find_meta(&client, &manifests, &dir, &m.kind, &m.id).await;
                        post(move |c| match got {
                            Ok(full) => {
                                c.mark(&full, &main_episodes(&full), on);
                                c.refresh_marks();
                            }
                            Err(e) => c.toast(format!("Couldn't load the episodes: {e}")),
                        });
                    });
                    return;
                }
            },
        }
        self.refresh_marks();
    }

    fn mark(&mut self, meta: &Meta, videos: &[Video], on: bool) {
        let now = now_ms();
        for v in videos {
            self.state.mark_video(meta, Some(v), on, now);
        }
        let main = main_episodes(meta);
        let all = if main.is_empty() { on } else { main.iter().all(|v| self.episode_state(&meta.id, v).0) };
        if all || videos.is_empty() || self.state.watched.contains(&meta.id) {
            self.state.mark_video(meta, None, all, now);
        }
        self.save();
        self.flush();
    }

    fn refresh_marks(&mut self) {
        let lines = self.home.lines.iter().chain(&self.results.lines).chain(&self.library.lines).chain(&self.about_rows.lines).chain(&self.person_rows.lines).filter(|l| l.key != CONTINUE);
        for model in lines.map(|l| &l.items).chain([&self.grid]) {
            for i in 0..model.row_count() {
                if let Some(mut row) = model.row_data(i) {
                    let watched = seen(&row.id, &self.state);
                    if row.watched != watched {
                        row.watched = watched;
                        model.set_row_data(i, row);
                    }
                }
            }
        }
        match self.ui.get_page() {
            Page::Home => self.refresh_continue(),
            Page::Library => self.show_library(),
            Page::Details => self.show_details(),
            _ => {}
        }
    }

    pub fn play_details(&mut self) {
        let Some(meta) = self.detail.clone() else { return };
        let shuffled = self.state.shuffle.contains_key(&meta.id);
        let video = if shuffled { self.state.random_episode(&meta, None, &mut self.shuffled, now_ms()).cloned() } else { self.next_up() };
        if shuffled && video.is_none() {
            return self.toast("You've watched every episode. Pick Shuffle all to go through them again.");
        }
        self.open_streams(Target { meta, video }, false);
    }

    pub fn set_shuffle(&mut self, i: i32) {
        let Some(id) = self.detail.as_ref().map(|m| m.id.clone()) else { return };
        match i {
            0 => self.state.shuffle.remove(&id),
            _ => self.state.shuffle.insert(id, i == 2),
        };
        self.save();
        self.show_details();
    }

    pub fn play_episode(&mut self, id: &str) {
        let Some(meta) = self.detail.clone() else { return };
        let video = meta.videos.iter().find(|v| v.id == id).cloned();
        self.open_streams(Target { meta, video }, false);
    }

    pub fn open_streams(&mut self, target: Target, restart: bool) {
        self.in_a_row = 0;
        self.restart = restart.then(|| target.id().to_string());
        match self.downloaded(&target) {
            Some(id) => self.play_download(id),
            None => {
                self.list_streams(target);
                self.go(Page::Streams);
                self.pick_for_me();
            }
        }
    }

    pub fn watching_listed(&self) -> bool {
        self.ui.get_page() == Page::Player && self.listed.as_ref().map(Target::id) == self.target.as_ref().map(Target::id)
    }

    pub fn show_sources(&mut self) {
        if self.watching_listed() {
            self.show_streams();
        } else if let Some(t) = self.target.clone() {
            self.list_streams(t);
        }
    }

    pub fn set_scene(&mut self, meta: &Meta) {
        if self.scene == meta.id {
            return;
        }
        self.scene = meta.id.clone();
        self.ui.set_scene_title(meta.name.as_str().into());
        self.ui.set_has_scene(false);
        self.ui.set_has_scene_logo(false);
        if self.detail.as_ref().is_some_and(|m| m.id == meta.id) && self.ui.get_has_backdrop() {
            self.ui.set_scene(self.ui.get_backdrop());
            self.ui.set_has_scene(true);
        }
        let full = self.known_meta(&meta.kind, &meta.id);
        self.draw_scene(full.as_deref().unwrap_or(meta));
        if full.is_none() {
            let (client, manifests, dir, kind, id) = (self.client.clone(), self.state.manifests(), self.dir.clone(), meta.kind.clone(), meta.id.clone());
            self.rt.spawn(async move {
                if let Ok(meta) = find_meta(&client, &manifests, &dir, &kind, &id).await {
                    post(move |c| c.draw_scene(&meta));
                }
            });
        }
    }

    fn draw_scene(&self, meta: &Meta) {
        self.image(meta.background.as_ref().or(meta.poster.as_ref()), SCREEN, Slot::Scene(meta.id.clone()));
        self.image(meta.logo.as_ref(), (1000, 300), Slot::SceneLogo(meta.id.clone()));
    }

    fn list_streams(&mut self, target: Target) {
        self.set_scene(&target.meta);
        self.stream_gen = self.next_gen();
        let id = self.stream_gen;
        self.ui.set_streams_title(target.episode().into());
        self.shown_streams.clear();
        self.stream_filter = None;
        self.failed = 0;
        self.start_picking();
        let (kind, video) = (target.meta.kind.clone(), target.id().to_string());
        self.listed = Some(target.clone());
        self.target = Some(target);
        let sources: Vec<Manifest> = self.state.manifests().into_iter().filter(|m| m.supports("stream", &kind, &video)).collect();
        self.found = sources.iter().map(|_| None).collect();
        self.show_streams();
        for (i, m) in sources.into_iter().enumerate() {
            let (client, kind, video) = (self.client.clone(), kind.clone(), video.clone());
            self.rt.spawn(async move {
                let got = client.streams(&m, &kind, &video).await;
                post(move |c| {
                    if c.stream_gen != id {
                        return;
                    }
                    c.failed += usize::from(got.is_err());
                    let streams = got.unwrap_or_default();
                    c.check_ready(&streams);
                    c.found[i] = Some(Found { addon: m.name, streams });
                    c.show_streams();
                });
            });
        }
    }

    pub fn reload_streams(&mut self) {
        if let Some(t) = self.listed.clone() {
            self.picking.ready.clear();
            self.list_streams(t);
        }
    }

    pub fn filter_streams(&mut self, index: i32) {
        self.stop_picking();
        let names: Vec<&String> = self.found.iter().flatten().filter(|f| !f.streams.is_empty()).map(|f| &f.addon).collect();
        self.stream_filter = usize::try_from(index - 1).ok().and_then(|i| names.get(i)).map(|n| n.to_string());
        self.show_streams();
    }

    pub fn pick_stream(&mut self, index: usize) {
        let Some(stream) = self.shown_streams.get(index).cloned() else { return };
        self.stop_picking();
        self.target = self.listed.clone();
        if self.ui.get_page() == Page::Player {
            self.restart = None;
        }
        match &stream.source {
            Source::Direct(_) => self.play(stream),
            Source::Usenet { servers, .. } if servers.is_empty() && !self.state.usenet.providers.iter().any(|p| p.enabled) => {
                self.toast("Add a Usenet provider in Settings to play this");
            }
            Source::Usenet { .. } => self.play(stream),
            Source::Torrent { hash, .. } if self.state.allow_torrents || self.debrid_takes(hash).is_some() => self.play(stream),
            Source::Torrent { .. } => {
                self.waiting_torrent = Some(stream);
                self.ui.set_ask_torrents(true);
            }
            Source::External(url) if url.starts_with("https://") || url.starts_with("http://") => self.open_link(url),
            Source::External(_) => self.toast("This link opens another app and isn't supported"),
        }
    }

    pub fn answer_torrents(&mut self, yes: bool) {
        self.ui.set_ask_torrents(false);
        let stream = self.waiting_torrent.take();
        if yes {
            self.change(|s| s.allow_torrents = true);
            if let Some(s) = stream {
                self.play(s);
            }
        }
    }

    pub fn subtitle_sources(&self, t: &Target) -> Vec<Manifest> {
        self.state.manifests().into_iter().filter(|m| m.supports("subtitles", &t.meta.kind, t.id())).collect()
    }

    pub fn load_subtitles(&mut self, id: u64, own: Vec<Subtitle>) {
        self.set_addon_subtitles(id, own.clone());
        let Some(t) = &self.target else { return };
        let (client, sources, kind, video) = (self.client.clone(), self.subtitle_sources(t), t.meta.kind.clone(), t.id().to_string());
        self.rt.spawn(async move {
            let jobs = sources.iter().map(|m| client.subtitles(m, &kind, &video));
            let mut all = own;
            all.extend(futures_util::future::join_all(jobs).await.into_iter().flatten().flatten());
            post(move |c| c.set_addon_subtitles(id, all));
        });
    }

    pub fn mark_watched(&mut self, t: &Target) {
        self.state.mark_video(&t.meta, t.video.as_ref(), true, now_ms());
    }

    pub fn titled(&self, name: &str, kind: &str) -> String {
        if self.state.hide_type { name.into() } else { format!("{name} - {}", kind_name(kind)) }
    }

    pub fn show_settings(&mut self) {
        self.show_rules();
        self.show_home_settings();
        self.show_general();
        self.show_players();
        let s = &self.state;
        self.ui.set_autoplay(s.autoplay_next);
        self.ui.set_sync_subs(!s.no_sub_sync);
        self.ui.set_look_up_parts(!s.no_skip_lookup);
        let skips = |part: &str| s.auto_skip.iter().any(|p| p == part);
        self.ui.set_skip_intros(skips("intro"));
        self.ui.set_skip_recaps(skips("recap"));
        self.ui.set_skip_outros(skips("outro"));
        self.ui.set_ask_watching(s.ask_watching);
        self.ui.global::<Hover>().set_enabled(!s.no_hover);
        self.ui.set_torrents(s.allow_torrents);
        self.ui.set_audio_lang(s.audio_lang.as_str().into());
        self.ui.set_sub_lang(s.sub_lang.as_str().into());
        self.ui.set_sub_size(s.sub_size as i32);
        self.ui.set_volume(s.volume as f32);
        self.ui.set_signed_in(s.email.is_some());
        self.ui.set_two_way(s.two_way);
        let backups: Vec<SharedString> = self.backups().iter().map(|b| ago(b.0).into()).collect();
        self.ui.set_backups(ModelRc::new(VecModel::from(backups)));
        self.ui.set_tmdb_saved(self.folder.key.is_some());
        self.ui.set_ratings_saved(self.ratings_key.is_some());
        self.ui.set_account(s.email.clone().unwrap_or_default().into());
        let names: Vec<SharedString> = self.profiles.iter().map(|p| p.name.as_str().into()).collect();
        self.ui.set_profiles(ModelRc::new(VecModel::from(names)));
        let mine = self.profiles.iter().find(|p| p.index == s.profile);
        let name = mine.map(|p| p.name.clone()).or(s.email.clone()).unwrap_or_default();
        self.ui.set_profile_initial(name.chars().take(1).flat_map(char::to_uppercase).collect::<String>().into());
        self.ui.set_profile_name(name.into());
        self.ui.set_profile_color(hex(mine.map_or("", |p| &p.color)));
        self.ui.set_profile(self.profiles.iter().position(|p| p.index == s.profile).unwrap_or(0) as i32);
        let choices = |all: &[i64]| ModelRc::new(VecModel::from(all.iter().map(|n| if *n == 0 { "Automatic".into() } else { n.to_shared_string() }).collect::<Vec<_>>()));
        let place = |all: &[i64], n: i64| all.iter().position(|x| *x == n).unwrap_or(0) as i32;
        self.ui.set_connection_choices(choices(&usenet::CONNECTIONS));
        self.ui.set_connections(place(&usenet::CONNECTIONS, s.usenet.max_connections));
        self.ui.set_ahead_choices(choices(&usenet::READ_AHEAD));
        self.ui.set_ahead(place(&usenet::READ_AHEAD, s.usenet.read_ahead));
        self.ui.set_usenet_local(s.usenet.local);
        let providers: Vec<AddonRow> = s
            .usenet
            .providers
            .iter()
            .map(|p| {
                let (name, host) = if p.name.is_empty() { (&p.host, String::new()) } else { (&p.name, format!("{}   ", p.host)) };
                AddonRow { name: name.into(), detail: format!("{host}{} connections   Priority {}", p.connections, p.priority).into(), enabled: p.enabled }
            })
            .collect();
        self.ui.set_providers(ModelRc::new(VecModel::from(providers)));
        let addons: Vec<AddonRow> = s
            .addons
            .iter()
            .map(|a| {
                let host = a.url.split('/').nth(2).unwrap_or_default();
                let detail = match &a.manifest {
                    Some(m) => {
                        let mut what: Vec<&str> = m.resources.iter().map(|r| r.name.as_str()).collect();
                        what.dedup();
                        format!("{host}   {}", what.join(", "))
                    }
                    None => format!("{host}   not answering"),
                };
                AddonRow { name: a.manifest.as_ref().map_or(host, |m| &m.name).into(), detail: detail.into(), enabled: a.enabled }
            })
            .collect();
        self.ui.set_addons(ModelRc::new(VecModel::from(addons)));
    }

    fn refresh_manifests(&mut self) {
        for url in self.state.addons.iter().filter(|a| a.enabled).map(|a| a.url.clone()) {
            let client = self.client.clone();
            self.rt.spawn(async move {
                let Ok(m) = client.manifest(&url).await else { return };
                post(move |c| {
                    let Some(a) = c.state.addons.iter_mut().find(|a| a.url == url) else { return };
                    if a.manifest.as_ref() != Some(&m) {
                        a.manifest = Some(m);
                        c.save();
                        c.show_settings();
                        c.rebuild_home();
                    }
                });
            });
        }
    }

    pub fn add_addon(&mut self, url: &str) {
        if url.is_empty() {
            return;
        }
        let url = nuvio::addon::normalize_url(url);
        if self.state.addons.iter().any(|a| a.url == url) {
            return self.toast("You already have this addon");
        }
        let client = self.client.clone();
        self.rt.spawn(async move {
            let got = client.manifest(&url).await;
            post(move |c| match got {
                Ok(m) => {
                    let name = m.name.clone();
                    c.state.addons_removed.remove(&url);
                    c.state.addons.push(Entry { url, enabled: true, manifest: Some(m), local: true });
                    c.state.queue_addon(c.state.addons.len() - 1);
                    c.change(|_| {});
                    c.flush();
                    c.rebuild_home();
                    c.toast(format!("Added {name}"));
                }
                Err(e) => c.toast(format!("Couldn't add this addon: {e}")),
            });
        });
    }

    pub fn toggle_addon(&mut self, i: usize) {
        self.change(|s| {
            if let Some(a) = s.addons.get_mut(i) {
                a.enabled = !a.enabled;
                s.queue_addon(i);
            }
        });
        self.flush();
        self.rebuild_home();
    }

    pub fn remove_addon(&mut self, i: usize) {
        if i >= self.state.addons.len() {
            return;
        }
        self.change(|s| {
            let a = s.addons.remove(i);
            s.queue(Change::DropAddon { url: a.url.clone() });
            s.addons_removed.insert(a.url);
        });
        self.flush();
        self.rebuild_home();
    }

    pub fn import_nuvio(&mut self) {
        match import::read(&import::nuvio_dir(), self.state.profile) {
            Ok(got) => {
                let counts = (got.addons.len(), got.library.len(), got.progress.len());
                self.apply(got, false);
                self.toast(format!("Imported {} addons, {} library titles and {} watch positions", counts.0, counts.1, counts.2));
            }
            Err(e) => self.toast(format!("Import failed: {e}")),
        }
    }

    fn apply(&mut self, data: Pulled, from_server: bool) {
        let mine = self.state.outbox.iter().any(Change::is_home) || (self.state.home.own_rows && !self.state.two_way);
        if !mine {
            if !data.rows.is_empty() {
                self.state.rows = data.rows;
            }
            if let Some(show) = data.show_type {
                self.state.hide_type = !show;
            }
            if let Some(hide) = data.hide_unreleased {
                self.state.home.hide_unreleased = hide;
            }
        }
        if let Some(collections) = data.collections {
            self.state.collection_rows = collections::change(collections, &self.state.outbox);
            self.state.collections = collections::parse(&serde_json::json!(self.state.collection_rows));
            self.show_collections();
        }
        if let Some(key) = data.tmdb_key {
            self.set_tmdb_key(&key);
        }
        if !data.addons.is_empty() {
            if from_server {
                self.state.follow_addons(&data.addons);
            }
            self.state.set_addons(data.addons);
        }
        if from_server {
            self.state.merge_server(data.library, data.progress, data.watched);
        } else {
            self.state.merge_library(data.library);
            self.state.merge_progress(data.progress);
            self.state.merge_watched(data.watched);
        }
        self.brought_in();
    }

    pub fn brought_in(&mut self) {
        self.save();
        self.flush();
        self.show_settings();
        self.rebuild_home();
        self.refresh_manifests();
        self.refresh_shows();
        if self.ui.get_page() == Page::Library {
            self.show_library();
        }
    }

    fn connect(&mut self, token: Option<String>, login: Option<(String, String)>) {
        self.ui.set_busy(true);
        self.ui.set_account_error("".into());
        let http = self.http.clone();
        self.rt.spawn(async move {
            let email = login.as_ref().map(|l| l.0.trim().to_string());
            let got = async {
                let account = Account::connect(http, &server(), |t| {
                    if let Err(e) = set_secret("refresh_token", Some(t)) {
                        eprintln!("saving the login failed: {e}");
                    }
                })
                .await?;
                match (token, login) {
                    (Some(t), _) => account.resume(&t).await?,
                    (_, Some((e, p))) => account.sign_in(&e, &p).await?,
                    _ => return Err(SignInNeeded.into()),
                }
                let profiles = account.profiles().await?;
                if profiles.is_empty() {
                    return Err(anyhow!("Your account has no profiles"));
                }
                Ok::<_, anyhow::Error>((account, profiles))
            }
            .await;
            post(move |c| {
                c.ui.set_busy(false);
                match got {
                    Ok((account, profiles)) => {
                        c.account = Some(Arc::new(account));
                        c.profiles = profiles;
                        let fresh = email.is_some();
                        if fresh {
                            c.state.email = email;
                        }
                        let mine = c.profiles.iter().find(|p| p.index == c.state.profile && !(fresh && p.locked));
                        let chosen = mine.or(c.profiles.iter().find(|p| !p.locked)).unwrap_or(&c.profiles[0]).clone();
                        if chosen.index != c.state.profile {
                            c.switch_profile(&chosen);
                        } else {
                            c.change(|s| s.locked = chosen.locked);
                            c.sync();
                        }
                    }
                    Err(e) => c.sync_failed(e),
                }
            });
        });
    }

    fn sync_failed(&mut self, e: anyhow::Error) {
        if e.is::<SignInNeeded>() {
            self.forget_login();
        }
        let text = match e.downcast::<reqwest::Error>() {
            Ok(_) => "Couldn't reach the Nuvio server.".to_string(),
            Err(e) => e.to_string(),
        };
        self.ui.set_account_error(text.into());
    }

    fn forget_login(&mut self) {
        let _ = set_secret("refresh_token", None);
        self.account = None;
        self.profiles.clear();
        self.unlocked.clear();
        self.synced = None;
        self.close_pin();
        if self.state.locked {
            self.load_profile(1);
        }
        self.change(|s| s.email = None);
    }

    pub fn sign_in(&mut self, email: String, password: String) {
        if email.trim().is_empty() || password.is_empty() {
            return self.ui.set_account_error("Enter your email and password.".into());
        }
        self.connect(None, Some((email, password)));
    }

    pub fn sign_out(&mut self) {
        self.set_tmdb_key("");
        self.set_poster_source("");
        self.set_ratings_key("");
        self.forget_login();
        self.ui.set_account_error("".into());
    }

    pub fn sync(&mut self) {
        let (Some(account), Some(profile)) = (self.account.clone(), self.profiles.iter().find(|p| p.index == self.state.profile).cloned()) else {
            return self.connect(secret("refresh_token"), None);
        };
        if profile.locked && !self.unlocked.contains(&profile.index) {
            return self.ask_pin(&profile);
        }
        if self.flushing || self.syncing {
            self.sync_after = true;
            return;
        }
        self.syncing = true;
        self.ui.set_busy(true);
        self.rt.spawn(async move {
            let got = account.pull(&profile).await;
            post(move |c| {
                c.syncing = false;
                c.ui.set_busy(false);
                match got {
                    Ok(data) if c.state.profile == profile.index => {
                        if c.state.claim() {
                            c.state.offer(&data, now_ms());
                        }
                        c.state.outbox.retain(|change| !change.outdated(&data.progress));
                        c.apply(data, true);
                        c.synced = Some(profile.index);
                        c.ui.set_account_error("".into());
                        if !c.state.two_way && !c.state.keep_off {
                            c.set_two_way(true);
                        }
                        c.flush();
                    }
                    Ok(_) => {}
                    Err(e) => c.sync_failed(e),
                }
                if std::mem::take(&mut c.sync_after) {
                    c.sync();
                }
            });
        });
    }

    pub fn pick_profile(&mut self, i: usize) {
        let Some(p) = self.profiles.get(i).cloned() else { return };
        if p.index == self.state.profile {
            return;
        }
        if p.locked && !self.unlocked.contains(&p.index) {
            self.show_settings();
            return self.ask_pin(&p);
        }
        self.switch_profile(&p);
    }

    fn switch_profile(&mut self, p: &Profile) {
        if self.load_profile(p.index) {
            self.change(|s| s.locked = p.locked);
            self.sync();
        }
    }

    fn load_profile(&mut self, index: i64) -> bool {
        let from = self.dir.join(format!("profile-{}", self.state.profile));
        let to = self.dir.join(format!("profile-{index}"));
        self.pause_downloads();
        if let Err(e) = self.state.save(&from) {
            self.toast(format!("Couldn't switch profile: {e}"));
            return false;
        }
        let (email, tray) = (self.state.email.clone(), self.state.tray);
        self.state = if index == self.state.profile { State::fresh() } else { State::load(&to) };
        self.state.profile = index;
        self.draft = None;
        self.state.email = email;
        self.state.tray = tray;
        self.recover_downloads();
        self.home.lines.clear();
        self.metas.clear();
        self.change(|_| {});
        self.rebuild_home();
        true
    }

    pub fn flush(&mut self) {
        let Some(account) = self.account.clone() else { return };
        let profile = self.state.profile;
        if self.profiles.iter().any(|p| p.index == profile && p.primary_addons) {
            self.state.outbox.retain(|c| !c.is_addon());
        }
        if !self.state.two_way || self.state.outbox.is_empty() || self.flushing || self.syncing || self.synced != Some(profile) {
            return;
        }
        self.flushing = true;
        self.flushed_at = now_ms();
        let (changes, client) = (self.state.outbox.clone(), self.client_id.clone());
        let first = |c: &Change| ((c.is_addon() || c.is_collection()) && !self.state.full_backup) || (c.is_home() && !self.state.home_backup);
        let folder = changes.iter().any(first).then(|| self.dir.join("backups"));
        self.rt.spawn(async move {
            let got = async {
                if let Some(folder) = &folder {
                    save_backup(&account, profile, folder).await?;
                }
                account.push(profile, &client, &changes).await
            }
            .await;
            post(move |c| {
                c.flushing = false;
                match got {
                    Ok(()) if c.state.profile == profile => {
                        c.state.full_backup |= folder.is_some();
                        c.state.home_backup |= folder.is_some();
                        c.state.settle(&changes);
                        c.save();
                        c.flush();
                    }
                    Ok(()) => {}
                    Err(e) => c.sync_failed(e.context("Couldn't send your changes. They're saved and will be sent on the next sync.")),
                }
                if std::mem::take(&mut c.sync_after) {
                    c.sync();
                }
            });
        });
    }

    pub fn set_two_way(&mut self, on: bool) {
        if !on {
            return self.change(|s| {
                s.two_way = false;
                s.keep_off = true;
                s.outbox.clear();
            });
        }
        let profile = self.state.profile;
        let Some(account) = self.account.clone().filter(|_| self.synced == Some(profile)) else {
            self.show_settings();
            return self.toast("Sync first, then turn this on.");
        };
        self.state.keep_off = false;
        let folder = self.dir.join("backups");
        self.ui.set_busy(true);
        self.rt.spawn(async move {
            let got = save_backup(&account, profile, &folder).await;
            post(move |c| {
                c.ui.set_busy(false);
                match got {
                    Ok(()) if c.state.profile == profile && !c.state.keep_off => {
                        c.change(|s| {
                            s.two_way = true;
                            s.full_backup = true;
                            s.home_backup = true;
                        });
                        c.toast("Backup saved. Changes on this profile now go to Nuvio.");
                        c.flush();
                    }
                    Ok(()) => {}
                    Err(e) => {
                        c.show_settings();
                        c.toast(format!("Backup failed, so this stays off: {e}"));
                    }
                }
            });
        });
    }

    fn backups(&self) -> Vec<(i64, PathBuf)> {
        let start = format!("profile-{}-", self.state.profile);
        let mut found: Vec<(i64, PathBuf)> = std::fs::read_dir(self.dir.join("backups"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| Some((f.file_name().to_str()?.strip_prefix(&start)?.strip_suffix(".json")?.parse().ok()?, f.path())))
            .collect();
        found.sort_by_key(|b| std::cmp::Reverse(b.0));
        found
    }

    pub fn back_up(&mut self) {
        let profile = self.state.profile;
        let Some(account) = self.account.clone().filter(|_| self.synced == Some(profile)) else { return self.toast("Sync first, then try again.") };
        let folder = self.dir.join("backups");
        self.ui.set_busy(true);
        self.rt.spawn(async move {
            let got = save_backup(&account, profile, &folder).await;
            post(move |c| {
                c.ui.set_busy(false);
                c.show_settings();
                c.toast(match got {
                    Ok(()) => "Backup saved".to_string(),
                    Err(e) => format!("Backup failed: {e}"),
                });
            });
        });
    }

    pub fn restore_backup(&mut self, i: usize) {
        let index = self.state.profile;
        let Some((_, file)) = self.backups().into_iter().nth(i) else { return };
        let profile = self.profiles.iter().find(|p| p.index == index).cloned();
        let (Some(account), Some(profile)) = (self.account.clone().filter(|_| self.synced == Some(index)), profile) else {
            return self.toast("Sync first, then try again.");
        };
        if self.flushing || self.syncing {
            return self.toast("Wait for the sync to finish, then try again.");
        }
        self.flushing = true;
        self.ui.set_busy(true);
        let (client, folder) = (self.client_id.clone(), self.dir.join("backups"));
        self.rt.spawn(async move {
            let got = async {
                let saved = serde_json::from_slice(&std::fs::read(&file)?)?;
                save_backup(&account, index, &folder).await?;
                account.restore(&profile, &client, &saved).await
            }
            .await;
            post(move |c| {
                c.flushing = false;
                c.ui.set_busy(false);
                match got {
                    Ok(r) => {
                        if c.state.profile == index {
                            c.state.unhide(&r.ids, &r.urls);
                            c.save();
                        }
                        c.sync();
                        c.toast(match r.count {
                            0 => "Nothing was missing".to_string(),
                            1 => "Put back 1 item".to_string(),
                            n => format!("Put back {n} items"),
                        });
                    }
                    Err(e) => {
                        c.show_settings();
                        c.toast(format!("Couldn't restore this backup: {e}"));
                    }
                }
            });
        });
    }

    pub fn ask_pin(&mut self, p: &Profile) {
        self.pin_for = Some(p.index);
        self.ui.set_pin_name(p.name.as_str().into());
        self.ui.set_pin_error("".into());
        self.ui.set_pin_cover(p.index == self.state.profile);
        self.ui.set_pin_other(self.profiles.iter().any(|p| !p.locked));
        self.ui.set_ask_pin(true);
    }

    fn close_pin(&mut self) {
        self.pin_for = None;
        self.ui.set_ask_pin(false);
        self.ui.set_pin_cover(false);
    }

    pub fn cancel_pin(&mut self) {
        let covered = self.ui.get_pin_cover();
        let other = self.profiles.iter().find(|p| !p.locked).cloned();
        if !covered {
            self.close_pin();
        } else if let Some(p) = other {
            self.close_pin();
            self.switch_profile(&p);
        }
    }

    pub fn enter_pin(&mut self, pin: String) {
        let Some(index) = self.pin_for else { return };
        if pin.len() != 4 || !pin.chars().all(|c| c.is_ascii_digit()) {
            return self.ui.set_pin_error("The PIN has 4 digits.".into());
        }
        let Some(account) = self.account.clone() else {
            if !self.ui.get_busy() {
                self.connect(secret("refresh_token"), None);
            }
            return self.ui.set_pin_error("Couldn't reach Nuvio to check the PIN. Try again in a moment.".into());
        };
        self.ui.set_busy(true);
        self.rt.spawn(async move {
            let got = account.verify_pin(index, &pin).await;
            post(move |c| {
                c.ui.set_busy(false);
                if c.pin_for != Some(index) {
                    return;
                }
                match got {
                    Ok(Ok(())) => {
                        c.unlocked.insert(index);
                        c.close_pin();
                        match c.profiles.iter().find(|p| p.index == index).cloned() {
                            Some(p) if index != c.state.profile => c.switch_profile(&p),
                            _ => c.sync(),
                        }
                    }
                    Ok(Err(why)) => c.ui.set_pin_error(why.into()),
                    Err(e) if e.is::<SignInNeeded>() => c.sync_failed(e),
                    Err(_) => c.ui.set_pin_error("Couldn't reach Nuvio to check the PIN. Try again in a moment.".into()),
                }
            });
        });
    }

    pub fn shut_down(&mut self) {
        self.stop_playback();
        self.save();
        let _ = self.ui.hide();
    }
}
