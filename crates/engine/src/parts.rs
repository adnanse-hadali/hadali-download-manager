//! Videos that come as many small files (HLS, DASH). Several are loaded side by side and written in their order, one file per track.
use crate::fetch::{ANSWER_TIME, Control, Engine, Error, Outcome, STALL_TIME, State, Status, TICK, content_range, disk_error, new_client, wait_for_stop};
use crate::limit::Limits;
use crate::plan::Piece;
use aes::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
use futures_util::StreamExt;
use reqwest::header::{ACCEPT_ENCODING, CONTENT_TYPE, COOKIE, HeaderMap, HeaderName, HeaderValue, RANGE};
use reqwest::{Client, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio::task::{JoinSet, block_in_place};
use tokio::time::{sleep, timeout};

/// Parts that are finished but not yet at their turn wait in memory. More than this is not loaded in advance.
const AHEAD: usize = 96 * 1024 * 1024;
/// A single part never needs so much. Protects the memory from a server that sends without end.
const LARGEST: usize = 512 * 1024 * 1024;
/// A list of parts is text and never this long.
const LONGEST_TEXT: usize = 24 * 1024 * 1024;
/// A complete file is cut into parts of this size.
const CUT: u64 = 4 * 1024 * 1024;
/// How finely the progress of one part is told.
const UNITS: u64 = 1000;

/// What has to be sent along so that the server recognises the user. Cookies go only to the server that they belong to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pass {
    pub headers: Vec<(String, String)>,
    /// Name of the server and its cookies.
    pub cookies: Vec<(String, String)>,
}

impl Pass {
    pub fn list(&self, url: &str) -> Vec<(String, String)> {
        let host = Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string));
        let cookie = self.cookies.iter().find(|(h, _)| Some(h) == host.as_ref()).map(|(_, c)| ("Cookie".to_string(), c.clone()));
        self.headers.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("cookie")).cloned().chain(cookie).collect()
    }

    fn map(&self, url: &str) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (key, value) in self.list(url) {
            if let (Ok(k), Ok(mut v)) = (HeaderName::try_from(key.as_str()), HeaderValue::from_bytes(value.as_bytes())) {
                v.set_sensitive(k == COOKIE);
                map.append(k, v);
            }
        }
        map.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        map
    }
}

/// The ordinary encryption of HLS. The address of the key stands openly in the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub url: String,
    pub iv: [u8; 16],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub url: String,
    /// First byte and length, if it is only a section of a file.
    pub range: Option<(u64, u64)>,
    pub key: Option<Key>,
    pub seconds: f64,
}

/// How far a track is. Everything before is safely in its file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Written {
    pub parts: usize,
    pub of: usize,
    pub bytes: u64,
}

pub struct PartsJob {
    /// Target file and parts of each track.
    pub tracks: Vec<(PathBuf, Vec<Part>)>,
    pub pass: Pass,
    pub connections: usize,
    /// Size as far as it is known before.
    pub guess: Option<u64>,
    pub resume: Vec<Written>,
    /// Give up after this long without a single new byte.
    pub patience: Duration,
    pub limits: Arc<Limits>,
}

struct Track {
    file: File,
    parts: Vec<Part>,
    written: Written,
    /// Finished before their turn.
    ready: BTreeMap<usize, Vec<u8>>,
    seconds_written: f64,
}

struct Line {
    tracks: Vec<Track>,
    /// Next to be taken from `order`.
    at: usize,
    held: usize,
    /// Position in `order` -> how much of it has arrived (of `UNITS`).
    busy: BTreeMap<usize, u64>,
}

pub(crate) struct Loading {
    line: Mutex<Line>,
    /// All parts of all tracks by their time, as (track, part).
    order: Vec<(usize, usize)>,
    done: AtomicU64,
    guess: Option<u64>,
    last_byte: Mutex<Instant>,
    changed: Notify,
    keys: tokio::sync::Mutex<HashMap<String, [u8; 16]>>,
    pass: Pass,
    limits: Arc<Limits>,
    patience: Duration,
}

impl Track {
    fn total(&self) -> f64 {
        self.parts.iter().map(|p| p.seconds).sum()
    }
}

