//! Real small files made with ffmpeg (tests/data/make.sh), cut up the way a web player does it.
use media::{Problem, Recording};
use std::path::PathBuf;

fn data(name: &str) -> Vec<u8> {
    let mut file = std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name)).unwrap();
    // ffmpeg leaves the length out of fragmented MP4 files; video sites state it.
    if name.ends_with(".mp4") {
        let at = file.windows(4).position(|w| w == b"mvhd").unwrap() + 4;
        let scale = u32::from_be_bytes(file[at + 12..at + 16].try_into().unwrap());
        let seconds = if name.contains("-ad") { 3 } else { LENGTH as u32 };
        file[at + 16..at + 20].copy_from_slice(&(scale * seconds).to_be_bytes());
    }
    file
}

fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("media-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Start data and pieces of a file, found by a plain search so that the test does not rely on the code it tests.
fn split(file: &[u8], mark: &[u8], before: usize) -> (Vec<u8>, Vec<Vec<u8>>) {
    let at: Vec<usize> = file.windows(mark.len()).enumerate().filter(|(_, w)| *w == mark).map(|(i, _)| i - before).collect();
    let pieces = at.iter().enumerate().map(|(i, &a)| file[a..*at.get(i + 1).unwrap_or(&file.len())].to_vec()).collect();
    (file[..at[0]].to_vec(), pieces)
}

const WEBM: (&[u8], usize) = (&[0x1F, 0x43, 0xB6, 0x75], 0);
const MP4: (&[u8], usize) = (b"moof", 4);
const LENGTH: f64 = 6.0;

type Mark = (&'static [u8], usize);

fn kinds() -> [(&'static str, &'static str, &'static str, Mark); 2] {
    [("video/webm; codecs=\"vp9\"", "v.webm", "a.webm", WEBM), ("video/mp4; codecs=\"avc1\"", "v.mp4", "a.mp4", MP4)]
}

#[test]
fn a_whole_file_in_tiny_parts() {
    for (mime, v, a, _) in kinds() {
        let mut r = Recording::new(dir(v), LENGTH, 0).unwrap();
        r.open(1, mime);
        r.open(2, mime);
        for part in data(v).chunks(777) {
            r.feed(1, part).unwrap();
        }
        assert!(!r.progress().complete, "sound is still missing");
        for part in data(a).chunks(333) {
            r.feed(2, part).unwrap();
        }
        let p = r.progress();
        assert!(p.complete && p.height == 72 && (p.seconds - LENGTH).abs() < 0.2, "{v}: {p:?}, missing {:?}", r.holes());
        let folder = r.dir().to_path_buf();
        let (video, sound) = r.finish().unwrap();
        assert!(video.info.video && !sound.info.video);
        assert!(video.bytes > 1000 && sound.bytes > 1000);
        std::fs::remove_dir_all(folder).unwrap();
    }
}

#[test]
fn repeats_disorder_and_adverts_change_nothing() {
    for (mime, v, a, (mark, before)) in kinds() {
        let run = |name: &str, messy: bool| {
            let mut r = Recording::new(dir(&format!("{name}-{v}")), LENGTH, 0).unwrap();
            for (id, file) in [(1, v), (2, a)] {
                let (init, pieces) = split(&data(file), mark, before);
                assert!(pieces.len() > 3, "{file} has {} pieces", pieces.len());
                r.open(id, mime);
                r.feed(id, &init).unwrap();
                if !messy {
                    pieces.iter().for_each(|p| r.feed(id, p).unwrap());
                    continue;
                }
                r.feed(id, &pieces[0]).unwrap();
                r.feed(id, &pieces[3][..pieces[3].len() / 2]).unwrap(); // half a piece, then the player gives up
                r.abort(id);
                // An advert: other data of another length in new streams.
                r.open(id + 10, mime);
                r.feed(id + 10, &data(&file.replace('.', "-ad."))).unwrap();
                // The video goes on in yet another stream, out of order and with repeats.
                r.open(id + 20, mime);
                r.feed(id + 20, &init).unwrap();
                for p in pieces[2..].iter().chain(&pieces[..3]) {
                    r.feed(id + 20, p).unwrap();
                }
            }
            let folder = r.dir().to_path_buf();
            let (video, sound) = r.finish().unwrap();
            let bytes = (std::fs::read(&video.path).unwrap(), std::fs::read(&sound.path).unwrap());
            std::fs::remove_dir_all(folder).unwrap();
            bytes
        };
        assert!(run("clean", false) == run("messy", true), "{v}: same file either way");
    }
}

#[test]
fn missing_seconds_are_noticed() {
    for (mime, v, a, (mark, before)) in kinds() {
        for (skip, at) in [(2usize, "middle"), (usize::MAX, "end")] {
            let folder = dir(&format!("hole-{at}-{v}"));
            let mut r = Recording::new(&folder, LENGTH, 0).unwrap();
            let (init, pieces) = split(&data(v), mark, before);
            let skip = skip.min(pieces.len() - 1);
            r.open(1, mime);
            r.feed(1, &init).unwrap();
            for (i, p) in pieces.iter().enumerate() {
                if i != skip && !(at == "end" && i + 2 > skip) {
                    r.feed(1, p).unwrap();
                }
            }
            r.open(2, mime);
            r.feed(2, &data(a)).unwrap();
            assert!(r.holes().first().is_some_and(|h| h.0 > 0.5), "{v} {at}: {:?}", r.holes());
            assert!(matches!(r.finish(), Err(Problem::Missing(..))), "{v} {at}");
            std::fs::remove_dir_all(folder).unwrap();
        }
    }
}

#[test]
fn rubbish_is_refused_without_a_crash() {
    let mut x = 12345u32;
    for round in 0..400 {
        let (mime, v, _, _) = kinds()[round % 2];
        let mut file = data(v);
        for _ in 0..20 {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            let at = x as usize % file.len().min(if round % 3 == 0 { 600 } else { usize::MAX });
            file[at] = (x >> 24) as u8;
        }
        let folder = dir("rubbish");
        let mut r = Recording::new(&folder, LENGTH, 0).unwrap();
        r.open(1, mime);
        for part in file.chunks(5000) {
            if r.feed(1, part).is_err() {
                break;
            }
        }
        let _ = (r.progress(), r.holes());
        let _ = r.finish();
        std::fs::remove_dir_all(folder).unwrap();
    }
}

/// A part that comes twice in the middle of a piece makes the rest of that stream unreadable. Only that part is loaded again.
#[test]
fn a_damaged_stretch_becomes_a_hole() {
    for (mime, v, a, (mark, before)) in kinds() {
        let folder = dir(&format!("damage-{v}"));
        let mut r = Recording::new(&folder, LENGTH, 0).unwrap();
        r.open(2, mime);
        r.feed(2, &data(a)).unwrap();
        let (init, pieces) = split(&data(v), mark, before);
        r.open(1, mime);
        r.feed(1, &init).unwrap();
        r.feed(1, &pieces[0]).unwrap();
        r.feed(1, &pieces[1]).unwrap();
        r.feed(1, &[0u8; 5000]).unwrap(); // not the start of anything
        r.feed(1, &pieces[2]).unwrap(); // still the damaged stream
        assert!(!r.progress().complete && r.holes().first().is_some_and(|h| h.0 > 0.5), "{v}: {:?}", r.holes());
        r.feed(1, &init).unwrap();
        pieces[2..].iter().for_each(|p| r.feed(1, p).unwrap());
        assert!(r.progress().complete, "{v}: {:?}", r.holes());
        let whole: usize = init.len() + pieces.iter().map(Vec::len).sum::<usize>(); // the last one includes a small index that is not kept
        let (video, _) = r.finish().unwrap();
        assert!((video.bytes as usize).abs_diff(whole) < 1000, "{v}: {} instead of {whole}", video.bytes);
        std::fs::remove_dir_all(folder).unwrap();
    }
}

#[test]
fn the_beginning_tells_what_a_file_holds() {
    let dir = std::env::temp_dir().join(format!("hdm-look-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = ["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=25:duration=4", "-f", "lavfi", "-i", "sine=duration=4"];
    for (name, args, picture, sound) in [
        ("both.mp4", "-map 1 -map 0 -c:v libx264 -c:a aac -movflags +faststart", true, true),
        ("picture.mp4", "-map 0 -c:v libx264 -movflags +frag_keyframe+empty_moov", true, false),
        ("sound.mp4", "-map 1 -c:a aac -movflags +faststart", false, true),
        ("end.mp4", "-map 0 -c:v libx264", true, false),
        ("both.webm", "-map 0 -map 1 -c:v libvpx-vp9 -deadline realtime -c:a libopus", true, true),
        ("sound.webm", "-map 1 -c:a libopus", false, true),
    ] {
        let path = dir.join(name);
        let out = std::process::Command::new("ffmpeg").args(["-v", "error", "-y"]).args(source).args(args.split(' ')).arg(&path).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let data = std::fs::read(&path).unwrap();
        // As in the app: the first bytes, and then what is asked for.
        let first = &data[..data.len().min(20_000)];
        let look = media::look(first).or_else(|more| media::look(&data[more.unwrap_or_else(|| panic!("{name}")).0 as usize..])).unwrap();
        assert_eq!(media::look(first).is_err(), name == "end.mp4", "{name}");
        assert_eq!((look.picture, look.sound, look.height, look.web), (picture, sound, if picture { 180 } else { 0 }, name.ends_with("webm")), "{name}");
        assert_eq!(
            look.codec,
            if !picture {
                ""
            } else if name.ends_with("webm") {
                "V_VP9"
            } else {
                "avc1"
            },
            "{name}"
        );
        assert!((look.duration - 4.0).abs() < 0.1 || name == "picture.mp4", "{name}: {look:?}");
    }
    assert_eq!(media::look(b"<html><body>Not a film</body>"), Err(None));
    std::fs::remove_dir_all(dir).unwrap();
}
