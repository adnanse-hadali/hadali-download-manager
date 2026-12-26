//! Numbers for people.
pub fn size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{:.0} KB", bytes as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.2} GB", bytes as f64 / 1e9),
    }
}

/// "51 MB", or "44 – 74 MB" where only YouTube's player decides.
pub fn choice(c: &hdm_core::choices::Choice) -> String {
    let (least, most) = (size(c.least), size(c.bytes));
    if c.sure().is_some() || c.bytes == 0 {
        return most;
    }
    let least = least.split_once(' ').filter(|(_, unit)| most.ends_with(unit)).map_or(least.as_str(), |(number, _)| number);
    format!("{least} – {most}")
}

/// The sum of the sizes, some of which are not known yet.
pub fn so_far(bytes: u64, unknown: i32) -> String {
    let open = if unknown == 1 { "1 size".into() } else { format!("{unknown} sizes") };
    if bytes == 0 { format!("{open} still unknown") } else { format!("{} so far, {open} still unknown", size(bytes)) }
}

pub fn time(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// "Today 14:05", "24 Dec 2026 09:30"
pub fn date(seconds: i64) -> String {
    let Some(at) = chrono::DateTime::from_timestamp(seconds, 0).map(|t| t.with_timezone(&chrono::Local)) else { return String::new() };
    let days = (chrono::Local::now().date_naive() - at.date_naive()).num_days();
    match days {
        0 => at.format("Today %H:%M"),
        1 => at.format("Yesterday %H:%M"),
        _ => at.format("%-d %b %Y %H:%M"),
    }
    .to_string()
}

/// Minutes after midnight as "22:30", and back.
pub fn clock(minutes: u16) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

pub fn minutes(text: &str) -> Option<u16> {
    let (hours, minutes) = text.trim().split_once([':', '.'])?;
    let (hours, minutes): (u16, u16) = (hours.trim().parse().ok()?, minutes.trim().parse().ok()?);
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

pub enum Address {
    Playlist(String),
    Video(String),
    File(String),
}

/// What kind of address the user entered.
pub fn address(text: &str) -> Address {
    let url = text.trim().to_string();
    let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.to_ascii_lowercase();
    let good = |id: &str| id.len() == 11 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let first = |p: &str| p.split(['?', '&', '#', '/']).next().unwrap_or("").to_string();
    if host == "youtu.be" && good(&first(path)) {
        return Address::Video(first(path));
    }
    if host == "youtube.com" || host.ends_with(".youtube.com") {
        let query = path.split_once('?').map_or("", |(_, q)| q);
        let value = |key: &str| query.split(['&', '#']).find_map(|p| p.strip_prefix(key)?.strip_prefix('=')).map(str::to_string);
        if path.starts_with("playlist") && value("list").is_some() {
            return Address::Playlist(url);
        }
        let id = value("v").or_else(|| ["shorts/", "live/", "embed/"].iter().find_map(|p| path.strip_prefix(p)).map(first));
        if let Some(id) = id.filter(|i| good(i)) {
            return Address::Video(id);
        }
    }
    Address::File(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_told_apart() {
        let kind = |u: &str| match address(u) {
            Address::Playlist(_) => "list".to_string(),
            Address::Video(id) => id,
            Address::File(_) => "file".into(),
        };
        for (url, want) in [
            ("https://www.youtube.com/playlist?list=PL6B3937A5D230E335", "list"),
            (" https://www.youtube.com/watch?v=rz1B4B2yBZY&list=PLx&index=2 ", "rz1B4B2yBZY"),
            ("https://m.youtube.com/watch?app=x&v=rz1B4B2yBZY#t=3", "rz1B4B2yBZY"),
            ("https://youtu.be/rz1B4B2yBZY?si=abc", "rz1B4B2yBZY"),
            ("https://youtube.com/shorts/rz1B4B2yBZY", "rz1B4B2yBZY"),
            ("https://evil.example/youtube.com/watch?v=rz1B4B2yBZY", "file"),
            ("https://notyoutube.com/watch?v=rz1B4B2yBZY", "file"),
            ("https://example.org/a.zip", "file"),
        ] {
            assert_eq!(kind(url), want, "{url}");
        }
    }

    #[test]
    fn numbers_are_readable() {
        assert_eq!([size(999), size(1500), size(12_340_000), size(1_923_341_106)], ["999 B", "2 KB", "12.3 MB", "1.92 GB"]);
        assert_eq!([minutes("22:30"), minutes(" 6:05 "), minutes("24:00"), minutes("7"), minutes("1:60")], [Some(1350), Some(365), None, None, None]);
        assert_eq!(clock(365), "06:05");
        assert_eq!([time(9.0), time(518.0), time(3725.4)], ["0:09", "8:38", "1:02:05"]);
    }
}
