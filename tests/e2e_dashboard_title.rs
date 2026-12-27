#![cfg(feature = "e2e")]

//! L2 coverage for the dashboard title carrying this product's name. The title
//! row is painted by the private `render_frame` (`src/ui.rs`), so the real
//! binary under a PTY is what shows it as a user sees it. A deck with no
//! agents draws no title row, so the test opens an orchestration first.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use spec::spec;

/// Scenario: Open the `orch-deck` fixture's orchestration, then click the
/// `Dashboard` tab header. The dashboard's title must read `agent-worker-deck`
/// and no title may read upstream's `dot-agent-deck`.
#[spec("dashboard/title/001")]
#[test]
fn title_001_bar_shows_agent_worker_deck_not_upstream_name() {
    let deck = TuiDeck::launch_with_fixture("orch-deck");
    deck.wait_for_string("No active agents");

    deck.send_bytes(b"\x0e"); // Ctrl+N → directory picker
    deck.wait_for_string("Select Directory");
    deck.send_bytes(b" "); // Space: choose current dir → new-pane form
    deck.wait_for_string("Mode:");
    deck.send_bytes(b"\x1b[C\x1b[C"); // past No mode → the orchestration
    deck.wait_for_string("demo-orch");
    deck.send_bytes(b"\r\r"); // Mode → Name → submit

    let (col, row) = deck.wait_for_in_grid("Dashboard");
    deck.click(col + 1, row);
    deck.wait_for_string("agent(s)");

    let grid = deck.snapshot_grid();
    assert!(
        grid.contains("agent-worker-deck \u{2014}"),
        "the title row must read `agent-worker-deck`:\n{grid}"
    );
    assert!(
        !grid.contains("dot-agent-deck \u{2014}"),
        "no title may read upstream's `dot-agent-deck`:\n{grid}"
    );
}
