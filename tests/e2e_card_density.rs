#![cfg(all(feature = "e2e", unix))]

//! L2 (real-binary PTY) coverage for the dashboard's card density ladder.
//!
//! Issue #1568 added a 3-row Minimal density that the deck uses only when the
//! 6-row Compact card cannot fit every card. The L1 tests in
//! `tests/render_dashboard.rs` pin the layout decision through the
//! `render_card_grid_to_buffer` seam; this file proves the running binary makes
//! the same decision in a real terminal, with cards that arrive over the hook
//! socket. Decision 6: gated behind the `e2e` feature so `cargo test-fast`
//! never compiles it.

dot_agent_deck_test_harness::link!();

use common::{TuiDeck, write_hook_line};
use spec::spec;

/// Eight cards: more than a 30-row terminal holds at Compact (8 x 6 = 48 rows)
/// and fewer than it holds at Minimal (8 x 3 = 24 rows), whatever the hints bar
/// wraps to at this width.
const CARDS: usize = 8;
const COLS: u16 = 79;
const ROWS: u16 = 30;

/// Inject a synthetic Claude Code `SessionStart` hook so a dashboard card
/// exists. Mirrors `e2e_mouse_inline.rs`.
fn send_session_start(deck: &TuiDeck, session_id: &str, pane_id: &str, cwd: &str) {
    let event = serde_json::json!({
        "session_id": session_id,
        "agent_type": "claude_code",
        "event_type": "session_start",
        "timestamp": "2026-06-07T12:00:00Z",
        "pane_id": pane_id,
        "cwd": cwd,
    });
    write_hook_line(deck.hook_socket_path(), &event.to_string())
        .expect("write SessionStart hook to per-test socket");
}

/// Every card's height, top to bottom, read off the corners in column 0 —
/// at 79 columns the deck draws one card column, so each card starts and ends
/// at the left edge of the screen.
fn card_heights(grid: &str) -> Vec<usize> {
    let mut heights = Vec::new();
    let mut top = None;
    for (y, line) in grid.lines().enumerate() {
        match line.chars().next() {
            Some('┌' | '┏') => top = Some(y),
            Some('└' | '┗') => {
                if let Some(t) = top.take() {
                    heights.push(y - t + 1);
                }
            }
            _ => {}
        }
    }
    heights
}

/// Scenario: Start the deck in a 79x30 terminal and send eight agents' session
/// starts over the hook socket. Every one of the eight cards appears with a
/// border, its name, its `Dir:` and `Last:` counter, and the deck title shows
/// no scroll marker.
#[spec("dashboard/density/009")]
#[test]
fn density_009_real_binary_draws_every_card_at_minimal() {
    let deck = TuiDeck::builder()
        .with_pty_size(COLS, ROWS)
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");

    let ids: Vec<String> = (1..=CARDS).map(|i| format!("minimal-{i:02}")).collect();
    for (i, id) in ids.iter().enumerate() {
        send_session_start(&deck, id, &format!("pane-min-{i:02}"), "/tmp/density-dir");
    }

    // One capture under the parser lock, so the frame the assertions below read
    // is the frame that was judged ready — a redraw cannot land in between.
    let grid = deck.capture_screen_when("every card drawn with a border", |screen| {
        let grid = screen.contents();
        let heights = card_heights(&grid);
        (heights.len() == CARDS
            && heights.iter().all(|height| *height >= 3)
            && ids.iter().all(|id| grid.contains(id.as_str())))
        .then_some(grid)
    });
    for id in &ids {
        assert!(
            grid.contains(id.as_str()),
            "card {id} must be on screen without scrolling:\n{grid}"
        );
    }
    assert_eq!(
        grid.matches("Dir: density-dir").count(),
        CARDS,
        "every card shows its `Dir:`:\n{grid}"
    );
    assert_eq!(
        grid.matches("Last:").count(),
        CARDS,
        "every card keeps its bottom-border counters:\n{grid}"
    );
    assert!(
        !grid.contains('↓') && !grid.contains('↑'),
        "no card is hidden, so the deck title carries no scroll marker:\n{grid}"
    );
}

/// Open the `orch-many-workers` fixture's orchestration from the new-pane form:
/// two Rights move the Mode chip from `dispatcher` past `No mode` to it.
fn open_orchestration(deck: &TuiDeck) {
    deck.send_bytes(b"\x0e");
    deck.send_bytes(b" ");
    deck.wait_for_string("No mode");
    deck.send_bytes(b"\x1b[C\x1b[C");
    deck.send_bytes(b"\r");
    deck.send_bytes(b"\r");
}

/// Scenario: Open an orchestration of an orchestrator and fifteen `cat` workers
/// in a 160x45 terminal. All sixteen cards are on screen with no scroll marker
/// each worker on two or three lines and the orchestrator's bordered
/// card about twice that; then clicking a worker in command mode puts
/// the thick bar on its line.
#[spec("dashboard/density/013")]
#[test]
fn density_013_real_binary_fits_fifteen_workers_on_one_screen() {
    const WORKERS: usize = 15;
    let deck = TuiDeck::builder()
        .with_pty_size(160, 45)
        .launch_with_fixture("orch-many-workers");
    deck.wait_for_string("No active agents");
    open_orchestration(&deck);

    let grid = deck.capture_screen_when("the sixteen-agent orchestration tab", |screen| {
        let grid = screen.contents();
        (grid.contains("16 agent(s)") && common::orchestration_pane_left_edge(&grid).is_some())
            .then_some(grid)
    });
    let edge = common::orchestration_pane_left_edge(&grid).expect("checked above");
    let column: Vec<String> = grid
        .lines()
        .map(|line| line.chars().take(edge).collect())
        .collect();
    let column_text = column.join("\n");

    let rows: Vec<usize> = (1..=WORKERS)
        .map(|n| {
            let name = format!("worker-{n:02}");
            column
                .iter()
                .position(|line| line.contains(&name))
                .unwrap_or_else(|| panic!("{name} is not on screen:\n{grid}"))
        })
        .collect();
    assert!(
        !column_text.contains('↓') && !column_text.contains('↑'),
        "the card column does not scroll:\n{grid}"
    );
    // About 40 lines: the orchestrator takes about two shares of them, and the
    // workers two each, the earlier ones a third from the lines left over.
    let spans: Vec<usize> = rows.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!(
        spans.iter().all(|span| (2..=3).contains(span))
            && spans.windows(2).all(|pair| pair[0] >= pair[1]),
        "each worker takes two or three lines, names on {rows:?}:\n{grid}"
    );
    assert!(
        card_heights(&column_text)
            .first()
            .is_some_and(|lead| (4..=6).contains(lead)),
        "the orchestrator's card takes about two shares:\n{grid}"
    );

    deck.send_bytes(b"\x04");
    let clicked = rows[11];
    deck.click(6, clicked as u16);
    deck.wait_until_grid("the thick bar on the clicked worker", |grid| {
        grid.lines()
            .nth(clicked)
            .is_some_and(|line| line.starts_with('┃') && line.contains("worker-12"))
    });
}
