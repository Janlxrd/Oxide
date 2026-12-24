use crate::core::{Core, post, with};
use crate::{App, Page, chrome};
use nuvio::outside;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::WindowEvent;
use windows::Win32::Foundation::RECT;
use winit::window::{ResizeDirection, WindowLevel};

pub struct Before {
    place: RECT,
    maximized: bool,
}

pub fn watch_pointer(ui: &App) {
    let weak = ui.as_weak();
    ui.on_show_pointer(move |on| {
        if let Some(ui) = weak.upgrade() {
            ui.window().with_winit_window(|w| w.set_cursor_visible(on));
        }
    });
    let weak = ui.as_weak();
    let last = Cell::new(PhysicalPosition::new(-1.0, -1.0));
    ui.window().on_winit_window_event(move |window, event| {
        if let Some(ui) = weak.upgrade().filter(|_| matches!(event, WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Focused(_))) {
            window.with_winit_window(|w| chrome::attach(&ui, w));
        }
        let stirred = match event {
            WindowEvent::CursorMoved { position, .. } => last.replace(*position) != *position,
            WindowEvent::Focused(on) => *on,
            _ => false,
        };
        if let Some(ui) = weak.upgrade().filter(|ui| stirred && ui.get_page() == Page::Player) {
            ui.set_stirs(ui.get_stirs().wrapping_add(1));
        }
        EventResult::Propagate
    });
}

impl Core {
    pub fn toggle_pip(&mut self) {
        if let Some(before) = self.before_pip.take() {
            chrome::set_bare(false);
            self.ui.set_pip(false);
            self.ui.set_controls(true);
            let ui = self.ui.clone_strong();
            slint::Timer::single_shot(Duration::from_millis(60), move || {
                ui.window().with_winit_window(|w| {
                    w.set_decorations(true);
                    chrome::put(before.place);
                    w.set_maximized(before.maximized);
                });
            });
            return;
        }
        if self.ui.get_page() != Page::Player {
            return;
        }
        self.ui.set_full(false);
        self.ui.set_panel(0);
        self.ui.set_controls(false);
        self.ui.set_pip(true);
        let shape = self.video_shape();
        self.before_pip = self.ui.window().with_winit_window(|w| {
            w.set_fullscreen(None);
            let maximized = w.is_maximized();
            w.set_maximized(false);
            let before = Before { place: chrome::place(), maximized };
            chrome::set_bare(true);
            w.set_decorations(false);
            w.set_min_inner_size(Some(PhysicalSize::new(240, 135)));
            w.set_window_level(WindowLevel::AlwaysOnTop);
            if let Some(m) = w.current_monitor() {
                let (width, gap) = (m.size().width as f64 / 4.0, 24.0 * m.scale_factor());
                let size = PhysicalSize::new(width as u32, (width / shape) as u32);
                let _ = w.request_inner_size(size);
                w.set_outer_position(PhysicalPosition::new(
                    m.position().x + m.size().width as i32 - size.width as i32 - gap as i32,
                    m.position().y + m.size().height as i32 - size.height as i32 - gap as i32 - (48.0 * m.scale_factor()) as i32,
                ));
            }
            before
        });
    }

    pub fn show_players(&mut self) {
        let mut all = outside::installed();
        let chosen = PathBuf::from(&self.state.outside);
        if !self.state.outside.is_empty() && !all.contains(&chosen) {
            all.push(chosen.clone());
        }
        let names: Vec<SharedString> = ["Oxide".into()].into_iter().chain(all.iter().map(|p| outside::name(p).into())).chain(["Another program...".into()]).collect();
        self.ui.set_play_in(ModelRc::new(VecModel::from(names)));
        self.ui.set_play_in_picked(all.iter().position(|p| *p == chosen).map_or(0, |i| i as i32 + 1));
        self.players = all;
    }

    fn pick_player(&mut self, i: usize) {
        if i > self.players.len() {
            std::thread::spawn(|| {
                let picked = outside::choose();
                post(move |c| {
                    if let Some(path) = picked {
                        c.change(|s| s.outside = path.to_string_lossy().into_owned());
                    }
                    c.show_players();
                });
            });
            return;
        }
        let player = i.checked_sub(1).and_then(|i| self.players.get(i)).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        self.change(|s| s.outside = player);
        self.show_players();
    }

    pub fn other_player(&self) -> Option<PathBuf> {
        let chosen = Some(PathBuf::from(&self.state.outside)).filter(|p| p.is_file());
        chosen.or_else(|| self.players.iter().find(|p| p.is_file()).cloned())
    }

    pub fn open_outside(&mut self, id: u64, player: PathBuf, url: &str, headers: &[(String, String)], start_ms: i64) {
        let title = self.target.as_ref().map(|t| format!("{} {}", t.meta.name, t.episode()).trim().to_string()).unwrap_or_default();
        let opened = outside::arguments(&player, url, headers, start_ms, &title).and_then(|a| outside::open(&player, &a));
        match opened {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let began = Instant::now();
                    let _ = child.wait();
                    if began.elapsed() > Duration::from_secs(10) {
                        post(move |c| c.outside_closed(id));
                    }
                });
            }
            Err(e) => {
                self.outside = None;
                self.toast(format!("Couldn't open {}: {e}", outside::name(&player)));
                self.stop_engines();
            }
        }
    }

    fn outside_closed(&mut self, id: u64) {
        if self.outside.take_if(|o| o.0 == id).is_some() {
            self.stop_engines();
        }
    }
}

pub fn connect(ui: &crate::App) {
    chrome::connect(ui);
    ui.on_toggle_pip(|| with(Core::toggle_pip));
    ui.on_pick_player(|i| with(|c| c.pick_player(i as usize)));
    ui.on_list_lines(|| with(Core::list_lines));
    ui.on_pick_line(|i| with(|c| c.pick_line(i as usize)));
    let weak = ui.as_weak();
    ui.on_drag_window(move |resize| {
        let Some(ui) = weak.upgrade() else { return };
        ui.window().with_winit_window(|w| if resize { w.drag_resize_window(ResizeDirection::SouthEast) } else { w.drag_window() });
    });
}
