//! The app without windows, for tests: confirms everything by itself and prints what happens.
//! headless [folder]            runs the app
//! headless [folder] playlist <address> | video <id> <height> <seconds> <mp4|best>   also gives it a job
//! headless [folder] videos <id>:<height>:<seconds>:<best|mp4|sound>:<limit in KB/s> …
//! Started by a browser it acts as the helper.
use hdm_core::protocol::{Codec, ToBrowser, Video};
use hdm_core::{Core, Event, Phase, Settings, When, data_dir, link};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a.starts_with("chrome-extension://") || a.ends_with(".json")) {
        // Never print anything here: stdout belongs to the browser.
        link::relay(&data_dir(), None, || Ok(())).await;
    }
    static CORE: OnceLock<Arc<Core>> = OnceLock::new();
    let core = Core::start(&data_dir(), |event| {
        let short = format!("{event:?}");
        if !matches!(event, Event::Changed) {
            println!("{}", short.chars().take(1500).collect::<String>());
        }
        let Some(core) = CORE.get() else { return };
        if let Event::AskFile(id) = event
            && let Some((item, _)) = core.item(id)
        {
            core.confirm(id, &item.name, &item.folder, When::Now);
        }
    })
    .await
    .expect("start");
    let _ = CORE.set(core.clone());
    if let Some(folder) = args.first() {
        core.set_settings(Settings { folder: folder.into(), ..core.settings() });
    }
    println!("ready, {:?}", core.settings());
    while args.len() > 1 && !core.youtube_connected() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    match args.get(1).map(String::as_str) {
        Some("playlist") => drop(core.ask_browser(ToBrowser::ReadPlaylist { url: args[2].clone() })),
        Some("read") => drop(core.ask_browser(ToBrowser::ReadVideo { id: args[2].clone() })),
        Some("video") => {
            let codec = if args.get(5).is_some_and(|c| c == "mp4") { Codec::Mp4 } else { Codec::Best };
            let video = Video { id: args[2].clone(), title: format!("Test {} {}", args[2], args[3]), duration: args[4].parse().unwrap(), ..Video::default() };
            core.add_video(&video, args[3].parse().unwrap(), codec, None, None, When::Now).unwrap();
        }
        Some("videos") => {
            for job in &args[2..] {
                let p: Vec<&str> = job.split(':').collect();
                let codec = match p[3] {
                    "mp4" => Codec::Mp4,
                    "sound" => Codec::Sound,
                    _ => Codec::Best,
                };
                let video = Video { id: p[0].into(), title: format!("Test {} {} {}", p[0], p[1], p[3]), duration: p[2].parse().unwrap(), ..Video::default() };
                let id = core.add_video(&video, p[1].parse().unwrap(), codec, None, None, When::Now).unwrap();
                core.set_limit(id, p[4].parse::<u64>().unwrap() * 1000);
            }
        }
        _ => {}
    }
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        for (item, live) in core.items() {
            if let (Phase::Running, Some(live)) = (item.phase, live) {
                println!("{} {:.1}/{:.1} MB {:.1} MB/s {}", item.name, item.done as f64 / 1e6, item.size.unwrap_or(0) as f64 / 1e6, live.speed / 1e6, live.note);
            }
        }
    }
}
