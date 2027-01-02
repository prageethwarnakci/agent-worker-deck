# Taking a new upstream release

This repository started from `vfarcic/dot-agent-deck` ("upstream") at tag `v0.52.5`. It takes upstream's changes one release tag at a time, by merging the tag. Never squash a sync: the merge commit is what records which upstream release `main` contains, and without it the next sync conflicts with the changes already taken.

Why this repository was rebuilt on `v0.52.5`, and the plan for what is added back, is in [fork-plan.md](fork-plan.md).

## Sync

Set up the remote once, with pushing to it disabled.

```bash
git remote add upstream https://github.com/vfarcic/dot-agent-deck.git
git remote set-url --push upstream no-push
```

Then run `gh repo set-default prageethwarnakci/agent-worker-deck`, so that a `gh` command without `--repo` reads this repository and not upstream's.

Then, for each release, merge its tag in a worktree of its own and open a pull request. Set `tag` to the release you are taking.

```bash
tag=v0.52.5
git fetch origin
git fetch upstream --tags
git worktree add -b "chore/sync-$tag" "../agent-worker-deck-sync-$tag" origin/main
cd "../agent-worker-deck-sync-$tag"
git branch --unset-upstream
git rev-parse "$tag^{commit}"
git ls-remote upstream "refs/tags/$tag^{}"
```

A tag name can be moved. Those last two commands must print the same commit SHA (for a lightweight tag `git ls-remote` prints nothing with `^{}`, so query it without). Record that SHA in the pull request. Only then merge:

```bash
git merge --no-ff "$tag"
git push origin "HEAD:refs/heads/chore/sync-$tag"
```

Merge the pull request with a merge commit, not a squash or a rebase, and check that `main` then contains the tag. `<head-sha>` is the pull request's head commit, not the tag SHA recorded above: the output of `git rev-parse HEAD` after `git merge`, or after the last conflict-fix commit. The second command exits 0 when `main` contains the tag.

```bash
gh pr merge <n> --merge --match-head-commit <head-sha>
git fetch origin && git merge-base --is-ancestor "$tag" origin/main
```

On a conflict over something in the list below, keep ours (CLAUDE.md rule 31). After resolving, check that each item is still there. `cargo xtask linkage-check` fails when some of them are lost (its `fork-declined-items` rule), but losing one of the others may not turn any check red.

## What this repository changes

- Linux and macOS only.
- The project rules (`CLAUDE.md`) and the deck's orchestrations (`.dot-agent-deck.toml`): tests run in CI, a delegated reviewer and auditor gate each merge, experimental surfaces are on, and `mixed` uses the `claude-*-devbox` wrapper commands. Each team also has a `documenter` role, which upstream's teams do not.
- `devbox.json`: those wrapper scripts, and `agent-*` and `oc-release` scripts that pass their arguments on, pin no model on OpenCode and run it with `--standalone`.
- `tests/dogfood_config.rs`: accepts `--effort <level>` after a devbox script name, and recognises the wrapper scripts.

The rest is tracked in issues and may not be merged yet.

