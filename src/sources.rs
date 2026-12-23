use crate::core::{Core, Found, Target, now_ms, post};
use crate::{CollectionRow, DebridRow, Page, PickRow, StreamRow, Tag};
use nuvio::addon::{Client, Manifest};
use nuvio::debrid::{Debrid, SERVICES, Saved, Wanted};
use nuvio::pick::{AUTO, KINDS, LANGUAGES, LIMITS, Rules, SIZES, SORTS, WAITS};
use nuvio::store::{secret, set_secret};
use nuvio::stream::{Source, Stream, next_match};
use slint::{ModelRc, SharedString, VecModel};
use std::collections::HashMap;
use std::time::Duration;

const TRIES: usize = 5;

#[derive(Default)]
pub struct Picking {
    pub ready: HashMap<String, bool>,
    checking: usize,
    auto: u64,
    late: bool,
    pub queue: Vec<Stream>,
    connecting: u64,
}

#[derive(Clone, Copy)]
struct Can {
    debrid: Option<bool>,
    torrents: bool,
    usenet: bool,
}

impl Can {
    fn play(self, s: &Stream, ready: &HashMap<String, bool>) -> bool {
        match &s.source {
            Source::Direct(_) => true,
            Source::Usenet { servers, .. } => self.usenet || !servers.is_empty(),
            Source::Torrent { hash, .. } => match (self.debrid, ready.get(hash)) {
                (None, _) | (_, Some(false)) => self.torrents,
                (_, Some(true)) => true,
                (Some(knows), None) => !knows,
            },
            Source::External(_) => false,
        }
    }
}

fn hashes(streams: &[Stream], known: &HashMap<String, bool>) -> Vec<String> {
    let mut all: Vec<String> = streams.iter().filter_map(|s| if let Source::Torrent { hash, .. } = &s.source { Some(hash.clone()) } else { None }).filter(|h| !known.contains_key(h)).collect();
    all.sort();
    all.dedup();
    all
}

async fn ask_ready(debrid: &Option<Debrid>, streams: &[Stream]) -> HashMap<String, bool> {
    match debrid {
        Some(d) if d.service.knows_ready() => d.ready(&hashes(streams, &HashMap::new())).await.unwrap_or_default(),
        _ => HashMap::new(),
    }
}

async fn fetch(client: &Client, from: &[Manifest], kind: &str, id: &str) -> Vec<Stream> {
    let jobs = from.iter().map(|m| client.streams(m, kind, id));
    futures_util::future::join_all(jobs).await.into_iter().flatten().flatten().collect()
}

fn names(all: impl IntoIterator<Item = impl Into<SharedString>>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(all.into_iter().map(Into::into).collect::<Vec<_>>()))
}

fn place<T: PartialEq>(all: &[T], x: &T) -> i32 {
    all.iter().position(|y| y == x).unwrap_or(0) as i32
}

impl Core {
    pub fn debrid(&self) -> Option<Debrid> {
        let account = self.state.debrid.accounts.first().filter(|_| !self.state.debrid.off)?;
        let key = secret(&format!("debrid.{}", account.id))?;
        Some(Debrid { http: self.http.clone(), base: account.service.server(), service: account.service, key })
    }

    pub fn debrid_takes(&self, hash: &str) -> Option<Debrid> {
        self.debrid().filter(|_| self.picking.ready.get(hash) != Some(&false))
    }

    fn can(&self) -> Can {
        Can {
            debrid: self.debrid().map(|d| d.service.knows_ready()),
            torrents: self.state.allow_torrents,
            usenet: self.state.usenet.providers.iter().any(|p| p.enabled),
        }
    }

    pub fn wanted(&self, hash: String, trackers: Vec<String>, file_idx: Option<i64>, filename: Option<String>) -> Wanted {
        let episode = self.target.as_ref().and_then(|t| t.video.as_ref()).and_then(|v| (v.episode > 0).then_some((v.season, v.episode)));
        Wanted { hash, trackers, filename, file_idx, episode }
    }

