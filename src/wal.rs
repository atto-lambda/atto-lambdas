//! File-backed write-ahead log for durable actors.
//!
//! Append-only, one record per line: `op_id<TAB>delta\n`. Every
//! append is flushed and fsynced before returning, so a committed
//! record survives a process crash. Recovery reads the file and
//! ignores a torn trailing line (no terminating newline), which
//! models a crash mid-append: the record was never acknowledged,
//! so it must not be replayed.

use crate::durable::WalRecord;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// A file-backed WAL.
#[derive(Debug)]
pub struct FileWal {
    path: PathBuf,
    file: File,
}

impl FileWal {
    /// Open (creating if needed) the WAL at `path`.
    ///
    /// # Errors
    /// Returns an I/O error string if the file cannot be opened.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(path.as_ref())
            .map_err(|e| format!("open wal: {e}"))?;
        Ok(Self {
            path: path.as_ref().to_path_buf(),
            file,
        })
    }

    /// Append a record and fsync before returning.
    ///
    /// # Errors
    /// Returns an I/O error string on write or sync failure.
    pub fn append(&mut self, record: &WalRecord) -> Result<(), String> {
        let line = format!("{}\t{}\n", record.op_id, record.delta);
        self.file
            .write_all(line.as_bytes())
            .map_err(|e| e.to_string())?;
        self.file.sync_all().map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Replay all complete records from the file.
    ///
    /// # Errors
    /// Returns an error string on I/O failure or a malformed
    /// complete line.
    pub fn replay(&mut self) -> Result<Vec<WalRecord>, String> {
        self.file
            .seek(SeekFrom::Start(0))
            .map_err(|e| e.to_string())?;
        let mut raw = Vec::new();
        self.file.read_to_end(&mut raw).map_err(|e| e.to_string())?;
        let mut records = Vec::new();
        // A trailing fragment without a newline is a torn write.
        let complete = match raw.iter().rposition(|b| *b == b'\n') {
            Some(pos) => &raw[..=pos],
            None => &raw[..0],
        };
        for line in complete.split(|b| *b == b'\n') {
            if line.is_empty() {
                continue;
            }
            let text =
                std::str::from_utf8(line).map_err(|_| "wal line is not UTF-8".to_string())?;
            let (op_id, delta) = text
                .split_once('\t')
                .ok_or_else(|| format!("malformed wal line {text:?}"))?;
            if op_id.is_empty() {
                return Err(format!("empty op_id in wal line {text:?}"));
            }
            let delta: i64 = delta
                .parse()
                .map_err(|_| format!("bad delta in wal line {text:?}"))?;
            records.push(WalRecord {
                op_id: op_id.to_owned(),
                delta,
            });
        }
        Ok(records)
    }

    /// Path of the underlying file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn temp_wal(name: &str) -> (PathBuf, FileWal) {
        let path = std::env::temp_dir().join(format!(
            "atto-wal-{}-{}.log",
            std::process::id(),
            name
        ));
        let _ = std::fs::remove_file(&path);
        (path.clone(), FileWal::open(&path).unwrap())
    }

    #[test]
    fn append_and_replay_round_trip() {
        let (path, mut wal) = temp_wal("round-trip");
        wal.append(&WalRecord {
            op_id: "tx-1".into(),
            delta: -30,
        })
        .unwrap();
        wal.append(&WalRecord {
            op_id: "tx-2".into(),
            delta: 10,
        })
        .unwrap();
        drop(wal);
        let mut reopened = FileWal::open(&path).unwrap();
        assert_eq!(
            reopened.replay().unwrap(),
            vec![
                WalRecord {
                    op_id: "tx-1".into(),
                    delta: -30
                },
                WalRecord {
                    op_id: "tx-2".into(),
                    delta: 10
                },
            ]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn torn_trailing_line_is_ignored() {
        let (path, mut wal) = temp_wal("torn");
        wal.append(&WalRecord {
            op_id: "tx-1".into(),
            delta: -30,
        })
        .unwrap();
        drop(wal);
        // Simulate a crash mid-append: partial line, no newline.
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"tx-2\t10").unwrap();
        drop(f);
        let mut reopened = FileWal::open(&path).unwrap();
        assert_eq!(reopened.replay().unwrap().len(), 1);
        let _ = std::fs::remove_file(&path);
    }
}
