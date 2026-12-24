use crate::core::{Core, with};
use crate::{Page, SettingHit, Theme, ThemeColor, Tray};
use nuvio::theme::{THEMES, colors, parse, write};
use nuvio::{finder, startup};
use slint::winit_030::WinitWindowAccessor;
use slint::{CloseRequestResponse, Color, ComponentHandle, ModelRc, VecModel};

fn color(rgb: u32) -> Color {
    Color::from_argb_encoded(0xff00_0000 | rgb)
}

pub fn open_window() {
    let mut ui = None;
    with(|c| ui = Some(c.ui.clone_strong()));
    let Some(ui) = ui else { return };
    let _ = ui.show();
    ui.window().with_winit_window(|w| {
        w.set_visible(true);
        w.set_minimized(false);
        w.focus_window();
    });
    with(Core::came_back);
}

impl Core {
    pub fn show_general(&mut self) {
        let s = &self.state;
        let c = colors(&s.theme);
        let theme = self.ui.global::<Theme>();
        theme.set_accent(color(c.accent));
        theme.set_bright(color(c.bright));
        theme.set_on(color(c.on));
        theme.set_bg(color(if s.black { 0 } else { 0x0d0d0d }));
        let picked = if s.theme.starts_with('#') { THEMES.len() } else { THEMES.iter().position(|t| t.0 == s.theme).unwrap_or(0) };
        self.ui.set_theme_picked(picked as i32);
        self.ui.set_theme_code(write(c.accent).into());
        theme.set_black(s.black);
        self.ui.set_pure_black(s.black);
        self.ui.set_top_nav(s.top_bar);
        self.ui.set_to_tray(s.tray);
        self.ui.set_with_windows(startup::with_windows());
    }

    pub fn show_tray(&mut self) {
        if !self.state.tray {
            if let Some(tray) = self.tray.take() {
                let _ = tray.hide();
            }
            return;
        }
        if self.tray.is_some() {
            return;
        }
        let made = Tray::new().and_then(|tray| {
            tray.on_open(open_window);
            tray.on_quit(|| {
                let _ = slint::quit_event_loop();
            });
            tray.show().map(|()| tray)
        });
        match made {
            Ok(tray) => self.tray = Some(tray),
            Err(e) => {
                self.state.tray = false;
                self.toast(format!("Couldn't add the tray icon: {e}"));
            }
        }
    }

    fn pick_theme(&mut self, i: usize) {
        self.state.theme = THEMES.get(i).map_or_else(|| write(colors(&self.state.theme).accent), |t| t.0.to_string());
        self.save();
        self.show_general();
    }

    fn pick_color(&mut self, picked: Color, done: bool) {
        self.state.theme = write(picked.as_argb_encoded());
        if done {
            self.save();
        }
        self.show_general();
    }

    fn type_color(&mut self, text: &str) {
        match parse(text) {
            Some(rgb) => self.pick_color(color(rgb), true),
            None => self.toast("Enter a color like #1E88E5."),
        }
    }

    fn set_general(&mut self, what: &str, on: bool) {
        match what {
            "black" => self.state.black = on,
            "topbar" => self.state.top_bar = on,
            "tray" => {
                self.state.tray = on;
                self.show_tray();
            }
            "start" => {
                if let Err(e) = startup::set_with_windows(on) {
                    self.toast(format!("Couldn't change that: {}", e.message()));
                }
            }
            _ => return,
        }
        self.save();
        self.show_general();
    }

    fn find_setting(&self, query: &str) {
        let hits: Vec<SettingHit> = finder::find(query)
            .into_iter()
            .map(|(page, title)| SettingHit { title: title.into(), page: finder::PAGES[page].into(), category: page as i32 })
            .collect();
        self.ui.set_setting_hits(ModelRc::new(VecModel::from(hits)));
    }

    fn close_to_tray(&mut self) -> bool {
        if self.tray.is_none() {
            return false;
        }
        if self.ui.get_page() == Page::Player {
            self.back();
        }
        self.save();
        self.hidden = true;
        self.ui.window().with_winit_window(|w| w.set_visible(false));
        true
    }

    fn came_back(&mut self) {
        if !std::mem::take(&mut self.hidden) {
            return;
        }
        if self.update.is_none() {
            self.look_for_update();
        }
        if self.state.email.is_some() {
            self.sync();
        }
    }
}

pub fn connect(ui: &crate::App) {
    let themes: Vec<ThemeColor> = THEMES.iter().map(|t| ThemeColor { name: t.0.into(), color: color(t.1) }).collect();
    ui.set_themes(ModelRc::new(VecModel::from(themes)));
    ui.on_find_setting(|q| with(|c| c.find_setting(&q)));
    ui.on_pick_theme(|i| with(|c| c.pick_theme(i as usize)));
    ui.on_pick_color(|p, done| with(|c| c.pick_color(p, done)));
    ui.on_type_color(|t| with(|c| c.type_color(&t)));
    ui.on_set_general(|w, on| with(|c| c.set_general(&w, on)));
    ui.window().on_close_requested(|| {
        let mut stay = false;
        with(|c| stay = c.close_to_tray());
        if stay {
            return CloseRequestResponse::KeepWindowShown;
        }
        let _ = slint::quit_event_loop();
        CloseRequestResponse::HideWindow
    });
}
