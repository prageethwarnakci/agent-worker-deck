//! Experimental feature flag (PRD #139).
//!
//! A single boolean — `experimental` — gates **only user-visible surfaces**
//! introduced by in-flight work. Off by default. Opt-in via the
//! `[features]` table in the project `.dot-agent-deck.toml` or the
//! `DOT_AGENT_DECK_EXPERIMENTAL` env var (env wins, OQ3). The TUI and the
//! daemon each read the flag independently from the same source of truth (the
//! project's file); see [`init_and_watch`]. The desktop app reads it from its
//! own environment and resolves no project; see [`init_from_process_env`].
//!
//! ## Gating convention (CLAUDE.md #9 / PRD #139 M3.2)
//!
//! Each gated surface declares ONE wrapper function here — e.g.
//! [`show_experimental_footer`] — and every call site reads
//! `if features::show_<name>() { … }`. The flag is a *presentation* switch:
//! gate at the user-visible seam (render / input-binding) only, never branch
//! business logic on it. When a feature graduates, `grep show_<name>` finds
//! every site for a mechanical removal.

use std::sync::{Arc, Once, OnceLock, RwLock};

use serde::Deserialize;

/// The `[features]` table from `.dot-agent-deck.toml`. A single boolean,
/// off by default. `Copy` is required by the reload test, which snapshots
/// the shared value with `*shared.read().unwrap()`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Features {
    /// Master gate for in-flight experimental surfaces. Off by default.
    pub experimental: bool,
}

impl Features {
    /// Per-test constructor (PRD #139 M4.2): build a `Features` with the
    /// experimental flag forced to `experimental`.
    pub fn test_with(experimental: bool) -> Self {
        Self { experimental }
    }
}

/// The process-global shared `Features` (OQ2: a single
/// `Arc<RwLock<Features>>` per process). Lazily initialized to the default
/// (experimental = OFF) so a read before startup wiring is well-defined.
static SHARED: OnceLock<Arc<RwLock<Features>>> = OnceLock::new();

fn shared_cell() -> &'static Arc<RwLock<Features>> {
    SHARED.get_or_init(|| Arc::new(RwLock::new(Features::default())))
}

/// A clone of the process-global shared handle (OQ2). The watcher thread
/// holds one of these to read the current value; reloaded values are applied
/// through [`install`] so there is a single write path.
pub fn shared() -> Arc<RwLock<Features>> {
    shared_cell().clone()
}

/// Snapshot of the current process-global `Features`.
pub fn current() -> Features {
    *shared_cell().read().unwrap_or_else(|e| e.into_inner())
}

/// The single apply path used by BOTH [`set_for_test`] (tests / synthetic
/// reload events) and the real file watcher ([`init_and_watch`]), so
/// production and test reloads exercise the exact same code (PRD #139 M2.1).
fn install(features: Features) {
    *shared_cell().write().unwrap_or_else(|e| e.into_inner()) = features;
}

/// Test / reload injection seam (PRD #139 M4.2): force the process-global
/// shared `Features` to `features`. The real watcher updates via this same
/// apply path ([`install`]).
pub fn set_for_test(features: Features) {
    install(features);
}

/// Read the master experimental flag from the process-global shared value.
pub fn experimental_enabled() -> bool {
    current().experimental
}

/// Production wrapper for the throwaway gated dashboard footer (PRD #139
/// M4.1). One wrapper per feature (CLAUDE.md #9): gate at the user-visible
/// seam, read the shared flag here, and keep `experimental_enabled()` checks
/// out of implementation code.
pub fn show_experimental_footer() -> bool {
    experimental_enabled()
}

/// Production wrapper for the desktop overview's **Fleet** mode (PRD #2557),
/// gated at the maintainer's explicit request (the PRD's header and its
/// 2026-11-28 decision). One wrapper per surface (CLAUDE.md #9) so `grep
/// show_desktop_fleet_view` finds every gate at graduation — see the
/// `graduate-fleet-view` issue, which also removes Cards. A presentation
/// switch read in the desktop process and carried to the webview by the
/// desktop crate's `desktop_features` command: the daemon's fleet-view
/// requests and data are not gated.
pub fn show_desktop_fleet_view() -> bool {
    experimental_enabled()
}

/// Guards [`init_and_watch`] so the periodic watcher thread is spawned at
/// most once per process (reviewer #4 / audit INFO-3): a second call is a
/// no-op rather than leaking a duplicate poll thread.
static INIT: Once = Once::new();

