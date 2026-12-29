## The debug log no longer grows without limit

The default `deck.log` in the state directory is now moved to `deck.log.1` once it reaches 10 MiB, replacing the previous one, so it keeps one older file. A file you name with `DOT_AGENT_DECK_LOG=<path>` is never rotated. A daemon started before the upgrade keeps writing without a limit until it is restarted, so restart it after upgrading.
