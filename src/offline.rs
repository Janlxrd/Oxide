use crate::core::{Action, Choice, Core, Slot, Target, now_ms, picture, post, seen};
use crate::{DownloadRow, Menu, Page, playback};
use nuvio::downloads::{self, Download, Status, size};
use nuvio::images::Pixels;
use nuvio::outside;
use nuvio::stream::{Source, Stream, Subtitle};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;
use tokio::task::JoinHandle;

#[derive(Default)]
pub struct Offline {
    pub show: Option<String>,
    rows: Rc<VecModel<DownloadRow>>,
    jobs: HashMap<i64, Job>,
    torrents: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    deleting: Option<i64>,
    unseen: bool,
}

struct Job {
    handle: JoinHandle<()>,
    started: bool,
    last: Option<(Instant, u64)>,
    speed: f64,
}

fn plural(n: usize) -> String {
    format!("{n} episode{}", if n == 1 { "" } else { "s" })
}

fn join(parts: &[String]) -> String {
    parts.iter().filter(|p| !p.is_empty()).map(String::as_str).collect::<Vec<_>>().join(" • ")
}

impl Core {
    fn download(&mut self, id: i64) -> Option<&mut Download> {
        self.state.downloads.iter_mut().find(|d| d.id == id)
    }

    pub fn recover_downloads(&mut self) {
        downloads::recover(&mut self.state.downloads, &self.dir);
        self.show_download_light();
    }

    pub fn downloaded(&self, t: &Target) -> Option<i64> {
        self.state.downloads.iter().find(|d| d.status == Status::Done && d.is_for(&t.meta, t.video.as_ref()) && d.path(&self.dir).is_file()).map(|d| d.id)
    }

    pub fn stream_menu(&mut self, index: usize) {
        let Some(s) = self.shown_streams.get(index).cloned() else { return };
        let mut choices: Vec<Choice> = vec![("play", "Play".into(), Action::Play(index))];
        if matches!(s.source, Source::Direct(_) | Source::Torrent { .. }) {
            choices.push(("download", "Download file".into(), Action::Download(s.clone())));
        }
        if !matches!(s.source, Source::External(_)) {
            if !self.state.outside.is_empty() {
                choices.push(("play", "Play in Oxide".into(), Action::PlayIn(s.clone(), None)));
            } else if let Some(p) = self.other_player() {
                choices.push(("play", format!("Play in {}", outside::name(&p)), Action::PlayIn(s.clone(), Some(p))));
            }
        }
        self.ui.global::<Menu>().set_watched(false);
        self.ui.global::<Menu>().set_saved(false);
        self.open_menu(&s.name.replace('\n', " "), &s.addon, vec![], false, choices);
    }

    pub fn start_download(&mut self, stream: Stream) {
        let Some(t) = self.listed.clone() else { return };
        match &stream.source {
            Source::Direct(url) if downloads::supported(url) => {}
            Source::Direct(_) => return self.toast("Unsupported stream format for downloads"),
            Source::Torrent { .. } if self.state.allow_torrents => {}
            Source::Torrent { .. } => return self.toast("Turn on torrents in Settings to download this"),
            _ => return self.toast("No direct stream link available"),
        }
        let old: Vec<i64> = self.state.downloads.iter().filter(|d| d.is_for(&t.meta, t.video.as_ref())).map(|d| d.id).collect();
        self.toast(if old.is_empty() { "Download started" } else { "Replaced previous download" });
        for id in old {
            self.remove_download(id);
        }
        let id = now_ms();
        self.state.downloads.push(Download::new(id, &t.meta, t.video.as_ref(), stream));
        self.begin(id);
        self.save();
        self.show_downloads();
    }

