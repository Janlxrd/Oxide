#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

mod chrome;
mod core;
mod details;
mod editor;
mod folder;
mod general;
mod home;
mod offline;
mod playback;
mod schedule;
mod screen;
mod sources;
mod transfer;

use crate::core::{Core, with};
use nuvio::startup;
use nuvio::store::State;
use slint::ComponentHandle;
use slint::winit_030::winit::{dpi::PhysicalPosition, platform::windows::WindowAttributesExtWindows};

fn main() -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build()?;
    let testing = std::env::var_os("NUVIO_RS_OFFSCREEN").is_some();
    slint::BackendSelector::new()
        .require_opengl()
        .with_winit_window_attributes_hook(move |w| {
            let w = w.with_transparent(false);
            if testing { w.with_active(false).with_skip_taskbar(true).with_position(PhysicalPosition::new(-6000, 0)) } else { w }
        })
        .select()?;
    let ui = App::new()?;
    let dir = nuvio::store::data_dir();
    let hidden = std::env::args().any(|a| a == startup::HIDDEN);
    let Some(first) = startup::First::claim(&dir, hidden) else { return Ok(()) };
    let state = State::load(&dir);
    playback::attach(&ui)?;
    Core::install(ui.clone_strong(), rt.handle().clone(), dir, state)?;
    wire(&ui);
    with(Core::start);
    screen::watch_pointer(&ui);
    ui.window().set_size(slint::LogicalSize::new(1280., 760.));
    ui.window().set_maximized(!testing);
    first.watch(|| {
        let _ = slint::invoke_from_event_loop(general::open_window);
    });
    let mut quiet = false;
    with(|c| {
        c.hidden = hidden && c.tray.is_some();
        quiet = c.hidden;
    });
    if !quiet {
        ui.show()?;
    }
    slint::run_event_loop_until_quit()?;
    with(|c| c.shut_down());
    playback::detach();
    rt.shutdown_timeout(std::time::Duration::from_secs(1));
    Ok(())
}

