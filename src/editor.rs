use crate::core::Core;
use crate::{CollectionForm, CollectionRow};
use nuvio::collections::{self, BLANK_FOLDER, SORTS, TMDB_KINDS, folder_sources, new_collection, new_id, set_sources, tmdb_number};
use nuvio::json::{flag, list, text};
use nuvio::store::Change;
use serde_json::{Value, json};
use slint::{ModelRc, SharedString, VecModel};

#[derive(Default)]
pub struct Draft {
    value: Value,
    folder: Option<usize>,
    filter: Option<String>,
    shown: Vec<Value>,
}

fn names(all: impl IntoIterator<Item = impl Into<SharedString>>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(all.into_iter().map(Into::into).collect::<Vec<_>>()))
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn same(a: &Value, b: &Value) -> bool {
    ["addonId", "type", "catalogId"].iter().all(|k| a[*k] == b[*k])
}

impl Core {
    pub fn show_collections(&mut self) {
        let Some(d) = &self.draft else {
            let rows = self.state.collection_rows.iter().map(|c| CollectionRow {
                title: text(c, "title").unwrap_or_default().into(),
                detail: count(list(c, "folders").len(), "folder").into(),
                ..Default::default()
            });
            self.ui.set_collection_rows(ModelRc::new(VecModel::from(rows.collect::<Vec<_>>())));
            return self.ui.set_editor_level(0);
        };
        let view = text(&d.value, "viewMode").unwrap_or_default().to_uppercase();
        let mut form = CollectionForm {
            title: text(&d.value, "title").unwrap_or_default().into(),
            pinned: flag(&d.value, "pinToTop"),
            all_tab: d.value["showAllTab"] != json!(false),
            view: ["TABBED_GRID", "ROWS", "FOLLOW_LAYOUT"].iter().position(|v| *v == view).unwrap_or(0) as i32,
            ..Default::default()
        };
        let (level, rows): (i32, Vec<CollectionRow>) = match (d.folder, &d.filter) {
            (None, _) => (
                1,
                list(&d.value, "folders")
                    .iter()
                    .map(|f| CollectionRow { title: text(f, "title").unwrap_or_default().into(), detail: count(folder_sources(f).len(), "list").into(), ..Default::default() })
                    .collect(),
            ),
            (Some(i), filter) => {
                let f = &d.value["folders"][i];
                let shape = text(f, "tileShape").unwrap_or_default().to_lowercase();
                form.title = text(f, "title").unwrap_or_default().into();
                form.cover = text(f, "coverImageUrl").unwrap_or_default().into();
                form.gif = text(f, "focusGifUrl").unwrap_or_default().into();
                form.emoji = text(f, "coverEmoji").unwrap_or_default().into();
                form.hide_title = flag(f, "hideTitle");
                form.shape = if shape == "square" { 2 } else { (shape == "landscape" || shape == "wide") as i32 };
                let have = folder_sources(f);
                match filter {
                    None => (2, have.iter().map(|s| self.source_row(s)).collect()),
                    Some(filter) => (3, self.catalog_rows(&filter.to_lowercase(), &have)),
                }
            }
        };
        if level == 3 {
            self.draft.as_mut().unwrap().shown = rows.iter().map(|r| serde_json::from_str(&r.key).unwrap_or_default()).collect();
        }
        self.ui.set_collection_form(form);
        self.ui.set_collection_rows(ModelRc::new(VecModel::from(rows)));
        self.ui.set_editor_level(level);
    }

    fn catalog_rows(&self, filter: &str, have: &[Value]) -> Vec<CollectionRow> {
        let mut rows = vec![];
        for m in self.state.manifests() {
            for c in m.catalogs.iter().filter(|c| c.required.iter().all(|r| r == "genre")) {
                let title = self.titled(&c.name, &c.kind);
                if !format!("{title} {}", m.name).to_lowercase().contains(filter) {
                    continue;
                }
                let mut source = json!({"provider": "addon", "addonId": m.id, "type": c.kind, "catalogId": c.id});
                if let Some(g) = c.genres.first().filter(|_| !c.required.is_empty()) {
                    source["genre"] = json!(g);
                }
                rows.push(CollectionRow { on: have.iter().any(|s| same(s, &source)), title: title.into(), detail: m.name.as_str().into(), key: source.to_string().into(), ..Default::default() });
            }
        }
        rows
    }

