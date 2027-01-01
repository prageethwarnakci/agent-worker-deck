#![cfg(all(feature = "e2e", unix))]

//! Keys left over from a pane another client closed while the person was typing
//! in it, through the real attached TUI and its input loop. The panes are shell
//! stand-ins that write what they are sent to a file.

dot_agent_deck_test_harness::link!();

use std::path::Path;
use std::time::Duration;

use common::{DaemonProc, TuiDeck};
use dot_agent_deck::agent_pty::DOT_AGENT_DECK_PANE_ID;
use dot_agent_deck::daemon_protocol::AttachRequest;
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