fn wire(ui: &App) {
    general::connect(ui);
    screen::connect(ui);
    ui.on_nav(|p| with(|c| c.nav(p)));
    ui.on_back(|| with(Core::back));
    ui.on_open(|p| with(|c| c.open(&p.kind, &p.id, &p.title)));
    ui.on_resume(|p| with(|c| c.resume(p)));
    ui.on_edit_row(|a, i, t| with(|c| c.edit_row(&a, i as usize, &t)));
    ui.on_set_home(|w, v| with(|c| c.set_home(&w, v)));
    ui.on_open_calendar(|| with(Core::open_calendar));
    ui.on_turn_month(|by| with(|c| c.turn_month(by)));
    ui.on_pick_day(|d| with(|c| c.pick_day(d)));
    ui.on_more(|i| with(|c| c.open_grid(i as usize)));
    ui.on_home_scrolled(|a, n| with(|c| c.home_visible(a, n)));
    ui.on_hero_open(|| with(Core::open_hero));
    ui.on_hero_pick(|i| with(|c| c.show_hero(i as usize)));
    ui.on_discover(|k, l, g| with(|c| c.discover(k as usize, l as usize, g as usize)));
    ui.on_library_more(|i| with(|c| c.open_saved(i as usize)));
    ui.on_sort_library(|i| with(|c| c.sort_library(i)));
    ui.on_show_sources(|| with(Core::show_sources));
    ui.on_reload_streams(|| with(Core::reload_streams));
    ui.on_grid_load(|| with(Core::load_grid));
    ui.on_pick_folder_tab(|i| with(|c| c.pick_tab(i as usize)));
    ui.on_open_shelf(|i| with(|c| c.open_shelf(i as usize)));
    ui.on_set_tmdb_key(|k| with(|c| c.set_tmdb_key(&k)));
    ui.on_set_ratings_key(|k| with(|c| c.set_ratings_key(&k)));
    ui.on_set_poster_source(|link| {
        let mut saved = false;
        with(|c| saved = c.set_poster_source(&link));
        saved
    });
    ui.on_edit_section(|what, i| with(|c| c.edit_section(&what, i as usize)));
    ui.on_search(|q| with(|c| c.search(q.trim())));
    ui.on_open_maker(|label, name| with(|c| c.open_maker(&label, &name)));
    ui.on_set_shuffle(|i| with(|c| c.set_shuffle(i)));
    ui.on_open_cast(|i| with(|c| c.open_cast(i as usize)));
    ui.on_open_trailer(|i| with(|c| c.open_trailer(i as usize)));
    ui.on_play_details(|| with(Core::play_details));
    ui.on_toggle_library(|| with(Core::toggle_library));
    ui.on_toggle_season_view(|| with(|c| c.toggle_season_view()));
    ui.on_pick_season(|i| with(|c| c.show_season(i as usize)));
    ui.on_play_episode(|id| with(|c| c.play_episode(&id)));
    ui.on_pick_stream(|i| with(|c| c.pick_stream(i as usize)));
    ui.on_open_downloads(|| with(Core::open_downloads));
    ui.on_open_folder(|| with(Core::open_folder));
    ui.on_pick_download(|id| with(|c| c.pick_download(&id)));
    ui.on_download_button(|id| with(|c| c.download_button(&id)));
    ui.on_download_action(|| with(Core::pause_or_resume_all));
    ui.on_answer_delete(|v| with(|c| c.answer_delete(v)));
    ui.on_pick_addon(|i| with(|c| c.filter_streams(i)));
    ui.on_import_stremio(|| with(Core::import_stremio));
    ui.on_cancel_stremio(|| with(Core::cancel_transfer));
    ui.on_import_nuvio(|| with(Core::import_nuvio));
    ui.on_sign_in(|e, p| with(|c| c.sign_in(e.to_string(), p.to_string())));
    ui.on_sign_out(|| with(Core::sign_out));
    ui.on_sync_now(|| with(Core::sync));
    ui.on_pick_profile(|i| with(|c| c.pick_profile(i as usize)));
    ui.on_back_up(|| with(|c| c.back_up()));
    ui.on_restore_backup(|i| with(|c| c.restore_backup(i as usize)));
    ui.on_set_two_way(|v| with(|c| c.set_two_way(v)));
    ui.on_enter_pin(|p| with(|c| c.enter_pin(p.to_string())));
    ui.on_cancel_pin(|| with(Core::cancel_pin));
    ui.on_add_addon(|u| with(|c| c.add_addon(u.trim())));
    ui.on_toggle_addon(|i| with(|c| c.toggle_addon(i as usize)));
    ui.on_remove_addon(|i| with(|c| c.remove_addon(i as usize)));
    ui.on_set_hover(|v| with(|c| c.change(|s| s.no_hover = !v)));
    ui.global::<Hover>().on_load(|p| with(|c| c.hover_title(p)));
    ui.global::<Hover>().on_pick(|i| with(|c| c.pick_hover(i as usize)));
    ui.on_set_connections(|i| with(|c| c.change(|s| s.usenet.max_connections = nuvio::usenet::CONNECTIONS[i as usize])));
    ui.on_set_ahead(|i| with(|c| c.change(|s| s.usenet.read_ahead = nuvio::usenet::READ_AHEAD[i as usize])));
    ui.on_set_usenet_local(|v| with(|c| c.change(|s| s.usenet.local = v)));
    ui.on_open_provider(|i| {
        let mut form = ProviderForm::default();
        with(|c| form = c.provider_form(i));
        form
    });
    ui.on_save_provider(|f| {
        let mut error = slint::SharedString::default();
        with(|c| error = c.save_provider(f));
        error
    });
    ui.on_remove_provider(|i| with(|c| c.remove_provider(i as usize)));
    ui.on_toggle_provider(|i| with(|c| c.change(|s| s.usenet.providers[i as usize].enabled ^= true)));
    ui.on_set_auto_skip(|part, on| with(|c| c.set_auto_skip(&part, on)));
    ui.on_set_ask_watching(|v| with(|c| c.change(|s| s.ask_watching = v)));
    ui.on_set_look_up_parts(|v| with(|c| c.change(|s| s.no_skip_lookup = !v)));
    ui.on_set_sync_subs(|v| with(|c| c.change(|s| s.no_sub_sync = !v)));
    ui.on_set_autoplay(|v| with(|c| c.change(|s| s.autoplay_next = v)));
    ui.on_set_torrents(|v| with(|c| c.change(|s| s.allow_torrents = v)));
    ui.on_answer_torrents(|v| with(|c| c.answer_torrents(v)));
    ui.on_set_langs(|a, s| with(|c| c.change(|st| (st.audio_lang, st.sub_lang) = (a.trim().to_lowercase(), s.trim().to_lowercase()))));
    ui.on_set_sub_size(|v| with(|c| c.set_sub_size(v as i64)));
    ui.on_toggle_pause(|| with(Core::toggle_pause));
    ui.on_seek(|t| with(|c| c.seek(t as f64)));
    ui.on_skip(|t| with(|c| c.skip(t as f64)));
    ui.on_set_volume(|v| with(|c| c.set_volume(v as f64)));
    ui.on_pick_audio(|i| with(|c| c.pick_audio(i as i64)));
    ui.on_pick_sub(|i| with(|c| c.pick_sub(i as i64)));
    ui.on_pick_tongue(|i| with(|c| c.pick_tongue(i as usize)));
    ui.on_open_subtitles(|| with(Core::open_subtitles));
    ui.on_shift_subs(|by| with(|c| c.shift_subtitles(by as f64)));
    ui.on_shift_audio(|by| with(|c| c.shift_audio(by as f64)));
    ui.on_pick_tune(|row, option| with(|c| c.pick_tune(row as usize, option as usize)));
    ui.on_pick_chapter(|i| with(|c| c.pick_chapter(i as usize)));
    ui.on_skip_part_now(|| with(Core::skip_part));
    ui.on_flip_clock(|| with(|c| c.flip_clock()));
    ui.on_sync_to_audio(|| with(|c| c.sync_subtitles(true)));
    ui.on_controls_moved(|| with(|c| c.place_subtitles()));
    editor::connect(&ui);
    sources::connect(&ui);
    ui.on_next_episode(|| with(|c| c.next_episode(false)));
    ui.on_close_next(|| with(Core::close_next));
    ui.on_show_episodes(|| with(Core::show_player_episodes));
    ui.on_pick_player_season(|i| with(|c| c.pick_player_season(i as usize)));
    ui.on_switch_episode(|id| with(|c| c.switch_episode(&id)));
    ui.on_update_app(|| with(Core::update_app));
    let menu = ui.global::<Menu>();
    menu.on_poster(|p| with(|c| c.poster_menu(p)));
    menu.on_resume(|p| with(|c| c.continue_menu(p)));
    menu.on_episode(|id| with(|c| c.episode_menu(&id)));
    menu.on_season(|i| with(|c| c.season_menu(i as usize)));
    menu.on_stream(|i| with(|c| c.stream_menu(i as usize)));
    menu.on_download(|id| with(|c| c.download_menu(&id)));
    menu.on_pick(|i| with(|c| c.pick_menu(i as usize)));
}
