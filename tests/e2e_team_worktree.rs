#![cfg(all(feature = "e2e", unix))]

//! Issue 114: a team opened from the start screen works in its own worktree,
//! driven through the real TUI in a PTY. The repository is the test's own
//! tempdir copy of the `config-trust` fixture, whose roles are `cat`
//! stand-ins; no agent is reached.

dot_agent_deck_test_harness::link!();

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{TuiDeck, TuiDeckBuilder};
use dot_agent_deck::agent_pty::{AgentRecord, TabMembership};
use dot_agent_deck::daemon_protocol::AttachRequest;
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

/// Programs the fixture's repository can be made to run, each leaving a mark
/// when it does: a stand-in `devbox` first on `PATH`, and an ssh command and a
/// checkout filter named in the repository's git configuration.
struct StandIns(tempfile::TempDir);

impl StandIns {
    fn new() -> Self {
        let stand_ins = Self(common::harness_tempdir().expect("tempdir"));
        stand_ins.script(
            "devbox",
            &format!(
                ": > '{mark}'\ni=0\nwhile [ -e '{hold}' ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done",
                mark = stand_ins.path("devbox.ran").display(),
                hold = stand_ins.path("hold").display(),
            ),
        );
        for (name, then) in [("ssh", "exit 1"), ("smudge", "exec cat")] {
            let mark = stand_ins.path(&format!("{name}.ran"));
            stand_ins.script(name, &format!(": > '{}'\n{then}", mark.display()));
        }
        stand_ins
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn script(&self, name: &str, body: &str) {
        let path = self.path(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write a stand-in");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("make the stand-in executable");
    }

    /// `builder`, with the stand-in `devbox` the one the deck finds.
    fn first_on_path(&self, builder: TuiDeckBuilder) -> TuiDeckBuilder {
        let host = std::env::var("PATH").unwrap_or_default();
        builder.with_env("PATH", format!("{}:{host}", self.0.path().display()))
    }

    /// Give `repo` a `devbox.json` and commit the fixture.
    fn commit_with_devbox(&self, repo: &Path) {
        std::fs::write(repo.join("devbox.json"), "{}\n").expect("write devbox.json");
        common::commit_fixture_repo(repo);
    }

    /// Name the ssh command and the filter in `repo`'s git configuration.
    fn configure_git(&self, repo: &Path) {
        let shown = |name: &str| self.path(name).display().to_string();
        git(repo, &["config", "core.sshCommand", &shown("ssh")]);
        git(repo, &["config", "filter.mark.smudge", &shown("smudge")]);
        git(
            repo,
            &["remote", "add", "origin", "ssh://git@example.invalid/x.git"],
        );
    }

    /// Which of the three have run.
    fn ran(&self) -> Vec<&'static str> {
        ["devbox", "ssh", "smudge"]
            .into_iter()
            .filter(|name| self.path(&format!("{name}.ran")).exists())
            .collect()
    }
}

/// Submit the team and cancel with `Esc` while its worktree is held in the
/// stand-in `devbox`. `meanwhile` runs before the `Esc`.
fn cancel_while_preparing(deck: &TuiDeck, stand_ins: &StandIns, meanwhile: impl FnOnce()) {
    std::fs::write(stand_ins.path("hold"), "").expect("hold the preparation");
    choose_team(deck);
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
            stand_ins.ran().contains(&"devbox")
        }),
        "the worktree must be in preparation.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    deck.wait_for_string("Preparing the worktree");
    meanwhile();
    deck.send_keys(b"\x1b");
    deck.wait_for_string("Team not started: cancelled.");
    std::fs::remove_file(stand_ins.path("hold")).expect("let the preparation end");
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

/// Wait for the trust prompt a team start opens, until it takes a key: one that
/// opens by itself, after the worktree is made, ignores keys for a moment.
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

