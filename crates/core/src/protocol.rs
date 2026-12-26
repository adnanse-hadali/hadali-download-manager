//! Messages between the browser extension and the app. Each one is JSON with its length in front (4 bytes, little endian),
//! which is the form browsers use for native messaging.
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// One quality of a video as YouTube's page lists it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Format {
    pub itag: u32,
    /// "1080p60", "2160p60 HDR"; empty for sound.
    pub label: String,
    pub height: u32,
    pub fps: u32,
    pub mime: String,
    /// Bits per second
    pub bitrate: u64,
    pub bytes: u64,
    /// Sound with levelled loudness ("Stable volume").
    pub drc: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Video {
    pub id: String,
    pub title: String,
    pub channel: String,
    /// Seconds
    pub duration: f64,
    pub formats: Vec<Format>,
    pub live: bool,
    /// Why the page cannot play it, in YouTube's words.
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    /// Whatever the player prefers: best quality for the size.
    #[default]
    Best,
    /// H.264 + AAC in MP4. Plays everywhere, up to 1080p.
    Mp4,
    /// Only the sound, AAC in an M4A file.
    Sound,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "t", rename_all = "kebab-case")]
pub enum FromBrowser {
    /// A second start of the app: bring the window of the first one to the front.
    Show,
    Hello {
        browser: String,
        version: String,
        /// The extension from a browser's store leaves YouTube out. Older extensions do not say anything, and all of them can.
        #[serde(default = "yes")]
        youtube: bool,
    },
    /// The browser is about to download a file. It waits for `Take`.
    File {
        req: u64,
        url: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        mime: String,
        #[serde(default)]
        size: Option<u64>,
        #[serde(default)]
        headers: Vec<(String, String)>,
    },
    /// The user pressed the button on a video.
    Video {
        video: Video,
    },
    /// The user pressed the button on a video of another website. The browser waits for `Found`.
    Site {
        req: u64,
        page: crate::site::Page,
    },
    /// The user pressed the button on a playlist.
    List {
        url: String,
    },
    /// Answer to `ReadVideo`.
    VideoRead {
        video: Video,
    },
    Playlist {
        list: String,
        title: String,
        videos: Vec<Video>,
        #[serde(default)]
        error: Option<String>,
        last: bool,
    },
    // What an invisible player receives. Several of them ("lanes") may work on one video.
    CapOpen {
        job: i64,
        lane: u32,
        stream: u32,
        mime: String,
    },
    CapData {
        job: i64,
        lane: u32,
        stream: u32,
        d: String,
    },
    CapAbort {
        job: i64,
        lane: u32,
        stream: u32,
    },
    CapState {
        job: i64,
        lane: u32,
        /// Up to this second everything from the player's position on is loaded.
        #[serde(default)]
        at: f64,
        #[serde(default)]
        ad: bool,
        #[serde(default)]
        ended: bool,
        /// The player gave up with this message, for example "Something went wrong". Opening the page again often helps.
        #[serde(default)]
        broken: Option<String>,
        /// YouTube refuses the video, for example because it wants a sign-in. Trying again is no use.
        #[serde(default)]
        error: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "kebab-case")]
pub enum ToBrowser {
    Settings {
        catch: bool,
        skip: Vec<String>,
        min_size: u64,
        button_player: bool,
        button_preview: bool,
        button_sites: bool,
    },
    Take {
        req: u64,
        take: bool,
    },
    /// Answer to `Site`: a window is open, or why not.
    Found {
        req: u64,
        error: Option<String>,
    },
    ReadPlaylist {
        url: String,
    },
    ReadVideo {
        id: String,
    },
    Capture {
        job: i64,
        lane: u32,
        video: String,
        height: u32,
        codec: Codec,
        at: f64,
    },
    CapSeek {
        job: i64,
        lane: u32,
        at: f64,
    },
    /// All players of this job wait: a speed limit is reached.
    CapPace {
        job: i64,
        hold: bool,
    },
    /// Without `lane` all of them. `reuse`: the page is in order and may take the next video.
    CapStop {
        job: i64,
        #[serde(default)]
        lane: Option<u32>,
        reuse: bool,
    },
    /// The extension is of another version than the app and should load itself again.
    Renew {
        version: String,
    },
}

fn yes() -> bool {
    true
}

/// The largest message a browser sends us is one piece of video.
const MAX: usize = 64 * 1024 * 1024;

pub async fn read_frame(from: &mut (impl AsyncRead + Unpin)) -> std::io::Result<Option<Vec<u8>>> {
    let mut len = [0; 4];
    match from.read_exact(&mut len).await {
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        other => other?,
    };
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; len];
    from.read_exact(&mut data).await?;
    Ok(Some(data))
}

pub async fn write_frame(to: &mut (impl AsyncWrite + Unpin), data: &[u8]) -> std::io::Result<()> {
    to.write_all(&(data.len() as u32).to_le_bytes()).await?;
    to.write_all(data).await?;
    to.flush().await
}
