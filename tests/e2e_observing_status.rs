#![cfg(all(feature = "e2e", unix))]

//! Issue #33: an orchestrator whose worker still holds its task reads
//! `Observing`, across a terminal UI reconnect, until the worker reports; that
//! worker, idle, reads `Idle (delegated)` for as long.

dot_agent_deck_test_harness::link!();

#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/inbox_route.rs"]
mod route;

use std::path::Path;
use std::time::Duration;

use common::{DaemonProc, TuiDeck};
use serde_json::{Value, json};
use spec::spec;

const WAIT: Duration = Duration::from_secs(20);

fn record(daemon: &DaemonProc, pane: &str) -> Value {
    let reply = inbox::attach(daemon, json!({"op": "list-agents"}));
    reply["agent_records"]
        .as_array()
        .and_then(|records| records.iter().find(|r| r["pane_id_env"] == pane))
        .cloned()
        .unwrap_or_else(|| panic!("no record for pane {pane}: {reply}"))
}

fn attach_tui(daemon: &DaemonProc, state_dir: &Path) -> TuiDeck {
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
        .with_env("DOT_AGENT_DECK_STATE_DIR", state_dir.to_string_lossy())
        .launch_with_fixture("minimal");
    let (col, row) = deck.wait_for_in_grid("route [");
    deck.click(col + 1, row);
    deck
}

fn shows_observing(deck: &TuiDeck) {
    assert!(
        common::wait_until(WAIT, || deck.snapshot_grid().contains("Observing")),
        "no card reads Observing:\n{}",
        deck.snapshot_grid()
    );
}

fn quit(mut deck: TuiDeck) {
    deck.send_keys(b"\x03");
    deck.wait_for_in_grid("Quit dot-agent-deck?");
    deck.send_keys(b"\r");
    deck.wait_for_exit_within(WAIT);
}

/// Scenario: A terminal UI attached to a team whose orchestrator has delegated a task and gone idle shows its card as Observing and the idle worker's as Idle (delegated), shows both again after the UI is closed and reopened, and drops them when the worker reports.
#[spec("orchestration/observing/001")]
#[test]
fn observing_001_an_orchestrator_with_an_open_task_reads_observing() {
    let daemon = inbox::daemon_unbound(&[]);
    let (orch, worker) = route::team(&daemon, false);
    inbox::status(&daemon, &orch, "idle", "codex");
    assert!(record(&daemon, &orch.id)["observing"].is_null());

    let id = route::delegate(&daemon, &orch, "count the files", false);
    assert!(
        common::wait_until(WAIT, || record(&daemon, &orch.id)["observing"] == true),
        "the orchestrator is never marked observing"
    );
    inbox::status(&daemon, &orch, "idle", "codex");
    inbox::status(&daemon, &worker, "idle", "codex");

    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let state_dir = scratch.path().join("state");
    let deck = attach_tui(&daemon, &state_dir);
    shows_observing(&deck);
    quit(deck);

    let deck = attach_tui(&daemon, &state_dir);
    shows_observing(&deck);
    assert!(
        common::wait_until(WAIT, || deck.snapshot_grid().contains("Idle (delegated)")),
        "the worker's card does not say it owes a report:\n{}",
        deck.snapshot_grid()
    );

    route::report(&daemon, &worker, &id, "done");
    assert!(
        common::wait_until(WAIT, || !deck.snapshot_grid().contains("Observing")),
        "the card still reads Observing:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        common::wait_until(WAIT, || !deck.snapshot_grid().contains("(delegated)")),
        "the worker's card still says it owes a report:\n{}",
        deck.snapshot_grid()
    );
    assert!(record(&daemon, &orch.id)["observing"].is_null());
}