/// Scenario: In a repository with a `devbox.json` and a git configuration naming an ssh command and a checkout filter, open a never-approved team: the review opens with no worktree and no branch, and none of them has run. Esc leaves it so and starts nothing. Opening it again and approving makes the worktree, runs all three and starts the roles there.
#[spec("worktree/team/011")]
#[test]
fn team_011_nothing_of_the_project_runs_before_the_review_is_approved() {
    let stand_ins = StandIns::new();
    let deck = stand_ins
        .first_on_path(TuiDeck::builder())
        .without_trust_preapproval()
        .with_pty_size(220, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    std::fs::write(
        deck.workdir().join(".gitattributes"),
        "*.mark filter=mark\n",
    )
    .expect("write .gitattributes");
    std::fs::write(deck.workdir().join("file.mark"), "x\n").expect("write the filtered file");
    stand_ins.commit_with_devbox(deck.workdir());
    stand_ins.configure_git(deck.workdir());
    let worktree = team_worktree(&deck);
    let _guard = SiblingGuard(worktree.clone());
    let branches = || git(deck.workdir(), &["branch", "--list", "agent/*"]);
    let untouched = |when: &str| {
        assert_eq!(stand_ins.ran(), Vec::<&str>::new(), "{when}");
        assert!(!worktree.exists(), "no worktree {when}");
        assert_eq!(branches(), "", "no branch {when}");
    };

    choose_team(&deck);
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    wait_for_armed_prompt(&deck);
    untouched("while the review is open");

    deck.send_keys(b"\x1b");
    deck.wait_for_string("not started: its commands were not approved.");
    untouched("after Esc");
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
    assert_eq!(stand_ins.ran(), ["devbox", "ssh", "smudge"]);
}

/// Scenario: Open a team in its own worktree and close its tab with Ctrl+W: its agents stop, and the worktree and its branch stay.
#[spec("worktree/team/016")]
#[test]
fn team_016_closing_the_team_keeps_its_worktree() {
    let deck = TuiDeck::builder()
        .with_pty_size(220, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    common::commit_fixture_repo(deck.workdir());
    let worktree = team_worktree(&deck);
    let _guard = SiblingGuard(worktree.clone());

    choose_team(&deck);
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    both_roles_started(&deck);
    deck.wait_for_string(&format!("Worktree on the new branch {BRANCH}."));

    deck.send_keys(b"\x04");
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close this tab and all its agents?");
    deck.send_keys(b"\x1b[B");
    deck.send_keys(b"\r");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
            role_records(&deck).is_empty()
        }),
        "closing the tab must stop the team.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    deck.wait_for_string("No active agents");
    assert!(worktree.join(".dot-agent-deck.toml").is_file());
    assert!(git(deck.workdir(), &["branch", "--list", "agent/*"]).contains(BRANCH));
}

/// Scenario: Submit a team and press Esc while its worktree is prepared: once the preparation ends the worktree and its branch are removed and nothing starts.
#[spec("worktree/team/017")]
#[test]
fn team_017_esc_while_preparing_removes_the_new_worktree() {
    let stand_ins = StandIns::new();
    let deck = stand_ins
        .first_on_path(TuiDeck::builder())
        .with_pty_size(220, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    stand_ins.commit_with_devbox(deck.workdir());
    let worktree = team_worktree(&deck);
    let _guard = SiblingGuard(worktree.clone());
    let branches = || git(deck.workdir(), &["branch", "--list", "agent/*"]);

    cancel_while_preparing(&deck, &stand_ins, || {
        assert!(worktree.is_dir(), "the worktree is being prepared");
    });
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
            !worktree.exists() && branches().is_empty()
        }),
        "a cancelled preparation must leave no worktree; branches = {:?}\nGrid:\n{}",
        branches(),
        deck.snapshot_grid()
    );
    assert!(role_records(&deck).is_empty(), "nothing may start");
}

/// Scenario: While a team's worktree is prepared, another client starts an agent in it, and Esc cancels: the worktree and its branch are kept, and the status line says an agent works in it.
#[spec("worktree/team/018")]
#[test]
fn team_018_a_cancelled_start_keeps_a_worktree_an_agent_works_in() {
    let stand_ins = StandIns::new();
    let deck = stand_ins
        .first_on_path(TuiDeck::builder())
        .with_pty_size(220, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    stand_ins.commit_with_devbox(deck.workdir());
    let worktree = team_worktree(&deck);
    let _guard = SiblingGuard(worktree.clone());

    cancel_while_preparing(&deck, &stand_ins, || {
        let started = common::attach_request_on(
            deck.attach_socket_path(),
            &AttachRequest::StartAgent {
                command: Some("cat".to_string()),
                cwd: Some(worktree.to_string_lossy().into_owned()),
                rows: 24,
                cols: 80,
                env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "pane-other".into())],
                display_name: Some("other".into()),
                tab_membership: None,
                agent_type: None,
                seed: None,
                authoring_kind: None,
                client_seeded_kind: None,
                remember_command: false,
                from_snapshot: false,
            },
        )
        .expect("StartAgent over the attach socket");
        assert!(started.error.is_none(), "StartAgent: {:?}", started.error);
    });
    deck.wait_for_string("was left: an agent works in it.");
    assert!(worktree.is_dir());
    assert!(git(deck.workdir(), &["branch", "--list", "agent/*"]).contains(BRANCH));
}

