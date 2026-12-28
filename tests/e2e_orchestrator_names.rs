#![cfg(all(feature = "e2e", unix))]

//! Orchestrator card names through the real attached TUI: the letters are kept
//! while the terminal UI is closed and reopened and the daemon keeps running.
//! The panes are shell stand-ins that spend no agent credential.

dot_agent_deck_test_harness::link!();

use std::path::Path;
use std::time::Duration;

use common::{DaemonProc, TuiDeck};
use dot_agent_deck::agent_pty::{DOT_AGENT_DECK_PANE_ID, TabMembership};
use dot_agent_deck::daemon_protocol::AttachRequest;
use spec::spec;

const WAIT: Duration = Duration::from_secs(60);

/// Start a one-role orchestration named `team` in `daemon`, and return its
/// agent's id.
fn start_orchestrator(daemon: &DaemonProc, cwd: &Path, team: &str) -> String {
    let cwd = cwd.to_str().expect("folder is UTF-8").to_string();
    let response = daemon
        .send_attach_request(&AttachRequest::StartAgent {
            command: Some("sh -c 'sleep 600'".into()),
            cwd: Some(cwd.clone()),
            rows: 24,
            cols: 80,
            env: vec![(DOT_AGENT_DECK_PANE_ID.into(), format!("names-{team}"))],
            display_name: Some("orchestrator".into()),
            tab_membership: Some(TabMembership::Orchestration {
                name: team.into(),
                role_index: 0,
                role_name: "orchestrator".into(),
                is_start_role: true,
                orchestration_cwd: Some(cwd),
                display_title: Some(team.into()),
                orchestration_id: Some(format!("names-{team}-run")),
            }),
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        })
        .expect("start the orchestrator over the attach socket");
    assert!(response.ok, "start {team}: {:?}", response.error);
    response.id.expect("a started agent has an id")
}

fn attach_tui(daemon: &DaemonProc, state_dir: &Path) -> TuiDeck {
    TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            daemon.attach_socket.to_string_lossy(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            daemon.hook_socket.to_string_lossy(),
        )
        .with_env("DOT_AGENT_DECK_STATE_DIR", state_dir.to_string_lossy())
        .launch_with_fixture("minimal")
}

/// Open `team`'s tab and wait for its orchestrator card to be titled `name`.
fn assert_card_name(deck: &TuiDeck, team: &str, name: &str) {
    // The tab's label may carry a marker between the name and the `[×]`.
    let (col, row) = deck.wait_for_in_grid(&format!("{team} ["));
    deck.click(col + 1, row);
    let title = format!("· {name} ");
    assert!(
        common::wait_until(WAIT, || deck.snapshot_grid().contains(&title)),
        "{team}'s orchestrator card must be titled {name:?}; grid:\n{}",
        deck.snapshot_grid()
    );
    let grid = deck.snapshot_grid();
    assert!(!grid.contains("ORCHESTRATOR"), "no badge:\n{grid}");
}

/// Close the terminal UI and leave the daemon and its agents running.
fn quit(mut deck: TuiDeck) {
    deck.send_keys(b"\x03");
    deck.wait_for_string("Quit dot-agent-deck?");
    deck.send_keys(b"\r");
    assert_eq!(
        deck.wait_for_exit_within(Duration::from_secs(10)),
        Some(true),
        "the TUI quits"
    );
}

/// Scenario: With one daemon running, attach and close the real TUI as orchestrations are started and stopped. A lone orchestrator reads `Orchestrator`; with a second they read `(A)` and `(B)`; stopping the first leaves plain `Orchestrator`; and a third takes `(A)` while the second shows `(B)` again, although the TUI was closed in between.
#[spec("orchestration/card-names/005")]
#[test]
fn card_names_005_letters_survive_closing_and_reopening_the_tui() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let state_dir = scratch.path().join("state");
    let folder = |team: &str| {
        let dir = scratch.path().join(team);
        std::fs::create_dir_all(&dir).expect("create the team's folder");
        dir
    };

    let first = start_orchestrator(&daemon, &folder("xteam"), "xteam");
    let deck = attach_tui(&daemon, &state_dir);
    assert_card_name(&deck, "xteam", "Orchestrator");
    quit(deck);

    start_orchestrator(&daemon, &folder("yteam"), "yteam");
    let deck = attach_tui(&daemon, &state_dir);
    assert_card_name(&deck, "xteam", "Orchestrator(A)");
    assert_card_name(&deck, "yteam", "Orchestrator(B)");
    quit(deck);

    let stopped = daemon
        .send_attach_request(&AttachRequest::StopAgent {
            id: first,
            keep_worktree: false,
        })
        .expect("stop the first orchestrator");
    assert!(stopped.ok, "stop: {:?}", stopped.error);
    let deck = attach_tui(&daemon, &state_dir);
    assert_card_name(&deck, "yteam", "Orchestrator");
    quit(deck);

    start_orchestrator(&daemon, &folder("zteam"), "zteam");
    let deck = attach_tui(&daemon, &state_dir);
    assert_card_name(&deck, "yteam", "Orchestrator(B)");
    assert_card_name(&deck, "zteam", "Orchestrator(A)");
}

/// Scenario: A team's start role is `orchestrator` on the daemon, while the folder's config has since renamed it `boss`. One team is running when the real TUI attaches and a second starts while it is attached; both cards are titled as orchestrators.
#[spec("orchestration/card-names/010")]
#[test]
fn card_names_010_a_role_renamed_in_the_config_is_still_an_orchestrator() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let folder = |team: &str| {
        let dir = scratch.path().join(team);
        std::fs::create_dir_all(&dir).expect("create the team's folder");
        let config = format!(
            "[[orchestrations]]\nname = \"{team}\"\n\
             [[orchestrations.roles]]\nname = \"boss\"\ncommand = \"sh\"\nstart = true\n\
             [[orchestrations.roles]]\nname = \"coder\"\ncommand = \"sh\"\n"
        );
        std::fs::write(dir.join(".dot-agent-deck.toml"), config).expect("write the config");
        dir
    };

    start_orchestrator(&daemon, &folder("xteam"), "xteam");
    let deck = attach_tui(&daemon, &scratch.path().join("state"));
    assert_card_name(&deck, "xteam", "Orchestrator");
    start_orchestrator(&daemon, &folder("yteam"), "yteam");
    assert_card_name(&deck, "yteam", "Orchestrator(B)");
    assert_card_name(&deck, "xteam", "Orchestrator(A)");
}
