use crate::disk::Disk;
use crate::limit::Limits;
use crate::name::file_name;
use crate::parts::{Loading, Written};
use crate::plan::{Mode, Next, Piece, Plan};
use futures_util::StreamExt;
use reqwest::header::{ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_RANGE, CONTENT_TYPE, ETAG, HeaderMap, HeaderName, HeaderValue, IF_RANGE, LAST_MODIFIED, RANGE};
use reqwest::{Client, Response, StatusCode};
use rustls_platform_verifier::BuilderVerifierExt;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio::task::{JoinSet, block_in_place};
use tokio::time::{sleep, timeout};

const WRITE_SIZE: usize = 256 * 1024;
pub(crate) const TICK: Duration = Duration::from_millis(200);
pub(crate) const ANSWER_TIME: Duration = Duration::from_secs(20);
pub(crate) const STALL_TIME: Duration = Duration::from_secs(12);
/// One request asks for about this many seconds of data, so a connection can be used again when a piece was shortened.
const REQUEST_SECONDS: f64 = 8.0;
const MIN_REQUEST: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Job {
    pub url: String,
    /// Cookies, referrer, browser name: whatever the browser would have sent.
    pub headers: Vec<(String, String)>,
    /// Final place of the file. While loading, the data is in `<target>.part`.
    pub target: PathBuf,
    pub connections: usize,
    pub mode: Mode,
    /// Progress of an earlier run.
    pub resume: Option<Saved>,
    /// Give up after this long without a single new byte.
    pub patience: Duration,
    pub limits: Arc<Limits>,
}

impl Job {
    pub fn new(url: impl Into<String>, target: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            headers: Vec::new(),
            target: target.into(),
            connections: 8,
            mode: Mode::Halving,
            resume: None,
            patience: Duration::from_secs(60),
            limits: Arc::default(),
        }
    }
}

/// Everything needed to continue later. Only bytes that are safely on disk are counted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub total: u64,
    pub pieces: Vec<Piece>,
    pub etag: Option<String>,
    pub modified: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Connecting,
    Loading,
    Finished,
    Stopped,
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub state: State,
    pub total: Option<u64>,
    pub done: u64,
    pub connections: usize,
    /// The server lets us fetch parts, so the download can be split and continued.
    pub splittable: bool,
    /// Name proposed by the server or the address.
    pub name: Option<String>,
    pub mime: Option<String>,
    /// Pieces with "a connection is working on it".
    pub pieces: Vec<(Piece, bool)>,
    /// Length of all pieces together, if they are not counted in bytes.
    pub units: u64,
}

/// What a server says about a file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    /// The address it finally came from.
    pub url: String,
    pub name: String,
    pub size: Option<u64>,
    pub mime: String,
    pub splittable: bool,
    /// The first bytes, if they were wanted.
    pub head: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// The server answered with an error code.
    Http(u16),
    Net(String),
    Disk(String),
    /// The file on the server is not the one we started with.
    Changed,
    Stopped,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Http(401 | 403) => write!(f, "The server refused access. The link may have expired or need a sign-in."),
            Error::Http(404 | 410) => write!(f, "The file is no longer on the server."),
            Error::Http(code) => write!(f, "The server answered with error {code}."),
            Error::Net(text) => write!(f, "Connection problem: {text}"),
            Error::Disk(text) => write!(f, "Cannot write the file: {text}"),
            Error::Changed => write!(f, "The file changed on the server while it was loading."),
            Error::Stopped => write!(f, "Stopped"),
        }
    }
}

impl std::error::Error for Error {}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        // The address may hold private tokens, so it never goes into a message.
        let e = e.without_url();
        let mut text = e.to_string();
        let mut source = std::error::Error::source(&e);
        while let Some(s) = source {
            text = s.to_string();
            source = s.source();
        }
        Error::Net(text)
    }
}

pub(crate) fn disk_error(e: std::io::Error) -> Error {
    Error::Disk(e.to_string())
}

#[derive(Clone, Debug)]
pub struct Outcome {
    pub path: PathBuf,
    pub bytes: u64,
}

