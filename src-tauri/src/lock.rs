//! Cross-process locks: a file opened with no sharing. Every SnLauncher process (app, CLI,
//! dev tools) that opens the same lock file waits for the others. Lock files live in
//! `<app>/locks`, never inside a folder that might be deleted while locked.

use crate::error::{Error, Result};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct FileLock {
    _file: std::fs::File,
}

impl FileLock {
    /// Takes the lock now or fails.
    pub fn try_acquire(path: &Path) -> Option<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok()?;
        }
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(path)
            .ok()
            .map(|f| Self { _file: f })
    }

    /// Waits up to `timeout` for the lock.
    pub fn acquire(path: &Path, timeout: Duration) -> Result<Self> {
        let start = Instant::now();
        loop {
            if let Some(l) = Self::try_acquire(path) {
                return Ok(l);
            }
            if start.elapsed() >= timeout {
                return Err(Error::Invalid(format!(
                    "Otra ventana de SnLauncher está preparando los mismos archivos ({}). Probá de nuevo en un momento.",
                    path.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default()
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// `<app>/locks/<name>.lock`.
pub fn lock_path(app_dir: &Path, name: &str) -> PathBuf {
    app_dir.join("locks").join(format!("{name}.lock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_holder_waits_until_the_first_lets_go() {
        let d = tempfile::tempdir().unwrap();
        let p = lock_path(d.path(), "build-abc");
        let first = FileLock::try_acquire(&p).unwrap();
        assert!(FileLock::try_acquire(&p).is_none());
        assert!(FileLock::acquire(&p, Duration::from_millis(200)).is_err());
        drop(first);
        assert!(FileLock::acquire(&p, Duration::from_millis(200)).is_ok());
    }
}
