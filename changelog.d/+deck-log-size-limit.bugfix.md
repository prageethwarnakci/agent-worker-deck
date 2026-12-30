## The debug log no longer grows without limit

The default `deck.log` in the state directory is now limited to about 10 MiB: when it is full, it is moved to `deck.log.1`, replacing the previous one, so it keeps one older file. A file you name with `DOT_AGENT_DECK_LOG=<path>` is never rotated. If you log with `DOT_AGENT_DECK_LOG`, restart a daemon that was started before the upgrade: it keeps writing without a limit until it is restarted.