    fn source_row(&self, s: &Value) -> CollectionRow {
        match text(s, "provider").unwrap_or_default().to_lowercase().as_str() {
            "tmdb" => {
                let kind = text(s, "tmdbSourceType").unwrap_or_default().to_uppercase();
                let what = TMDB_KINDS.iter().find(|k| k.0 == kind).map_or("TMDB", |k| k.1);
                let detail = match s["tmdbId"].as_i64() {
                    Some(id) => format!("{what} {id}"),
                    None => what.to_string(),
                };
                let sort = text(s, "sortBy").unwrap_or_default();
                let picked = SORTS.iter().position(|o| o.0 == sort);
                let options = if picked.is_some() { names(SORTS.iter().map(|o| o.1)) } else { ModelRc::default() };
                CollectionRow { title: text(s, "title").unwrap_or_else(|| what.into()).into(), detail: detail.into(), options, picked: picked.unwrap_or(0) as i32, ..Default::default() }
            }
            "trakt" => CollectionRow { title: text(s, "title").unwrap_or_else(|| "Trakt list".into()).into(), detail: "Trakt".into(), ..Default::default() },
            _ => {
                let (addon, kind, id) = (text(s, "addonId").unwrap_or_default(), text(s, "type").unwrap_or_default(), text(s, "catalogId").unwrap_or_default());
                let Some((m, c)) = collections::find_catalog(&self.state.manifests(), &addon, &kind, &id) else {
                    return CollectionRow { title: id.into(), detail: "This addon isn't installed".into(), ..Default::default() };
                };
                let genres = self.genre_options(s);
                let genre = text(s, "genre").unwrap_or_default();
                let picked = genres.iter().position(|g| *g == genre).unwrap_or(0) as i32;
                let options = if genres.len() > 1 { names(genres.iter().map(|g| if g.is_empty() { "All genres" } else { g })) } else { ModelRc::default() };
                CollectionRow { title: self.titled(&c.name, &c.kind).into(), detail: m.name.into(), options, picked, ..Default::default() }
            }
        }
    }

    fn genre_options(&self, s: &Value) -> Vec<String> {
        let get = |k: &str| text(s, k).unwrap_or_default();
        let found = collections::find_catalog(&self.state.manifests(), &get("addonId"), &get("type"), &get("catalogId"));
        let Some((_, c)) = found else { return vec![] };
        let any = c.required.is_empty().then(String::new);
        any.into_iter().chain(c.genres).collect()
    }

    fn edit_sources(&mut self, f: impl FnOnce(&mut Vec<Value>)) {
        let Some(d) = self.draft.as_mut() else { return };
        let Some(folder) = d.folder.and_then(|i| d.value["folders"].get_mut(i)) else { return };
        let mut all = folder_sources(folder);
        f(&mut all);
        set_sources(folder, all);
    }

    pub fn collection_action(&mut self, what: &str, i: usize) {
        match what {
            "new" if self.state.collection_rows.is_empty() && !self.state.collections.is_empty() => return self.toast("Sync, or import from Nuvio again, first"),
            "new" => self.draft = Some(Draft { value: new_collection(), ..Default::default() }),
            "edit" => self.draft = self.state.collection_rows.get(i).map(|c| Draft { value: c.clone(), ..Default::default() }),
            "delete" => {
                if i < self.state.collection_rows.len() {
                    let gone = self.state.collection_rows.remove(i);
                    self.store_collections(Change::DropCollection { id: text(&gone, "id").unwrap_or_default() });
                }
            }
            "up" if i > 0 && i < self.state.collection_rows.len() => {
                self.state.collection_rows.swap(i, i - 1);
                let order = self.state.collection_rows.iter().filter_map(|c| text(c, "id")).collect();
                self.store_collections(Change::CollectionOrder { ids: order });
            }
            "cancel" => self.draft = None,
            "save" => {
                let Some(d) = &self.draft else { return };
                if text(&d.value, "title").is_none_or(|t| t.trim().is_empty()) {
                    return self.toast("Give the collection a name first");
                }
                if list(&d.value, "folders").is_empty() {
                    return self.toast("Add at least one folder first");
                }
                let value = std::mem::take(&mut self.draft).unwrap().value;
                let change = Change::Collection { id: text(&value, "id").unwrap_or_default(), value };
                self.state.collection_rows = collections::change(std::mem::take(&mut self.state.collection_rows), std::slice::from_ref(&change));
                self.store_collections(change);
                self.toast("Collection saved");
            }
            "folder-done" => {
                let Some(d) = self.draft.as_mut() else { return };
                let named = d.folder.is_some_and(|i| text(&d.value["folders"][i], "title").is_some_and(|t| !t.trim().is_empty()));
                if !named {
                    return self.toast("Give the folder a name first");
                }
                d.folder = None;
            }
            "add-lists" | "lists-done" => {
                if let Some(d) = self.draft.as_mut() {
                    d.filter = (what == "add-lists").then(String::new);
                }
            }
            "toggle-list" => {
                let Some(source) = self.draft.as_ref().and_then(|d| d.shown.get(i).cloned()) else { return };
                self.edit_sources(|all| match all.iter().position(|s| same(s, &source)) {
                    Some(at) => drop(all.remove(at)),
                    None => all.push(source),
                });
            }
            "remove-source" => self.edit_sources(|all| {
                if i < all.len() {
                    all.remove(i);
                }
            }),
            "up-source" => self.edit_sources(|all| {
                if i > 0 && i < all.len() {
                    all.swap(i, i - 1);
                }
            }),
            _ => {
                let Some(d) = self.draft.as_mut() else { return };
                if !d.value["folders"].is_array() {
                    d.value["folders"] = json!([]);
                }
                let folders = d.value["folders"].as_array_mut().unwrap();
                match what {
                    "add-folder" => {
                        let mut folder: Value = serde_json::from_str(BLANK_FOLDER).unwrap();
                        folder["id"] = json!(new_id());
                        folders.push(folder);
                        d.folder = Some(folders.len() - 1);
                    }
                    "edit-folder" if i < folders.len() => d.folder = Some(i),
                    "delete-folder" if i < folders.len() => drop(folders.remove(i)),
                    "up-folder" if i > 0 && i < folders.len() => folders.swap(i, i - 1),
                    _ => {}
                }
            }
        }
        self.show_collections();
    }

