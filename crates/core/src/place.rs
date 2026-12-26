//! Moving finished files to their place.
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};

/// "a.zip" -> "a (1).zip" when the name is taken. The name is reserved with an empty file, so two downloads cannot collide.
fn reserve(folder: &Path, name: &str) -> io::Result<PathBuf> {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    for n in 0..10_000 {
        let path = folder.join(if n == 0 { name.to_string() } else { format!("{stem} ({n}){ext}") });
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

pub fn move_to(from: &Path, folder: &Path, name: &str) -> io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let target = reserve(folder, name)?;
    let moved = match std::fs::rename(from, &target) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => std::fs::copy(from, &target).and_then(|_| std::fs::remove_file(from)),
        other => other,
    };
    if let Err(e) = moved {
        let _ = std::fs::remove_file(&target);
        return Err(e);
    }
    mark_as_downloaded(&target);
    Ok(target)
}

/// Windows warns before it runs programs from the internet. Browsers set this mark, so we must too.
#[cfg(windows)]
fn mark_as_downloaded(path: &Path) {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let _ = std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n");
}

#[cfg(not(windows))]
fn mark_as_downloaded(_: &Path) {}

pub fn category(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "mp4" | "mkv" | "webm" | "avi" | "mov" | "wmv" | "flv" | "m4v" | "mpg" | "mpeg" | "ts" => "Videos",
        "mp3" | "m4a" | "flac" | "wav" | "ogg" | "opus" | "aac" | "wma" => "Music",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "svg" | "bmp" | "avif" | "heic" => "Pictures",
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp" | "txt" | "epub" | "csv" | "rtf" => "Documents",
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" | "zst" | "tgz" => "Compressed",
        "exe" | "msi" | "rpm" | "deb" | "appimage" | "flatpakref" | "apk" | "dmg" | "iso" | "img" | "run" => "Programs",
        _ => "Other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_files_are_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("hdm-place-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (i, want) in ["a.tar.gz", "a.tar (1).gz", "a.tar (2).gz"].iter().enumerate() {
            let from = dir.join("temp");
            std::fs::write(&from, i.to_string()).unwrap();
            assert_eq!(move_to(&from, &dir.join("out"), "a.tar.gz").unwrap(), dir.join("out").join(want));
        }
        assert_eq!(std::fs::read_to_string(dir.join("out/a.tar.gz")).unwrap(), "0");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
