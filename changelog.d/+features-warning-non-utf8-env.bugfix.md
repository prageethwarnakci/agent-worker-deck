## A non-UTF-8 experimental setting no longer hides the missing-config warning

A `DOT_AGENT_DECK_EXPERIMENTAL` value that is not valid UTF-8 no longer hides the startup warning about a missing config file. The warning now also says that agent-worker-deck ignored the variable.
