## An orchestrator checks its workspace before it starts

When an orchestration starts, the orchestrator now first checks the project directory for uncommitted changes, then brings its branch up to date with the repository's default branch. It leaves the branch alone, and says why, if there is uncommitted or unpushed work, and it stops to tell you about a merge conflict.