    fn begin(&mut self, id: i64) {
        let Some(d) = self.download(id) else { return };
        (d.status, d.error) = (Status::Downloading, String::new());
        let d = d.clone();
        let target = Target { meta: d.meta.clone(), video: d.video.clone() };
        let old = self.offline.jobs.remove(&id).map(|j| j.handle);
        let turn = if let Source::Torrent { hash, .. } = &d.stream.source { Some(self.offline.torrents.entry(hash.clone()).or_default().clone()) } else { None };
        let (engine, dir, client, sources, lang) = (self.engine.clone(), self.dir.clone(), self.client.clone(), self.subtitle_sources(&target), self.state.sub_lang.clone());
        let handle = self.rt.spawn(async move {
            if let Some(old) = old {
                let _ = old.await;
            }
            let torrent = turn.is_some();
            let _turn = match turn {
                Some(t) => Some(t.lock_owned().await),
                None => None,
            };
            post(move |c| {
                if let Some(j) = c.offline.jobs.get_mut(&id) {
                    j.started = true;
                }
                c.refresh_downloads();
            });
            let path = d.path(&dir);
            let got: anyhow::Result<Vec<Subtitle>> = async {
                let engine = if torrent {
                    let dir = dir.clone();
                    Some(tokio::task::spawn_blocking(move || playback::engine(&engine, &dir)).await??)
                } else {
                    None
                };
                let http = downloads::client()?;
                downloads::run(&http, engine.as_ref(), &d.stream, &path, d.total, &|bytes, total| post(move |c| c.download_progress(id, bytes, total))).await?;
                let jobs = sources.iter().map(|m| client.subtitles(m, &target.meta.kind, target.id()));
                let mut subs = d.stream.subtitles.clone();
                subs.extend(futures_util::future::join_all(jobs).await.into_iter().flatten().flatten());
                Ok(downloads::save_subtitles(&http, &path, playback::preferred(subs, &lang, 10)).await)
            }
            .await;
            post(move |c| c.download_ended(id, got));
        });
        self.offline.jobs.insert(id, Job { handle, started: false, last: None, speed: 0.0 });
    }

    fn download_progress(&mut self, id: i64, bytes: u64, total: Option<u64>) {
        let Some(d) = self.download(id).filter(|d| d.status == Status::Downloading) else { return };
        d.bytes = bytes;
        let new_total = std::mem::replace(&mut d.total, total) != total;
        if let Some(j) = self.offline.jobs.get_mut(&id) {
            if let Some((at, before)) = j.last.filter(|l| bytes >= l.1 && l.0.elapsed().as_millis() > 200) {
                let now = (bytes - before) as f64 / at.elapsed().as_secs_f64();
                j.speed = if j.speed > 0.0 { (j.speed + now) / 2.0 } else { now };
            }
            j.last = Some((Instant::now(), bytes));
        }
        if new_total {
            self.save();
        }
        self.refresh_downloads();
    }

    fn download_ended(&mut self, id: i64, got: anyhow::Result<Vec<Subtitle>>) {
        let dir = self.dir.clone();
        let Some(d) = self.download(id) else { return };
        match got {
            Ok(subs) => {
                d.status = Status::Done;
                d.bytes = std::fs::metadata(d.path(&dir)).map_or(d.bytes, |m| m.len());
                d.subtitles = subs;
                let name = d.meta.name.clone();
                self.offline.unseen = self.ui.get_page() != Page::Downloads;
                if self.ui.get_page() != Page::Player {
                    self.toast(format!("{name} is downloaded"));
                }
            }
            Err(e) if d.status == Status::Downloading => {
                d.status = Status::Failed;
                d.error = e.to_string();
            }
            Err(_) => return,
        }
        self.offline.jobs.remove(&id);
        self.save();
        self.refresh_downloads();
    }

    fn pause_download(&mut self, id: i64) {
        if let Some(j) = self.offline.jobs.get(&id) {
            j.handle.abort();
        }
        if let Some(d) = self.download(id) {
            d.status = Status::Paused;
        }
    }

    pub fn pause_downloads(&mut self) {
        for id in self.with_status(Status::Downloading) {
            self.pause_download(id);
        }
    }

    fn with_status(&self, status: Status) -> Vec<i64> {
        self.state.downloads.iter().filter(|d| d.status == status).map(|d| d.id).collect()
    }

    pub fn toggle_download(&mut self, id: i64) {
        match self.download(id).map(|d| d.status) {
            Some(Status::Downloading) => self.pause_download(id),
            Some(Status::Paused | Status::Failed) => self.begin(id),
            _ => return,
        }
        self.save();
        self.refresh_downloads();
    }

