## An orchestrator updates its workspace before it starts

When an orchestration starts, the orchestrator now first brings the checked-out branch up to date with the repository's default branch, by fast-forward only. It changes nothing, and says why, if the branch has commits of its own, here or on `origin`, if files are not committed, or if other agents are working in the folder.
