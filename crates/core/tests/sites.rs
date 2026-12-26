//! Videos of other websites: real ones, made by ffmpeg for this test, on a pretended website.
use hdm_core::links::{Behind, Link, read_file};
use hdm_core::protocol::{FromBrowser, ToBrowser, read_frame, write_frame};
use hdm_core::site::{Found, Kind, Page, Seen, Track};
use hdm_core::{Core, Event, Phase, Settings, Source, When, link};
use interprocess::local_socket::tokio::Stream;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::sleep;

fn ffmpeg(dir: &Path, line: &str) -> String {
    let out = Command::new("ffmpeg").current_dir(dir).args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]).args(line.split_whitespace()).output().expect("ffmpeg");
    assert!(out.status.success(), "ffmpeg {line}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// All kinds of videos, 12 seconds long. Made once.
fn films() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("hdm-films-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["hls", "one", "key", "map", "dash", "single"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let h264 = "-c:v libx264 -preset ultrafast -g 50 -keyint_min 50 -sc_threshold 0 -pix_fmt yuv420p";
        for (name, size) in [("big", "640x360"), ("small", "320x180")] {
            ffmpeg(&dir, &format!("-f lavfi -i testsrc2=size={size}:rate=25:duration=12 -f lavfi -i sine=frequency=440:duration=12 {h264} -c:a aac -b:a 96k {name}.mp4"));
        }
        std::fs::write(dir.join("page.html"), "<title>Site</title><meta property='og:title' content='Film: the page'><meta property='og:video' content='/big.mp4'>").unwrap();
        std::fs::write(dir.join("plain.html"), "<html><title>Only words</title><p>No film here</p>").unwrap();
        std::fs::write(dir.join("some.zip"), vec![7; 50_000]).unwrap();
        let hls = "-c copy -f hls -hls_time 2 -hls_playlist_type vod";
        ffmpeg(&dir, &format!("-i big.mp4 -map 0:v {hls} hls/big.m3u8"));
        ffmpeg(&dir, &format!("-i small.mp4 -map 0:v {hls} hls/small.m3u8"));
        ffmpeg(&dir, &format!("-i big.mp4 -map 0:a {hls} hls/sound.m3u8"));
        std::fs::write(
            dir.join("hls/master.m3u8"),
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"x\",DEFAULT=YES,URI=\"sound.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=300000,RESOLUTION=320x180,CODECS=\"avc1.42c00c,mp4a.40.2\",AUDIO=\"a\"\nsmall.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=640x360,CODECS=\"avc1.42c01e,mp4a.40.2\",AUDIO=\"a\"\nbig.m3u8\n",
        )
        .unwrap();
        ffmpeg(&dir, &format!("-i big.mp4 {hls} one/list.m3u8"));
        std::fs::write(dir.join("key/k.bin"), b"0123456789abcdef").unwrap();
        std::fs::write(dir.join("key/info"), "k.bin\nkey/k.bin\n").unwrap();
        ffmpeg(&dir, &format!("-i big.mp4 {hls} -hls_key_info_file key/info key/list.m3u8"));
        ffmpeg(&dir, &format!("-i big.mp4 {hls} -hls_segment_type fmp4 -hls_flags single_file map/list.m3u8"));
        let dash = "-map 0 -map 1:v -c copy -adaptation_sets id=0,streams=v&id=1,streams=a -seg_duration 2 -f dash".replace('&', "\u{a0}");
        for (folder, more) in [("dash", "-use_timeline 1"), ("single", "-single_file 1")] {
            let args: Vec<String> = format!("-i big.mp4 -i small.mp4 {more} {dash} {folder}/list.mpd").split(' ').map(|a| a.replace('\u{a0}', " ")).collect();
            let out = Command::new("ffmpeg").current_dir(&dir).args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]).args(args).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        dir
    })
}

#[derive(Default)]
struct Log {
    /// Path -> cookies that came with it
    asked: Mutex<HashMap<String, Vec<String>>>,
    slow: std::sync::atomic::AtomicBool,
    /// Connections now, and the most at the same time.
    open: Mutex<(usize, usize)>,
}

struct Guest(Arc<Log>);

impl Guest {
    fn new(log: Arc<Log>) -> Self {
        let mut open = log.open.lock().unwrap();
        *open = (open.0 + 1, open.1.max(open.0 + 1));
        drop(open);
        Self(log)
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        self.0.open.lock().unwrap().0 -= 1;
    }
}

