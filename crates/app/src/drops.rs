//! Files that are dragged onto a window from another program.
//!
//! Our windows stand on winit, which reports such files on Windows and X11 but not on Wayland. There we listen ourselves.
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use std::cell::RefCell;
use std::path::PathBuf;

pub enum Drag {
    Over,
    Away,
    Files(Vec<PathBuf>),
}

pub struct Drops {
    #[cfg(target_os = "linux")]
    timer: slint::Timer,
}

impl Drops {
    pub fn new(window: &slint::Window, to: fn(Drag)) -> Self {
        window.on_winit_window_event(move |_, event| {
            match event {
                WindowEvent::HoveredFile(_) => to(Drag::Over),
                WindowEvent::HoveredFileCancelled => to(Drag::Away),
                WindowEvent::DroppedFile(path) => dropped(path.clone(), to),
                _ => {}
            }
            EventResult::Propagate
        });
        Self {
            #[cfg(target_os = "linux")]
            timer: slint::Timer::default(),
        }
    }

    /// Call it from time to time: on Wayland a window can only be listened to while it is visible.
    #[cfg(target_os = "linux")]
    pub fn watch<T: slint::ComponentHandle + 'static>(&self, window: &T, to: fn(Drag)) {
        if !window.window().is_visible() {
            return self.timer.stop();
        }
        if self.timer.running() {
            return;
        }
        let (window, mut listener, mut tries) = (window.as_weak(), None, 0);
        self.timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(50), move || {
            // The system needs a moment until the window is there. Under X11 there is nothing to listen to.
            if listener.is_none() && tries < 40 {
                tries += 1;
                listener = window.upgrade().and_then(|w| wayland::Listener::new(w.window()));
            }
            if let (Some(listener), Some(window)) = (&mut listener, window.upgrade()) {
                listener.follow(window.window());
                listener.news().into_iter().for_each(to);
            }
        });
    }

    #[cfg(not(target_os = "linux"))]
    pub fn watch<T>(&self, _: &T, _: fn(Drag)) {}
}

/// Every file arrives on its own, but files that are dropped together belong together.
fn dropped(path: PathBuf, to: fn(Drag)) {
    thread_local!(static FILES: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) });
    let first = FILES.with_borrow_mut(|files| {
        files.push(path);
        files.len() == 1
    });
    if first {
        slint::Timer::single_shot(std::time::Duration::from_millis(30), move || to(Drag::Files(FILES.take())));
    }
}

#[cfg(target_os = "linux")]
mod wayland {
    use super::Drag;
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use std::io::Read;
    use std::os::fd::AsFd;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::sync::mpsc::{Receiver, channel};
    use wayland_client::backend::{Backend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
    use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
    use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
    use wayland_client::protocol::{wl_registry::WlRegistry, wl_seat::WlSeat, wl_surface::WlSurface};
    use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child};

    /// How files are called when they are handed from one program to another.
    const FILES: &str = "text/uri-list";

    /// Knows whether files are offered.
    type Offered = Arc<AtomicBool>;

    struct State {
        connection: Connection,
        /// The number of our window.
        surface: u32,
        /// What is above our window now.
        offer: Option<WlDataOffer>,
        /// Dropped, and on its way through a pipe.
        coming: Option<(WlDataOffer, Receiver<String>)>,
        news: Vec<Drag>,
    }

    pub struct Listener {
        queue: EventQueue<State>,
        state: State,
        device: WlDataDevice,
    }

