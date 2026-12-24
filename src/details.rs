use crate::core::{Core, Slot, Which, feed_line, post, pretty_date, quick_cache, write_cache};
use crate::folder::{Lists, Place, tmdb_server};
use crate::{CastRow, FactRow, FeedRow, Page, PersonView, RatingRow, TrailerRow};
use nuvio::about::{self, About, Trailer};
use nuvio::addon::Meta;
use nuvio::ratings::{self, Rating};
use nuvio::store::set_secret;
use slint::{ModelRc, SharedString, VecModel};

#[derive(Clone, PartialEq)]
pub enum Stop {
    Page(Page),
    Title(String, String, String),
    Person(i64, String),
    Folder(Place),
}

fn ratings_server() -> String {
    std::env::var("NUVIO_RS_MDBLIST").ok().filter(|_| cfg!(debug_assertions)).unwrap_or_else(|| "https://api.mdblist.com".into())
}

fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    let ends = if words.len() > 1 { vec![words[0], words[words.len() - 1]] } else { words };
    ends.iter().filter_map(|w| w.chars().next()).flat_map(char::to_uppercase).collect()
}

fn note(t: &Trailer) -> String {
    let season = t.season.map(|n| format!("Season {n}"));
    let year: String = t.date.chars().take(4).collect();
    [season.unwrap_or_default(), t.kind.clone(), year].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" \u{b7} ")
}

impl Core {
    pub fn here(&self) -> Stop {
        match (self.ui.get_page(), &self.detail, &self.person) {
            (Page::Details, Some(m), _) => Stop::Title(m.kind.clone(), m.id.clone(), m.name.clone()),
            (Page::Person, _, Some((id, name))) => Stop::Person(*id, name.clone()),
            (Page::Folder, _, _) => Stop::Folder(self.folder.place.clone()),
            (page, _, _) => Stop::Page(page),
        }
    }

    pub fn load_about(&mut self) {
        let Some(meta) = &self.detail else { return };
        let generation = self.detail_gen;
        let (kind, id) = (meta.kind.clone(), meta.id.clone());
        let name = format!("about:{kind}:{id}");
        self.about = quick_cache(&self.dir, &name).unwrap_or_default();
        self.about_rows.lines.clear();
        self.about_rows.rows.set_vec(vec![]);
        self.show_about();
        let (http, dir) = (self.http.clone(), self.dir.clone());
        let Some(key) = self.folder.key.clone() else {
            if kind == "series" && id.starts_with("tt") {
                self.rt.spawn(async move {
                    let Ok(people) = about::show_cast(&http, &id).await else { return };
                    let about = About { people, ..Default::default() };
                    write_cache(&dir, &name, &about);
                    post(move |c| c.about_loaded(generation, about));
                });
            }
            return;
        };
        let lists = self.lists();
        self.rt.spawn(async move {
            let base = tmdb_server();
            let Ok(mut about) = about::find(&http, &base, &key, &kind, &id).await else { return };
            let early = About { films: vec![], alike: vec![], ..about.clone() };
            post(move |c| {
                if c.detail_gen == generation && c.about.is_empty() {
                    c.about_loaded(generation, early);
                }
            });
            about.films = lists.with_imdb_ids(about.films, &base, &key).await;
            about.alike = lists.with_imdb_ids(about.alike, &base, &key).await;
            write_cache(&dir, &name, &about);
            post(move |c| c.about_loaded(generation, about));
        });
    }

    pub fn load_ratings(&mut self) {
        self.show_ratings(&[]);
        let (Some(meta), Some(key)) = (&self.detail, self.ratings_key.clone()) else { return };
        let (kind, id, generation) = (meta.kind.clone(), meta.id.clone(), self.detail_gen);
        if !ratings::known(&id) {
            return;
        }
        let name = format!("ratings:{id}");
        self.show_ratings(&quick_cache::<Vec<Rating>>(&self.dir, &name).unwrap_or_default());
        let (http, dir) = (self.http.clone(), self.dir.clone());
        self.rt.spawn(async move {
            let found = match ratings::find(&http, &ratings_server(), &key, &kind, &id).await {
                Ok(found) => found,
                Err(e) if e.to_string() == ratings::BAD_KEY => return post(|c| c.toast(ratings::BAD_KEY)),
                Err(_) => return,
            };
            write_cache(&dir, &name, &found);
            post(move |c| {
                if c.detail_gen == generation {
                    c.show_ratings(&found);
                }
            });
        });
    }

    fn show_ratings(&self, all: &[Rating]) {
        let known = self.detail.as_ref().is_some_and(|m| m.rating.is_some());
        let rows: Vec<RatingRow> = all.iter().filter(|r| r.site != "imdb" || !known).map(|r| RatingRow { name: r.name.as_str().into(), value: r.value.as_str().into(), tint: slint::Color::from_argb_encoded(0xff00_0000 | r.color) }).collect();
        self.ui.set_ratings(ModelRc::new(VecModel::from(rows)));
    }

    pub fn set_ratings_key(&mut self, key: &str) {
        let key = Some(key.trim().to_string()).filter(|k| !k.is_empty());
        if key == self.ratings_key {
            return;
        }
        if let Err(e) = set_secret("mdblist_key", key.as_deref()) {
            return self.toast(format!("Couldn't save the MDBList key: {e}"));
        }
        self.ratings_key = key;
        self.show_settings();
    }

    fn about_loaded(&mut self, generation: u64, about: About) {
        if self.detail_gen == generation && self.about != about {
            self.about = about;
            self.show_about();
        }
    }

