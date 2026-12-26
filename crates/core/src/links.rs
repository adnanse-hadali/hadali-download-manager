//! Lists of links that the user has: finding the links in a file, and finding out what is behind each of them.
use crate::site::{Found, Kind, Page, Seen, Trouble, codec_name};
use crate::{Core, Event, Item, Phase, Source, When, clean_name, is_web, place};
use engine::{Pass, Url};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

const LARGEST: u64 = 20_000_000;
pub const MOST: usize = 5_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Link {
    pub url: String,
    /// What the list calls it.
    pub name: String,
    /// Somebody chose this name for the file, so the file shall have it. Otherwise it only helps while nothing better is known.
    pub named: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Links {
    pub links: Vec<Link>,
    /// Addresses that HDM cannot load, for example ftp.
    pub other: usize,
    /// There were more than `MOST`.
    pub cut: bool,
}

pub fn read_file(path: &Path) -> Result<Links, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let trouble = |e: std::io::Error| format!("“{name}” cannot be read: {e}");
    let about = std::fs::metadata(path).map_err(trouble)?;
    if about.is_dir() {
        return Err(format!("“{name}” is a folder. Please choose the file with the links."));
    }
    if about.len() > LARGEST {
        return Err(format!("“{name}” is too large for a list of links."));
    }
    let text = decode(&std::fs::read(path).map_err(trouble)?).ok_or_else(|| {
        let office = [".xlsx", ".xls", ".ods", ".docx", ".doc", ".odt"].iter().any(|e| name.to_ascii_lowercase().ends_with(e));
        let help = if office { " In Excel, Word and the like choose “Save as”, then CSV or plain text." } else { "" };
        format!("“{name}” is not a text file.{help}")
    })?;
    let ending = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let links = read(&text, matches!(ending.as_str(), "csv" | "tsv" | "tab"));
    if links.links.is_empty() {
        return Err(format!("There are no links in “{name}”. They must begin with http:// or https://"));
    }
    Ok(links)
}

/// UTF-8, the "Unicode" of Windows, or the old encoding of western Windows. None: not a text.
fn decode(bytes: &[u8]) -> Option<String> {
    let wide = |bytes: &[u8], join: fn([u8; 2]) -> u16| String::from_utf16_lossy(&bytes.as_chunks().0.iter().map(|b| join(*b)).collect::<Vec<_>>());
    match bytes {
        [0xff, 0xfe, rest @ ..] => return Some(wide(rest, u16::from_le_bytes)),
        [0xfe, 0xff, rest @ ..] => return Some(wide(rest, u16::from_be_bytes)),
        _ if bytes.contains(&0) => return None,
        _ => {}
    }
    let old = |b: &u8| match b {
        0x80..=0x9f => "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ".chars().nth(*b as usize - 0x80).unwrap_or('?'),
        b => *b as char,
    };
    Some(std::str::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).map_or_else(|_| bytes.iter().map(old).collect(), str::to_string))
}

/// `table`: a text with columns (CSV), where a comma ends an address.
pub fn read(text: &str, table: bool) -> Links {
    let mut found = Links::default();
    if table {
        read_table(text, &mut found);
    } else {
        // Several addresses with only a comma between them.
        let mut text = text.to_string();
        for sign in [',', ';', '|'] {
            text = text.replace(&format!("{sign}http"), &format!("{sign} http"));
        }
        for (url, from, to) in search(&text, &mut found.other) {
            let (name, named) = label(&text, from, to);
            found.links.push(Link { url, name, named });
        }
    }
    found.cut = found.links.len() > MOST;
    found.links.truncate(MOST);
    found
}

