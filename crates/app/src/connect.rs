//! The window that shows how the extension gets into the browser.
use crate::{ConnectWindow, Step, Ui, browsers, with};
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, SharedString, VecModel};

pub struct Connect {
    window: ConnectWindow,
    browsers: Vec<&'static str>,
    by_hand: bool,
}

/// How a browser gets the extension.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    /// The system's package has put it there. The browser takes it at its next start.
    Itself,
    /// The setup has announced it. The browser asks its user once.
    Confirm,
    Hand,
}

/// `package`: HDM was installed as a package of the Linux system.
fn way(browser: &str, windows: bool, package: bool) -> Way {
    match browser {
        "Firefox" => Way::Hand,
        "Helium" | "Chromium" if windows => Way::Confirm,
        "Helium" | "Chromium" | "Chrome" | "Edge" if package => Way::Itself,
        _ => Way::Hand,
    }
}

/// What to do, and what to paste there. `folder` is the place of the extension on this computer.
fn steps(browser: &str, way: Way, folder: &str) -> Vec<(String, String)> {
    let plain = |text: String| (text, String::new());
    match way {
        Way::Itself => vec![plain(format!("Close {browser} completely (menu, then “Exit”) and open it again. The extension appears by itself."))],
        Way::Confirm => vec![
            plain(format!("Open {browser}. After a few seconds “Action required” appears at the top right. Press it.")),
            plain("Choose “New extension added (Hadali Download Manager)”.".into()),
            plain("Press “Enable extension”.".into()),
        ],
        Way::Hand if browser == "Firefox" => vec![
            ("Paste this into Firefox's address bar and press Enter:".into(), "about:debugging#/runtime/this-firefox".into()),
            ("Press “Load Temporary Add-on…” and paste this as the file name:".into(), folder.into()),
            plain("It stays until Firefox is closed. To stay for good, the file needs Mozilla's signature.".into()),
        ],
        Way::Hand => {
            let scheme = match browser {
                "Edge" => "edge",
                "Brave" => "brave",
                "Vivaldi" => "vivaldi",
                _ => "chrome",
            };
            vec![
                (format!("Paste this into {browser}'s address bar and press Enter:"), format!("{scheme}://extensions")),
                plain(match browser {
                    // In a narrow window Edge shows symbols without names, and hides the switch.
                    "Edge" => "Make Edge's window large. Then switch on “Developer mode” at the left.".into(),
                    _ => "Switch on “Developer mode” at the top right.".into(),
                }),
                ("Press “Load unpacked”, paste this and press “Select Folder”:".into(), folder.into()),
            ]
        }
    }
}

impl Ui {
    pub fn open_connect(&mut self) {
        if let Some(open) = &self.connect {
            present!(open.window);
            return;
        }
        // The browser can be newer than this start of HDM.
        if let Err(e) = std::env::current_exe().and_then(|program| browsers::connect(&program, self.core.dir())) {
            eprintln!("browsers: {e}");
        }
        let Ok(window) = ConnectWindow::new() else { return };
        let mut browsers = browsers::installed();
        if browsers.is_empty() {
            browsers.push("Chrome");
        }
        window.set_browsers(ModelRc::new(browsers.iter().map(|b| SharedString::from(*b)).collect::<VecModel<_>>()));
        window.on_done(|| {
            with(|ui| {
                if let Some(connect) = ui.connect.take() {
                    let _ = connect.window.hide();
                }
            })
        });
        window.window().on_close_requested(|| {
            with(|ui| ui.connect = None);
            CloseRequestResponse::HideWindow
        });
        window.on_changed_browser(|| {
            with(|ui| {
                ui.connect.iter_mut().for_each(|c| {
                    c.by_hand = false;
                    c.fill();
                    c.keep_visible();
                })
            })
        });
        window.on_other_way(|| {
            with(|ui| {
                ui.connect.iter_mut().for_each(|c| {
                    c.by_hand = !c.by_hand;
                    c.fill();
                    c.keep_visible();
                })
            })
        });
        let connect = Connect { window, browsers, by_hand: false };
        connect.fill();
        connect.tell(&self.core.browser_names());
        present!(connect.window);
        #[cfg(windows)]
        {
            let window = connect.window.as_weak();
            slint::Timer::single_shot(std::time::Duration::from_millis(60), move || {
                window.upgrade().iter().for_each(|w| crate::settle(w.window(), true));
            });
        }
        self.connect = Some(connect);
    }