impl Loading {
    pub(crate) fn tell(&self, status: &mut Status) {
        let line = self.line.lock().unwrap();
        let done = self.done.load(Relaxed);
        status.done = done;
        status.connections = line.busy.len();
        status.units = self.order.len() as u64 * UNITS;
        // The size follows from what has arrived. Before that, from what the list says about the bitrate.
        let known = line.tracks.iter().all(|t| t.written.parts >= 4.min(t.parts.len()) && t.seconds_written > 0.0);
        let complete = line.tracks.iter().all(|t| t.written.parts == t.parts.len());
        status.total = if complete {
            Some(done)
        } else if known {
            Some(line.tracks.iter().map(|t| t.written.bytes as f64 * t.total() / t.seconds_written).sum::<f64>() as u64)
        } else {
            self.guess
        }
        .map(|total| total.max(done));
        // Neighbours that are complete become one piece.
        status.pieces.clear();
        for (i, (track, part)) in self.order.iter().enumerate() {
            let (start, end) = (i as u64 * UNITS, (i as u64 + 1) * UNITS);
            let track = &line.tracks[*track];
            let (pos, busy) = match line.busy.get(&i) {
                Some(share) => (start + share, true),
                None if *part < track.written.parts || track.ready.contains_key(part) => (end, false),
                None => (start, false),
            };
            let alike = |p: &Piece| (p.pos == p.end) == (pos == end) && (p.pos == p.start) == (pos == start);
            match status.pieces.last_mut() {
                Some((last, false)) if !busy && alike(last) => {
                    if pos == end {
                        last.pos = end;
                    }
                    last.end = end;
                }
                _ => status.pieces.push((Piece { start, pos, end }, busy)),
            }
        }
    }

    /// Progress that would survive a power cut. Blocks while the disk works.
    pub(crate) fn written(&self) -> Vec<Written> {
        let line = self.line.lock().unwrap();
        let state: Vec<_> = line.tracks.iter().map(|t| (t.written, t.file.try_clone())).collect();
        drop(line);
        state.into_iter().map(|(written, file)| if file.is_ok_and(|f| f.sync_data().is_ok()) { written } else { Written::default() }).collect()
    }

    /// The next part to load, or None when all are taken. Err: not now, too much is waiting in memory.
    fn take(&self) -> Result<Option<usize>, ()> {
        let mut line = self.line.lock().unwrap();
        while let Some((track, part)) = self.order.get(line.at).copied() {
            let i = line.at;
            let next = line.tracks[track].written.parts;
            if part < next {
                line.at += 1; // from an earlier run
                continue;
            }
            // The one that everybody waits for may always be loaded.
            if line.held > AHEAD && part != next {
                return Err(());
            }
            line.at += 1;
            line.busy.insert(i, 0);
            return Ok(Some(i));
        }
        Ok(None)
    }

    fn put(&self, i: usize, data: Vec<u8>) -> Result<(), Error> {
        let (track, part) = self.order[i];
        let mut line = self.line.lock().unwrap();
        line.busy.remove(&i);
        line.held += data.len();
        let track = &mut line.tracks[track];
        track.ready.insert(part, data);
        let mut freed = 0;
        while let Some(data) = track.ready.remove(&track.written.parts) {
            track.file.write_all(&data).map_err(disk_error)?;
            track.seconds_written += track.parts[track.written.parts].seconds;
            track.written.parts += 1;
            track.written.bytes += data.len() as u64;
            freed += data.len();
        }
        line.held -= freed;
        drop(line);
        self.changed.notify_waiters();
        Ok(())
    }

    async fn work(&self, client: Client) -> Result<(), Error> {
        loop {
            match self.take() {
                Ok(None) => return Ok(()),
                Err(()) => drop(timeout(TICK, self.changed.notified()).await),
                Ok(Some(i)) => {
                    let data = self.keep_trying(&client, i).await?;
                    block_in_place(|| self.put(i, data))?;
                }
            }
        }
    }

    async fn keep_trying(&self, client: &Client, i: usize) -> Result<Vec<u8>, Error> {
        let (track, part) = self.order[i];
        let part = self.line.lock().unwrap().tracks[track].parts[part].clone();
        let mut fails = 0;
        loop {
            let mut got = 0;
            let error = match self.load(client, &part, i, &mut got).await {
                Ok(data) => match self.open(client, &part, data).await {
                    Ok(data) => return Ok(data),
                    Err(e) => e,
                },
                Err(e) => e,
            };
            self.done.fetch_sub(got, Relaxed);
            self.line.lock().unwrap().busy.insert(i, 0);
            fails += 1;
            // Such an answer does not get better by waiting. (429 and 408 do.)
            let refused = matches!(error, Error::Http(400..=407 | 409..=417)) && fails >= 3;
            if refused || matches!(error, Error::Disk(_) | Error::Changed) || self.last_byte.lock().unwrap().elapsed() > self.patience {
                return Err(error);
            }
            sleep(Duration::from_millis([200, 600, 1500, 3000, 6000][fails.min(5) - 1])).await;
        }
    }

