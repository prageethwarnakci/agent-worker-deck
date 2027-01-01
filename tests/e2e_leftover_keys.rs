#![cfg(all(feature = "e2e", unix))]

//! Keys left over from a pane that was closed, or whose agent was restarted,
//! while the person was typing in it, through the real attached TUI and its
//! input loop. The panes are shell stand-ins that write what they are sent to a
//! file.

dot_agent_deck_test_harness::link!();

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{DaemonProc, TuiDeck};
use dot_agent_deck::agent_pty::DOT_AGENT_DECK_PANE_ID;
use dot_agent_deck::daemon_protocol::{AttachRequest, TabMembership};
use dot_agent_deck::event::AgentType;
use spec::spec;

const WAIT: Duration = Duration::from_secs(60);

/// The bottom-bar button drawn only while the keyboard is with a pane.
const TYPING: &str = "[Command Mode Ctrl+D]";

/// Start a dashboard pane named `name` that appends every line it is sent to
/// `capture`, and return its agent's id.
fn start_pane(daemon: &DaemonProc, name: &str, capture: &Path) -> String {
    let response = daemon
        .send_attach_request(&AttachRequest::StartAgent {
            command: Some(format!("sh -c 'cat > {}'", capture.display())),
            cwd: None,
            rows: 24,
            cols: 80,
            env: vec![(DOT_AGENT_DECK_PANE_ID.into(), format!("leftover-{name}"))],
            display_name: Some(name.into()),
            tab_membership: None,
            agent_type: Some(AgentType::ClaudeCode),
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        })
        .expect("start the pane over the attach socket");
    assert!(response.ok, "start {name}: {:?}", response.error);
    response.id.expect("a started agent has an id")
}

fn captured(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Scenario: Type to one of two agents in the real TUI and have another client
/// stop it while the keys `1` and `Enter` keep arriving, faster than they are read. The deck stays in
/// command mode, says the keys are ignored, and the other agent gets nothing;
/// after a pause `1` opens the other agent and typing reaches it.
#[spec("prompt/leftover-keys/005")]
#[test]
fn leftover_keys_005_keys_still_arriving_after_a_remote_close_reach_no_agent() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let captures = [scratch.path().join("one"), scratch.path().join("two")];
    let ids = [
        start_pane(&daemon, "leftover-one", &captures[0]),
        start_pane(&daemon, "leftover-two", &captures[1]),
    ];
    let deck = TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            daemon.attach_socket.to_string_lossy(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            daemon.hook_socket.to_string_lossy(),
        )
        .with_env(
            "DOT_AGENT_DECK_STATE_DIR",
            scratch.path().join("state").to_string_lossy(),
        )
        .launch_with_fixture("minimal");
    deck.wait_for_string("leftover-one");
    deck.wait_for_string("leftover-two");

    deck.send_keys(b"1");
    deck.wait_for_string(TYPING);
    deck.send_keys(b"probe\r");
    assert!(
        common::wait_until(WAIT, || captures
            .iter()
            .any(|path| captured(path).contains("probe"))),
        "card 1's agent must receive what is typed"
    );
    let typed = usize::from(!captured(&captures[0]).contains("probe"));
    let other = &captures[1 - typed];

    let stopped = daemon
        .send_attach_request(&AttachRequest::StopAgent {
            id: ids[typed].clone(),
            keep_worktree: false,
        })
        .expect("stop the agent being typed to");
    assert!(stopped.ok, "stop: {:?}", stopped.error);
    // The person has not noticed: the keys keep coming, well inside the pause.
    // Each `Enter` is held back while the pane has the keyboard, so this
    // arrives faster than it is read: the deck must still notice the close.
    assert!(
        common::wait_until(WAIT, || {
            deck.send_keys(b"1\r");
            !deck.snapshot_grid().contains(TYPING)
        }),
        "the closed pane must end typing\n{}",
        deck.snapshot_grid()
    );
    assert!(
        !common::wait_until(Duration::from_secs(2), || {
            deck.send_keys(b"\r");
            deck.snapshot_grid().contains(TYPING)
        }),
        "a leftover key opened an agent\n{}",
        deck.snapshot_grid()
    );
    deck.wait_for_string("keys ignored until you pause");
    assert_eq!(captured(other), "", "leftover keys reached the other agent");

    // The person pauses: nothing reaches the other agent while they do.
    assert!(
        !common::wait_until(Duration::from_secs(3), || !captured(other).is_empty()),
        "a leftover key arrived late: {:?}",
        captured(other)
    );
    deck.send_keys(b"1");
    deck.wait_for_string(TYPING);
    deck.send_keys(b"after\r");
    assert!(
        common::wait_until(WAIT, || captured(other) == "after\n"),
        "after the pause only what is typed then must arrive, got {:?}",
        captured(other)
    );
}

