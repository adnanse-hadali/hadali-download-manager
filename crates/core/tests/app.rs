//! The core with a pretended browser and a pretended website.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hdm_core::protocol::{Codec, FromBrowser, ToBrowser, Video, read_frame, write_frame};
use hdm_core::{Core, Event, MAIN_QUEUE, Phase, Queue, Settings, Source, When, link};
use interprocess::local_socket::tokio::Stream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::sleep;

/// /ok = 300 KB file, /login = a web page instead of the file, /slow = 3 MB at 1 MB/s, /big = 60 MB at once, /none = 404
async fn website() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut head = vec![0; 8192];
                loop {
                    let n = s.read(&mut head).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let text = String::from_utf8_lossy(&head[..n]).to_ascii_lowercase();
                    let path = text.split(' ').nth(1).unwrap_or("").to_string();
                    if path.contains("none") {
                        let _ = s.write_all(b"HTTP/1.1 404 No\r\nContent-Length: 0\r\n\r\n").await;
                        continue;
                    }
                    let (size, kind) = if path.contains("slow") {
                        (3_000_000, "application/zip")
                    } else if path.contains("big") {
                        (60_000_000, "application/zip")
                    } else if path.contains("login") {
                        (2000, "text/html")
                    } else {
                        (300_000, "application/zip")
                    };
                    let range = text
                        .split("range: bytes=")
                        .nth(1)
                        .and_then(|r| r.split("\r\n").next()?.split_once('-').map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse().map_or(size, |b: usize| b + 1))));
                    let (a, b) = range.unwrap_or((0, size));
                    let answer = format!("HTTP/1.1 206 P\r\nContent-Type: {kind}\r\nContent-Range: bytes {a}-{}/{size}\r\nContent-Length: {}\r\n\r\n", b - 1, b - a);
                    if s.write_all(answer.as_bytes()).await.is_err() {
                        return;
                    }
                    for at in (a..b).step_by(10_000) {
                        let part: Vec<u8> = (at..(at + 10_000).min(b)).map(|i| (i % 251) as u8).collect();
                        if s.write_all(&part).await.is_err() {
                            return;
                        }
                        if path.contains("slow") {
                            sleep(Duration::from_millis(40)).await;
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
}

async fn app(name: &str, change: impl FnOnce(&mut Settings)) -> App {
    let dir = std::env::temp_dir().join(format!("hdm-core-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let app = open(&dir).await;
    let mut settings = Settings { folder: dir.join("downloads"), ..Settings::default() };
    change(&mut settings);
    app.core.set_settings(settings);
    app
}

async fn open(dir: &Path) -> App {
    let events: Arc<Mutex<Vec<Event>>> = Arc::default();
    let e = events.clone();
    let core = Core::start(&dir.join("data"), move |event| e.lock().unwrap().push(event)).await.unwrap();
    App { core, events, dir: dir.into() }
}

impl App {
    async fn browser(&self) -> Stream {
        let stream = link::connect(&self.dir.join("data")).await.unwrap();
        tell(&stream, FromBrowser::Hello { browser: "Test".into(), version: env!("CARGO_PKG_VERSION").into(), youtube: true }).await;
        assert!(matches!(hear(&stream).await, ToBrowser::Settings { .. }));
        stream
    }

    async fn until(&self, what: &str, id: i64, test: impl Fn(&hdm_core::Item) -> bool) -> hdm_core::Item {
        let start = Instant::now();
        loop {
            let item = self.core.item(id).unwrap_or_else(|| panic!("item {id} is gone")).0;
            // Done: the file is there. Finished: HDM has also cleaned up, which takes a moment on a slow disk.
            let cleaned = || self.events.lock().unwrap().iter().any(|e| matches!(e, Event::Finished(i) if *i == id));
            if test(&item) && (item.phase != Phase::Done || cleaned()) {
                return item;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "waiting for {what}: {item:?}");
            sleep(Duration::from_millis(20)).await;
        }
    }
}

async fn tell(mut stream: &Stream, message: FromBrowser) {
    write_frame(&mut stream, &serde_json::to_vec(&message).unwrap()).await.unwrap();
}

async fn hear(mut stream: &Stream) -> ToBrowser {
    let frame = tokio::time::timeout(Duration::from_secs(10), read_frame(&mut stream)).await.expect("an answer").unwrap().unwrap();
    serde_json::from_slice(&frame).unwrap()
}

fn file(req: u64, url: String) -> FromBrowser {
    FromBrowser::File { req, url, name: format!("file {req}.zip"), mime: "application/zip".into(), size: None, headers: vec![("Cookie".into(), "secret=1".into())] }
}

fn taken(answer: ToBrowser) -> bool {
    let ToBrowser::Take { take, .. } = answer else { panic!("{answer:?}") };
    take
}

#[tokio::test(flavor = "multi_thread")]
async fn youtube_is_asked_only_of_a_browser_that_can() {
    let app = app("editions", |_| {}).await;
    let store = link::connect(&app.dir.join("data")).await.unwrap();
    tell(&store, FromBrowser::Hello { browser: "Store".into(), version: env!("CARGO_PKG_VERSION").into(), youtube: false }).await;
    assert!(matches!(hear(&store).await, ToBrowser::Settings { .. }));
    let question = || ToBrowser::ReadVideo { id: "rz1B4B2yBZY".into() };
    assert_eq!((app.core.browser_names(), app.core.ask_browser(question())), (vec!["Store (no YouTube)".to_string()], false));
    let full = app.browser().await;
    // The store's edition was used last, and is still not asked.
    tell(&store, FromBrowser::List { url: String::new() }).await;
    sleep(Duration::from_millis(200)).await;
    assert!(app.core.youtube_connected() && app.core.ask_browser(question()));
    assert!(matches!(hear(&full).await, ToBrowser::ReadVideo { .. }));
    // An older extension says nothing about it, and can.
    let old: FromBrowser = serde_json::from_str(r#"{"t":"hello","browser":"Old","version":"0.6.2"}"#).unwrap();
    assert!(matches!(old, FromBrowser::Hello { youtube: true, .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caught_download_waits_for_the_popup() {
    let (site, app) = (website().await, app("catch", |_| {}).await);
    let browser = app.browser().await;
    tell(&browser, file(1, format!("{site}/ok"))).await;
    assert!(taken(hear(&browser).await));
    let id = app.core.items()[0].0.id;
    assert!(app.events.lock().unwrap().iter().any(|e| matches!(e, Event::AskFile(i) if *i == id)));
    app.until("the data", id, |i| i.done == 300_000).await;
    sleep(Duration::from_millis(200)).await;
    assert_eq!(app.core.item(id).unwrap().0.phase, Phase::Asking, "nothing is final before the answer");
    app.core.confirm(id, "../my name.zip", &app.dir.join("other"), When::Now);
    let item = app.until("the end", id, |i| i.phase == Phase::Done).await;
    assert_eq!(item.path(), app.dir.join("other/my name.zip"));
    assert_eq!(std::fs::read(item.path()).unwrap().len(), 300_000);
    assert!(matches!(&item.source, Source::File { headers, .. } if headers.is_empty()), "cookies are forgotten");
    assert!(item.finished >= item.added && item.added > 1_700_000_000);
    assert!((1..10_000).contains(&item.spent), "a short download took time too: {} ms", item.spent);
    for name in ["hdm.db", "hdm.db-wal"] {
        let raw = std::fs::read(app.dir.join("data").join(name)).unwrap();
        assert!(!raw.windows(8).any(|w| w == b"secret=1"), "and not left in {name}");
    }
    assert!(!app.dir.join("downloads/.hdm-parts").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_browser_keeps_what_we_cannot_load() {
    let (site, app) = (website().await, app("refuse", |_| {}).await);
    let browser = app.browser().await;
    for (req, path) in [(1, "login"), (2, "none")] {
        tell(&browser, file(req, format!("{site}/{path}"))).await;
        assert!(!taken(hear(&browser).await), "{path}");
    }
    tell(&browser, file(3, "file:///etc/passwd".into())).await;
    assert!(!taken(hear(&browser).await));
    app.core.set_settings(Settings { catch: false, ..app.core.settings() });
    assert!(matches!(hear(&browser).await, ToBrowser::Settings { catch: false, .. }));
    tell(&browser, file(4, format!("{site}/ok"))).await;
    assert!(!taken(hear(&browser).await), "switched off");
    sleep(Duration::from_millis(300)).await;
    assert!(app.core.items().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_the_start_window_leaves_nothing() {
    let (site, app) = (website().await, app("cancel", |s| s.preload = false).await);
    let browser = app.browser().await;
    tell(&browser, file(1, format!("{site}/slow"))).await;
    assert!(taken(hear(&browser).await));
    let id = app.core.items()[0].0.id;
    sleep(Duration::from_millis(500)).await;
    let (before, live) = app.core.item(id).unwrap();
    assert!(live.is_none() && before.size == Some(3_000_000) && before.done < 1_000_000, "it waits without loading: {before:?}");
    app.core.remove(&[id], false);
    sleep(Duration::from_millis(300)).await;
    assert!(app.core.items().is_empty() && !app.dir.join("downloads/.hdm-parts").exists());
    // The same without an answer: the program ends while the window is open.
    tell(&browser, file(2, format!("{site}/slow"))).await;
    assert!(taken(hear(&browser).await));
    app.core.shut_down().await;
    let App { core, dir, .. } = app;
    drop(core);
    let app = open(&dir).await;
    assert!(app.core.items().is_empty() && !dir.join("downloads/.hdm-parts").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn later_means_the_queue() {
    let (site, app) = (website().await, app("later", |_| {}).await);
    let browser = app.browser().await;
    let mut ids = vec![];
    for req in 1..=3 {
        tell(&browser, file(req, format!("{site}/slow"))).await;
        assert!(taken(hear(&browser).await));
        ids.push(app.core.items().last().unwrap().0.id);
    }
    for id in &ids {
        app.core.confirm(*id, &format!("{id}.zip"), &app.dir.join("out"), When::Queue(MAIN_QUEUE));
    }
    sleep(Duration::from_millis(700)).await;
    let phases = |c: &Core| c.items().iter().map(|(i, _)| i.phase).collect::<Vec<_>>();
    assert_eq!(phases(&app.core), [Phase::Queued; 3], "nothing runs before the queue is started");
    assert!(app.core.items().iter().all(|(_, live)| live.is_none()));
    app.core.set_queue(Queue { at_once: 1, ..app.core.queue(MAIN_QUEUE).unwrap() });
    app.core.move_in_queue(ids[2], true);
    app.core.move_in_queue(ids[2], true);
    app.core.start_queue(MAIN_QUEUE);
    sleep(Duration::from_millis(300)).await;
    assert_eq!(phases(&app.core), [Phase::Queued, Phase::Queued, Phase::Running], "one at a time, in the new order");
    app.core.stop_queue(MAIN_QUEUE);
    sleep(Duration::from_millis(400)).await;
    assert_eq!(phases(&app.core), [Phase::Queued; 3]);
    assert!(!app.core.queue(MAIN_QUEUE).unwrap().running);
    // One of them right now, although its queue rests.
    app.core.confirm(ids[1], "now.zip", &app.dir.join("out"), When::Now);
    app.until("the single one", ids[1], |i| i.phase == Phase::Done).await;
    assert_eq!(app.core.item(ids[0]).unwrap().0.phase, Phase::Queued);
    app.core.start_queue(MAIN_QUEUE);
    for id in [ids[0], ids[2]] {
        let item = app.until("the end", id, |i| i.phase == Phase::Done).await;
        assert!(std::fs::read(item.path()).unwrap().iter().enumerate().all(|(i, b)| *b == (i % 251) as u8));
    }
    sleep(Duration::from_millis(300)).await;
    assert!(!app.core.queue(MAIN_QUEUE).unwrap().running, "a queue without work ends");
}

#[tokio::test(flavor = "multi_thread")]
async fn queues_can_be_made_changed_and_removed() {
    let (site, app) = (website().await, app("queues", |_| {}).await);
    let night = app.core.add_queue("Night", 3);
    let twin = app.core.add_queue("Night", 1);
    assert_eq!(app.core.queues().iter().map(|q| q.name.as_str()).collect::<Vec<_>>(), ["Main queue", "Night", "Night 2"]);
    app.core.set_queue(Queue { name: " ".into(), max_speed: 400_000, ..app.core.queue(night).unwrap() });
    assert_eq!(app.core.queue(night).unwrap().name, "Night", "a name is needed");
    let id = app.core.add_file(&format!("{site}/ok"), vec![], Some("a.zip".into()), When::Queue(night)).unwrap();
    let start = Instant::now();
    app.core.start_queue(night);
    app.until("the end", id, |i| i.phase == Phase::Done).await;
    assert!((0.5..2.0).contains(&start.elapsed().as_secs_f64()), "300 KB at 400 KB/s took {:?}", start.elapsed());
    let id = app.core.add_file(&format!("{site}/ok"), vec![], Some("b.zip".into()), When::Queue(twin)).unwrap();
    app.core.set_settings(Settings { later_queue: twin, ..app.core.settings() });
    app.core.remove_queue(twin);
    app.core.remove_queue(MAIN_QUEUE);
    assert_eq!(app.core.queues().len(), 2);
    assert_eq!((app.core.item(id).unwrap().0.queue, app.core.settings().later_queue), (MAIN_QUEUE, MAIN_QUEUE));
    app.core.move_to_queue(&[id], 0);
    assert_eq!(app.core.item(id).unwrap().0.phase, Phase::Paused, "out of the queue it waits for the user");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_limit_counts_while_the_download_runs() {
    let (site, app) = (website().await, app("own", |s| s.connections = 1).await);
    let id = app.core.add_file(&format!("{site}/slow"), vec![], Some("a.zip".into()), When::Now).unwrap();
    app.until("the start", id, |i| i.done > 100_000).await;
    app.core.set_limit(id, 50_000);
    sleep(Duration::from_millis(900)).await;
    let before = app.core.item(id).unwrap().0.done;
    sleep(Duration::from_secs(2)).await;
    let (item, live) = app.core.item(id).unwrap();
    assert!((item.done - before) < 220_000, "{} bytes in 2 s at 50 KB/s", item.done - before);
    assert_eq!(live.unwrap().connections, 1);
    app.core.set_limit(id, 0);
    app.until("the end", id, |i| i.phase == Phase::Done).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn many_started_together_wait_for_each_other_and_survive_a_restart() {
    let (site, app1) = (
        website().await,
        app("restart", |s| {
            s.files_at_once = 2;
            s.connections = 1;
        })
        .await,
    );
    let ids: Vec<i64> = (0..4).map(|i| app1.core.add_file(&format!("{site}/slow"), vec![], Some(format!("{i}.zip")), When::Now).unwrap()).collect();
    let phases = |c: &Core| c.items().iter().map(|(i, _)| i.phase).collect::<Vec<_>>();
    sleep(Duration::from_millis(200)).await;
    assert_eq!(phases(&app1.core), [Phase::Running; 4], "what the user starts, starts");
    app1.core.stop(&ids);
    sleep(Duration::from_millis(500)).await;
    assert_eq!(phases(&app1.core), [Phase::Paused; 4]);
    app1.core.resume(&ids);
    sleep(Duration::from_millis(900)).await;
    assert_eq!(phases(&app1.core), [Phase::Running, Phase::Running, Phase::Queued, Phase::Queued]);
    // Stop and start again faster than the transfer can end.
    app1.core.stop(&ids[..1]);
    app1.core.resume(&ids[..1]);
    sleep(Duration::from_millis(500)).await;
    let (item, live) = app1.core.item(ids[0]).unwrap();
    assert!(item.phase == Phase::Running && live.is_some(), "{item:?}");
    let before = app1.core.item(ids[1]).unwrap().0.done;
    assert!(before > 100_000);
    app1.core.shut_down().await;
    let App { core, events: _, dir } = app1;
    // A second process would start with a fresh runtime; here the old core just stays silent behind its removed channel.
    drop(core);
    let app2 = open(&dir).await;
    let after = app2.core.item(ids[1]).unwrap().0;
    assert!(after.done >= before && matches!(&after.source, Source::File { resume: Some(_), .. }), "{after:?}");
    app2.core.set_settings(Settings { connections: 8, ..app2.core.settings() });
    for id in ids {
        let item = app2.until("the end", id, |i| i.phase == Phase::Done).await;
        assert!(std::fs::read(item.path()).unwrap().iter().enumerate().all(|(i, b)| *b == (i % 251) as u8), "content of {id}");
    }
}

/// The list of version 0.2, when the app was called Grab.
#[tokio::test(flavor = "multi_thread")]
async fn the_old_list_moves_along() {
    let base = std::env::temp_dir().join(format!("hdm-core-{}-old", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("grab")).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/grab-0.2.db"), base.join("grab/grab.db")).unwrap();
    let core = Core::start(&base.join("hdm"), |_| {}).await.unwrap();
    let items = core.items();
    let seen: Vec<_> = items.iter().map(|(i, _)| (i.name.as_str(), i.phase, i.queue, i.added)).collect();
    assert_eq!(seen, [("old film.mkv", Phase::Done, 0, 1_798_000_000), ("half.zip", Phase::Paused, 0, 1_798_000_100)]);
    let settings = core.settings();
    assert!(settings.ask && settings.connections == 12, "asks again, everything else stays: {settings:?}");
    assert_eq!(core.queues().len(), 1);
    assert!(base.join("grab/grab.db").exists(), "the old one stays as a backup");
}

fn piece(name: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../media/tests/data").join(name)).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_is_collected_from_the_browser() {
    let app = app("video", |_| {}).await;
    let video = Video { id: "abc".into(), title: "A/B: test?".into(), channel: "Me".into(), duration: 6.0, ..Video::default() };
    let id = app.core.add_video(&video, 72, Codec::Best, Some("01 - A/B: test?"), None, When::Now).unwrap();
    sleep(Duration::from_millis(100)).await;
    assert!(app.core.item(id).unwrap().1.unwrap().note.contains("Waiting for your browser"));
    let browser = app.browser().await;
    let ToBrowser::Capture { job, lane, height: 72, at: 0.0, .. } = hear(&browser).await else { panic!() };
    let send = async |stream: u32, name: &str, upto: usize| {
        tell(&browser, FromBrowser::CapOpen { job, lane, stream, mime: "video/webm".into() }).await;
        for part in piece(name)[..upto.min(piece(name).len())].chunks(4000) {
            tell(&browser, FromBrowser::CapData { job, lane, stream, d: STANDARD.encode(part) }).await;
        }
    };
    let state = |ended| FromBrowser::CapState { job, lane, at: 1.0, ad: false, ended, broken: None, error: None };
    send(1, "v-ad.webm", usize::MAX).await; // an advert first
    send(2, "a.webm", usize::MAX).await;
    send(3, "v.webm", 25_000).await; // only the first half
    tell(&browser, state(true)).await;
    let ToBrowser::CapSeek { at, .. } = hear(&browser).await else { panic!("asks for the rest") };
    assert!((1.0..5.0).contains(&at), "{at}");
    send(4, "v.webm", usize::MAX).await;
    tell(&browser, state(false)).await;
    assert!(matches!(hear(&browser).await, ToBrowser::CapStop { .. }));
    let item = app.until("the joined file", id, |i| matches!(i.phase, Phase::Done | Phase::Failed)).await;
    assert_eq!((item.phase, item.error.as_str(), item.name.as_str()), (Phase::Done, "", "01 - A-B - test.mkv"));
    assert!(item.size.unwrap() > 60_000 && item.spent > 0);
    assert!(!app.dir.join("downloads/.hdm-parts").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_whose_player_gave_up_is_opened_again() {
    let app = app("broken", |_| {}).await;
    let browser = app.browser().await;
    let id = app.core.add_video(&Video { id: "abc".into(), title: "Try".into(), duration: 6.0, ..Video::default() }, 72, Codec::Best, None, None, When::Now).unwrap();
    let ToBrowser::Capture { job, lane, at: 0.0, .. } = hear(&browser).await else { panic!() };
    let send = async |stream: u32, name: &str, upto: usize| {
        tell(&browser, FromBrowser::CapOpen { job, lane, stream, mime: "video/webm".into() }).await;
        for part in piece(name)[..upto.min(piece(name).len())].chunks(4000) {
            tell(&browser, FromBrowser::CapData { job, lane, stream, d: STANDARD.encode(part) }).await;
        }
    };
    let state = |broken: Option<&str>| FromBrowser::CapState { job, lane, at: 1.0, ad: false, ended: false, broken: broken.map(Into::into), error: None };
    send(1, "a.webm", usize::MAX).await;
    send(2, "v.webm", 25_000).await;
    tell(&browser, state(None)).await;
    let since = std::time::Instant::now();
    tell(&browser, state(Some("Something went wrong."))).await;
    assert!(matches!(hear(&browser).await, ToBrowser::CapStop { reuse: false, .. }));
    let ToBrowser::Capture { at, .. } = hear(&browser).await else { panic!("opens the page again") };
    assert!((1.0..5.0).contains(&at) && (4..10).contains(&since.elapsed().as_secs()), "{at} after {:?}", since.elapsed());
    send(3, "v.webm", usize::MAX).await;
    tell(&browser, state(None)).await;
    let item = app.until("the joined file", id, |i| matches!(i.phase, Phase::Done | Phase::Failed)).await;
    assert_eq!((item.phase, item.error.as_str()), (Phase::Done, ""));
}

/// It keeps sending, but not what is missing, for example because it changed to another quality by itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_player_that_leaves_out_a_part_is_replaced() {
    let app = app("leaves", |_| {}).await;
    let browser = app.browser().await;
    let id = app.core.add_video(&Video { id: "abc".into(), title: "Part".into(), duration: 6.0, ..Video::default() }, 72, Codec::Best, None, None, When::Now).unwrap();
    let ToBrowser::Capture { job, lane: first, at: 0.0, .. } = hear(&browser).await else { panic!() };
    let send = async |lane: u32, stream: u32, name: &str, upto: usize| {
        tell(&browser, FromBrowser::CapOpen { job, lane, stream, mime: "video/webm".into() }).await;
        for part in piece(name)[..upto.min(piece(name).len())].chunks(4000) {
            tell(&browser, FromBrowser::CapData { job, lane, stream, d: STANDARD.encode(part) }).await;
        }
    };
    let state = |lane: u32, ended| FromBrowser::CapState { job, lane, at: 1.0, ad: false, ended, broken: None, error: None };
    send(first, 1, "a.webm", usize::MAX).await;
    send(first, 2, "v.webm", 25_000).await;
    tell(&browser, state(first, true)).await;
    let ToBrowser::CapSeek { at: missing, .. } = hear(&browser).await else { panic!("asks for the rest") };
    send(first, 3, "v-ad.webm", usize::MAX).await; // something else
    tell(&browser, state(first, true)).await;
    assert!(matches!(hear(&browser).await, ToBrowser::CapStop { reuse: false, .. }), "this page is of no use any more");
    let ToBrowser::Capture { lane, at, .. } = hear(&browser).await else { panic!("opens a fresh page") };
    assert!(lane != first && at < missing, "begins earlier: {at}, missing {missing}");
    send(lane, 4, "v.webm", usize::MAX).await;
    tell(&browser, state(lane, false)).await;
    let item = app.until("the joined file", id, |i| matches!(i.phase, Phase::Done | Phase::Failed)).await;
    assert_eq!((item.phase, item.error.as_str()), (Phase::Done, ""));
}

/// Everything a video needs, in one go.
async fn send_all(browser: &Stream, job: i64, lane: u32) {
    for (stream, name) in [(1, "a.webm"), (2, "v.webm")] {
        tell(browser, FromBrowser::CapOpen { job, lane, stream, mime: "video/webm".into() }).await;
        for part in piece(name).chunks(4000) {
            tell(browser, FromBrowser::CapData { job, lane, stream, d: STANDARD.encode(part) }).await;
        }
    }
    tell(browser, FromBrowser::CapState { job, lane, at: 6.0, ad: false, ended: true, broken: None, error: None }).await;
}

fn refused(job: i64, lane: u32, why: &str) -> FromBrowser {
    FromBrowser::CapState { job, lane, at: 0.0, ad: false, ended: false, broken: None, error: Some(why.into()) }
}

/// YouTube turns us away for a while. Nobody has to do anything: all videos wait, then one asks again, then the others go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_by_youtube_is_waited_out() {
    hdm_core::HURRY.store(60, std::sync::atomic::Ordering::Relaxed); // two minutes become two seconds
    let app = app("bot", |s| s.videos_at_once = 2).await;
    let browser = app.browser().await;
    let add = |n: &str| app.core.add_video(&Video { id: n.into(), title: n.into(), duration: 6.0, ..Video::default() }, 72, Codec::Best, None, None, When::Now).unwrap();
    let first = add("one");
    let ToBrowser::Capture { job, lane, .. } = hear(&browser).await else { panic!() };
    let since = Instant::now();
    tell(&browser, refused(job, lane, "Sign in to confirm you’re not a bot")).await;
    assert!(matches!(hear(&browser).await, ToBrowser::CapStop { lane: None, reuse: false, .. }));
    let second = add("two");
    sleep(Duration::from_millis(900)).await;
    for id in [first, second] {
        let (item, live) = app.core.item(id).unwrap();
        let live = live.unwrap();
        assert_eq!((item.phase, item.error.as_str(), live.waiting), (Phase::Running, "", true), "nothing looks failed");
        assert!(live.note.contains("Trying again in 0:0"), "{}", live.note);
    }
    // The pause is over: exactly one asks.
    let ToBrowser::Capture { job, lane, .. } = hear(&browser).await else { panic!("tries again") };
    assert!((1.9..5.0).contains(&since.elapsed().as_secs_f64()), "{:?}", since.elapsed());
    assert!(tokio::time::timeout(Duration::from_millis(1200), read_frame(&mut &browser)).await.is_err(), "the other one still waits");
    send_all(&browser, job, lane).await;
    app.until("the first", job, |i| i.phase == Phase::Done).await;
    let other = loop {
        match hear(&browser).await {
            ToBrowser::Capture { job: next, lane, .. } if next != job => break (next, lane),
            ToBrowser::CapStop { .. } => {}
            more => panic!("{more:?}"),
        }
    };
    send_all(&browser, other.0, other.1).await;
    app.until("the second", other.0, |i| i.phase == Phase::Done).await;
}

/// It happens in the middle: what is loaded stays, and only the rest is asked for.
#[tokio::test(flavor = "multi_thread")]
async fn trouble_in_the_middle_costs_nothing() {
    hdm_core::HURRY.store(60, std::sync::atomic::Ordering::Relaxed);
    let app = app("middle", |_| {}).await;
    let browser = app.browser().await;
    let id = app.core.add_video(&Video { id: "abc".into(), title: "Mid".into(), duration: 6.0, ..Video::default() }, 72, Codec::Best, None, None, When::Now).unwrap();
    let ToBrowser::Capture { job, lane, at: 0.0, .. } = hear(&browser).await else { panic!() };
    for (stream, name, upto) in [(1, "a.webm", usize::MAX), (2, "v.webm", 25_000)] {
        tell(&browser, FromBrowser::CapOpen { job, lane, stream, mime: "video/webm".into() }).await;
        let all = piece(name);
        for part in all[..upto.min(all.len())].chunks(4000) {
            tell(&browser, FromBrowser::CapData { job, lane, stream, d: STANDARD.encode(part) }).await;
        }
    }
    tell(&browser, refused(job, lane, "Video unavailable")).await;
    assert!(matches!(hear(&browser).await, ToBrowser::CapStop { .. }));
    let ToBrowser::Capture { job, lane, at, .. } = hear(&browser).await else { panic!("goes on") };
    assert!((1.0..5.0).contains(&at), "from where it was: {at}");
    assert!(app.core.item(id).unwrap().0.done > 10_000);
    send_all(&browser, job, lane).await;
    app.until("the file", id, |i| i.phase == Phase::Done).await;
}

/// Waiting would not help here, and only the user can do something about it.
#[tokio::test(flavor = "multi_thread")]
async fn a_final_no_is_shown_as_it_is() {
    let app = app("no", |_| {}).await;
    let browser = app.browser().await;
    let id = app.core.add_video(&Video { id: "abc".into(), duration: 6.0, ..Video::default() }, 0, Codec::Best, None, None, When::Now).unwrap();
    let ToBrowser::Capture { job, lane, .. } = hear(&browser).await else { panic!() };
    tell(&browser, refused(job, lane, "This video is private")).await;
    let item = app.until("the refusal", id, |i| i.phase == Phase::Failed).await;
    assert!(item.error.contains("private"));
    app.core.remove(&[id], false);
    sleep(Duration::from_millis(300)).await;
    assert!(app.core.items().is_empty() && !app.dir.join("downloads/.hdm-parts").exists());
}

/// Many changes at the same moment: "Download later" must never start anything, and nothing may be loaded twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn later_stays_later_in_a_crowd() {
    let (site, app) = (website().await, app("crowd", |s| s.files_at_once = 50).await);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Each of these looks for something to start.
    let busy: Vec<_> = (0..3)
        .map(|_| {
            let (core, stop) = (app.core.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    core.set_queue(core.queue(MAIN_QUEUE).unwrap());
                }
            })
        })
        .collect();
    let ids: Vec<i64> = (0..60).map(|n| app.core.add_file(&format!("{site}/ok{n}"), vec![], Some(format!("{n}.zip")), When::Queue(MAIN_QUEUE)).unwrap()).collect();
    sleep(Duration::from_millis(200)).await;
    let early = app.core.items().iter().filter(|(i, _)| i.phase != Phase::Queued).count();
    // Now all of them, eight at a time.
    app.core.set_queue(Queue { at_once: 8, ..app.core.queue(MAIN_QUEUE).unwrap() });
    app.core.start_queue(MAIN_QUEUE);
    for id in &ids {
        app.until("each one", *id, |i| i.phase == Phase::Done).await;
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    busy.into_iter().for_each(|t| t.join().unwrap());
    assert_eq!(early, 0, "started although they were for later");
    let started = app.events.lock().unwrap().iter().filter(|e| matches!(e, Event::Started { .. })).count();
    assert_eq!(started, ids.len(), "each one is started once");
    assert_eq!(std::fs::read_dir(app.dir.join("downloads")).unwrap().filter(|f| f.as_ref().unwrap().path().is_file()).count(), ids.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_can_be_stopped_and_resumed_at_once() {
    let app = app("again", |_| {}).await;
    let browser = app.browser().await;
    let id = app.core.add_video(&Video { id: "abc".into(), title: "Try".into(), duration: 6.0, ..Video::default() }, 72, Codec::Best, None, None, When::Now).unwrap();
    assert!(matches!(hear(&browser).await, ToBrowser::Capture { .. }));
    app.core.stop(&[id]);
    app.core.resume(&[id]);
    assert!(matches!(hear(&browser).await, ToBrowser::CapStop { .. }));
    assert!(matches!(hear(&browser).await, ToBrowser::Capture { .. }), "goes on by itself");
    assert_eq!(app.core.item(id).unwrap().0.phase, Phase::Running);
}

/// The total limit plays the part of the line, which two downloads share.
#[tokio::test(flavor = "multi_thread")]
async fn a_queue_gets_its_minimum_speed_from_the_others() {
    let (site, app) = (website().await, app("minimum", |s| s.speed_limit = 2_000_000).await);
    let important = app.core.add_queue("Important", 1);
    app.core.set_queue(Queue { min_speed: 1_500_000, ..app.core.queue(important).unwrap() });
    let other = app.core.add_file(&format!("{site}/big1"), vec![], Some("other.zip".into()), When::Now).unwrap();
    let first = app.core.add_file(&format!("{site}/big2"), vec![], Some("first.zip".into()), When::Queue(important)).unwrap();
    app.core.start_queue(important);
    sleep(Duration::from_secs(12)).await; // it is brought about step by step
    let (mut ours, mut theirs) = (0.0, 0.0);
    for _ in 0..16 {
        sleep(Duration::from_millis(250)).await;
        let speed = |id: i64| app.core.item(id).unwrap().1.map_or(0.0, |l| l.speed / 16.0);
        (ours, theirs) = (ours + speed(first), theirs + speed(other));
    }
    println!("the queue {ours:.0}, the other {theirs:.0}");
    assert!(ours > 1_350_000.0 && theirs > 20_000.0, "the queue {ours}, the other {theirs}");
    app.core.remove(&[first, other], true);
}

/// A minute of the day, some minutes from now.
fn minute(from_now: i64) -> Option<u16> {
    use chrono::Timelike;
    let at = chrono::Local::now() + chrono::Duration::minutes(from_now);
    Some((at.hour() * 60 + at.minute()) as u16)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missed_start_time_is_made_up_for() {
    let (site, app) = (website().await, app("missed", |_| {}).await);
    let id = app.core.add_file(&format!("{site}/ok"), vec![], None, When::Queue(MAIN_QUEUE)).unwrap();
    app.core.set_queue(Queue { start_at: minute(-3), stop_at: minute(5), ..app.core.queue(MAIN_QUEUE).unwrap() });
    sleep(Duration::from_millis(300)).await;
    assert_eq!(app.core.item(id).unwrap().0.phase, Phase::Queued);
    app.core.shut_down().await;
    let App { core, dir, .. } = app;
    drop(core);
    let app = open(&dir).await;
    app.until("the start after the restart", id, |i| i.phase == Phase::Done).await;
}

/// Waits for the real clock, up to two minutes: cargo test -- --ignored
#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes up to two minutes"]
async fn a_queue_starts_and_stops_by_the_clock() {
    let (site, app) = (website().await, app("clock", |s| s.speed_limit = 100_000).await);
    let id = app.core.add_file(&format!("{site}/big"), vec![], None, When::Queue(MAIN_QUEUE)).unwrap();
    app.core.set_queue(Queue { start_at: minute(1), stop_at: minute(2), ..app.core.queue(MAIN_QUEUE).unwrap() });
    let (mut started, mut stopped) = (None, None);
    let since = Instant::now();
    while since.elapsed() < Duration::from_secs(125) && stopped.is_none() {
        match app.core.item(id).unwrap().0.phase {
            Phase::Running if started.is_none() => started = Some(chrono::Local::now().format("%S").to_string()),
            Phase::Queued if started.is_some() => stopped = Some(chrono::Local::now().format("%S").to_string()),
            _ => {}
        }
        sleep(Duration::from_millis(100)).await;
    }
    println!("started at second {started:?}, stopped at second {stopped:?}");
    assert!(started.is_some_and(|s| s.as_str() < "03") && stopped.is_some_and(|s| s.as_str() < "03"));
}
