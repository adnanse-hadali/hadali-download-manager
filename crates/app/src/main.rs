#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! The windows of Hadali Download Manager. Everything that is not a window lives in `hdm-core`.
mod browsers;
mod text;

use hdm_core::protocol::{Codec, FromBrowser, ToBrowser, write_frame};
use hdm_core::{Core, Event, Item, Live, Phase, Settings, category, data_dir, link};
use slint::{CloseRequestResponse, ComponentHandle, SharedString, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;
use text::{Address, address, size, time};

slint::include_modules!();

/// Shows a window in front of the others. Our program is in the background at that moment, and systems let such windows open
/// behind the active one, where nobody sees them.
macro_rules! present {
    ($window:expr) => {{
        let window = &$window;
        window.global::<crate::Theme>().set_mode(crate::COLOURS.get());
        window.set_front(true);
        #[cfg(target_os = "linux")]
        crate::lift(window.window());
        let _ = window.show();
        window.window().set_minimized(false);
        // The window gets its place a moment after this, sooner or later depending on the computer.
        #[cfg(windows)]
        for wait in [0, 40, 200] {
            let weak = window.as_weak();
            slint::Timer::single_shot(std::time::Duration::from_millis(wait), move || {
                if let Some(window) = weak.upgrade() {
                    crate::fit(window.window());
                }
            });
        }
        let weak = window.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(600), move || {
            if let Some(window) = weak.upgrade() {
                window.set_front(false);
            }
        });
    }};
}

/// Windows opens each new window a little further down, at last behind the taskbar. This moves it back into the free area.
#[cfg(windows)]
fn fit(window: &slint::Window) {
    settle(window, false);
}

/// `corner`: to the bottom right, where a window that stays in front covers the least of the others.
#[cfg(windows)]
fn settle(window: &slint::Window, corner: bool) {
    use windows_sys::Win32::{Foundation::POINT, Graphics::Gdi};
    if window.is_maximized() {
        return;
    }
    let (at, inner, scale) = (window.position(), window.size(), window.scale_factor());
    let mut info = Gdi::MONITORINFO { cbSize: size_of::<Gdi::MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: `info` is a valid MONITORINFO with its size filled in, and lives longer than the call.
    if unsafe { Gdi::GetMonitorInfoW(Gdi::MonitorFromPoint(POINT { x: at.x, y: at.y }, Gdi::MONITOR_DEFAULTTONEAREST), &mut info) } == 0 {
        return;
    }
    // The size is without title bar and borders.
    let (width, height) = (inner.width as i32 + (16.0 * scale) as i32, inner.height as i32 + (40.0 * scale) as i32);
    let free = info.rcWork;
    let (right, bottom) = (free.right - width, free.bottom - height);
    let (x, y) = if corner { (right, bottom) } else { (at.x.min(right), at.y.min(bottom)) };
    let (x, y) = (x.max(free.left), y.max(free.top));
    if (x, y) != (at.x, at.y) {
        window.set_position(slint::PhysicalPosition::new(x, y));
    }
}

/// Wayland lets only new windows come to the front. So one that is open behind others is closed and opened again.
#[cfg(target_os = "linux")]
fn lift(window: &slint::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::winit_030::WinitWindowAccessor;
    let behind = |w: &slint::winit_030::winit::window::Window| !w.has_focus() && matches!(w.window_handle().map(|h| h.as_raw()), Ok(RawWindowHandle::Wayland(_)));
    if window.is_visible() && window.with_winit_window(behind) == Some(true) {
        let _ = window.hide();
    }
}

mod connect;
mod custom;
mod drops;
mod list;
mod playlist;
mod progress;
mod queues;
mod reading;
mod settings;
mod start;
mod tray;

pub struct Ui {
    core: Arc<Core>,
    main: MainWindow,
    list: list::List,
    /// Start windows. Files have their own number, videos (which are not in the list yet) a negative one.
    starts: BTreeMap<i64, start::Start>,
    later: Option<(LaterWindow, i64, Vec<i64>)>,
    progress: BTreeMap<i64, progress::Progress>,
    done: BTreeMap<i64, DoneWindow>,
    /// Downloads that a queue has started. They come without windows unless the user wants them.
    by_queue: HashSet<i64>,
    /// The start window opens when the browser has read this video.
    wanted: Option<String>,
    add: Option<AddWindow>,
    remove: Option<RemoveWindow>,
    settings: Option<SettingsWindow>,
    queues: Option<queues::Queues>,
    playlist: Option<playlist::Playlist>,
    custom: Option<custom::Custom>,
    connect: Option<connect::Connect>,
    symbol: Option<tray::Symbol>,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    /// 0 like the system, 1 light, 2 dark. Each window has its own copy, set when it opens.
    static COLOURS: Cell<i32> = const { Cell::new(0) };
}

/// Runs `job` with the windows. Calls that arrive while another one is running are done right after it.
pub fn with(job: impl FnOnce(&mut Ui) + 'static) {
    // The timer runs in the event loop, after the current call has ended.
    Timer::single_shot(Duration::ZERO, move || UI.with(|ui| ui.borrow_mut().as_mut().map(job).unwrap_or_default()));
}

/// From another thread.
fn send(job: impl FnOnce(&mut Ui) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || UI.with(|ui| ui.borrow_mut().as_mut().map(job).unwrap_or_default()));
}

