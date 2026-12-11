//! Linux and macOS: are the widgets running? They hold an exclusive lock on
//! this file for as long as they run (widgets single_instance.rs). Unlike
//! pgrep this works across Flatpak sandboxes and matches nothing else.
//! Windows keeps tasklist: opening the widgets' mutex would make a starting
//! copy see it as taken.

use std::io;
use std::path::Path;

/// Must match the widgets' `state_path().join("widget-instance.lock")`.
pub const LOCK_FILE: &str = "widget-instance.lock";

/// Take the lock and release it at once. The widgets retry their own
/// acquire, so this brief hold never makes a starting copy quit.
pub fn lock_held(path: &Path) -> io::Result<bool> {
    use fs2::FileExt;
    let file = match std::fs::OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    match file.try_lock_exclusive() {
        Ok(()) => {
            let _ = file.unlock();
            Ok(false)
        }
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(true),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::lock_held;
    use fs2::FileExt;

    fn temp_lock(name: &str) -> std::path::PathBuf {
        // Only the test temp directory, never the owner's widget data.
        std::env::temp_dir().join(format!("facta-probe-{name}-{}.lock", std::process::id()))
    }

    #[test]
    fn missing_lock_file_means_not_running() {
        assert!(!lock_held(&temp_lock("missing")).unwrap());
    }

    #[test]
    fn held_lock_means_running_and_the_probe_releases_its_own_lock() {
        let path = temp_lock("held");
        let widgets = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path).unwrap();
        widgets.try_lock_exclusive().unwrap();
        assert!(lock_held(&path).unwrap());
        widgets.unlock().unwrap();
        assert!(!lock_held(&path).unwrap());
        // After a probe, a starting widgets app can still take the lock.
        let next = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        next.try_lock_exclusive().unwrap();
        drop(next);
        drop(widgets);
        let _ = std::fs::remove_file(&path);
    }
}