/// The `.dot-agent-deck.toml` the walk from `launch_dir` passed over on its way
/// to `path`, the file read for `project_dir`, and why. With nothing to read at
/// `path`, any skipped file at or above `launch_dir`; otherwise only one nearer
/// than `project_dir`, since the walk never looked above it.
pub fn skipped_config(
    launch_dir: &std::path::Path,
    project_dir: &std::path::Path,
    path: &std::path::Path,
) -> Option<(std::path::PathBuf, String)> {
    crate::config::skipped_features_config(launch_dir).filter(|(skipped, _)| {
        !path.is_file()
            || skipped
                .parent()
                .is_some_and(|dir| dir != project_dir && dir.starts_with(project_dir))
    })
}

/// The startup warning about the config file `[features]` is read from: there
/// is none, one was skipped, it belongs to another user, or
/// `DOT_AGENT_DECK_FEATURES_CONFIG` or `DOT_AGENT_DECK_EXPERIMENTAL` is ignored
/// because it is not UTF-8.
///
/// `None` otherwise, and with `DOT_AGENT_DECK_EXPERIMENTAL` set to a value the
/// deck reads, since the file does not decide the value then. An override
/// pointing nowhere is silent too: that is a different problem from nobody
/// having written a config.
fn config_warning(
    path: &std::path::Path,
    project_dir: &std::path::Path,
    launch_dir: &std::path::Path,
) -> Option<String> {
    // `var`, not `var_os`, to agree with `config::resolve_features`: a value
    // that is not UTF-8 is ignored there, so the file still decides.
    let experimental_ignored = match std::env::var(crate::config::EXPERIMENTAL_ENV) {
        Ok(_) => return None,
        Err(std::env::VarError::NotUnicode(_)) => Some(format!(
            "{} is not valid UTF-8 and is ignored",
            crate::config::EXPERIMENTAL_ENV
        )),
        Err(std::env::VarError::NotPresent) => None,
    };
    // These paths come from the launch directory or the environment and are
    // printed raw to the terminal, so escape control and bidi characters.
    let shown = |p: &std::path::Path| {
        crate::untrusted_text::escape_control_and_bidi(&p.display().to_string())
    };
    let foreign = foreign_owner_warning(path, &shown(path));
    // `var`, not `var_os`, to agree with `config::features_config_path`.
    let ignored = match std::env::var(FEATURES_CONFIG_ENV) {
        Ok(_) => return join_warnings(experimental_ignored, foreign),
        Err(std::env::VarError::NotUnicode(_)) => Some(format!(
            "{FEATURES_CONFIG_ENV} is not valid UTF-8 and is ignored"
        )),
        Err(std::env::VarError::NotPresent) => None,
    };
    let skipped = skipped_config(launch_dir, project_dir, path)
        .map(|(skipped, why)| format!("skipped {}: {why}", shown(&skipped)));
    let found = if path.is_file() {
        let skipped = skipped.map(|skipped| {
            format!(
                "{skipped}; experimental flags are read from {}",
                shown(path)
            )
        });
        join_warnings(skipped, foreign)
    } else {
        let reason = match skipped {
            Some(skipped) => skipped,
            None => format!(
                "no {} found in {} or any ancestor directory",
                crate::project_config::CONFIG_FILE_NAME,
                shown(project_dir),
            ),
        };
        Some(format!(
            "{reason}; experimental flags default to OFF. This run reads only {}: a config \
             created elsewhere takes effect after a restart",
            shown(path),
        ))
    };
    join_warnings(join_warnings(experimental_ignored, ignored), found)
}

/// What to say when the file at `path`, written `shown`, belongs to another
/// user: that the flags are read from it, or that it could not be read. `None`
/// for a file of our own, and for a target that is not a regular file, such as
/// `/dev/null`, which holds nothing to read.
fn foreign_owner_warning(path: &std::path::Path, shown: &str) -> Option<String> {
    use crate::config::FeaturesFileOutcome as Outcome;
    if !crate::config::features_file_is_foreign(path) {
        return None;
    }
    let what = match crate::config::describe_features_file(path) {
        Outcome::Parsed | Outcome::Malformed => "experimental flags are read from it",
        Outcome::Unreadable | Outcome::Oversized => "it is not read",
        Outcome::NotFound | Outcome::NotRegular => return None,
    };
    Some(format!("{shown} is owned by another user; {what}"))
}

/// Two optional warning parts as one, in order.
fn join_warnings(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first}; {second}")),
        (first, second) => first.or(second),
    }
}