    fn store_collections(&mut self, change: Change) {
        self.state.collections = collections::parse(&json!(self.state.collection_rows));
        self.change(|s| s.queue(change));
        self.flush();
        self.rebuild_home();
    }

    pub fn collection_field(&mut self, name: &str, value: &str) {
        let Some(d) = self.draft.as_mut() else { return };
        if name == "filter" {
            d.filter = Some(value.into());
            return self.show_collections();
        }
        let target = match d.folder {
            Some(i) => &mut d.value["folders"][i],
            None => &mut d.value,
        };
        let Some(row) = target.as_object_mut() else { return };
        match (name, value) {
            ("title", _) => drop(row.insert(name.into(), json!(value))),
            ("pinToTop" | "showAllTab" | "hideTitle", _) => drop(row.insert(name.into(), json!(value == "true"))),
            (_, "") => drop(row.remove(name)),
            _ => drop(row.insert(name.into(), json!(value.trim()))),
        }
        if matches!(name, "pinToTop" | "showAllTab" | "hideTitle" | "viewMode" | "tileShape") {
            self.show_collections();
        }
    }

    pub fn pick_source_option(&mut self, i: usize, option: usize) {
        let Some(f) = self.draft.as_ref().and_then(|d| Some(&d.value["folders"][d.folder?])) else { return };
        let Some(source) = folder_sources(f).get(i).cloned() else { return };
        let tmdb = text(&source, "provider").is_some_and(|p| p.eq_ignore_ascii_case("tmdb"));
        let (key, value) = if tmdb { ("sortBy", SORTS.get(option).map(|s| s.0.to_string())) } else { ("genre", self.genre_options(&source).into_iter().nth(option)) };
        self.edit_sources(|all| match value.filter(|v| !v.is_empty()) {
            Some(v) => all[i][key] = json!(v),
            None => drop(all[i].as_object_mut().and_then(|o| o.remove(key))),
        });
        self.show_collections();
    }

    pub fn add_tmdb_source(&mut self, kind: usize, link: &str, name: &str, series: bool) -> bool {
        let Some((what, label)) = TMDB_KINDS.get(kind) else { return false };
        let id = tmdb_number(link);
        if id.is_none() && *what != "DISCOVER" {
            self.toast("Paste a TMDB link or its number");
            return false;
        }
        let series = *what == "NETWORK" || (series && !matches!(*what, "LIST" | "COLLECTION"));
        let sort = if matches!(*what, "LIST" | "COLLECTION") { "original" } else { "popularity.desc" };
        let title = if name.trim().is_empty() { label } else { name.trim() };
        let mut source = json!({"provider": "tmdb", "tmdbSourceType": what, "title": title, "mediaType": if series { "TV" } else { "MOVIE" }, "sortBy": sort});
        if let Some(id) = id {
            source["tmdbId"] = json!(id);
        }
        self.edit_sources(|all| all.push(source));
        self.show_collections();
        true
    }
}

pub fn connect(ui: &crate::App) {
    use crate::core::with;
    ui.set_tmdb_kinds(names(TMDB_KINDS.iter().map(|k| k.1)));
    ui.on_open_collections(|| with(Core::show_collections));
    ui.on_collection_action(|what, i| with(|c| c.collection_action(&what, i as usize)));
    ui.on_collection_field(|name, value| with(|c| c.collection_field(&name, &value)));
    ui.on_pick_source_option(|i, option| with(|c| c.pick_source_option(i as usize, option as usize)));
    ui.on_add_tmdb_source(|kind, link, name, series| {
        let mut added = false;
        with(|c| added = c.add_tmdb_source(kind as usize, &link, &name, series));
        added
    });
}
