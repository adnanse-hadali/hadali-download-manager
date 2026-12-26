//! Tells installed browsers where our helper is, so that the extension may start it.
use std::path::{Path, PathBuf};

const HOST: &str = "hadali.hdm.helper";
/// HDM's own copy of the extension, and the edition in the Chrome Web Store. The store gives its own id.
const EXTENSIONS: [&str; 2] = ["gkgniefgipdjpaodpgjdinljmfolnikg", "pegjocdijepcfafmfhkimdcbgmmogefh"];
/// The extension's name in Firefox. Firefox also gives it to the helper as an argument.
pub const FIREFOX: &str = "hdm@hadali";

/// Ids of further stores can be named in the file `store-ids.txt` in the data folder, one per line.
fn ids(data: &Path) -> Vec<String> {
    let more = std::fs::read_to_string(data.join("store-ids.txt")).unwrap_or_default();
    let more = more.lines().map(str::trim).filter(|id| id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b)));
    EXTENSIONS.into_iter().chain(more).map(|id| format!("chrome-extension://{id}/")).collect()
}

fn manifest(program: &Path, data: &Path, firefox: bool) -> String {
    let (key, names) = if firefox { ("allowed_extensions", vec![FIREFOX.into()]) } else { ("allowed_origins", ids(data)) };
    serde_json::json!({ "name": HOST, "description": "Hadali Download Manager", "path": program, "type": "stdio", key: names }).to_string()
}

/// The browser whose program lies here, if it hides its name from its extensions.
fn named(program: &Path) -> Option<&'static str> {
    let place: Vec<String> = program.iter().rev().take(3).map(|p| p.to_string_lossy().to_lowercase()).collect();
    [("helium", "Helium"), ("brave", "Brave"), ("vivaldi", "Vivaldi")].into_iter().find(|(mark, _)| place.iter().any(|p| p.starts_with(mark))).map(|(_, name)| name)
}

#[test]
fn browsers_are_known_by_their_place() {
    let of = |p: &str| named(&p.split('/').collect::<PathBuf>());
    assert_eq!(of("/opt/helium/helium"), Some("Helium"));
    assert_eq!(of("C:/Users/x/AppData/Local/imput/Helium/Application/chrome.exe"), Some("Helium"));
    assert_eq!(of("/opt/brave.com/brave/brave"), Some("Brave"));
    assert_eq!([of("/opt/google/chrome/chrome"), of("/home/helium/apps/chrome/bin/chrome"), of("")], [None; 3]);
}

/// The browser that has started this helper.
#[cfg(not(windows))]
pub fn caller() -> Option<&'static str> {
    named(&std::fs::read_link(format!("/proc/{}/exe", std::os::unix::process::parent_id())).ok()?)
}

#[cfg(windows)]
pub fn caller() -> Option<&'static str> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    let mut parents = std::collections::HashMap::new();
    // SAFETY: the snapshot is checked and closed again; `entry` is a valid PROCESSENTRY32W with its size filled in.
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if all == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(all, &mut entry);
        while more != 0 {
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            more = Process32NextW(all, &mut entry);
        }
        CloseHandle(all);
    }
    let program = |id: u32| {
        let (mut name, mut length) = ([0u16; 1024], 1024);
        // SAFETY: the handle is checked and closed again; `length` is the size of `name`.
        let read = unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
            if process.is_null() {
                return None;
            }
            let read = QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut length);
            CloseHandle(process);
            read
        };
        (read != 0).then(|| PathBuf::from(String::from_utf16_lossy(&name[..length as usize])))
    };
    // Some browsers start their helpers through cmd.exe, so the grandparent counts too.
    let mut id = std::process::id();
    for _ in 0..2 {
        id = *parents.get(&id)?;
        if let Some(name) = program(id).and_then(|p| named(&p)) {
            return Some(name);
        }
    }
    None
}

/// Name of the browsers found on this computer, and the folder where each looks for helpers.
#[cfg(not(windows))]
fn found() -> Vec<(&'static str, PathBuf)> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(".config"));
    // Newer versions of Firefox keep their profiles below .config, but look for helpers in the old place all the same.
    let firefox = [home.join(".mozilla"), config.join("mozilla")].iter().any(|p| p.is_dir());
    let firefox = firefox.then(|| ("Firefox", home.join(".mozilla/native-messaging-hosts")));
    [
        ("Helium", "net.imput.helium"),
        ("Chrome", "google-chrome"),
        ("Chromium", "chromium"),
        ("Edge", "microsoft-edge"),
        ("Brave", "BraveSoftware/Brave-Browser"),
        ("Vivaldi", "vivaldi"),
    ]
    .into_iter()
    .map(|(n, p)| (n, config.join(p)))
    .filter(|(_, p)| p.is_dir())
    .map(|(n, p)| (n, p.join("NativeMessagingHosts")))
    .chain(firefox)
    .collect()
}

/// Returns the names of the connected browsers.
#[cfg(not(windows))]
pub fn connect(program: &Path, data: &Path) -> std::io::Result<Vec<&'static str>> {
    let mut names = Vec::new();
    for (name, folder) in found() {
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join(format!("{HOST}.json")), manifest(program, data, name == "Firefox"))?;
        names.push(name);
    }
    Ok(names)
}

