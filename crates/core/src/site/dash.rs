//! Reads the list of DASH (`.mpd`), an XML file that names all qualities and how to find their parts.
use super::{Trouble, hls::join};
use engine::{Part, Url};
use roxmltree::{Document, Node};

#[derive(Clone, Debug, PartialEq)]
pub enum Load {
    /// One ordinary file.
    Whole(String),
    Parts(Vec<Part>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Quality {
    pub id: String,
    pub sound: bool,
    /// Bits per second
    pub bitrate: u64,
    pub height: u32,
    pub fps: f64,
    pub codecs: String,
    pub load: Load,
}

/// `PT1H2M3.5S` in seconds
fn seconds(text: &str) -> Option<f64> {
    let (days, time) = text.strip_prefix('P')?.split_once('T').unwrap_or((text.strip_prefix('P')?, ""));
    let mut sum = days.strip_suffix('D').map_or(Some(0.0), |d| d.parse::<f64>().ok())? * 86400.0;
    let mut number = String::new();
    for c in time.chars() {
        match c {
            'H' | 'M' | 'S' => sum += std::mem::take(&mut number).parse::<f64>().ok()? * [3600.0, 60.0, 1.0]["HMS".find(c)?],
            _ => number.push(c),
        }
    }
    Some(sum)
}

fn child<'a>(node: Node<'a, 'a>, name: &str) -> Option<Node<'a, 'a>> {
    node.children().find(|c| c.tag_name().name() == name)
}

/// `$RepresentationID$`, `$Number%05d$`, `$Time$`, `$Bandwidth$`, `$$`
fn fill(pattern: &str, id: &str, bitrate: u64, number: u64, time: u64) -> String {
    let mut out = String::new();
    for (i, piece) in pattern.split('$').enumerate() {
        if i % 2 == 0 {
            out.push_str(piece);
            continue;
        }
        let (name, width) = piece.split_once('%').map_or((piece, 0), |(n, w)| (n, w.trim_end_matches('d').parse().unwrap_or(0)));
        match name {
            "RepresentationID" => out.push_str(id),
            "Number" => out.push_str(&format!("{number:0width$}")),
            "Time" => out.push_str(&format!("{time:0width$}")),
            "Bandwidth" => out.push_str(&format!("{bitrate:0width$}")),
            _ => out.push('$'),
        }
    }
    out
}

fn range(text: Option<&str>) -> Option<(u64, u64)> {
    let (from, to) = text?.split_once('-')?;
    let (from, to): (u64, u64) = (from.trim().parse().ok()?, to.trim().parse().ok()?);
    (to >= from).then(|| (from, to - from + 1))
}

/// Length of the video in seconds, and its qualities.
pub fn read(text: &str, address: &str) -> Result<(f64, Vec<Quality>), Trouble> {
    let document = Document::parse(text.trim_start_matches('\u{feff}').trim_start()).map_err(|_| Trouble::Unreadable)?;
    let mpd = document.root_element();
    if mpd.tag_name().name() != "MPD" {
        return Err(Trouble::Unreadable);
    }
    if mpd.attribute("type") == Some("dynamic") {
        return Err(Trouble::Live);
    }
    let step = |base: Url, node: Node| match child(node, "BaseURL").and_then(|b| b.text()) {
        Some(more) => join(&base, more).and_then(|u| Url::parse(&u).map_err(|_| Trouble::Unreadable)),
        None => Ok(base),
    };
    let base = step(Url::parse(address).map_err(|_| Trouble::Unreadable)?, mpd)?;
    let periods: Vec<Node> = mpd.children().filter(|c| c.tag_name().name() == "Period").collect();
    let [period] = periods[..] else { return Err(if periods.is_empty() { Trouble::Unreadable } else { Trouble::Pieced }) };
    let total = period.attribute("duration").or(mpd.attribute("mediaPresentationDuration")).and_then(seconds).unwrap_or(0.0);
    let base = step(base, period)?;
    let (mut found, mut protected) = (Vec::new(), false);
    for set in period.children().filter(|c| c.tag_name().name() == "AdaptationSet") {
        let base = step(base.clone(), set)?;
        for item in set.children().filter(|c| c.tag_name().name() == "Representation") {
            let get = |key: &str| item.attribute(key).or(set.attribute(key));
            let codecs = get("codecs").unwrap_or("").to_string();
            let kind = get("mimeType").or(set.attribute("contentType")).unwrap_or("").to_string();
            let sound = kind.starts_with("audio");
            // Subtitles and the small pictures of the time line are something else.
            let preview =
                [set, item].iter().any(|n| n.children().any(|c| c.tag_name().name() == "EssentialProperty" && c.attribute("schemeIdUri").is_some_and(|s| s.contains("trickmode"))));
            if !(sound || kind.starts_with("video")) || preview {
                continue;
            }
            if [set, item].iter().any(|n| child(*n, "ContentProtection").is_some()) {
                protected = true;
                continue;
            }
            let (id, bitrate) = (item.attribute("id").unwrap_or("").to_string(), get("bandwidth").and_then(|b| b.parse().ok()).unwrap_or(0));
            let base = step(base.clone(), item)?;
            let load = parts(&[item, set, period], &base, &id, bitrate, total)?;
            let fps = get("frameRate").and_then(|f| match f.split_once('/') {
                Some((a, b)) => Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?),
                None => f.parse().ok(),
            });
            found.push(Quality { id, sound, bitrate, height: get("height").and_then(|h| h.parse().ok()).unwrap_or(0), fps: fps.unwrap_or(0.0), codecs, load });
        }
    }
    match found.is_empty() {
        true if protected => Err(Trouble::Protected),
        true => Err(Trouble::Unreadable),
        // Only the sound or only the picture would be left: that is a protected video too.
        false if protected && (found.iter().all(|q| q.sound) || found.iter().all(|q| !q.sound)) => Err(Trouble::Protected),
        false => Ok((total, found)),
    }
}

