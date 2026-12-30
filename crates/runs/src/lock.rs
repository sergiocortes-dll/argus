use std::fs::{File, OpenOptions, TryLockError};
use std::io::Result;
use std::path::Path;

/// Held through the operating system, so it ends with the process that took it, even when killed.
#[derive(Debug)]
pub struct Lock(File);

// Closing is not enough on Unix: a child being started at that moment still has a copy of the file.
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl Lock {
    pub fn take(path: &Path) -> Result<Option<Self>> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    pub fn held(path: &Path) -> bool {
        File::open(path).is_ok_and(|file| file.try_lock_shared().is_err())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_holder_at_a_time_and_a_leftover_file_is_free() {
        let path = std::env::temp_dir().join(format!("argus-lock-{}", std::process::id()));
        assert!(!Lock::held(&path));
        let lock = Lock::take(&path).unwrap().unwrap();
        assert!(Lock::held(&path));
        assert!(Lock::take(&path).unwrap().is_none());
        drop(lock);
        assert!(path.exists() && !Lock::held(&path));
        assert!(Lock::take(&path).unwrap().is_some());
        std::fs::remove_file(&path).unwrap();
    }
}
