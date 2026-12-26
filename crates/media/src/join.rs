use crate::{Problem, TrackFile};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Default)]
pub struct Tags<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub link: &'a str,
}

/// Puts picture and sound (or the sound alone) into one file without re-encoding. The ending of `target` (mkv, mp4, webm) decides the format.
pub fn join(ffmpeg: &Path, video: Option<&TrackFile>, sound: &TrackFile, tags: &Tags, target: &Path) -> Result<(), Problem> {
    let mut command = Command::new(ffmpeg);
    command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
    // Only local files: nothing inside the data may make ffmpeg open an address.
    for track in video.into_iter().chain([sound]) {
        command.args(["-protocol_whitelist", "file", "-f", if track.webm { "matroska" } else { "mp4" }, "-i"]).arg(&track.path);
    }
    if video.is_some() {
        command.args(["-map", "0:v:0", "-map", "1:a:0"]);
    } else {
        command.args(["-map", "0:a:0"]);
    }
    command.args(["-c", "copy", "-map_metadata", "-1"]);
    finish(command, tags, target)
}

/// What a file is, by its first bytes.
fn form(path: &Path) -> Option<&'static str> {
    let mut head = Vec::new();
    std::fs::File::open(path).ok()?.take(4096).read_to_end(&mut head).ok()?;
    let boxed = head.get(4..8).unwrap_or_default();
    match &head[..] {
        [0x1a, 0x45, 0xdf, 0xa3, ..] => Some("matroska"),
        _ if [&b"ftyp"[..], b"styp", b"moov", b"moof", b"sidx"].contains(&boxed) => Some("mp4"),
        [0x47, ..] if head.get(188).is_none_or(|b| *b == 0x47) => Some("mpegts"),
        [0xff, b, ..] if b & 0xf6 == 0xf0 => Some("aac"),
        [0xff, b, ..] if b & 0xe0 == 0xe0 => Some("mp3"),
        _ => None, // ffmpeg finds out, for example behind an ID3 mark
    }
}

/// Makes one file of tracks that were loaded complete: picture with sound in it, picture and sound, or sound alone.
/// `jumps`: the clock inside is not continuous.
pub fn wrap(ffmpeg: &Path, tracks: &[PathBuf], only_sound: bool, jumps: bool, tags: &Tags, target: &Path) -> Result<(), Problem> {
    let mut command = Command::new(ffmpeg);
    command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
    let forms: Vec<_> = tracks.iter().map(|t| form(t)).collect();
    // Two tracks of one stream share a clock. Kept as it is, picture and sound stay exactly together.
    let shared = tracks.len() == 2 && forms[0] == forms[1] && matches!(forms[0], Some("mpegts" | "mp4")) && !jumps;
    if shared {
        command.arg("-copyts");
    }
    for (track, form) in tracks.iter().zip(forms) {
        command.args(["-protocol_whitelist", "file"]);
        if let Some(form) = form {
            command.args(["-f", form]);
        }
        command.arg("-i").arg(track);
    }
    match (only_sound, tracks.len()) {
        (true, n) => command.args(["-map", if n > 1 { "1:a:0" } else { "0:a:0" }]),
        (false, 1) => command.args(["-map", "0:v:0", "-map", "0:a:0?"]),
        (false, _) => command.args(["-map", "0:v:0", "-map", "1:a:0"]),
    };
    command.args(["-c", "copy", "-map_metadata", "-1"]);
    if shared {
        command.args(["-avoid_negative_ts", "make_zero"]);
    }
    finish(command, tags, target)
}

fn finish(mut command: Command, tags: &Tags, target: &Path) -> Result<(), Problem> {
    for (key, value) in [("title", tags.title), ("artist", tags.artist), ("comment", tags.link)] {
        if !value.is_empty() {
            command.arg("-metadata").arg(format!("{key}={value}"));
        }
    }
    if target.extension().is_some_and(|e| e == "mp4" || e == "m4a") {
        command.args(["-movflags", "+faststart"]);
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // no console window
    let out =
        command.arg(target).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).output().map_err(|e| Problem::Join(format!("ffmpeg could not be started ({e})")))?;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stderr);
    Err(Problem::Join(text.lines().last().unwrap_or("unknown reason").chars().take(300).collect()))
}