    async fn load(&self, client: &Client, part: &Part, i: usize, got: &mut u64) -> Result<Vec<u8>, Error> {
        let mut request = client.get(&part.url).headers(self.pass.map(&part.url));
        if let Some((from, length)) = part.range {
            request = request.header(RANGE, format!("bytes={from}-{}", from + length - 1));
        }
        let response = answer(request.send()).await?;
        let length = response.content_length();
        match part.range {
            Some((from, _)) if response.status() == StatusCode::PARTIAL_CONTENT => {
                if content_range(response.headers()).is_some_and(|(start, _)| start != from) {
                    return Err(Error::Net("the server sent the wrong part".into()));
                }
            }
            Some((from, wanted)) if from > 0 || length != Some(wanted) => return Err(Error::Net("the server does not hand out parts of this file".into())),
            _ => {}
        }
        let wanted = part.range.map(|(_, n)| n).or(length);
        let mut data = Vec::with_capacity(wanted.unwrap_or(0).min(LARGEST as u64) as usize);
        let mut stream = response.bytes_stream();
        loop {
            let chunk = timeout(STALL_TIME, stream.next()).await.map_err(|_| Error::Net("the server stopped sending".into()))?;
            let Some(chunk) = chunk else { break };
            let chunk = chunk?;
            if data.len() + chunk.len() > LARGEST {
                return Err(Error::Changed);
            }
            data.extend_from_slice(&chunk);
            *got += chunk.len() as u64;
            self.done.fetch_add(chunk.len() as u64, Relaxed);
            *self.last_byte.lock().unwrap() = Instant::now();
            if let Some(wanted) = wanted.filter(|w| *w > 0) {
                self.line.lock().unwrap().busy.insert(i, (data.len() as u64 * UNITS / wanted).min(UNITS - 1));
            }
            self.limits.pass(chunk.len()).await;
        }
        if part.range.is_some_and(|(_, n)| n != data.len() as u64) {
            return Err(Error::Net("a part arrived incomplete".into()));
        }
        Ok(data)
    }

    async fn open(&self, client: &Client, part: &Part, mut data: Vec<u8>) -> Result<Vec<u8>, Error> {
        let Some(key) = &part.key else { return Ok(data) };
        let bytes = {
            let mut keys = self.keys.lock().await; // so that only one asks
            match keys.get(&key.url) {
                Some(bytes) => *bytes,
                None => {
                    let response = answer(client.get(&key.url).headers(self.pass.map(&key.url)).send()).await?;
                    let bytes = read(response, 4096).await?;
                    let bytes: [u8; 16] = bytes.as_slice().try_into().map_err(|_| Error::Net("the key of this video cannot be read".into()))?;
                    keys.insert(key.url.clone(), bytes);
                    bytes
                }
            }
        };
        let length = cbc::Decryptor::<aes::Aes128>::new(&bytes.into(), &key.iv.into())
            .decrypt_padded::<Pkcs7>(&mut data)
            .map_err(|_| Error::Net("a part could not be decrypted".into()))?
            .len();
        data.truncate(length);
        Ok(data)
    }
}

async fn answer(send: impl Future<Output = reqwest::Result<Response>>) -> Result<Response, Error> {
    let response = timeout(ANSWER_TIME, send).await.map_err(|_| Error::Net("the server does not answer".into()))??;
    if response.status().is_success() { Ok(response) } else { Err(Error::Http(response.status().as_u16())) }
}

async fn read(response: Response, most: usize) -> Result<Vec<u8>, Error> {
    let (mut data, mut stream) = (Vec::new(), response.bytes_stream());
    while let Some(chunk) = timeout(STALL_TIME, stream.next()).await.map_err(|_| Error::Net("the server stopped sending".into()))? {
        data.extend_from_slice(&chunk?);
        if data.len() > most {
            return Err(Error::Net("the answer is too long".into()));
        }
    }
    Ok(data)
}

impl Engine {
    /// A small text, for example a list of parts. Also tells the address it finally came from, because the parts are named relative to that.
    pub async fn text(&self, url: &str, pass: &Pass) -> Result<(String, String), Error> {
        let client = new_client(&self.tls)?;
        let response = answer(client.get(url).headers(pass.map(url)).send()).await?;
        let from = response.url().to_string();
        let data = read(response, LONGEST_TEXT).await?;
        Ok((from, String::from_utf8_lossy(&data).into_owned()))
    }

    /// Size and kind of a file, and `bytes` bytes of it.
    pub async fn look(&self, url: &str, pass: &Pass, from: u64, bytes: u64) -> Result<(Option<u64>, String, Vec<u8>), Error> {
        let client = new_client(&self.tls)?;
        let response = answer(client.get(url).headers(pass.map(url)).header(RANGE, format!("bytes={from}-{}", from + bytes.max(1) - 1)).send()).await?;
        let mime = response.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let partial = response.status() == StatusCode::PARTIAL_CONTENT;
        let size = if partial { content_range(response.headers()).map(|(_, total)| total) } else { None };
        if from > 0 && !partial {
            return Err(Error::Net("the server cannot send sections".into()));
        }
        let (mut head, mut stream) = (Vec::new(), response.bytes_stream());
        // A server that does not know sections would send everything.
        while (head.len() as u64) < bytes
            && let Some(chunk) = timeout(STALL_TIME, stream.next()).await.map_err(|_| Error::Net("the server stopped sending".into()))?
        {
            head.extend_from_slice(&chunk?);
        }
        Ok((size, mime, head))
    }

