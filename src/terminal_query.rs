//! Asking the terminal questions at startup and reading its answers from stdin.

use std::time::Duration;

/// Longest wait for the terminal's answers. Every terminal answers the device attributes query
/// that ends each request, so this passes only on a terminal that answers nothing.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);

/// Writes `request` to the terminal and returns what it sends back. End `request` with the
/// device attributes query `CSI c`.
#[cfg(unix)]
pub fn ask(request: &str, timeout: Duration) -> Vec<u8> {
    use std::io::IsTerminal;
    use std::os::fd::AsFd;
    let stdin = std::io::stdin();
    if !stdin.is_terminal() || crossterm::terminal::enable_raw_mode().is_err() {
        return Vec::new();
    }
    let reply = ask_on(stdin.as_fd(), &mut std::io::stdout(), request, timeout);
    let _ = crossterm::terminal::disable_raw_mode();
    reply
}

#[cfg(not(unix))]
pub fn ask(_request: &str, _timeout: Duration) -> Vec<u8> {
    Vec::new()
}

/// Runs `query`, then puts the terminal back in the mode it had before.
///
/// ratatui-image's query leaves raw mode on when the terminal doesn't answer. stui restores
/// the mode it started with on exit, so the shell would stay in raw mode and hide typed text.
pub fn keep_mode<T>(query: impl FnOnce() -> T) -> T {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        keep_mode_on(std::io::stdin().as_fd(), query)
    }
    #[cfg(not(unix))]
    query()
}

#[cfg(unix)]
fn keep_mode_on<T>(terminal: std::os::fd::BorrowedFd<'_>, query: impl FnOnce() -> T) -> T {
    use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};
    let mode = tcgetattr(terminal);
    let result = query();
    if let Ok(mode) = mode {
        let _ = tcsetattr(terminal, OptionalActions::Now, &mode);
    }
    result
}

/// Writes `request` to `output`, then reads `input` until a device attributes answer arrives,
/// `input` closes or `timeout` passes. `input` is polled and never read while empty, so once
/// this returns nothing is left waiting on it to take a keypress meant for the app.
#[cfg(unix)]
fn ask_on(
    input: std::os::fd::BorrowedFd<'_>,
    output: &mut impl std::io::Write,
    request: &str,
    timeout: Duration,
) -> Vec<u8> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut reply = Vec::new();
    if output
        .write_all(request.as_bytes())
        .and_then(|()| output.flush())
        .is_err()
    {
        return reply;
    }
    let deadline = std::time::Instant::now() + timeout;
    let mut buf = [0u8; 1024];
    while !crate::logic::platform::has_device_attributes(&reply) {
        let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) else {
            break;
        };
        let wait = Timespec {
            tv_sec: left.as_secs() as _,
            tv_nsec: left.subsec_nanos() as _,
        };
        let mut fds = [PollFd::new(&input, PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Ok(0) => break,
            Ok(_) => match rustix::io::read(input, &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => reply.extend_from_slice(&buf[..n]),
            },
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => break,
        }
    }
    reply
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::AsFd;
    use std::time::Instant;

    #[test]
    fn test_ask_on_writes_request_and_reads_until_device_attributes() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"\x1bP>|iTerm2 3.6.9\x1b\\").unwrap();
        writer.write_all(b"\x1b[?62;4c").unwrap();
        let mut output = Vec::new();
        let started = Instant::now();
        let reply = ask_on(
            reader.as_fd(),
            &mut output,
            "\x1b[>q\x1b[c",
            Duration::from_secs(5),
        );
        assert_eq!(output, b"\x1b[>q\x1b[c");
        assert_eq!(reply, b"\x1bP>|iTerm2 3.6.9\x1b\\\x1b[?62;4c");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "no wait after the answer"
        );
        drop(writer);
    }

    #[test]
    fn test_ask_on_stops_at_timeout_without_device_attributes() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"\x1bP>|kit").unwrap();
        let started = Instant::now();
        let reply = ask_on(
            reader.as_fd(),
            &mut Vec::new(),
            "\x1b[c",
            Duration::from_millis(150),
        );
        let elapsed = started.elapsed();
        assert_eq!(reply, b"\x1bP>|kit");
        assert!(elapsed >= Duration::from_millis(150), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
        drop(writer);
    }

    #[test]
    fn test_keep_mode_on_restores_a_mode_the_query_changed() {
        use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
        use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
        let main = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&main).unwrap();
        unlockpt(&main).unwrap();
        let path = ptsname(&main, Vec::new()).unwrap();
        let terminal = rustix::fs::open(
            path.as_c_str(),
            rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NOCTTY,
            rustix::fs::Mode::empty(),
        )
        .unwrap();
        let echoes = || {
            let mode = tcgetattr(&terminal).unwrap();
            mode.local_modes.contains(LocalModes::ECHO)
        };
        assert!(echoes());

        let result = keep_mode_on(terminal.as_fd(), || {
            let mut raw = tcgetattr(&terminal).unwrap();
            raw.make_raw();
            tcsetattr(&terminal, OptionalActions::Now, &raw).unwrap();
            assert!(!echoes());
            7
        });

        assert_eq!(result, 7);
        assert!(echoes());
    }

    #[test]
    fn test_ask_on_stops_when_input_closes() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"partial").unwrap();
        drop(writer);
        let started = Instant::now();
        let reply = ask_on(
            reader.as_fd(),
            &mut Vec::new(),
            "\x1b[c",
            Duration::from_secs(5),
        );
        assert_eq!(reply, b"partial");
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
