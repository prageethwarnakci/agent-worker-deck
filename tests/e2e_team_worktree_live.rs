#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! Issue 114, lane 2: a team opened from the start screen, with a REAL
//! interactive Claude Code on Haiku as its worker, works in the team's own
//! worktree.
//!
//! Runs on a developer's machine only (CLAUDE.md rule 5);
//! `e2e_team_worktree.rs` covers the same surface with stand-ins in lane 1.

dot_agent_deck_test_harness::link!();

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::TuiDeck;
use dot_agent_deck::agent_pty::{AgentRecord, TabMembership};
use spec::spec;

const ORCHESTRATION: &str = "worktree-live";
const SENTINEL: &str = "team_worktree_live_3f7a92.txt";
const CONFIG: &str = "[[orchestrations]]\nname = \"worktree-live\"\n\n\
    [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
    [[orchestrations.roles]]\nname = \"writer\"\n\
    command = \"claude --model claude-haiku-4-5-20251001 --allowedTools Bash\"\n\
    prompt_template = \"You are the writer. Do every task you are given yourself with the Bash tool, then reply DONE. Do not ask what to do or wait for further instructions.\"\n";

struct SiblingGuard(PathBuf);

impl Drop for SiblingGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn role_record(attach: &Path, role: &str) -> Option<AgentRecord> {
    common::agent_records_on(attach).into_iter().find(|r| {
        matches!(
            &r.tab_membership,
            Some(TabMembership::Orchestration { role_name, .. }) if role_name == role
        )
    })
}

/// Whether the daemon routes a delegate to both roles yet.
fn both_routed(attach: &Path) -> bool {
    let Ok(resp) = common::attach_request_on(
        attach,
        &dot_agent_deck::daemon_protocol::AttachRequest::ListAgents,
    ) else {
        return false;
    };
    let roles = resp.orchestration_roles.unwrap_or_default();
    ["orchestrator", "writer"].iter().all(|role| {
        roles
            .iter()
            .any(|r| r.orchestration == ORCHESTRATION && r.role == *role)
    })
}

/// Scenario: In a repository with a commit, open a team from the New agent form whose worker is a real interactive Claude Code on Haiku, then delegate it the task of writing a uniquely named file in its current directory. The file appears in the team's worktree and not in the picked folder.
#[spec("worktree/live/001")]
#[test]
fn live_001_a_real_worker_writes_into_the_teams_worktree() {
    skip_unless!(common::check_claude_available());

    let deck = TuiDeck::builder()
        .impersonating_pane_signals()
        .with_pty_size(220, 50)
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        // Outlast the agent wait below (linkage-check rule 11 caps this).
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "720")
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    std::fs::write(deck.workdir().join(".dot-agent-deck.toml"), CONFIG).expect("write config");
    deck.approve_project_trust(deck.workdir());
    common::commit_fixture_repo(deck.workdir());

    let repo = std::fs::canonicalize(deck.workdir()).expect("canonicalize the fixture repo");
    let name = repo.file_name().expect("name").to_string_lossy();
    let worktree = repo.with_file_name(format!("{name}-orchestrator-1"));
    let _guard = SiblingGuard(worktree.clone());
    // Claude Code asks about a folder it does not know, and the worktree does
    // not exist yet.
    common::seed_claude_trust_in_home(deck.home_dir(), &[worktree.to_string_lossy().into_owned()])
        .expect("seed Claude trust for the worktree");

    deck.send_keys(b"\x0e"); // Ctrl+n -> directory picker
    deck.send_keys(b" "); // confirm current dir -> New Agent form
    deck.wait_for_string("No mode");
    deck.send_keys(b"\x1b[C\x1b[C"); // Right x2 -> [Orch: worktree-live]
    deck.wait_for_string("Folder:");
    deck.send_keys(b"\r"); // Mode -> Name
    deck.send_keys(b"\r"); // submit

    let attach = deck.attach_socket_path().to_path_buf();
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(30)), || {
            both_routed(&attach) && role_record(&attach, "writer").is_some()
        }),
        "both roles must start and be registered.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    let writer = role_record(&attach, "writer").expect("the writer");
    assert_eq!(
        writer
            .cwd
            .as_deref()
            .and_then(|cwd| std::fs::canonicalize(cwd).ok()),
        Some(worktree.clone()),
        "the worker runs in the team's worktree"
    );
    let orchestrator = role_record(&attach, "orchestrator")
        .and_then(|r| r.pane_id_env)
        .expect("the orchestrator has a pane id");

    let task = format!(
        "Use the Bash tool exactly once to run `echo WORKTREE_OK > {SENTINEL}` in your current \
         directory, without changing directory. Then reply DONE."
    );
    let delegated = std::process::Command::new(common::contained_deck_binary())
        .args(["delegate", "--to", "writer", "--task", &task])
        .env("DOT_AGENT_DECK_SOCKET", deck.hook_socket_path())
        .env("DOT_AGENT_DECK_PANE_ID", &orchestrator)
        .env("HOME", deck.home_dir())
        .current_dir(&worktree)
        .output()
        .expect("run delegate");
    assert!(delegated.status.success(), "delegate: {delegated:?}");

    common::wait_for_file_trimmed_eq(
        &worktree.join(SENTINEL),
        "WORKTREE_OK",
        Duration::from_secs(300),
    )
    .unwrap_or_else(|e| {
        panic!(
            "the worker never wrote {SENTINEL} into the worktree: {e}\nGrid:\n{}",
            deck.snapshot_grid()
        )
    });
    assert!(
        !repo.join(SENTINEL).exists(),
        "nothing is written in the picked folder"
    );
}
