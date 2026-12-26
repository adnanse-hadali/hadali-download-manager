//! A web player hands picture and sound to the browser in pieces. This library sorts those pieces by time, drops repeats and
//! adverts, notices missing seconds and writes one clean file per track. Nothing is re-encoded.
mod join;
mod mp4;
mod webm;

pub use join::{Tags, join, wrap};
use std::collections::HashMap;
use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// A jump in time longer than this means that something is missing.
const GAP: f64 = 0.6;
/// The last sample may start this long before the official end.
const TAIL: f64 = 1.5;

#[derive(Debug)]
pub enum Problem {
    Damaged,
    /// Seconds from..to are missing.
    Missing(f64, f64),
    NoVideo,
    NoSound,
    Disk(io::Error),
    Join(String),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Problem::Damaged => write!(f, "The video data could not be read."),
            Problem::Missing(a, b) => write!(f, "The video is incomplete: seconds {a:.0} to {b:.0} are missing."),
            Problem::NoVideo => write!(f, "No picture data was received."),
            Problem::NoSound => write!(f, "No sound data was received."),
            Problem::Disk(e) => write!(f, "Cannot write the file: {e}"),
            Problem::Join(e) => write!(f, "Picture and sound could not be joined: {e}"),
        }
    }
}

impl std::error::Error for Problem {}

impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Self {
        Problem::Disk(e)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub video: bool,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    /// Seconds
    pub duration: f64,
}

/// What a file holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    pub picture: bool,
    pub sound: bool,
    pub height: u32,
    /// How the picture is packed, as the file names it: "avc1", "av01", "V_VP9", …
    pub codec: String,
    /// Seconds
    pub duration: f64,
    /// A WebM file
    pub web: bool,
}

/// So much of a file is usually enough for `look`.
pub const HEAD: u64 = 512 * 1024;

/// What an MP4 or WebM file holds, from its beginning. Some MP4 files describe themselves only at their end: then the error says which
/// part to read instead (from, length; counted from the start of `head`). `Err(None)`: it is something else.
pub fn look(head: &[u8]) -> Result<Look, Option<(u64, u64)>> {
    if head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) { webm::look(head).ok_or(None) } else { mp4::look(head) }
}

pub(crate) enum Found {
    Start { init: Vec<u8>, info: Info },
    Piece { from: f64, to: f64, len: usize },
}

enum Parser {
    WebM(webm::Parser),
    Mp4(mp4::Parser),
}

/// One data stream of the player. It may carry several tracks one after another.
struct Stream {
    /// Damaged data came in; nothing counts until a new stream begins.
    lost: bool,
    parser: Parser,
    rest: Vec<u8>,
    track: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    from: f64,
    to: f64,
    at: u64,
    len: u64,
}

struct Track {
    init: Vec<u8>,
    info: Info,
    webm: bool,
    path: PathBuf,
    file: BufWriter<File>,
    size: u64,
    entries: Vec<Entry>,
}

impl Track {
    fn sorted(&self) -> Vec<Entry> {
        let mut entries = self.entries.clone();
        entries.sort_by(|a, b| a.from.total_cmp(&b.from));
        entries
    }

    /// Holes as (from, to) in seconds.
    fn missing(&self) -> Vec<(f64, f64)> {
        let (mut at, mut holes) = (0.0f64, Vec::new());
        for e in self.sorted() {
            if e.from > at + GAP {
                holes.push((at, e.from));
            }
            at = at.max(e.to);
        }
        if at + TAIL < self.info.duration {
            holes.push((at, self.info.duration));
        }
        holes
    }

    fn seconds(&self) -> f64 {
        self.info.duration - self.missing().iter().map(|(a, b)| b - a).sum::<f64>()
    }
}

pub struct TrackFile {
    pub path: PathBuf,
    pub info: Info,
    pub webm: bool,
    pub bytes: u64,
}

pub struct Recording {
    dir: PathBuf,
    /// Length of the wanted video in seconds. Tracks of another length are adverts.
    duration: f64,
    /// Wanted picture height, 0 = the best one.
    height: u32,
    streams: HashMap<u64, Stream>,
    tracks: Vec<Track>,
    damages: u32,
}

/// So often may unreadable data come in before the download fails.
const MOST_DAMAGES: u32 = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Progress {
    /// Seconds of the video of which picture and sound are both here.
    pub seconds: f64,
    pub bytes: u64,
    pub height: u32,
    pub complete: bool,
}