#[cfg(windows)]
pub fn connect(program: &Path, data: &Path) -> std::io::Result<Vec<&'static str>> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let file: PathBuf = data.join(format!("{HOST}.json"));
    std::fs::write(&file, manifest(program, data, false))?;
    let firefox = data.join(format!("{HOST}.firefox.json"));
    std::fs::write(&firefox, manifest(program, data, true))?;
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let mut names = Vec::new();
    for (name, path) in [
        ("Edge", "Microsoft\\Edge"),
        ("Chrome", "Google\\Chrome"),
        ("Chromium", "Chromium"),
        ("Brave", "BraveSoftware\\Brave-Browser"),
        ("Vivaldi", "Vivaldi"),
        ("Helium", "imput\\Helium"),
        ("Firefox", "Mozilla"),
    ] {
        if user.open_subkey(format!("Software\\{path}")).is_ok() {
            let (key, _) = user.create_subkey(format!("Software\\{path}\\NativeMessagingHosts\\{HOST}"))?;
            key.set_value("", &if name == "Firefox" { &firefox } else { &file }.as_os_str())?;
            names.push(name);
        }
    }
    Ok(names)
}

/// The browsers that can be started here, the one that needs the least work first.
#[cfg(not(windows))]
pub fn installed() -> Vec<&'static str> {
    found().into_iter().map(|(name, _)| name).collect()
}

/// `connect` also prepares for browsers that have only left a trace in the registry. This list has the ones that Windows can start.
#[cfg(windows)]
pub fn installed() -> Vec<&'static str> {
    use winreg::{RegKey, enums::*};
    let mut names = Vec::new();
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let Ok(list) = RegKey::predef(root).open_subkey("Software\\Clients\\StartMenuInternet") else { continue };
        for key in list.enum_keys().flatten() {
            let command = list.open_subkey(format!("{key}\\shell\\open\\command")).and_then(|k| k.get_value::<String, _>(""));
            names.extend(command.ok().and_then(|c| brand(&c)));
        }
    }
    let place = |name: &&str| KNOWN.iter().position(|(_, n)| n == name);
    names.sort_by_key(place);
    names.dedup();
    names
}

/// A part of the path of each browser's program on Windows, and its name.
#[cfg(any(windows, test))]
const KNOWN: [(&str, &str); 7] = [
    ("\\helium\\", "Helium"),
    ("\\microsoft\\edge", "Edge"),
    ("\\google\\chrome", "Chrome"),
    ("\\brave-browser", "Brave"),
    ("\\vivaldi\\", "Vivaldi"),
    ("\\chromium\\", "Chromium"),
    ("\\firefox.exe", "Firefox"),
];

#[cfg(any(windows, test))]
fn brand(command: &str) -> Option<&'static str> {
    let command = command.to_lowercase();
    KNOWN.iter().find(|(part, _)| command.contains(part)).map(|(_, name)| *name)
}

#[test]
fn browsers_are_known_by_their_command() {
    assert_eq!(brand(r#""C:\Users\x\AppData\Local\imput\Helium\Application\chrome.exe""#), Some("Helium"));
    assert_eq!(brand(r#""C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe""#), Some("Edge"));
    assert_eq!(brand(r#""C:\Program Files\Mozilla Firefox\firefox.exe""#), Some("Firefox"));
    assert_eq!(brand(r"C:\Program Files\Internet Explorer\iexplore.exe"), None);
}

/// The extension comes with the app: next to the program, or in the system's shared folder.
/// "extension" is for Chrome and its relatives, "firefox" for Firefox.
pub fn folder(kind: &str) -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let beside = program.parent()?;
    [beside.join(kind), beside.join("../share/hdm").join(kind), beside.join("../../dist").join(kind), beside.join("../..").join(kind)]
        .into_iter()
        .find(|p| p.is_dir())
        .and_then(|p| std::path::absolute(p).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_browser_gets_its_own_form() {
        let text = |firefox| manifest(Path::new("/x/hdm"), Path::new("/nowhere"), firefox);
        assert!(text(true).contains(r#""allowed_extensions":["hdm@hadali"]"#) && !text(true).contains("allowed_origins"));
        assert!(text(false).contains(r#""allowed_origins":["chrome-extension://"#) && !text(false).contains("allowed_extensions"));
    }

    #[test]
    fn only_real_ids_from_a_store_are_added() {
        let dir = std::env::temp_dir().join(format!("hdm-ids-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let known = EXTENSIONS.map(|id| format!("chrome-extension://{id}/"));
        assert_eq!(ids(&dir), known);
        let real = "abcdefghijklmnopabcdefghijklmnop";
        std::fs::write(dir.join("store-ids.txt"), format!("\u{feff}\n{real}\r\n*\nzzcdefghijklmnopabcdefghijklmnop\nabc\n")).unwrap();
        assert_eq!(ids(&dir), [known.as_slice(), &[format!("chrome-extension://{real}/")]].concat());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