/// The addresses in a text, with their places.
fn search(text: &str, other: &mut usize) -> Vec<(String, usize, usize)> {
    let mut finder = linkify::LinkFinder::new();
    finder.kinds(&[linkify::LinkKind::Url]).url_must_have_scheme(false);
    let mut found = Vec::new();
    for link in finder.links(text) {
        let url = link.as_str().replace("&amp;", "&");
        let start = url.to_ascii_lowercase();
        let url = if is_web(&start) {
            url
        } else if start.contains("://") {
            *other += 1;
            continue;
        } else if ["www.", "youtu.be/", "youtube.com/", "m.youtube.com/"].iter().any(|s| start.starts_with(s)) {
            format!("https://{url}")
        } else {
            continue; // "notes.md" and the like
        };
        if Url::parse(&url).is_ok_and(|u| u.has_host()) {
            found.push((url, link.start(), link.end()));
        }
    }
    found
}

/// What a Markdown, HTML or M3U file calls the address at this place, and whether that is a good name for the file.
fn label(text: &str, from: usize, to: usize) -> (String, bool) {
    let (before, after) = (&text[..from], &text[to..]);
    let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
    let mut chosen = true;
    let name = if let Some(rest) = line.strip_suffix("](").or(line.strip_suffix("](<")) {
        rest.rfind('[').map(|i| &rest[i + 1..])
    } else if line.trim_end_matches(['"', '\'']).to_ascii_lowercase().ends_with("href=") {
        chosen = false; // The text of a web page is written for its readers: "Download (720p)".
        after.split_once('>').and_then(|(_, rest)| rest.split_once('<')).map(|(name, _)| name)
    } else {
        before.trim_end().rsplit('\n').next().and_then(|l| l.strip_prefix("#EXTINF:")).and_then(|l| l.split_once(',')).map(|(_, name)| name)
    };
    let name = plain(&name.unwrap_or_default().replace(['*', '`'], ""));
    if name.is_empty() || name.contains("://") {
        return (String::new(), false);
    }
    let empty_words = ["download", "link", "here", "click here", "file", "video", "watch", "open", "source", "mirror", "url", "this"];
    let chosen = chosen && !empty_words.contains(&name.to_lowercase().as_str());
    (name, chosen)
}

/// The signs that HTML has to write in another way, and only single spaces.
fn plain(text: &str) -> String {
    let mut text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for (code, sign) in [("&quot;", "\""), ("&#34;", "\""), ("&#39;", "'"), ("&#x27;", "'"), ("&apos;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&nbsp;", " "), ("&amp;", "&")] {
        text = text.replace(code, sign);
    }
    text
}

fn read_table(text: &str, found: &mut Links) {
    let start: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).take(5).collect();
    // Excel's first line can name the separator.
    let told = start.first().and_then(|l| l.trim().strip_prefix("sep=")).and_then(|s| s.bytes().next());
    let count = |sign: &u8| start.iter().map(|l| l.bytes().filter(|b| b == sign).count()).sum::<usize>();
    let sign = told.unwrap_or_else(|| *b"|\t,;".iter().max_by_key(|s| count(s)).unwrap_or(&b','));
    let mut rows = csv::ReaderBuilder::new().has_headers(false).flexible(true).delimiter(sign).from_reader(text.as_bytes());
    let mut column = None;
    for (n, row) in rows.records().flatten().enumerate() {
        let cells: Vec<&str> = row.iter().map(str::trim).collect();
        if n < 2 && column.is_none() {
            let heads = ["name", "title", "file name", "filename", "video", "video title", "video name", "titel", "titre", "nombre", "título"];
            column = cells.iter().position(|c| heads.contains(&c.to_lowercase().replace('_', " ").as_str()));
            if column.is_some() {
                continue;
            }
        }
        let name = column.and_then(|c| cells.get(c)).filter(|c| !c.contains("://")).map(|c| plain(c)).unwrap_or_default();
        for cell in cells {
            let whole = is_web(&cell.to_ascii_lowercase()) && !cell.contains(char::is_whitespace) && Url::parse(cell).is_ok_and(|u| u.has_host());
            let urls = if whole { vec![cell.to_string()] } else { search(cell, &mut found.other).into_iter().map(|(url, ..)| url).collect() };
            found.links.extend(urls.into_iter().map(|url| Link { url, name: name.clone(), named: !name.is_empty() }));
        }
    }
}

// ---- what is behind a link ----