/// Stops a running download and shows its progress.
#[derive(Default)]
pub struct Control {
    stop: AtomicBool,
    wake: Notify,
    status: Mutex<Status>,
    run: Mutex<Option<Arc<Run>>>,
    /// Kept after the end, when the file is closed.
    saved: Mutex<Option<Saved>>,
    /// The same two for videos in many parts.
    parts: Mutex<Option<Arc<Loading>>>,
    written: Mutex<Vec<Written>>,
}

impl Control {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    pub fn stop(&self) {
        self.stop.store(true, Relaxed);
        self.wake.notify_waiters();
    }

    pub fn status(&self) -> Status {
        let mut status = self.status.lock().unwrap().clone();
        if let Some(run) = &*self.run.lock().unwrap() {
            let plan = run.plan.lock().unwrap();
            status.done = plan.done_bytes();
            status.connections = plan.active();
            status.pieces = plan.pieces().iter().enumerate().map(|(i, p)| (*p, plan.is_active(i))).collect();
        }
        if let Some(parts) = &*self.parts.lock().unwrap() {
            parts.tell(&mut status);
        }
        status
    }

    /// `checkpoint` for videos in many parts: how far each track is. Blocks while the disk works.
    pub fn written(&self) -> Vec<Written> {
        let parts = self.parts.lock().unwrap().clone();
        parts.map_or_else(|| self.written.lock().unwrap().clone(), |p| p.written())
    }

    pub(crate) fn begin_parts(&self, parts: Arc<Loading>) {
        *self.parts.lock().unwrap() = Some(parts);
    }

    pub(crate) fn end_parts(&self, written: Vec<Written>) {
        *self.written.lock().unwrap() = written;
        *self.parts.lock().unwrap() = None;
    }

    /// Progress that would survive a power cut: noted first, then written through to the disk. Blocks while the disk works.
    pub fn checkpoint(&self) -> Option<Saved> {
        let Some(run) = self.run.lock().unwrap().clone() else {
            return self.saved.lock().unwrap().clone();
        };
        if !run.splittable {
            return None;
        }
        let pieces = run.plan.lock().unwrap().pieces().to_vec();
        run.disk.sync().ok()?;
        Some(Saved { total: run.total, pieces, etag: run.etag.clone(), modified: run.modified.clone() })
    }

    pub(crate) fn set(&self, change: impl FnOnce(&mut Status)) {
        change(&mut self.status.lock().unwrap());
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Relaxed)
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped()
    }

    /// Returns when somebody wants it to stop.
    pub async fn stop_wanted(&self) {
        wait_for_stop(self).await;
    }
}

pub struct Engine {
    pub(crate) tls: rustls::ClientConfig,
}

struct Run {
    tls: rustls::ClientConfig,
    limits: Arc<Limits>,
    url: String,
    headers: HeaderMap,
    plan: Mutex<Plan>,
    disk: Disk,
    total: u64,
    splittable: bool,
    etag: Option<String>,
    modified: Option<String>,
    /// Ask "only if unchanged". Some servers answer that with the whole file every time; then we compare the marks ourselves.
    conditional: AtomicBool,
    /// Connections the server currently accepts.
    allowed: AtomicUsize,
    refusal: Mutex<Refusal>,
    /// Connections receiving data now, and the most that ever did at the same time.
    serving: AtomicUsize,
    proven: AtomicUsize,
    last_byte: Mutex<Instant>,
    changed: Notify,
}

/// When the server last refused a connection, and how long to wait before trying one more.
struct Refusal {
    at: Option<Instant>,
    hold: Duration,
}

/// Every worker has its own client and so its own connection. Dropping the client closes the connection at once,
/// which matters when a server counts open connections.
pub(crate) fn new_client(tls: &rustls::ClientConfig) -> Result<Client, Error> {
    Ok(Client::builder()
        .tls_backend_preconfigured(tls.clone())
        // HTTP/2 would put all "connections" into one line, which defeats the purpose.
        .http1_only()
        .connect_timeout(Duration::from_secs(12))
        .pool_max_idle_per_host(1)
        .pool_idle_timeout(Duration::from_secs(20))
        .tcp_nodelay(true)
        .referer(false)
        .build()?)
}

struct First {
    response: Response,
    from: u64,
    total: Option<u64>,
    splittable: bool,
}

