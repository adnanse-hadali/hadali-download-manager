//! The symbol beside the clock: what is loading, without opening the main window.
use crate::{Item, Job, Live, Phase, Ui, list, update};
#[cfg(not(windows))]
use slint::ModelRc;
use slint::VecModel;
use std::rc::Rc;

type Loading<'a> = (&'a Item, Option<&'a Live>);

/// All downloads in the menu, together.
struct Sum {
    share: f64,
    size: u64,
    speed: f64,
    #[cfg(windows)]
    done: u64,
    /// Not all sizes are known.
    #[cfg(windows)]
    vague: bool,
}

fn sum(items: &[Loading]) -> Sum {
    let known = || items.iter().filter_map(|(i, _)| Some((i.done, i.size?)));
    let (done, size) = known().fold((0, 0), |(d, s), (done, size)| (d + done.min(size), s + size));
    Sum {
        share: done as f64 / size.max(1) as f64,
        size,
        speed: items.iter().filter_map(|(_, l)| Some(l.as_ref()?.speed)).sum(),
        #[cfg(windows)]
        done,
        #[cfg(windows)]
        vague: known().count() < items.len(),
    }
}

fn job(item: &Item, live: Option<&Live>) -> Job {
    let (state, sign) = match item.phase {
        Phase::Running if live.is_some_and(|l| l.waiting) => (1, "⏳"),
        Phase::Running => (0, "▶"),
        Phase::Failed => (3, "✖"),
        Phase::Queued => (1, "⏳"),
        _ => (2, "⏸"),
    };
    let speed = ["", "Waiting", "Stopped", "Failed"][state as usize];
    let (percent, speed) = (list::percent(item), if state == 0 { list::speed_text(live.map_or(0.0, |l| l.speed)) } else { speed.into() });
    let name: String = if item.name.chars().count() > 44 { item.name.chars().take(42).chain(['…']).collect() } else { item.name.clone() };
    Job {
        id: item.id as i32,
        name: item.name.as_str().into(),
        text: [sign, &percent, &speed, &name].iter().filter(|t| !t.is_empty()).copied().collect::<Vec<_>>().join("  ").into(),
        percent: percent.into(),
        progress: list::share(item) as f32,
        speed: speed.into(),
        state,
    }
}

/// A progress bar for places that can only show letters.
#[cfg(any(test, not(windows)))]
fn letters(share: f64) -> String {
    let full = (share * 12.0).round() as usize;
    "▰".repeat(full.min(12)) + &"▱".repeat(12 - full.min(12))
}

/// GNOME shows symbols at the clock only with an add-on. Without it, a window that hides there would be lost.
#[cfg(not(windows))]
static SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(not(windows))]
pub fn visible() -> bool {
    SHOWN.load(std::sync::atomic::Ordering::Relaxed)
}
#[cfg(windows)]
pub fn visible() -> bool {
    true
}

/// Asks the desktop whether something draws such symbols, and is told when that changes.
#[cfg(not(windows))]
fn watch() -> zbus::Result<()> {
    use std::sync::atomic::Ordering::Relaxed;
    const DRAWER: &str = "org.kde.StatusNotifierWatcher";
    let bus = zbus::blocking::Connection::session()?;
    let names = zbus::blocking::fdo::DBusProxy::new(&bus)?;
    let changes = names.receive_name_owner_changed_with_args(&[(0, DRAWER)])?;
    let set = |there| {
        SHOWN.store(there, Relaxed);
        if there {
            // Later it looks for a new drawer by itself, but the first time there must be one.
            crate::send(|ui| ui.symbol = ui.symbol.take().or_else(Symbol::new));
        }
    };
    set(names.name_has_owner(DRAWER.try_into()?)?);
    for change in changes {
        set(change.args()?.new_owner().is_some());
    }
    Ok(())
}

pub fn start(ui: &mut Ui) {
    #[cfg(windows)]
    {
        ui.symbol = Symbol::new();
    }
    #[cfg(not(windows))]
    {
        ui.symbol = None;
        std::thread::spawn(watch);
    }
}

pub struct Symbol {
    jobs: Rc<VecModel<Job>>,
    shown: String,
    #[cfg(not(windows))]
    menu: crate::Tray,
    #[cfg(windows)]
    icon: tray_icon::TrayIcon,
    #[cfg(windows)]
    panel: Option<panel::Panel>,
}