    pub fn show_about(&mut self) {
        let Some(meta) = &self.detail else { return };
        let all = self.about.clone().or(&meta.about);
        let generation = self.detail_gen;
        if self.shown_about.0 != generation || self.shown_about.1.people != all.people {
            self.cast.set_vec(all.people.iter().map(|p| CastRow { name: p.name.as_str().into(), role: p.role.as_str().into(), initials: initials(&p.name).into(), ..Default::default() }).collect::<Vec<_>>());
            for (i, p) in all.people.iter().enumerate() {
                self.image(p.photo.as_ref(), (240, 240), Slot::Cast(generation, i));
            }
        }
        if self.shown_about.0 != generation || self.shown_about.1.trailers != all.trailers {
            self.trailers.set_vec(all.trailers.iter().map(|t| TrailerRow { title: t.name.as_str().into(), note: note(t).into(), ..Default::default() }).collect::<Vec<_>>());
            for (i, t) in all.trailers.iter().enumerate() {
                self.first_image(t.pictures(), (560, 315), Slot::Trailer(generation, i));
            }
        }
        self.ui.set_facts_table(ModelRc::from(all.facts.iter().map(|(label, text)| {
            let links: Vec<SharedString> = all.makers.iter().filter(|m| label == if m.network { "Network" } else { "Studio" }).map(|m| m.name.as_str().into()).collect();
            FactRow { label: label.as_str().into(), text: text.as_str().into(), links: ModelRc::new(VecModel::from(links)) }
        }).collect::<Vec<_>>().as_slice()));
        let series = if all.series.is_empty() { "Film series" } else { &all.series };
        self.set_rows(false, vec![(series.to_string(), all.films.clone()), ("More like this".into(), all.alike.clone())]);
        self.shown_about = (generation, all);
    }

    fn set_rows(&mut self, person: bool, rows: Vec<(String, Vec<Meta>)>) {
        let which = if person { Which::Person } else { Which::About };
        let rows: Vec<_> = rows.into_iter().filter(|r| !r.1.is_empty()).collect();
        let feed = self.feed(which);
        if !feed.lines.iter().map(|l| &l.key).eq(rows.iter().map(|r| &r.0)) {
            feed.lines = rows.iter().map(|r| feed_line(r.0.clone())).collect();
            feed.rows.set_vec(feed.lines.iter().map(|l| FeedRow { title: l.key.as_str().into(), items: ModelRc::from(l.items.clone()), ..Default::default() }).collect::<Vec<_>>());
        }
        for (key, metas) in rows {
            self.fill_line(which, &key, metas);
        }
    }

    pub fn open_cast(&mut self, i: usize) {
        let Some(p) = self.shown_about.1.people.get(i).cloned() else { return };
        match p.id.filter(|_| self.folder.key.is_some()) {
            Some(id) => self.open_person(id, &p.name),
            None => {
                self.go(Page::Search);
                self.search(&p.name);
            }
        }
    }

    pub fn open_maker(&mut self, label: &str, name: &str) {
        let maker = self.shown_about.1.makers.iter().find(|m| m.name == name && m.network == (label == "Network")).cloned();
        if let Some(m) = maker {
            self.show_maker(m);
        }
    }

    pub fn open_person(&mut self, id: i64, name: &str) {
        self.go(Page::Person);
        self.show_person(id, name);
    }

    pub fn show_person(&mut self, id: i64, name: &str) {
        let Some(key) = self.folder.key.clone() else { return };
        self.person_gen = self.next_gen();
        self.person = Some((id, name.to_string()));
        let generation = self.person_gen;
        self.ui.set_person(PersonView { name: name.into(), initials: initials(name).into(), loading: true, ..Default::default() });
        self.set_rows(true, vec![]);
        let (http, lists) = (self.http.clone(), self.lists());
        self.rt.spawn(async move {
            let base = tmdb_server();
            let mut got = about::profile(&http, &base, &key, id).await;
            if let Ok(p) = &mut got {
                p.movies = lists.with_imdb_ids(std::mem::take(&mut p.movies), &base, &key).await;
                p.shows = lists.with_imdb_ids(std::mem::take(&mut p.shows), &base, &key).await;
            }
            post(move |c| {
                if c.person_gen != generation {
                    return;
                }
                let mut view = c.ui.get_person();
                view.loading = false;
                match got {
                    Ok(p) => {
                        view.facts = p.facts.iter().map(|(label, x)| format!("{label}{}", pretty_date(x).unwrap_or_else(|| x.clone()))).collect::<Vec<_>>().join(" \u{b7} ").into();
                        view.text = p.text.as_str().into();
                        c.image(p.photo.as_ref(), (400, 400), Slot::Person(generation));
                        c.set_rows(true, vec![("Movies".into(), p.movies), ("Shows".into(), p.shows)]);
                    }
                    Err(e) => view.text = format!("Couldn't load this page: {e}").into(),
                }
                c.ui.set_person(view);
            });
        });
    }

    pub fn lists(&self) -> Lists {
        Lists { client: self.client.clone(), http: self.http.clone(), key: self.folder.key.clone(), dir: self.dir.clone() }
    }

    pub fn open_trailer(&mut self, i: usize) {
        if let Some(t) = self.shown_about.1.trailers.get(i) {
            let page = t.page();
            self.open_link(&page);
        }
    }

    pub fn open_link(&mut self, url: &str) {
        if std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn().is_err() {
            self.toast("Couldn't open your browser");
        }
    }
}
