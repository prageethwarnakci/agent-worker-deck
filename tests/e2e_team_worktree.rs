#![cfg(all(feature = "e2e", unix))]

//! Issue 114: a team opened from the start screen works in its own worktree,
//! driven through the real TUI in a PTY. The repository is the test's own
//! tempdir copy of the `config-trust` fixture, whose roles are `cat`
//! stand-ins; no agent is reached.

dot_agent_deck_test_harness::link!();

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::TuiDeck;
use dot_agent_deck::agent_pty::{AgentRecord, TabMembership};
use spec::spec;

const ORCH: &str = "trust-orch";
const PROMPT_TITLE: &str = "Review project commands";
const BRANCH: &str = "agent/team-orchestrator-1";

/// Removes the worktree a test's team was given, which sits beside the
/// fixture's tempdir rather than inside it.
struct SiblingGuard(PathBuf);

impl Drop for SiblingGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The `../<repo>-orchestrator-1` of the deck's repository.
fn team_worktree(deck: &TuiDeck) -> PathBuf {
    let repo = std::fs::canonicalize(deck.workdir()).expect("canonicalize the fixture repo");
    let name = repo.file_name().expect("the repo has a name");
    repo.with_file_name(format!("{}-orchestrator-1", name.to_string_lossy()))
}

fn git(repo: &Path, args: &[&str]) -> String {
    let out = common::fixture_git(repo, repo)
        .args(args)
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?} failed: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn role_records(deck: &TuiDeck) -> Vec<AgentRecord> {
    common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .filter(|r| matches!(r.tab_membership, Some(TabMembership::Orchestration { .. })))
        .collect()
}

fn both_roles_started(deck: &TuiDeck) {
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
            role_records(deck).len() == 2
        }),
        "both roles of the team must start.\nGrid:\n{}",
        deck.snapshot_grid()
    );
}

/// Ctrl+n, the current directory, and the fixture's one orchestration, leaving
/// the form on its Mode field. The work dir is a repository, so the form opens
/// on dispatcher and two Rights reach the team.
fn choose_team(deck: &TuiDeck) {
    deck.send_keys(b"\x0e");
    deck.send_keys(b" ");
    deck.wait_for_string("No mode");
    deck.send_keys(b"\x1b[C\x1b[C");
    deck.wait_for_string("Folder:");
}

/// Wait for the trust prompt a team start opens, until it takes a key: it
/// opens after the worktree is made, so it ignores keys for a moment.
fn wait_for_armed_prompt(deck: &TuiDeck) {
    deck.wait_until_grid_then_hold(
        "the trust prompt, until it takes an answer",
        dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM
            + common::load_scaled(Duration::from_millis(300)),
        |grid| grid.contains(PROMPT_TITLE) && grid.contains("↑↓ scroll"),
    );
}

/// Scenario: In a repository with a commit, press Ctrl+n and choose the team: the form names the folder `<repo>-orchestrator-1` as a worktree. Submitting starts both roles there on `agent/team-orchestrator-1` and says so. Opening the team again under a name that leads to the same folder is refused, keeping the form open and starting nothing.
#[spec("worktree/team/010")]
#[test]
fn team_010_the_start_screen_opens_a_team_in_its_own_worktree() {
    let deck = TuiDeck::builder()
        .with_pty_size(220, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    common::commit_fixture_repo(deck.workdir());
    let head = git(deck.workdir(), &["rev-parse", "HEAD"]);
    let worktree = team_worktree(&deck);
    let _guard = SiblingGuard(worktree.clone());
    let folder = format!(
        "{} (worktree)",
        worktree.file_name().expect("name").to_string_lossy()
    );

    choose_team(&deck);
    deck.wait_for_string(&folder);
    assert!(!worktree.exists(), "choosing a team creates nothing yet");
    deck.send_keys(b"\r"); // Mode -> Name
    deck.send_keys(b"\r"); // submit
    both_roles_started(&deck);
    deck.wait_for_string(&format!("Worktree on the new branch {BRANCH}."));

    for record in role_records(&deck) {
        let cwd = record.cwd.as_deref().expect("a role has a directory");
        assert_eq!(
            std::fs::canonicalize(cwd).expect("the role's directory exists"),
            worktree,
            "every role works in the worktree"
        );
    }
    assert_eq!(
        git(&worktree, &["rev-parse", "--abbrev-ref", "HEAD"]),
        BRANCH
    );
    assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), head);

    if deck.snapshot_grid().contains("[Command Mode Ctrl+D]") {
        deck.send_keys(b"\x04");
        deck.wait_for_absence("[Command Mode Ctrl+D]");
    }
    choose_team(&deck);
    assert!(
        !deck
            .snapshot_grid()
            .contains("already runs an orchestration"),
        "a team with a worktree of its own does not share the folder.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    deck.send_keys(b"\r"); // Mode -> Name
    deck.send_keys(&[0x7f; 80]); // clear the suggested name
    deck.send_keys(b"orchestrator-1");
    deck.wait_for_string(&folder);
    deck.send_keys(b"\r");
    deck.wait_for_string("a team is already running in");
    let grid = deck.snapshot_grid();
    assert!(
        grid.contains("choose another name") && grid.contains("Folder:"),
        "the refusal must say what to do and keep the form.\nGrid:\n{grid}"
    );
    assert_eq!(role_records(&deck).len(), 2, "no second team may start");
}

/// Scenario: Open a never-approved team, which creates its worktree and asks for approval, and press Esc: the worktree and its branch are removed and nothing starts. Opening it again and approving starts the roles in a new worktree, which stays.
#[spec("worktree/team/011")]
#[test]
fn team_011_declining_the_review_removes_the_new_worktree() {
    let deck = TuiDeck::builder()
        .without_trust_preapproval()
        .with_pty_size(220, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    common::commit_fixture_repo(deck.workdir());
    let worktree = team_worktree(&deck);
    let _guard = SiblingGuard(worktree.clone());
    let branches = || git(deck.workdir(), &["branch", "--list", "agent/*"]);

    choose_team(&deck);
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    wait_for_armed_prompt(&deck);
    assert!(
        worktree.join(".dot-agent-deck.toml").is_file(),
        "the review reads the worktree, so it exists while the prompt is open"
    );
    assert!(branches().contains(BRANCH));

    deck.send_keys(b"\x1b");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
            !worktree.exists() && branches().is_empty()
        }),
        "a declined review must remove the worktree and its branch; branches = {:?}\nGrid:\n{}",
        branches(),
        deck.snapshot_grid()
    );
    assert!(
        role_records(&deck).is_empty(),
        "{ORCH} must not start after Esc"
    );

    choose_team(&deck);
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    wait_for_armed_prompt(&deck);
    deck.send_keys(b"a");
    both_roles_started(&deck);
    deck.wait_for_string(&format!("Worktree on the new branch {BRANCH}."));
    assert!(worktree.is_dir() && branches().contains(BRANCH));
}