    pub fn start_picking(&mut self) {
        self.picking.queue.clear();
        self.picking.checking = 0;
        self.picking.auto = 0;
        self.picking.late = false;
    }

    pub fn stop_picking(&mut self) {
        self.picking.auto = 0;
        self.picking.queue.clear();
    }

    pub fn pick_for_me(&mut self) {
        if !self.state.rules.picks() {
            return;
        }
        let (id, wait) = (self.stream_gen, self.state.rules.seconds());
        self.picking.auto = id;
        self.show_streams();
        if wait > 0 {
            self.rt.spawn(async move {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                post(move |c| {
                    if c.stream_gen == id {
                        c.picking.late = true;
                        c.show_streams();
                    }
                });
            });
        }
    }

    pub fn check_ready(&mut self, streams: &[Stream]) {
        let Some(d) = self.debrid().filter(|d| d.service.knows_ready()) else { return };
        let ask = hashes(streams, &self.picking.ready);
        if ask.is_empty() {
            return;
        }
        let id = self.stream_gen;
        self.picking.checking += 1;
        self.rt.spawn(async move {
            let got = d.ready(&ask).await;
            post(move |c| {
                if c.stream_gen != id {
                    return;
                }
                c.picking.checking -= 1;
                match got {
                    Ok(got) => c.picking.ready.extend(got),
                    Err(e) => c.toast(e.to_string()),
                }
                c.show_streams();
            });
        });
    }

    pub fn show_streams(&mut self) {
        let rules = self.state.rules.clone();
        let title = self.listed.as_ref().map(|t| t.meta.name.clone()).unwrap_or_default();
        let found: Vec<&Found> = self.found.iter().flatten().filter(|f| !f.streams.is_empty()).collect();
        let tabs: Vec<SharedString> = std::iter::once("All".into()).chain(found.iter().map(|f| f.addon.as_str().into())).collect();
        let current = self.stream_filter.as_ref().and_then(|x| found.iter().position(|f| f.addon == *x)).map_or(0, |i| i as i32 + 1);
        let picked: Vec<&&Found> = found.iter().filter(|f| self.stream_filter.as_ref().is_none_or(|x| *x == f.addon)).collect();
        let total: usize = picked.iter().map(|f| f.streams.len()).sum();
        let mut shown: Vec<(String, Stream)> = vec![];
        if rules.sort == 0 {
            for f in &picked {
                let kept = rules.apply(f.streams.clone(), &title, &self.picking.ready);
                shown.extend(kept.into_iter().enumerate().map(|(i, s)| (if i == 0 { f.addon.clone() } else { String::new() }, s)));
            }
        } else {
            let all = picked.iter().flat_map(|f| f.streams.clone()).collect();
            shown.extend(rules.apply(all, &title, &self.picking.ready).into_iter().map(|s| (String::new(), s)));
        }
        let service = self.debrid().map(|d| d.service);
        let playing = self.player.as_ref().filter(|_| self.watching_listed()).and_then(|s| s.stream.clone());
        let rows: Vec<StreamRow> = shown
            .iter()
            .enumerate()
            .map(|(i, (group, s))| {
                let mut tags: Vec<_> = s.tags().into_iter().map(|t| (t.label, t.color)).collect();
                if let (Source::Torrent { hash, .. }, Some(service)) = (&s.source, service) {
                    let label = match self.picking.ready.get(hash) {
                        Some(true) => Some((format!("On {}", service.name()), 0x1f8f4d)),
                        None if !service.knows_ready() => Some((format!("Via {}", service.name()), 0x2b7a8c)),
                        _ => None,
                    };
                    if let (Some(label), Some(tag)) = (label, tags.iter_mut().find(|t| t.0 == "Torrent")) {
                        *tag = label;
                    }
                }
                if rules.sort != 0 {
                    tags.push((s.addon.clone(), 0x4a4d52));
                }
                let tags: Vec<_> = tags.into_iter().map(|(label, color)| Tag { label: label.into(), color: slint::Color::from_argb_encoded(0xff000000 | color) }).collect();
                StreamRow { index: i as i32, group: group.as_str().into(), name: s.name.as_str().into(), detail: s.description.trim().into(), tags: ModelRc::new(VecModel::from(tags)), playing: playing.as_ref() == Some(s) }
            })
            .collect();
        self.shown_streams = shown.into_iter().map(|(_, s)| s).collect();
        let waiting = self.found.iter().filter(|f| f.is_none()).count();
        let busy = waiting > 0 || self.picking.checking > 0;
        self.auto_pick(busy);
        let hidden = total - rows.len();
        let mut note = if self.found.is_empty() {
            "None of your addons has streams for this title.".to_string()
        } else if rows.is_empty() && hidden > 0 {
            format!("All {hidden} streams are hidden. Change what's hidden in Settings, Streams")
        } else if hidden > 0 {
            format!("{} streams, {hidden} hidden", rows.len())
        } else {
            format!("{} streams", rows.len())
        };
        if self.picking.auto == self.stream_gen {
            note = format!("Picking a source for you. {note}");
        }
        if waiting > 0 {
            note.push_str(&format!(", waiting for {waiting} more addon{}", if waiting == 1 { "" } else { "s" }));
        }
        if self.failed > 0 {
            note.push_str(&format!(", {} didn't answer", self.failed));
        }
        self.ui.set_streams_busy(busy);
        self.ui.set_streams_note(note.into());
        self.ui.set_stream_addons(ModelRc::new(VecModel::from(tabs)));
        self.ui.set_stream_addon(current);
        self.ui.set_streams(ModelRc::new(VecModel::from(rows)));
    }

