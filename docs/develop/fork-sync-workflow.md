# Taking a new upstream release

This repository started from `vfarcic/dot-agent-deck` ("upstream") at tag `v0.52.5`. It takes upstream's changes one release tag at a time, by merging the tag. Never squash a sync: the merge commit is what records which upstream release `main` contains, and without it the next sync conflicts with the changes already taken.

## Sync

Set up the remote once, with pushing to it disabled.

```bash
git remote add upstream https://github.com/vfarcic/dot-agent-deck.git
git remote set-url --push upstream no-push
```

Then, for each release, merge its tag in a worktree of its own and open a pull request. Set `tag` to the release you are taking.

```bash
tag=v0.52.5
git fetch origin
git fetch upstream --tags
git worktree add -b "chore/sync-$tag" "../agent-worker-deck-sync-$tag" origin/main
cd "../agent-worker-deck-sync-$tag"
git branch --unset-upstream
git merge --no-ff "$tag"
git push origin "HEAD:refs/heads/chore/sync-$tag"
```

Merge the pull request with a merge commit, not a squash or a rebase, and check that `main` then contains the tag. The second command exits 0 when it does.

```bash
gh pr merge <n> --merge --match-head-commit <sha>
git fetch origin && git merge-base --is-ancestor "$tag" origin/main
```

On a conflict over something in the list below, keep ours (CLAUDE.md rule 31). After resolving, check that each item is still there, because a lost one may not turn any check red.

## What this repository changes

- Linux and macOS only.
- The project rules (`CLAUDE.md`) and the deck's orchestrations (`.dot-agent-deck.toml`): tests run in CI, a delegated reviewer and auditor gate each merge, experimental surfaces are on, and `mixed` uses the `claude-*-devbox` wrapper commands.
- `devbox.json`: those wrapper scripts, and `agent-*` and `oc-release` scripts that pass their arguments on and pin no model on OpenCode.
- `tests/dogfood_config.rs`: accepts arguments after a devbox script name, and recognises the wrapper scripts.

The rest is tracked in issues and may not be merged yet.

- CI: no Windows jobs, no upstream-only workflows, the release workflow off until the first release, a Semgrep job, no `.mcp.json` (issue 1).
- Skills and agent definitions trimmed to what this repository keeps (issue 3).
- Update checks and `upgrade` follow this repository's releases (issue 4).
- Private log location and a time limit on status hooks (issue 5).
- A `features status` command and config warnings (issue 6).
- The command and window title are `agent-worker-deck` (issue 7).
- A check that a sync cannot bring back what was removed (issue 8).
- Interface changes to the sidebar, cards, badges and tabs (issues 10 to 16).