/// Hands out the films, with parts of files.
async fn website(log: Arc<Log>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            let log = log.clone();
            tokio::spawn(async move {
                let _guest = Guest::new(log.clone());
                let mut head = vec![0; 8192];
                loop {
                    let n = s.read(&mut head).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let text = String::from_utf8_lossy(&head[..n]).into_owned();
                    let path = text.split(' ').nth(1).unwrap_or("/").split('?').next().unwrap().trim_start_matches('/').to_string();
                    let field = |name: &str| text.lines().find_map(|l| l.split_once(": ").filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.to_string()));
                    log.asked.lock().unwrap().entry(path.clone()).or_default().push(field("cookie").unwrap_or_default());
                    let Ok(data) = std::fs::read(films().join(&path)) else {
                        let _ = s.write_all(b"HTTP/1.1 404 No\r\nContent-Length: 0\r\n\r\n").await;
                        continue;
                    };
                    let range = field("range").and_then(|r| {
                        let (a, b) = r.strip_prefix("bytes=")?.split_once('-')?;
                        Some((a.parse::<usize>().ok()?, b.parse::<usize>().map_or(data.len(), |b| (b + 1).min(data.len()))))
                    });
                    let (a, b) = range.unwrap_or((0, data.len()));
                    let kind = match path.rsplit('.').next() {
                        Some("mp4") => "video/mp4",
                        Some("html") => "text/html; charset=utf-8",
                        _ => "application/octet-stream",
                    };
                    let first = if range.is_some() { format!("206 P\r\nContent-Range: bytes {a}-{}/{}", b - 1, data.len()) } else { "200 OK".into() };
                    let _ = s.write_all(format!("HTTP/1.1 {first}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n", b - a).as_bytes()).await;
                    for piece in data[a..b].chunks(16_000) {
                        if s.write_all(piece).await.is_err() {
                            return;
                        }
                        if log.slow.load(std::sync::atomic::Ordering::Relaxed) {
                            sleep(Duration::from_millis(60)).await;
                        }
                    }
                }
            });
        }
    });
    base
}

struct App {
    core: Arc<Core>,
    events: Arc<Mutex<Vec<Event>>>,
    dir: PathBuf,
    site: String,
    log: Arc<Log>,
}

async fn open(dir: &Path, site: String, log: Arc<Log>) -> App {
    let events: Arc<Mutex<Vec<Event>>> = Arc::default();
    let e = events.clone();
    let core = Core::start(&dir.join("data"), move |event| e.lock().unwrap().push(event)).await.unwrap();
    App { core, events, dir: dir.into(), site, log }
}

