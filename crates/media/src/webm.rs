//! Just enough WebM to find the start data and the timed clusters.
use crate::{Found, Info, Look, Problem};

const EBML: u32 = 0x1A45DFA3;
const SEGMENT: u32 = 0x18538067;
const INFO: u32 = 0x1549A966;
const TRACKS: u32 = 0x1654AE6B;
const CLUSTER: u32 = 0x1F43B675;

/// (id, start of the content, size of the content or None when the header is incomplete; unknown size is u64::MAX)
fn element(data: &[u8]) -> Result<Option<(u32, usize, u64)>, Problem> {
    let Some(&first) = data.first() else { return Ok(None) };
    let id_len = first.leading_zeros() as usize + 1;
    if id_len > 4 {
        return Err(Problem::Damaged);
    }
    if data.len() <= id_len {
        return Ok(None);
    }
    let id = data[..id_len].iter().fold(0u32, |n, &b| n << 8 | b as u32);
    let size_len = data[id_len].leading_zeros() as usize + 1;
    if size_len > 8 {
        return Err(Problem::Damaged);
    }
    let Some(bytes) = data.get(id_len..id_len + size_len) else { return Ok(None) };
    let size = bytes.iter().fold(0u64, |n, &b| n << 8 | b as u64) & ((1u64 << (7 * size_len)) - 1);
    let unknown = size == (1u64 << (7 * size_len)) - 1;
    Ok(Some((id, id_len + size_len, if unknown { u64::MAX } else { size })))
}

fn children(mut data: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    std::iter::from_fn(move || {
        let (id, start, size) = element(data).ok()??;
        let end = start.saturating_add(usize::try_from(size).ok()?).min(data.len());
        let content = &data[start..end];
        data = &data[end..];
        Some((id, content))
    })
}

fn number(data: &[u8]) -> u64 {
    data.iter().take(8).fold(0, |n, &b| n << 8 | b as u64)
}

fn float(data: &[u8]) -> f64 {
    match data.len() {
        4 => f32::from_be_bytes(data.try_into().unwrap()) as f64,
        8 => f64::from_be_bytes(data.try_into().unwrap()),
        _ => 0.0,
    }
}

/// What a file holds, from its beginning. None if its head is longer than that.
pub fn look(mut data: &[u8]) -> Option<Look> {
    let mut parser = Parser { scale: 1_000_000, ..Parser::default() };
    loop {
        let (id, start, size) = element(data).ok()??;
        if id != TRACKS {
            let (used, _) = parser.next(data).ok()?;
            data = data.get(if used > 0 { used } else { start + size as usize }..)?;
            continue;
        }
        let mut look = Look { duration: parser.info.duration, web: true, ..Look::default() };
        for (_, track) in children(data.get(start..start + size as usize)?).filter(|(id, _)| *id == 0xAE) {
            let get = |wanted: u32| children(track).find(|(id, _)| *id == wanted).map(|(_, value)| value);
            match get(0x83).map(number) {
                Some(1) => {
                    look.picture = true;
                    look.height = get(0xE0).and_then(|v| children(v).find(|(id, _)| *id == 0xBA)).map_or(0, |(_, v)| number(v) as u32);
                    look.codec = String::from_utf8_lossy(get(0x86).unwrap_or_default()).into_owned();
                }
                Some(2) => look.sound = true,
                _ => {}
            }
        }
        return Some(look);
    }
}

#[derive(Default)]
pub struct Parser {
    init: Vec<u8>,
    /// Nanoseconds per time unit.
    scale: u64,
    info: Info,
}

impl Parser {
    /// Takes one complete element off the front of `data`. Returns how many bytes were used, 0 if more are needed.
    pub fn next(&mut self, data: &[u8]) -> Result<(usize, Option<Found>), Problem> {
        let Some((id, start, size)) = element(data)? else { return Ok((0, None)) };
        if id == SEGMENT {
            // The size is written as "unknown", because our file may get a different length.
            self.init.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
            return Ok((start, None));
        }
        if size > 256 * 1024 * 1024 {
            return Err(Problem::Damaged);
        }
        let end = start + size as usize;
        if data.len() < end {
            return Ok((0, None));
        }
        let (whole, content) = (&data[..end], &data[start..end]);
        let found = match id {
            EBML => {
                *self = Self { init: whole.to_vec(), scale: 1_000_000, info: Info::default() };
                None
            }
            INFO => {
                self.init.extend_from_slice(whole);
                let mut duration = 0.0;
                for (id, value) in children(content) {
                    match id {
                        0x2AD7B1 => self.scale = number(value).max(1),
                        0x4489 => duration = float(value),
                        _ => {}
                    }
                }
                self.info.duration = duration * self.scale as f64 / 1e9;
                None
            }
            TRACKS => {
                self.init.extend_from_slice(whole);
                for (_, entry) in children(content).filter(|(id, _)| *id == 0xAE) {
                    for (id, value) in children(entry) {
                        match id {
                            0x83 => self.info.video = number(value) == 1,
                            0x86 => self.info.codec = String::from_utf8_lossy(value).into_owned(),
                            0xE0 => {
                                for (id, value) in children(value) {
                                    match id {
                                        0xB0 => self.info.width = number(value) as u32,
                                        0xBA => self.info.height = number(value) as u32,
                                        _ => {}
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Some(Found::Start { init: self.init.clone(), info: self.info.clone() })
            }
            CLUSTER => {
                let (mut base, mut first, mut last) = (0, None, 0);
                for (id, value) in children(content) {
                    let block = match id {
                        0xE7 => {
                            base = number(value) as i64;
                            continue;
                        }
                        0xA3 => value,
                        0xA0 => children(value).find(|(id, _)| *id == 0xA1).map_or(&[][..], |(_, b)| b),
                        _ => continue,
                    };
                    let skip = block.first().map_or(8, |b| b.leading_zeros() as usize + 1);
                    if let Some(t) = block.get(skip..skip + 2) {
                        let t = base + i16::from_be_bytes([t[0], t[1]]) as i64;
                        first = Some(first.map_or(t, |f: i64| f.min(t)));
                        last = last.max(t);
                    }
                }
                let seconds = |t: i64| t as f64 * self.scale as f64 / 1e9;
                first.map(|first| Found::Piece { from: seconds(first), to: seconds(last), len: end })
            }
            // Search tables point to places in the original file, so they are left out.
            _ => None,
        };
        Ok((end, found))
    }
}
