//! The private channel between the helper (started by the browser) and the app.
use crate::protocol::{FromBrowser, read_frame, write_frame};
use interprocess::local_socket::tokio::{Listener, Stream, prelude::*};
use interprocess::local_socket::{ListenerOptions, Name};
use std::io;
use std::path::Path;
use std::time::Duration;

#[cfg(unix)]
fn name(dir: &Path) -> io::Result<Name<'static>> {
    use interprocess::local_socket::{GenericFilePath, ToFsName};
    dir.join("link.sock").to_fs_name::<GenericFilePath>()
}

#[cfg(windows)]
fn name(dir: &Path) -> io::Result<Name<'static>> {
    use interprocess::local_socket::{GenericNamespaced, ToNsName};
    // The folder is per user, so the channel name is too.
    let user: String = dir.to_string_lossy().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    format!("hdm-link-{user}").to_ns_name::<GenericNamespaced>()
}

/// Fails with `AddrInUse` when the app is already running.
pub async fn listen(dir: &Path) -> io::Result<Listener> {
    if connect(dir).await.is_ok() {
        return Err(io::ErrorKind::AddrInUse.into());
    }
    #[cfg(unix)]
    let _ = std::fs::remove_file(dir.join("link.sock")); // left over from a crash
    let options = ListenerOptions::new().name(name(dir)?);
    #[cfg(unix)]
    let options = {
        use interprocess::os::unix::local_socket::ListenerOptionsExt;
        options.mode(0o600)
    };
    options.create_tokio()
}

pub async fn connect(dir: &Path) -> io::Result<Stream> {
    Stream::connect(name(dir)?).await
}

/// The helper: passes messages between the browser (stdin/stdout) and the app. While the app is closed it waits; the message
/// `{"t":"start"}` makes it start the app. Never returns, because a waiting read of stdin would keep the process alive and the
/// browser would not notice the end.
pub async fn relay(dir: &Path, browser: Option<&'static str>, start_app: impl Fn() -> io::Result<()>) -> ! {
    let _ = pass_on(dir, browser, start_app).await;
    std::process::exit(0)
}

/// Some browsers call themselves "Chrome", so that websites treat them alike. The greeting gets the real name, if it is known.
fn introduce(frame: Vec<u8>, browser: Option<&str>) -> Vec<u8> {
    let Some(browser) = browser.filter(|_| frame.len() < 200) else { return frame };
    match serde_json::from_slice(&frame) {
        Ok(FromBrowser::Hello { version, youtube, .. }) => serde_json::to_vec(&FromBrowser::Hello { browser: browser.into(), version, youtube }).unwrap_or(frame),
        _ => frame,
    }
}

async fn pass_on(dir: &Path, browser: Option<&'static str>, start_app: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let (send, mut frames) = tokio::sync::mpsc::channel::<Vec<u8>>(8);
    tokio::spawn(async move {
        let mut stdin = tokio::io::stdin();
        while let Ok(Some(frame)) = read_frame(&mut stdin).await {
            if send.send(introduce(frame, browser)).await.is_err() {
                break;
            }
        }
    });
    let is_start = |frame: &[u8]| frame.len() < 40 && frame.windows(11).any(|w| w == b"\"t\":\"start\"");
    let mut waiting = Vec::new();
    let stream = loop {
        if let Ok(stream) = connect(dir).await {
            break stream;
        }
        match tokio::time::timeout(Duration::from_millis(400), frames.recv()).await {
            Ok(None) => return Ok(()), // the browser closed
            Ok(Some(frame)) if is_start(&frame) => start_app()?,
            // Only the greeting is worth keeping; everything else would be out of date.
            Ok(Some(frame)) if waiting.is_empty() => waiting.push(frame),
            _ => {}
        }
    };
    let (mut from_app, mut to_app) = (&stream, &stream);
    for frame in waiting {
        write_frame(&mut to_app, &frame).await?;
    }
    let up = async {
        while let Some(frame) = frames.recv().await {
            if !is_start(&frame) {
                write_frame(&mut to_app, &frame).await?;
            }
        }
        io::Result::Ok(())
    };
    let down = async {
        let mut stdout = tokio::io::stdout();
        while let Some(frame) = read_frame(&mut from_app).await? {
            write_frame(&mut stdout, &frame).await?;
        }
        io::Result::Ok(())
    };
    tokio::select! { r = up => r, r = down => r }
}

#[test]
fn the_greeting_gets_the_real_name() {
    let hello = br#"{"t":"hello","browser":"Google Chrome","version":"1.2.3"}"#.to_vec();
    let text = |f: Vec<u8>| String::from_utf8(f).unwrap();
    assert_eq!(text(introduce(hello.clone(), Some("Helium"))), r#"{"t":"hello","browser":"Helium","version":"1.2.3","youtube":true}"#);
    let store = br#"{"t":"hello","browser":"Google Chrome","version":"1.2.3","youtube":false}"#.to_vec();
    assert_eq!(text(introduce(store, Some("Helium"))), r#"{"t":"hello","browser":"Helium","version":"1.2.3","youtube":false}"#);
    assert_eq!(introduce(hello.clone(), None), hello);
    let other = br#"{"t":"show"}"#.to_vec();
    assert_eq!(introduce(other.clone(), Some("Helium")), other);
}