    pub fn pause_or_resume_all(&mut self) {
        if self.with_status(Status::Downloading).is_empty() {
            for id in self.with_status(Status::Paused) {
                self.begin(id);
            }
        } else {
            self.pause_downloads();
        }
        self.save();
        self.refresh_downloads();
    }

    fn remove_download(&mut self, id: i64) {
        let Some(at) = self.state.downloads.iter().position(|d| d.id == id) else { return };
        let (d, dir) = (self.state.downloads.remove(at), self.dir.clone());
        let old = self.offline.jobs.remove(&id).map(|j| j.handle);
        self.rt.spawn(async move {
            if let Some(old) = old {
                old.abort();
                let _ = old.await;
            }
            d.remove_files(&dir);
        });
    }

    pub fn ask_delete(&mut self, id: i64) {
        let Some(d) = self.download(id) else { return };
        let name = d.video.as_ref().map_or(d.meta.name.clone(), |v| format!("{} S{} E{}", d.meta.name, v.season, v.episode));
        let frees = format!("This frees {} on this device.", size(d.bytes));
        self.offline.deleting = Some(id);
        self.ui.set_delete_note(frees.into());
        self.ui.set_delete_title(format!("Delete {name}?").into());
    }

    pub fn answer_delete(&mut self, yes: bool) {
        self.ui.set_delete_title("".into());
        if let Some(id) = self.offline.deleting.take().filter(|_| yes) {
            self.remove_download(id);
            self.save();
            self.show_downloads();
        }
    }

    pub fn play_download(&mut self, id: i64) {
        let dir = self.dir.clone();
        let Some(d) = self.download(id).cloned() else { return };
        self.stop_picking();
        let path = d.path(&dir);
        if !path.is_file() {
            self.toast("This file was deleted from the downloads folder");
            self.remove_download(id);
            self.save();
            return self.show_downloads();
        }
        let meta = self.known_meta(&d.meta.kind, &d.meta.id).map_or(d.meta, |m| (*m).clone());
        let video = d.video.map(|v| meta.videos.iter().find(|x| x.id == v.id).cloned().unwrap_or(v));
        self.target = Some(Target { meta, video });
        self.play(Stream { source: Source::Direct(path.to_string_lossy().into_owned()), headers: vec![], subtitles: d.subtitles, ..d.stream });
    }

    pub fn open_downloads(&mut self) {
        self.offline.show = None;
        self.offline.unseen = false;
        self.ui.set_downloads(ModelRc::from(self.offline.rows.clone()));
        self.go(Page::Downloads);
        self.show_downloads();
    }

    pub fn open_folder(&mut self) {
        let dir = downloads::folder(&self.dir);
        if std::fs::create_dir_all(&dir).is_err() || std::process::Command::new("explorer").arg(&dir).spawn().is_err() {
            self.toast("Couldn't open downloads folder");
        }
    }

    pub fn pick_download(&mut self, id: &str) {
        match id.parse() {
            Ok(id) => self.play_download(id),
            Err(_) => {
                self.offline.show = id.strip_prefix("show:").map(Into::into);
                self.show_downloads();
            }
        }
    }

    pub fn download_button(&mut self, id: &str) {
        match id.parse() {
            Ok(id) => self.toggle_download(id),
            Err(_) => self.pick_download(id),
        }
    }

    pub fn download_menu(&mut self, id: &str) {
        let Some(d) = id.parse().ok().and_then(|id| self.download(id)).cloned() else { return };
        let (done, watched) = self.watched_part(&d);
        let first = match d.status {
            Status::Done => ("play", if watched > 0.0 && !done { "Resume" } else { "Play" }.into(), Action::PlayDownload(d.id)),
            Status::Downloading => ("pause", "Pause".into(), Action::ToggleDownload(d.id)),
            Status::Paused => ("download", "Resume".into(), Action::ToggleDownload(d.id)),
            Status::Failed => ("refresh", "Retry".into(), Action::ToggleDownload(d.id)),
        };
        let menu = self.ui.global::<Menu>();
        menu.set_watched(done);
        menu.set_saved(false);
        let episode = d.video.as_ref().map(|v| format!("S{} E{}", v.season, v.episode)).unwrap_or_default();
        let note = join(&[episode, if d.bytes > 0 { size(d.bytes) } else { String::new() }, d.stream.addon.clone()]);
        let choices = vec![first, ("info", "Go to details".into(), Action::Open(d.meta.clone())), ("delete", "Delete".into(), Action::DeleteDownload(d.id))];
        self.open_menu(&d.meta.name, &note, vec![], self.is_wide(&d), choices);
    }

