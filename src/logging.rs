//! Log-filter construction for the optional file logger.
//!
//! Split out of `main.rs` so the `RUST_LOG` precedence rule is reachable from
//! the fast-tier tests: `main.rs` is the binary, and integration tests link the
//! library only.

use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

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

/// Whether a `DOT_AGENT_DECK_LOG` value asks for the default `deck.log` in the
/// state directory (empty or `1`) rather than a path of the user's own.
pub fn is_default_log_value(value: &str) -> bool {
    value.is_empty() || value == "1"
}

/// The size limit for a log: [`DECK_LOG_MAX_BYTES`] for the default `deck.log`,
/// and none (`u64::MAX`) for a file the user named, which is never rotated.
pub fn max_bytes_for(is_default: bool) -> u64 {
    if is_default {
        DECK_LOG_MAX_BYTES
    } else {
        u64::MAX
    }
}

/// The writer behind the default `deck.log`: appends to an already opened
/// file and, at the first write after that file has reached `max` bytes,
/// moves it to `<path>.1` (replacing the old one) and carries on in a fresh
/// file.
///
/// The size is checked before a write and the whole buffer then goes into the
/// file, so the event that crosses the limit lands whole in the older file,
/// which can end over `max` by up to one event. This takes the log formatter to
/// hand each event to the writer in one `write_all`, which nothing here
/// enforces; given that, it takes a short write (a signal or a full disk) to
/// split an event between the two files. Each process that
/// logs to the file (the TUI, the daemon, each `wrap` process and the hooks
/// installer) rotates on its own, so one process can replace the older file
/// early. After one failed rotation or reopen (for instance `<path>.1` is a
/// directory, or the path became a symlink) this writer stops trying, writes
/// one note into the log, and keeps appending to the file it holds, so the
/// limit no longer holds for this process. That file is `<path>.1` when the
/// move succeeded and the reopen failed, and it is deleted when another process
/// rotates again.
///
/// Rotation and the open flags (`O_NOFOLLOW`, `O_NONBLOCK`, mode `0600`) are
/// `hook.log`'s own, from [`crate::hook_log`]. The state directory's mode is
/// checked once, at startup, not at each rotation. `path` is stored as given:
/// a relative `DOT_AGENT_DECK_STATE_DIR` is resolved against the working
/// directory at each rotation.
pub struct RotatingLogWriter {
    path: PathBuf,
    max: u64,
    file: Mutex<File>,
    rotation_failed: AtomicBool,
}

impl RotatingLogWriter {
    pub fn new(path: PathBuf, max: u64, file: File) -> Self {
        Self {
            path,
            max,
            file: Mutex::new(file),
            rotation_failed: AtomicBool::new(false),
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
        if !self.rotation_failed.load(Ordering::Relaxed)
            && file.metadata().is_ok_and(|m| m.len() >= self.max)
        {
            // Two processes may both find the file full; the second rename can
            // then replace the older file with a nearly empty one, which is
            // accepted for a best-effort log (as in `hook_log`).
            let outcome = crate::hook_log::rotate_if_full(&self.path, self.max)
                .and_then(|()| crate::hook_log::open_append(&self.path));
            match outcome {
                Ok(fresh) => *file = fresh,
                Err(e) => {
                    self.rotation_failed.store(true, Ordering::Relaxed);
                    // One buffer, so another process's line can land in the
                    // middle of the note only after a short write.
                    let note = format!("log rotation failed ({e}); not retrying in this process\n");
                    let _ = file.write_all(note.as_bytes());
                }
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

    #[test]
    fn deck_log_stops_retrying_after_a_failed_rotation() {
        let dir = crate::test_temp::tempdir().expect("create log directory");
        let path = dir.path().join("deck.log");
        let rotated = dir.path().join("deck.log.1");
        // A directory in the way makes the rename fail.
        std::fs::create_dir(&rotated).expect("plant directory");
        let file = crate::hook_log::open_append(&path).expect("open deck.log");
        let writer = RotatingLogWriter::new(path.clone(), 16, file);

        (&writer).write_all(b"0123456789abcdef").expect("fill");
        (&writer).write_all(b"next\n").expect("write past limit");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("log rotation failed"), "one note: {text}");

        // With the obstacle gone a retry would now succeed; it must not happen.
        std::fs::remove_dir(&rotated).expect("remove directory");
        (&writer).write_all(b"more\n").expect("write again");
        assert!(!rotated.exists(), "no second attempt after a failure");
        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(text.matches("log rotation failed").count(), 1);
        assert!(text.ends_with("next\nmore\n"));
    }

    #[test]
    fn deck_log_two_writers_on_one_file_stay_bounded_and_lose_no_line() {
        let dir = crate::test_temp::tempdir().expect("create log directory");
        let path = dir.path().join("deck.log");
        let rotated = dir.path().join("deck.log.1");
        // Two writers with their own handles stand in for two processes.
        let a = RotatingLogWriter::new(
            path.clone(),
            64,
            crate::hook_log::open_append(&path).expect("open a"),
        );
        let b = RotatingLogWriter::new(
            path.clone(),
            64,
            crate::hook_log::open_append(&path).expect("open b"),
        );
        // Nine 10-byte lines, alternating. After line 7 the file holds 70
        // bytes: B rotates at line 8, and A, whose handle still points at the
        // moved file, only reopens at line 9 without a second rename.
        let mut all = Vec::new();
        for n in 1..=9 {
            let line = format!("line-{n:04}\n").into_bytes();
            assert_eq!(line.len(), 10, "each line is 10 bytes");
            if n % 2 == 1 {
                (&a).write_all(&line).expect("a writes");
            } else {
                (&b).write_all(&line).expect("b writes");
            }
            all.extend_from_slice(&line);
        }
        let old = std::fs::read(&rotated).expect("read .1");
        let live = std::fs::read(&path).expect("read live");
        assert_eq!([old.clone(), live.clone()].concat(), all, "no line lost");
        assert_eq!(old.len(), 70, "one rotation, at the first full write");
        assert_eq!(live.len(), 20);
    }

    #[test]
    fn deck_log_refuses_a_symlink_planted_after_a_rotation() {
        let dir = crate::test_temp::tempdir().expect("create log directory");
        let path = dir.path().join("deck.log");
        let target = dir.path().join("elsewhere");
        std::fs::write(&target, b"").expect("create target");
        let file = crate::hook_log::open_append(&path).expect("open deck.log");
        let writer = RotatingLogWriter::new(path.clone(), 16, file);

        (&writer).write_all(b"0123456789abcdef").expect("fill");
        (&writer).write_all(b"next\n").expect("first rotation");
        // Swap the fresh file for a symlink, then fill the handle again.
        std::fs::remove_file(&path).expect("remove live file");
        std::os::unix::fs::symlink(&target, &path).expect("plant symlink");
        (&writer).write_all(b"0123456789a").expect("refill");
        (&writer).write_all(b"more\n").expect("write past limit");

        assert_eq!(
            std::fs::read(&target).expect("read target"),
            b"",
            "the reopen must not follow the symlink"
        );
    }

    #[test]
    fn deck_log_limit_is_ten_mib_by_default_and_none_for_a_named_file() {
        for default in ["", "1"] {
            assert!(is_default_log_value(default));
            assert_eq!(
                max_bytes_for(is_default_log_value(default)),
                10 * 1024 * 1024
            );
        }
        for named in ["0", "/tmp/x.log", "~/my-debug.log", "11"] {
            assert!(!is_default_log_value(named));
            assert_eq!(max_bytes_for(is_default_log_value(named)), u64::MAX);
        }
    }
}
