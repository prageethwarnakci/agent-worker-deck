#![cfg(feature = "e2e")]

//! L2 (real-binary PTY) coverage for the three-way sidebar (issue #10): command
//! mode's `Ctrl+l` cycles default, narrow and hidden on the Dashboard and on
//! orchestration tabs, one stage for the whole deck. Stub panes only, so it
//! runs in CI.

dot_agent_deck_test_harness::link!();

use std::time::Duration;

use common::{TuiDeck, role_pane_left_edge};
use spec::spec;

/// Wait for the box of the pane named `pane` to start at column `column`.
fn expect_edge(deck: &TuiDeck, pane: &str, column: usize, what: &str) {
    let reached = deck.wait_for_grid_predicate_within(Duration::from_secs(5), |grid| {
        role_pane_left_edge(grid, pane) == Some(column)
    });
    assert!(
        reached,
        "{what}: expected the {pane} pane box at column {column}, got {:?}\nGrid:\n{}",
        role_pane_left_edge(&deck.snapshot_grid(), pane),
        deck.snapshot_grid()
    );
}

/// Scenario: On a 200-column deck with a live shell on the Dashboard, `Ctrl+l`
/// in command mode narrows the sidebar and then hides it, where the shell is
/// resized to the full width and still receives `Ctrl+l` while typed into. A
/// newly opened orchestration tab comes up with its sidebar hidden too, `j`/`k`
/// still move between its roles, and one more `Ctrl+l` brings the default
/// sidebar back on both tabs.
#[spec("tabs/dashboard/001")]
#[test]
fn dashboard_001_ctrl_l_cycles_default_narrow_hidden_for_the_whole_deck() {
    const PANE: &str = "dashsh";
    const SENTINEL: &str = "SIDEBAR_HIDDEN_CLEAR_51d8";

    let deck = TuiDeck::builder()
        .with_pty_size(200, 40)
        .with_continue_session(PANE, "env PS1='SPLIT> ' bash --noprofile --norc -i")
        .launch_with_fixture("orch-deck");
    deck.wait_for_string("[Command Mode Ctrl+D]"); // live PTY, PaneInput mode
    deck.wait_for_string("SPLIT>");
    common::wait_for_card(&deck, "dashsh"); // the pane's sidebar card
    deck.wait_for_string("agent(s)"); // the sidebar's title
    expect_edge(&deck, PANE, 66, "default Dashboard split (33/67)");

    deck.send_bytes(b"\x04"); // Ctrl+D -> command mode
    deck.send_bytes(b"\x0c"); // Ctrl+l
    expect_edge(&deck, PANE, 50, "first Ctrl+l must narrow to 25/75");

    deck.send_bytes(b"\x0c");
    let hidden = deck.wait_for_grid_predicate_within(Duration::from_secs(5), |grid| {
        role_pane_left_edge(grid, PANE) == Some(0)
            && !common::card_is_named(grid, "dashsh")
            && !grid.contains("agent(s)")
    });
    assert!(
        hidden,
        "second Ctrl+l must hide the Dashboard sidebar entirely\nGrid:\n{}",
        deck.snapshot_grid()
    );

    // Back into the shell: Ctrl+l there is the program's clear-screen, and the
    // shell's PTY is now the whole frame less its border.
    deck.send_bytes(b"\x04");
    deck.send_keys(format!("echo {SENTINEL}\r").as_bytes());
    deck.wait_for_string(SENTINEL);
    deck.send_bytes(b"\x0c");
    deck.wait_for_absence(SENTINEL);
    deck.send_keys(b"echo COLS=$(stty size | cut -d' ' -f2).\r");
    deck.wait_for_string("COLS=198.");
    expect_edge(
        &deck,
        PANE,
        0,
        "Ctrl+l while typing must not move the split",
    );
    deck.send_bytes(b"\x04");

    // A tab opened now adopts the hidden stage.
    deck.send_bytes(b"\x0e"); // Ctrl+n -> directory picker
    deck.send_bytes(b" "); // Space -> confirm current dir -> new-pane form
    deck.wait_for_string("No mode");
    deck.send_bytes(b"\x1b[C\x1b[C"); // Right x2 -> [Orch: demo-orch]
    deck.send_bytes(b"\r"); // Mode -> Name
    deck.send_bytes(b"\r"); // submit
    expect_edge(
        &deck,
        "orchestrator",
        0,
        "a new orchestration tab must open with the sidebar hidden",
    );
    let grid = deck.snapshot_grid();
    assert!(
        !common::card_is_named(&grid, "Orchestrator") && !common::card_is_named(&grid, "worker"),
        "a hidden sidebar must draw no role cards\nGrid:\n{grid}"
    );

    deck.send_bytes(b"\x04");
    deck.send_bytes(b"j");
    expect_edge(&deck, "worker", 0, "j must move to the worker while hidden");
    deck.send_bytes(b"k");
    expect_edge(&deck, "orchestrator", 0, "k must move back while hidden");

    deck.send_bytes(b"\x0c");
    expect_edge(
        &deck,
        "orchestrator",
        68,
        "third Ctrl+l must restore the orchestration default (34/66)",
    );
    common::wait_for_card(&deck, "worker");

    deck.send_bytes(b"\x1b[Z"); // Shift+Tab -> Dashboard
    expect_edge(
        &deck,
        PANE,
        66,
        "the Dashboard must be back at its default too",
    );
}
