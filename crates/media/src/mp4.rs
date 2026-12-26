//! Just enough fragmented MP4 to find the start data and the timed fragments.
use crate::{Found, Info, Look, Problem};

/// (type, start of the content, whole size) or None when the header is incomplete.
fn header(data: &[u8]) -> Result<Option<([u8; 4], usize, usize)>, Problem> {
    if data.len() < 8 {
        return Ok(None);
    }
    let kind: [u8; 4] = data[4..8].try_into().unwrap();
    let (start, size) = match u32::from_be_bytes(data[..4].try_into().unwrap()) {
        1 if data.len() < 16 => return Ok(None),
        1 => (16, u64::from_be_bytes(data[8..16].try_into().unwrap())),
        n => (8, n as u64),
    };
    if size < start as u64 || size > 512 * 1024 * 1024 || !kind.iter().all(|b: &u8| (32..127).contains(b)) {
        return Err(Problem::Damaged);
    }
    Ok(Some((kind, start, size as usize)))
}

fn children(mut data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let (kind, start, size) = header(data).ok()??;
        let content = data.get(start..size)?;
        data = &data[size..];
        Some((kind, content))
    })
}

fn child<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(data, |d, want| children(d).find(|(k, _)| k == *want).map(|(_, c)| c))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().unwrap()))
}

fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(data.get(at..at + 8)?.try_into().unwrap()))
}

/// The boxes that can stand at the outermost level of a file.
const BOXES: [&[u8]; 16] = [b"ftyp", b"styp", b"moov", b"moof", b"mdat", b"mfra", b"sidx", b"ssix", b"free", b"skip", b"wide", b"uuid", b"udta", b"meta", b"emsg", b"prft"];

/// What a file holds. Otherwise which part of the file must be read for that, counted from the start of `data`.
pub fn look(data: &[u8]) -> Result<Look, Option<(u64, u64)>> {
    let mut at = 0;
    loop {
        // The film itself may lie in front of the description and may be larger than anything `header` accepts.
        let rest = usize::try_from(at).ok().and_then(|at| data.get(at..)).filter(|rest| rest.len() >= 16).ok_or(Some((at, crate::HEAD)))?;
        let (start, size) = match u32_at(rest, 0) {
            Some(1) => (16, u64_at(rest, 8).unwrap_or(0)),
            n => (8, n.unwrap_or(0) as u64),
        };
        if size < start as u64 || !BOXES.contains(&&rest[4..8]) {
            return Err(None);
        }
        if &rest[4..8] != b"moov" {
            at = at.checked_add(size).ok_or(None)?;
            continue;
        }
        let moov = rest.get(start..size as usize).ok_or(Some((at, size)))?;
        let mut parser = Parser::default();
        parser.read_moov(moov);
        let mut look = Look { duration: parser.info.duration, ..Look::default() };
        for (_, track) in children(moov).filter(|(kind, _)| kind == b"trak") {
            match child(track, &[b"mdia", b"hdlr"]).and_then(|h| h.get(8..12)) {
                Some(b"vide") => {
                    look.picture = true;
                    let size = child(track, &[b"tkhd"]).and_then(|t| u32_at(t, t.len().checked_sub(4)?));
                    look.height = size.unwrap_or(0) >> 16;
                    let table = child(track, &[b"mdia", b"minf", b"stbl", b"stsd"]).and_then(|t| t.get(12..16));
                    look.codec = String::from_utf8_lossy(table.unwrap_or_default()).into_owned();
                }
                Some(b"soun") => look.sound = true,
                _ => {}
            }
        }
        return Ok(look);
    }
}

#[derive(Default)]
pub struct Parser {
    init: Vec<u8>,
    info: Info,
    scale: f64,
    default_duration: u32,
}

