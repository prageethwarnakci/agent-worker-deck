#![cfg(all(feature = "e2e", unix))]

//! L2 (real-binary PTY) coverage for the dashboard's card density ladder.
//!
//! Issue #104 sizes every card to fit one screen, boxed, with neighbouring
//! cards sharing a divider line. The L1 tests in
//! `tests/render_dashboard.rs` pin the layout decision through the
//! `render_card_grid_to_buffer` seam; this file proves the running binary makes
//! the same decision in a real terminal, with cards that arrive over the hook
//! socket. Decision 6: gated behind the `e2e` feature so `cargo test-fast`
//! never compiles it.

dot_agent_deck_test_harness::link!();

use common::{TuiDeck, write_hook_line};
use spec::spec;

/// Eight cards: a 30-row terminal gives each three or four lines, so the column
/// is compact whatever the hints bar wraps to at this width.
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

/// The glyphs a card's first line can open with at the left edge: a top corner,
/// or the join of a divider shared with the card above, thin or thick.
const CARD_OPENERS: &str = "┌┏┍┎├┝┞┟┠┡┢┣";

/// Every card's height, top to bottom, read off column 0: its opening line and
/// content lines. The card column starts at the left edge of the screen.
fn card_heights(grid: &str) -> Vec<usize> {
    let mut heights: Vec<usize> = Vec::new();
    let mut open = false;
    for line in grid.lines() {
        match line.chars().next() {
            Some(c) if CARD_OPENERS.contains(c) => {
                heights.push(1);
                open = true;
            }
            Some('│' | '┃') if open => *heights.last_mut().expect("an open card") += 1,
            _ => open = false,
        }
    }
    heights
}

/// The lines that close a card column.
fn closing_lines(grid: &str) -> usize {
    grid.lines()
        .filter(|line| line.starts_with(['└', '┕', '┖', '┗']))
        .count()
}

/// Scenario: Start the deck in a 79x30 terminal and send eight agents' session
/// starts over the hook socket. The eight cards are one boxed column with shared
/// dividers and one closing line, each with its name on its divider and its
/// directory inside, and the deck title shows no scroll marker.
#[spec("dashboard/density/009")]
#[test]
fn density_009_real_binary_draws_every_card_boxed() {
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
    let grid = deck.capture_screen_when("eight cards sharing dividers", |screen| {
        let grid = screen.contents();
        (card_heights(&grid).len() == CARDS && ids.iter().all(|id| grid.contains(id.as_str())))
            .then_some(grid)
    });
    assert_eq!(
        closing_lines(&grid),
        1,
        "one line closes the column:\n{grid}"
    );
    assert!(
        card_heights(&grid).iter().all(|height| *height >= 2),
        "every card has a content line:\n{grid}"
    );
    for id in &ids {
        assert!(
            grid.lines()
                .any(|line| line.starts_with(|c| CARD_OPENERS.contains(c))
                    && line.contains(id.as_str())),
            "{id}: the name is on the card's divider:\n{grid}"
        );
    }
    assert_eq!(
        grid.matches("density-dir").count(),
        CARDS,
        "every card shows its directory:\n{grid}"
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
/// in a 160x45 terminal. All sixteen cards are on screen, boxed with shared
/// dividers and no scroll marker, each worker two or three lines and the
/// orchestrator about twice that; then clicking a worker in command mode marks
/// its divider with `▸`.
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
    let heights = card_heights(&column_text);
    assert_eq!(heights.len(), WORKERS + 1, "every card is boxed:\n{grid}");
    assert_eq!(closing_lines(&column_text), 1, "{grid}");
    assert!(
        heights[1..].iter().all(|height| (2..=3).contains(height))
            && heights[1..].windows(2).all(|pair| pair[0] >= pair[1]),
        "each worker takes two or three lines, got {heights:?}:\n{grid}"
    );
    assert!(
        (4..=6).contains(&heights[0]),
        "the orchestrator's card takes about two shares:\n{grid}"
    );

    deck.send_bytes(b"\x04");
    let clicked = rows[11];
    deck.click(6, clicked as u16);
    deck.wait_until_grid("the clicked worker marked on its divider", |grid| {
        grid.lines()
            .nth(clicked)
            .is_some_and(|line| line.contains('▸') && line.contains("worker-12"))
    });
}
