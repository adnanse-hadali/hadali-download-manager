//! The settings window.
use crate::{Settings, SettingsWindow, Ui, choose_folder, close, path_text, with};
use hdm_core::{Buttons, Colours};
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, SharedString, VecModel};
use std::path::PathBuf;

impl Ui {
    pub fn open_settings(&mut self, page: Option<i32>) {
        if let Some(open) = &self.settings {
            page.iter().for_each(|p| open.set_page(*p));
            present!(open);
            return;
        }
        let Ok(window) = SettingsWindow::new() else { return };
        let s = self.core.settings();
        let queues = self.core.queues();
        window.set_page(page.unwrap_or(0));
        window.set_version(env!("CARGO_PKG_VERSION").into());
        window.set_folder(path_text(&s.folder));
        window.set_categories(s.categories);
        window.set_connections(s.connections as i32);
        window.set_files(s.files_at_once as i32);
        window.set_videos(s.videos_at_once as i32);
        window.set_players(s.players as i32);
        window.set_limit((s.speed_limit / 1000) as i32);
        window.set_ask(s.ask);
        window.set_without_asking(s.only_queue as i32);
        window.set_preload(s.preload);
        window.set_ask_queue(s.ask_queue);
        window.set_queues(ModelRc::new(VecModel::from(queues.iter().map(|q| q.name.as_str().into()).collect::<Vec<SharedString>>())));
        window.set_later_queue(queues.iter().position(|q| q.id == s.later_queue).unwrap_or(0) as i32);
        window.set_show_progress(s.show_progress);
        window.set_show_done(s.show_done);
        window.set_show_in_queue(s.show_in_queue);
        window.set_catch(s.catch);
        window.set_skip(s.skip.join(", ").into());
        window.set_min_size((s.min_size / 1000) as i32);
        window.set_button_player(s.button_player);
        window.set_button_preview(s.button_preview);
        window.set_button_sites(s.button_sites);
        window.set_buttons(s.buttons as i32);
        window.set_colours(s.colours as i32);
        let names = self.core.browser_names();
        window.set_browsers(if names.is_empty() { "No browser is connected at the moment.".into() } else { format!("Connected now: {}", names.join(", ")).into() });
        let cancel = || {
            with(|ui| {
                ui.settings = close(ui.settings.take());
                ui.dress(); // takes a tried look back
            })
        };
        window.on_cancel(cancel);
        window.window().on_close_requested(move || {
            cancel();
            CloseRequestResponse::HideWindow
        });
        window.on_quit(|| drop(slint::quit_event_loop()));
        window.on_changed_look(|| {
            with(|ui| {
                if let Some(w) = &ui.settings {
                    ui.look(w.get_buttons(), w.get_colours());
                }
            })
        });
        window.on_browse(|| {
            with(|ui| {
                let Some(window) = &ui.settings else { return };
                choose_folder(window.get_folder(), |ui, folder| ui.settings.iter().for_each(|w| w.set_folder(folder.clone())));
            })
        });
        window.on_connect(|| with(Ui::open_connect));
        window.on_save(|| with(|ui| ui.save_settings()));
        present!(window);
        self.settings = Some(window);
    }

    fn save_settings(&mut self) {
        let Some(w) = self.settings.take() else { return };
        let skip = w.get_skip().split([',', ' ', ';']).map(|e| e.trim().trim_start_matches('.').to_lowercase()).filter(|e| !e.is_empty()).collect();
        let old = self.core.settings();
        let later_queue = self.core.queues().get(w.get_later_queue().max(0) as usize).map_or(old.later_queue, |q| q.id);
        self.core.set_settings(Settings {
            folder: PathBuf::from(w.get_folder().as_str()),
            categories: w.get_categories(),
            connections: w.get_connections() as usize,
            files_at_once: w.get_files() as usize,
            videos_at_once: w.get_videos() as usize,
            players: w.get_players() as usize,
            speed_limit: w.get_limit() as u64 * 1000,
            ask: w.get_ask(),
            only_queue: w.get_without_asking() == 1,
            preload: w.get_preload(),
            ask_queue: w.get_ask_queue(),
            later_queue,
            show_progress: w.get_show_progress(),
            show_done: w.get_show_done(),
            show_in_queue: w.get_show_in_queue(),
            catch: w.get_catch(),
            skip,
            min_size: w.get_min_size() as u64 * 1000,
            button_player: w.get_button_player(),
            button_preview: w.get_button_preview(),
            button_sites: w.get_button_sites(),
            buttons: [Buttons::Both, Buttons::Icons, Buttons::Names][w.get_buttons().clamp(0, 2) as usize],
            colours: [Colours::System, Colours::Light, Colours::Dark][w.get_colours().clamp(0, 2) as usize],
            ..old
        });
        close(Some(w));
        self.dress();
    }
}