    fn is_wide(&self, d: &Download) -> bool {
        d.video.is_some() && (d.status != Status::Done || self.offline.show.is_some())
    }

    fn watched_part(&self, d: &Download) -> (bool, f32) {
        match &d.video {
            Some(v) => self.episode_state(&d.meta.id, v),
            None => (seen(&d.meta.id, &self.state), self.state.progress.get(&d.meta.id).filter(|p| !p.finished()).map_or(0.0, |p| p.fraction())),
        }
    }

    fn row(&self, d: &Download) -> DownloadRow {
        let inside = self.offline.show.is_some();
        let total = d.total.filter(|t| *t > 0);
        let part = total.map_or(0.0, |t| d.bytes as f64 / t as f64);
        let moved = total.map_or(size(d.bytes), |t| format!("{} / {}", size(d.bytes), size(t)));
        let percent = total.map_or(String::new(), |_| format!("{}%", (part * 100.0) as i64));
        let job = self.offline.jobs.get(&d.id);
        let torrent = matches!(d.stream.source, Source::Torrent { .. });
        let note = match d.status {
            Status::Done => {
                let (done, part) = self.watched_part(d);
                let watched = if done { "Watched".into() } else if part > 0.0 { format!("{}% watched", (part * 100.0) as i64) } else { String::new() };
                join(&[size(d.bytes), watched])
            }
            Status::Failed => d.error.clone(),
            Status::Paused => format!("Paused • {moved}"),
            Status::Downloading if torrent && job.is_some_and(|j| !j.started) => "Waiting for another download from this torrent".into(),
            Status::Downloading if job.is_none_or(|j| j.last.is_none()) => if torrent { "Looking for peers" } else { "Connecting" }.into(),
            Status::Downloading => {
                let speed = job.map(|j| j.speed).filter(|s| *s > 0.0).map(|s| format!("{}/s", size(s as u64))).unwrap_or_default();
                join(&[percent, moved, speed])
            }
        };
        let episode = d.video.as_ref().map(|v| (format!("S{} E{}", v.season, v.episode), v.title.clone()));
        let (title, subtitle) = match episode {
            Some((number, name)) if inside => (name, number),
            Some((number, name)) => (d.meta.name.clone(), join(&[number, name])),
            None => (d.meta.name.clone(), if d.status == Status::Done { "Movie".into() } else { String::new() }),
        };
        DownloadRow {
            id: d.id.to_string().into(),
            title: title.into(),
            subtitle: subtitle.into(),
            note: note.into(),
            failed: d.status == Status::Failed,
            active: d.status != Status::Done,
            progress: part as f32,
            button: match d.status {
                Status::Done => "more",
                Status::Downloading => "pause",
                Status::Paused => "resume",
                Status::Failed => "retry",
            }
            .into(),
            wide: self.is_wide(d),
            ..Default::default()
        }
    }

