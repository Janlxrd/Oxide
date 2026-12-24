use crate::core::{Core, Slot, Target, now_ms, post, season_name, seasons_of};
use crate::{App, Episode, Page, TrackRow, TuneRow};
use anyhow::{Result, anyhow};
use nuvio::anime;
use nuvio::engine::Engine;
use nuvio::outside;
use nuvio::player::{Command, Media, Mpv, Remote, Renderer, Snapshot, Track};
use nuvio::store::{Change, Progress};
use nuvio::stream::{Source, Stream, Subtitle};
use nuvio::subsync::{self, Fit};
use nuvio::tune::{self, Part, TUNES};
use nuvio::usenet::Usenet;
use slint::{ComponentHandle, GraphicsAPI, ModelRc, RenderingState, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

thread_local! {
    static MPV: RefCell<Option<Arc<Mpv>>> = const { RefCell::new(None) };
    static RENDERER: RefCell<Option<Renderer>> = const { RefCell::new(None) };
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetThreadExecutionState(flags: u32) -> u32;
}

fn keep_awake(on: bool) {
    unsafe { SetThreadExecutionState(if on { 0x8000_0003 } else { 0x8000_0000 }) };
}

pub struct Session {
    remote: Remote,
    serial: u64,
    pub stream: Option<Stream>,
    pending: Option<Media>,
    snapshot: Snapshot,
    lines: Vec<f64>,
    heard: f64,
    subtitles: Vec<Subtitle>,
    picked_subtitle: Option<usize>,
    tongue: Option<String>,
    media: Media,
    delay: f64,
    speed: f64,
    audio_delay: f64,
    chapter: Option<usize>,
    parts: Vec<Part>,
    skip: Option<Part>,
    skipped: Vec<f64>,
    card: u64,
    ready: Option<Stream>,
    card_closed: bool,
    listening: Arc<AtomicBool>,
    id: u64,
    saved_at: i64,
    ended: bool,
}

pub fn engine(slot: &Mutex<Option<Arc<Engine>>>, dir: &Path) -> Result<Arc<Engine>> {
    let mut slot = slot.lock().unwrap();
    if let Some(engine) = &*slot {
        return Ok(engine.clone());
    }
    let dll = library("nuvio_engine.dll").ok_or_else(|| anyhow!("nuvio_engine.dll is missing"))?;
    let engine = Arc::new(Engine::open(&dll, dir)?);
    *slot = Some(engine.clone());
    Ok(engine)
}

async fn subtitle_text(http: &reqwest::Client, url: &str) -> Result<String> {
    if let Ok(b) = std::fs::read(url) {
        return Ok(String::from_utf8_lossy(&b).into_owned());
    }
    Ok(http.get(url).timeout(Duration::from_secs(20)).send().await?.error_for_status()?.text().await?)
}

pub fn preferred(all: Vec<Subtitle>, lang: &str, most: usize) -> Vec<Subtitle> {
    let wanted = language_codes(lang);
    let matches = |x: &Subtitle| language_codes(&x.lang).iter().any(|c| wanted.contains(c));
    if all.iter().any(matches) { all.into_iter().filter(matches).take(most).collect() } else { all.into_iter().take(most).collect() }
}

fn library(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let near = exe.parent()?.join(name);
    #[cfg(debug_assertions)]
    let near = if near.is_file() { near } else { PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/runtime")).join(name) };
    near.is_file().then_some(near)
}

fn renderer_ready() -> bool {
    MPV.with_borrow(|m| RENDERER.with_borrow(|r| matches!((m, r), (Some(m), Some(r)) if Arc::ptr_eq(m, r.mpv()))))
}

pub fn attach(ui: &App) -> Result<()> {
    let weak = ui.as_weak();
    ui.window()
        .set_rendering_notifier(move |state, api| match state {
            RenderingState::BeforeRendering => {
                if RENDERER.with_borrow(Option::is_some) && !(ACTIVE.get() && renderer_ready()) {
                    let old = RENDERER.take().map(|r| r.mpv().clone());
                    std::thread::spawn(move || drop(old));
                }
                let Some(ui) = weak.upgrade().filter(|_| ACTIVE.get()) else { return };
                if RENDERER.with_borrow(Option::is_none)
                    && let (Some(mpv), GraphicsAPI::NativeOpenGL { get_proc_address }) = (MPV.with_borrow(Clone::clone), api)
                {
                    let (weak, queued) = (ui.as_weak(), Arc::new(AtomicBool::new(false)));
                    let redraw = Box::new(move || {
                        if !queued.swap(true, Ordering::AcqRel) {
                            let queued = queued.clone();
                            let _ = weak.upgrade_in_event_loop(move |ui| {
                                queued.store(false, Ordering::Release);
                                ui.window().request_redraw();
                            });
                        }
                    });
                    match Renderer::new(mpv, get_proc_address, redraw) {
                        Ok(r) => {
                            RENDERER.set(Some(r));
                            post(Core::flush_media);
                        }
                        Err(e) => {
                            ACTIVE.set(false);
                            post(move |c| c.ui.set_player_error(e.to_string().into()));
                        }
                    }
                }
                let size = ui.window().size();
                RENDERER.with_borrow(|r| {
                    if let Some(r) = r {
                        r.draw(size.width, size.height);
                    }
                });
            }
            RenderingState::RenderingTeardown => RENDERER.set(None),
            _ => {}
        })
        .map_err(|e| anyhow!("{e}"))
}

pub fn detach() {
    ACTIVE.set(false);
    RENDERER.set(None);
    MPV.set(None);
}

fn time(s: f64) -> String {
    let s = s.max(0.0) as i64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

const UNKNOWN: &str = "~";
const OFF: &str = "";

const TONGUES: &[(&str, &[&str])] = &[
    ("English", &["en", "eng"]),
    ("Slovak", &["sk", "slk", "slo"]),
    ("Czech", &["cs", "ces", "cze"]),
    ("German", &["de", "deu", "ger"]),
    ("French", &["fr", "fra", "fre"]),
    ("Spanish", &["es", "spa"]),
    ("Italian", &["it", "ita"]),
    ("Polish", &["pl", "pol"]),
    ("Portuguese", &["pt", "por", "pob"]),
    ("Russian", &["ru", "rus"]),
    ("Hungarian", &["hu", "hun"]),
    ("Ukrainian", &["uk", "ukr"]),
    ("Dutch", &["nl", "nld", "dut"]),
    ("Japanese", &["ja", "jpn"]),
    ("Korean", &["ko", "kor"]),
    ("Chinese", &["zh", "zho", "chi", "zht"]),
    ("Arabic", &["ar", "ara"]),
    ("Bulgarian", &["bg", "bul"]),
    ("Bosnian", &["bs", "bos"]),
    ("Catalan", &["ca", "cat"]),
    ("Danish", &["da", "dan"]),
    ("Greek", &["el", "ell", "gre"]),
    ("Estonian", &["et", "est"]),
    ("Persian", &["fa", "fas", "per"]),
    ("Finnish", &["fi", "fin"]),
    ("Hebrew", &["he", "heb"]),
    ("Hindi", &["hi", "hin"]),
    ("Croatian", &["hr", "hrv", "scr"]),
    ("Indonesian", &["id", "ind"]),
    ("Icelandic", &["is", "isl", "ice"]),
    ("Lithuanian", &["lt", "lit"]),
    ("Latvian", &["lv", "lav"]),
    ("Macedonian", &["mk", "mkd", "mac"]),
    ("Malay", &["ms", "msa", "may"]),
    ("Norwegian", &["no", "nor", "nob", "nno", "nb", "nn"]),
    ("Romanian", &["ro", "ron", "rum"]),
    ("Slovenian", &["sl", "slv"]),
    ("Albanian", &["sq", "sqi", "alb"]),
    ("Serbian", &["sr", "srp", "scc"]),
    ("Swedish", &["sv", "swe"]),
    ("Tamil", &["ta", "tam"]),
    ("Telugu", &["te", "tel"]),
    ("Thai", &["th", "tha"]),
    ("Tagalog", &["tl", "tgl", "fil"]),
    ("Turkish", &["tr", "tur"]),
    ("Vietnamese", &["vi", "vie"]),
];

pub fn language_codes(code: &str) -> Vec<String> {
    let code = code.trim().to_lowercase();
    let base = code.split(['-', '_']).next().unwrap_or_default();
    match TONGUES.iter().find(|g| g.1.contains(&base)) {
        Some(g) => g.1.iter().map(|s| s.to_string()).collect(),
        None if base.is_empty() => vec![],
        None => vec![base.to_string()],
    }
}

fn language(code: &str) -> (String, String) {
    let Some(key) = language_codes(code).into_iter().next().filter(|c| !["und", "unk", "unknown"].contains(&c.as_str())) else { return (UNKNOWN.into(), "Unknown".into()) };
    let name = TONGUES.iter().find(|t| t.1[0] == key).map_or_else(|| key.to_uppercase(), |t| t.0.into());
    (key, name)
}

impl Core {
    fn session(&mut self) -> Result<&mut Session> {
        if self.player.is_none() {
            let serial = self.start_id.load(Ordering::SeqCst);
            let dll = library("libmpv-2.dll").ok_or_else(|| anyhow!("libmpv-2.dll is missing"))?;
            let mpv = Mpv::open(&dll)?;
            let remote = mpv.spawn(move |s| post(move |c| c.player_update(serial, s)));
            MPV.set(Some(mpv));
            self.player = Some(Session { remote, serial, stream: None, pending: None, snapshot: Snapshot::default(), lines: vec![], heard: 0.0, subtitles: vec![], picked_subtitle: None, tongue: None, media: Media::default(), delay: 0.0, speed: 1.0, audio_delay: 0.0, chapter: None, parts: vec![], skip: None, skipped: vec![], card: 0, ready: None, card_closed: false, listening: Arc::default(), id: 0, saved_at: 0, ended: false });
        }
        Ok(self.player.as_mut().unwrap())
    }

    fn send(&self, cmd: Command) {
        if let Some(p) = &self.player {
            p.remote.send(cmd);
        }
    }

    pub fn play(&mut self, stream: Stream) {
        let player = Some(PathBuf::from(&self.state.outside)).filter(|p| p.is_file());
        self.play_with(stream, player);
    }

    pub fn play_with(&mut self, stream: Stream, player: Option<PathBuf>) {
        let Some(target) = self.target.clone() else { return };
        if player.is_some() && self.ui.get_page() == Page::Player {
            self.back();
            self.target = Some(target.clone());
        }
        let id = self.start_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.outside = player.map(|p| (id, p));
        if let Some((_, p)) = &self.outside {
            self.toast(format!("Opening in {}", outside::name(p)));
            return self.resolve(id, stream);
        }
        self.record_progress();
        match self.session() {
            Ok(s) => {
                s.remote.send(Command::Stop);
                s.id = id;
                s.stream = Some(stream.clone());
                s.pending = None;
                s.snapshot = Snapshot::default();
                s.subtitles.clear();
                s.picked_subtitle = None;
                s.parts.clear();
                s.skip = None;
                s.skipped.clear();
                s.card = 0;
                s.ready = None;
                s.card_closed = false;
                s.ended = false;
            }
            Err(e) => return self.toast(e.to_string()),
        }
        self.set_scene(&target.meta);
        self.ui.set_player_title(target.meta.name.as_str().into());
        self.ui.set_player_episode(target.episode().into());
        self.show_synopsis(&target);
        self.ui.set_player_source(format!("{}  {}", stream.addon, stream.name.replace('\n', " ")).into());
        self.ui.set_player_error("".into());
        self.ui.set_player_loading(true);
        self.ui.set_buffering(false);
        self.ui.set_paused(false);
        self.ui.set_position(0.0);
        self.ui.set_duration(0.0);
        self.ui.set_cached(0.0);
        self.ui.set_clock("".into());
        self.ui.set_controls(true);
        self.ui.set_panel(0);
        self.show_subtitles();
        self.draw_next();
        self.ui.set_has_next(self.following().is_some());
        self.go(Page::Player);
        keep_awake(true);
        ACTIVE.set(true);
        self.time_subtitles(0.0, 1.0);
        self.shift_audio(0.0);
        self.show_chapter(None);
        self.ui.set_skip_part("".into());
        self.ui.set_next_card(false);
        self.ui.set_has_episodes(target.video.is_some());
        self.find_parts(id, &target);
        self.load_subtitles(id, stream.subtitles.clone());
        self.resolve(id, stream);
    }

    fn resolve(&mut self, id: u64, stream: Stream) {
        match stream.source.clone() {
            Source::Torrent { hash, file_idx, trackers } => {
                if let Some(d) = self.debrid_takes(&hash) {
                    let want = self.wanted(hash, trackers, file_idx, stream.filename.clone());
                    self.rt.spawn(async move {
                        let got = d.link(&want).await;
                        post(move |c| match got {
                            Ok(url) => c.load_media(id, url, vec![]),
                            Err(e) => c.playback_failed(id, e.to_string()),
                        });
                    });
                    return;
                }
                if !self.state.allow_torrents {
                    return self.playback_failed(id, "torrents are turned off in Settings".into());
                }
                let (engine, dir, current) = (self.engine.clone(), self.dir.clone(), self.start_id.clone());
                self.rt.spawn_blocking(move || {
                    let engine = match self::engine(&engine, &dir) {
                        Ok(e) => e,
                        Err(e) => return post(move |c| c.playback_failed(id, e.to_string())),
                    };
                    let got = engine.start(&hash, file_idx, stream.filename.as_deref(), &trackers, &|| current.load(Ordering::SeqCst) != id);
                    post(move |c| match got {
                        Ok(url) => c.load_media(id, url, vec![]),
                        Err(e) => c.playback_failed(id, e.to_string()),
                    });
                });
            }
            Source::Usenet { .. } => {
                let Some(request) = self.usenet_request(&stream) else { return };
                let (slot, dir, current) = (self.usenet.clone(), self.dir.clone(), self.start_id.clone());
                self.rt.spawn(async move {
                    let open = async {
                        let mut slot = slot.lock().await;
                        if !slot.as_mut().is_some_and(Usenet::alive) {
                            let exe = library("nuvio-usenet.exe").ok_or_else(|| anyhow!("nuvio-usenet.exe is missing"))?;
                            *slot = Some(tokio::task::block_in_place(|| Usenet::open(&exe, &dir))?);
                        }
                        slot.as_ref().unwrap().start(&request).await
                    };
                    let left = async {
                        while current.load(Ordering::SeqCst) == id {
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    };
                    let got = tokio::select! { got = open => got, _ = left => return };
                    post(move |c| match got {
                        Ok(url) => c.load_media(id, url, vec![]),
                        Err(e) => c.playback_failed(id, e.to_string()),
                    });
                });
            }
            Source::Direct(url) => self.load_media(id, url, stream.headers),
            Source::External(_) => {}
        }
    }

    fn load_media(&mut self, id: u64, url: String, headers: Vec<(String, String)>) {
        let video = self.target.as_ref().map(|t| t.id().to_string()).unwrap_or_default();
        let start_ms = self.state.progress.get(&video).filter(|p| !p.finished() && self.restart.as_ref() != Some(&video)).map_or(0, |p| p.position_ms);
        let (audio, sub) = (language_codes(&self.state.audio_lang).join(","), language_codes(&self.state.sub_lang).join(","));
        if let Some((_, player)) = self.outside.clone().filter(|o| o.0 == id) {
            return self.open_outside(id, player, &url, &headers, start_ms);
        }
        let Some(s) = self.player.as_mut().filter(|s| s.id == id) else { return };
        s.pending = Some(Media { url, headers, start_ms, audio_lang: audio, sub_lang: sub });
        if renderer_ready() {
            self.flush_media();
        } else {
            self.ui.window().request_redraw();
        }
    }

    pub fn set_sub_size(&mut self, size: i64) {
        self.change(|s| s.sub_size = size);
        if let Some(s) = &self.player {
            s.remote.send(Command::SubtitleSize(size));
        }
    }

    pub fn flush_media(&mut self) {
        let (volume, size, tunes) = (self.state.volume, self.state.sub_size, tune::settings(&self.state.tunes));
        self.show_tunes();
        let Some(s) = self.player.as_mut() else { return };
        if let Some(m) = s.pending.take() {
            s.remote.send(Command::Volume(volume));
            s.remote.send(Command::SubtitleSize(size));
            s.media = m.clone();
            s.remote.send(Command::Tune(tunes));
            s.remote.send(Command::Load(m));
        }
        self.place_subtitles();
    }

    pub fn place_subtitles(&self) {
        self.send(Command::SubtitlePosition(if self.ui.get_controls() { 84 } else { 100 }));
    }

    fn playback_failed(&mut self, id: u64, why: String) {
        if self.outside.take_if(|o| o.0 == id).is_some() {
            self.stop_engines();
            return self.toast(format!("This stream didn't play: {why}"));
        }
        if self.player.as_ref().is_some_and(|s| s.id == id) && self.ui.get_page() == Page::Player {
            if self.try_another() {
                return;
            }
            self.ui.set_player_loading(false);
            self.ui.set_player_error(format!("This stream didn't play: {why}").into());
        }
    }

    fn player_update(&mut self, serial: u64, now: Snapshot) {
        if self.ui.get_page() != Page::Player || self.player.as_ref().is_none_or(|s| s.serial != serial) {
            return;
        }
        let Some(s) = self.player.as_mut() else { return };
        let id = s.id;
        let before = std::mem::replace(&mut s.snapshot, now.clone());
        let chapter = s.chapter;
        if let Some(e) = now.error {
            return self.playback_failed(id, e);
        }
        if !now.loaded {
            return;
        }
        if !now.buffering {
            self.ui.set_player_loading(false);
        }
        self.ui.set_buffering(now.buffering);
        self.ui.set_paused(now.paused);
        self.ui.set_position(now.position as f32);
        self.ui.set_duration(now.duration as f32);
        self.ui.set_cached(now.cached_until as f32);
        self.show_clock(now.position, now.duration);
        let at = now.chapters.iter().rposition(|c| c.0 <= now.position + 0.05);
        if at != chapter || before.chapters != now.chapters {
            self.show_chapter(at);
        }
        self.show_skip(now.position, now.duration);
        self.show_card(now.position, now.duration);
        if before.tracks != now.tracks {
            let row = |t: &Track| {
                let named = Some(language(&t.lang)).filter(|l| l.0 != UNKNOWN).map(|l| l.1);
                let label = [t.title.clone(), named.clone().unwrap_or_default(), format!("Track {}", t.id)].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
                let note: Vec<String> = named.filter(|n| *n != label).into_iter().chain([t.detail.clone()]).filter(|s| !s.is_empty()).collect();
                TrackRow { id: t.id as i32, label: label.into(), note: note.join(" · ").into(), selected: t.selected, ..Default::default() }
            };
            self.ui.set_audio(ModelRc::new(VecModel::from(now.tracks.iter().filter(|t| t.kind == "audio" && !t.external).map(row).collect::<Vec<_>>())));
            self.show_subtitles();
        }
        if before.paused != now.paused {
            keep_awake(!now.paused);
            if now.paused {
                self.record_progress();
                self.flush();
            }
        }
        let due = self.player.as_ref().is_some_and(|s| now_ms() - s.saved_at > 10_000);
        if due {
            self.record_progress();
        }
        let first_end = self.player.as_mut().is_some_and(|s| now.ended && !std::mem::replace(&mut s.ended, now.ended));
        if first_end {
            self.record_progress();
            let closed = self.player.as_ref().is_some_and(|s| s.card_closed);
            if self.tired() {
                self.back();
            } else if self.state.autoplay_next && !closed && self.following().is_some() {
                self.next_episode(true);
            }
        }
    }

    fn record_progress(&mut self) {
        let (Some(t), Some(s)) = (self.target.clone(), self.player.as_mut()) else { return };
        if !s.snapshot.loaded || s.snapshot.duration < 1.0 || s.snapshot.position < 1.0 {
            return;
        }
        s.saved_at = now_ms();
        let p = Progress {
            content_id: t.meta.id.clone(),
            kind: t.meta.kind.clone(),
            video_id: t.id().to_string(),
            key: self.state.progress.get(t.id()).map(|p| p.key.clone()).unwrap_or_default(),
            name: t.meta.name.clone(),
            poster: t.meta.poster.clone(),
            background: t.meta.background.clone(),
            season: t.video.as_ref().map(|v| v.season),
            episode: t.video.as_ref().map(|v| v.episode),
            episode_title: t.video.as_ref().map(|v| v.title.clone()),
            position_ms: (s.snapshot.position * 1000.0) as i64,
            duration_ms: (s.snapshot.duration * 1000.0) as i64,
            updated_ms: now_ms(),
        };
        self.restart = None;
        if p.finished() {
            self.mark_watched(&t);
        }
        self.state.queue(Change::Progress(p.clone()));
        self.state.progress.insert(p.video_id.clone(), p);
        self.save();
        if now_ms() - self.flushed_at > 60_000 {
            self.flush();
        }
    }

    pub fn stop_playback(&mut self) {
        if !ACTIVE.get() {
            return;
        }
        self.record_progress();
        self.flush();
        self.start_id.fetch_add(1, Ordering::SeqCst);
        ACTIVE.set(false);
        keep_awake(false);
        MPV.set(None);
        let old = self.player.take();
        std::thread::spawn(move || drop(old));
        self.ui.window().request_redraw();
        self.stop_engines();
        if self.before_pip.is_some() {
            self.toggle_pip();
        }
        self.ui.set_full(false);
        self.ui.set_panel(0);
        self.ui.set_player_error("".into());
    }

    pub fn video_shape(&self) -> f64 {
        self.player.as_ref().map(|s| s.snapshot.shape).filter(|s| *s > 0.2).unwrap_or(16.0 / 9.0)
    }

    pub fn stop_engines(&self) {
        let engine = self.engine.clone();
        self.rt.spawn_blocking(move || {
            let engine = engine.lock().unwrap().clone();
            if let Some(engine) = engine {
                engine.stop();
            }
        });
        let usenet = self.usenet.clone();
        self.rt.spawn(async move { drop(usenet.lock().await.take()) });
    }

    fn draw_next(&mut self) {
        self.next_random = None;
        let Some(t) = &self.target else { return };
        if let Some(now) = t.video.as_ref().filter(|_| self.state.shuffle.contains_key(&t.meta.id)) {
            self.shuffled.insert(now.id.clone());
            let next = self.state.random_episode(&t.meta, Some(&now.id), &mut self.shuffled, now_ms()).cloned();
            self.next_random = Some((now.id.clone(), next));
        }
    }

    fn following(&self) -> Option<Target> {
        let t = self.target.as_ref()?;
        let now = &t.video.as_ref()?.id;
        let next = match &self.next_random {
            Some((id, video)) if id == now => video.clone()?,
            _ => t.meta.next_video(now)?.clone(),
        };
        Some(Target { meta: t.meta.clone(), video: Some(next) })
    }

    fn show_synopsis(&mut self, t: &Target) {
        let full = self.known_meta(&t.meta.kind, &t.meta.id);
        let about = |m: &nuvio::addon::Meta| m.description.clone().filter(|d| !d.trim().is_empty());
        let video = t.video.as_ref().and_then(|v| v.overview.clone().or_else(|| full.as_ref()?.videos.iter().find(|x| x.id == v.id)?.overview.clone()));
        let text = video.filter(|d| !d.trim().is_empty()).or_else(|| about(&t.meta)).or_else(|| full.as_deref().and_then(about));
        self.ui.set_player_synopsis(text.unwrap_or_default().trim().into());
    }

    pub fn next_episode(&mut self, alone: bool) {
        self.in_a_row = if alone { self.in_a_row + 1 } else { 0 };
        let ready = self.player.as_mut().and_then(|s| s.ready.take());
        if let Some(next) = self.following() {
            self.switch_to(next, ready);
        }
    }

    pub fn switch_episode(&mut self, id: &str) {
        self.in_a_row = 0;
        let Some(t) = self.target.clone().filter(|t| t.id() != id) else { return self.ui.set_panel(0) };
        if let Some(v) = t.meta.videos.iter().find(|v| v.id == id).cloned() {
            self.switch_to(Target { meta: t.meta, video: Some(v) }, None);
        }
    }

    pub fn show_player_episodes(&mut self) {
        let Some(t) = self.target.clone() else { return };
        let Some(now) = &t.video else { return };
        let seasons = seasons_of(&t.meta);
        self.ui.set_player_seasons(ModelRc::new(VecModel::from(seasons.iter().map(|s| season_name(*s).into()).collect::<Vec<slint::SharedString>>())));
        self.ui.set_playing_episode(now.id.as_str().into());
        self.pick_player_season(seasons.iter().position(|s| *s == now.season).unwrap_or(0));
    }

    pub fn pick_player_season(&mut self, i: usize) {
        let Some(t) = self.target.clone() else { return };
        let Some(season) = seasons_of(&t.meta).get(i).copied() else { return };
        let videos: Vec<_> = t.meta.videos.iter().filter(|v| v.season == season).collect();
        self.player_gen = self.next_gen();
        self.player_episodes.set_vec(self.episode_rows(&videos, &t.meta));
        self.ui.set_player_season(i as i32);
        self.ui.set_player_episode_start(videos.iter().position(|v| v.id == t.id()).unwrap_or(0) as i32);
        for (n, v) in videos.iter().enumerate().take(80) {
            self.first_image([&v.thumbnail, &t.meta.background].into_iter().flatten().cloned().collect(), (300, 170), Slot::PlayerEpisode(self.player_gen, n));
        }
    }

    fn tired(&self) -> bool {
        self.state.ask_watching && self.state.autoplay_next && self.in_a_row >= 3
    }

    pub fn close_next(&mut self) {
        if let Some(s) = self.player.as_mut() {
            s.card = 0;
            s.card_closed = true;
        }
        self.in_a_row = 0;
        self.ui.set_next_card(false);
    }

    fn show_card(&mut self, at: f64, duration: f64) {
        let (more, tired) = (self.ui.get_has_next(), self.tired());
        let Some(s) = self.player.as_mut() else { return };
        let from = tune::next_card_from(&tune::parts(&s.snapshot.chapters, &s.parts, duration), duration);
        if at < from {
            s.card_closed = false;
        }
        if !more || duration < 60.0 || at < from || s.card_closed {
            if s.card != 0 {
                s.card = 0;
                self.ui.set_next_card(false);
            }
            return;
        }
        if s.card != 0 {
            return;
        }
        let (id, previous) = (s.id, s.stream.clone());
        let Some(next) = self.following() else { return };
        let card = self.next_gen();
        self.player.as_mut().unwrap().card = card;
        self.ui.set_next_up(Episode { title: next.episode().into(), label: if tired { "Are you still watching?" } else { "Next episode" }.into(), ..Default::default() });
        let video = next.video.as_ref().and_then(|v| v.thumbnail.clone());
        self.first_image([video, next.meta.background.clone()].into_iter().flatten().collect(), (300, 170), Slot::NextUp(id));
        self.ui.set_next_note("".into());
        self.ui.set_asking(tired);
        self.ui.set_next_card(true);
        if tired {
            self.send(Command::Pause(true));
            self.count_down(card, "Stopping in {}".into(), 60, Core::back);
            return;
        }
        if !self.state.autoplay_next {
            return;
        }
        if self.downloaded(&next).is_some() {
            self.count_down(card, "Playing in {}s".into(), 3, |c| c.next_episode(true));
        } else if let Some(previous) = previous {
            self.ui.set_next_note("Finding source".into());
            self.find_same(&next, previous, move |c, found| {
                let Some(s) = c.player.as_mut().filter(|s| s.card == card) else { return };
                let name = found.as_ref().map(|f| f.name.lines().next().unwrap_or_default().to_string());
                s.ready = found;
                match name {
                    Some(name) => c.count_down(card, format!("Playing via {name} in {{}}s"), 3, |c| c.next_episode(true)),
                    None => c.ui.set_next_note("Press Play to pick a source".into()),
                }
            });
        }
    }

    fn count_down(&self, card: u64, text: String, from: u32, then: fn(&mut Core)) {
        self.rt.spawn(async move {
            for left in (0..=from).rev() {
                let text = text.replace("{}", &left.to_string());
                post(move |c| {
                    if c.player.as_ref().is_none_or(|s| s.card != card) {
                        return;
                    }
                    if left == 0 {
                        then(c);
                    } else {
                        c.ui.set_next_note(text.into());
                    }
                });
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
    }

    fn switch_to(&mut self, next: Target, ready: Option<Stream>) {
        let Some(previous) = self.player.as_ref().and_then(|s| s.stream.clone()) else { return };
        self.stop_picking();
        self.record_progress();
        let id = self.start_id.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(s) = self.player.as_mut() {
            s.id = id;
            s.card = 0;
            s.card_closed = true;
            s.snapshot = Snapshot::default();
            s.remote.send(Command::Stop);
        }
        self.ui.set_next_card(false);
        self.ui.set_panel(0);
        self.ui.set_player_episode(next.episode().into());
        self.show_synopsis(&next);
        self.ui.set_player_loading(true);
        if let Some(id) = self.downloaded(&next) {
            return self.play_download(id);
        }
        if let Some(stream) = ready {
            self.target = Some(next);
            return self.play(stream);
        }
        self.find_same(&next.clone(), previous, move |c, found| {
            if c.start_id.load(Ordering::SeqCst) != id {
                return;
            }
            match found {
                Some(s) => {
                    c.target = Some(next);
                    c.play(s);
                }
                None => {
                    c.back();
                    if c.ui.get_page() == Page::Streams {
                        c.back();
                    }
                    c.open_streams(next, false);
                }
            }
        });
    }

    pub fn toggle_pause(&mut self) {
        if self.ui.get_asking() {
            self.close_next();
        }
        self.send(Command::Pause(!self.ui.get_paused()));
    }

    pub fn seek(&mut self, to: f64) {
        if let Some(s) = self.player.as_mut() {
            s.ended = false;
            let end = if s.snapshot.duration > 0.0 { s.snapshot.duration } else { f64::MAX };
            let to = to.clamp(0.0, end);
            s.remote.send(Command::Seek(to));
            s.snapshot.position = to;
            self.ui.set_position(to as f32);
            let duration = s.snapshot.duration;
            self.show_clock(to, duration);
        }
    }

    pub fn skip(&mut self, by: f64) {
        let at = self.player.as_ref().map_or(0.0, |s| s.snapshot.position);
        self.seek(at + by);
    }

    pub fn set_volume(&mut self, v: f64) {
        self.state.volume = v.clamp(0.0, 200.0);
        self.ui.set_volume(self.state.volume as f32);
        self.send(Command::Volume(self.state.volume));
    }

    pub fn pick_audio(&mut self, id: i64) {
        self.send(Command::Audio(id));
    }

    pub fn pick_sub(&mut self, id: i64) {
        if id < -1 {
            return self.pick_addon_sub((-2 - id) as usize);
        }
        self.send(Command::Subtitle((id >= 0).then_some(id)));
        if let Some(s) = self.player.as_mut() {
            s.picked_subtitle = None;
        }
        self.time_subtitles(0.0, 1.0);
        self.show_subtitles();
    }

    fn pick_addon_sub(&mut self, i: usize) {
        let Some(s) = self.player.as_mut() else { return };
        let Some(sub) = s.subtitles.get(i).cloned() else { return };
        s.picked_subtitle = Some(i);
        s.remote.send(Command::AddSubtitle(sub.url, sub.lang));
        let direct = matches!(s.stream.as_ref().map(|s| &s.source), Some(Source::Direct(_)));
        self.time_subtitles(0.0, 1.0);
        self.show_subtitles();
        if direct && !self.state.no_sub_sync {
            self.sync_subtitles(false);
        }
    }

    pub fn shift_audio(&mut self, by: f64) {
        let Some(s) = self.player.as_mut() else { return };
        s.audio_delay = if by == 0.0 { 0.0 } else { (s.audio_delay + by).clamp(-60.0, 60.0) };
        s.remote.send(Command::AudioDelay(s.audio_delay));
        self.ui.set_audio_delay(format!("{:+.1} s", s.audio_delay).into());
    }

    fn show_clock(&self, at: f64, duration: f64) {
        let right = if self.state.time_left { format!("-{}", time(duration - at)) } else { time(duration) };
        self.ui.set_clock(format!("{} / {right}", time(at)).into());
    }

    pub fn flip_clock(&mut self) {
        self.change(|s| s.time_left = !s.time_left);
        if let Some(s) = &self.player {
            self.show_clock(s.snapshot.position, s.snapshot.duration);
        }
    }

    fn show_chapter(&mut self, at: Option<usize>) {
        let Some(s) = self.player.as_mut() else { return };
        s.chapter = at;
        let all = &s.snapshot.chapters;
        let rows: Vec<TrackRow> = all.iter().enumerate().map(|(i, c)| TrackRow { id: i as i32, label: format!("{}  {}", time(c.0), c.1).into(), selected: at == Some(i), ..Default::default() }).collect();
        self.ui.set_chapters(ModelRc::new(VecModel::from(rows)));
    }

    pub fn set_auto_skip(&mut self, part: &str, on: bool) {
        self.change(|s| {
            s.auto_skip.retain(|p| p != part);
            if on {
                s.auto_skip.push(part.into());
            }
        });
    }

    fn show_skip(&mut self, at: f64, duration: f64) {
        let more = self.ui.get_has_next();
        let Some(s) = self.player.as_mut() else { return };
        let skip = tune::part_at(&tune::parts(&s.snapshot.chapters, &s.parts, duration), at);
        if let Some(p) = &skip {
            let part = p.label.trim_start_matches("Skip ");
            let on = self.state.auto_skip.iter().any(|a| a == part) && !s.snapshot.paused && !(more && part == "outro");
            if on && !s.skipped.contains(&p.from) {
                s.skipped.push(p.from);
                s.remote.send(Command::Seek(p.to));
                let done = format!("{}{} skipped to {}", part[..1].to_uppercase(), &part[1..], time(p.to));
                return self.toast(done);
            }
        }
        if skip != s.skip {
            self.ui.set_skip_part(skip.as_ref().map_or("", |p| p.label).into());
            s.skip = skip;
        }
    }

    fn find_parts(&self, id: u64, target: &Target) {
        if self.state.no_skip_lookup {
            return;
        }
        let (known, http) = (target.meta.id.starts_with("tt"), self.http.clone());
        let mut query = vec![("imdb_id", target.meta.id.clone())];
        match &target.video {
            Some(v) => query.extend([("season", v.season.to_string()), ("episode", v.episode.to_string())]),
            None => query.push(("is_movie", "true".into())),
        }
        let drawn = target.meta.genres.iter().any(|g| g == "Animation" || g == "Anime");
        let first = target.video.as_ref().filter(|v| known && drawn && v.season == 1);
        let anime = anime::episode(target.id()).or(first.map(|v| ("imdb_id", target.meta.id.clone(), v.episode as i64)));
        self.rt.spawn(async move {
            let mut parts = vec![];
            if known {
                let request = http.get("https://api.introdb.app/segments").query(&query).timeout(Duration::from_secs(10));
                let got = async { request.send().await?.error_for_status()?.json::<serde_json::Value>().await }.await;
                parts = got.map(|v| tune::known_parts(&v)).unwrap_or_default();
            }
            if let Some((source, show, number)) = anime.filter(|_| parts.is_empty()) {
                parts = anime::look_up(&http, source, &show, number).await.unwrap_or_default();
            }
            post(move |c| {
                if let Some(s) = c.player.as_mut().filter(|s| s.id == id) {
                    s.parts = parts;
                }
            });
        });
    }

    pub fn pick_chapter(&mut self, i: usize) {
        if let Some(to) = self.player.as_ref().and_then(|s| s.snapshot.chapters.get(i)).map(|c| c.0) {
            self.seek(to);
        }
    }

    pub fn skip_part(&mut self) {
        if let Some(p) = self.player.as_ref().and_then(|s| s.skip.clone()) {
            self.seek(p.to);
        }
    }

    pub fn show_tunes(&self) {
        let rows: Vec<TuneRow> = TUNES
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let names: Vec<slint::SharedString> = t.options.iter().map(|o| o.0.into()).collect();
                let colors: Vec<slint::Color> = t.options.iter().filter_map(|o| u32::from_str_radix(o.1.first()?.1.strip_prefix('#').filter(|c| c.len() == 6)?, 16).ok()).map(|c| slint::Color::from_argb_encoded(0xff00_0000 | c)).collect();
                TuneRow { id: i as i32, colors: ModelRc::new(VecModel::from(colors)), panel: t.panel, title: t.title.into(), options: ModelRc::new(VecModel::from(names)), picked: tune::chosen(t, &self.state.tunes) as i32 }
            })
            .collect();
        self.ui.set_tunes(ModelRc::new(VecModel::from(rows)));
    }

    pub fn pick_tune(&mut self, row: usize, option: usize) {
        let Some(t) = TUNES.get(row) else { return };
        self.change(|s| {
            s.tunes.insert(t.key.into(), option);
        });
        self.send(Command::Tune(tune::settings(&self.state.tunes)));
        self.show_tunes();
    }

    fn time_subtitles(&mut self, delay: f64, speed: f64) {
        let Some(s) = self.player.as_mut() else { return };
        s.listening.store(false, Ordering::SeqCst);
        (s.delay, s.speed) = (delay, speed);
        s.remote.send(Command::SubtitleTiming(delay, speed));
        self.ui.set_syncing(false);
        self.ui.set_sub_delay(format!("{delay:+.1} s").into());
    }

    pub fn shift_subtitles(&mut self, by: f64) {
        let Some(s) = self.player.as_ref() else { return };
        let (delay, speed) = if by == 0.0 { (0.0, 1.0) } else { ((s.delay + by).clamp(-7200.0, 7200.0), s.speed) };
        self.time_subtitles(delay, speed);
    }

    pub fn sync_subtitles(&mut self, asked: bool) {
        let Some(dll) = library("libmpv-2.dll") else { return };
        let Some(s) = self.player.as_mut() else { return };
        let Some(sub) = s.picked_subtitle.and_then(|i| s.subtitles.get(i).cloned()) else { return };
        let (duration, size) = (s.snapshot.duration, s.snapshot.size);
        let room = if size > 0.0 { 50e6 / (size / duration) } else { 20.0 };
        if duration < 60.0 || (!asked && room < 12.0) {
            return;
        }
        let length = room.clamp(12.0, 45.0);
        let track = s.snapshot.tracks.iter().find(|t| t.kind == "audio" && t.selected).map(|t| t.id);
        s.listening.store(false, Ordering::SeqCst);
        s.listening = Arc::new(AtomicBool::new(true));
        let (on, media, http, file) = (s.listening.clone(), s.media.clone(), self.http.clone(), self.dir.join("listen.wav"));
        self.ui.set_syncing(true);
        self.rt.spawn(async move {
            let text = subtitle_text(&http, &sub.url).await;
            let heard = on.clone();
            let work = move || -> Result<Option<Fit>> {
                let cues = subsync::cues(&text?);
                let stop = || !heard.load(Ordering::SeqCst);
                let spots = subsync::spots(&cues, duration, 5, length).into_iter().map(|at| subsync::listen(&dll, &media, track, at, length, &file, &stop)).collect::<Result<Vec<_>>>()?;
                Ok(subsync::align(&cues, &spots).filter(Fit::sure))
            };
            let fit = tokio::task::spawn_blocking(work).await.ok().and_then(Result::ok).flatten();
            post(move |c| {
                if on.load(Ordering::SeqCst) {
                    c.subtitles_synced(fit, asked);
                }
            });
        });
    }

    pub fn list_lines(&mut self) {
        let Some(s) = self.player.as_mut() else { return };
        let Some(sub) = s.picked_subtitle.and_then(|i| s.subtitles.get(i).cloned()) else { return };
        s.heard = s.snapshot.position;
        s.lines.clear();
        self.ui.set_lines(ModelRc::default());
        self.ui.set_panel(6);
        let (id, http) = (s.id, self.http.clone());
        self.rt.spawn(async move {
            let lines = subtitle_text(&http, &sub.url).await.map(|t| subsync::lines(&t)).unwrap_or_default();
            post(move |c| c.show_lines(id, lines));
        });
    }

    fn show_lines(&mut self, id: u64, lines: Vec<(f64, String)>) {
        let Some(s) = self.player.as_mut().filter(|s| s.id == id) else { return };
        if lines.is_empty() {
            self.ui.set_panel(1);
            return self.toast("Couldn't read the lines of these subtitles");
        }
        let far = |at: f64| (at * s.speed + s.delay - s.heard).abs();
        let near = (0..lines.len()).min_by(|a, b| far(lines[*a].0).total_cmp(&far(lines[*b].0))).unwrap_or(0);
        let from = near.saturating_sub(40);
        let shown = &lines[from..lines.len().min(near + 41)];
        s.lines = shown.iter().map(|l| l.0).collect();
        let rows: Vec<TrackRow> = shown.iter().enumerate().map(|(i, l)| TrackRow { id: i as i32, label: format!("{}  {}", time(l.0), l.1).into(), selected: from + i == near, ..Default::default() }).collect();
        self.ui.set_near_line((near - from) as i32);
        self.ui.set_lines(ModelRc::new(VecModel::from(rows)));
    }

    pub fn pick_line(&mut self, i: usize) {
        let Some(s) = self.player.as_ref() else { return };
        let Some(at) = s.lines.get(i) else { return };
        let (delay, speed) = (s.heard - at * s.speed, s.speed);
        self.time_subtitles(delay, speed);
        self.ui.set_panel(0);
        self.toast(format!("Subtitles synced ({delay:+.1} s)"));
    }

    fn subtitles_synced(&mut self, fit: Option<Fit>, asked: bool) {
        self.ui.set_syncing(false);
        match fit {
            Some(f) if f.speed != 1.0 || f.delay.abs() >= 0.2 => {
                self.time_subtitles(f.delay, f.speed);
                self.toast(format!("Subtitles synced ({:+.1} s)", f.delay));
            }
            Some(_) if asked => self.toast("These subtitles are already in sync"),
            None if asked => self.toast("Couldn't match these subtitles to the audio"),
            _ => {}
        }
    }

    pub fn set_addon_subtitles(&mut self, id: u64, all: Vec<Subtitle>) {
        let Some(s) = self.player.as_mut().filter(|s| s.id == id) else { return };
        let mut seen = HashSet::new();
        s.subtitles = all.into_iter().filter(|x| seen.insert(x.url.clone())).collect();
        self.show_subtitles();
    }

    pub fn open_subtitles(&mut self) {
        if let Some(s) = self.player.as_mut() {
            s.tongue = None;
        }
        self.show_subtitles();
    }

    pub fn pick_tongue(&mut self, i: usize) {
        let Some(key) = self.tongues().get(i).cloned() else { return };
        let off = key == OFF;
        if let Some(s) = self.player.as_mut() {
            s.tongue = Some(key);
        }
        if off { self.pick_sub(-1) } else { self.show_subtitles() }
    }

    fn subtitle_rows(&self) -> Vec<(String, TrackRow)> {
        let Some(s) = self.player.as_ref() else { return vec![] };
        let own = s.snapshot.tracks.iter().filter(|t| t.kind == "sub" && !t.external).map(|t| {
            let (key, name) = language(&t.lang);
            let label = if t.title.is_empty() { name } else { t.title.clone() };
            (key, TrackRow { id: t.id as i32, label: label.into(), note: t.detail.as_str().into(), chip: "Built-in".into(), selected: t.selected && s.picked_subtitle.is_none() })
        });
        let mut seen: HashMap<String, usize> = HashMap::new();
        let added = s.subtitles.iter().enumerate().map(|(i, x)| {
            let (key, name) = language(&x.lang);
            let n = seen.entry(key.clone()).or_default();
            *n += 1;
            let label = if *n == 1 { name } else { format!("{name} {n}") };
            let chip = if x.addon.is_empty() { "Addon" } else { &x.addon };
            (key, TrackRow { id: -2 - i as i32, label: label.into(), chip: chip.into(), selected: s.picked_subtitle == Some(i), ..Default::default() })
        });
        own.chain(added.collect::<Vec<_>>()).collect()
    }

    fn tongues(&self) -> Vec<String> {
        let wanted = language_codes(&self.state.sub_lang);
        let keys: BTreeSet<(bool, String)> = self.subtitle_rows().into_iter().map(|r| (!wanted.contains(&r.0), r.0)).collect();
        [OFF.to_string()].into_iter().chain(keys.into_iter().map(|k| k.1)).collect()
    }

    fn show_subtitles(&mut self) {
        let Some(s) = self.player.as_ref() else { return };
        let (rows, keys) = (self.subtitle_rows(), self.tongues());
        let open = s.tongue.clone().filter(|k| keys.contains(k)).or_else(|| rows.iter().find(|r| r.1.selected).map(|r| r.0.clone())).unwrap_or_default();
        let tongues: Vec<TrackRow> = keys.iter().enumerate().map(|(i, k)| {
            let count = rows.iter().filter(|r| r.0 == *k).count();
            let label = match k.as_str() { OFF => "Off".into(), UNKNOWN => "Unknown".into(), k => language(k).1 };
            TrackRow { id: i as i32, label: label.into(), chip: if count > 0 { count.to_string().into() } else { "".into() }, selected: *k == open, ..Default::default() }
        }).collect();
        let shown: Vec<TrackRow> = rows.into_iter().filter(|r| r.0 == open).map(|r| r.1).collect();
        self.ui.set_addon_picked(s.picked_subtitle.is_some());
        self.ui.set_sub_picked(shown.iter().any(|r| r.selected));
        self.ui.set_tongues(ModelRc::new(VecModel::from(tongues)));
        self.ui.set_subs(ModelRc::new(VecModel::from(shown)));
    }
}
