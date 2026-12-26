//! Videos on all websites except YouTube. The extension tells which addresses the page has loaded; here it is worked out what they
//! are, which of them is the video under the button, and in which qualities it can be had.
mod dash;
mod hls;

use crate::choices::{Choice, rate};
use crate::{Core, Event, Item, Phase, Source, When, place, readable};
use engine::{Control, Part, PartsJob, Pass, Written};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::time::timeout;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    Protected,
    Live,
    /// Made of several films one after the other.
    Pieced,
    Unreadable,
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Trouble::Protected => "This video is copy-protected and cannot be saved.",
            Trouble::Live => "Live videos cannot be saved while they are running.",
            Trouble::Pieced => "This video is put together from several films. HDM cannot save that kind yet.",
            Trouble::Unreadable => "HDM cannot read this kind of video.",
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Hls,
    Dash,
    #[default]
    File,
}

/// An address that the page has loaded.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    pub url: String,
    pub kind: Kind,
    pub mime: String,
    pub size: Option<u64>,
    /// The video element itself names it, for example as one of several qualities.
    pub named: bool,
    /// What the page calls it: "720p"
    pub label: String,
}

/// What the extension knows about the video whose button was pressed. The newest address comes first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Page {
    pub title: String,
    pub url: String,
    /// Seconds, 0 if not known.
    pub duration: f64,
    pub height: u32,
    pub seen: Vec<Seen>,
    pub pass: Pass,
}

/// Where the picture or the sound comes from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Track {
    Hls(String),
    /// The list, and which quality of it.
    Dash(String, String),
    File(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Quality {
    pub choice: Choice,
    pub picture: Track,
    /// Only if it does not come with the picture.
    pub sound: Option<Track>,
    /// VP9, Opus and the like, which belong into an MKV file.
    pub web: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub title: String,
    pub page: String,
    pub duration: f64,
    pub qualities: Vec<Quality>,
    pub pass: Pass,
}

/// A download of this kind, as it is kept in the list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stream {
    pub page: String,
    pub label: String,
    pub duration: f64,
    pub picture: Option<Track>,
    pub sound: Option<Track>,
    /// Cookies and the like. Removed when the download is finished.
    pub pass: Pass,
    pub written: Vec<Written>,
}

/// The description of a film of many hours has some megabytes.
pub(crate) const LONGEST_HEAD: u64 = 16 * 1024 * 1024;
const PATIENCE: Duration = Duration::from_secs(90);

fn web(codecs: &str) -> bool {
    ["vp8", "vp9", "vp09", "opus", "vorbis"].iter().any(|c| codecs.to_ascii_lowercase().contains(c))
}

pub(crate) fn codec_name(codecs: &str) -> &'static str {
    let codecs = codecs.to_ascii_lowercase();
    let known = [("avc", "H.264"), ("hvc1", "H.265"), ("hev1", "H.265"), ("dvh", "H.265"), ("av01", "AV1"), ("av1", "AV1"), ("vp9", "VP9"), ("vp09", "VP9"), ("vp8", "VP8")];
    known.iter().find(|(k, _)| codecs.contains(k)).map_or("", |(_, name)| name)
}

fn choice(height: u32, fps: f64, bitrate: u64, codecs: &str, bytes: u64) -> Choice {
    let fast = if fps > 40.0 { format!("{fps:.0}") } else { String::new() };
    let label = if height > 0 {
        format!("{height}p{fast}")
    } else if bitrate > 0 {
        rate(bitrate)
    } else {
        "Video".into()
    };
    let detail = [codec_name(codecs).to_string(), if bitrate > 0 && height > 0 { rate(bitrate) } else { String::new() }];
    let detail = detail.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · ");
    Choice { height, label, detail, bytes, least: bytes }
}