    /// A complete file as parts, so that it can be loaded beside other tracks.
    pub async fn cut(&self, url: &str, pass: &Pass, seconds: f64) -> Result<Vec<Part>, Error> {
        let part = |range, seconds| Part { url: url.into(), range, key: None, seconds };
        let Some(size) = self.look(url, pass, 0, 1).await?.0.filter(|s| *s > 0) else { return Ok(vec![part(None, seconds)]) };
        let share = |length: u64| seconds.max(1.0) * length as f64 / size as f64;
        Ok((0..size).step_by(CUT as usize).map(|from| (from, CUT.min(size - from))).map(|(from, length)| part(Some((from, length)), share(length))).collect())
    }

    pub async fn run_parts(&self, job: PartsJob, control: Arc<Control>) -> Result<Outcome, Error> {
        let result = tokio::select! {
            r = self.load_parts(job, &control) => r,
            _ = wait_for_stop(&control) => Err(Error::Stopped),
        };
        let state = match &result {
            Ok(_) => State::Finished,
            Err(Error::Stopped) => State::Stopped,
            Err(_) => State::Failed,
        };
        let written = block_in_place(|| control.written());
        let last = control.status();
        control.end_parts(written);
        control.set(|s| *s = Status { state, connections: 0, pieces: last.pieces.iter().map(|(p, _)| (*p, false)).collect(), ..last });
        result
    }

    async fn load_parts(&self, job: PartsJob, control: &Arc<Control>) -> Result<Outcome, Error> {
        let path = job.tracks.first().map(|t| t.0.clone()).unwrap_or_default();
        let mut tracks = Vec::new();
        for (i, (path, parts)) in job.tracks.into_iter().enumerate() {
            // Only continued when the list still has the same length and the file holds what was noted.
            let old = job.resume.get(i).copied().filter(|w| w.of == parts.len() && w.parts <= w.of && std::fs::metadata(&path).is_ok_and(|m| m.len() >= w.bytes));
            let written = old.unwrap_or(Written { of: parts.len(), ..Written::default() });
            let mut file = OpenOptions::new().write(true).create(true).truncate(false).open(&path).map_err(disk_error)?;
            file.set_len(written.bytes).and_then(|_| file.seek(SeekFrom::Start(written.bytes))).map_err(disk_error)?;
            let seconds_written = parts.iter().take(written.parts).map(|p| p.seconds).sum();
            tracks.push(Track { file, parts, written, ready: BTreeMap::new(), seconds_written });
        }
        let mut order: Vec<(f64, usize, usize)> = Vec::new();
        for (t, track) in tracks.iter().enumerate() {
            let mut at = 0.0;
            for (p, part) in track.parts.iter().enumerate() {
                order.push((at, t, p));
                at += part.seconds;
            }
        }
        order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        if order.is_empty() {
            return Err(Error::Net("the list of this video is empty".into()));
        }
        let loading = Arc::new(Loading {
            done: AtomicU64::new(tracks.iter().map(|t| t.written.bytes).sum()),
            line: Mutex::new(Line { tracks, at: 0, held: 0, busy: BTreeMap::new() }),
            order: order.into_iter().map(|(_, t, p)| (t, p)).collect(),
            guess: job.guess,
            last_byte: Mutex::new(Instant::now()),
            changed: Notify::new(),
            keys: tokio::sync::Mutex::default(),
            pass: job.pass,
            limits: job.limits,
            patience: job.patience,
        });
        control.begin_parts(loading.clone());
        control.set(|s| (s.state, s.splittable) = (State::Loading, true));
        let mut workers = JoinSet::new();
        for _ in 0..job.connections.clamp(1, 32) {
            let (loading, client) = (loading.clone(), new_client(&self.tls)?);
            workers.spawn(async move { loading.work(client).await });
        }
        while let Some(result) = workers.join_next().await {
            result.map_err(|e| Error::Net(e.to_string()))??;
        }
        let bytes = {
            let line = loading.line.lock().unwrap();
            line.tracks.iter().map(|t| t.written.bytes).sum()
        };
        loading.done.store(bytes, Relaxed);
        block_in_place(|| loading.written());
        Ok(Outcome { path, bytes })
    }
}
