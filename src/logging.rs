//! Log-filter construction for the optional file logger.
//!
//! Split out of `main.rs` so the `RUST_LOG` precedence rule is reachable from
//! the fast-tier tests: `main.rs` is the binary, and integration tests link the
//! library only.

use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

/// The crate-level verbosity the deck applies when the user has not asked for
/// something else. Three subsystems log under targets of their own rather
/// than the crate's module paths, and the user troubleshooting page sends
/// readers to their info lines (`doorbell off`, `doorbell attempt`,
/// `pane release`, `pane input mode refused`), so they are named here too.
const CRATE_DEFAULT: &str =
    "dot_agent_deck=info,doorbell=info,pane_release=info,pane_input_mode=info";

/// The verbosity everything *else* — dependency crates — is held to. This
/// restates the default directive [`EnvFilter::from_default_env`] installs when
/// `RUST_LOG` is unset, which is what the deck used to get for free and now has
/// to name, because the assembled directive string is never empty.
const DEPENDENCY_FLOOR: &str = "error";

/// Build the `EnvFilter` for the file logger from a raw `RUST_LOG` value
/// (`None` when unset).
///
/// Issue #605: the deck's defaults go in FIRST and the user's `RUST_LOG` is
/// layered on top, which is the precedence users expect. The obvious spelling —
/// `EnvFilter::from_default_env().add_directive("dot_agent_deck=info")` — has it
/// backwards: `add_directive` *replaces* an equally-specific directive, so a
/// user's `RUST_LOG=dot_agent_deck=debug` was silently discarded and only more
/// specific targets such as `dot_agent_deck::daemon=debug` survived. Same
/// parser, same replacement rule, opposite order: the user now wins.
pub fn env_filter(rust_log: Option<&str>) -> EnvFilter {
    // An unset or empty `RUST_LOG` leaves a trailing empty segment, which the
    // parser drops. Lossy, exactly as `from_default_env` was: one malformed
    // directive warns on stderr and is skipped rather than taking logging down.
    EnvFilter::new(format!(
        "{DEPENDENCY_FLOOR},{CRATE_DEFAULT},{}",
        rust_log.unwrap_or_default()
    ))
}

/// [`env_filter`] reading `RUST_LOG` from the process environment.
pub fn env_filter_from_env() -> EnvFilter {
    env_filter(std::env::var("RUST_LOG").ok().as_deref())
}

/// The size at which the default `deck.log` moves to `deck.log.1`.
pub const DECK_LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// The writer behind the default `deck.log`: appends to an already opened
/// file and, once that file has reached `max` bytes, moves it to `<path>.1`
/// (replacing the old one) and carries on in a fresh file, so one process
/// leaves at most about `2 * max` bytes (each process rotates on its own). Rotation and the open flags (`O_NOFOLLOW`,
/// `O_NONBLOCK`, mode `0600`) are `hook.log`'s own, from [`crate::hook_log`].
pub struct RotatingLogWriter {
    path: PathBuf,
    max: u64,
    file: Mutex<File>,
}

impl RotatingLogWriter {
    pub fn new(path: PathBuf, max: u64, file: File) -> Self {
        Self {
            path,
            max,
            file: Mutex::new(file),
        }
    }
}

impl Write for &RotatingLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The size is read from the open file, so another process that appends
        // to the same log (the TUI and the daemon share one) is counted.
        if file.metadata().is_ok_and(|m| m.len() >= self.max) {
            // Two processes may both find the file full; the second rename can
            // then replace the older file with a nearly empty one, which is
            // accepted for a best-effort log (as in `hook_log`).
            crate::hook_log::rotate_if_full(&self.path, self.max);
            if let Ok(fresh) = crate::hook_log::open_append(&self.path) {
                *file = fresh;
            }
        }
        file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for RotatingLogWriter {
    type Writer = &'a RotatingLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        self
    }
}

#[cfg(all(test, unix))]
mod rotation_tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt as _;

    #[test]
    fn deck_log_rotates_to_one_dot_one_at_the_limit() {
        let dir = crate::test_temp::tempdir().expect("create log directory");
        let path = dir.path().join("deck.log");
        let rotated = dir.path().join("deck.log.1");
        let file = crate::hook_log::open_append(&path).expect("open deck.log");
        let writer = RotatingLogWriter::new(path.clone(), 16, file);

        (&writer).write_all(b"0123456789abcdef").expect("fill");
        assert!(!rotated.exists(), "not rotated before the next write");
        (&writer).write_all(b"next\n").expect("write past limit");
        assert_eq!(
            std::fs::read(&rotated).expect("read .1"),
            b"0123456789abcdef"
        );
        assert_eq!(std::fs::read(&path).expect("read"), b"next\n");

        // The file holds `next\n` (5 bytes). The writer rotates only when the
        // file is already at or over the 16-byte limit before a write, so the
        // refill must bring it to 16: 5 + 11 = 16 (`0123456789a` is 11 bytes).
        // Then `more\n` finds it full and rotates.
        (&writer).write_all(b"0123456789a").expect("refill");
        (&writer).write_all(b"more\n").expect("rotate again");
        assert_eq!(
            std::fs::read(&rotated).expect("read .1"),
            b"next\n0123456789a"
        );
        assert_eq!(std::fs::read(&path).expect("read"), b"more\n");
    }

    #[test]
    fn deck_log_open_does_not_block_on_a_fifo() {
        let dir = crate::test_temp::tempdir().expect("create log directory");
        let path = dir.path().join("deck.log");
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).expect("path");
        // SAFETY: `c_path` is a valid NUL-terminated string for the call.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::hook_log::open_append(&path).is_err());
        });
        // With no reader, a blocking open never returns; `O_NONBLOCK` refuses.
        let refused = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("opening a FIFO must return, not block");
        assert!(
            refused,
            "a write-only open of a reader-less FIFO is refused"
        );
    }
}