impl Symbol {
    #[cfg(not(windows))]
    pub fn new() -> Option<Self> {
        let (menu, jobs) = (crate::Tray::new().ok()?, Rc::new(VecModel::default()));
        menu.set_jobs(ModelRc::from(jobs.clone()));
        menu.on_show_main(|| crate::with(Ui::show));
        menu.on_show_job(|id| crate::with(move |ui| ui.show_progress(id as i64)));
        menu.on_stop_all(|| crate::with(|ui| ui.stop_all()));
        menu.on_quit(|| drop(slint::quit_event_loop()));
        menu.show().ok()?;
        Some(Self { jobs, shown: String::new(), menu })
    }

    #[cfg(windows)]
    pub fn new() -> Option<Self> {
        use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
        TrayIconEvent::set_event_handler(Some(|event| {
            if let TrayIconEvent::Click { button, button_state: MouseButtonState::Up, position, .. } = event {
                match button {
                    MouseButton::Left => crate::send(Ui::show),
                    MouseButton::Right => crate::send(move |ui| ui.open_panel(position.x as i32, position.y as i32)),
                    MouseButton::Middle => {}
                }
            }
        }));
        let icon = Icon::from_resource(1, None).ok()?;
        let icon = TrayIconBuilder::new().with_icon(icon).with_tooltip("Hadali Download Manager").build().ok()?;
        Some(Self { jobs: Rc::new(VecModel::default()), shown: String::new(), icon, panel: None })
    }

    /// Only when the words differ: the desktop builds its menu anew each time.
    fn say(&mut self, text: String) {
        if self.shown != text {
            #[cfg(not(windows))]
            self.menu.set_hint(text.replace('\n', " · ").into());
            #[cfg(windows)]
            let _ = self.icon.set_tooltip(Some(&text));
            self.shown = text;
        }
    }
}

impl Ui {
    pub fn stop_all(&mut self) {
        self.core.queues().iter().filter(|q| q.running).for_each(|q| self.core.stop_queue(q.id));
        self.core.stop(&self.all(|p| p == Phase::Running));
    }

    pub fn refresh_tray(&mut self, items: &[(Item, Option<Live>)]) {
        let Some(symbol) = &mut self.symbol else { return };
        let busy = items.iter().any(|(i, _)| i.phase == Phase::Running);
        // Only downloads whose window was minimised. The others have their window.
        let hidden = |i: &Item| self.progress.get(&i.id).is_some_and(|p| p.tray.is_some());
        let running: Vec<Loading> = items.iter().filter(|(i, _)| hidden(i)).map(|(i, l)| (i, l.as_ref())).collect();
        let sum = sum(&running);
        let percent = if sum.size > 0 { format!("{:.0}%", (sum.share * 100.0).floor()) } else { String::new() };
        let speed = list::speed_text(sum.speed);
        let count = format!("{} {}", running.len(), if running.len() == 1 { "download" } else { "downloads" });
        symbol.say(match running.len() {
            0 => "Hadali Download Manager".into(),
            _ => format!("Hadali Download Manager\n{}", [count.as_str(), &percent, &speed].iter().filter(|t| !t.is_empty()).copied().collect::<Vec<_>>().join(" · ")),
        });
        let jobs: Vec<Job> = running.iter().map(|(i, l)| job(i, *l)).collect();
        #[cfg(not(windows))]
        {
            update(&symbol.jobs, jobs);
            symbol.menu.set_busy(busy);
            symbol.menu.set_summary(if running.is_empty() && busy {
                "No download is minimised".into()
            } else if running.is_empty() {
                "Nothing is downloading".into()
            } else {
                format!("{}  {percent}  {speed}", letters(sum.share)).into()
            });
        }
        #[cfg(windows)]
        if let Some(panel) = &symbol.panel {
            update(&symbol.jobs, jobs);
            let window = &panel.window;
            window.set_busy(busy);
            window.set_progress(sum.share as f32);
            window.set_percent(percent.into());
            window.set_speed(speed.into());
            let more = if sum.vague { ", some sizes are still unknown" } else { "" };
            window.set_loaded(format!("{count} · {} of {}{more}", crate::size(sum.done), crate::size(sum.size)).into());
            window.set_can_resume(items.iter().any(|(i, _)| matches!(i.phase, Phase::Paused | Phase::Failed)));
            panel.place();
        }
    }
}

#[cfg(windows)]
mod panel {
    use super::*;
    use crate::{COLOURS, Theme, TrayWindow, close, with};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::{CloseRequestResponse, ComponentHandle, ModelRc, PhysicalPosition, Timer};
    use std::cell::Cell;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{HWND, POINT};
    use windows_sys::Win32::Graphics::{Dwm, Gdi};
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;

    /// The window that opens with a right click on the symbol.
    pub struct Panel {
        pub window: TrayWindow,
        /// Where the mouse was.
        at: POINT,
        height: Cell<f32>,
    }

