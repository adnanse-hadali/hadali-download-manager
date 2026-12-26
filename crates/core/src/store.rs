//! The list and the settings, in one SQLite file.
use crate::protocol::Codec;
use engine::Saved;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// Loading already, but the user has not confirmed name and folder.
    Asking,
    Queued,
    Running,
    Paused,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Source {
    File {
        url: String,
        /// Cookies and the like. Removed when the download is finished.
        headers: Vec<(String, String)>,
        resume: Option<Saved>,
    },
    Video {
        id: String,
        channel: String,
        duration: f64,
        height: u32,
        codec: Codec,
        label: String,
    },
    /// A video of another website that comes in many parts.
    Stream(crate::site::Stream),
}

#[derive(Clone, Debug)]
pub struct Item {
    pub id: i64,
    pub source: Source,
    pub name: String,
    pub folder: PathBuf,
    /// Where the data is while loading.
    pub temp: PathBuf,
    pub size: Option<u64>,
    pub done: u64,
    pub phase: Phase,
    pub error: String,
    /// Seconds since 1970
    pub added: i64,
    /// The same for the end, 0 while it is not finished.
    pub finished: i64,
    /// Number of its queue, 0 = none.
    pub queue: i64,
    /// Order inside the queue.
    pub place: i64,
    /// Bytes per second for this download alone, 0 = no limit.
    pub limit: u64,
    /// Milliseconds that it was really running. Stopped or waiting in a queue does not count.
    pub spent: u64,
}

impl Item {
    pub fn path(&self) -> PathBuf {
        self.folder.join(&self.name)
    }

    pub fn is_video(&self) -> bool {
        matches!(self.source, Source::Video { .. })
    }
}

/// Downloads that wait for each other.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Queue {
    pub id: i64,
    pub name: String,
    pub running: bool,
    pub at_once: usize,
    /// Bytes per second, 0 = no limit.
    pub max_speed: u64,
    /// Other downloads are slowed down until this queue gets so much. 0 = no wish.
    pub min_speed: u64,
    /// Minutes after midnight at which it starts and stops by itself.
    pub start_at: Option<u16>,
    pub stop_at: Option<u16>,
    /// Monday to Sunday
    pub days: [bool; 7],
}

/// This queue always exists.
pub const MAIN_QUEUE: i64 = 1;

impl Default for Queue {
    fn default() -> Self {
        Self { id: 0, name: "Main queue".into(), running: false, at_once: 2, max_speed: 0, min_speed: 0, start_at: None, stop_at: None, days: [true; 7] }
    }
}

/// How the buttons of the main window look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Buttons {
    #[default]
    Both,
    Icons,
    Names,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Colours {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Column {
    Name,
    Size,
    Progress,
    Speed,
    Left,
    #[default]
    Date,
    Taken,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub folder: PathBuf,
    /// Sort finished files into Videos, Music, Documents...
    pub categories: bool,
    pub connections: usize,
    /// Downloads outside queues that run at the same time when many are started together.
    pub files_at_once: usize,
    /// Videos at the same time, all queues together. Each one needs memory in the browser.
    pub videos_at_once: usize,
    /// Invisible players that share one video.
    pub players: usize,
    /// Bytes per second, 0 = unlimited.
    pub speed_limit: u64,
    /// Take over downloads from the browser.
    pub catch: bool,
    /// Endings the browser keeps for itself.
    pub skip: Vec<String>,
    pub min_size: u64,
    /// Show the start window before each caught download.
    pub ask: bool,
    /// Without the start window: only put it into the main queue.
    pub only_queue: bool,
    /// Load already while the start window is open.
    pub preload: bool,
    /// "Download later" asks for the queue. Without asking it takes `later_queue`.
    pub ask_queue: bool,
    pub later_queue: i64,
    /// A window with progress for each download, and one when it is finished.
    pub show_progress: bool,
    pub show_done: bool,
    /// The same for downloads started by a queue.
    pub show_in_queue: bool,
    /// Buttons on YouTube: over the open video, and over previews.
    pub button_player: bool,
    pub button_preview: bool,
    /// The button on videos of all other websites.
    pub button_sites: bool,
    pub buttons: Buttons,
    pub colours: Colours,
    /// A browser was connected once, so nobody needs to be shown how that is done.
    pub guided: bool,
    pub sort: Column,
    pub descending: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            folder: dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default(),
            categories: false,
            connections: 8,
            files_at_once: 4,
            videos_at_once: 3,
            players: 3,
            speed_limit: 0,
            catch: true,
            skip: vec![],
            min_size: 0,
            ask: true,
            only_queue: false,
            preload: true,
            ask_queue: true,
            later_queue: MAIN_QUEUE,
            show_progress: true,
            show_done: true,
            show_in_queue: false,
            button_player: true,
            button_preview: true,
            button_sites: true,
            buttons: Buttons::Both,
            colours: Colours::System,
            guided: false,
            sort: Column::Date,
            descending: true,
        }
    }
}