/// Initialize the process-global `Features` from the `[features]` table of
/// the `.dot-agent-deck.toml` in `project_dir` (env override wins), log the
/// startup state and the file it came from (PRD #139 M1.3 / OQ4), and spawn
/// the periodic re-read watcher (PRD #139 M2.1). Called once at startup by
/// BOTH the TUI and the daemon so each process evaluates the flag from the
/// same file. Idempotent: the body runs at most once per process, so a second
/// call cannot spawn a duplicate watcher thread.
///
/// `project_dir` is passed in rather than derived here (issue #577): the
/// caller decides which project the flag belongs to, exactly as every other
/// config read takes the directory it was handed
/// ([`crate::project_config::load_project_config`]). `launch_dir` is where the
/// walk to it started, so that a config skipped on the way is named.
///
/// Returns the startup warnings about the config file, so the TUI can print them
/// before it enters the alternate screen; each is also logged. Empty when there
/// is nothing to say, and on every call after the first.
pub fn init_and_watch(project_dir: &std::path::Path, launch_dir: &std::path::Path) -> Vec<String> {
    let mut warnings = Vec::new();
    INIT.call_once(|| {
        let path = crate::config::features_config_path(project_dir);
        let resolved = crate::config::resolve_features(crate::config::load_features_file(
            &path,
            Features::default(),
        ));
        install(resolved);
        // Name the file the value came from (issue #577): when the flag
        // resolves OFF because the deck is reading a `.dot-agent-deck.toml`
        // that isn't the one the operator edited — or one that does not exist
        // — the symptom is otherwise indistinguishable from the gated feature
        // having been removed, with nothing in the log to tell them apart.
        tracing::info!(
            "experimental flag: {} (from {})",
            if resolved.experimental { "ON" } else { "OFF" },
            path.display()
        );
        if let Some(message) = config_warning(&path, project_dir, launch_dir) {
            tracing::warn!("{message}");
            warnings.push(message);
        }
        spawn_watcher(path);
    });
    warnings
}

/// Initialize the process-global `Features` for the **desktop app** (issue
/// #1198) from this process's own environment alone: the file named outright
/// by `DOT_AGENT_DECK_FEATURES_CONFIG`, if it is set, and then the
/// `DOT_AGENT_DECK_EXPERIMENTAL` override, which wins exactly as it does for
/// [`init_and_watch`]. Neither set is the default, OFF.
///
/// **It takes no project directory and resolves none**, and that is the whole
/// reason it is not [`init_and_watch`]. The TUI and the daemon run in a
/// project and walk up from their launch directory to find it; the desktop
/// does not — PRD #819 removed its client-side project guesses, and the
/// desktop crate's linkage-check rule 12 forbids `std::env::current_dir` there
/// — because the project an agent runs in lives on the daemon's filesystem,
/// which for a remote deck is another machine, and a Finder-launched app's
/// working directory is `/` anyway. The named file is read with the same
/// guards as every other features read ([`crate::config::load_features_file`]:
/// a regular file, at most 64 KiB, parse errors keep the default) and is never
/// used as a starting point for a walk.
///
/// **Read once, with no watcher.** The webview asks for the surfaces once at
/// startup, so a live reload would change a value nothing reads again; the
/// flag changes when the app restarts. Shares [`init_and_watch`]'s `Once`, so
/// whichever runs first wins and the other is a no-op — a process calls one or
/// the other, never both.
pub fn init_from_process_env() {
    INIT.call_once(|| {
        // `var`, not `var_os`, to read the variable exactly as
        // `config::features_config_path` does for the TUI and the daemon.
        let named = std::env::var(FEATURES_CONFIG_ENV)
            .ok()
            .map(std::path::PathBuf::from);
        let from_file = named.as_deref().map_or_else(Features::default, |path| {
            crate::config::load_features_file(path, Features::default())
        });
        let resolved = crate::config::resolve_features(from_file);
        install(resolved);
        tracing::info!(
            "experimental flag: {} (from {})",
            if resolved.experimental { "ON" } else { "OFF" },
            named.as_deref().map_or_else(
                || format!("the environment; {FEATURES_CONFIG_ENV} is not set"),
                |path| path.display().to_string()
            )
        );
    });
}

/// The variable naming the `.dot-agent-deck.toml` whose `[features]` table the
/// flag is read from, outright. [`crate::config::features_config_path`] honours
/// it for the TUI and the daemon; [`init_from_process_env`] is the desktop's
/// only file source.
const FEATURES_CONFIG_ENV: &str = "DOT_AGENT_DECK_FEATURES_CONFIG";

