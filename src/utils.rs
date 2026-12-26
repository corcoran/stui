/// Utility functions used throughout the application
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Get platform-specific debug log path
pub fn get_debug_log_path() -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push("stui-debug.log");
    path
}

/// Appends `msg` to the debug log when stui runs with `--debug`
pub fn log_debug(msg: &str) {
    if crate::DEBUG_MODE.load(Ordering::Relaxed) {
        let _ = append_log_line(&get_debug_log_path(), msg);
    }
}

/// Appends `line` to the log at `path`, whether or not debug mode is on.
///
/// The log holds file names and sits in a directory that other users can write to. On Unix
/// only its owner can read it, and a symlink, a FIFO or another user's file is an error.
pub fn append_log_line(path: &Path, line: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        // Without NONBLOCK, opening a FIFO that nothing reads never returns
        let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
        options.mode(0o600).custom_flags(flags.bits() as i32);
    }
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Fails when another user owns the file, so nothing is written to it
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    writeln!(file, "{}", line)
}

/// Get platform-specific cache fallback path
pub fn get_cache_fallback_path() -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push("stui-cache");
    path
}

/// Format bytes into human-readable string (e.g., "1.2 KB", "5.3 MB")
pub fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    const TB: u64 = GB * 1024;

    if bytes >= TB {
        format!("{:.2} TB", bytes as f64 / TB as f64)
    } else if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Empty directory for one test, removed when dropped
    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("stui-utils-{}-{}", name, std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn test_append_log_line_creates_then_appends() {
        let dir = TestDir::new("append");
        let log = dir.0.join("debug.log");

        append_log_line(&log, "one").unwrap();
        append_log_line(&log, "two").unwrap();

        assert_eq!(std::fs::read_to_string(&log).unwrap(), "one\ntwo\n");
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        fn mode(path: &Path) -> u32 {
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777
        }

        #[test]
        fn test_new_log_is_readable_only_by_its_owner() {
            let dir = TestDir::new("new-mode");
            let log = dir.0.join("debug.log");

            append_log_line(&log, "one").unwrap();

            assert_eq!(mode(&log), 0o600);
        }

        #[test]
        fn test_existing_log_becomes_readable_only_by_its_owner() {
            let dir = TestDir::new("old-mode");
            let log = dir.0.join("debug.log");
            std::fs::write(&log, "old\n").unwrap();
            std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();

            append_log_line(&log, "new").unwrap();

            assert_eq!(mode(&log), 0o600);
            assert_eq!(std::fs::read_to_string(&log).unwrap(), "old\nnew\n");
        }

        #[test]
        fn test_symlinked_log_is_refused() {
            let dir = TestDir::new("symlink");
            let target = dir.0.join("target");
            let log = dir.0.join("debug.log");
            std::fs::write(&target, "mine").unwrap();
            std::os::unix::fs::symlink(&target, &log).unwrap();

            assert!(append_log_line(&log, "line").is_err());
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "mine");
        }

        #[test]
        fn test_fifo_log_does_not_block() {
            let dir = TestDir::new("fifo");
            let log = dir.0.join("debug.log");
            let made = std::process::Command::new("mkfifo").arg(&log).status();
            assert!(made.unwrap().success());
            let (tx, rx) = std::sync::mpsc::channel();

            std::thread::spawn(move || tx.send(append_log_line(&log, "line").is_err()));

            let refused = rx.recv_timeout(std::time::Duration::from_secs(5));
            assert_eq!(refused, Ok(true));
        }
    }
}
