## `validate` warns about a hand-written report command

`agent-worker-deck validate` now warns when a role's `prompt_template`, or a worker's `description`, spells out a `work-done` command with neither `--task-id` nor `--done`. A report sent that way is only a note to the orchestrator and completes no task. The warning names the orchestration and the role, and the exit status does not change. To fix it, remove the command so that the role runs the one in its task's **When done** section, which includes the task's `--task-id`.

See [Orchestration configuration → Validate your config](https://deck.devopstoolkit.ai/docs/orchestration-config.md#validate-your-config).
