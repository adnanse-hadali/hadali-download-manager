//! The engine against servers that behave well, badly, and in between. Everything runs on 127.0.0.1.
use engine::{Control, Engine, Error, Job, Limiter, Mode, State};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::sleep;

const MB: usize = 1024 * 1024;

#[derive(Clone)]
struct Opts {
    size: usize,
    /// Bytes per second for each connection.
    rate: usize,
    ranges: bool,
    length: bool,
    if_range_broken: bool,
    /// This connection (counted from 1) is very slow.
    slow: usize,
    /// More connections than this get error 503.
    max: usize,
    /// Every second connection is cut after so many bytes.
    cut: usize,
    status: u16,
    headers: Vec<(&'static str, &'static str)>,
}

impl Default for Opts {
    fn default() -> Self {
        Self { size: 8 * MB, rate: 2 * MB, ranges: true, length: true, if_range_broken: false, slow: 0, max: 99, cut: 0, status: 200, headers: vec![] }
    }
}

#[derive(Default)]
struct Stats {
    opened: AtomicUsize,
    now: AtomicUsize,
    most: AtomicUsize,
    sent: AtomicU64,
    version: AtomicUsize,
    last_headers: Mutex<HashMap<String, String>>,
}

struct Server {
    url: String,
    stats: Arc<Stats>,
}

fn content(size: usize) -> Vec<u8> {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut out = Vec::with_capacity(size + 8);
    while out.len() < size {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(size);
    out
}

async fn serve(opts: Opts) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/files/test%20file.bin?token=secret", listener.local_addr().unwrap());
    let stats = Arc::new(Stats::default());
    let (s, data) = (stats.clone(), Arc::new(content(opts.size)));
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let (opts, stats, data) = (opts.clone(), s.clone(), data.clone());
            tokio::spawn(async move {
                let id = stats.opened.fetch_add(1, SeqCst) + 1;
                let now = stats.now.fetch_add(1, SeqCst) + 1;
                stats.most.fetch_max(now, SeqCst);
                let _ = talk(socket, &opts, &stats, &data, id).await;
                stats.now.fetch_sub(1, SeqCst);
            });
        }
    });
    Server { url, stats }
}

async fn talk(socket: TcpStream, opts: &Opts, stats: &Stats, data: &[u8], id: usize) -> std::io::Result<()> {
    let mut socket = BufReader::new(socket);
    let mut sent_here = 0;
    loop {
        let mut headers = HashMap::new();
        let mut line = String::new();
        if socket.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        loop {
            line.clear();
            socket.read_line(&mut line).await?;
            let Some((k, v)) = line.trim_end().split_once(": ") else {
                break;
            };
            headers.insert(k.to_ascii_lowercase(), v.to_string());
        }
        *stats.last_headers.lock().unwrap() = headers.clone();
        let etag = format!("\"v{}\"", stats.version.load(SeqCst));
        let mut head = String::new();
        let range = headers.get("range").and_then(|r| r.strip_prefix("bytes=")?.split_once('-').map(|(a, b)| (a.to_string(), b.to_string())));
        let mut span = 0..data.len();
        let mut code = opts.status;
        if stats.now.load(SeqCst) > opts.max {
            code = 503;
        }
        let whole = headers.get("if-range").is_some_and(|m| *m != etag || opts.if_range_broken);
        if code == 200
            && opts.ranges
            && !whole
            && let Some((a, b)) = range
        {
            let a: usize = a.parse().unwrap();
            let b = b.parse::<usize>().map_or(data.len(), |b| (b + 1).min(data.len()));
            if a >= data.len() {
                code = 416;
            } else {
                code = 206;
                head += &format!("Content-Range: bytes {a}-{}/{}\r\n", b - 1, data.len());
                span = a..b;
            }
        }
        if code >= 400 {
            socket.get_mut().write_all(format!("HTTP/1.1 {code} No\r\nContent-Length: 0\r\n\r\n").as_bytes()).await?;
            continue;
        }
        for (k, v) in &opts.headers {
            head += &format!("{k}: {v}\r\n");
        }
        head += &if opts.length { format!("Content-Length: {}\r\n", span.len()) } else { "Connection: close\r\n".into() };
        socket.get_mut().write_all(format!("HTTP/1.1 {code} OK\r\nETag: {etag}\r\n{head}\r\n").as_bytes()).await?;
        let rate = if id == opts.slow { opts.rate / 40 } else { opts.rate };
        for part in data[span].chunks((rate / 50).max(512)) {
            socket.get_mut().write_all(part).await?;
            stats.sent.fetch_add(part.len() as u64, SeqCst);
            sent_here += part.len();
            if opts.cut > 0 && id % 2 == 0 && sent_here > opts.cut {
                return Ok(());
            }
            sleep(Duration::from_millis(20)).await;
        }
        if !opts.length {
            return socket.get_mut().shutdown().await;
        }
        // Give a closing client the chance to be noticed.
        let _ = tokio::time::timeout(Duration::from_millis(0), socket.get_mut().read(&mut [])).await;
    }
}

