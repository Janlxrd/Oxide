use crate::core::{Core, Slot, find_meta, now_ms, post, read_cache, write_cache};
use crate::{AirRow, DayCell, Page};
use futures_util::StreamExt;
use nuvio::addon::Video;
use nuvio::calendar::{self, DAY, Show, air, date, local, month_of, weekday};
use nuvio::toast;
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const WEEK: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const AHEAD: usize = 60;
const MORNING: i64 = 9 * 3_600_000;

pub fn today() -> i64 {
    local(now_ms()).div_euclid(DAY)
}

pub fn short_date(day: i64) -> String {
    let (_, m, d) = date(day);
    format!("{} {d}", &MONTHS[m as usize - 1][..3])
}

fn day_name(day: i64) -> String {
    match day - today() {
        -1 => "Yesterday".into(),
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        _ => format!("{}, {}", WEEK[weekday(day) as usize], short_date(day)),
    }
}

fn premiere(v: &Video) -> String {
    match (v.season, v.episode) {
        (1, 1) => "Series premiere".into(),
        (s, 1) if s > 1 => format!("Season {s} premiere"),
        _ => String::new(),
    }
}

impl Core {
    pub fn watch_schedule(&mut self) {
        self.shows = read_cache(&self.dir, "calendar").unwrap_or_default();
        self.rt.spawn(async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            loop {
                post(Core::refresh_shows);
                tokio::time::sleep(Duration::from_secs(900)).await;
            }
        });
    }

    pub fn refresh_shows(&mut self) {
        let (now, manifests) = (now_ms(), self.state.manifests());
        let known: HashMap<&str, i64> = self.shows.iter().map(|s| (s.id.as_str(), s.next_check)).collect();
        let due: Vec<_> = calendar::followed(&self.state, now).into_iter().filter(|(_, id)| known.get(id.as_str()).is_none_or(|at| *at <= now)).collect();
        if self.checking || due.is_empty() || manifests.is_empty() {
            return self.announce();
        }
        self.checking = true;
        self.ui.set_calendar_busy(true);
        let (client, dir) = (self.client.clone(), self.dir.clone());
        self.rt.spawn(async move {
            let (client, manifests, dir) = (&client, &manifests, &dir);
            let got: Vec<_> = futures_util::stream::iter(due)
                .map(|(kind, id)| async move {
                    let meta = find_meta(client, manifests, dir, &kind, &id).await;
                    (kind, id, meta)
                })
                .buffer_unordered(6)
                .collect()
                .await;
            post(move |c| {
                for (kind, id, meta) in got {
                    let old = c.shows.iter().position(|s| s.id == id).map(|i| c.shows.swap_remove(i));
                    let show = match meta {
                        Ok(meta) => {
                            let show = calendar::show(&meta, now);
                            c.metas.insert(format!("meta:{kind}:{id}"), Rc::new(meta));
                            show
                        }
                        Err(_) => Show { next_check: now + calendar::RETRY, ..old.unwrap_or_default() },
                    };
                    c.shows.push(Show { id, kind, ..show });
                }
                write_cache(&c.dir, "calendar", &c.shows);
                c.checking = false;
                c.ui.set_calendar_busy(false);
                c.refresh_continue();
                if c.ui.get_page() == Page::Calendar {
                    c.show_calendar();
                }
                c.announce();
            });
        });
    }

    pub fn open_calendar(&mut self) {
        self.day = today();
        self.month = month_of(self.day);
        self.go(Page::Calendar);
        self.show_calendar();
        self.refresh_shows();
    }

    pub fn turn_month(&mut self, by: i32) {
        let now = today();
        self.month = if by == 0 { month_of(now) } else { self.month + i64::from(by) };
        self.day = if self.month == month_of(now) { now } else { calendar::month_start(self.month) };
        self.show_calendar();
    }

    pub fn pick_day(&mut self, day: i32) {
        self.day = day.into();
        self.month = month_of(self.day);
        self.show_calendar();
    }

    pub fn show_calendar(&mut self) {
        let followed: HashSet<String> = calendar::followed(&self.state, now_ms()).into_iter().map(|f| f.1).collect();
        let mut days: BTreeMap<i64, Vec<(i64, &Show, &Video)>> = BTreeMap::new();
        for s in self.shows.iter().filter(|s| followed.contains(&s.id)) {
            for v in s.episodes.iter().filter(|v| v.season != 0) {
                if let Some((day, at)) = v.released.as_deref().and_then(air) {
                    days.entry(day).or_default().push((at, s, v));
                }
            }
        }
        for all in days.values_mut() {
            all.sort_by_key(|(at, s, v)| (*at, &s.name, v.season, v.episode));
        }
        let (now, first) = (today(), calendar::first_weekday());
        let cells: Vec<DayCell> = calendar::month_days(self.month, first)
            .map(|day| {
                let all = days.get(&day).map_or(&[][..], Vec::as_slice);
                let line = |i: usize| all.get(i).map(|(_, s, v)| format!("{} S{}E{}", s.name, v.season, v.episode)).unwrap_or_default();
                DayCell {
                    day: day as i32,
                    label: date(day).2.to_string().into(),
                    inside: month_of(day) == self.month,
                    today: day == now,
                    picked: day == self.day,
                    first: line(0).into(),
                    second: line(1).into(),
                    more: if all.len() > 2 { format!("+{} more", all.len() - 2) } else { String::new() }.into(),
                }
            })
            .collect();
        let mut art = vec![];
        let mut last = None;
        let rows: Vec<AirRow> = days
            .range(self.day..)
            .flat_map(|(day, all)| all.iter().map(move |(_, s, v)| (*day, *s, *v)))
            .take(AHEAD)
            .map(|(day, s, v)| {
                let watched = self.state.is_watched(&s.id, v.season, v.episode);
                let thumb = v.thumbnail.clone().filter(|_| watched || !self.state.home.hide_spoilers);
                art.push([thumb, s.background.clone(), s.poster.clone()].into_iter().flatten().collect::<Vec<_>>());
                AirRow {
                    id: s.id.as_str().into(),
                    kind: s.kind.as_str().into(),
                    header: if last.replace(day) == Some(day) { String::new() } else { day_name(day) }.into(),
                    title: s.name.as_str().into(),
                    episode: format!("S{} E{}  {}", v.season, v.episode, v.title).into(),
                    note: premiere(v).into(),
                    watched,
                    ..Default::default()
                }
            })
            .collect();
        let names: Vec<SharedString> = (0..7).map(|i| WEEK[(first as usize + i) % 7].into()).collect();
        self.ui.set_week_days(ModelRc::new(VecModel::from(names)));
        self.ui.set_month_title(format!("{} {}", MONTHS[self.month.rem_euclid(12) as usize], self.month.div_euclid(12)).into());
        self.ui.set_day_cells(ModelRc::new(VecModel::from(cells)));
        self.ui.set_calendar_note(
            match () {
                _ if followed.is_empty() => "Save a show to your library or start watching one. Its new episodes show up here.",
                _ if rows.is_empty() => "Nothing on or after this day.",
                _ => "",
            }
            .into(),
        );
        self.airing.set_vec(rows);
        self.airing_gen = self.next_gen();
        for (i, urls) in art.into_iter().enumerate() {
            self.first_image(urls, (300, 170), Slot::Airing(self.airing_gen, i));
        }
    }

    pub fn announce(&mut self) {
        if !self.state.home.notify {
            return;
        }
        let (now, day) = (now_ms(), today());
        let mut told: Vec<String> = read_cache(&self.dir, "announced").unwrap_or_default();
        told.retain(|t| t.starts_with(&format!("{day}:")));
        let before = told.len();
        for s in self.shows.iter().filter(|s| self.state.library.iter().any(|m| m.id == s.id)) {
            let new: Vec<&Video> = s
                .episodes
                .iter()
                .filter(|v| v.season != 0 && !self.state.is_watched(&s.id, v.season, v.episode))
                .filter(|v| {
                    v.released.as_deref().and_then(air).is_some_and(|(on, at)| {
                        let at = if local(at).rem_euclid(DAY) == 0 { at + MORNING } else { at };
                        on == day && at <= now
                    })
                })
                .filter(|v| !told.contains(&format!("{day}:{}", v.id)))
                .collect();
            let Some(v) = new.first() else { continue };
            let text = if new.len() > 1 { format!("{} new episodes are out", new.len()) } else { format!("S{} E{} is out: {}", v.season, v.episode, v.title) };
            let (kind, id, name) = (s.kind.clone(), s.id.clone(), s.name.clone());
            let shown = toast::show(&self.dir, &s.name, &text, move || {
                let (kind, id, name) = (kind.clone(), id.clone(), name.clone());
                post(move |c| c.open_from_outside(&kind, &id, &name));
            });
            if let Err(e) = shown {
                eprintln!("showing a notification failed: {e}");
            }
            told.extend(new.iter().map(|v| format!("{day}:{}", v.id)));
        }
        if told.len() != before {
            write_cache(&self.dir, "announced", &told);
        }
    }

    fn open_from_outside(&mut self, kind: &str, id: &str, name: &str) {
        self.ui.window().with_winit_window(|w| {
            w.set_minimized(false);
            w.focus_window();
        });
        if self.ui.get_page() != Page::Player {
            self.open(kind, id, name);
        }
    }
}