fn text(headers: &HeaderMap, key: HeaderName) -> Option<String> {
    headers.get(key).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
}

fn header_map(list: &[(String, String)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (key, value) in list {
        if let (Ok(k), Ok(v)) = (HeaderName::try_from(key.as_str()), HeaderValue::from_bytes(value.as_bytes())) {
            headers.append(k, v);
        }
    }
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    headers
}

/// `bytes 0-99/1234` -> (0, 1234)
pub(crate) fn content_range(headers: &HeaderMap) -> Option<(u64, u64)> {
    let value = headers.get(CONTENT_RANGE)?.to_str().ok()?.strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/')?;
    Some((range.split_once('-')?.0.trim().parse().ok()?, total.trim().parse().ok()?))
}

fn part_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".part");
    name.into()
}

impl Engine {
    pub fn new() -> Result<Self, Error> {
        // `ring` builds easily for Windows too; it only lacks post-quantum keys, which is what the notice is about.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            // Trusts what the operating system trusts.
            .and_then(|b| b.with_platform_verifier())
            .map_err(|e| Error::Net(e.to_string()))?
            .with_no_client_auth();
        new_client(&tls)?;
        Ok(Self { tls })
    }

    /// What is at this address, without loading it. `peek` decides from kind and name whether the first `most` bytes are wanted too.
    pub async fn about(&self, url: &str, headers: &[(String, String)], most: u64, peek: impl Fn(&str, &str) -> bool) -> Result<About, Error> {
        let client = new_client(&self.tls)?;
        let headers = header_map(headers);
        let ask = |part: bool| {
            let request = client.get(url).headers(headers.clone());
            let request = if part { request.header(RANGE, format!("bytes=0-{}", most.max(1) - 1)) } else { request };
            async move { timeout(ANSWER_TIME, request.send()).await.map_err(|_| Error::Net("the server does not answer".into()))?.map_err(Error::from) }
        };
        let mut response = ask(true).await;
        let busy = |r: &Response| r.status().is_server_error() || matches!(r.status(), StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT);
        if response.as_ref().map_or(true, busy) {
            sleep(Duration::from_millis(1500)).await;
            response = ask(true).await;
        }
        let mut response = response?;
        // An empty file has no byte 0.
        if response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
            response = ask(false).await?;
        }
        if !response.status().is_success() {
            return Err(Error::Http(response.status().as_u16()));
        }
        let answer = response.headers();
        let (partial, range) = (response.status() == StatusCode::PARTIAL_CONTENT, content_range(answer));
        let size = if partial { range.map(|(_, total)| total) } else { response.content_length() };
        let name = file_name(text(answer, CONTENT_DISPOSITION).as_deref(), response.url().as_str());
        let mime = text(answer, CONTENT_TYPE).unwrap_or_default();
        let mut about = About { url: response.url().to_string(), name, size, mime, splittable: partial && size.is_some(), head: Vec::new() };
        if peek(&about.mime, &about.name) {
            let mut stream = response.bytes_stream();
            while (about.head.len() as u64) < most
                && let Ok(Some(Ok(chunk))) = timeout(STALL_TIME, stream.next()).await
            {
                about.head.extend_from_slice(&chunk);
            }
        }
        Ok(about)
    }

    pub async fn run(&self, job: Job, control: Arc<Control>) -> Result<Outcome, Error> {
        let result = tokio::select! {
            r = self.load(&job, &control) => r,
            _ = wait_for_stop(&control) => Err(Error::Stopped),
        };
        let state = match &result {
            Ok(_) => State::Finished,
            Err(Error::Stopped) => State::Stopped,
            Err(_) => State::Failed,
        };
        // Note the last progress, then let go of the file.
        let saved = block_in_place(|| control.checkpoint());
        *control.saved.lock().unwrap() = saved;
        let last = control.status();
        *control.run.lock().unwrap() = None;
        control.set(|s| {
            *s = Status { state, connections: 0, pieces: last.pieces.iter().map(|(p, _)| (*p, false)).collect(), ..last };
        });
        result
    }

    async fn load(&self, job: &Job, control: &Arc<Control>) -> Result<Outcome, Error> {
        let headers = header_map(&job.headers);
        let client = new_client(&self.tls)?;
        let part = part_path(&job.target);
        let mut resume = job.resume.clone().filter(|s| Plan::is_sound(&s.pieces, s.total) && part.exists());
        let first = loop {
            let first = self.first_answer(&client, job, &headers, resume.as_ref()).await?;
            let same = match &resume {
                None => true,
                Some(s) => {
                    first.splittable
                        && first.total == Some(s.total)
                        && s.etag == text(first.response.headers(), ETAG)
                        && s.modified == text(first.response.headers(), LAST_MODIFIED)
                }
            };
            if same {
                break first;
            }
            resume = None; // The file changed on the server: start again from the beginning.
        };
        let answer = first.response.headers();
        let name = file_name(text(answer, CONTENT_DISPOSITION).as_deref(), first.response.url().as_str());
        let mime = text(answer, CONTENT_TYPE);
        control.set(|s| {
            s.state = State::Loading;
            s.total = first.total;
            s.splittable = first.splittable;
            s.name = Some(name);
            s.mime = mime;
        });
        let done = |bytes| -> Result<Outcome, Error> {
            block_in_place(|| std::fs::rename(&part, &job.target)).map_err(disk_error)?;
            Ok(Outcome { path: job.target.clone(), bytes })
        };

        let Some(total) = first.total else {
            let bytes = self.load_unknown_size(first.response, &part, &job.limits, control).await?;
            return done(bytes);
        };
        let disk = block_in_place(|| Disk::open(&part, Some(total))).map_err(disk_error)?;
        let mode = if first.splittable { job.mode } else { Mode::Halving };
        let plan = match resume {
            Some(s) => Plan::from_pieces(s.pieces, mode),
            None => Plan::new(total, mode),
        };
        let connections = if first.splittable { job.connections.clamp(1, 32) } else { 1 };
        let run = Arc::new(Run {
            tls: self.tls.clone(),
            limits: job.limits.clone(),
            url: job.url.clone(),
            headers,
            plan: Mutex::new(plan),
            disk,
            total,
            splittable: first.splittable,
            etag: text(answer, ETAG),
            modified: text(answer, LAST_MODIFIED),
            conditional: AtomicBool::new(true),
            serving: AtomicUsize::new(0),
            proven: AtomicUsize::new(1),
            allowed: AtomicUsize::new(connections),
            refusal: Mutex::new(Refusal { at: None, hold: Duration::from_millis(500) }),
            last_byte: Mutex::new(Instant::now()),
            changed: Notify::new(),
        });
        *control.run.lock().unwrap() = Some(run.clone());

        let mut workers = JoinSet::new();
        let mut opening = Some(first);
        for who in 0..connections {
            let (run, first, patience) = (run.clone(), opening.take(), job.patience);
            // The first job is given out here, so worker 0 surely gets the piece its open answer belongs to.
            let start = first.map(|f| {
                let mut plan = run.plan.lock().unwrap();
                let index = plan.take_at(who, f.from);
                (f, index)
            });
            workers.spawn(async move { run.work(who, start, patience).await });
        }
        let mut grower = JoinSet::new(); // ends together with this function, also when the user stops
        {
            let run = run.clone();
            grower.spawn(async move {
                // A server that refused connections is asked again from time to time.
                loop {
                    sleep(Duration::from_millis(300)).await;
                    let ready = {
                        let r = run.refusal.lock().unwrap();
                        r.at.is_none_or(|at| at.elapsed() > r.hold)
                    };
                    if ready && run.allowed.load(Relaxed) < connections {
                        run.allowed.fetch_add(1, Relaxed);
                        run.changed.notify_waiters();
                    }
                }
            });
        }
        let mut result = Ok(());
        while let Some(ended) = workers.join_next().await {
            let ended = ended.unwrap_or_else(|e| Err(Error::Net(format!("internal fault: {e}"))));
            if ended.is_err() {
                result = ended;
                break;
            }
        }
        drop(grower);
        workers.shutdown().await;
        result?;
        if !run.plan.lock().unwrap().finished() {
            return Err(Error::Net("the download ended early".into()));
        }
        block_in_place(|| run.disk.sync()).map_err(disk_error)?;
        done(total)
    }

    async fn first_answer(&self, client: &Client, job: &Job, headers: &HeaderMap, resume: Option<&Saved>) -> Result<First, Error> {
        let from = resume.and_then(|s| s.pieces.iter().filter(|p| p.left() > 0).map(|p| p.pos).min()).unwrap_or(0);
        let started = Instant::now();
        let mut pause = Duration::from_millis(300);
        loop {
            let request = client.get(&job.url).headers(headers.clone()).header(RANGE, format!("bytes={from}-"));
            let error = match timeout(ANSWER_TIME, request.send()).await {
                Err(_) => Error::Net("the server does not answer".into()),
                Ok(Err(e)) => e.into(),
                Ok(Ok(response)) => match response.status() {
                    StatusCode::PARTIAL_CONTENT => match content_range(response.headers()) {
                        Some((start, total)) if start == from => {
                            return Ok(First { response, from, total: Some(total), splittable: true });
                        }
                        _ => return self.whole_file(client, job, headers).await,
                    },
                    StatusCode::OK => {
                        let total = response.content_length();
                        return Ok(First { response, from: 0, total, splittable: false });
                    }
                    // An empty file has no byte 0.
                    StatusCode::RANGE_NOT_SATISFIABLE if from == 0 => {
                        return self.whole_file(client, job, headers).await;
                    }
                    code if code.is_client_error() && code != StatusCode::TOO_MANY_REQUESTS && code != StatusCode::REQUEST_TIMEOUT => {
                        return Err(Error::Http(code.as_u16()));
                    }
                    code => Error::Http(code.as_u16()),
                },
            };
            if started.elapsed() + pause > job.patience.min(Duration::from_secs(20)) {
                return Err(error);
            }
            sleep(pause).await;
            pause = (pause * 2).min(Duration::from_secs(5));
        }
    }

    /// For servers that cannot send parts.
    async fn whole_file(&self, client: &Client, job: &Job, headers: &HeaderMap) -> Result<First, Error> {
        let response = client.get(&job.url).headers(headers.clone()).send().await?;
        if !response.status().is_success() {
            return Err(Error::Http(response.status().as_u16()));
        }
        let total = response.content_length();
        Ok(First { response, from: 0, total, splittable: false })
    }

    async fn load_unknown_size(&self, response: Response, part: &Path, limits: &Limits, control: &Control) -> Result<u64, Error> {
        let disk = block_in_place(|| Disk::open(part, None)).map_err(disk_error)?;
        let mut stream = response.bytes_stream();
        let mut at = 0;
        control.set(|s| s.connections = 1);
        loop {
            let chunk = timeout(STALL_TIME * 2, stream.next()).await.map_err(|_| Error::Net("the server stopped sending".into()))?;
            let Some(chunk) = chunk else { break };
            let chunk = chunk?;
            limits.pass(chunk.len()).await;
            block_in_place(|| disk.write_at(&chunk, at)).map_err(disk_error)?;
            at += chunk.len() as u64;
            control.set(|s| s.done = at);
        }
        block_in_place(|| disk.sync()).map_err(disk_error)?;
        control.set(|s| s.total = Some(at));
        Ok(at)
    }
}