#[derive(Clone, Debug, Default, PartialEq)]
pub struct File {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub name: String,
    pub size: Option<u64>,
    /// "1080p · H.264"
    pub detail: String,
    /// Seconds, 0 if not known.
    pub duration: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Behind {
    File(File),
    /// A video in many parts, perhaps in several qualities.
    Video(Arc<Found>),
    /// A web page, with its title. It does not tell where its video is.
    Page(String),
}

/// Asking is over when this is dropped.
pub struct Looking(JoinHandle<()>);

impl Drop for Looking {
    fn drop(&mut self) {
        self.0.abort();
    }
}

const AT_ONCE: usize = 16;
const PER_SERVER: usize = 3;

fn list_kind(url: &str, mime: &str, head: &[u8]) -> Option<Kind> {
    let (path, mime) = (url.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase(), mime.to_ascii_lowercase());
    let has = |what: &str| String::from_utf8_lossy(&head[..head.len().min(4096)]).contains(what);
    if path.ends_with(".mpd") || mime.contains("dash+xml") {
        Some(Kind::Dash)
    } else if path.ends_with(".m3u8") || mime.contains("mpegurl") && has("#EXT-X-") {
        Some(Kind::Hls)
    } else {
        None
    }
}

const TITLES: &str = "https://www.youtube.com/oembed?format=json&url=https://www.youtube.com/watch?v=";

/// Where YouTube tells everybody the title of a video. `look_into` answers it with `Behind::Page`.
pub fn title_address(video: &str) -> String {
    format!("{TITLES}{video}")
}

/// The last part of the address that means something: ".../my-film/master.m3u8" -> "my film"
fn title_of(url: &str) -> String {
    let path = Url::parse(url).map(|u| u.path().to_string()).unwrap_or_default();
    let dull = |s: &str| {
        ["master", "index", "playlist", "manifest", "list", "stream", "video", "main", "hls", "dash", "chunklist", "prog_index"].contains(&s.to_ascii_lowercase().as_str())
    };
    let parts = path.rsplit('/').map(|p| engine::name::file_name(None, &format!("http://x/{p}")));
    let mut parts = parts.map(|p| p.rsplit_once('.').map_or(p.clone(), |(stem, _)| stem.to_string())).filter(|p| !p.is_empty() && !dull(p) && p != "download");
    parts.next().map_or("Video".into(), |p| p.replace('_', " "))
}

/// What a page tells search engines and social networks about itself: its title and the address of its video.
fn own_words(html: &str) -> (String, Option<String>) {
    let mut tags = HashMap::new();
    for tag in html.split("<meta").skip(1).filter_map(|t| t.split('>').next()) {
        let value = |key: &str| {
            let rest = tag.split_once(&format!("{key}=")).map(|(_, r)| r)?;
            let sign = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            rest[1..].split(sign).next().map(plain)
        };
        if let (Some(key), Some(content)) = (value("property").or_else(|| value("name")), value("content")) {
            tags.entry(key.to_ascii_lowercase()).or_insert(content);
        }
    }
    let title = tags.get("og:title").cloned().or_else(|| Some(plain(html.split_once("<title")?.1.split_once('>')?.1.split_once('<')?.0))).unwrap_or_default();
    let video = |url: &str| [".mp4", ".webm", ".m4v", ".mov", ".m3u8", ".mpd"].iter().any(|e| url.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase().ends_with(e));
    let said = tags.get("og:video:type").is_some_and(|t| t.starts_with("video/"));
    let named = ["og:video:secure_url", "og:video:url", "og:video"].iter().filter_map(|k| tags.get(*k)).find(|u| said || video(u)).cloned();
    let data = || {
        let rest = html.split_once("\"contentUrl\"")?.1.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
        rest.split('"').next().map(|u| u.replace("\\/", "/").replace("\\u002F", "/")).filter(|u| video(u))
    };
    (title, named.or_else(data))
}

impl Core {
    /// Asks the servers what is behind these addresses, a few at a time. Each answer comes as `Event::LinkRead`.
    pub fn look_into(self: &Arc<Self>, urls: Vec<String>) -> Looking {
        let core = self.clone();
        Looking(self.handle.spawn(async move {
            let everywhere = Arc::new(Semaphore::new(AT_ONCE));
            let (mut servers, mut tasks) = (HashMap::<String, Arc<Semaphore>>::new(), JoinSet::new());
            for url in urls {
                let server = Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
                let server = servers.entry(server).or_insert_with(|| Arc::new(Semaphore::new(PER_SERVER))).clone();
                let (core, everywhere) = (core.clone(), everywhere.clone());
                tasks.spawn(async move {
                    // The place at the server comes first, so that a slow one does not hold up all the others.
                    let _place = (server.acquire_owned().await, everywhere.acquire_owned().await);
                    let answer = timeout(Duration::from_secs(60), core.behind(&url)).await.unwrap_or_else(|_| Err("The server does not answer.".into()));
                    core.emit(Event::LinkRead { url, answer });
                });
            }
            while tasks.join_next().await.is_some() {}
        }))
    }

