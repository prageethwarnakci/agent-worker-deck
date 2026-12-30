#!/usr/bin/env bash
# Smoke-test the dot-agent-deck binary against an isolated sandbox.
#
# This script redirects every user-visible state dir to a tempdir so the
# smoke run does NOT attach to the developer's real daemon, render their
# real Claude sessions, or contend on their lock files. Without these
# overrides the TUI you launch picks up live sessions via the global
# hook socket — what you'd see is the user's actual workflow, not a
# clean smoke.
#
# Subcommands:
#   cli   — non-interactive CLI surface (version, help, init, validate)
#   tui   — launch the dashboard under tmux, capture-pane → screenshot,
#           choose Stop in the Ctrl+C quit dialog, verify that the TUI
#           exited and that no daemon is left.
#   all   — both, in order. Default.
#
# Env overrides:
#   DAD_BIN         path to the dot-agent-deck binary
#                   (default: $PWD/target/release/dot-agent-deck)
#   DAD_SCREENSHOT  where to copy the TUI capture-pane snapshot to
#                   (default: none; it stays in a private directory that is
#                   removed on exit, and its text is printed instead)
set -euo pipefail

BIN="${DAD_BIN:-$PWD/target/release/dot-agent-deck}"
if [[ ! -x "$BIN" ]]; then
  echo "binary not found at $BIN" >&2
  echo "build first: cargo build --release" >&2
  exit 1
fi

SANDBOX="$(mktemp -d -t dad-driver-XXXXXXXX)"
SESSION="dad-driver-$$"
TMUX_SOCKET="$SANDBOX/tmux.sock"
SCREENSHOT="$SANDBOX/screenshot.txt"

# A tmux server of our own. A session on an already running server gets that
# server's environment instead of this script's, so the TUI would miss every
# override below and reach the developer's real daemon.
tm() {
  tmux -S "$TMUX_SOCKET" -f /dev/null "$@"
}

# Inherited settings that would point the sandbox back at real state: the
# deck's own variables (this shell may be a deck pane) and the config homes the
# deck installs agent hooks into.
for var in $(env | sed -n 's/^\(DOT_AGENT_DECK_[A-Z0-9_]*\)=.*/\1/p'); do
  unset "$var"
done
for var in $(env | sed -n 's/^\(OTEL_[A-Z0-9_]*\)=.*/\1/p'); do
  unset "$var"
done
unset CLAUDE_CONFIG_DIR CODEX_HOME OPENCODE_CONFIG_DIR PI_CODING_AGENT_DIR \
  XDG_CONFIG_HOME XDG_DATA_HOME TMUX TMUX_PANE BASH_ENV ENV ZDOTDIR

# Every knob the binary reads to find sockets / locks / state / config.
# Source of truth: src/config.rs + src/daemon.rs env-var lookups.
export DOT_AGENT_DECK_SOCKET="$SANDBOX/hook.sock"
export DOT_AGENT_DECK_ATTACH_SOCKET="$SANDBOX/attach.sock"
export DOT_AGENT_DECK_LOCK_DIR="$SANDBOX/locks"
export DOT_AGENT_DECK_STATE_DIR="$SANDBOX/state"
export DOT_AGENT_DECK_CONFIG="$SANDBOX/config"
export DOT_AGENT_DECK_SESSION="$SANDBOX/session.json"
export XDG_RUNTIME_DIR="$SANDBOX/xdg-runtime"
export XDG_STATE_HOME="$SANDBOX/xdg-state"
export HOME="$SANDBOX/home"
mkdir -p "$DOT_AGENT_DECK_LOCK_DIR" "$XDG_RUNTIME_DIR" "$XDG_STATE_HOME" "$HOME"

# Set only now that the sockets point into the sandbox, so `daemon stop` can
# never reach a daemon this script did not start.
cleanup() {
  tm kill-server 2>/dev/null || true
  "$BIN" daemon stop --force >/dev/null 2>&1 || true
  rm -rf "$SANDBOX"
}
trap cleanup EXIT