- CI: no Windows jobs, no upstream-only workflows, the release workflow off until the first release, a Semgrep job, no `.mcp.json` (issue 1).
- CI and releases build only what the terminal app needs: the desktop jobs (`desktop-web`, `desktop-browser`, `desktop-driver`) and release bundles, the docs site workflows and the `nix` job are turned off (issue 1). The desktop code is kept as upstream has it, and the local lint gate and test commands exclude `dot-agent-deck-desktop`.
- Skills and agent definitions trimmed to what this repository keeps (issue 3).
- Update checks and `upgrade` follow this repository's releases (issue 4).
- Private log location and a time limit on status hooks (issue 5).
- A `features status` command and config warnings (issue 6).
- The command and window title are `agent-worker-deck` (issue 7).
- A check that a sync cannot bring back what was removed (issue 8).
- Interface changes to the sidebar, cards, badges and tabs (issues 10 to 16).
- In the TUI an orchestrator's card is titled `Orchestrator`, lettered when several are open, where upstream shows the role name and an `ORCHESTRATOR` badge (issue 15, `src/orchestrator_names.rs`). Keep upstream's badge code out on a conflict in `src/ui.rs`; `orchestration/card-names/001` fails if a card draws it again. The desktop app keeps upstream's badge.
- An **Observing** display state, in yellow, for an agent waiting on work it handed out; the status underneath stays `Idle`, with no protocol version bump (issue 33). Upstream shows such an agent as `Idle`.
- In the TUI a dispatcher's card reads `Dispatcher` after its name, lettered (`Dispatcher(A)`, `Dispatcher(B)`) when several are open, where upstream shows only the name (issue 37, `src/orchestrator_names.rs`, `src/ui.rs`). The label comes from the authoring kind the daemon already records, so there is no protocol change. `dispatch/card-label/001` fails if a sync drops it. The TUI keeps the label itself (`UiState::pane_authoring_kinds`), set from the New agent form and from hydration, so it can fall out of step with the daemon until the next hydration (a dispatcher another client starts, or a kind the daemon sets later); a daemon-sent field, an additive optional one needing no `PROTOCOL_VERSION` bump, would fix that and is not built. The letters are saved by pane id and daemon process under the state directory's `dispatcher-letters` folder. The desktop app is unchanged.
- In the TUI, `Ctrl+A` in command mode cycles each tab's cards between upstream's layout (Classic) and two views of ours, Ext 1 and Ext 2 (issue 104). The views are in `src/ui/card_views/`, a folder upstream does not have; `src/ui.rs` holds their hooks (the view choice at the top of `render_card_grid`, stepping over hidden cards, the `+N idle` click and the two actions) and `src/keybindings.rs` the `cycle_card_view` action. Keep the hooks on a conflict. `card_views/mod.rs` repeats `render_card_grid`'s per-card lookups and `card_views/content.rs` the status rows of `render_card_with_seat`, so carry a change to those into `draw_card` and `content.rs` as well.
- CLAUDE.md rules 22 and 24 carry different text here than upstream's rules under the same numbers (here 22 is "Desktop Code Is Kept as Upstream Has It; No Desktop Parity Is Required" and 24 is "The Product Is `agent-worker-deck`; Internal Names Stay"), so expect a conflict at those rules when upstream changes them and keep ours. `yaml-rust2` is a direct dependency in `xtask/linkage-check/Cargo.toml`, moved from the dev-dependencies into the dependencies (after `toml_edit`) because the `fork-declined-items` rule reads workflow files with it as library code; expect a conflict in that file if upstream edits the old place or the line, and keep ours.
- A team opened from the TUI's start screen works in its own worktree, `../<repo>-<name>`, on `agent/team-<name>` (issue 114, `src/team_worktree.rs`, `src/ui_team_start.rs`), where upstream starts it in the picked folder and warns when another team runs there. The hooks in `src/ui.rs` are the `team_start` module, the `team_start` and `team_repo` fields, the calls in `Action::SpawnPane`, the run loop and `render_new_pane_form`, the `team_repo` condition on the same-folder warning, and the calls in `keep_held_trust_restores`, `claim_rebuilt_tab`, `remember_tab_team` and `consume_saved_teams_of_closed_tab` that let a team in its worktree stand for a saved team held under the picked folder. No protocol change.
- Upstream's size limits on `CLAUDE.md` and the skills' Markdown (`xtask/linkage-check/src/instruction_size_limits.rs`) are left out, because the kept rules and skills are over them and rule 37 leaves them untrimmed.
- Upstream's `unit-task` skill (it lets a unit merge its own pull request) and its widening of the cleanup unit to edit `.dot-agent-deck.toml` (with the test `code_cleanup_018`) are left out.
- CI does not build the desktop crates: `clippy` and the test jobs pass `--exclude agent-page` as well as `--exclude dot-agent-deck-desktop`, and upstream's page-view engine steps in `test` and `build-macos` are gated to upstream's repository.