    async fn behind(self: &Arc<Self>, url: &str) -> Result<Behind, String> {
        if url.starts_with(TITLES) {
            let (_, text) = self.engine.text(url, &Pass::default()).await.map_err(|e| e.to_string())?;
            let data: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            return data["title"].as_str().map(|t| Behind::Page(t.into())).ok_or_else(|| Trouble::Unreadable.to_string());
        }
        let mut pass = Pass::default();
        let (mut at, mut title) = (url.to_string(), String::new());
        loop {
            let film = |mime: &str, name: &str| mime.starts_with("video/") || mime.starts_with("audio/") || matches!(place::category(name), "Videos" | "Music");
            let peek = |mime: &str, name: &str| film(mime, name) || mime.starts_with("text/html") || mime.to_ascii_lowercase().contains("mpegurl");
            let about = self.engine.about(&at, &pass.list(&at), media::HEAD, peek).await;
            let about = match about {
                Ok(about) => about,
                // The page is there, only its video is not.
                Err(_) if !title.is_empty() => return Ok(Behind::Page(title)),
                Err(e) => return Err(e.to_string()),
            };
            if let Some(kind) = list_kind(&about.url, &about.mime, &about.head).or_else(|| list_kind(&at, &about.mime, &about.head)) {
                let seen = Seen { url: at.clone(), kind, ..Seen::default() };
                let page = Page { title: if title.is_empty() { title_of(url) } else { title }, url: url.into(), pass, ..Page::default() };
                return self.found_in(&seen, page).await.map(|f| Behind::Video(Arc::new(f)));
            }
            if about.mime.starts_with("text/html") {
                if !title.is_empty() {
                    return Ok(Behind::Page(title)); // the video of the page is a page again
                }
                let (name, video) = own_words(&String::from_utf8_lossy(&about.head));
                let name = if name.is_empty() { title_of(url) } else { name };
                let video = video.and_then(|v| Url::parse(&about.url).ok()?.join(&v).ok()).map(String::from).filter(|v| is_web(v));
                let Some(video) = video else { return Ok(Behind::Page(name)) };
                pass.headers.push(("Referer".into(), about.url.clone()));
                (at, title) = (video, name);
                continue;
            }
            let look = if film(&about.mime, &about.name) { self.film(&at, &pass, about.size, &about.head).await } else { media::Look::default() };
            let height = if look.height > 0 { format!("{}p", look.height) } else { String::new() };
            let detail = [height, codec_name(&look.codec).to_string()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · ");
            let name = if title.is_empty() { about.name } else { with_ending(&title, &about.name) };
            return Ok(Behind::File(File { headers: pass.list(&at), url: at, name, size: about.size, detail, duration: look.duration }));
        }
    }

    /// Height and length of a film, from its first bytes or from where they say that the description is.
    async fn film(&self, url: &str, pass: &Pass, size: Option<u64>, head: &[u8]) -> media::Look {
        match media::look(head) {
            Ok(look) => look,
            Err(Some((next, needed))) if size.is_some_and(|s| next < s) && needed <= crate::site::LONGEST_HEAD => {
                let more = timeout(Duration::from_secs(8), self.engine.look(url, pass, next, needed)).await;
                more.ok().and_then(Result::ok).and_then(|(.., data)| media::look(&data).ok()).unwrap_or_default()
            }
            Err(_) => media::Look::default(),
        }
    }

    async fn found_in(self: &Arc<Self>, seen: &Seen, page: Page) -> Result<Found, String> {
        let offer = self.open_list(seen, &page).await?;
        if offer.list.is_empty() {
            return Err(Trouble::Unreadable.to_string());
        }
        Ok(Found { title: page.title, page: page.url, duration: offer.seconds, qualities: offer.list, pass: page.pass })
    }

    /// A file whose server has already been asked.
    pub fn add_link(self: &Arc<Self>, file: &File, name: &str, folder: PathBuf, when: When) -> Result<i64, String> {
        let source = Source::File { url: file.url.clone(), headers: file.headers.clone(), resume: None };
        let id = self.add(source, with_ending(name, &file.name), Some(folder), file.size)?;
        self.decide(id, when);
        Ok(id)
    }

    /// The download of this address (or of this YouTube video) that is in the list already. One whose file is gone does not count.
    pub fn known(&self, url: &str) -> Option<i64> {
        let same = |item: &&Item| match &item.source {
            Source::File { url: own, .. } => own == url,
            Source::Video { id, .. } => id == url,
            Source::Stream(stream) => stream.page == url,
        };
        let state = self.state();
        state.items.values().filter(same).filter(|i| i.phase != Phase::Asking && (i.phase != Phase::Done || i.path().exists())).map(|i| i.id).next_back()
    }
}

/// A name that somebody wrote, with the ending that the file really has.
fn with_ending(name: &str, real: &str) -> String {
    let ending = real.rsplit_once('.').map(|(stem, e)| if stem.ends_with(".tar") { format!(".tar.{e}") } else { format!(".{e}") }).unwrap_or_default();
    if name.trim().is_empty() {
        return real.into();
    }
    if name.to_lowercase().ends_with(&ending.to_lowercase()) { clean_name(name) } else { clean_name(&format!("{}{ending}", name.trim().trim_end_matches('.'))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(text: &str, table: bool) -> Vec<(String, String)> {
        read(text, table).links.into_iter().map(|l| (l.url, l.name)).collect()
    }

    fn all(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn links_are_found_in_every_kind_of_text() {
        let text = "My list (made in 2026):\n1. https://a.org/one.zip, https://a.org/two.zip,https://a.org/three.zip\n- see <https://a.org/wiki/Film_(1999)>.\n\
            www.youtube.com/watch?v=rz1B4B2yBZY\nyoutu.be/rz1B4B2yBZY?t=3\nreadme.md and me@a.org\nftp://a.org/old.zip\nHTTPS://A.org/x y";
        let want = [
            "https://a.org/one.zip",
            "https://a.org/two.zip",
            "https://a.org/three.zip",
            "https://a.org/wiki/Film_(1999)",
            "https://www.youtube.com/watch?v=rz1B4B2yBZY",
            "https://youtu.be/rz1B4B2yBZY?t=3",
            "HTTPS://A.org/x",
        ];
        assert_eq!(urls(text, false).into_iter().map(|u| u.0).collect::<Vec<_>>(), want);
        assert_eq!(read(text, false).other, 1);
    }

    #[test]
    fn markdown_html_and_m3u_give_names() {
        let text = "| [Big *Buck*](https://a.org/b.mp4) | ![x](https://a.org/i.png)\n<DT><A HREF=\"https://a.org/?a=1&amp;b=2\" ADD_DATE=\"1\">Tom &amp; Jerry</A>\n#EXTINF:12,A song, live\nhttps://a.org/s.mp3\n[https://a.org/c](https://a.org/c)";
        let want = [
            ("https://a.org/b.mp4", "Big Buck"),
            ("https://a.org/i.png", "x"),
            ("https://a.org/?a=1&b=2", "Tom & Jerry"),
            ("https://a.org/s.mp3", "A song, live"),
            ("https://a.org/c", ""),
            ("https://a.org/c", ""),
        ];
        assert_eq!(urls(text, false), all(&want));
        assert_eq!(read(text, false).links.iter().map(|l| l.named).collect::<Vec<_>>(), [true, true, false, true, false, false]);
        assert!(!read("[Download](https://a.org/b.zip)", false).links[0].named);
    }

    #[test]
    fn tables_give_names_to_files() {
        let comma = "Nr,Title,Link\n1,\"Lecture 1, start\",https://a.org/a8f3.mp4\n2,Second,\"https://a.org/b,c.mp4\"\n3,,https://a.org/d.mp4\n";
        assert_eq!(urls(comma, true), all(&[("https://a.org/a8f3.mp4", "Lecture 1, start"), ("https://a.org/b,c.mp4", "Second"), ("https://a.org/d.mp4", "")]));
        assert_eq!(read(comma, true).links.iter().map(|l| l.named).collect::<Vec<_>>(), [true, true, false]);
        let excel = "sep=;\r\nhttps://a.org/1.zip;https://a.org/2.zip;yes\r\n;youtu.be/rz1B4B2yBZY;\r\n";
        assert_eq!(urls(excel, true), all(&[("https://a.org/1.zip", ""), ("https://a.org/2.zip", ""), ("https://youtu.be/rz1B4B2yBZY", "")]));
        assert_eq!(urls("file_name\turl\nÜbung\thttps://a.org/1.zip", true), all(&[("https://a.org/1.zip", "Übung")]));
    }

    #[test]
    fn old_encodings_can_be_read() {
        let text = "Übung – 1;https://a.org";
        let wide = |f: fn(u16) -> [u8; 2]| text.encode_utf16().flat_map(f).collect::<Vec<u8>>();
        assert_eq!(decode(&[&[0xff, 0xfe], &wide(u16::to_le_bytes)[..]].concat()).unwrap(), text);
        assert_eq!(decode(&[&[0xfe, 0xff], &wide(u16::to_be_bytes)[..]].concat()).unwrap(), text);
        assert_eq!(decode(&[b"\xef\xbb\xbf", text.as_bytes()].concat()).unwrap(), text);
        assert_eq!(decode(b"\xdcbung \x96 1;https://a.org").unwrap(), text);
        assert_eq!(decode(b"PK\x03\x04\x00\x00"), None);
    }

    #[test]
    fn names_get_the_real_ending() {
        for (name, real, want) in [
            ("Lecture 1", "a8f3.mp4", "Lecture 1.mp4"),
            ("Lecture.MP4", "x.mp4", "Lecture.MP4"),
            ("Vol. 2", "x.tar.gz", "Vol. 2.tar.gz"),
            ("AC/DC: Live", "x.flac", "AC-DC - Live.flac"),
            ("", "x.zip", "x.zip"),
            ("Notes", "download", "Notes"),
        ] {
            assert_eq!(with_ending(name, real), want);
        }
        assert_eq!(title_of("https://a.org/films/my_film/master.m3u8?x=1"), "my film");
        assert_eq!(title_of("https://a.org/"), "Video");
    }

    #[test]
    fn pages_tell_their_video() {
        let og = r#"<html><head><title>Site</title><meta property="og:title" content="A &quot;film&quot;"/><meta content='https://a.org/v.mp4?x=1&amp;y=2' property='og:video'>"#;
        assert_eq!(own_words(og), ("A \"film\"".into(), Some("https://a.org/v.mp4?x=1&y=2".into())));
        let embed = r#"<title>Player page</title><meta property="og:video:url" content="https://a.org/embed/1"><meta property="og:video:type" content="text/html">"#;
        assert_eq!(own_words(embed), ("Player page".into(), None));
        let data = r#"<title>T</title><script type="application/ld+json">{"@type":"VideoObject","contentUrl": "https:\/\/a.org\/x.m3u8"}</script>"#;
        assert_eq!(own_words(data).1.as_deref(), Some("https://a.org/x.m3u8"));
    }
}
