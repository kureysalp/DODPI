//! A log file that cannot grow without bound.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// At most twice this is kept: the current file and the one before.
const MAX_BYTES: u64 = 512 * 1024;

pub struct LogFile {
    path: PathBuf,
    file: File,
    size: u64,
    max: u64,
}

impl LogFile {
    pub fn open(dir: &Path) -> io::Result<Self> {
        Self::with_limit(dir, MAX_BYTES)
    }

    fn with_limit(dir: &Path, max: u64) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join("dodpi.log");
        let file = append(&path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            path,
            file,
            size,
            max,
        })
    }
}

fn append(path: &Path) -> io::Result<File> {
    File::options().create(true).append(true).open(path)
}

impl Write for LogFile {
    /// Called with one whole message at a time.
    fn write(&mut self, message: &[u8]) -> io::Result<usize> {
        if self.size > 0 && self.size + message.len() as u64 > self.max {
            fs::rename(&self.path, self.path.with_extension("old.log"))?;
            self.file = append(&self.path)?;
            self.size = 0;
        }
        self.file.write_all(message)?;
        self.size += message.len() as u64;
        Ok(message.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_is_bounded() {
        let dir = std::env::temp_dir().join(format!("dodpi-log-{}", std::process::id()));
        let mut log = LogFile::with_limit(&dir, 100).unwrap();
        for i in 0..50 {
            writeln!(log, "message {i:>10}").unwrap();
        }
        drop(log);
        let mut log = LogFile::with_limit(&dir, 100).unwrap();
        log.write_all(b"last\n").unwrap();

        let files: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|f| f.unwrap().metadata().unwrap().len())
            .collect();
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|&size| size <= 100), "{files:?}");
        let current = fs::read_to_string(dir.join("dodpi.log")).unwrap();
        assert!(current.ends_with("last\n"));

        drop(log);
        fs::remove_dir_all(&dir).unwrap();
    }
}
