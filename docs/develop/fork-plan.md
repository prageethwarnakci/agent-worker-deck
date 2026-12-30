# The rebuild plan

This repository was rebuilt on upstream's latest release instead of merging the old fork forward. This page is the plan the owner approved on 27 December 2026, and how to carry on with it. Taking later upstream releases is in [fork-sync-workflow.md](fork-sync-workflow.md).

## Why a rebuild

The old fork, `prageethw/dot-agent-deck`, was 635 commits behind `vfarcic/dot-agent-deck` ("upstream"), and merging meant 162 conflicting files. Upstream by then covered several of the fork's features and had removed others.

## What was decided

- A new public repository, `prageethwarnakci/agent-worker-deck`. It is not a GitHub fork: `upstream` is added as a git remote, and later releases are merged as before.
- It starts from upstream tag `v0.52.5`, and only what still matters is added back.
- Linux and macOS only.
- The window title and the installed command are `agent-worker-deck`; internal names stay (CLAUDE.md rule 24).
- The old fork stays as it is. Fixes for upstream are sent from it.

## What goes in

Copied over from the old fork: `CLAUDE.md`, `.claude/` (skills and agents), `.dot-agent-deck.toml`, `devbox.json`, a Semgrep job, and `xtask/linkage-check/src/fork_declined_items.rs` trimmed to this plan.

Each piece of work is one issue. Issues in one wave can be built at the same time, and a wave starts after the one before it.

| Issue | Work | Wave |
|---|---|---|
| 1 | CI: Windows and upstream-only workflows off, Semgrep added, `.mcp.json` removed | 0 |
| 2 | Project rules and deck config, trimmed | 0 |
| 3 | Skills and agents, trimmed | 1 |
| 4 | Updates come from this repository's releases | 1 |
| 5 | Private log location and a time limit on status hooks | 1 |
| 6 | `features status` | 1 |
| 7 | The `agent-worker-deck` name and title | 1 |
| 8 | A check that a sync cannot bring back what was removed | 2 |
| 9 | A trial run of the build, with findings filed as issues | 2 |

Wave 3 is the screen changes. Each one waits for the owner's go, and they are built one at a time because they mostly change `src/ui.rs`.

| Issue | Screen change |
|---|---|
| 10 | Three-way sidebar: default, narrow, hidden |
| 11 | Smaller cards |
| 12 | Agent badge toggle, with the model name |
| 13 | Role name on its own row, inbox line beside it |
| 14 | Tab label takes the role status colour |
| 15 | No `ORCHESTRATOR` badge |
| 16 | The waiting badge clears when the approved tool starts |

The old code is in `prageethw/dot-agent-deck` at `1b1fe5993`; the upstream commit it diverged from is `7e95c189`.

## What is left out

- Covered by upstream: a separate clone for a second team; worktree `pin`, `unpin`, `sync` and ownership; `wait start` and `wait done`; delegation state in `daemon status`.
- Removed by upstream: the command-entry lock, scheduled dispatch, voice control, the `Ctrl+T` layout.
- The `prds/` folder, the second end-to-end workflow, the drift check, the issue triage and label workflows, issue templates, SonarQube, the work-type check, the `fork-only` branch.
- Older delivery and startup fixes: likely obsolete, not verified.

## Added after the plan

The plan counted the `Observing` status as covered by upstream; the owner asked for it afterwards (issue 33). The owner also asked for labels on dispatcher cards (issue 37). What the repository changes today is listed in [fork-sync-workflow.md](fork-sync-workflow.md#what-this-repository-changes).

## Releases

The release workflow stays off until the first release. Issue 24 comes before it. A release needs the owner's word, and the owner adds the release secrets.

## Carrying on

The state of each issue is the status of the plan; this page does not track it.

1. Pick an open issue. One labelled `needs-go` waits for the owner's go.
2. Before any code, check the issue against `origin/main` (CLAUDE.md rule 25), look for an open pull request or branch that already does the work, and claim the issue with the `issue-claim` skill.
3. Build it in its own worktree (CLAUDE.md rule 1), with the tests run in CI (rule 5).
4. Merge it under rules 8 and 32.
