## Pi event details are passed to the deck on standard input

The deck's Pi extension now passes the session's directory, your prompt, tool details, dialog questions, and delegated task and work-done text to the `dot-agent-deck` command on standard input instead of as command-line arguments. If a Pi pane runs an older deck binary that cannot read event details this way, its card still shows the agent's state and the tool name, but not the directory, prompt or tool detail until the deck is updated. Pi sessions that are already running pick this up after the session is restarted or reloaded.
