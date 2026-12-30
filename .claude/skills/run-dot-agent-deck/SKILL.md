---
name: run-dot-agent-deck
description: Run, build, smoke-test, and screenshot the dot-agent-deck binary against an isolated sandbox. Use when asked to "run dot-agent-deck", "launch the TUI", "take a screenshot of the dashboard", "verify the CLI smoke", or "test a change locally" against the dot-agent-deck binary.
---

# Run dot-agent-deck

`dot-agent-deck` is a Rust TUI/CLI that orchestrates terminal agent sessions: a `ratatui` dashboard talking over Unix-socket protocols to a `portable-pty`-spawned daemon. Day-to-day driving lives in `.claude/skills/run-dot-agent-deck/driver.sh` — it shells out the binary against a fresh tempdir sandbox (so it does NOT attach to the developer's real daemon and render their actual workflow), captures the dashboard with tmux, and verifies clean shutdown.

All paths are relative to the repo root.

## Why a sandbox

`dot-agent-deck` binds Unix sockets and `flock`s lock files at user-global paths (`$XDG_RUNTIME_DIR/dot-agent-deck/*`, fallback `$HOME/.cache/dot-agent-deck/`). If you launch the TUI without redirecting these:

- It attaches to your already-running daemon and shows your real Claude sessions in the dashboard (verified — it picked mine up).
- Or it contends on your daemon's lock files and fails to start.
- `hooks install` rewrites your shell rc files.

The driver redirects every relevant env var (`DOT_AGENT_DECK_SOCKET`, `DOT_AGENT_DECK_ATTACH_SOCKET`, `DOT_AGENT_DECK_LOCK_DIR`, `DOT_AGENT_DECK_STATE_DIR`, `DOT_AGENT_DECK_CONFIG`, `DOT_AGENT_DECK_SESSION`, plus `HOME`, `XDG_RUNTIME_DIR`, `XDG_STATE_HOME`) into a fresh tempdir per run, so the smoke is hermetic. It also unsets inherited `DOT_AGENT_DECK_*`, `OTEL_*`, `BASH_ENV`, `ENV`, `ZDOTDIR` and agent config-home variables, and runs the TUI on a tmux server of its own: a session on an already running server would get that server's environment, not the sandbox's.

## Prerequisites

- `tmux` on `PATH` (the driver captures the dashboard with it). The devbox shell does not provide it, so install it with your system's package manager (`brew install tmux`, `apt-get install -y tmux`).
- The Rust toolchain the devbox shell pins (`devbox.json`); outside devbox, a `rustup` toolchain at least the workspace's `rust-version` (`Cargo.toml`). No other system libraries are needed — the binary statically links `vt100`, `portable-pty`, `crossterm`, etc.

## Build

```bash
cargo build --release
```

Release build because the TUI's render path benefits — debug builds visibly stutter. Optimized build takes ~25 s clean, ~1 s incremental.

## Run (agent path) — driver.sh

```bash
./.claude/skills/run-dot-agent-deck/driver.sh all
```

Subcommands:

- `cli` — non-interactive surface only: `--version`, `--help`, `init`, `validate`. ~0.1 s. Right for PRs that touch the CLI or config-loading code paths.
- `tui` — launches the dashboard under tmux, waits for first paint, saves a `capture-pane` screenshot, chooses **Stop** in the `Ctrl+C` quit dialog (`Down`, `Enter`), verifies the tmux session ends and that no daemon is left.
- `all` — both, in order. Default.

Output of a clean run:

```
== CLI smoke ==
dot-agent-deck 0.25.0
Created ./.dot-agent-deck.toml
Config is valid.
   init + validate OK in sandbox project
== TUI smoke ==
   screenshot (40 lines):
   ... 40 screenshot lines ...
   TUI exited cleanly
   daemon stopped
OK
```

The screenshot is taken in the run's own private directory, which the script removes on exit, and its text is printed; set `DAD_SCREENSHOT=<path>` to keep a copy. A clean sandbox shows:

```
                                   No active agents. Press Ctrl+n to create an agent.

...

[Back to Pane Ctrl+D] [New Pane Ctrl+N] [Close Ctrl+W] [Help ?] [Quit Ctrl+C] [Filter /]
[Rename r] [Generate g] [Scheduled Tasks s]
```

The bottom rows are the persistent button bar (it replaced the old `Ctrl+n: new  Ctrl+w: close …` status-bar legend), and it is mode-aware: the capture above is command mode, so the first button reads `[Back to Pane Ctrl+D]` and `[Close Ctrl+W]` is live. Inside a pane the first reads `[Command Mode Ctrl+D]` and `[Close Ctrl+W]` is dimmed, because `Ctrl+W` closes only from command mode. On a narrow terminal the bar wraps to more rows rather than dropping buttons.

On a fresh sandbox with an agent CLI on `PATH`, the deck installs that agent's hooks at start and its message covers the button bar for a while.

`No active agents` is the signal that the sandbox is isolated — a non-isolated run would render whatever agents your real daemon knows about.

Override the binary path with `DAD_BIN=...` to smoke an alternate build (e.g. `target/debug/dot-agent-deck` for faster iteration).

## Run (human path)

```bash
./target/release/dot-agent-deck
```

Opens the dashboard against the user's REAL state — useful only as the developer running on a workstation with `hooks install`'d agent hooks. Useless headless. The driver above is the agent path.

## Test

Gate before commit with `cargo fmt --check`, the clippy command in [CLAUDE.md](../../../CLAUDE.md) rule 2 and `cargo xtask linkage-check`. `cargo xtask affected-checks` (without `--run`) only prints which gates and tests a change needs; the tests themselves run in CI, not on this machine (rule 5). For a code change CI runs `cargo nextest run --workspace --exclude dot-agent-deck-desktop`, so the `xtask/*` members' tests are covered too. That tier covers the daemon protocol, PTY orchestration, delegate dispatch and F12 reattach paths, so most PRs that touch internals are verified by it, not by the driver. The driver is for the TUI/CLI surface and the screenshot artifact.

## Gotchas

- **The dashboard renders YOUR sessions if you skip the sandbox.** The first time I launched the TUI without env-var overrides, it attached to my own running daemon and showed my live Claude pane inside its own pane. That's how I noticed the isolation problem. Always go through `driver.sh`.
- **`Ctrl+C` doesn't quit — it opens a confirm dialog.** The dialog has `Detach / Stop / Cancel`. `Detach` is preselected, so a bare `Enter` leaves the daemon running; `Down`, `Enter` chooses `Stop`. The driver waits for the dialog and pauses 0.5 s between `Down` and `Enter`, because back-to-back sends drop one.
- **Don't run two `driver.sh` invocations concurrently from the same shell.** Each gets its own tempdir, but they share `$$` (which seeds the tmux session name suffix in the script). Use separate shells if you need parallel smokes.
- **Commands with embedded double quotes break `.dot-agent-deck.toml` basic strings silently** — the TOML parser returns an error and the role lookup falls through to "no respawn" with no visible signal in the TUI. Use TOML basic strings with `\"` escapes, or single-quote the TOML value if the shell command contains no `'`. The F12 e2e test in `tests/orchestration_delegate.rs` documents this.
- **TUI may not exit cleanly under tmux smaller than ~24×80.** The quit dialog needs several rows; on a tiny pane the dialog clips and the Enter doesn't land on the focused button. The driver uses 120×40.

## Troubleshooting

| Symptom | Fix |
|---|---|
| `binary not found at .../target/release/dot-agent-deck` | `cargo build --release` first; driver intentionally does not auto-build (separates "build broke" from "binary broke"). |
| `TUI did not render within 8s` | The dashboard's first frame depends on the daemon coming up. Increase the timeout, or run `target/release/dot-agent-deck` under `RUST_LOG=debug` outside the driver to see what's stuck. |
| `Ctrl+C did not open the quit dialog` or `TUI did not exit after choosing Stop` | Check the dumped `capture-pane`. |
| `daemon still running after Stop` | The quit dialog's options or their order changed, or the daemon failed to shut down. |
| `Address already in use` from socket bind | Every driver run starts in a fresh sandbox, so the socket is not left over from an earlier driver run: something else is bound to the same socket path, or a daemon from this run is still alive. Stop that process by its own pid, and never remove anything under `$XDG_RUNTIME_DIR/dot-agent-deck` from an ordinary shell, which belongs to the real deck. By the time you read the message the driver's `trap` has already removed its tempdir. |
| `daemon did not answer after Stop, so it is not confirmed stopped` | The daemon gave no answer to `daemon status` after the Stop choice, which does not show that it exited. Check by hand whether the sandbox daemon is still running and stop it by its pid; the driver has already removed its tempdir by the time you read this message. |
| `hooks install` modified my shell rc files | You ran `dot-agent-deck hooks install` without sandboxing. Restore from git or undo manually. The driver never runs `hooks install`. |
