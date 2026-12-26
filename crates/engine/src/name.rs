//! File names from servers. They are untrusted: a name may never leave the chosen folder.

/// Best name for a download: from the server's header, else from the address.
pub fn file_name(disposition: Option<&str>, url: &str) -> String {
    let from_url = || {
        let path = url.split(['?', '#']).next().unwrap_or("");
        let path = path.split_once("://").map_or(path, |(_, rest)| rest);
        path.split_once('/').and_then(|(_, p)| p.rsplit('/').next()).map(|s| decode(s, true))
    };
    let raw = disposition.and_then(from_header).filter(|s| !s.trim().is_empty()).or_else(from_url).unwrap_or_default();
    clean(&raw)
}

fn from_header(value: &str) -> Option<String> {
    let mut plain = None;
    for part in split_outside_quotes(value).into_iter().skip(1) {
        let Some((key, val)) = part.split_once('=') else {
            continue;
        };
        let val = val.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "filename*" => {
                let mut bits = val.trim_matches('"').splitn(3, '\'');
                let (charset, _, text) = (bits.next()?, bits.next(), bits.next());
                if let Some(text) = text {
                    return Some(decode(text, charset.eq_ignore_ascii_case("utf-8")));
                }
            }
            "filename" => {
                let text = val.strip_prefix('"').map_or(val, |v| v.strip_suffix('"').unwrap_or(v)).replace("\\\"", "\"");
                plain = Some(if text.contains('%') { decode(&text, true) } else { text });
            }
            _ => {}
        }
    }
    plain
}

fn split_outside_quotes(value: &str) -> Vec<String> {
    let (mut parts, mut now, mut quoted, mut escaped) = (Vec::new(), String::new(), false, false);
    for c in value.chars() {
        match c {
            '"' if !escaped => quoted = !quoted,
            ';' if !quoted => {
                parts.push(std::mem::take(&mut now));
                continue;
            }
            _ => {}
        }
        escaped = c == '\\' && !escaped;
        now.push(c);
    }
    parts.push(now);
    parts
}

fn decode(text: &str, utf8: bool) -> String {
    let bytes = text.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(bytes.len()), 0);
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() && hex(bytes[i + 1]).is_some() && hex(bytes[i + 2]).is_some() {
            out.push((hex(bytes[i + 1]).unwrap() * 16 + hex(bytes[i + 2]).unwrap()) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    if utf8 { String::from_utf8_lossy(&out).into_owned() } else { out.iter().map(|&b| b as char).collect() }
}

/// Makes a name that is valid on Linux and Windows alike.
pub fn clean(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let mut name: String = last
        .chars()
        .filter(|c| !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}'))
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    name = name.trim_matches(|c: char| c.is_whitespace() || c == '.').to_string();
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        name.insert(0, '_');
    }
    // 255 bytes is the limit of most file systems; leave room for " (12)" and ".part".
    if name.len() > 200 {
        let ext = name.rsplit_once('.').map(|(_, e)| format!(".{e}")).filter(|e| e.len() <= 12).unwrap_or_default();
        let mut cut = 200 - ext.len();
        while !name.is_char_boundary(cut) {
            cut -= 1;
        }
        name = format!("{}{ext}", &name[..cut]);
    }
    if name.is_empty() { "download".into() } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_headers_and_addresses() {
        let u = "https://a.b/dir/some%20file.zip?x=/evil.exe";
        assert_eq!(file_name(None, u), "some file.zip");
        assert_eq!(file_name(Some("attachment; filename=\"a;b.pdf\""), u), "a;b.pdf");
        assert_eq!(file_name(Some("attachment; filename=x.bin; filename*=UTF-8''%D8%B3%D9%88%D8%B1%D8%A9.mp4"), u), "سورة.mp4");
        assert_eq!(file_name(Some("inline"), u), "some file.zip");
        assert_eq!(file_name(None, "https://a.b"), "download");
        assert_eq!(file_name(None, "https://a.b/x%2"), "x%2");
        assert_eq!(file_name(None, "https://a.b/x%41"), "xA");
    }

    #[test]
    fn names_cannot_leave_the_folder() {
        for bad in ["../../.bashrc", "..\\..\\x\\.bashrc", "/etc/.bashrc", "%2e%2e%2f.bashrc"] {
            assert_eq!(file_name(Some(&format!("attachment; filename=\"{bad}\"")), "https://a.b/"), "bashrc");
        }
        assert_eq!(clean(".."), "download");
        assert_eq!(clean("a\u{202e}gpj.exe"), "agpj.exe");
        assert_eq!(clean("con.txt"), "_con.txt");
        assert_eq!(clean("a:b?.txt "), "a_b_.txt");
        let long = clean(&format!("{}.tar", "é".repeat(300)));
        assert!(long.len() <= 200 && long.ends_with(".tar"));
    }
}
