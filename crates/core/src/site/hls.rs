//! Reads the lists of HLS (`.m3u8`): one names the qualities, and one per quality names its parts.
use super::Trouble;
use engine::{Key, Part, Url};
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Variant {
    pub url: String,
    /// Bits per second
    pub bitrate: u64,
    pub height: u32,
    pub fps: f64,
    pub codecs: String,
    /// List of the sound, if it is not in the same parts as the picture.
    pub sound: Option<String>,
}

impl Variant {
    pub fn only_sound(&self) -> bool {
        self.height == 0
            && !self.codecs.is_empty()
            && self.codecs.split(',').all(|c| ["mp4a", "ac-3", "ec-3", "opus", "flac"].iter().any(|s| c.trim().to_ascii_lowercase().starts_with(s)))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Media {
    pub parts: Vec<Part>,
    pub seconds: f64,
    pub live: bool,
    /// The clock inside the parts jumps, for example after an advert.
    pub jumps: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum List {
    Qualities(Vec<Variant>),
    Parts(Media),
}

/// `A=1,B="x,y"` -> A: 1, B: x,y
fn attributes(text: &str) -> HashMap<String, String> {
    let (mut found, mut rest) = (HashMap::new(), text);
    while let Some((name, after)) = rest.split_once('=') {
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => {
                let (value, next) = quoted.split_once('"').unwrap_or((quoted, ""));
                (value, next.trim_start().strip_prefix(',').unwrap_or(""))
            }
            None => after.split_once(',').unwrap_or((after, "")),
        };
        found.insert(name.trim().to_ascii_uppercase(), value.trim().to_string());
        rest = next;
    }
    found
}

/// Only addresses on the web: a list may never point into this computer.
pub fn join(base: &Url, address: &str) -> Result<String, Trouble> {
    let url = base.join(address.trim()).map_err(|_| Trouble::Unreadable)?;
    if matches!(url.scheme(), "http" | "https") { Ok(url.into()) } else { Err(Trouble::Unreadable) }
}

/// `length@start`; without a start it goes on where the last one ended.
fn range(text: &str, next: u64) -> Option<(u64, u64)> {
    let (length, start) = text.split_once('@').map_or((text, None), |(l, s)| (l, Some(s)));
    let (length, start) = (length.trim().parse().ok()?, start.map_or(Some(next), |s| s.trim().parse().ok())?);
    (length > 0).then_some((start, length))
}

fn iv(text: &str) -> Option<[u8; 16]> {
    let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"))?;
    Some(u128::from_str_radix(hex, 16).ok()?.to_be_bytes())
}

/// Everything except the open key of ordinary HLS is a copy protection.
fn protected(key: &HashMap<String, String>) -> bool {
    let method = key.get("METHOD").map_or("", String::as_str);
    let format = key.get("KEYFORMAT").map_or("identity", String::as_str);
    method != "NONE" && (method != "AES-128" || format != "identity")
}

pub fn read(text: &str, address: &str) -> Result<List, Trouble> {
    let base = Url::parse(address).map_err(|_| Trouble::Unreadable)?;
    let text = text.trim_start_matches('\u{feff}').trim_start();
    if !text.starts_with("#EXTM3U") {
        return Err(Trouble::Unreadable);
    }
    if text.contains("#EXT-X-STREAM-INF") { qualities(text, &base).map(List::Qualities) } else { parts(text, &base).map(List::Parts) }
}

fn qualities(text: &str, base: &Url) -> Result<Vec<Variant>, Trouble> {
    let mut sounds: HashMap<String, Vec<HashMap<String, String>>> = HashMap::new();
    let (mut found, mut waiting) = (Vec::new(), None);
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(rest) = line.strip_prefix("#EXT-X-SESSION-KEY:") {
            if protected(&attributes(rest)) {
                return Err(Trouble::Protected);
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
            let media = attributes(rest);
            if media.get("TYPE").is_some_and(|t| t == "AUDIO") {
                sounds.entry(media.get("GROUP-ID").cloned().unwrap_or_default()).or_default().push(media);
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            waiting = Some(attributes(rest));
        } else if !line.starts_with('#')
            && let Some(info) = waiting.take()
        {
            found.push((info, join(base, line)?));
        }
    }
    let mut variants = Vec::new();
    for (info, url) in found {
        let get = |key: &str| info.get(key).map_or("", String::as_str);
        // The one that players take: marked as default, else as suitable, else the first.
        let group = sounds.get(get("AUDIO")).map_or(&[][..], Vec::as_slice);
        let yes = |key: &'static str| move |m: &&HashMap<String, String>| m.get(key).is_some_and(|v| v == "YES");
        let sound = group.iter().find(yes("DEFAULT")).or_else(|| group.iter().find(yes("AUTOSELECT"))).or_else(|| group.first());
        variants.push(Variant {
            bitrate: get("AVERAGE-BANDWIDTH").parse().or_else(|_| get("BANDWIDTH").parse()).unwrap_or(0),
            height: get("RESOLUTION").split_once(['x', 'X']).and_then(|(_, h)| h.parse().ok()).unwrap_or(0),
            fps: get("FRAME-RATE").parse().unwrap_or(0.0),
            codecs: get("CODECS").to_string(),
            // Without an address the sound is inside the picture's parts.
            sound: sound.and_then(|s| s.get("URI")).map(|u| join(base, u)).transpose()?.filter(|s| *s != url),
            url,
        });
    }
    if variants.is_empty() { Err(Trouble::Unreadable) } else { Ok(variants) }
}

fn parts(text: &str, base: &Url) -> Result<Media, Trouble> {
    let mut media = Media { live: true, ..Media::default() };
    let (mut number, mut seconds, mut section, mut left_out) = (0u128, 0.0, None, false);
    let mut key: Option<(String, Option<[u8; 16]>)> = None;
    let (mut start, mut ends): (Option<Part>, HashMap<String, u64>) = (None, HashMap::new());
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            seconds = rest.split(',').next().and_then(|s| s.trim().parse().ok()).unwrap_or(0.0);
        } else if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            section = Some(rest.to_string());
        } else if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            let attributes = attributes(rest);
            if protected(&attributes) {
                return Err(Trouble::Protected);
            }
            key = match (attributes.get("METHOD").map(String::as_str), attributes.get("URI")) {
                (Some("AES-128"), Some(uri)) => Some((join(base, uri)?, attributes.get("IV").and_then(|i| iv(i)))),
                (Some("NONE"), _) => None,
                _ => return Err(Trouble::Unreadable),
            };
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            let map = attributes(rest);
            let url = join(base, map.get("URI").ok_or(Trouble::Unreadable)?)?;
            let key = key.as_ref().map(|(url, iv)| Key { url: url.clone(), iv: iv.unwrap_or_default() });
            let part = Part { url, range: map.get("BYTERANGE").and_then(|r| range(r, 0)), key, seconds: 0.0 };
            // The head of the file. Written again only when it is another one.
            if start.as_ref() != Some(&part) {
                media.parts.push(part.clone());
                start = Some(part);
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            number = rest.trim().parse().unwrap_or(0);
        } else if line == "#EXT-X-ENDLIST" || line.starts_with("#EXT-X-PLAYLIST-TYPE:VOD") {
            media.live = false;
        } else if line == "#EXT-X-DISCONTINUITY" {
            media.jumps = !media.parts.is_empty();
        } else if line == "#EXT-X-GAP" {
            left_out = true;
        } else if !line.starts_with('#') {
            let url = join(base, line)?;
            let range = match section.take() {
                Some(text) => Some(range(&text, ends.get(&url).copied().unwrap_or(0)).ok_or(Trouble::Unreadable)?),
                None => None,
            };
            if let Some((from, length)) = range {
                ends.insert(url.clone(), from + length);
            }
            // Without a start value it is the number of the part.
            let key = key.as_ref().map(|(url, iv)| Key { url: url.clone(), iv: iv.unwrap_or(number.to_be_bytes()) });
            media.seconds += seconds;
            if !std::mem::take(&mut left_out) {
                media.parts.push(Part { url, range, key, seconds });
            }
            number += 1;
            seconds = 0.0;
        }
    }
    if media.parts.is_empty() { Err(Trouble::Unreadable) } else { Ok(media) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: &str = "https://cdn.example/films/a/list.m3u8?key=1";

    fn media(text: &str) -> Media {
        match read(text, AT).unwrap() {
            List::Parts(media) => media,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn qualities_with_their_sound() {
        let text = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"Deutsch, Stereo\",URI=\"de.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"English\",DEFAULT=YES,URI=\"/sound/en.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"inside\",NAME=\"English\",DEFAULT=YES\n\
            #EXT-X-STREAM-INF:BANDWIDTH=6000000,AVERAGE-BANDWIDTH=5000000,RESOLUTION=1920x1080,FRAME-RATE=59.940,CODECS=\"avc1.640028,mp4a.40.2\",AUDIO=\"aac\"\n\
            1080/list.m3u8\n\n\
            #EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=640x360,AUDIO=\"inside\"\r\n\
            https://other.example/360.m3u8\r\n\
            #EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1,URI=\"i.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.5\"\n\
            sound.m3u8\n";
        let List::Qualities(v) = read(text, AT).unwrap() else { panic!() };
        assert_eq!(v.iter().map(|v| (v.height, v.bitrate, v.only_sound())).collect::<Vec<_>>(), [(1080, 5_000_000, false), (360, 900_000, false), (0, 64_000, true)]);
        assert_eq!(v[0].url, "https://cdn.example/films/a/1080/list.m3u8");
        assert_eq!(v[0].sound.as_deref(), Some("https://cdn.example/sound/en.m3u8"));
        assert_eq!((v[1].url.as_str(), &v[1].sound), ("https://other.example/360.m3u8", &None));
        assert!((v[0].fps - 59.94).abs() < 0.01);
    }

    #[test]
    fn parts_with_heads_sections_and_gaps() {
        let m = media(
            "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MAP:URI=\"all.mp4\",BYTERANGE=\"700@0\"\n#EXTINF:6.0,\n#EXT-X-BYTERANGE:1000@700\nall.mp4\n#EXTINF:5.5,title, with comma\n#EXT-X-BYTERANGE:900\nall.mp4\n#EXTINF:6,\n#EXT-X-GAP\nlost.mp4\n#EXT-X-ENDLIST",
        );
        assert_eq!(m.parts.iter().map(|p| p.range).collect::<Vec<_>>(), [Some((0, 700)), Some((700, 1000)), Some((1700, 900))]);
        assert_eq!((m.seconds, m.live, m.jumps), (17.5, false, false));
        assert!(media("#EXTM3U\n#EXTINF:4,\na.ts\n").live);
        assert!(media("#EXTM3U\n#EXTINF:4,\na.ts\n#EXT-X-DISCONTINUITY\n#EXTINF:4,\nb.ts\n#EXT-X-ENDLIST").jumps);
    }

    #[test]
    fn open_keys_are_read_and_copy_protection_is_not_touched() {
        let m = media(
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-KEY:METHOD=AES-128,URI=\"k.bin\"\n#EXTINF:4,\na.ts\n#EXTINF:4,\nb.ts\n#EXT-X-KEY:METHOD=AES-128,URI=\"k2.bin\",IV=0x000000000000000000000000000000ff\n#EXTINF:4,\nc.ts\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:4,\nd.ts\n",
        );
        let last = |i: usize| m.parts[i].key.as_ref().map(|k| (k.url.rsplit('/').next().unwrap().to_string(), k.iv[15]));
        assert_eq!([last(0), last(1), last(2), last(3)], [Some(("k.bin".into(), 7)), Some(("k.bin".into(), 8)), Some(("k2.bin".into(), 255)), None]);
        for key in [
            "METHOD=SAMPLE-AES,URI=\"skd://1\",KEYFORMAT=\"com.apple.streamingkeydelivery\"",
            "METHOD=SAMPLE-AES-CTR,URI=\"data:text/plain;base64,AA\",KEYFORMAT=\"urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed\"",
            "METHOD=AES-128,URI=\"k\",KEYFORMAT=\"com.microsoft.playready\"",
        ] {
            // Also when an open key stands beside it.
            let text = format!("#EXTM3U\n#EXT-X-KEY:{key}\n#EXT-X-KEY:METHOD=AES-128,URI=\"k.bin\"\n#EXTINF:4,\na.ts\n#EXT-X-ENDLIST");
            assert_eq!(read(&text, AT), Err(Trouble::Protected), "{key}");
        }
    }

    #[test]
    fn nonsense_and_local_files_are_refused() {
        for text in ["", "<html>", "#EXTM3U\n", "#EXTM3U\n#EXTINF:4,\nfile:///etc/passwd\n#EXT-X-ENDLIST"] {
            assert_eq!(read(text, AT), Err(Trouble::Unreadable), "{text}");
        }
    }
}