/// One entry for each picture size: the codec that plays everywhere, then the better bitrate. The best quality comes first.
fn shorten(mut list: Vec<(Quality, f64, u64)>) -> Vec<Quality> {
    let worth = |(q, _, bitrate): &(Quality, f64, u64)| (matches!(q.choice.detail.split(" · ").next(), Some("H.264")), *bitrate);
    list.sort_by(|a, b| (b.0.choice.height, b.1 > 40.0).cmp(&(a.0.choice.height, a.1 > 40.0)).then(worth(b).cmp(&worth(a))));
    // Without a height only the bitrate tells them apart.
    list.dedup_by(|b, a| a.0.choice.height > 0 && a.0.choice.label == b.0.choice.label);
    list.into_iter().map(|(q, ..)| q).collect()
}

/// What a list offers that the page has loaded.
pub(crate) struct Offer {
    url: String,
    pub seconds: f64,
    pub list: Vec<Quality>,
    /// The addresses of the lists inside this one.
    inside: Vec<String>,
    /// The first part, if this is not a list of qualities. Such a list may hold the picture or the sound alone.
    alone: Option<Part>,
}

/// How far a length is from that of the video on the page.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Fit {
    Same,
    /// Some websites put adverts into the film.
    Near,
    Other,
}

fn fit(seconds: f64, page: &Page) -> Fit {
    let far = (seconds - page.duration).abs();
    if page.duration <= 0.0 || seconds <= 0.0 || far <= (page.duration * 0.02).max(2.5) {
        Fit::Same
    } else if far <= page.duration * 0.15 {
        Fit::Near
    } else {
        Fit::Other
    }
}

/// So many lists or files are read at once. A page with many videos has loaded far more than belong to this one.
const BATCH: usize = 12;
const BATCHES: usize = 4;

