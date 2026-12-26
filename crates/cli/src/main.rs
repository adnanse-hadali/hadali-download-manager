//! hdm-cli [-c connections] [-b block_mb] [-o file] [-q] <address>
//! Progress is kept in <file>.part.json, so the same command continues a stopped download.
use engine::{Control, Engine, Job, Mode};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() {
    let (mut connections, mut mode, mut target, mut url, mut quiet) = (8, Mode::Halving, None, None, false);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut number = || args.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or_else(|| usage());
        match arg.as_str() {
            "-c" => connections = number() as usize,
            "-b" => mode = Mode::Blocks(number() * 1024 * 1024),
            "-o" => target = args.next().map(PathBuf::from),
            "-q" => quiet = true,
            _ => url = Some(arg),
        }
    }
    let url = url.unwrap_or_else(|| usage());
    let target = target.unwrap_or_else(|| engine::name::file_name(None, &url).into());
    let state = PathBuf::from(format!("{}.part.json", target.display()));
    let mut job = Job::new(url, &target);
    job.connections = connections;
    job.mode = mode;
    job.resume = std::fs::read_to_string(&state).ok().and_then(|t| serde_json::from_str(&t).ok());

    let (engine, control) = (Engine::new().expect("engine"), Control::new());
    let start = Instant::now();
    let watcher = control.clone();
    let watch = tokio::spawn(async move {
        let mut most = 0;
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                _ = tokio::signal::ctrl_c() => watcher.stop(),
            }
            let s = watcher.status();
            most = most.max(s.connections);
            if !quiet {
                eprint!("\r{:.1} of {:.1} MB, {} connections ", s.done as f64 / 1048576.0, s.total.unwrap_or(0) as f64 / 1048576.0, s.connections);
            }
            if s.state as u8 >= engine::State::Finished as u8 {
                return most;
            }
        }
    });
    let result = engine.run(job, control.clone()).await;
    let seconds = start.elapsed().as_secs_f64();
    let most = watch.await.unwrap_or(0);
    match result {
        Ok(done) => {
            let _ = std::fs::remove_file(&state);
            println!("{seconds:.2} s, {} bytes, at most {most} connections, {}", done.bytes, done.path.display());
        }
        Err(error) => {
            if let Some(saved) = control.checkpoint() {
                let _ = std::fs::write(&state, serde_json::to_string(&saved).unwrap());
            }
            eprintln!("\n{error}");
            std::process::exit(1);
        }
    }
}

fn usage() -> ! {
    eprintln!("hdm-cli [-c connections] [-b block_mb] [-o file] [-q] <address>");
    std::process::exit(2)
}