    fn download_rows(&self) -> Vec<(DownloadRow, Vec<String>)> {
        let all = &self.state.downloads;
        let art = |d: &Download, wide: bool| {
            let still = d.video.as_ref().and_then(|v| v.thumbnail.clone());
            let list = if wide { [still, d.meta.background.clone(), d.meta.poster.clone()] } else { [d.meta.poster.clone(), d.meta.background.clone(), None] };
            list.into_iter().flatten().collect::<Vec<_>>()
        };
        let mut rows = vec![];
        if let Some(show) = &self.offline.show {
            let mut list: Vec<&Download> = all.iter().filter(|d| d.video.is_some() && d.meta.id == *show).collect();
            list.sort_by_key(|d| d.video.as_ref().map(|v| (v.season, v.episode)));
            let mut season = None;
            for d in list {
                let mut row = self.row(d);
                let now = d.video.as_ref().map(|v| v.season);
                if now != season {
                    season = now;
                    row.header = if now == Some(0) { "Specials".into() } else { format!("Season {}", now.unwrap_or_default()).into() };
                }
                rows.push((row, art(d, true)));
            }
            return rows;
        }
        let active: Vec<&Download> = all.iter().filter(|d| d.status != Status::Done).collect();
        for (i, d) in active.iter().enumerate() {
            let mut row = self.row(d);
            if i == 0 {
                row.header = "Active".into();
                if active.len() > 1 {
                    let has = |s| active.iter().any(|d| d.status == s);
                    row.action = if has(Status::Downloading) { "Pause all" } else if has(Status::Paused) { "Resume all" } else { "" }.into();
                }
            }
            let wide = row.wide;
            rows.push((row, art(d, wide)));
        }
        let start = rows.len();
        let mut shows: Vec<&str> = vec![];
        for d in all.iter().rev().filter(|d| d.status == Status::Done) {
            if d.video.is_none() {
                rows.push((self.row(d), art(d, false)));
            } else if !shows.contains(&d.meta.id.as_str()) {
                shows.push(&d.meta.id);
                let list: Vec<&Download> = all.iter().filter(|x| x.status == Status::Done && x.video.is_some() && x.meta.id == d.meta.id).collect();
                let row = DownloadRow {
                    id: format!("show:{}", d.meta.id).into(),
                    title: d.meta.name.as_str().into(),
                    subtitle: "Series".into(),
                    note: join(&[plural(list.len()), size(list.iter().map(|x| x.bytes).sum())]).into(),
                    button: "open".into(),
                    ..Default::default()
                };
                rows.push((row, art(d, false)));
            }
        }
        if let Some((row, _)) = rows.get_mut(start) {
            row.header = "Downloaded".into();
        }
        rows
    }

    fn show_download_light(&self) {
        self.ui.set_downloads_lit(self.offline.unseen || self.state.downloads.iter().any(|d| d.status == Status::Downloading));
    }

    fn refresh_downloads(&mut self) {
        self.show_download_light();
        if self.ui.get_page() == Page::Downloads {
            self.show_downloads();
        }
    }

    pub fn show_downloads(&mut self) {
        self.show_download_light();
        let rows = self.download_rows();
        let name = self.offline.show.as_ref().and_then(|id| self.state.downloads.iter().find(|d| d.meta.id == *id)).map(|d| d.meta.name.clone());
        self.ui.set_downloads_title(name.unwrap_or("Downloads".into()).into());
        self.ui.set_downloads_note(if rows.is_empty() { "No downloads yet. Right-click a stream and choose Download file to watch it offline." } else { "" }.into());
        let old: Vec<DownloadRow> = self.offline.rows.iter().collect();
        let mut missing = vec![];
        let fresh: Vec<DownloadRow> = rows
            .into_iter()
            .map(|(row, art)| match old.iter().find(|o| o.id == row.id && o.wide == row.wide && o.ready) {
                Some(o) => DownloadRow { image: o.image.clone(), ready: true, ..row },
                None => {
                    if !old.iter().any(|o| o.id == row.id && o.wide == row.wide) {
                        missing.push((row.id.to_string(), row.wide, art));
                    }
                    row
                }
            })
            .collect();
        if old.iter().map(|o| &o.id).eq(fresh.iter().map(|f| &f.id)) {
            for (i, row) in fresh.into_iter().enumerate().filter(|(i, r)| old[*i] != *r) {
                self.offline.rows.set_row_data(i, row);
            }
        } else {
            self.offline.rows.set_vec(fresh);
        }
        for (id, wide, art) in missing {
            self.first_image(art, if wide { (480, 270) } else { (240, 360) }, Slot::Download(id));
        }
    }

    pub fn place_download(&mut self, id: &str, p: Pixels) {
        let found = self.offline.rows.iter().position(|r| r.id == id);
        if let Some(i) = found
            && let Some(row) = self.offline.rows.row_data(i)
        {
            self.offline.rows.set_row_data(i, DownloadRow { image: picture(p), ready: true, ..row });
        }
    }
}
