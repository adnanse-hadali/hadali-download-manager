//! Turns YouTube's long list of formats into the short list a person wants to choose from.
use crate::protocol::{Codec, Format, Video};

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub height: u32,
    /// "2160p60"
    pub label: String,
    /// "VP9 · 25.0 Mbit/s"
    pub detail: String,
    /// Picture and sound together, as stated by YouTube.
    pub bytes: u64,
    /// Some videos have two versions with the same name, and only YouTube's player decides which one it takes. This is the smaller one.
    pub least: u64,
}

impl Choice {
    /// The size, if it is certain.
    pub fn sure(&self) -> Option<u64> {
        (self.bytes > 0 && self.least * 10 >= self.bytes * 9).then_some(self.bytes)
    }
}

fn kind(mime: &str) -> &'static str {
    [("av01", "AV1"), ("vp9", "VP9"), ("vp09", "VP9"), ("avc1", "H.264"), ("opus", "Opus"), ("mp4a", "AAC")].iter().find(|(k, _)| mime.contains(k)).map_or("", |(_, n)| n)
}

pub fn rate(bits: u64) -> String {
    if bits >= 1_000_000 { format!("{:.1} Mbit/s", bits as f64 / 1e6) } else { format!("{} kbit/s", bits / 1000) }
}

/// The original sound in its best quality.
pub fn sound(video: &Video, codec: Codec) -> Option<&Format> {
    let wanted = if codec == Codec::Best { "Opus" } else { "AAC" };
    video.formats.iter().filter(|f| f.mime.starts_with("audio/") && !f.drc).max_by_key(|f| (kind(&f.mime) == wanted, f.bitrate))
}

pub fn sound_text(video: &Video, codec: Codec) -> String {
    sound(video, codec).map_or(String::new(), |f| format!("Sound: {} · {}", kind(&f.mime), rate(f.bitrate)))
}

/// Best first. HDR has no entry of its own: YouTube sends it by itself when the screen can show it.
pub fn choices(video: &Video, codec: Codec) -> Vec<Choice> {
    let extra = sound(video, codec).map_or(0, |f| f.bytes);
    let mut heights: Vec<u32> = video.formats.iter().map(|f| f.height).filter(|h| *h > 0).collect();
    heights.sort_unstable();
    heights.dedup();
    let usual = |f: &&Format| {
        // What players pick: AV1 up to 1080p, VP9 above.
        match (kind(&f.mime), f.height) {
            ("AV1", ..=1080) => 3,
            ("VP9", _) => 2,
            ("AV1", _) => 1,
            _ => 0,
        }
    };
    let one = |height: u32| {
        let fits = video.formats.iter().filter(|f| f.height == height && !f.label.contains("HDR") && (codec == Codec::Best || kind(&f.mime) == "H.264"));
        let f = fits.clone().max_by_key(|f| (usual(f), f.bitrate))?;
        let least = fits.filter(|o| usual(o) == usual(&f)).map(|o| o.bytes).min().unwrap_or(f.bytes);
        Some(Choice { height, label: f.label.clone(), detail: format!("{} · {}", kind(&f.mime), rate(f.bitrate)), bytes: f.bytes + extra, least: least + extra })
    };
    heights.into_iter().rev().filter_map(one).collect()
}

/// Position of the wanted height in the list: the same, else the next lower one, else the lowest. 0 means the best.
pub fn nearest(choices: &[Choice], height: u32) -> usize {
    if height == 0 { 0 } else { choices.iter().position(|c| c.height <= height).unwrap_or(choices.len().saturating_sub(1)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video() -> Video {
        let f = |label: &str, height, mime: &str, bitrate, bytes, drc| Format { label: label.into(), height, mime: mime.into(), bitrate, bytes, drc, ..Format::default() };
        Video {
            formats: vec![
                f("2160p60", 2160, "video/webm; codecs=\"vp9\"", 25_000_000, 1000, false),
                f("2160p60 HDR", 2160, "video/webm; codecs=\"vp9.2\"", 29_000_000, 2000, false),
                f("1080p60", 1080, "video/mp4; codecs=\"avc1.64002a\"", 5_000_000, 300, false),
                f("1080p60", 1080, "video/webm; codecs=\"vp9\"", 4_000_000, 250, false),
                f("1080p60", 1080, "video/mp4; codecs=\"av01.0\"", 3_000_000, 200, false),
                f("1080p60", 1080, "video/mp4; codecs=\"av01.0\"", 1_000_000, 100, false),
                f("", 0, "audio/webm; codecs=\"opus\"", 900_000, 99, true),
                f("", 0, "audio/webm; codecs=\"opus\"", 130_000, 10, false),
                f("", 0, "audio/mp4; codecs=\"mp4a.40.2\"", 129_000, 20, false),
            ],
            ..Video::default()
        }
    }

    #[test]
    fn lists_are_short_and_honest() {
        let best = choices(&video(), Codec::Best);
        assert_eq!(
            best.iter().map(|c| (c.label.as_str(), c.detail.as_str(), c.bytes)).collect::<Vec<_>>(),
            [("2160p60", "VP9 · 25.0 Mbit/s", 1010), ("1080p60", "AV1 · 3.0 Mbit/s", 210)]
        );
        assert_eq!(best.iter().map(|c| (c.least, c.sure())).collect::<Vec<_>>(), [(1010, Some(1010)), (110, None)], "two versions called 1080p60");
        let mp4 = choices(&video(), Codec::Mp4);
        assert_eq!(mp4.iter().map(|c| (c.label.as_str(), c.detail.as_str(), c.bytes)).collect::<Vec<_>>(), [("1080p60", "H.264 · 5.0 Mbit/s", 320)]);
        assert_eq!(sound_text(&video(), Codec::Best), "Sound: Opus · 130 kbit/s");
    }

    #[test]
    fn a_missing_quality_falls_to_the_next_lower() {
        let list = choices(&video(), Codec::Best);
        assert_eq!([0, 2160, 1440, 1080, 720].map(|h| nearest(&list, h)), [0, 0, 1, 1, 1]);
        assert_eq!(nearest(&[], 720), 0);
    }
}