    fn surface(window: &slint::Window) -> Option<ObjectId> {
        let handle = window.window_handle();
        let RawWindowHandle::Wayland(surface) = handle.window_handle().ok()?.as_raw() else { return None };
        // SAFETY: the pointer comes from the living window.
        unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()) }.ok()
    }

    impl Listener {
        /// Joins the connection that the window already has. None if this is not Wayland or the window is not there yet.
        pub fn new(window: &slint::Window) -> Option<Self> {
            let (handle, surface) = (window.window_handle(), surface(window)?);
            let RawDisplayHandle::Wayland(display) = handle.display_handle().ok()?.as_raw() else { return None };
            // SAFETY: the pointer comes from the living window. The connection stays open until the program ends.
            let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
            let connection = Connection::from_backend(backend);
            let (globals, queue) = registry_queue_init::<State>(&connection).ok()?;
            let handle = queue.handle();
            let seat: WlSeat = globals.bind(&handle, 1..=1, ()).ok()?;
            let manager: WlDataDeviceManager = globals.bind(&handle, 3..=3, ()).ok()?;
            let device = manager.get_data_device(&seat, &handle, ());
            let _ = connection.flush();
            let state = State { connection, surface: surface.protocol_id(), offer: None, coming: None, news: vec![] };
            Some(Self { queue, state, device })
        }

        /// A window that was closed and opened again has a new number.
        pub fn follow(&mut self, window: &slint::Window) {
            if let Some(surface) = surface(window) {
                self.state.surface = surface.protocol_id();
            }
        }

        /// The window's own loop has already fetched the messages; here they are only looked at.
        pub fn news(&mut self) -> Vec<Drag> {
            let state = &mut self.state;
            let _ = self.queue.dispatch_pending(state);
            if let Some(list) = state.coming.as_ref().and_then(|(_, list)| list.try_recv().ok()) {
                if let Some((offer, _)) = state.coming.take() {
                    offer.finish();
                    offer.destroy();
                }
                state.news.push(Drag::Files(paths(&list)));
            }
            let _ = state.connection.flush();
            std::mem::take(&mut state.news)
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            self.device.release();
            let _ = self.state.connection.flush();
        }
    }

    fn paths(list: &str) -> Vec<std::path::PathBuf> {
        list.lines().filter(|l| !l.starts_with('#')).filter_map(|l| engine::Url::parse(l.trim()).ok()?.to_file_path().ok()).collect()
    }

    impl Dispatch<WlDataDevice, ()> for State {
        fn event(state: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            use wl_data_device::Event;
            match event {
                Event::Enter { serial, surface, id: Some(offer), .. } => {
                    let files = offer.data::<Offered>().is_some_and(|f| f.load(Relaxed));
                    if files && surface.id().protocol_id() == state.surface {
                        offer.accept(serial, Some(FILES.into()));
                        offer.set_actions(DndAction::Copy, DndAction::Copy);
                        state.offer = Some(offer);
                        state.news.push(Drag::Over);
                    } else {
                        offer.accept(serial, None);
                        offer.destroy();
                    }
                }
                Event::Leave => {
                    if let Some(offer) = state.offer.take() {
                        offer.destroy();
                        state.news.push(Drag::Away);
                    }
                }
                Event::Drop => {
                    let Some(offer) = state.offer.take() else { return };
                    state.news.push(Drag::Away);
                    let Ok((mut from, to)) = std::io::pipe() else { return offer.destroy() };
                    offer.receive(FILES.into(), to.as_fd());
                    let _ = state.connection.flush();
                    let (send, list) = channel();
                    // The other program takes its time, and our windows must not wait for it.
                    std::thread::spawn(move || {
                        let mut data = Vec::new();
                        let _ = from.read_to_end(&mut data);
                        let _ = send.send(String::from_utf8_lossy(&data).into_owned());
                    });
                    state.coming = Some((offer, list));
                }
                // The clipboard, which is not our business here.
                Event::Selection { id: Some(offer) } => offer.destroy(),
                _ => {}
            }
        }

        event_created_child!(State, WlDataDevice, [wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Offered::default())]);
    }

    impl Dispatch<WlDataOffer, Offered> for State {
        fn event(_: &mut Self, _: &WlDataOffer, event: wl_data_offer::Event, files: &Offered, _: &Connection, _: &QueueHandle<Self>) {
            if let wl_data_offer::Event::Offer { mime_type } = event
                && mime_type == FILES
            {
                files.store(true, Relaxed);
            }
        }
    }

    impl Dispatch<WlRegistry, GlobalListContents> for State {
        fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
    }

    delegate_noop!(State: ignore WlSeat);
    delegate_noop!(State: WlDataDeviceManager);

    #[test]
    fn paths_are_read() {
        let list = "# comment\r\nfile:///home/a/My%20list%20%C3%9C.csv\r\nfile://localhost/tmp/b.txt\r\nhttps://a.org/x\r\n";
        assert_eq!(paths(list), ["/home/a/My list Ü.csv", "/tmp/b.txt"].map(std::path::PathBuf::from));
    }
}