/// The system's folder window. It has its own thread, so ours stay alive meanwhile.
pub fn choose_folder(now: SharedString, done: impl FnOnce(&mut Ui, SharedString) + Send + 'static) {
    std::thread::spawn(move || {
        if let Some(folder) = rfd::FileDialog::new().set_title("Choose a folder").set_directory(now.as_str()).pick_folder() {
            send(move |ui| done(ui, folder.to_string_lossy().as_ref().into()));
        }
    });
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    if args.iter().any(|a| a.starts_with("chrome-extension://") || a == browsers::FIREFOX) {
        let start = |_apart: u32| {
            let mut command = std::process::Command::new(std::env::current_exe()?);
            command.arg("--hidden").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut command, 0x8 | _apart);
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            command.spawn().map(drop)
        };
        // On its own, not a part of the browser. Where Windows forbids that, it starts all the same and may end with the browser.
        runtime.block_on(link::relay(&data_dir(), browsers::caller(), || start(0x0100_0000).or_else(|_| start(0))));
    }
    // Tells the browsers where the program is. At each start, because browsers and the program can move in and out.
    if let Ok(program) = std::env::current_exe()
        && let Err(e) = std::fs::create_dir_all(data_dir()).and_then(|()| browsers::connect(&program, &data_dir()))
    {
        eprintln!("browsers: {e}");
    }
    if args.iter().any(|a| a == "--connect") {
        return;
    }
    // Hundreds of links that are added together change the list hundreds of times. Looking at it once is enough.
    static CHANGED: AtomicBool = AtomicBool::new(false);
    let tell = |event| {
        if !matches!(event, Event::Changed) {
            send(move |ui| ui.event(event));
        } else if !CHANGED.swap(true, Relaxed) {
            send(move |ui| {
                CHANGED.store(false, Relaxed);
                ui.event(event);
            });
        }
    };
    let core = match runtime.block_on(Core::start(&data_dir(), tell)) {
        Ok(core) => core,
        Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::AddrInUse) => {
            // Already running: ask it to show itself.
            runtime.block_on(async {
                if let Ok(stream) = link::connect(&data_dir()).await {
                    let _ = write_frame(&mut &stream, &serde_json::to_vec(&FromBrowser::Show).unwrap_or_default()).await;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            });
            return;
        }
        Err(e) => {
            rfd::MessageDialog::new().set_title("Hadali Download Manager").set_description(format!("The app cannot start: {e}")).show();
            std::process::exit(1);
        }
    };
    let _inside = runtime.enter();
    // Links the windows with the entry (and icon) in the system's app menu. Works only once the window system is chosen.
    if let Err(e) = slint::BackendSelector::new().select().and_then(|()| slint::set_xdg_app_id("hadali.hdm")) {
        eprintln!("app id: {e}");
    }
    let mut ui = Ui::new(core.clone()).expect("window");
    if !args.iter().any(|a| a == "--hidden") {
        present!(ui.main);
        // An open browser needs a moment to find the program again.
        Timer::single_shot(Duration::from_secs(4), || with(Ui::first_steps));
    }
    tray::start(&mut ui);
    UI.with(|u| *u.borrow_mut() = Some(ui));
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(400), || with(|ui| ui.refresh()));
    slint::run_event_loop_until_quit().expect("event loop");
    UI.with(|u| drop(u.borrow_mut().take()));
    runtime.block_on(core.shut_down());
    std::process::exit(0);
}