    fn auto_pick(&mut self, busy: bool) {
        if self.picking.auto != self.stream_gen || self.found.is_empty() || self.ui.get_page() != Page::Streams || (busy && !self.picking.late) {
            return;
        }
        let can = self.can();
        let mut all = self.state.rules.candidates(&self.shown_streams, |s| can.play(s, &self.picking.ready));
        if all.is_empty() {
            if !busy {
                self.picking.auto = 0;
            }
            return;
        }
        all.truncate(TRIES);
        self.picking.auto = 0;
        self.target = self.listed.clone();
        let first = all.remove(0);
        self.picking.queue = all;
        post(move |c| {
            if c.ui.get_page() == Page::Streams {
                c.play(first);
            }
        });
    }

    pub fn try_another(&mut self) -> bool {
        if self.picking.queue.is_empty() || !self.ui.get_player_loading() {
            return false;
        }
        let next = self.picking.queue.remove(0);
        self.toast("That source didn't play. Trying the next one");
        self.play(next);
        true
    }

    pub fn find_same(&self, next: &Target, previous: Stream, then: impl FnOnce(&mut Core, Option<Stream>) + Send + 'static) {
        let (kind, id, title) = (next.meta.kind.clone(), next.id().to_string(), next.meta.name.clone());
        let (same, others): (Vec<Manifest>, Vec<Manifest>) = self.state.manifests().into_iter().filter(|m| m.name == previous.addon || m.supports("stream", &kind, &id)).partition(|m| m.name == previous.addon);
        let (client, rules, can, debrid) = (self.client.clone(), self.state.rules.clone(), self.can(), self.debrid());
        self.rt.spawn(async move {
            let mut streams = fetch(&client, &same, &kind, &id).await;
            let mut ready = ask_ready(&debrid, &streams).await;
            let usable: Vec<Stream> = streams.iter().filter(|s| can.play(s, &ready)).cloned().collect();
            let mut found = next_match(&usable, &previous).cloned();
            if found.is_none() && rules.picks() {
                let more = fetch(&client, &others, &kind, &id).await;
                ready.extend(ask_ready(&debrid, &more).await);
                streams.extend(more);
                let shown = rules.apply(streams, &title, &ready);
                found = rules.candidates(&shown, |s| can.play(s, &ready)).into_iter().next();
            }
            post(move |c| {
                c.picking.ready.extend(ready);
                then(c, found);
            });
        });
    }