impl Core {
    async fn list(&self, url: &str, pass: &Pass) -> Result<(String, String), String> {
        match timeout(Duration::from_secs(15), self.engine.text(url, pass)).await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("The website does not answer.".into()),
        }
    }

    async fn hls_parts(&self, url: &str, pass: &Pass) -> Result<hls::Media, String> {
        let (from, text) = self.list(url, pass).await?;
        match hls::read(&text, &from).map_err(|t| t.to_string())? {
            hls::List::Parts(media) if media.live => Err(Trouble::Live.to_string()),
            hls::List::Parts(media) => Ok(media),
            hls::List::Qualities(_) => Err(Trouble::Unreadable.to_string()),
        }
    }

    /// About how many bytes all parts have together, from the size of one in the middle. 0 if that is not to be found out.
    async fn weigh(&self, parts: &[Part], pass: &Pass) -> u64 {
        if let Some(sizes) = parts.iter().map(|p| p.range.map(|r| r.1)).collect::<Option<Vec<u64>>>() {
            return sizes.iter().sum();
        }
        let part = &parts[parts.len() / 2];
        match timeout(Duration::from_secs(4), self.engine.look(&part.url, pass, 0, 1)).await {
            Ok(Ok((Some(size), ..))) if part.seconds > 0.0 => (size as f64 / part.seconds * parts.iter().map(|p| p.seconds).sum::<f64>()) as u64,
            _ => 0,
        }
    }

    /// What the first part of a list holds, as far as it says so.
    async fn holds(&self, part: &Part, pass: &Pass) -> media::Look {
        let unknown = media::Look { picture: true, sound: true, ..media::Look::default() };
        let (from, length) = part.range.unwrap_or((0, media::HEAD));
        if part.key.is_some() {
            return unknown;
        }
        match timeout(Duration::from_secs(8), self.engine.look(&part.url, pass, from, length.min(media::HEAD))).await {
            Ok(Ok((_, mime, data))) => media::look(&data).unwrap_or(if mime.starts_with("audio/") { media::Look { picture: false, ..unknown } } else { unknown }),
            _ => unknown,
        }
    }

    pub(crate) async fn open_list(&self, seen: &Seen, page: &Page) -> Result<Offer, String> {
        let offer = |seconds, list, inside, alone| Offer { url: seen.url.clone(), seconds, list, inside, alone };
        let (from, text) = self.list(&seen.url, &page.pass).await?;
        let size = |bitrate: u64, seconds: f64| (bitrate as f64 / 8.0 * seconds) as u64;
        let say = |t: Trouble| t.to_string();
        if seen.kind == Kind::Dash {
            let (seconds, all) = dash::read(&text, &from).map_err(say)?;
            let sounds = all.iter().filter(|q| q.sound);
            let track = |q: &dash::Quality| Track::Dash(seen.url.clone(), q.id.clone());
            let list = all.iter().filter(|q| !q.sound).map(|q| {
                // Sound of the same family fits into the same file.
                let sound = sounds.clone().max_by_key(|s| (web(&s.codecs) == web(&q.codecs), s.bitrate));
                let bitrate = q.bitrate + sound.map_or(0, |s| s.bitrate);
                let choice = choice(q.height, q.fps, q.bitrate, &q.codecs, size(bitrate, seconds));
                (Quality { choice, picture: track(q), sound: sound.map(track), web: web(&q.codecs) || sound.is_some_and(|s| web(&s.codecs)) }, q.fps, q.bitrate)
            });
            let list = shorten(list.collect());
            return if list.is_empty() { Err(say(Trouble::Unreadable)) } else { Ok(offer(seconds, list, vec![], None)) };
        }
        match hls::read(&text, &from).map_err(say)? {
            hls::List::Parts(media) if media.live => Err(say(Trouble::Live)),
            hls::List::Parts(media) => {
                let mut choice = choice(page.height, 0.0, 0, "", self.weigh(&media.parts, &page.pass).await);
                choice.detail = "HLS".into();
                let list = vec![Quality { choice, picture: Track::Hls(seen.url.clone()), sound: None, web: false }];
                Ok(offer(media.seconds, list, vec![], media.parts.into_iter().next()))
            }
            hls::List::Qualities(variants) => {
                // The first list tells the length, and whether it is live or protected.
                let probe = self.hls_parts(&variants[0].url, &page.pass).await?;
                let inside = variants.iter().flat_map(|v| [Some(v.url.clone()), v.sound.clone()]).flatten().collect();
                let pictures = variants.iter().any(|v| !v.only_sound());
                let list = variants.into_iter().filter(|v| !pictures || !v.only_sound()).map(|v| {
                    let choice = choice(v.height, v.fps, v.bitrate, &v.codecs, size(v.bitrate, probe.seconds));
                    (Quality { choice, picture: Track::Hls(v.url), sound: v.sound.map(Track::Hls), web: web(&v.codecs) }, v.fps, v.bitrate)
                });
                Ok(offer(probe.seconds, shorten(list.collect()), inside, None))
            }
        }
    }

    /// Finds out what can be downloaded for the video on this page.
    pub(crate) async fn look_at(self: &Arc<Self>, mut page: Page) -> Result<(), String> {
        page.seen.retain(|s| crate::is_web(&s.url));
        let title = match page.title.trim() {
            "" => page.seen.iter().find(|s| s.named && s.kind == Kind::File).and_then(|s| own_name(&s.url)).unwrap_or_else(|| "Video".into()),
            title => title.to_string(),
        };
        let mut found = Found { title, page: page.url.clone(), duration: page.duration, qualities: vec![], pass: page.pass.clone() };
        let mut trouble = None;
        // Addresses of the video element are certain. Otherwise it is one of the lists that the page has loaded.
        let named: Vec<Seen> = page.seen.iter().filter(|s| s.named).cloned().collect();
        let lists: Vec<Seen> = if named.iter().any(|s| s.kind == Kind::File) { vec![] } else { page.seen.iter().filter(|s| s.kind != Kind::File).cloned().collect() };
        let (mut offers, begin) = (Vec::<Offer>::new(), Instant::now());
        for batch in lists.chunks(BATCH).take(if page.duration > 0.0 { BATCHES } else { 1 }) {
            let tasks: Vec<_> = batch
                .iter()
                .map(|seen| {
                    let (core, seen, page) = (self.clone(), seen.clone(), page.clone());
                    self.handle.spawn(async move { core.open_list(&seen, &page).await })
                })
                .collect();
            for task in tasks {
                match task.await.unwrap_or_else(|_| Err(Trouble::Unreadable.to_string())) {
                    Ok(offer) => offers.push(offer),
                    Err(e) => trouble = trouble.or(Some(e)),
                }
            }
            if begin.elapsed() > Duration::from_secs(12) || offers.iter().any(|o| o.alone.is_none() && fit(o.seconds, &page) == Fit::Same) {
                break;
            }
        }
        if !offers.is_empty() {
            (found.duration, found.qualities) = self.right_one(offers, &page).await;
            // Perhaps the lists belong to adverts, and the video itself is a file.
            if found.qualities.is_empty() || fit(found.duration, &page) == Fit::Other {
                let files = self.files(&page, vec![], true).await;
                if !files.is_empty() {
                    (found.duration, found.qualities) = (page.duration, files);
                }
            }
        } else if let Some(trouble) = trouble {
            return Err(trouble);
        } else {
            found.qualities = self.files(&page, named, false).await;
        }
        match &found.qualities[..] {
            [] => Err("HDM has not seen this video's address yet. Let the video play for a moment, then press again.".into()),
            // One ordinary file: the usual window, and it is loading already while the user decides.
            [Quality { picture: Track::File(url), sound: None, choice, .. }] => {
                let mime = page.seen.iter().find(|s| s.url == *url).map_or("", |s| s.mime.as_str());
                let source = Source::File { url: url.clone(), headers: found.pass.list(url), resume: None };
                let id = self.add(source, file_name(&found.title, url, mime), None, Some(choice.bytes).filter(|b| *b > 0))?;
                let Some((item, _)) = self.item(id) else { return Err("The list is busy, please try again.".into()) };
                let control = self.start_file(item);
                self.ask_or_go(id, &control, true);
                Ok(())
            }
            _ => {
                self.emit(Event::AskSite(Arc::new(found)));
                Ok(())
            }
        }
    }

    /// Several videos or adverts on one page: the length tells which list belongs to this one.
    async fn right_one(self: &Arc<Self>, mut offers: Vec<Offer>, page: &Page) -> (f64, Vec<Quality>) {
        // A page loads the list of qualities and then the lists inside it; only the first one counts.
        let inside: Vec<String> = offers.iter().flat_map(|o| o.inside.clone()).collect();
        offers.retain(|o| !inside.contains(&o.url));
        if offers.len() > 1 {
            offers.retain(|o| fit(o.seconds, page) != Fit::Other);
        }
        // The sort keeps the newest first.
        let far = |o: &Offer| if fit(o.seconds, page) == Fit::Same { 0.0 } else { (o.seconds - page.duration).abs() };
        offers.sort_by(|a, b| far(a).total_cmp(&far(b)).then(a.alone.is_some().cmp(&b.alone.is_some())).then(b.list.len().cmp(&a.list.len())));
        if offers.first().is_none_or(|o| o.alone.is_none()) {
            return offers.into_iter().next().map(|o| (o.seconds, o.list)).unwrap_or_default();
        }
        // No list of qualities. The page may have loaded one list for the picture and one for the sound.
        let mut parts = Vec::new();
        for offer in offers.into_iter().filter(|o| o.alone.is_some()).take(if page.duration > 0.0 { BATCH } else { 1 }) {
            let (core, pass) = (self.clone(), page.pass.clone());
            parts.push(self.handle.spawn(async move { (core.holds(offer.alone.as_ref().expect("filtered"), &pass).await, offer) }));
        }
        let (mut picture, mut sound) = (None, None);
        for part in parts {
            match part.await {
                Ok((look, offer)) if look.picture => picture = picture.or(Some((look, offer))),
                Ok((_, offer)) => sound = sound.or(Some(offer)),
                Err(_) => {}
            }
        }
        match (picture, sound) {
            (Some((look, mut offer)), sound) => {
                if let (false, Some(sound), [quality]) = (look.sound, sound, &mut offer.list[..]) {
                    quality.choice.bytes += sound.list[0].choice.bytes;
                    quality.choice.least = quality.choice.bytes;
                    quality.sound = Some(sound.list[0].picture.clone());
                }
                (offer.seconds, offer.list)
            }
            // The sound of a film is not the film. The page shows no picture, though, if there is only something to hear.
            (None, Some(sound)) if page.height == 0 => (sound.seconds, sound.list),
            _ => (0.0, vec![]),
        }
    }

    /// The first bytes tell more than the names that servers give.
    async fn read_heads(self: &Arc<Self>, seen: &[Seen], certain: bool, pass: &Pass) -> Vec<(media::Look, Seen)> {
        let tasks: Vec<_> = seen
            .iter()
            .cloned()
            .map(|mut seen| {
                let (core, pass) = (self.clone(), pass.clone());
                self.handle.spawn(async move {
                    let (mut look, mut from, mut length) = (None, 0, media::HEAD);
                    // The description may be behind the film, and longer than expected.
                    for _ in 0..if certain && seen.size.is_some() { 0 } else { 3 } {
                        let answer = timeout(Duration::from_secs(8), core.engine.look(&seen.url, &pass, from, length)).await;
                        let Ok(Ok((size, mime, data))) = answer else { break };
                        seen.size = size.or(seen.size);
                        seen.mime = if mime.is_empty() { seen.mime } else { mime };
                        match media::look(&data) {
                            Ok(found) => look = Some(found),
                            Err(Some((next, needed))) if size.is_some_and(|size| from + next < size) && needed <= LONGEST_HEAD => {
                                (from, length) = (from + next, needed);
                                continue;
                            }
                            Err(_) => {}
                        }
                        break;
                    }
                    let (picture, web) = (!seen.mime.starts_with("audio/"), seen.mime.contains("webm"));
                    (look.unwrap_or(media::Look { picture, sound: picture, web, ..media::Look::default() }), seen)
                })
            })
            .collect();
        let mut files = Vec::new();
        for task in tasks {
            files.extend(task.await);
        }
        files
    }

    /// No list: ordinary files. Several names on the video element are qualities; picture and sound may also come as two files.
    /// `strict`: only what has the length of the video.
    async fn files(self: &Arc<Self>, page: &Page, named: Vec<Seen>, strict: bool) -> Vec<Quality> {
        let certain = !named.is_empty();
        let seen: Vec<Seen> = if certain { named } else { page.seen.iter().filter(|s| s.kind == Kind::File).cloned().collect() };
        let other = |look: &media::Look| fit(look.duration, page) != Fit::Same;
        let mut files: Vec<(media::Look, Seen)> = Vec::new();
        for batch in seen.chunks(BATCH).take(BATCHES) {
            files.extend(self.read_heads(batch, certain, &page.pass).await);
            // Complete: a picture of the right length, and its sound.
            let right = |what: fn(&media::Look) -> bool| files.iter().any(|(look, _)| what(look) && look.duration > 0.0 && !other(look));
            if page.duration <= 0.0 || right(|l| l.picture && l.sound) || right(|l| l.picture) && right(|l| l.sound) {
                break;
            }
        }
        // One file under several addresses, for example with a new signature each time. The latest comes first.
        let place = |seen: &Seen| (seen.url.split('?').next().unwrap_or_default().to_string(), seen.size);
        let mut once: Vec<(media::Look, Seen)> = Vec::new();
        for (look, seen) in files {
            if certain || seen.size.is_none() || !once.iter().any(|(l, s)| *l == look && place(s) == place(&seen)) {
                once.push((look, seen));
            }
        }
        let mut files = once;
        // Clips and adverts of another length are not this video.
        let pictures = |files: &[(media::Look, Seen)], fits: bool| files.iter().filter(|(look, _)| look.picture && (!fits || !other(look))).count();
        if !certain && (strict || pictures(&files, true) > 0 || pictures(&files, false) > 1) {
            files.retain(|(look, _)| !other(look));
        }
        let sound = files.iter().filter(|(look, _)| !look.picture).max_by_key(|(_, s)| s.size).map(|(_, s)| s.clone());
        let several = files.iter().filter(|(look, _)| look.picture).count() > 1;
        let mut list = Vec::new();
        for (i, (look, seen)) in files.iter().filter(|(look, _)| look.picture).enumerate() {
            let partner = sound.as_ref().filter(|_| !look.sound);
            let height = if look.height > 0 { look.height } else { height_in(&seen.label) };
            let label = match if several { height } else { height.max(page.height) } {
                _ if !seen.label.is_empty() => seen.label.clone(),
                0 if several => format!("File {}", i + 1), // nothing tells which is which
                0 => "Video".into(),
                height => format!("{height}p"),
            };
            let bytes = seen.size.unwrap_or(0) + partner.and_then(|p| p.size).unwrap_or(0);
            let length = if look.duration > 0.0 { look.duration } else { page.duration };
            let bits = if length > 1.0 { (seen.size.unwrap_or(0) as f64 * 8.0 / length) as u64 } else { 0 };
            let known = [codec_name(&look.codec).to_string(), if bits > 0 { rate(bits) } else { String::new() }];
            let known = known.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · ");
            // Where nothing else tells the files apart, their names have to.
            let detail = if known.is_empty() || label.starts_with("File ") { engine::name::file_name(None, &seen.url) } else { known };
            let choice = Choice { height, label, detail, bytes, least: bytes };
            list.push(Quality { choice, picture: Track::File(seen.url.clone()), sound: partner.map(|p| Track::File(p.url.clone())), web: look.web });
        }
        list.sort_by_key(|q| std::cmp::Reverse((q.choice.height, q.choice.bytes)));
        list
    }

    /// `chosen`: position in the list of qualities.
    pub fn add_site(self: &Arc<Self>, found: &Found, chosen: usize, only_sound: bool, name: &str, folder: Option<PathBuf>, when: When) -> Result<i64, String> {
        // For the sound alone the smallest picture will do, if there is one at all.
        let Some(quality) = (if only_sound { found.qualities.last() } else { found.qualities.get(chosen) }) else { return Err("Please choose a quality.".into()) };
        let name = site_name(name, quality.web, only_sound);
        let source = match (&quality.picture, &quality.sound) {
            (Track::File(url), None) if !only_sound => Source::File { url: url.clone(), headers: found.pass.list(url), resume: None },
            (picture, sound) => Source::Stream(Stream {
                page: found.page.clone(),
                label: if only_sound { "Sound only".into() } else { quality.choice.label.clone() },
                duration: found.duration,
                picture: if only_sound && sound.is_some() { None } else { Some(picture.clone()) },
                sound: sound.clone(),
                pass: found.pass.clone(),
                written: vec![],
            }),
        };
        let size = Some(quality.choice.bytes).filter(|b| *b > 0 && !only_sound);
        let id = self.add(source, name, folder, size)?;
        self.decide(id, when);
        Ok(id)
    }

    // ---- loading ----

    async fn parts_of(&self, track: &Track, stream: &Stream) -> Result<(Vec<Part>, bool), String> {
        match track {
            Track::Hls(url) => self.hls_parts(url, &stream.pass).await.map(|m| (m.parts, m.jumps)),
            Track::Dash(url, id) => {
                let (from, text) = self.list(url, &stream.pass).await?;
                let (seconds, all) = dash::read(&text, &from).map_err(|t| t.to_string())?;
                match all.into_iter().find(|q| q.id == *id).map(|q| q.load) {
                    Some(dash::Load::Parts(parts)) => Ok((parts, false)),
                    Some(dash::Load::Whole(url)) => self.engine.cut(&url, &stream.pass, seconds).await.map(|p| (p, false)).map_err(|e| e.to_string()),
                    None => Err("The website does not offer this quality any more.".into()),
                }
            }
            Track::File(url) => self.engine.cut(url, &stream.pass, stream.duration).await.map(|p| (p, false)).map_err(|e| e.to_string()),
        }
    }

    /// The phase must be Running already.
    pub(crate) fn start_stream(self: &Arc<Self>, item: Item) {
        let control = Control::new();
        let limits = self.enter(&item, Some(control.clone()), None, "Reading the list of parts…");
        let core = self.clone();
        self.handle.spawn(async move {
            let id = item.id;
            let result = core.load_stream(&item, &control, limits).await;
            let written = control.written();
            let status = control.status();
            core.change(id, |item| {
                if let (Source::Stream(stream), false) = (&mut item.source, written.is_empty()) {
                    stream.written = written;
                }
                if status.state != engine::State::Connecting {
                    (item.done, item.size) = (status.done, status.total.or(item.size));
                }
            });
            core.left(id, result.map_err(|e| (!control.is_stopped()).then_some(e)));
        });
    }

    /// Loads all parts and makes one file of them, which is then at `item.temp`/its name.
    async fn load_stream(self: &Arc<Self>, item: &Item, control: &Arc<Control>, limits: Arc<engine::Limits>) -> Result<PathBuf, String> {
        let Source::Stream(stream) = &item.source else { return Err(Trouble::Unreadable.to_string()) };
        std::fs::create_dir_all(&item.temp).map_err(|e| format!("Cannot write to {}: {e}", item.temp.display()))?;
        let (mut tracks, mut jumps) = (Vec::new(), false);
        for (track, name) in [(&stream.picture, "picture"), (&stream.sound, "sound")] {
            let Some(track) = track else { continue };
            let (parts, jump) = tokio::select! {
                parts = self.parts_of(track, stream) => parts?,
                _ = control.stop_wanted() => return Err(String::new()),
            };
            jumps |= jump;
            tracks.push((item.temp.join(name), parts));
        }
        let files: Vec<PathBuf> = tracks.iter().map(|t| t.0.clone()).collect();
        let job =
            PartsJob { tracks, pass: stream.pass.clone(), connections: self.settings().connections, guess: item.size, resume: stream.written.clone(), patience: PATIENCE, limits };
        self.engine.run_parts(job, control.clone()).await.map_err(|e| match e {
            engine::Error::Http(401 | 403 | 404 | 410) => "The website does not hand this video out any more. Press the button on the video again to get a fresh address.".into(),
            e => e.to_string(),
        })?;
        self.note(item.id, "Putting the video together…");
        let name = self.item(item.id).map_or_else(|| item.name.clone(), |(i, _)| i.name);
        let (ffmpeg, folder, page) = (self.ffmpeg.clone(), item.temp.clone(), stream.page.clone());
        let only_sound = stream.label == "Sound only";
        let joined = tokio::task::spawn_blocking(move || {
            let title = Path::new(&name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let tags = media::Tags { title: &title, artist: "", link: &page };
            // An MP4 file cannot hold every kind of picture and sound, an MKV file can.
            let endings = [Path::new(&name).extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default(), if only_sound { "mka" } else { "mkv" }.into()];
            let mut problem = String::new();
            for ending in endings {
                let target = folder.join(format!("out.{ending}"));
                match media::wrap(&ffmpeg, &files, only_sound, jumps, &tags, &target) {
                    Ok(()) => return Ok(target),
                    Err(e) => problem = e.to_string(),
                }
            }
            Err(problem)
        });
        joined.await.map_err(|e| e.to_string())?
    }

    /// The run is over. Err(None): stopped.
    fn left(self: &Arc<Self>, id: i64, result: Result<PathBuf, Option<String>>) {
        let (phase, closing) = {
            let mut state = self.state();
            state.leave(id);
            (state.items.get(&id).map(|i| i.phase), state.closing)
        };
        match (result, self.item(id)) {
            (_, None) => {}
            (Ok(file), Some((item, _))) => {
                let name = Path::new(&item.name).with_extension(file.extension().unwrap_or_default()).to_string_lossy().into_owned();
                match place::move_to(&file, &item.folder, &name) {
                    Ok(path) => self.done(id, &path),
                    Err(e) => self.fail(id, Some(format!("Cannot write to {}: {e}", item.folder.display()))),
                }
            }
            // Stopped and started again before the stop was through.
            (Err(None), Some((item, _))) if phase == Some(Phase::Running) && !closing => self.start_stream(item),
            (Err(None), _) => self.emit(Event::Changed),
            (Err(error), _) => self.fail(id, error),
        }
        if !closing {
            self.pump();
        }
    }
}