fn codec(form: i32) -> Codec {
    [Codec::Best, Codec::Mp4, Codec::Sound][form.clamp(0, 2) as usize]
}

/// Which symbol a file gets.
fn kind(name: &str) -> i32 {
    ["Other", "Videos", "Music", "Pictures", "Documents", "Compressed", "Programs"].iter().position(|c| *c == category(name)).unwrap_or(0) as i32
}

/// Opens a finished file or its folder. Gives back what went wrong.
fn open_item(core: &Core, id: i64, folder: bool) -> Result<(), &'static str> {
    let (item, _) = core.item(id).ok_or("The download is no longer in the list.")?;
    if !item.path().exists() {
        return Err("The file was moved or deleted.");
    }
    let target = if folder { item.folder.clone() } else { item.path() };
    open::that_detached(target).map_err(|_| "No program is set up to open this.")
}

fn path_text(path: &Path) -> SharedString {
    path.to_string_lossy().as_ref().into()
}

/// Only the server: the full address may contain private keys.
fn server(url: &str) -> &str {
    url.split('/').nth(2).unwrap_or("").rsplit('@').next().unwrap_or("")
}

impl Ui {
    fn new(core: Arc<Core>) -> Result<Self, slint::PlatformError> {
        COLOURS.set(core.settings().colours as i32);
        let main = MainWindow::new()?;
        let list = list::List::new(&main);
        let mut ui = Self {
            core,
            main,
            list,
            starts: BTreeMap::new(),
            later: None,
            progress: BTreeMap::new(),
            done: BTreeMap::new(),
            by_queue: HashSet::new(),
            wanted: None,
            add: None,
            remove: None,
            settings: None,
            queues: None,
            playlist: None,
            custom: None,
            connect: None,
            symbol: None,
        };
        ui.dress();
        ui.refresh();
        Ok(ui)
    }

    /// Colours and kind of buttons as in the settings.
    fn dress(&self) {
        let settings = self.core.settings();
        self.look(settings.buttons as i32, settings.colours as i32);
    }

    fn look(&self, buttons: i32, colours: i32) {
        COLOURS.set(colours);
        self.main.set_look(buttons);
        self.main.global::<Theme>().set_mode(colours);
        self.settings.iter().for_each(|w| w.global::<Theme>().set_mode(colours));
        self.queues.iter().for_each(|w| w.window.global::<Theme>().set_mode(colours));
        self.playlist.iter().for_each(|w| w.window.global::<Theme>().set_mode(colours));
        self.custom.iter().for_each(|w| w.window.global::<Theme>().set_mode(colours));
        self.progress.values().for_each(|w| w.window.global::<Theme>().set_mode(colours));
    }

