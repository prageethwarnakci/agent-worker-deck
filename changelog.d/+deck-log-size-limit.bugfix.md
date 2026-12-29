## The debug log no longer grows without limit

The default `deck.log` in the state directory now stops growing at 10 MiB: the next line moves it to `deck.log.1`, replacing the previous one, so it keeps one older file. A file you name with `DOT_AGENT_DECK_LOG=<path>` is left as it was.