pub(crate) async fn wait_for_stop(control: &Control) {
    loop {
        let woken = control.wake.notified();
        if control.stopped() {
            return;
        }
        // The timeout covers a stop that arrives just before we start listening.
        let _ = timeout(Duration::from_millis(500), woken).await;
    }
}

enum Halt {
    /// Too slow compared with the other connections: try a new one.
    Slow,
    Error(Error),
}

impl From<Error> for Halt {
    fn from(e: Error) -> Self {
        Halt::Error(e)
    }
}

impl From<reqwest::Error> for Halt {
    fn from(e: reqwest::Error) -> Self {
        Halt::Error(e.into())
    }
}

struct Serving<'a>(&'a Run);

impl<'a> Serving<'a> {
    fn new(run: &'a Run) -> Self {
        let now = run.serving.fetch_add(1, Relaxed) + 1;
        run.proven.fetch_max(now, Relaxed);
        Self(run)
    }
}

impl Drop for Serving<'_> {
    fn drop(&mut self) {
        self.0.serving.fetch_sub(1, Relaxed);
    }
}

impl Run {
    async fn work(&self, who: usize, mut start: Option<(First, usize)>, patience: Duration) -> Result<(), Error> {
        let mut client = new_client(&self.tls)?;
        let mut fails = 0u32;
        let mut swaps = 0u32;
        loop {
            let (index, from, open) = if let Some((first, index)) = start.take() {
                (index, first.from, Some(first.response))
            } else {
                let next = {
                    let mut plan = self.plan.lock().unwrap();
                    if plan.finished() {
                        Next::Done
                    } else if plan.active() >= self.allowed.load(Relaxed) {
                        Next::Wait
                    } else {
                        plan.next(who)
                    }
                };
                match next {
                    Next::Done => return Ok(()),
                    Next::Wait => {
                        let _ = timeout(TICK, self.changed.notified()).await;
                        continue;
                    }
                    Next::Fetch { index, from } => (index, from, None),
                }
            };
            let before = self.plan.lock().unwrap().piece(index).pos;
            let result = self.fetch(&client, who, index, from, open, swaps < 3).await;
            let moved = {
                let mut plan = self.plan.lock().unwrap();
                plan.release(index, who);
                plan.piece(index).pos > before
            };
            self.changed.notify_waiters();
            if moved {
                fails = 0;
            }
            match result {
                Ok(()) => {}
                Err(Halt::Slow) => swaps += 1,
                Err(Halt::Error(error)) => {
                    let quiet = self.last_byte.lock().unwrap().elapsed();
                    let refused = matches!(error, Error::Http(403 | 429 | 500..=599));
                    if refused {
                        let others = self.plan.lock().unwrap().active();
                        // A slot can be taken for a moment by a connection that is just closing. So never go below the
                        // number that already worked, unless the server keeps refusing.
                        if fails >= 4 {
                            let _ = self.proven.try_update(Relaxed, Relaxed, |n| Some(n.saturating_sub(1).max(1)));
                        }
                        self.allowed.store(others.max(self.proven.load(Relaxed)), Relaxed);
                        let mut refusal = self.refusal.lock().unwrap();
                        // Several refusals at the same moment count once.
                        if refusal.at.is_none_or(|at| at.elapsed() > Duration::from_millis(300)) {
                            refusal.hold = (refusal.hold * 2).min(Duration::from_secs(30));
                        }
                        refusal.at = Some(Instant::now());
                        client = new_client(&self.tls)?;
                    }
                    let hopeless = matches!(error, Error::Disk(_) | Error::Changed)
                        || matches!(error, Error::Http(400..=402 | 404 | 410) if quiet > Duration::from_secs(3))
                        || quiet > patience;
                    if hopeless {
                        return Err(error);
                    }
                    if !moved {
                        sleep(Duration::from_millis([0, 100, 300, 800, 2000, 4000][fails.min(5) as usize])).await;
                        fails += 1;
                    }
                }
            }
        }
    }

