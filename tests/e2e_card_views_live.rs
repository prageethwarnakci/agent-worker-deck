#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! A real agent working under the card views `Ctrl+A` cycles (issue #117): a
//! `cat` orchestrator and an interactive Claude Haiku worker.

dot_agent_deck_test_harness::link!();

use std::time::Duration;

use common::TuiDeck;
use spec::spec;

const SENTINEL: &str = "card_views_sentinel_3b7a.txt";
const TOKEN: &str = "CARD_VIEWS_OK_3b7a";
const EXT1_PROOF: &str = "card_views_ext1_proof_3b7a.txt";
const EXT2_PROOF: &str = "card_views_ext2_proof_3b7a.txt";
const CTRL_A: &[u8] = b"\x01";
const CTRL_D: &[u8] = b"\x04";
const PANE_INPUT_HINT: &str = "[Command Mode Ctrl+D]";
const BUDGET: Duration = Duration::from_secs(120);

/// The card column of `grid`, which is `width` cells wide, without the product
/// name in its heading: that name holds the worker's.
fn cards(grid: &str, width: usize) -> String {
    grid.lines()
        .map(|line| line.chars().take(width).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
        .replace("agent-worker-deck", "")
}

/// Whether `cards` holds an Ext 1 divider, light or heavy on either side.
fn ext1_divider(cards: &str) -> bool {
    cards.contains(['├', '┡', '┢', '┣'])
}

/// Scenario: Open an orchestration with a real Claude Haiku worker, change to
/// Ext 1 and post it a task that copies a sentinel file: its card reads
/// `Working` and then `Idle`. Change to Ext 2, where the idle worker is hidden
/// behind `+1 idle`, and post a second task: its card comes back reading
/// `Working`.
#[spec("dashboard/card-views/023")]
#[test]
fn card_views_023_a_real_agent_works_under_ext1_and_ext2() {
    skip_unless!(common::check_claude_available());
    let deck = TuiDeck::builder()
        .with_pty_size(180, 40)
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .launch_with_fixture("orch-real-worker");
    deck.wait_for_string("No active agents");
    std::fs::write(deck.workdir().join(SENTINEL), format!("{TOKEN}\n"))
        .expect("write the sentinel");

    deck.send_keys(b"\x0e");
    deck.send_keys(b" ");
    deck.wait_for_string("No mode");
    // Right x2 passes No mode to the orchestration.
    deck.send_keys(b"\x1b[C\x1b[C");
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    deck.wait_for_string(PANE_INPUT_HINT);
    deck.wait_until_grid("the orchestrator's pane is drawn", |grid| {
        common::orchestration_pane_left_edge(grid).is_some()
    });
    let width = common::orchestration_pane_left_edge(&deck.snapshot_grid())
        .expect("the pane was just drawn");
    let wait = |what: &str, pred: &dyn Fn(&str) -> bool| {
        deck.wait_until_grid(what, |grid| pred(&cards(grid, width)));
    };

    let worker = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|record| record.display_name.as_deref() == Some("worker"))
        .expect("the worker role's agent is registered with the daemon");
    let pane = worker.pane_id_env.clone().expect("managed pane identity");
    assert!(
        common::wait_until_panes_settled(
            deck.attach_socket_path(),
            std::slice::from_ref(&worker.id),
            Duration::from_millis(1500),
            Duration::from_secs(3),
            Duration::from_secs(90),
        ),
        "the worker's pane never settled:\n{}",
        deck.snapshot_grid()
    );

    // The sleep keeps the turn up long enough to be seen.
    let post = |proof: &str| {
        let directive = format!(
            "Use Bash exactly once to run: sleep 8; cat '{dir}/{SENTINEL}' > '{dir}/{proof}'. \
             Do not modify any other file. Then reply CARD_VIEWS_DONE and end your turn.",
            dir = deck.workdir().display(),
        );
        common::post_message_on(deck.attach_socket_path(), &pane, &worker.id, &directive)
            .expect("post the task through the worker's inbox");
    };
    let proved = |proof: &str| {
        common::wait_for_file_trimmed_eq(&deck.workdir().join(proof), TOKEN, BUDGET)
            .expect("the real agent copies the sentinel");
    };

    deck.send_keys(CTRL_D);
    deck.wait_for_absence(PANE_INPUT_HINT);
    deck.send_keys(CTRL_A);
    wait("Ext 1 shows both cards on shared lines", &|c| {
        ext1_divider(c) && c.contains("worker")
    });
    post(EXT1_PROOF);
    wait("the worker reads Working in Ext 1", &|c| {
        ext1_divider(c) && c.contains("Working")
    });
    proved(EXT1_PROOF);
    wait("the worker rests in Ext 1", &|c| {
        c.contains("Idle") && !c.contains("Working")
    });

    deck.send_keys(CTRL_A);
    wait("Ext 2 hides the idle worker", &|c| {
        c.contains("+1 idle") && !c.contains("worker")
    });
    post(EXT2_PROOF);
    wait("the working agent is back in Ext 2", &|c| {
        c.contains("worker") && c.contains("Working") && !c.contains("+1 idle")
    });
    proved(EXT2_PROOF);
    wait("and hidden again once it rests", &|c| {
        c.contains("+1 idle") && !c.contains("worker")
    });
}