fn place(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("engine-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("out.bin")
}

fn check(path: &PathBuf, size: usize) {
    assert!(std::fs::read(path).unwrap() == content(size), "the file differs from the original");
    assert!(!path.with_file_name("out.bin.part").exists(), "the .part file is gone");
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

async fn load(server: &Server, path: &PathBuf, change: impl FnOnce(&mut Job)) -> (Result<engine::Outcome, Error>, f64) {
    let mut job = Job::new(&server.url, path);
    change(&mut job);
    let start = Instant::now();
    let result = Engine::new().unwrap().run(job, Control::new()).await;
    (result, start.elapsed().as_secs_f64())
}

#[tokio::test(flavor = "multi_thread")]
async fn eight_connections_are_eight_times_as_fast() {
    let server = serve(Opts { size: 32 * MB, ..Opts::default() }).await;
    let path = place("eight");
    let (result, seconds) = load(&server, &path, |_| {}).await;
    assert_eq!(result.unwrap().bytes, 32 * MB as u64);
    check(&path, 32 * MB);
    println!("{seconds:.2} s, {} opened", server.stats.opened.load(SeqCst));
    assert!(server.stats.most.load(SeqCst) <= 9);
    assert!(seconds < 3.2, "took {seconds} s; perfect would be 2.0"); // one connection needs 16 s
}

#[tokio::test(flavor = "multi_thread")]
async fn blocks_in_order_give_the_same_file() {
    let server = serve(Opts { size: 24 * MB, ..Opts::default() }).await;
    let path = place("blocks");
    load(&server, &path, |j| j.mode = Mode::Blocks(5 * MB as u64)).await.0.unwrap();
    check(&path, 24 * MB);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_connection_does_not_hold_up_the_end() {
    let server = serve(Opts { size: 32 * MB, slow: 3, ..Opts::default() }).await;
    let path = place("slow");
    let (result, seconds) = load(&server, &path, |_| {}).await;
    result.unwrap();
    check(&path, 32 * MB);
    assert!(seconds < 4.0, "took {seconds} s");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_with_few_connections_is_respected() {
    let server = serve(Opts { size: 24 * MB, max: 4, ..Opts::default() }).await;
    let path = place("few");
    let (result, seconds) = load(&server, &path, |j| j.connections = 16).await;
    result.unwrap();
    check(&path, 24 * MB);
    assert!(seconds < 5.5, "took {seconds} s; perfect would be 3.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn cut_connections_are_replaced() {
    let server = serve(Opts { size: 24 * MB, cut: MB, ..Opts::default() }).await;
    let path = place("cut");
    load(&server, &path, |_| {}).await.0.unwrap();
    check(&path, 24 * MB);
    let sent = server.stats.sent.load(SeqCst);
    assert!(sent < 32 * MB as u64, "{sent} bytes sent for a file of 24 MB");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_ranges_uses_one_connection() {
    let server = serve(Opts { size: 4 * MB, ranges: false, ..Opts::default() }).await;
    let path = place("noranges");
    load(&server, &path, |_| {}).await.0.unwrap();
    check(&path, 4 * MB);
    assert_eq!(server.stats.most.load(SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_of_unknown_size_is_loaded() {
    let server = serve(Opts { size: 3 * MB, ranges: false, length: false, ..Opts::default() }).await;
    let path = place("unknown");
    let (result, _) = load(&server, &path, |_| {}).await;
    assert_eq!(result.unwrap().bytes, 3 * MB as u64);
    check(&path, 3 * MB);
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_and_tiny_files_work() {
    for size in [0, 1, 1000] {
        let server = serve(Opts { size, ..Opts::default() }).await;
        let path = place(&format!("tiny{size}"));
        load(&server, &path, |_| {}).await.0.unwrap();
        check(&path, size);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_if_range_answer_is_worked_around() {
    let server = serve(Opts { size: 8 * MB, if_range_broken: true, ..Opts::default() }).await;
    let path = place("ifrange");
    load(&server, &path, |_| {}).await.0.unwrap();
    check(&path, 8 * MB);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_and_continue_does_not_load_twice() {
    let server = serve(Opts { size: 32 * MB, ..Opts::default() }).await;
    let path = place("resume");
    let (engine, control) = (Engine::new().unwrap(), Control::new());
    let stopper = control.clone();
    tokio::spawn(async move {
        sleep(Duration::from_millis(1000)).await;
        stopper.stop();
    });
    assert_eq!(engine.run(Job::new(&server.url, &path), control.clone()).await.unwrap_err(), Error::Stopped);
    assert_eq!(control.status().state, State::Stopped);
    let saved = serde_json::to_string(&control.checkpoint().unwrap()).unwrap();
    let done = control.status().done;
    assert!(done > 4 * MB as u64, "{done} bytes before the stop");
    let before = server.stats.sent.load(SeqCst);
    load(&server, &path, |j| j.resume = Some(serde_json::from_str(&saved).unwrap())).await.0.unwrap();
    check(&path, 32 * MB);
    let again = server.stats.sent.load(SeqCst) - before;
    assert!(again < 32 * MB as u64 - done + 4 * MB as u64, "{again} bytes loaded after {done}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_file_starts_again() {
    let server = serve(Opts { size: 8 * MB, ..Opts::default() }).await;
    let path = place("changed");
    let control = Control::new();
    let stopper = control.clone();
    tokio::spawn(async move {
        sleep(Duration::from_millis(300)).await;
        stopper.stop();
    });
    Engine::new().unwrap().run(Job::new(&server.url, &path), control.clone()).await.unwrap_err();
    let mut saved = control.checkpoint().unwrap();
    // Pretend everything but the last bytes was loaded: if the old progress were trusted, the file would be wrong.
    let total = saved.total;
    saved.pieces = vec![engine::Piece { start: 0, pos: total - 10, end: total }];
    server.stats.version.fetch_add(1, SeqCst);
    load(&server, &path, |j| j.resume = Some(saved)).await.0.unwrap();
    check(&path, 8 * MB);
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_are_reported_quickly_and_without_the_address() {
    for code in [403, 404] {
        let server = serve(Opts { status: code, ..Opts::default() }).await;
        let (result, seconds) = load(&server, &place(&format!("error{code}")), |_| {}).await;
        assert_eq!(result.unwrap_err(), Error::Http(code));
        assert!(seconds < 1.0);
    }
    let gone = Server { url: "http://127.0.0.1:9/x?token=secret".into(), stats: Arc::default() };
    let (result, _) = load(&gone, &place("gone"), |j| j.patience = Duration::from_secs(2)).await;
    let message = result.unwrap_err().to_string();
    assert!(!message.contains("secret") && message.starts_with("Connection problem"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_details_and_names_are_passed_on() {
    let server = serve(Opts { size: MB, headers: vec![("Content-Disposition", "attachment; filename=\"../..//real name.zip\"")], ..Opts::default() }).await;
    let path = place("details");
    let control = Control::new();
    let mut job = Job::new(&server.url, &path);
    job.headers = vec![("Cookie".into(), "a=1; b=2".into()), ("Referer".into(), "https://example.org/page".into()), ("User-Agent".into(), "Test/1".into())];
    Engine::new().unwrap().run(job, control.clone()).await.unwrap();
    assert_eq!(control.status().name.as_deref(), Some("real name.zip"));
    let seen = server.stats.last_headers.lock().unwrap().clone();
    assert_eq!((seen["cookie"].as_str(), seen["referer"].as_str(), seen["user-agent"].as_str()), ("a=1; b=2", "https://example.org/page", "Test/1"));
    check(&path, MB);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_speed_limit_holds() {
    let server = serve(Opts { size: 6 * MB, ..Opts::default() }).await;
    let path = place("limit");
    let job = Job::new(&server.url, &path);
    let limit = |rate: usize| {
        let l = Limiter::default();
        l.set(rate as u64);
        Arc::new(l)
    };
    // The strictest one counts.
    job.limits.set(vec![limit(0), limit(5 * MB), limit(2 * MB)]);
    let start = Instant::now();
    Engine::new().unwrap().run(job, Control::new()).await.unwrap();
    let seconds = start.elapsed().as_secs_f64();
    check(&path, 6 * MB);
    assert!((2.6..4.0).contains(&seconds), "took {seconds} s instead of 3");
}