async fn app(name: &str) -> App {
    films();
    let dir = std::env::temp_dir().join(format!("hdm-sites-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let log: Arc<Log> = Arc::default();
    let app = open(&dir, website(log.clone()).await, log).await;
    app.core.set_settings(Settings { folder: dir.join("downloads"), categories: false, connections: 4, ..Settings::default() });
    app
}

impl App {
    fn seen(&self, path: &str) -> Seen {
        let kind = if path.contains("m3u8") {
            Kind::Hls
        } else if path.contains("mpd") {
            Kind::Dash
        } else {
            Kind::File
        };
        Seen { url: format!("{}/{path}", self.site), kind, ..Seen::default() }
    }

    /// Presses the button on a page that has loaded these addresses. Err: what the button shows.
    async fn press(&self, duration: f64, seen: Vec<Seen>) -> Result<(), String> {
        let host = self.site.trim_start_matches("http://").split(':').next().unwrap().to_string();
        let mut page = Page { title: "My film: part 1".into(), url: "https://films.example/watch/1".into(), duration, height: 360, seen, ..Page::default() };
        page.pass.cookies = vec![(host, "seat=7".into())];
        page.pass.headers = vec![("Referer".into(), "https://films.example/".into())];
        let stream: Stream = link::connect(&self.dir.join("data")).await.unwrap();
        let mut s = &stream;
        write_frame(&mut s, &serde_json::to_vec(&FromBrowser::Site { req: 5, page }).unwrap()).await.unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(20), read_frame(&mut s)).await.expect("an answer").unwrap().unwrap();
        match serde_json::from_slice(&frame).unwrap() {
            ToBrowser::Found { req: 5, error } => error.map_or(Ok(()), Err),
            other => panic!("{other:?}"),
        }
    }

    fn found(&self) -> Arc<Found> {
        self.events.lock().unwrap().iter().rev().find_map(|e| if let Event::AskSite(f) = e { Some(f.clone()) } else { None }).expect("a window with qualities")
    }

    fn labels(&self) -> Vec<String> {
        self.found().qualities.iter().map(|q| q.choice.label.clone()).collect()
    }

    async fn until(&self, id: i64, what: &str, test: impl Fn(&hdm_core::Item) -> bool) -> hdm_core::Item {
        let start = Instant::now();
        loop {
            let item = self.core.item(id).unwrap_or_else(|| panic!("item {id} is gone")).0;
            // Done: the file is there. Finished: HDM has also cleaned up, which takes a moment on a slow disk.
            let cleaned = || self.events.lock().unwrap().iter().any(|e| matches!(e, Event::Finished(i) if *i == id));
            if test(&item) && (item.phase != Phase::Done || cleaned()) {
                assert!(item.phase != Phase::Done || item.spent > 0, "a short download took time too");
                return item;
            }
            assert!(item.phase != Phase::Failed && start.elapsed() < Duration::from_secs(30), "waiting for {what}: {item:?}");
            sleep(Duration::from_millis(15)).await;
        }
    }

    async fn load(&self, chosen: usize, only_sound: bool) -> PathBuf {
        let id = self.core.add_site(&self.found(), chosen, only_sound, "My film", None, When::Now).unwrap();
        let item = self.until(id, "the end", |i| i.phase == Phase::Done).await;
        assert!(!item.temp.exists(), "nothing is left behind");
        assert!(matches!(&item.source, Source::Stream(s) if s.pass == Default::default()), "cookies are forgotten");
        item.path()
    }
}

/// Every single picture, decoded.
fn pictures(path: &Path) -> String {
    let out = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(path).args(["-map", "0:v", "-f", "md5", "-"]).output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{}: {}", path.display(), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().into()
}

/// Start and end of a track in seconds.
fn span(path: &Path, track: &str) -> (f64, f64) {
    let out = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(path).args(["-map", track, "-c", "copy", "-copyts", "-f", "framecrc", "-"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let base: f64 = text
        .lines()
        .find_map(|l| l.strip_prefix("#tb 0: "))
        .and_then(|t| t.split_once('/'))
        .map(|(a, b)| a.trim().parse::<f64>().unwrap() / b.trim().parse::<f64>().unwrap())
        .unwrap();
    let times: Vec<f64> = text.lines().filter(|l| !l.starts_with('#')).map(|l| l.split(',').nth(2).unwrap().trim().parse::<f64>().unwrap() * base).collect();
    (times.iter().copied().fold(f64::MAX, f64::min), times.iter().copied().fold(0.0, f64::max))
}

fn is_the_film(path: &Path, original: &str) {
    assert_eq!(pictures(path), pictures(&films().join(original)), "{}", path.display());
    let ((pa, pe), (sa, se)) = (span(path, "0:v"), span(path, "0:a"));
    assert!((pa - sa).abs() < 0.05 && pe > 11.8 && se > 11.8, "picture {pa}..{pe}, sound {sa}..{se}");
}

#[tokio::test(flavor = "multi_thread")]
async fn hls_with_qualities_and_separate_sound() {
    let app = app("hls").await;
    // The page has loaded the list and then those inside it, newest first.
    app.press(12.0, ["hls/sound.m3u8", "hls/big.m3u8", "hls/master.m3u8"].map(|p| app.seen(p)).to_vec()).await.unwrap();
    assert_eq!(app.labels(), ["360p", "180p"]);
    assert!((app.found().duration - 12.0).abs() < 0.2);
    let big = app.load(0, false).await;
    assert_eq!(big.file_name().unwrap(), "My film.mp4");
    is_the_film(&big, "big.mp4");
    is_the_film(&app.load(1, false).await, "small.mp4");
    let sound = app.load(0, true).await;
    assert_eq!(sound.extension().unwrap(), "m4a");
    assert!(span(&sound, "0:a").1 > 11.8);
    let asked = app.log.asked.lock().unwrap();
    assert!(asked.iter().all(|(path, cookies)| cookies.iter().all(|c| c == "seat=7") || panic!("{path} without cookies")));
    assert_eq!(asked["hls/big0.ts"].len(), 1, "each part is loaded once");
}

#[tokio::test(flavor = "multi_thread")]
async fn hls_with_one_quality_with_a_key_and_with_sections() {
    let app = app("kinds").await;
    for (path, size) in [("one/list.m3u8", 1), ("key/list.m3u8", 1), ("map/list.m3u8", 1)] {
        app.press(12.0, vec![app.seen(path)]).await.unwrap();
        assert_eq!((app.found().qualities.len(), app.labels()), (size, vec!["360p".to_string()]), "{path}");
        is_the_film(&app.load(0, false).await, "big.mp4");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn dash_in_parts_and_in_whole_files() {
    let app = app("dash").await;
    for path in ["dash/list.mpd", "single/list.mpd"] {
        app.press(12.0, vec![app.seen(path)]).await.unwrap();
        assert_eq!(app.labels(), ["360p", "180p"], "{path}");
        assert!(app.found().qualities[0].sound.is_some());
        is_the_film(&app.load(0, false).await, "big.mp4");
        is_the_film(&app.load(1, false).await, "small.mp4");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_ordinary_downloads_and_two_files_are_joined() {
    let app = app("files").await;
    let named = |path: &str, label: &str| Seen { named: true, label: label.into(), ..app.seen(path) };
    // One address: the usual window, and it loads already.
    app.press(12.0, vec![named("big.mp4", "")]).await.unwrap();
    let id = app.events.lock().unwrap().iter().find_map(|e| if let Event::AskFile(id) = e { Some(*id) } else { None }).expect("the window for files");
    let item = app.until(id, "the data", |i| i.size.is_some() && Some(i.done) == i.size).await;
    assert_eq!(item.name, "My film - part 1.mp4");
    app.core.confirm(id, &item.name, &item.folder, When::Now);
    is_the_film(&app.until(id, "the end", |i| i.phase == Phase::Done).await.path(), "big.mp4");
    // Several addresses on the video element are qualities.
    app.press(12.0, vec![named("small.mp4", "180p"), named("big.mp4", "360p")]).await.unwrap();
    assert_eq!(app.labels(), ["360p", "180p"]);
    let id = app.core.add_site(&app.found(), 0, false, "x", None, When::Now).unwrap();
    assert!(matches!(app.until(id, "the end", |i| i.phase == Phase::Done).await.source, Source::File { .. }));
    // Picture and sound in two files, without any list.
    ffmpeg(films(), "-i big.mp4 -map 0:v -c copy only-picture.mp4");
    ffmpeg(films(), "-i big.mp4 -map 0:a -c copy -f mp4 only-sound.mp4");
    // The website calls the sound a video too, and has loaded a clip of three seconds.
    ffmpeg(films(), "-i small.mp4 -t 3 -c copy clip.mp4");
    // Two addresses that differ only in their signature are one file.
    app.press(
        12.0,
        ["clip.mp4", "only-sound.mp4?s=2", "only-picture.mp4?s=2", "only-sound.mp4?s=1", "only-picture.mp4?s=1"].map(|p| Seen { mime: "video/mp4".into(), ..app.seen(p) }).to_vec(),
    )
    .await
    .unwrap();
    assert!(
        matches!(&app.found().qualities[..], [q] if q.choice.label == "360p" && matches!(&q.sound, Some(Track::File(u)) if u.ends_with("only-sound.mp4?s=2"))),
        "{:?}",
        app.found()
    );
    let detail = app.found().qualities[0].choice.detail.clone();
    assert!(detail.starts_with("H.264 · ") && detail.ends_with("bit/s"), "{detail}");
    is_the_film(&app.load(0, false).await, "big.mp4");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_length_tells_which_video_is_meant() {
    let app = app("which").await;
    let text = std::fs::read_to_string(films().join("one/list.m3u8")).unwrap();
    // An advert of 4 seconds, loaded last.
    let short: String = text.lines().take_while(|l| !l.contains("list2.ts")).map(|l| format!("{l}\n")).collect::<String>().trim_end().rsplit_once('\n').unwrap().0.to_string()
        + "\n#EXT-X-ENDLIST\n";
    std::fs::write(films().join("one/advert.m3u8"), short).unwrap();
    let seen = || vec![app.seen("one/advert.m3u8"), app.seen("one/list.m3u8")];
    app.press(12.0, seen()).await.unwrap();
    assert!((app.found().duration - 12.0).abs() < 0.2);
    app.press(4.0, seen()).await.unwrap();
    assert!((app.found().duration - 4.0).abs() < 0.2);
    app.press(0.0, seen()).await.unwrap();
    assert!((app.found().duration - 4.0).abs() < 0.2, "the newest, if the page does not know the length");
    // Neither of the two: better no window than one with another video.
    assert!(app.press(300.0, seen()).await.unwrap_err().contains("has not seen"));
}

/// A page with one video below the other, which has loaded the next ones in advance.
#[tokio::test(flavor = "multi_thread")]
async fn the_right_video_among_many() {
    let app = app("feed").await;
    let h264 = "-c:v libx264 -preset ultrafast -g 50 -keyint_min 50 -sc_threshold 0 -pix_fmt yuv420p";
    let hls = "-c copy -f hls -hls_time 2 -hls_playlist_type vod -hls_segment_type fmp4 -hls_flags single_file";
    std::fs::create_dir_all(films().join("feed")).unwrap();
    ffmpeg(films(), &format!("-f lavfi -i testsrc2=size=320x180:rate=25:duration=30 -f lavfi -i sine=duration=30 {h264} -c:a aac feed/next.mp4"));
    for (name, film) in [("mine", "big.mp4"), ("next", "feed/next.mp4")] {
        ffmpeg(films(), &format!("-i {film} -map 0:v {hls} -hls_segment_filename feed/{name}-picture.m4s feed/{name}-picture.m3u8"));
        ffmpeg(films(), &format!("-i {film} -map 0:a {hls} -hls_segment_filename feed/{name}-sound.m4s feed/{name}-sound.m3u8"));
        std::fs::write(
            films().join(format!("feed/{name}.m3u8")),
            format!("#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"x\",URI=\"{name}-sound.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=640x360,CODECS=\"avc1.42c01e,mp4a.40.2\",AUDIO=\"a\"\n{name}-picture.m3u8\n"),
        )
        .unwrap();
    }
    // The newest first: ten other videos, and only then the lists of the one on the screen.
    let of = |name: &str, n: usize| ["-sound.m3u8", "-picture.m3u8", ".m3u8"].map(|end| app.seen(&format!("feed/{name}{end}?n={n}")));
    let mut seen: Vec<Seen> = (0..10).flat_map(|n| of("next", n)).collect();
    seen.extend(of("mine", 0));
    app.press(12.0, seen.clone()).await.unwrap();
    let found = app.found();
    assert!((found.duration - 12.0).abs() < 0.2 && matches!(&found.qualities[..], [q] if q.sound.is_some() && q.choice.label == "360p"), "{found:?}");
    is_the_film(&app.load(0, false).await, "big.mp4");
    // The list of qualities was never seen. Picture and sound still belong together.
    seen.pop();
    app.press(12.0, seen.clone()).await.unwrap();
    assert!(matches!(&app.found().qualities[..], [q] if q.sound.is_some()), "{:?}", app.found());
    is_the_film(&app.load(0, false).await, "big.mp4");
    // Only the sound was seen: that is not the video.
    seen.pop();
    assert!(app.press(12.0, seen).await.unwrap_err().contains("has not seen"));
    // Lists of other videos, and the one on the screen is a file.
    let mut seen: Vec<Seen> = of("next", 0).to_vec();
    seen.push(Seen { mime: "video/mp4".into(), ..app.seen("big.mp4") });
    app.press(12.0, seen).await.unwrap();
    let ask = |e: &Event| if let Event::AskFile(id) = e { Some(*id) } else { None };
    let id = app.events.lock().unwrap().iter().rev().find_map(ask).expect("the window for files");
    app.core.confirm(id, "file.mp4", &app.dir, When::Now);
    is_the_film(&app.until(id, "the end", |i| i.phase == Phase::Done).await.path(), "big.mp4");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_does_not_work_is_said() {
    let app = app("no").await;
    std::fs::write(films().join("one/live.m3u8"), "#EXTM3U\n#EXTINF:2,\nlist0.ts\n").unwrap();
    std::fs::write(
        films().join("one/drm.m3u8"),
        "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://1\",KEYFORMAT=\"com.apple.streamingkeydelivery\"\n#EXTINF:2,\nlist0.ts\n#EXT-X-ENDLIST\n",
    )
    .unwrap();
    for (seen, want) in
        [(vec![], "has not seen"), (vec![app.seen("one/live.m3u8")], "Live videos"), (vec![app.seen("one/drm.m3u8")], "copy-protected"), (vec![app.seen("gone.m3u8")], "no longer")]
    {
        let error = app.press(0.0, seen).await.unwrap_err();
        assert!(error.contains(want), "{error}");
    }
    assert!(app.core.items().is_empty());
    // The address has run out in the meantime.
    app.press(12.0, vec![app.seen("key/list.m3u8")]).await.unwrap();
    let mut found = (*app.found()).clone();
    found.qualities[0].picture = Track::Hls(format!("{}/one/broken.m3u8", app.site));
    std::fs::write(films().join("one/broken.m3u8"), "#EXTM3U\n#EXTINF:2,\nlist0.ts\n#EXTINF:2,\nlost.ts\n#EXT-X-ENDLIST\n").unwrap();
    let id = app.core.add_site(&found, 0, false, "x", None, When::Now).unwrap();
    let start = Instant::now();
    while app.core.item(id).unwrap().0.phase != Phase::Failed {
        assert!(start.elapsed() < Duration::from_secs(15));
        sleep(Duration::from_millis(20)).await;
    }
    assert!(app.core.item(id).unwrap().0.error.contains("Press the button"), "{:?}", app.core.item(id));
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_continuing_and_a_restart_lose_nothing() {
    let app = app("resume").await;
    app.press(12.0, vec![app.seen("hls/master.m3u8")]).await.unwrap();
    app.log.slow.store(true, std::sync::atomic::Ordering::Relaxed);
    let id = app.core.add_site(&app.found(), 0, false, "My film", None, When::Now).unwrap();
    app.until(id, "a good part", |i| i.done > 700_000).await;
    app.core.stop(&[id]);
    let start = Instant::now();
    while app.core.item(id).unwrap().1.is_some() {
        assert!(start.elapsed() < Duration::from_secs(5), "it stops quickly");
        sleep(Duration::from_millis(10)).await;
    }
    let item = app.core.item(id).unwrap().0;
    let Source::Stream(stream) = &item.source else { panic!() };
    assert!(item.phase == Phase::Paused && stream.written.iter().any(|w| w.parts > 0), "{item:?}");
    let (parts, all) = stream.written.iter().fold((0, 0), |(p, a), w| (p + w.parts, a + w.of));
    // The program ends while it is running, and starts again.
    app.core.resume(&[id]);
    app.until(id, "more", |i| i.done > item.done).await;
    app.core.shut_down().await;
    let App { core, dir, site, log, .. } = app;
    drop(core);
    log.slow.store(false, std::sync::atomic::Ordering::Relaxed);
    let before: usize = log.asked.lock().unwrap().iter().filter(|(p, _)| p.ends_with(".ts")).map(|(_, c)| c.len()).sum();
    let app = open(&dir.join(""), site, log).await;
    let item = app.until(id, "the end", |i| i.phase == Phase::Done).await;
    is_the_film(&item.path(), "big.mp4");
    let after: usize = app.log.asked.lock().unwrap().iter().filter(|(p, _)| p.ends_with(".ts")).map(|(_, c)| c.len()).sum();
    assert!(after - before <= all - parts, "{} of {all} parts were loaded again, {parts} were there already", after - before);
    assert!(item.spent > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_of_links_is_looked_into_and_loaded() {
    let app = app("list").await;
    let site = &app.site;
    std::fs::create_dir_all(&app.dir).unwrap();
    // Parts of downloads that the list no longer knows, for example after a backup was restored.
    let parts = app.dir.join("downloads/.hdm-parts");
    std::fs::create_dir_all(parts.join("1")).unwrap();
    std::fs::write(parts.join("2.part"), b"old").unwrap();
    let file = app.dir.join("my list.csv");
    let many: String = (0..30).map(|n| format!(";{site}/some.zip?{n}\r\n")).collect();
    let rows = format!(
        "Name;Link\r\nLecture 1;{site}/big.mp4\r\n;{site}/hls/master.m3u8\r\n;{site}/single/list.mpd\r\nThe page;{site}/page.html\r\n;{site}/plain.html\r\n;{site}/gone.zip\r\n;http://127.0.0.1:1/x.zip\r\n{many}"
    );
    std::fs::write(&file, rows).unwrap();
    let links = read_file(&file).unwrap().links;
    assert_eq!((links.len(), &links[0]), (37, &Link { url: format!("{site}/big.mp4"), name: "Lecture 1".into(), named: true }));

    let looking = app.core.look_into(links.iter().map(|l| l.url.clone()).collect());
    let answers = || -> HashMap<String, Result<Behind, String>> {
        app.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| if let Event::LinkRead { url, answer } = e { Some((url.replace(site.as_str(), ""), answer.clone())) } else { None })
            .collect()
    };
    let start = Instant::now();
    while answers().len() < links.len() {
        assert!(start.elapsed() < Duration::from_secs(30), "{:?}", answers().keys());
        sleep(Duration::from_millis(20)).await;
    }
    drop(looking);
    let answers = answers();
    let most = app.log.open.lock().unwrap().1;
    assert!(most <= 6, "{most} connections at once to one server"); // three, and perhaps those that are just ending
    assert!(app.log.asked.lock().unwrap().values().flatten().all(String::is_empty), "no cookies for addresses from a file");

    let Ok(Behind::File(film)) = &answers["/big.mp4"] else { panic!("{:?}", answers["/big.mp4"]) };
    let real = std::fs::metadata(films().join("big.mp4")).unwrap().len();
    assert_eq!((film.name.as_str(), film.size, film.detail.as_str(), film.duration.round()), ("big.mp4", Some(real), "360p · H.264", 12.0));
    let Ok(Behind::Video(hls)) = &answers["/hls/master.m3u8"] else { panic!("{:?}", answers["/hls/master.m3u8"]) };
    assert_eq!((hls.title.as_str(), hls.qualities.len(), hls.duration.round()), ("Video", 2, 12.0));
    let Ok(Behind::Video(dash)) = &answers["/single/list.mpd"] else { panic!("{:?}", answers["/single/list.mpd"]) };
    assert_eq!((dash.title.as_str(), dash.qualities.len()), ("single", 2));
    let Ok(Behind::File(page)) = &answers["/page.html"] else { panic!("{:?}", answers["/page.html"]) };
    assert_eq!((page.url.clone(), page.name.as_str(), page.size), (format!("{site}/big.mp4"), "Film - the page.mp4", Some(real)));
    assert_eq!(page.headers, [("Referer".to_string(), format!("{site}/page.html"))]);
    assert_eq!(answers["/plain.html"], Ok(Behind::Page("Only words".into())));
    assert_eq!(answers["/gone.zip"], Err("The file is no longer on the server.".into()));
    assert!(answers["http://127.0.0.1:1/x.zip"].as_ref().is_err_and(|e| e.starts_with("Connection problem")), "{:?}", answers["http://127.0.0.1:1/x.zip"]);

    // Into a queue of its own, in the order of the list, one of them at once and without a window.
    let folder = app.dir.join("downloads/my list");
    let queue = app.core.add_queue("my list", 3);
    let first = app.core.add_link(film, "01 - Lecture 1", folder.clone(), When::Queue(queue)).unwrap();
    let second = app.core.add_site(hls, 1, false, "02 - Film", Some(folder.clone()), When::Queue(queue)).unwrap();
    let single = app.core.add_link(page, &page.name, folder.clone(), When::Quietly).unwrap();
    app.until(single, "the single one", |i| i.phase == Phase::Done).await;
    assert_eq!(app.core.item(first).unwrap().0.phase, Phase::Queued, "the queue has not been started");
    app.core.start_queue(queue);
    for (id, name) in [(first, "01 - Lecture 1.mp4"), (second, "02 - Film.mp4"), (single, "Film - the page.mp4")] {
        let item = app.until(id, name, |i| i.phase == Phase::Done).await;
        assert_eq!((item.name.as_str(), &item.folder), (name, &folder));
    }
    assert_eq!(std::fs::read(folder.join("01 - Lecture 1.mp4")).unwrap(), std::fs::read(films().join("big.mp4")).unwrap());
    is_the_film(&folder.join("02 - Film.mp4"), "small.mp4");
    let started: Vec<(i64, bool)> = app.events.lock().unwrap().iter().filter_map(|e| if let Event::Started { id, by_queue } = e { Some((*id, *by_queue)) } else { None }).collect();
    assert!(started.contains(&(single, true)) && started.iter().all(|s| s.1), "no windows for them: {started:?}");

    // Loaded already: known again, until the file is gone.
    assert_eq!([app.core.known(&film.url), app.core.known(&format!("{site}/hls/master.m3u8")), app.core.known("https://a.org")], [Some(single), Some(second), None]);
    std::fs::remove_file(folder.join("02 - Film.mp4")).unwrap();
    assert_eq!(app.core.known(&format!("{site}/hls/master.m3u8")), None);
}