    pub fn connect_debrid(&mut self, index: usize, key: &str) {
        let key = key.trim().to_string();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_graphic()) {
            return self.ui.set_debrid_error("Paste your key first.".into());
        }
        let service = SERVICES[index];
        let d = Debrid { http: self.http.clone(), base: service.server(), service, key };
        self.ui.set_debrid_error("".into());
        self.ui.set_debrid_busy(true);
        let id = self.next_gen();
        self.picking.connecting = id;
        self.rt.spawn(async move {
            let got = d.check_key().await;
            post(move |c| {
                if c.picking.connecting != id {
                    return;
                }
                c.ui.set_debrid_busy(false);
                let account = Saved { id: now_ms().to_string(), service };
                if let Err(e) = got.and_then(|()| set_secret(&format!("debrid.{}", account.id), Some(&d.key))) {
                    return c.ui.set_debrid_error(e.to_string().into());
                }
                c.picking.ready.clear();
                c.ui.set_connecting(-1);
                c.change(|s| s.debrid.accounts.push(account));
                c.toast(format!("{} is connected", service.name()));
            });
        });
    }

    pub fn cancel_debrid(&mut self) {
        self.picking.connecting = 0;
        self.ui.set_debrid_busy(false);
        self.ui.set_debrid_error("".into());
    }

    pub fn remove_debrid(&mut self, index: usize) {
        for a in self.state.debrid.accounts.iter().filter(|a| a.service == SERVICES[index]) {
            let _ = set_secret(&format!("debrid.{}", a.id), None);
        }
        self.picking.ready.clear();
        self.change(|s| s.debrid.accounts.retain(|a| a.service != SERVICES[index]));
    }

    pub fn use_debrid(&mut self, index: usize) {
        self.picking.ready.clear();
        self.change(|s| s.debrid.accounts.sort_by_key(|a| a.service != SERVICES[index]));
    }

    pub fn set_rule(&mut self, key: &str, i: usize) {
        self.change(|s| {
            let r = &mut s.rules;
            match key {
                "auto" => r.auto = i,
                "wait" => r.wait = i,
                "sort" => r.sort = i,
                "min" => r.min_gb = SIZES[i],
                "max" => r.max_gb = SIZES[i],
                "each" => r.per_quality = LIMITS[i],
                "most" => r.most = LIMITS[i],
                "unready" => r.show_unready = i == 1,
                _ => {}
            }
        });
    }

    pub fn toggle_rule(&mut self, row: usize, label: &str) {
        self.change(|s| {
            let list = if row < KINDS.len() { &mut s.rules.hidden } else { &mut s.rules.languages };
            match list.iter().position(|l| l == label) {
                Some(i) => drop(list.remove(i)),
                None => list.push(label.into()),
            }
        });
    }

    pub fn reset_rules(&mut self) {
        self.change(|s| s.rules = Rules { auto: s.rules.auto, wait: s.rules.wait, want: s.rules.want.clone(), avoid: s.rules.avoid.clone(), ..Rules::default() });
    }

    pub fn show_rules(&self) {
        let r = &self.state.rules;
        let row = |key: &str, title: &str, detail: &str, options: Vec<String>, picked: i32| CollectionRow { title: title.into(), detail: detail.into(), key: key.into(), on: false, options: names(options), picked };
        let texts = |all: &[&str]| all.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let limits = || LIMITS.iter().map(|n| if *n == 0 { "No limit".into() } else { n.to_string() }).collect();
        let sizes = || SIZES.iter().map(|n| if *n == 0 { "No limit".into() } else { format!("{n} GB") }).collect();
        let waits = WAITS.iter().map(|n| if *n == 0 { "For all addons".into() } else { format!("{n} seconds") }).collect();
        let mut auto = vec![row("auto", "Pick a source automatically", "Play starts the first source in your list that fits. If it doesn't play, the next one is tried.", texts(&AUTO), r.auto as i32)];
        if r.auto > 0 {
            auto.push(row("wait", "Wait for addons", "How long to collect sources before picking one.", waits, r.wait as i32));
        }
        let list = vec![
            row("sort", "Sort sources", "Anything but addon order mixes all addons in one list.", texts(&SORTS), r.sort as i32),
            row("min", "Smallest size", "Sources that don't say their size always stay.", sizes(), place(&SIZES, &r.min_gb)),
            row("max", "Largest size", "", sizes(), place(&SIZES, &r.max_gb)),
            row("each", "Sources per quality", "For example, only the first 3 in 1080p.", limits(), place(&LIMITS, &r.per_quality)),
            row("most", "Sources in total", "In addon order, this counts per addon.", limits(), place(&LIMITS, &r.most)),
        ];
        let chips = |title: &str, all: Vec<&str>, on: &[String]| PickRow { title: title.into(), picks: ModelRc::new(VecModel::from(all.into_iter().map(|l| crate::Pick { label: l.into(), on: on.iter().any(|x| x == l) }).collect::<Vec<_>>())) };
        let mut picks: Vec<PickRow> = KINDS.iter().map(|(title, all)| chips(title, all.to_vec(), &r.hidden)).collect();
        picks.push(chips("Only these languages (sources that don't say one stay)", LANGUAGES.iter().map(|l| l.0).collect(), &r.languages));
        self.ui.set_auto_rows(ModelRc::new(VecModel::from(auto)));
        self.ui.set_list_rows(ModelRc::new(VecModel::from(list)));
        self.ui.set_pick_rows(ModelRc::new(VecModel::from(picks)));
        self.ui.set_auto_words(r.auto == 2);
        self.ui.set_want_words(r.want.as_str().into());
        self.ui.set_avoid_words(r.avoid.as_str().into());
        self.ui.set_show_unready(r.show_unready);
        self.ui.set_debrid_on(!self.state.debrid.off);
        let accounts = &self.state.debrid.accounts;
        let rows: Vec<DebridRow> = SERVICES
            .iter()
            .map(|s| {
                let at = accounts.iter().position(|a| a.service == *s);
                let detail = match at {
                    Some(0) if accounts.len() > 1 => "Connected, used for torrents",
                    Some(_) => "Connected",
                    None => "",
                };
                DebridRow { name: s.name().into(), detail: detail.into(), page: s.key_page().into(), connected: at.is_some(), used: at == Some(0) }
            })
            .collect();
        self.ui.set_debrids(ModelRc::new(VecModel::from(rows)));
    }
}

pub fn connect(ui: &crate::App) {
    use crate::core::with;
    ui.on_set_rule(|key, i| with(|c| c.set_rule(&key, i as usize)));
    ui.on_toggle_rule(|row, label| with(|c| c.toggle_rule(row as usize, &label)));
    ui.on_reset_rules(|| with(|c| c.reset_rules()));
    ui.on_set_rule_words(|want, avoid| with(|c| c.change(|s| (s.rules.want, s.rules.avoid) = (want.to_string(), avoid.to_string()))));
    ui.on_set_debrid_on(|on| with(|c| c.change(|s| s.debrid.off = !on)));
    ui.on_connect_debrid(|i, key| with(|c| c.connect_debrid(i as usize, &key)));
    ui.on_cancel_debrid(|| with(|c| c.cancel_debrid()));
    ui.on_remove_debrid(|i| with(|c| c.remove_debrid(i as usize)));
    ui.on_use_debrid(|i| with(|c| c.use_debrid(i as usize)));
}