impl Parser {
    pub fn next(&mut self, data: &[u8]) -> Result<(usize, Option<Found>), Problem> {
        let Some((kind, start, size)) = header(data)? else { return Ok((0, None)) };
        if data.len() < size {
            return Ok((0, None));
        }
        let content = &data[start..size];
        match &kind {
            b"ftyp" => {
                *self = Self { init: data[..size].to_vec(), ..Self::default() };
                Ok((size, None))
            }
            b"moov" => {
                self.init.extend_from_slice(&data[..size]);
                self.read_moov(content).ok_or(Problem::Damaged)?;
                Ok((size, Some(Found::Start { init: self.init.clone(), info: self.info.clone() })))
            }
            b"moof" => {
                // The fragment is complete only together with the data box behind it.
                let mut end = size;
                loop {
                    let Some((next, _, len)) = header(&data[end..])? else { return Ok((0, None)) };
                    if data.len() < end + len {
                        return Ok((0, None));
                    }
                    end += len;
                    if &next == b"mdat" {
                        break;
                    }
                    if &next == b"moof" {
                        return Err(Problem::Damaged);
                    }
                }
                let (from, to) = self.read_moof(content).ok_or(Problem::Damaged)?;
                Ok((end, Some(Found::Piece { from, to, len: end })))
            }
            _ => Ok((size, None)),
        }
    }

    fn read_moov(&mut self, moov: &[u8]) -> Option<()> {
        let mdhd = child(moov, &[b"trak", b"mdia", b"mdhd"])?;
        self.scale = u32_at(mdhd, if mdhd[0] == 1 { 20 } else { 12 })?.max(1) as f64;
        let mvhd = child(moov, &[b"mvhd"])?;
        let (movie_scale, plain) = if mvhd[0] == 1 { (u32_at(mvhd, 20)?, u64_at(mvhd, 24)?) } else { (u32_at(mvhd, 12)?, u32_at(mvhd, 16)? as u64) };
        // Fragmented files keep the full length in `mehd`.
        let extended = child(moov, &[b"mvex", b"mehd"]).and_then(|m| if m[0] == 1 { u64_at(m, 4) } else { u32_at(m, 4).map(u64::from) });
        self.info.duration = extended.unwrap_or(plain) as f64 / movie_scale.max(1) as f64;
        self.default_duration = child(moov, &[b"mvex", b"trex"]).and_then(|t| u32_at(t, 12)).unwrap_or(0);
        self.info.video = child(moov, &[b"trak", b"mdia", b"hdlr"])?.get(8..12)? == b"vide";
        let tkhd = child(moov, &[b"trak", b"tkhd"])?;
        let at = tkhd.len().checked_sub(8)?;
        self.info.width = u32_at(tkhd, at)? >> 16;
        self.info.height = u32_at(tkhd, at + 4)? >> 16;
        let stsd = child(moov, &[b"trak", b"mdia", b"minf", b"stbl", b"stsd"])?;
        self.info.codec = String::from_utf8_lossy(stsd.get(12..16)?).into_owned();
        Some(())
    }

    fn read_moof(&self, moof: &[u8]) -> Option<(f64, f64)> {
        let traf = child(moof, &[b"traf"])?;
        let tfdt = child(traf, &[b"tfdt"])?;
        let base = if tfdt[0] == 1 { u64_at(tfdt, 4)? } else { u32_at(tfdt, 4)? as u64 };
        let tfhd = child(traf, &[b"tfhd"])?;
        let flags = u32_at(tfhd, 0)? & 0xFF_FFFF;
        let at = 8 + if flags & 1 != 0 { 8 } else { 0 } + if flags & 2 != 0 { 4 } else { 0 };
        let usual = if flags & 8 != 0 { u32_at(tfhd, at)? } else { self.default_duration };
        let mut length = 0u64;
        for (_, trun) in children(traf).filter(|(k, _)| k == b"trun") {
            let flags = u32_at(trun, 0)?;
            let count = u32_at(trun, 4)? as usize;
            if flags & 0x100 == 0 {
                length += count as u64 * usual as u64;
                continue;
            }
            let start = 8 + if flags & 1 != 0 { 4 } else { 0 } + if flags & 4 != 0 { 4 } else { 0 };
            let step = 4 * (flags >> 8 & 0xF).count_ones() as usize;
            for i in 0..count {
                length += u32_at(trun, start + i * step)? as u64;
            }
        }
        // `to` is the start of the last sample, as in WebM; close enough to find missing seconds.
        Some((base as f64 / self.scale, (base + length.saturating_sub(usual as u64)) as f64 / self.scale))
    }
}