/// The worker's stand-in: each process writes what it is sent to its own file.
const WORKER_SCRIPT: &str = "#!/bin/sh\nexec cat > \"got.$$\"\n";

const TEAM: &str = r#"[[orchestrations]]
name = "team"

[[orchestrations.roles]]
name = "orchestrator"
command = "cat"
start = true

[[orchestrations.roles]]
name = "coder"
command = "./coder.sh"
clear = true
"#;

/// The files the worker's processes have written so far.
fn worker_captures(work: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(work)
        .expect("read the work dir")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("got."))
        })
        .collect()
}

/// Scenario: Type to the worker of an orchestration in the real TUI, restart the
/// worker with `pane restart` and keep typing. The new agent gets none of it and
/// the deck returns to command mode, saying the keys are ignored; after a pause
/// `2` selects the worker and typing reaches the new agent.
#[spec("prompt/leftover-keys/011")]
#[test]
fn leftover_keys_011_a_restarted_agent_gets_none_of_the_typing() {
    let deck = TuiDeck::builder()
        // `pane restart` is run from the test process as the orchestrator.
        .impersonating_pane_signals()
        .with_pty_size(200, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    let work = deck.workdir().to_path_buf();
    let script = work.join("coder.sh");
    std::fs::write(&script, WORKER_SCRIPT).expect("write the worker script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make the worker script executable");
    std::fs::write(work.join(".dot-agent-deck.toml"), TEAM).expect("write the team config");
    deck.approve_project_trust(&work);

    // Ctrl+N, this directory, then past `dispatcher` and `No mode`.
    deck.send_keys(b"\x0e");
    deck.send_keys(b" ");
    deck.wait_for_string("No mode");
    deck.send_keys(b"\x1b[C\x1b[C");
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");

    // Both roles registered for routing, which `pane restart` resolves by.
    let orchestrator = std::cell::RefCell::new(None);
    assert!(
        common::wait_until(WAIT, || {
            let records = common::routable_role_records_on(deck.attach_socket_path());
            let pane_of = |role: &str| {
                records
                    .iter()
                    .find_map(|record| match &record.tab_membership {
                        Some(TabMembership::Orchestration { role_name, .. })
                            if role_name == role =>
                        {
                            record.pane_id_env.clone()
                        }
                        _ => None,
                    })
            };
            *orchestrator.borrow_mut() = pane_of("orchestrator");
            orchestrator.borrow().is_some() && pane_of("coder").is_some()
        }),
        "the orchestration must open\n{}",
        deck.snapshot_grid()
    );
    let orchestrator = orchestrator.into_inner().expect("the orchestrator's pane");

    deck.wait_for_string(TYPING);
    deck.send_keys(b"\x04");
    deck.wait_for_string("[New Agent n/Ctrl+N]");
    deck.send_keys(b"2");
    deck.wait_for_string(TYPING);
    deck.send_keys(b"probe\r");
    assert!(
        common::wait_until(WAIT, || worker_captures(&work)
            .iter()
            .any(|path| captured(path).contains("probe"))),
        "the worker must receive what is typed\n{}",
        deck.snapshot_grid()
    );
    let before = worker_captures(&work);

    let restart = std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["pane", "restart", "coder", "--force"])
        .env("DOT_AGENT_DECK_SOCKET", deck.hook_socket_path())
        .env(DOT_AGENT_DECK_PANE_ID, orchestrator)
        .env("HOME", deck.home_dir())
        .current_dir(&work)
        .output()
        .expect("run `pane restart`");
    assert!(
        restart.status.success(),
        "restart: {}",
        String::from_utf8_lossy(&restart.stderr)
    );
    let successor = || {
        worker_captures(&work)
            .into_iter()
            .find(|path| !before.contains(path))
    };
    assert!(
        common::wait_until(WAIT, || successor().is_some()),
        "the restarted worker must start"
    );
    let successor = successor().expect("the restarted worker's file");

    // The person has not noticed: the keys keep coming.
    assert!(
        common::wait_until(WAIT, || {
            deck.send_keys(b"zq\r");
            !deck.snapshot_grid().contains(TYPING)
        }),
        "the restart must end typing\n{}",
        deck.snapshot_grid()
    );
    deck.send_keys(b"zq\r");
    deck.wait_for_string("keys ignored until you pause");
    assert!(
        !common::wait_until(Duration::from_secs(3), || captured(&successor)
            .contains("zq")),
        "the new agent was sent leftover keys: {:?}",
        captured(&successor)
    );

    deck.send_keys(b"2");
    deck.wait_for_string(TYPING);
    deck.send_keys(b"after\r");
    assert!(
        common::wait_until(WAIT, || captured(&successor).contains("after")),
        "after the pause typing must reach the new agent\n{}",
        deck.snapshot_grid()
    );
    assert!(
        !captured(&successor).contains("zq"),
        "the new agent was sent leftover keys: {:?}",
        captured(&successor)
    );
}