cli_smoke() {
  echo "== CLI smoke =="
  "$BIN" --version
  "$BIN" --help > /dev/null
  workdir="$SANDBOX/project"
  mkdir -p "$workdir"
  ( cd "$workdir" && "$BIN" init --path . )
  ( cd "$workdir" && "$BIN" validate --path . )
  echo "   init + validate OK in sandbox project"
}

# Prints up (the daemon answered), down (the sandbox socket is missing or
# refuses the connection, so nothing is listening) or unknown (anything else: no
# answer within the status timeout, or a transport or protocol error after
# connecting, neither of which shows that the daemon stopped).
daemon_state() {
  local err
  if err="$("$BIN" daemon status 2>&1 >/dev/null)"; then
    echo up
  elif [[ "$err" == *"No such file or directory"* || "$err" == *"Connection refused"* ]]; then
    echo down
  else
    echo unknown
  fi
}

daemon_running() {
  [[ "$(daemon_state)" == up ]]
}

# Wait up to 8 s for the text in $1 to show on screen.
wait_for_screen() {
  for _ in 1 2 3 4 5 6 7 8; do
    if tm capture-pane -t "$SESSION" -p 2>/dev/null | grep -qF "$1"; then
      return 0
    fi
    sleep 1
  done
  return 1
}

tui_smoke() {
  echo "== TUI smoke =="
  # 120×40 is wide enough for the default 3-column dashboard layout.
  tm new-session -d -s "$SESSION" -x 120 -y 40 env -u BASH_ENV -u ENV -u ZDOTDIR "$BIN"

  # The marker is the empty dashboard's own text. The bottom rows are no use:
  # on a fresh HOME with an agent CLI on PATH, the message about installed
  # hooks covers the button bar.
  if ! wait_for_screen "No active agents"; then
    echo "TUI did not render within 8s" >&2
    tm capture-pane -t "$SESSION" -p >&2 || true
    return 1
  fi

  tm capture-pane -t "$SESSION" -p > "$SCREENSHOT"
  if [[ -n "${DAD_SCREENSHOT:-}" ]]; then
    cp "$SCREENSHOT" "$DAD_SCREENSHOT"
    echo "   screenshot saved to $DAD_SCREENSHOT ($(wc -l < "$SCREENSHOT") lines)"
  else
    echo "   screenshot ($(wc -l < "$SCREENSHOT") lines):"
    cat "$SCREENSHOT"
  fi

  if ! daemon_running; then
    echo "no daemon answers on the sandbox socket while the TUI is up" >&2
    return 1
  fi

  # Quit: Ctrl+C opens the Detach/Stop/Cancel dialog with Detach selected,
  # which would leave the daemon running. Down selects Stop, Enter confirms.
  tm send-keys -t "$SESSION" C-c
  if ! wait_for_screen "shut down agents and daemon"; then
    echo "Ctrl+C did not open the quit dialog" >&2
    tm capture-pane -t "$SESSION" -p >&2 || true
    return 1
  fi
  tm send-keys -t "$SESSION" Down
  sleep 0.5
  tm send-keys -t "$SESSION" Enter

  for _ in 1 2 3 4 5 6 7 8; do
    if ! tm has-session -t "$SESSION" 2>/dev/null; then
      break
    fi
    sleep 1
  done
  if tm has-session -t "$SESSION" 2>/dev/null; then
    echo "TUI did not exit after choosing Stop" >&2
    tm capture-pane -t "$SESSION" -p >&2 || true
    return 1
  fi
  echo "   TUI exited cleanly"

  # Well inside the daemon's 30 s idle exit, so a daemon that was only
  # detached from is still up and fails here.
  state=up
  for _ in 1 2 3 4 5; do
    state="$(daemon_state)"
    if [[ "$state" == down ]]; then
      echo "   daemon stopped"
      return 0
    fi
    sleep 1
  done
  if [[ "$state" == unknown ]]; then
    echo "daemon did not answer after Stop, so it is not confirmed stopped" >&2
  else
    echo "daemon still running after Stop" >&2
  fi
  return 1
}

cmd="${1:-all}"
case "$cmd" in
  cli) cli_smoke ;;
  tui) tui_smoke ;;
  all) cli_smoke; tui_smoke ;;
  *) echo "usage: $0 [cli|tui|all]" >&2; exit 1 ;;
esac
echo "OK"
