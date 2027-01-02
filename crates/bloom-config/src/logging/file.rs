//! The log file: one line per message, rotated by size, cleaned up by age.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MAX_BYTES: u64 = 5 * 1024 * 1024;
const ROTATED_FILES: u32 = 5;
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

pub(super) struct LogFile { path: PathBuf, file: File, size: u64, max_bytes: u64 }

impl LogFile {
    pub fn open(path: PathBuf) -> io::Result<Self> { Self::with_limit(path, MAX_BYTES) }

    fn with_limit(path: PathBuf, max_bytes: u64) -> io::Result<Self> {
        if let Some(dir) = path.parent() { fs::create_dir_all(dir)?; }
        delete_old(&path);
        let (file, size) = append_to(&path)?;
        Ok(Self { path, file, size, max_bytes })
    }

    pub fn write(&mut self, line: &str) {
        if self.size >= self.max_bytes { self.rotate(); }
        if self.file.write_all(line.as_bytes()).is_ok() { self.size += line.len() as u64; }
    }

    fn rotate(&mut self) {
        let numbered = |n: u32| PathBuf::from(format!("{}.{n}", self.path.display()));
        let _ = fs::remove_file(numbered(ROTATED_FILES));
        for n in (1..ROTATED_FILES).rev() { let _ = fs::rename(numbered(n), numbered(n + 1)); }
        // Windows cannot rename a file that is open for appending without sharing, so a failure
        // here just means the current file keeps growing until the next try.
        if fs::rename(&self.path, numbered(1)).is_err() { self.size = 0; return; }
        let Ok((file, size)) = append_to(&self.path) else { return };
        (self.file, self.size) = (file, size);
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        let line = super::line(log::Level::Info, format_args!("Log rotated. Previous log saved as {name}.1"));
        self.write(&line);
    }
}

fn append_to(path: &Path) -> io::Result<(File, u64)> {
    let file = File::options().append(true).create(true).open(path)?;
    let size = file.metadata()?.len();
    Ok((file, size))
}

/// Removes this log and its rotations once nothing has been written to them for a week.
fn delete_old(path: &Path) {
    let (Some(dir), Some(stem)) = (path.parent(), path.file_stem()) else { return };
    let Some(cutoff) = SystemTime::now().checked_sub(MAX_AGE) else { return };
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(&*stem.to_string_lossy());
        let old = entry.metadata().is_ok_and(|meta| meta.is_file() && meta.modified().is_ok_and(|time| time < cutoff));
        if ours && old { let _ = fs::remove_file(entry.path()); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_by_size_and_keeps_five() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/bloom.log");
        let mut log = LogFile::with_limit(path.clone(), 100).unwrap();
        for n in 0..60 { log.write(&format!("{n:02} {}\n", "x".repeat(60))); }
        let numbered = |n: u32| fs::read_to_string(format!("{}.{n}", path.display()));
        for n in 1..=5 { assert!(numbered(n).unwrap().len() >= 100); }
        assert!(numbered(6).is_err());
        assert!(fs::read_to_string(&path).unwrap().contains("[INFO] Log rotated. Previous log saved as bloom.log.1"));
        assert!(numbered(1).unwrap().contains(&"x".repeat(60)));
    }

    #[test]
    fn appends_and_drops_week_old_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name);
        for name in ["bloom.log", "bloom.log.3", "other.log"] { fs::write(file(name), "before\n").unwrap(); }
        let old = SystemTime::now() - MAX_AGE - Duration::from_secs(60);
        for name in ["bloom.log.3", "other.log"] { File::options().append(true).open(file(name)).unwrap().set_modified(old).unwrap(); }
        LogFile::open(file("bloom.log")).unwrap().write("after\n");
        assert_eq!(fs::read_to_string(file("bloom.log")).unwrap(), "before\nafter\n");
        assert!(!file("bloom.log.3").exists() && file("other.log").exists());
    }
}
