//! replay <recording> <folder> <seconds> <output file> [height]: feeds a recorded player session through the stitcher.
//! The recording starts with one line of JSON: [[type, bytes], ...]
use media::{Recording, Tags, join};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut file = BufReader::with_capacity(1 << 20, File::open(&args[1]).unwrap());
    let mut head = String::new();
    file.read_line(&mut head).unwrap();
    // "],[" does not occur inside a type, so a plain cut is enough here.
    let streams: Vec<(String, u64)> = head.trim().trim_matches(['[', ']']).split("],[").map(|s| s.rsplit_once(',').map(|(m, n)| (m.into(), n.parse().unwrap())).unwrap()).collect();
    let height = args.get(5).map_or(0, |h| h.parse().unwrap());
    let start = Instant::now();
    let mut recording = Recording::new(&args[2], args[3].parse().unwrap(), height).unwrap();
    let mut buffer = vec![0; 300_000];
    for (id, (mime, mut left)) in streams.into_iter().enumerate() {
        recording.open(id as u64, &mime);
        while left > 0 {
            let n = file.read(&mut buffer[..left.min(300_000) as usize]).unwrap();
            assert!(n > 0, "recording too short");
            recording.feed(id as u64, &buffer[..n]).unwrap();
            left -= n as u64;
        }
        println!("{mime}: {:?}", recording.progress());
    }
    println!("missing: {:?}", recording.holes());
    let (video, sound) = recording.finish().unwrap();
    println!("stitched after {:.1} s: {:?} {} bytes, {:?} {} bytes", start.elapsed().as_secs_f64(), video.info, video.bytes, sound.info, sound.bytes);
    join(Path::new("ffmpeg"), Some(&video), &sound, &Tags { title: "Test", ..Tags::default() }, Path::new(&args[4])).unwrap();
    println!("joined after {:.1} s", start.elapsed().as_secs_f64());
}