impl Recording {
    pub fn new(dir: impl Into<PathBuf>, duration: f64, height: u32) -> io::Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir, duration, height, streams: HashMap::new(), tracks: Vec::new(), damages: 0 })
    }

    /// The player opened a new data stream, for example `video/webm; codecs="vp9"`.
    pub fn open(&mut self, id: u64, mime: &str) {
        let parser = if mime.contains("/webm") { Parser::WebM(Default::default()) } else { Parser::Mp4(Default::default()) };
        self.streams.insert(id, Stream { parser, rest: Vec::new(), track: None, lost: false });
    }

    /// The player threw away a half-delivered piece.
    pub fn abort(&mut self, id: u64) {
        if let Some(stream) = self.streams.get_mut(&id) {
            stream.rest.clear();
        }
    }

    pub fn feed(&mut self, id: u64, data: &[u8]) -> Result<(), Problem> {
        let Some(stream) = self.streams.get_mut(&id) else { return Ok(()) };
        if stream.lost {
            // Readable again only from the start of a new stream on.
            if !data.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) && data.get(4..8) != Some(b"ftyp") {
                return Ok(());
            }
            stream.lost = false;
            stream.track = None;
        }
        stream.rest.extend_from_slice(data);
        let mut used = 0;
        loop {
            let data = &stream.rest[used..];
            let step = match &mut stream.parser {
                Parser::WebM(p) => p.next(data),
                Parser::Mp4(p) => p.next(data),
            };
            let (len, found) = match step {
                Ok(step) => step,
                // Something is wrong in this stream. What came before is good; the rest is a hole that is loaded again.
                Err(Problem::Damaged) if self.damages < MOST_DAMAGES => {
                    self.damages += 1;
                    stream.lost = true;
                    stream.rest.clear();
                    return Ok(());
                }
                Err(e) => return Err(e),
            };
            if len == 0 {
                break;
            }
            match found {
                Some(Found::Start { init, mut info }) => {
                    if info.duration <= 0.0 {
                        info.duration = self.duration; // not stated
                    }
                    let known = self.tracks.iter().position(|t| t.init == init);
                    stream.track = Some(match known {
                        Some(i) => i,
                        None => {
                            let path = self.dir.join(format!("track-{}.tmp", self.tracks.len()));
                            let file = BufWriter::with_capacity(1 << 20, File::create(&path)?);
                            let webm = matches!(stream.parser, Parser::WebM(_));
                            self.tracks.push(Track { init, info, webm, path, file, size: 0, entries: Vec::new() });
                            self.tracks.len() - 1
                        }
                    });
                }
                Some(Found::Piece { from, to, len }) => {
                    if let Some(track) = stream.track.map(|i| &mut self.tracks[i]) {
                        let advert = self.duration > 0.0 && (track.info.duration - self.duration).abs() > 2.0;
                        let known = track.entries.iter().rev().any(|e| (e.from - from).abs() < 0.001 && e.to >= to - 0.001);
                        if !advert && !known {
                            track.file.write_all(&data[..len])?;
                            track.entries.push(Entry { from, to, at: track.size, len: len as u64 });
                            track.size += len as u64;
                        }
                    }
                }
                None => {}
            }
            used += len;
        }
        stream.rest.drain(..used);
        Ok(())
    }

    fn best(&self, video: bool) -> Option<&Track> {
        let height = |t: &Track| if self.height > 0 && t.info.height == self.height { u32::MAX } else { t.info.height };
        // A track that was only touched during a quality change must not win over the complete one.
        self.tracks.iter().filter(|t| t.info.video == video && !t.entries.is_empty()).max_by(|a, b| {
            let complete = |t: &Track| t.missing().is_empty();
            complete(a).cmp(&complete(b)).then(height(a).cmp(&height(b))).then(a.seconds().total_cmp(&b.seconds()))
        })
    }

    pub fn progress(&self) -> Progress {
        let (video, sound) = (self.best(true), self.best(false));
        let seconds = |t: Option<&Track>| t.map_or(0.0, |t| t.seconds());
        Progress {
            seconds: seconds(video).min(seconds(sound)).max(0.0),
            bytes: video.map_or(0, |t| t.size) + sound.map_or(0, |t| t.size),
            height: video.map_or(0, |t| t.info.height),
            complete: [video, sound].iter().all(|t| t.is_some_and(|t| t.missing().is_empty())),
        }
    }

    /// Parts (from, to) in seconds where picture or sound is missing, in order.
    pub fn holes(&self) -> Vec<(f64, f64)> {
        let missing = |t: Option<&Track>| t.map_or(vec![(0.0, self.duration.max(1.0))], |t| t.missing());
        let mut all = missing(self.best(true));
        all.extend(missing(self.best(false)));
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut holes: Vec<(f64, f64)> = Vec::new();
        for (from, to) in all {
            match holes.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ => holes.push((from, to)),
            }
        }
        holes
    }

    /// Writes one clean file for picture and one for sound. Fails when anything is missing.
    pub fn finish(mut self) -> Result<(TrackFile, TrackFile), Problem> {
        for track in &mut self.tracks {
            track.file.flush()?;
        }
        let one = |track: Option<&Track>, none: Problem, name: &str| -> Result<TrackFile, Problem> {
            let track = track.ok_or(none)?;
            if let Some(&(a, b)) = track.missing().first() {
                return Err(Problem::Missing(a, b));
            }
            let path = self.dir.join(name);
            let mut out = BufWriter::with_capacity(1 << 20, File::create(&path)?);
            out.write_all(&track.init)?;
            let mut file = BufReader::with_capacity(1 << 20, File::open(&track.path)?);
            let (mut bytes, mut at, mut last) = (track.init.len() as u64, 0, f64::MIN);
            for e in track.sorted() {
                if e.from <= last {
                    continue; // the same moment in a shorter version
                }
                if e.at != at {
                    file.seek(SeekFrom::Start(e.at))?;
                }
                io::copy(&mut file.by_ref().take(e.len), &mut out)?;
                at = e.at + e.len;
                bytes += e.len;
                last = e.from;
            }
            out.flush()?;
            Ok(TrackFile { path, info: track.info.clone(), webm: track.webm, bytes })
        };
        let video = one(self.best(true), Problem::NoVideo, "video.part")?;
        let sound = one(self.best(false), Problem::NoSound, "sound.part")?;
        for track in &self.tracks {
            let _ = std::fs::remove_file(&track.path);
        }
        Ok((video, sound))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}