pub struct Store(Connection);

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let db = Connection::open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS item (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, source TEXT NOT NULL, name TEXT NOT NULL, folder TEXT NOT NULL, temp TEXT NOT NULL,
                 size INTEGER, done INTEGER NOT NULL, phase TEXT NOT NULL, error TEXT NOT NULL, added INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS setting (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS queue (id INTEGER PRIMARY KEY AUTOINCREMENT, value TEXT NOT NULL);",
        )?;
        // Lists of older versions lack these.
        for (column, first) in [("finished", "0"), ("queue", "0"), ("place", "id"), ("speed", "0"), ("spent", "0")] {
            if db.prepare(&format!("SELECT {column} FROM item LIMIT 0")).is_err() {
                db.execute_batch(&format!("ALTER TABLE item ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0; UPDATE item SET {column} = {first};"))?;
            }
        }
        // Nothing runs right after a start: what was running goes back to waiting.
        db.execute("UPDATE item SET phase = '\"Queued\"' WHERE phase = '\"Running\"'", [])?;
        let store = Self(db);
        if store.queues()?.is_empty() {
            store.0.execute("INSERT INTO queue (id, value) VALUES (?1, ?2)", params![MAIN_QUEUE, json(&Queue::default())])?;
        }
        Ok(store)
    }

    fn row(row: &Row) -> rusqlite::Result<Option<Item>> {
        let (source, phase, folder): (String, String, String) = (row.get(1)?, row.get(6)?, row.get(3)?);
        let (Ok(source), Ok(phase)) = (serde_json::from_str(&source), serde_json::from_str(&phase)) else { return Ok(None) };
        Ok(Some(Item {
            id: row.get(0)?,
            source,
            name: row.get(2)?,
            folder: folder.into(),
            size: row.get::<_, Option<i64>>(4)?.map(|n| n as u64),
            done: row.get::<_, i64>(5)? as u64,
            phase,
            error: row.get(7)?,
            added: row.get(8)?,
            temp: row.get::<_, String>(9)?.into(),
            finished: row.get(10)?,
            queue: row.get(11)?,
            place: row.get(12)?,
            limit: row.get::<_, i64>(13)? as u64,
            spent: row.get::<_, i64>(14)? as u64,
        }))
    }

    pub fn all(&self) -> rusqlite::Result<Vec<Item>> {
        let mut query = self.0.prepare("SELECT id, source, name, folder, size, done, phase, error, added, temp, finished, queue, place, speed, spent FROM item ORDER BY id")?;
        let rows = query.query_map([], Self::row)?;
        Ok(rows.filter_map(|r| r.ok().flatten()).collect())
    }

    /// Saves the item; a new one (id 0) gets its number here.
    pub fn put(&self, item: &mut Item) -> rusqlite::Result<()> {
        let id = (item.id != 0).then_some(item.id);
        self.0.execute(
            "INSERT INTO item (id, source, name, folder, size, done, phase, error, added, temp, finished, queue, place, speed, spent)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT (id) DO UPDATE SET source = ?2, name = ?3, folder = ?4, size = ?5, done = ?6, phase = ?7, error = ?8, temp = ?10,
             finished = ?11, queue = ?12, place = ?13, speed = ?14, spent = ?15",
            params![
                id,
                json(&item.source),
                item.name,
                item.folder.to_string_lossy(),
                item.size.map(|n| n as i64),
                item.done as i64,
                json(&item.phase),
                item.error,
                item.added,
                item.temp.to_string_lossy(),
                item.finished,
                item.queue,
                item.place,
                item.limit as i64,
                item.spent as i64
            ],
        )?;
        if item.id == 0 {
            item.id = self.0.last_insert_rowid();
        }
        Ok(())
    }

    pub fn remove(&self, id: i64) -> rusqlite::Result<()> {
        self.0.execute("DELETE FROM item WHERE id = ?1", [id]).map(drop)
    }

    pub fn queues(&self) -> rusqlite::Result<Vec<Queue>> {
        let mut query = self.0.prepare("SELECT id, value FROM queue ORDER BY id")?;
        let rows = query.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        Ok(rows.filter_map(Result::ok).filter_map(|(id, text)| Some(Queue { id, ..serde_json::from_str(&text).ok()? })).collect())
    }

    /// Saves the queue; a new one (id 0) gets its number here.
    pub fn put_queue(&self, queue: &mut Queue) -> rusqlite::Result<()> {
        let id = (queue.id != 0).then_some(queue.id);
        self.0.execute("INSERT INTO queue (id, value) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET value = ?2", params![id, json(queue)])?;
        if queue.id == 0 {
            queue.id = self.0.last_insert_rowid();
        }
        Ok(())
    }

    pub fn remove_queue(&self, id: i64) -> rusqlite::Result<()> {
        self.0.execute("DELETE FROM queue WHERE id = ?1", [id]).map(drop)
    }

    /// Empties the write-ahead file, so that nothing removed (cookies!) stays readable in there.
    pub fn tidy(&self) {
        let _ = self.0.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    }

    pub fn settings(&self) -> Settings {
        let text: Option<String> = self.0.query_row("SELECT value FROM setting WHERE key = 'settings'", [], |r| r.get(0)).optional().ok().flatten();
        let Some(text) = text else { return Settings::default() };
        let mut settings: Settings = serde_json::from_str(&text).unwrap_or_default();
        // Version 0.2 could be told not to ask any more, but nothing in it led back. So ask again once.
        settings.ask |= !text.contains("\"only_queue\"");
        settings
    }

    pub fn set_settings(&self, settings: &Settings) -> rusqlite::Result<()> {
        self.0.execute("INSERT INTO setting VALUES ('settings', ?1) ON CONFLICT (key) DO UPDATE SET value = ?1", [json(settings)]).map(drop)
    }
}

fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).unwrap_or_default()
}