    fn handle(window: &slint::Window) -> Option<HWND> {
        let handle = window.window_handle();
        match handle.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
            _ => None,
        }
    }

    impl Panel {
        /// Above the mouse and inside the free area of its screen. Follows when a download comes or goes.
        pub fn place(&self) {
            let window = self.window.window();
            let height = self.window.get_wish();
            if self.height.replace(height) != height {
                self.put(window, height);
            }
        }

        fn put(&self, window: &slint::Window, height: f32) {
            let mut info = Gdi::MONITORINFO { cbSize: size_of::<Gdi::MONITORINFO>() as u32, ..Default::default() };
            // SAFETY: `info` is a valid MONITORINFO with its size filled in, and lives longer than the call.
            if unsafe { Gdi::GetMonitorInfoW(Gdi::MonitorFromPoint(self.at, Gdi::MONITOR_DEFAULTTONEAREST), &mut info) } == 0 {
                return;
            }
            let (free, scale) = (info.rcWork, window.scale_factor());
            let (w, h) = ((350.0 * scale) as i32, (height * scale) as i32);
            let x = (self.at.x - w + (24.0 * scale) as i32).min(free.right - w - 8).max(free.left + 8);
            let above = self.at.y.min(free.bottom) - h - 8;
            let y = if above >= free.top { above } else { (self.at.y.max(free.top) + 8).min(free.bottom - h - 8) };
            window.set_position(PhysicalPosition::new(x, y));
        }

        /// No button in the taskbar, round corners like a menu, and the keyboard: only then a click elsewhere is noticed.
        fn dress(&self) {
            let Some(window) = handle(self.window.window()) else { return };
            let round = Dwm::DWMWCP_ROUND;
            // SAFETY: the handle belongs to a living window of this thread, and `round` has the size that is given with it.
            unsafe {
                let style = wm::GetWindowLongPtrW(window, wm::GWL_EXSTYLE);
                wm::SetWindowLongPtrW(window, wm::GWL_EXSTYLE, style & !(wm::WS_EX_APPWINDOW as isize) | wm::WS_EX_TOOLWINDOW as isize);
                Dwm::DwmSetWindowAttribute(window, Dwm::DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&raw const round).cast(), size_of_val(&round) as u32);
                wm::SetForegroundWindow(window);
            }
        }
    }

    impl Ui {
        pub fn open_panel(&mut self, x: i32, y: i32) {
            let (Some(symbol), Ok(window)) = (&mut self.symbol, TrayWindow::new()) else { return };
            close(symbol.panel.take().map(|p| p.window));
            window.global::<Theme>().set_mode(COLOURS.get());
            window.set_jobs(ModelRc::from(symbol.jobs.clone()));
            let dismiss = || with(|ui| ui.close_panel());
            window.on_dismiss(dismiss);
            window.window().on_close_requested(move || {
                dismiss();
                CloseRequestResponse::KeepWindowShown
            });
            window.on_show_main(|| {
                with(|ui| {
                    ui.close_panel();
                    ui.show();
                })
            });
            window.on_show_job(|id| {
                with(move |ui| {
                    ui.close_panel();
                    ui.show_progress(id as i64);
                })
            });
            window.on_stop_all(|| with(|ui| ui.stop_all()));
            window.on_resume_all(|| with(|ui| ui.core.resume(&ui.all(|p| matches!(p, Phase::Paused | Phase::Failed)))));
            window.on_quit(|| drop(slint::quit_event_loop()));
            symbol.panel = Some(Panel { window, at: POINT { x, y }, height: Cell::new(0.0) });
            self.refresh(); // fills it and gives it its place
            let Some(panel) = self.symbol.as_ref().and_then(|s| s.panel.as_ref()) else { return };
            let _ = panel.window.show();
            for wait in [0, 60] {
                Timer::single_shot(Duration::from_millis(wait), || {
                    with(|ui| {
                        if let Some(panel) = ui.symbol.as_ref().and_then(|s| s.panel.as_ref()) {
                            panel.put(panel.window.window(), panel.window.get_wish());
                            panel.dress();
                        }
                    })
                });
            }
        }

        fn close_panel(&mut self) {
            if let Some(symbol) = &mut self.symbol {
                close(symbol.panel.take().map(|p| p.window));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bar_of_letters() {
        assert_eq!([letters(0.0), letters(0.5), letters(1.0)], ["▱▱▱▱▱▱▱▱▱▱▱▱", "▰▰▰▰▰▰▱▱▱▱▱▱", "▰▰▰▰▰▰▰▰▰▰▰▰"]);
    }
}