/// `places`: the quality itself, its group and the whole. What stands further inside counts more.
fn parts(places: &[Node; 3], base: &Url, id: &str, bitrate: u64, total: f64) -> Result<Load, Trouble> {
    let of = |name: &str| -> Vec<Node> { places.iter().filter_map(|p| child(*p, name)).collect() };
    let part = |url: String, range, seconds| Part { url, range, key: None, seconds };
    let templates = of("SegmentTemplate");
    if !templates.is_empty() {
        let get = |key: &str| templates.iter().find_map(|t| t.attribute(key));
        let number = |key: &str| get(key).and_then(|v| v.parse::<u64>().ok());
        let (scale, first) = (number("timescale").unwrap_or(1).max(1), number("startNumber").unwrap_or(1));
        let media = get("media").ok_or(Trouble::Unreadable)?;
        let mut list = Vec::new();
        if let Some(start) = get("initialization") {
            list.push(part(join(base, &fill(start, id, bitrate, first, 0))?, None, 0.0));
        }
        let mut add = |number: u64, time: u64, length: u64| -> Result<(), Trouble> {
            list.push(part(join(base, &fill(media, id, bitrate, number, time))?, None, length as f64 / scale as f64));
            if list.len() > 200_000 { Err(Trouble::Unreadable) } else { Ok(()) }
        };
        if let Some(line) = templates.iter().find_map(|t| child(*t, "SegmentTimeline")) {
            let end = (total * scale as f64) as u64 + number("presentationTimeOffset").unwrap_or(0);
            let steps: Vec<Node> = line.children().filter(|c| c.tag_name().name() == "S").collect();
            let (mut time, mut at) = (0u64, first);
            for (i, step) in steps.iter().enumerate() {
                let value = |key: &str| step.attribute(key).and_then(|v| v.parse::<i64>().ok());
                time = value("t").map_or(time, |t| t.max(0) as u64);
                let length = value("d").filter(|d| *d > 0).ok_or(Trouble::Unreadable)? as u64;
                let times = match value("r").unwrap_or(0) {
                    // As often as fits before the next step or the end.
                    r if r < 0 => steps.get(i + 1).and_then(|s| s.attribute("t")?.parse().ok()).unwrap_or(end).saturating_sub(time).div_ceil(length),
                    r => r as u64 + 1,
                };
                for _ in 0..times {
                    add(at, time, length)?;
                    (time, at) = (time + length, at + 1);
                }
            }
        } else {
            let length = number("duration").filter(|d| *d > 0).ok_or(Trouble::Unreadable)?;
            // A rest of less than a thousandth is only rounding.
            let count = (total * scale as f64 / length as f64 - 0.001).ceil().max(0.0) as u64;
            for i in 0..count {
                add(first + i, i * length, length)?;
            }
        }
        return if list.len() > 1 { Ok(Load::Parts(list)) } else { Err(Trouble::Unreadable) };
    }
    if let Some(list) = of("SegmentList").first() {
        let scale = list.attribute("timescale").and_then(|v| v.parse::<f64>().ok()).unwrap_or(1.0).max(1.0);
        let length = list.attribute("duration").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) / scale;
        let mut out = Vec::new();
        if let Some(start) = child(*list, "Initialization") {
            out.push(part(start.attribute("sourceURL").map_or(Ok(base.to_string()), |u| join(base, u))?, range(start.attribute("range")), 0.0));
        }
        for piece in list.children().filter(|c| c.tag_name().name() == "SegmentURL") {
            out.push(part(piece.attribute("media").map_or(Ok(base.to_string()), |u| join(base, u))?, range(piece.attribute("mediaRange")), length));
        }
        return if out.len() > 1 { Ok(Load::Parts(out)) } else { Err(Trouble::Unreadable) };
    }
    // Everything in one file, of which players fetch sections.
    Ok(Load::Whole(base.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: &str = "https://cdn.example/v/manifest.mpd?x=1";

    fn mpd(inside: &str) -> String {
        format!("<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" mediaPresentationDuration=\"PT0H0M10.5S\"><Period>{inside}</Period></MPD>")
    }

    fn list(q: &Quality) -> Vec<(String, f64)> {
        let Load::Parts(parts) = &q.load else { panic!("{q:?}") };
        parts.iter().map(|p| (p.url.trim_start_matches("https://cdn.example/v/").to_string(), p.seconds)).collect()
    }

    #[test]
    fn numbered_parts() {
        let text = mpd(
            "<AdaptationSet mimeType=\"video/mp4\" frameRate=\"30000/1001\"><SegmentTemplate timescale=\"1000\" duration=\"4000\" startNumber=\"0\" initialization=\"$RepresentationID$/i.mp4\" media=\"$RepresentationID$/$Number%03d$.m4s\"/>\
            <Representation id=\"hd\" bandwidth=\"2000000\" height=\"720\" codecs=\"avc1.64001f\"/><Representation id=\"sd\" bandwidth=\"500000\" height=\"360\"/></AdaptationSet>\
            <AdaptationSet contentType=\"audio\"><Representation id=\"a\" bandwidth=\"128000\" mimeType=\"audio/mp4\"><BaseURL>sound.mp4</BaseURL><SegmentBase indexRange=\"0-99\"/></Representation></AdaptationSet>\
            <AdaptationSet contentType=\"text\"><Representation id=\"t\" bandwidth=\"1\"><BaseURL>t.vtt</BaseURL></Representation></AdaptationSet>",
        );
        let (total, found) = read(&text, AT).unwrap();
        assert_eq!((total, found.len()), (10.5, 3));
        assert_eq!(list(&found[0]), [("hd/i.mp4".into(), 0.0), ("hd/000.m4s".into(), 4.0), ("hd/001.m4s".into(), 4.0), ("hd/002.m4s".into(), 4.0)]);
        assert!((found[0].fps - 29.97).abs() < 0.01 && !found[0].sound && found[2].sound);
        assert_eq!(found[2].load, Load::Whole("https://cdn.example/v/sound.mp4".into()));
    }

    #[test]
    fn parts_named_by_their_time() {
        let text = mpd(
            "<BaseURL>deep/</BaseURL><AdaptationSet mimeType=\"video/webm\"><Representation id=\"1\" bandwidth=\"9\" height=\"480\"><SegmentTemplate timescale=\"10\" media=\"$Time$-$Bandwidth$.webm\" initialization=\"i\">\
            <SegmentTimeline><S t=\"0\" d=\"20\" r=\"1\"/><S d=\"25\"/><S d=\"20\" r=\"-1\"/></SegmentTimeline></SegmentTemplate></Representation></AdaptationSet>",
        );
        let (_, found) = read(&text, AT).unwrap();
        assert_eq!(
            list(&found[0]).iter().map(|p| p.0.as_str()).collect::<Vec<_>>(),
            ["deep/i", "deep/0-9.webm", "deep/20-9.webm", "deep/40-9.webm", "deep/65-9.webm", "deep/85-9.webm"]
        );
    }

    #[test]
    fn protected_live_and_pieced_videos_are_named() {
        let set =
            |more: &str| format!("<AdaptationSet mimeType=\"video/mp4\">{more}<Representation id=\"1\" bandwidth=\"9\"><BaseURL>a.mp4</BaseURL></Representation></AdaptationSet>");
        let lock = "<ContentProtection schemeIdUri=\"urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed\"/>";
        assert_eq!(read(&mpd(&set(lock)), AT), Err(Trouble::Protected));
        let open_sound = "<AdaptationSet mimeType=\"audio/mp4\"><Representation id=\"2\" bandwidth=\"9\"><BaseURL>s.mp4</BaseURL></Representation></AdaptationSet>";
        assert_eq!(read(&mpd(&(set(lock) + open_sound)), AT), Err(Trouble::Protected), "sound alone is not the video");
        assert_eq!(read(&mpd(&set("")).replace("static", "dynamic"), AT), Err(Trouble::Live));
        assert_eq!(read(&mpd(&format!("{}</Period><Period>{}", set(""), set(""))), AT), Err(Trouble::Pieced));
        assert_eq!(read("not xml", AT), Err(Trouble::Unreadable));
        assert!(read(&mpd(&set("").replace("a.mp4", "file:///etc/passwd")), AT).is_err());
    }
}