    /// Loads piece `index` from byte `from` until it is complete, using one connection for as long as possible.
    async fn fetch(&self, client: &Client, who: usize, index: usize, from: u64, mut open: Option<Response>, may_swap: bool) -> Result<(), Halt> {
        let mut at = from;
        let mut speed = 0.0;
        loop {
            let piece = self.plan.lock().unwrap().piece(index);
            at = at.max(piece.pos);
            if at >= piece.end {
                return Ok(());
            }
            let response = match open.take() {
                Some(response) => response,
                None if self.splittable => self.ask(client, at, piece.end.min(at + MIN_REQUEST.max((speed * REQUEST_SECONDS) as u64))).await?,
                // Without ranges the only way is from the beginning.
                None => {
                    self.plan.lock().unwrap().restart(index);
                    at = 0;
                    timeout(ANSWER_TIME, client.get(&self.url).headers(self.headers.clone()).send()).await.map_err(|_| Error::Net("the server does not answer".into()))??
                }
            };
            if !response.status().is_success() {
                return Err(Error::Http(response.status().as_u16()).into());
            }
            at = self.read(who, index, at, response, &mut speed, may_swap).await?;
        }
    }

    async fn ask(&self, client: &Client, from: u64, to: u64) -> Result<Response, Halt> {
        let mut request = client.get(&self.url).headers(self.headers.clone()).header(RANGE, format!("bytes={from}-{}", to - 1));
        // Weak marks (W/...) are not allowed here.
        let conditional = self.conditional.load(Relaxed);
        if let Some(mark) = self.etag.as_ref().filter(|e| !e.starts_with("W/")).or(self.modified.as_ref()).filter(|_| conditional) {
            request = request.header(IF_RANGE, mark);
        }
        let response = timeout(ANSWER_TIME, request.send()).await.map_err(|_| Error::Net("the server does not answer".into()))??;
        match response.status() {
            StatusCode::PARTIAL_CONTENT => match content_range(response.headers()) {
                Some((start, total)) if start == from && total == self.total && self.same_file(&response) => Ok(response),
                _ => Err(Error::Changed.into()),
            },
            StatusCode::OK if response.content_length() == Some(self.total) && self.same_file(&response) => {
                self.conditional.store(false, Relaxed);
                Err(Error::Net("the server sends only the whole file".into()).into())
            }
            StatusCode::OK => Err(Error::Changed.into()),
            code => Err(Error::Http(code.as_u16()).into()),
        }
    }

