# Hadali Download Manager (HDM)

A download manager for Linux and Windows, written in Rust. It takes downloads over from your browser, loads files over several connections
at once, and saves videos and sound from websites, including YouTube videos and whole playlists.

## Install

Get the file for your system from the **Releases** page.

- **Windows 10 and 11:** run `HDM-…-setup.exe`. No administrator rights are needed. The file is not signed, so Windows may warn: press
  "More info", then "Run anyway".
- **Fedora:** `sudo dnf install ./hadali-download-manager-….x86_64.rpm`
- **Other Linux systems:** install `ffmpeg`, unpack `hdm-…-linux.tar.gz` and run `./install.sh`. `./install.sh uninstall` removes it.

Then connect your browser.

## Connect your browser

HDM shows these steps at its first start, with buttons that copy the addresses and folders. Later you find them under
**Settings → Browser → Connect a browser…**

### Windows

**Helium, Chromium**

1. Open the browser. After a few seconds **Action required** appears at the top right. Press it.
2. Choose **New extension added (Hadali Download Manager)**.
3. Press **Enable extension**.

**Chrome, Edge, Brave, Vivaldi**

1. Open the extensions page: `chrome://extensions`, `edge://extensions`, `brave://extensions` or `vivaldi://extensions`.
2. Switch on **Developer mode**.
3. Press **Load unpacked** and choose the folder `%LOCALAPPDATA%\Programs\HDM\extension`.

**Firefox**

1. Open `about:debugging#/runtime/this-firefox`.
2. Press **Load Temporary Add-on…** and choose `%LOCALAPPDATA%\Programs\HDM\firefox\hdm-firefox.xpi`.
3. If Firefox says that HDM hides tabs, press **Keep Tabs Hidden**.

Firefox removes the add-on when it is closed, so repeat steps 1 and 2 after a restart.

### Linux

- **Helium, Chromium, Chrome, Edge with the Fedora package:** close the browser completely and open it again. The extension appears by itself.
- **All other cases:** the same steps as on Windows, with these places:

| Installed with | Chrome and its relatives | Firefox |
|---|---|---|
| Fedora package | `/usr/share/hdm/extension` | `/usr/share/hdm/firefox/hdm-firefox.xpi` |
| `install.sh` | `~/.local/share/hdm/extension` | `~/.local/share/hdm/firefox/hdm-firefox.xpi` |

## Use

- **File:** click a download. HDM asks: download now, download later (into a queue), or cancel.
- **Video on a website:** press "Download this video" on the video. If there are several qualities, HDM lets you choose. If the button does
  not appear, let the video play for a moment.
- **YouTube:** press "Download this video" on the video, or "Download" when the mouse is over a preview. Keep the browser open until the
  download is finished.
- **YouTube playlist:** press **Playlist > YouTube playlist** in HDM or the button on a playlist preview. Choose videos, quality, queue and
  how many at once.
- **Your own list of links:** press **Playlist > Custom playlist** and drag a file onto the window, or press "Browse…". TXT, CSV, MD, HTML,
  M3U and other text files work. HDM looks up name, type, length, size and qualities of each link; load single ones or all that are ticked.
- **Any link:** right-click it and choose "Download with HDM".
- **Queues:** each has its own number of downloads at once, speed limits, and start and stop time. Assign downloads with the right mouse
  button.
- **Minimise a download's window** and it moves to the symbol beside the clock, where a right click shows its progress. On Linux, use the
  "−" button in the window. GNOME shows such symbols only with the add-on AppIndicator.

## Good to know

- Please download only what you are allowed to. Websites have their own rules; YouTube's terms restrict downloading.
- Copy-protected (DRM) and live videos cannot be saved.
- The list and the settings are in `%LOCALAPPDATA%\hdm` on Windows and `~/.local/share/hdm` on Linux. Copy this folder to back them up.

## Build

You need Rust and `ffmpeg`.

```
cargo build --release -p hdm
cargo test --workspace
```

Start `target/release/hdm`. Its guide then offers the folder `extension` of this project. For Firefox, run `packaging/xpi.sh dist/firefox` first.

The files under **Releases** are built on GitHub's own machines from the code of the version's tag, by the workflow
[Packages](.github/workflows/packages.yml). `packaging/all.sh` (or `packaging/all.sh podman`) does the same on your Linux computer with Docker or
Podman and puts the packages into `dist/`. The same code gives the same files, so you can compare them with the published ones.

`packaging/hdm.crx` is the browser extension, signed. The key for it is not public; the build checks that the file holds exactly the code in
`extension`. If you change the extension for a version of your own, make a key (`openssl genrsa -out my.pem 2048`), replace the id
`gkgniefgipdjpaodpgjdinljmfolnikg` in the source and `key` in `extension/manifest.json`, and run `packaging/sign.sh my.pem` (needs Chromium).

## Made with

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)

The Windows setup contains [FFmpeg](https://ffmpeg.org) as a separate program, under the LGPL version 3. It was built by the project
[FFmpeg-Builds](https://github.com/FFmpeg-Builds/FFmpeg-Builds) from [FFmpeg's source](https://github.com/FFmpeg/FFmpeg), commit `b19b76de55`.

## Licence

Copyright © 2026 adnanse-hadali

HDM is free software under the [GNU General Public License, version 3](LICENSE). You may use, change and share it. Versions you share must stay
under the same licence, with their source code. There is no warranty.