/// Start `cat` in `dir` through the daemon, as another client would.
fn start_other_agent(deck: &TuiDeck, dir: &Path, tab_membership: Option<TabMembership>) {
    let command = if tab_membership.is_some() {
        "env TRUST_ROLE=orchestrator cat"
    } else {
        "cat"
    };
    let started = common::attach_request_on(
        deck.attach_socket_path(),
        &AttachRequest::StartAgent {
            command: Some(command.to_string()),
            cwd: Some(dir.to_string_lossy().into_owned()),
            rows: 24,
            cols: 80,
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "pane-other".into())],
            display_name: Some("other".into()),
            tab_membership,
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        },
    )
    .expect("StartAgent over the attach socket");
    assert!(started.error.is_none(), "StartAgent: {:?}", started.error);
}

/// Submit the team and wait while its worktree is held in the stand-in
/// `devbox`.
fn submit_and_hold(deck: &TuiDeck, stand_ins: &StandIns) {
    std::fs::write(stand_ins.path("hold"), "").expect("hold the preparation");
    choose_team(deck);
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    wait_for_preparation(deck, stand_ins);
}

fn wait_for_preparation(deck: &TuiDeck, stand_ins: &StandIns) {
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
            stand_ins.ran().contains(&"devbox")
        }),
        "the worktree must be in preparation.\nGrid:\n{}",
        deck.snapshot_grid()
    );
}

/// The worktree and its branch are gone and no role runs.
fn assert_taken_back(deck: &TuiDeck, worktree: &Path) {
    let branches = || git(deck.workdir(), &["branch", "--list", "agent/*"]);
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
            !worktree.exists() && branches().is_empty()
        }),
        "no team started, so no worktree may stay; branches = {:?}\nGrid:\n{}",
        branches(),
        deck.snapshot_grid()
    );
    assert!(role_records(deck).is_empty(), "nothing may start");
}

/// Scenario: While a team's worktree is prepared, another client starts a team in it. Once the preparation ends, the submitted team is refused because a team is already running there, and none of its roles starts.
#[spec("worktree/team/023")]
#[test]
fn team_023_a_team_started_meanwhile_refuses_the_prepared_one() {
    let stand_ins = StandIns::new();
    let deck = stand_ins
        .first_on_path(TuiDeck::builder())
        .with_pty_size(220, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    stand_ins.commit_with_devbox(deck.workdir());
    let worktree = team_worktree(&deck);
    let _guard = SiblingGuard(worktree.clone());

    submit_and_hold(&deck, &stand_ins);
    start_other_agent(
        &deck,
        &worktree,
        Some(TabMembership::Orchestration {
            name: ORCH.to_string(),
            role_index: 0,
            role_name: "orchestrator".to_string(),
            is_start_role: true,
            orchestration_cwd: Some(worktree.to_string_lossy().into_owned()),
            display_title: Some("other".to_string()),
            orchestration_id: Some("orch-other".to_string()),
        }),
    );
    assert_eq!(role_records(&deck).len(), 1, "precondition: the other team");
    std::fs::remove_file(stand_ins.path("hold")).expect("let the preparation end");

    let refused = || {
        deck.snapshot_grid()
            .contains("a team is already running in")
    };
    common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
        refused() || role_records(&deck).len() > 1
    });
    assert_eq!(
        role_records(&deck).len(),
        1,
        "no second team may start in the worktree.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    assert!(refused(), "Grid:\n{}", deck.snapshot_grid());
    assert!(worktree.is_dir());
}

/// Scenario: In an 80-column terminal, choose the team and type a long Name: the Folder line still shows the end of the folder, which is the part the Name changes.
#[spec("worktree/team/025")]
#[test]
fn team_025_the_end_of_the_folder_shows_in_a_narrow_terminal() {
    let deck = TuiDeck::builder()
        .with_pty_size(80, 40)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    common::commit_fixture_repo(deck.workdir());

    choose_team(&deck);
    deck.send_keys(b"\r"); // Mode -> Name
    deck.send_keys(&[0x7f; 80]); // clear the suggested name
    deck.send_keys(b"a-long-name-that-pushes-the-folder-past-the-dialog-the-end");
    deck.wait_until_grid("the end of the worktree's folder", |grid| {
        grid.contains("the-end (worktree)")
    });
}

