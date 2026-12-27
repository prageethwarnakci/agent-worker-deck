#![cfg(feature = "e2e")]

//! L2 coverage for the dashboard title carrying this product's name. The title
//! row is painted by the private `render_frame` (`src/ui.rs`), so the real
//! binary under a PTY is what shows it as a user sees it.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use spec::spec;

/// Scenario: Launch the deck against the empty `minimal` fixture and wait for
/// the dashboard's empty state. The title row must read `agent-worker-deck`
/// and no title may read upstream's `dot-agent-deck`.
#[spec("dashboard/title/001")]
#[test]
fn title_001_bar_shows_agent_worker_deck_not_upstream_name() {
    let deck = TuiDeck::launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");

    let grid = deck.snapshot_grid();
    assert!(
        grid.lines()
            .next()
            .is_some_and(|title| title.starts_with(" agent-worker-deck — 0 agent(s)")),
        "the title row must read `agent-worker-deck`:\n{grid}"
    );
    assert!(
        !grid.contains("dot-agent-deck —"),
        "no title may read upstream's `dot-agent-deck`:\n{grid}"
    );
}