    /// At the first start: without the extension HDM is only half of itself, and nobody would know.
    pub fn first_steps(&mut self) {
        if !self.core.settings().guided && self.core.items().is_empty() && self.core.browser_names().is_empty() {
            self.open_connect();
        }
    }

    pub fn refresh_connect(&mut self) {
        let names = self.core.browser_names();
        if let Some(connect) = &self.connect {
            let news = !names.is_empty() && !connect.window.get_connected();
            connect.tell(&names);
            if news {
                present!(connect.window); // the browser is in front now, and the good news shall be seen
            }
        }
        let settings = self.core.settings();
        if !names.is_empty() && !settings.guided {
            self.core.set_settings(hdm_core::Settings { guided: true, ..settings });
        }
    }
}

impl Connect {
    /// Each way has its own number of lines, so the window changes its height.
    fn keep_visible(&self) {
        #[cfg(windows)]
        for wait in [30, 120] {
            let window = self.window.as_weak();
            slint::Timer::single_shot(std::time::Duration::from_millis(wait), move || {
                window.upgrade().iter().for_each(|w| crate::fit(w.window()));
            });
        }
    }

    fn fill(&self) {
        let Some(browser) = self.browsers.get(self.window.get_browser().max(0) as usize) else { return };
        let easy = way(browser, cfg!(windows), std::path::Path::new("/usr/share/hdm/hdm.crx").exists());
        let way = if self.by_hand { Way::Hand } else { easy };
        let place = browsers::folder(if *browser == "Firefox" { "firefox" } else { "extension" });
        let place = place.map(|p| if *browser == "Firefox" { p.join("hdm-firefox.xpi") } else { p });
        let steps = match place {
            Some(place) => steps(browser, way, &place.to_string_lossy()),
            None => vec![("The extension is missing here. Please install HDM again.".into(), String::new())],
        };
        let steps = steps.into_iter().map(|(text, copy)| Step { text: text.into(), copy: copy.into() });
        self.window.set_steps(ModelRc::new(steps.collect::<VecModel<_>>()));
        self.window.set_other(
            if easy == Way::Hand {
                ""
            } else if self.by_hand {
                "The easy way"
            } else {
                "It does not appear"
            }
            .into(),
        );
    }

    fn tell(&self, names: &[String]) {
        self.window.set_connected(!names.is_empty());
        self.window.set_state(if names.is_empty() { "Waiting for the browser…".into() } else { format!("Connected: {}", names.join(", ")).into() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_browser_gets_the_easiest_way_it_accepts() {
        let of = |browser, windows, package| way(browser, windows, package);
        assert_eq!([of("Helium", true, false), of("Edge", true, false), of("Chrome", true, false), of("Firefox", true, false)], [Way::Confirm, Way::Hand, Way::Hand, Way::Hand]);
        assert_eq!([of("Helium", false, true), of("Helium", false, false), of("Firefox", false, true)], [Way::Itself, Way::Hand, Way::Hand]);
    }

    #[test]
    fn the_folder_and_the_address_can_be_copied() {
        let edge = steps("Edge", Way::Hand, "C:\\x\\extension");
        assert_eq!((edge[0].1.as_str(), edge[2].1.as_str()), ("edge://extensions", "C:\\x\\extension"));
        assert!(steps("Firefox", Way::Hand, "/x/hdm-firefox.xpi")[1].1.ends_with(".xpi"));
        assert!(steps("Helium", Way::Confirm, "").iter().all(|s| s.1.is_empty()));
    }
}