    fn show(&mut self) {
        self.main.set_message("".into());
        present!(self.main);
        self.refresh();
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Changed | Event::Browser(_) => self.refresh(),
            Event::Show => self.show(),
            Event::AskFile(id) => self.ask_file(id),
            Event::AskVideo(video) => self.ask_video(video),
            Event::AskSite(site) => self.ask_site(site),
            Event::AskPlaylist(url) => self.open_playlist(&url),
            Event::Started { id, by_queue } => self.started(id, by_queue),
            Event::Finished(id) => self.finished(id),
            Event::Failed(_) => self.refresh(),
            Event::VideoRead(video) => {
                if self.wanted.as_ref() == Some(&video.id) {
                    self.wanted = None;
                    self.ask_video(video);
                } else if let Some(key) = self.waits_for(&video.id) {
                    self.answer(key, video);
                } else {
                    self.custom.iter_mut().for_each(|c| c.video_read(&self.core, &video));
                    if let Some(playlist) = &mut self.playlist {
                        playlist.video_read(&self.core, video);
                    }
                }
            }
            Event::LinkRead { url, answer } => self.custom.iter_mut().for_each(|c| c.link_read(&self.core, &url, answer.clone())),
            Event::Playlist { list, title, videos, error, last } => {
                let core = self.core.clone();
                if let Some(custom) = self.custom.as_mut().filter(|c| c.waits_for(&list)) {
                    custom.arrived(&core, &list, videos, error, last);
                } else if let Some(playlist) = &mut self.playlist {
                    playlist.arrived(&core, title, videos, error, last);
                }
            }
        }
    }

    fn refresh(&mut self) {
        self.collect_minimised();
        let items = self.core.items();
        self.refresh_starts(&items);
        self.refresh_progress(&items);
        self.refresh_queues(&items);
        self.refresh_tray(&items);
        let busy = self.playlist.as_mut().is_some_and(|p| p.tick(&self.core));
        if let Some(custom) = &mut self.custom {
            custom.tick(&self.core, busy);
        }
        self.refresh_connect();
        if self.main.window().is_visible() {
            self.refresh_list(&items);
        }
    }

    fn open(&self, id: i64, folder: bool) -> Result<(), &'static str> {
        open_item(&self.core, id, folder)
    }

    fn ask_address(&mut self) {
        if let Some(open) = &self.add {
            present!(open);
            return;
        }
        let Ok(window) = AddWindow::new() else { return };
        window.on_cancel(|| with(|ui| ui.add = close(ui.add.take())));
        window.window().on_close_requested(|| {
            with(|ui| ui.add = close(ui.add.take()));
            CloseRequestResponse::HideWindow
        });
        window.on_accept(|| {
            with(|ui| {
                let Some(window) = &ui.add else { return };
                let result = match address(&window.get_url()) {
                    Address::Playlist(url) => {
                        ui.add = close(ui.add.take());
                        return ui.open_playlist(&url);
                    }
                    Address::Video(id) => {
                        ui.wanted = Some(id.clone());
                        if ui.core.ask_browser(ToBrowser::ReadVideo { id }) { Ok(()) } else { Err(no_browser(&ui.core).to_string()) }
                    }
                    Address::File(url) => ui.core.ask_file(&url).map(drop),
                };
                match result {
                    Ok(()) => ui.add = close(ui.add.take()),
                    Err(e) => window.set_error(e.into()),
                }
            })
        });
        present!(window);
        // An address that was copied before is most likely the one the user means.
        window.invoke_paste();
        if !["http://", "https://"].iter().any(|s| window.get_url().trim().starts_with(s)) || window.get_url().trim().contains(char::is_whitespace) {
            window.set_url("".into());
        }
        self.add = Some(window);
    }

    fn open_playlist(&mut self, url: &str) {
        if self.playlist.is_none() {
            self.playlist = playlist::Playlist::new(&self.core).ok();
        }
        if let Some(playlist) = &mut self.playlist {
            playlist.show(&self.core, url);
        }
    }
}

/// Why nothing can be asked of YouTube now.
pub fn no_browser(core: &Core) -> &'static str {
    if core.browser_names().is_empty() {
        "Your browser is not connected. Please open the browser that has the HDM extension, then try again."
    } else {
        "The extension in your browser leaves YouTube out. The one that came with HDM can do it: Settings, “Connect a browser…”."
    }
}

/// Hides a window and lets go of it.
fn close<T: ComponentHandle>(window: Option<T>) -> Option<T> {
    if let Some(window) = window {
        let _ = window.hide();
    }
    None
}

/// Changes only the rows that differ, so the list does not jump while it is read.
pub fn update<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    use slint::Model;
    while model.row_count() > rows.len() {
        model.remove(model.row_count() - 1);
    }
    for (i, row) in rows.into_iter().enumerate() {
        match model.row_data(i) {
            None => model.push(row),
            Some(old) if old != row => model.set_row_data(i, row),
            _ => {}
        }
    }
}
