#![cfg(all(feature = "e2e", unix))]

//! PTY-attached coverage for the three card views `Ctrl+A` cycles (issue #104):
//! the key, the idle line's click and the mouse wheel as the run loop routes
//! them. Every role is a `cat` stand-in, so no agent and no credential.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use spec::spec;

const PANE_INPUT_HINT: &str = "[Command Mode Ctrl+D]";
const CTRL_A: &[u8] = b"\x01";
const CTRL_D: &[u8] = b"\x04";
/// What the Dashboard says while every agent is on an orchestration tab; each
/// deck tab carries the same title, so this is what tells it apart.
const DASHBOARD_EMPTY: &str = "All agents are in orchestration tabs.";

/// Open the fixture's orchestration and return its deck once the orchestrator's
/// pane takes input, with the width of the card column left of it.
fn open_orchestration(rows: u16) -> (TuiDeck, usize) {
    let deck = TuiDeck::builder()
        .with_pty_size(200, rows)
        .launch_with_fixture("card-views");
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e");
    deck.send_keys(b" ");
    deck.wait_for_string("No mode");
    // Issue #2895: the work dir is a git repository, so the form opens on
    // dispatcher; Right ×2 passes No mode to the orchestration.
    deck.send_keys(b"\x1b[C\x1b[C");
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    deck.wait_for_string(PANE_INPUT_HINT);
    deck.wait_until_grid("the orchestrator's pane is drawn", |grid| {
        common::orchestration_pane_left_edge(grid).is_some()
    });
    let width = common::orchestration_pane_left_edge(&deck.snapshot_grid())
        .expect("the pane was just drawn");
    (deck, width)
}

/// The card column of `grid`, which is `width` cells wide.
fn cards(grid: &str, width: usize) -> String {
    grid.lines()
        .map(|line| line.chars().take(width).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn workers_shown(column: &str) -> usize {
    (1..=9)
        .filter(|n| column.contains(&format!("worker-{n}")))
        .count()
}

/// Scenario: Open an orchestration of nine idle workers and type `Ctrl+A` into
/// the orchestrator's pane, which receives it. In command mode `Ctrl+A` then
/// draws Ext 1 and Ext 2, whose `+9 idle` line a click opens and `hide idle`
/// closes; a digit still reaches a hidden card, the tab keeps its view across a
/// visit to the Dashboard, and one more `Ctrl+A` is Classic again.
#[spec("dashboard/card-views/010")]
#[test]
fn card_views_010_ctrl_a_cycles_the_views_of_an_orchestration_tab() {
    let (deck, width) = open_orchestration(40);
    let wait = |what: &str, pred: &dyn Fn(&str) -> bool| {
        deck.wait_until_grid(what, |grid| pred(&cards(grid, width)));
    };
    wait("Classic shows every card", &|c| workers_shown(c) == 9);

    deck.send_keys(b"zqz");
    deck.send_keys(CTRL_A);
    deck.wait_for_string("zqz^A");
    let column = cards(&deck.snapshot_grid(), width);
    assert!(
        !column.contains('├') && !column.contains(" idle"),
        "Ctrl+A in a pane changed the view:\n{column}"
    );

    deck.send_keys(CTRL_D);
    deck.wait_for_absence(PANE_INPUT_HINT);
    deck.send_keys(CTRL_A);
    wait("Ext 1 shares lines and shows every card", &|c| {
        c.contains('├') && workers_shown(c) == 9
    });

    deck.send_keys(CTRL_A);
    wait("Ext 2 hides the idle workers", &|c| {
        c.contains("+9 idle") && !c.contains('├') && workers_shown(c) == 0
    });

    let (col, row) = deck.wait_for_in_grid("+9 idle");
    deck.click(col + 1, row);
    wait("the click shows every card", &|c| {
        c.contains("hide idle") && workers_shown(c) == 9
    });
    let (col, row) = deck.wait_for_in_grid("hide idle");
    deck.click(col + 1, row);
    wait("the click hides them again", &|c| {
        c.contains("+9 idle") && workers_shown(c) == 0
    });

    // Card 3 is the second worker.
    deck.send_keys(b"3");
    deck.wait_for_string(PANE_INPUT_HINT);
    wait("the hidden card is reached by its number", &|c| {
        c.contains("▸ 3 ") && c.contains("worker-2") && c.contains("+8 idle")
    });

    deck.send_keys(CTRL_D);
    deck.wait_for_absence(PANE_INPUT_HINT);
    deck.send_keys(b"h");
    deck.wait_for_string(DASHBOARD_EMPTY);
    // The Dashboard's own view, which leaves the orchestration's alone.
    deck.send_keys(CTRL_A);
    deck.send_keys(b"l");
    deck.wait_for_absence(DASHBOARD_EMPTY);
    wait("the orchestration tab is still in Ext 2", &|c| {
        c.contains(" idle") && !c.contains('├')
    });

    deck.send_keys(CTRL_A);
    wait("Classic again", &|c| {
        !c.contains(" idle") && !c.contains('├') && workers_shown(c) == 9
    });
}

/// Scenario: Open an orchestration with more cards than a short column holds and
/// turn the mouse wheel down over the card column, then back up. The cards
/// scroll and come back, with the orchestrator's card still the selected one.
#[spec("dashboard/card-views/011")]
#[test]
fn card_views_011_the_wheel_over_the_cards_scrolls_them() {
    let (deck, width) = open_orchestration(24);
    deck.send_keys(CTRL_D);
    deck.wait_for_absence(PANE_INPUT_HINT);
    let wait = |what: &str, pred: &dyn Fn(&str) -> bool| {
        deck.wait_until_grid(what, |grid| pred(&cards(grid, width)));
    };
    wait("the first cards, the orchestrator selected", &|c| {
        c.contains("▸ 1 ") && c.contains("worker-1") && !c.contains("worker-9")
    });

    deck.scroll_n(3, 6, true, 20);
    wait("the wheel reached the last card", &|c| {
        c.contains("worker-9") && !c.contains("worker-1") && !c.contains('▸')
    });

    deck.scroll_n(3, 6, false, 20);
    wait("and back, the selection where it was", &|c| {
        c.contains("▸ 1 ") && c.contains("worker-1") && !c.contains("worker-9")
    });
}