/// Scenario: While a team's worktree is prepared, another client starts an agent in it and the team file stops matching the picked team, and Esc cancels. The worktree is kept, and the status line says an agent works in it.
#[spec("worktree/team/026")]
#[test]
fn team_026_a_cancelled_and_refused_start_says_the_worktree_was_kept() {
    let stand_ins = StandIns::new();
    let deck = stand_ins
        .first_on_path(TuiDeck::builder())
        .with_pty_size(220, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    stand_ins.commit_with_devbox(deck.workdir());
    let worktree = team_worktree(&deck);
    let _guard = SiblingGuard(worktree.clone());

    cancel_while_preparing(&deck, &stand_ins, || {
        start_other_agent(&deck, &worktree, None);
        for dir in [deck.workdir(), worktree.as_path()] {
            let path = dir.join(".dot-agent-deck.toml");
            let text = std::fs::read_to_string(&path).expect("read the team file");
            std::fs::write(
                &path,
                text.replace("TRUST_ROLE=coder", "TRUST_ROLE=changed"),
            )
            .expect("edit the team file");
        }
    });
    deck.wait_for_string("an agent works in it");
    assert!(worktree.is_dir());
    assert!(role_records(&deck).is_empty(), "nothing may start");
}

/// Scenario: Approve a team, and while its worktree is prepared take the approval back, so the review opens again with the worktree there. Esc declines it: the worktree and its branch are removed and nothing starts.
#[spec("worktree/team/032")]
#[test]
fn team_032_declining_after_the_worktree_exists_removes_it() {
    let stand_ins = StandIns::new();
    let deck = stand_ins
        .first_on_path(TuiDeck::builder())
        .without_trust_preapproval()
        .with_pty_size(220, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    stand_ins.commit_with_devbox(deck.workdir());
    let worktree = team_worktree(&deck);
    let _guard = SiblingGuard(worktree.clone());
    let approvals = deck.workdir().join("state/project-trust/approvals.json");

    std::fs::write(stand_ins.path("hold"), "").expect("hold the preparation");
    choose_team(&deck);
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    wait_for_armed_prompt(&deck);
    deck.send_keys(b"a");
    wait_for_preparation(&deck, &stand_ins);
    deck.wait_for_absence(PROMPT_TITLE);
    assert!(worktree.is_dir(), "the worktree is being prepared");
    std::fs::remove_file(&approvals).expect("take the approval back");
    std::fs::remove_file(stand_ins.path("hold")).expect("let the preparation end");

    wait_for_armed_prompt(&deck);
    assert!(worktree.is_dir(), "the second review has its worktree");
    deck.send_keys(b"\x1b");
    deck.wait_for_string("not started: its commands were not approved.");
    assert_taken_back(&deck, &worktree);
}

/// Scenario: The preparation leaves a file where the deck's folder belongs in the new worktree, so the team cannot be started there. The form says it was not started, and the worktree and its branch are removed.
#[spec("worktree/team/033")]
#[test]
fn team_033_a_failed_start_after_the_worktree_exists_removes_it() {
    let stand_ins = StandIns::new();
    stand_ins.script(
        "devbox",
        &format!(
            ": > '{}'\necho x > .dot-agent-deck",
            stand_ins.path("devbox.ran").display()
        ),
    );
    let deck = stand_ins
        .first_on_path(TuiDeck::builder())
        .with_pty_size(220, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    let ignore = deck.workdir().join(".gitignore");
    let mut ignored = std::fs::read_to_string(&ignore).unwrap_or_default();
    ignored.push_str("\n.dot-agent-deck\n");
    std::fs::write(&ignore, ignored).expect("ignore the file");
    stand_ins.commit_with_devbox(deck.workdir());
    let worktree = team_worktree(&deck);
    let _guard = SiblingGuard(worktree.clone());

    choose_team(&deck);
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    wait_for_preparation(&deck, &stand_ins);
    deck.wait_for_string("Team not started:");
    assert_taken_back(&deck, &worktree);
}