/// Periodic re-read watcher (OQ1). The deck has no existing config-reload
/// file watcher and `notify` is not a dependency, so — per the PRD's
/// "no new third-party crate dependencies" success criterion — this is a
/// ~2s polling fallback rather than an event-driven watcher. On each tick it
/// re-resolves the flag (file value, then env override wins) and, on a
/// change, applies it through the same [`install`] path `set_for_test` uses,
/// with no process restart. Partial-write tolerance: the loader keeps the
/// previous value on a parse error, and a ~200ms re-read settles a save
/// caught mid-write before applying.
fn spawn_watcher(path: std::path::PathBuf) {
    let handle = shared();
    // Greptile P2: surface a spawn failure instead of silently discarding it.
    // If the OS refuses the thread (e.g. thread-limit), live config reload is
    // disabled for the process lifetime; without this log the operator would
    // have no signal that the documented ~2s reload simply isn't running. The
    // loop below is infinite and poison-safe (lock errors are recovered via
    // `into_inner`), so a started thread never exits or panics on its own —
    // the spawn call is the only failure point worth reporting.
    let spawn_result = std::thread::Builder::new()
        .name("dad-features-watch".to_string())
        .spawn(move || {
            let poll = std::time::Duration::from_secs(2);
            let debounce = std::time::Duration::from_millis(200);
            let mut last = *handle.read().unwrap_or_else(|e| e.into_inner());
            loop {
                std::thread::sleep(poll);
                let candidate =
                    crate::config::resolve_features(crate::config::load_features_file(&path, last));
                if candidate == last {
                    continue;
                }
                // A config save can be a multi-write (truncate then write), so
                // the first read may catch a half-written file. Wait ~200ms and
                // re-read; apply the settled value. The loader already keeps
                // `last` on a parse error, so a mid-write read never clobbers
                // the live flag.
                std::thread::sleep(debounce);
                let settled =
                    crate::config::resolve_features(crate::config::load_features_file(&path, last));
                if settled != last {
                    // Reviewer #1: apply through the single write path so the
                    // "single apply path" contract on `install`/`set_for_test`
                    // is literally true (the watcher no longer writes the lock
                    // directly).
                    install(settled);
                    tracing::info!(
                        "experimental flag: {} (reloaded)",
                        if settled.experimental { "ON" } else { "OFF" }
                    );
                    last = settled;
                }
            }
        });
    if let Err(err) = spawn_result {
        tracing::warn!(
            "failed to spawn experimental-flag watcher thread: {err}; \
             live config reload is disabled for this process"
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{config_warning, foreign_owner_warning, skipped_config};
    use std::path::Path;

    /// A config nearer than the one read, which the walk passed over, is named
    /// by the startup warning and by `features status`'s source of it.
    #[test]
    fn a_skipped_nearer_config_is_reported_beside_the_one_read() {
        let root = crate::test_temp::tempdir().expect("create project");
        let project = root.path();
        let launch = project.join("child");
        let name = crate::project_config::CONFIG_FILE_NAME;
        let path = project.join(name);
        std::fs::write(&path, "[features]\n").expect("write config");
        // A directory by that name is one the walk skips.
        std::fs::create_dir_all(launch.join(name)).expect("plant directory");

        let (skipped, why) = skipped_config(&launch, project, &path).expect("skipped");
        assert_eq!(skipped, launch.join(name));
        assert_eq!(why, "it is not a regular file");
        assert_eq!(skipped_config(project, project, &path), None);
        // With either variable set the warning has other rules.
        if std::env::var_os(crate::config::EXPERIMENTAL_ENV).is_none()
            && std::env::var_os(super::FEATURES_CONFIG_ENV).is_none()
        {
            let warning = config_warning(&path, project, &launch).expect("a warning");
            assert!(warning.starts_with("skipped "), "{warning}");
            assert!(
                warning.contains("experimental flags are read from"),
                "{warning}"
            );
        }
    }

    /// Another user's file that cannot be loaded is said not to be read.
    /// Skipped where the machine holds no such root-owned file, and as root.
    #[test]
    fn an_unloadable_foreign_file_is_said_not_to_be_read() {
        if crate::platform::paths::current_uid() == 0 {
            return;
        }
        let said = Some("x is owned by another user; it is not read");
        // Over the loader's size cap: the system certificate bundle.
        let oversized = ["/etc/ssl/certs/ca-certificates.crt", "/etc/ssl/cert.pem"]
            .into_iter()
            .map(Path::new)
            .find(|path| std::fs::metadata(path).is_ok_and(|m| m.len() > 64 * 1024));
        // No permission to open: the password hashes.
        let unreadable = ["/etc/shadow", "/etc/master.passwd"]
            .into_iter()
            .map(Path::new)
            .find(|path| path.is_file() && std::fs::File::open(path).is_err());
        for path in [oversized, unreadable].into_iter().flatten() {
            assert_eq!(
                foreign_owner_warning(path, "x").as_deref(),
                said,
                "{}",
                path.display()
            );
        }
    }

    /// Only a file that is read is announced as read: `/dev/null` belongs to
    /// root and is not a regular file, so nothing is said about it.
    #[test]
    fn only_a_readable_foreign_file_is_said_to_be_read() {
        assert_eq!(foreign_owner_warning(Path::new("/dev/null"), "x"), None);
        // `/etc/passwd` is root's and readable; as root it is our own.
        if crate::platform::paths::current_uid() != 0 {
            assert_eq!(
                foreign_owner_warning(Path::new("/etc/passwd"), "x").as_deref(),
                Some("x is owned by another user; experimental flags are read from it")
            );
        }
    }
}