    fn same_file(&self, response: &Response) -> bool {
        let same = |key, ours: &Option<String>| match (text(response.headers(), key), ours) {
            (Some(now), Some(ours)) => now == *ours,
            _ => true,
        };
        same(ETAG, &self.etag) && same(LAST_MODIFIED, &self.modified)
    }

    /// Writes the answer to disk. Returns the position reached: the end of the answer or of the (possibly shortened) piece.
    async fn read(&self, who: usize, index: usize, mut at: u64, response: Response, speed: &mut f64, may_swap: bool) -> Result<u64, Halt> {
        let _serving = Serving::new(self);
        let mut stream = response.bytes_stream();
        let mut buffer: Vec<u8> = Vec::with_capacity(WRITE_SIZE * 2);
        let started = Instant::now();
        let (mut mark, mut mark_bytes, mut last_data) = (Instant::now(), 0u64, Instant::now());
        loop {
            let got = timeout(TICK, stream.next()).await;
            let mut ended = false;
            let mut failed = None;
            match got {
                Ok(Some(Ok(chunk))) => {
                    self.limits.pass(chunk.len()).await;
                    mark_bytes += chunk.len() as u64;
                    last_data = Instant::now();
                    buffer.extend_from_slice(&chunk);
                }
                Ok(Some(Err(e))) => failed = Some(e),
                Ok(None) => ended = true,
                Err(_) => {}
            }
            let tick = mark.elapsed() >= TICK;
            if buffer.len() >= WRITE_SIZE || ended || failed.is_some() || (tick && !buffer.is_empty()) {
                let end = self.plan.lock().unwrap().piece(index).end;
                let useful = (buffer.len() as u64).min(end.saturating_sub(at)) as usize;
                if useful > 0 {
                    block_in_place(|| self.disk.write_at(&buffer[..useful], at)).map_err(disk_error)?;
                    at += useful as u64;
                    *self.last_byte.lock().unwrap() = Instant::now();
                }
                buffer.clear();
            }
            let mut plan = self.plan.lock().unwrap();
            plan.advance(index, at);
            if tick {
                let now = mark_bytes as f64 / mark.elapsed().as_secs_f64();
                *speed = if *speed == 0.0 { now } else { *speed * 0.7 + now * 0.3 };
                plan.set_speed(index, who, speed.max(1.0));
                (mark, mark_bytes) = (Instant::now(), 0);
            }
            let piece = plan.piece(index);
            if piece.left() == 0 || at >= piece.end {
                return Ok(at);
            }
            if let Some(e) = failed {
                return Err(e.into());
            }
            if ended {
                return Ok(at);
            }
            if tick && may_swap && started.elapsed() > Duration::from_secs(2) && plan.is_laggard(index, who) {
                return Err(Halt::Slow);
            }
            if last_data.elapsed() > STALL_TIME {
                return Err(Error::Net("the server stopped sending".into()).into());
            }
        }
    }
}