/// "720p", "HD 720" -> 720
fn height_in(label: &str) -> u32 {
    let numbers = label.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok());
    numbers.filter(|h| (100..5000).contains(h)).max().unwrap_or(0)
}

/// ".../My_film.webm?x" -> "My_film", but nothing for ".../play?id=4"
fn own_name(url: &str) -> Option<String> {
    let name = engine::name::file_name(None, url);
    name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty() && place::category(&name) == "Videos").map(|(stem, _)| stem.to_string())
}

/// "My film" and ".../v/123.webm?x" -> "My film.webm"
fn file_name(title: &str, url: &str, mime: &str) -> String {
    let own = engine::name::file_name(None, url);
    let ending = own.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| place::category(&format!("x.{e}")) == "Videos");
    let ending = ending.unwrap_or_else(|| if mime.contains("webm") { "webm".into() } else { "mp4".into() });
    engine::name::clean(&format!("{}.{ending}", readable(title)))
}

pub fn site_name(name: &str, web: bool, only_sound: bool) -> String {
    let ending = if only_sound {
        "m4a"
    } else if web {
        "mkv"
    } else {
        "mp4"
    };
    let stem = [".mkv", ".mp4", ".m4a"].iter().find_map(|e| name.strip_suffix(e)).unwrap_or(name);
    let name = engine::name::clean(&format!("{}.{ending}", readable(stem)));
    if name.ends_with(ending) { name } else { format!("Video.{ending}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_qualities_is_short() {
        let q = |height, fps: f64, bitrate, codecs: &str| {
            (Quality { choice: choice(height, fps, bitrate, codecs, bitrate), picture: Track::Hls(format!("{height}/{bitrate}")), sound: None, web: false }, fps, bitrate)
        };
        let list = shorten(vec![
            q(360, 30.0, 700_000, "avc1.4d401e"),
            q(1080, 60.0, 9_000_000, "hvc1.2.4"),
            q(1080, 60.0, 6_000_000, "avc1.64002a,mp4a.40.2"),
            q(1080, 30.0, 4_000_000, "avc1.640028"),
            q(2160, 30.0, 16_000_000, "hvc1.2.4"),
            q(360, 30.0, 900_000, "avc1.4d401e"),
        ]);
        assert_eq!(
            list.iter().map(|q| (q.choice.label.as_str(), q.choice.detail.as_str())).collect::<Vec<_>>(),
            [("2160p", "H.265 · 16.0 Mbit/s"), ("1080p60", "H.264 · 6.0 Mbit/s"), ("1080p", "H.264 · 4.0 Mbit/s"), ("360p", "H.264 · 900 kbit/s")]
        );
        let unnamed = shorten(vec![q(0, 0.0, 700_000, ""), q(0, 0.0, 900_000, "")]);
        assert_eq!(unnamed.iter().map(|q| q.choice.label.as_str()).collect::<Vec<_>>(), ["900 kbit/s", "700 kbit/s"]);
    }

    #[test]
    fn names_come_from_the_page() {
        assert_eq!(file_name("Sintel: the film", "https://a.example/x/12.webm?t=1", ""), "Sintel - the film.webm");
        assert_eq!(file_name("Sintel", "https://a.example/play?id=4", "video/webm"), "Sintel.webm");
        assert_eq!(own_name("https://a.example/x/Big_Buck%20Bunny.1080.mp4?t=1").as_deref(), Some("Big_Buck Bunny.1080"));
        assert_eq!([own_name("https://a.example/play?id=4"), own_name("https://a.example/")], [None, None]);
        assert_eq!(file_name("Sintel", "https://a.example/play.php", "video/mp4"), "Sintel.mp4");
        assert_eq!([site_name("A/B", false, false), site_name("A.mp4", true, false), site_name("A.mkv", false, true)], ["A-B.mp4", "A.mkv", "A.m4a"]);
    }

    #[test]
    fn cookies_stay_with_their_server() {
        let pass = Pass { headers: vec![("Referer".into(), "https://a.example/".into()), ("Cookie".into(), "all=1".into())], cookies: vec![("cdn.example".into(), "a=1".into())] };
        assert_eq!(pass.list("https://cdn.example/1.ts").iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>(), ["Referer=https://a.example/", "Cookie=a=1"]);
        assert_eq!(pass.list("https://x.cdn.example/1.ts").len(), 1);
    }
}
