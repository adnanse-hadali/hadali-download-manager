//! One file, written at any place by several connections at once.
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

pub struct Disk(File);

impl Disk {
    pub fn open(path: &Path, size: Option<u64>) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path)?;
        file.set_len(size.unwrap_or(0))?;
        Ok(Self(file))
    }

    #[cfg(unix)]
    pub fn write_at(&self, data: &[u8], at: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::write_all_at(&self.0, data, at)
    }

    #[cfg(windows)]
    pub fn write_at(&self, mut data: &[u8], mut at: u64) -> io::Result<()> {
        while !data.is_empty() {
            match std::os::windows::fs::FileExt::seek_write(&self.0, data, at)? {
                0 => return Err(io::ErrorKind::WriteZero.into()),
                n => {
                    data = &data[n..];
                    at += n as u64;
                }
            }
        }
        Ok(())
    }

    pub fn sync(&self) -> io::Result<()> {
        self.0.sync_data()
    }
}
