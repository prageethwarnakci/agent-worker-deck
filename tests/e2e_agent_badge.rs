#![cfg(all(feature = "e2e", unix))]

//! L2 coverage for the agent badge (issue #12): `<type> (<model>)` on the
//! card title and the command-mode `b` that shows or hides it. Synthetic
//! hook events and stand-in panes only; no real agent. The badge is shown at
//! start and `b` hides it.

use std::time::Duration;

use common::{DaemonProc, TuiDeck, write_hook_line};
use dot_agent_deck::daemon_protocol::AttachRequest;
use dot_agent_deck::event::AgentType;
use spec::spec;

dot_agent_deck_test_harness::link!();

const PANE_INPUT_HINT: &str = "[Command Mode Ctrl+D]";

fn deck() -> TuiDeck {
    let deck = TuiDeck::builder()
        .with_pty_size(180, 40)
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    deck
}

/// A second client of `daemon`, which rebuilds its cards from the snapshots.
fn attached_deck(daemon: &DaemonProc) -> common::TuiDeckBuilder {
    TuiDeck::builder()
        .with_pty_size(180, 40)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            daemon.attach_socket.to_string_lossy().into_owned(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            daemon.hook_socket.to_string_lossy().into_owned(),
        )
}

fn command_mode(deck: &TuiDeck) {
    if deck.snapshot_grid().contains(PANE_INPUT_HINT) {
        deck.send_keys(b"\x04");
        deck.wait_for_absence(PANE_INPUT_HINT);
    }
}

fn send_event(
    deck: &TuiDeck,
    session: &str,
    agent_type: &str,
    event_type: &str,
    second: u32,
    model: Option<&str>,
    tool: Option<&str>,
) {
    let mut event = serde_json::json!({
        "session_id": session,
        "pane_id": format!("pane-{session}"),
        "agent_type": agent_type,
        "event_type": event_type,
        "timestamp": format!("2026-12-30T12:00:{second:02}Z"),
    });
    if let Some(model) = model {
        event["model"] = model.into();
    }
    if let Some(tool) = tool {
        event["tool_name"] = "Read".into();
        event["tool_detail"] = tool.into();
    }
    write_hook_line(deck.hook_socket_path(), &event.to_string()).expect("write the hook event");
}

/// Start a daemon pane that runs `script` and wait until the daemon has it.
fn start_pane(daemon: &DaemonProc, name: &str, script: &str) {
    let path = daemon.home.join(format!("{name}.sh"));
    std::fs::write(&path, script).expect("write the pane script");
    let response = daemon
        .send_attach_request(&AttachRequest::StartAgent {
            command: Some(format!("sh '{}'", path.display())),
            cwd: None,
            rows: 24,
            cols: 80,
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), format!("pane-{name}"))],
            display_name: Some(name.into()),
            tab_membership: None,
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        })
        .expect("StartAgent over the attach socket");
    assert!(response.error.is_none(), "StartAgent: {:?}", response.error);
    daemon.wait_for_agent_count(1, Duration::from_secs(10));
}

/// A daemon pane whose real `hook --agent claude-code` reported
/// `claude-opus-4-1`, then runs `then`.
fn claude_pane(daemon: &DaemonProc, name: &str, then: &str) {
    let events = daemon.subscribe_events();
    let hook = common::claude_hook_line(
        env!("CARGO_BIN_EXE_dot-agent-deck"),
        &format!(
            r#"{{"hook_event_name":"SessionStart","session_id":"{name}","model":"claude-opus-4-1"}}"#
        ),
    );
    start_pane(daemon, name, &format!("{hook}{then}\n"));
    events.wait_for(
        |e| e.session_id == name && e.agent_type == AgentType::ClaudeCode,
        Duration::from_secs(10),
    );
}

/// Scenario: On a fresh TUI, a Claude Code and a Codex card each reporting a model read `ClaudeCode (Opus)` and `Codex (5.1-codex-mini)` without any key. `b` hides both types and models and keeps the cards, saying `Agent badge: hidden`; the next `b` brings them back, saying `Agent badge: shown`.
#[spec("dashboard/agent-badge/001")]
#[test]
fn agent_badge_001_b_shows_and_hides_type_and_model_on_every_card() {
    let deck = deck();
    send_event(
        &deck,
        "claude-bdg",
        "claude_code",
        "session_start",
        0,
        Some("Opus"),
        None,
    );
    deck.wait_for_string("claude-bdg");
    send_event(
        &deck,
        "codex-bdg",
        "codex",
        "session_start",
        1,
        Some("gpt-5.1-codex-mini"),
        None,
    );
    deck.wait_for_string("codex-bdg");

    deck.wait_until_grid("claude-bdg shows its badge", |g| {
        common::card_title_has(g, "claude-bdg", "ClaudeCode (Opus)")
    });
    deck.wait_until_grid("codex-bdg shows its badge", |g| {
        common::card_title_has(g, "codex-bdg", "Codex (5.1-codex-mini)")
    });

    deck.send_keys(b"b");
    deck.wait_for_string("Agent badge: hidden");
    deck.wait_until_grid("both badges gone, both cards kept", |g| {
        g.contains("claude-bdg")
            && g.contains("codex-bdg")
            && !g.contains("ClaudeCode")
            && !g.contains("Codex (")
            && !common::card_title_has(g, "codex-bdg", "Codex")
            && !g.contains("5.1-codex-mini")
    });

    deck.send_keys(b"b");
    deck.wait_for_string("Agent badge: shown");
    deck.wait_until_grid("claude-bdg shows its badge", |g| {
        common::card_title_has(g, "claude-bdg", "ClaudeCode (Opus)")
    });
    deck.wait_until_grid("codex-bdg shows its badge", |g| {
        common::card_title_has(g, "codex-bdg", "Codex (5.1-codex-mini)")
    });
}

/// Scenario: Send one card a series of models and watch its title: vendor prefixes are stripped in any case, a later model replaces the earlier one, and an event without a model keeps it. Then check that a blank model draws no brackets, a long one is cut, and bidi and zero-width characters are removed.
#[spec("dashboard/agent-badge/002")]
#[test]
fn agent_badge_002_card_title_follows_the_reported_model() {
    // Wide enough that a card title holds a model cut to 40 characters.
    let deck = TuiDeck::builder()
        .with_pty_size(270, 40)
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    send_event(
        &deck,
        "norm-card",
        "claude_code",
        "session_start",
        0,
        None,
        None,
    );
    deck.wait_for_string("norm-card");
    deck.wait_until_grid("an unbadged model on norm-card", |g| {
        common::card_title_has(g, "norm-card", "ClaudeCode ")
            && !common::card_title_has(g, "norm-card", "ClaudeCode (")
    });

    let cases = [
        ("claude-sonnet-5", "sonnet-5"),
        ("GPT-5.1", "5.1"),
        ("gemini-3.8-flash-low", "3.8-flash-low"),
        ("Llama-4-scout", "4-scout"),
        ("mistral-large", "large"),
        ("o4-mini", "o4-mini"),
    ];
    for (second, (model, shown)) in (1..).zip(cases) {
        send_event(
            &deck,
            "norm-card",
            "claude_code",
            "thinking",
            second,
            Some(model),
            None,
        );
        let badge = format!("ClaudeCode ({shown})");
        deck.wait_until_grid(&format!("norm-card reads {badge}"), |g| {
            common::card_title_has(g, "norm-card", &badge)
        });
    }

    send_event(
        &deck,
        "norm-card",
        "claude_code",
        "tool_start",
        20,
        None,
        Some("zz-probe-file"),
    );
    deck.wait_for_string("zz-probe-file");
    deck.wait_until_grid("norm-card keeps its model", |g| {
        common::card_title_has(g, "norm-card", "ClaudeCode (o4-mini)")
    });

    send_event(
        &deck,
        "blank-card",
        "claude_code",
        "session_start",
        21,
        Some("   "),
        None,
    );
    deck.wait_until_grid("a blank model draws no brackets", |g| {
        common::card_title_has(g, "blank-card", "ClaudeCode ")
            && !common::card_title_has(g, "blank-card", "ClaudeCode (")
    });

    let long = format!("{}TAILMARK", "m".repeat(50));
    send_event(
        &deck,
        "long-card",
        "claude_code",
        "session_start",
        22,
        Some(&long),
        None,
    );
    deck.wait_for_string(&format!("ClaudeCode ({}", "m".repeat(37)));
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains(&"m".repeat(41)) && !grid.contains("TAILMARK"),
        "the model was not cut to 40:\n{grid}"
    );

    send_event(
        &deck,
        "bidi-card",
        "claude_code",
        "session_start",
        23,
        Some("Son\u{202e}net\u{200b}-x"),
        None,
    );
    deck.wait_until_grid("the model is cleaned", |g| {
        common::card_title_has(g, "bidi-card", "ClaudeCode (Sonnet-x)")
    });
}

/// Scenario: Attach to a daemon holding an empty shell pane, so its card is the `No agent` placeholder, with the badges shown as at start. The placeholder's title row says `No agent` only once, as its status, and an agent-less event carrying a model never draws `No agent (`.
#[spec("dashboard/agent-badge/003")]
#[test]
fn agent_badge_003_placeholder_card_has_no_badge() {
    let daemon = common::spawn_daemon_serve(None, "0");
    start_pane(&daemon, "empty-slot", "sleep 600\n");
    let deck = attached_deck(&daemon).launch_with_fixture("minimal");
    deck.wait_for_string("empty-slot");

    write_hook_line(
        &daemon.hook_socket,
        r#"{"session_id":"none-card","pane_id":"pane-none-card","agent_type":"none","event_type":"session_start","timestamp":"2026-12-30T12:00:00Z","model":"Opus"}"#,
    )
    .expect("write the agent-less event");
    deck.wait_for_string("none-card");

    deck.wait_until_grid("no badge on the placeholder card", |g| {
        !g.contains("No agent (")
            && !g.contains("Opus")
            && common::card_heading(g, "empty-slot")
                .is_some_and(|card| card.top.matches("No agent").count() == 1)
    });
}

/// Scenario: Focus a Claude Code pane that is running `cat`, and type text containing `b`. The text reaches the pane, and back in command mode the badge is still shown.
#[spec("dashboard/agent-badge/004")]
#[test]
fn agent_badge_004_b_typed_into_a_pane_reaches_the_agent() {
    let daemon = common::spawn_daemon_serve(None, "0");
    claude_pane(&daemon, "cat-card", "exec cat");
    let deck = attached_deck(&daemon).launch_with_fixture("minimal");
    deck.wait_for_string("cat-card");

    deck.wait_until_grid("cat-card shows its badge", |g| {
        common::card_title_has(g, "cat-card", "ClaudeCode (opus-4-1)")
    });

    deck.send_keys(b"\r");
    deck.wait_for_string(PANE_INPUT_HINT);
    deck.send_keys(b"zqbqz");
    deck.wait_for_string("zqbqz");

    command_mode(&deck);
    deck.wait_until_grid("cat-card shows its badge", |g| {
        common::card_title_has(g, "cat-card", "ClaudeCode (opus-4-1)")
    });
}

/// Scenario: A pane's Claude Code hook reports a model before any TUI is attached. A TUI shows it from the snapshot; `b` hides the badge and the TUI detaches. A second TUI with the same HOME shows the badge and model again, since the choice is not saved.
#[spec("dashboard/agent-badge/005")]
#[test]
fn agent_badge_005_reconnect_keeps_the_model_but_not_the_toggle() {
    let daemon = common::spawn_daemon_serve(None, "0");
    claude_pane(&daemon, "rec-card", "sleep 600");
    let badged = |g: &str| common::card_title_has(g, "rec-card", "ClaudeCode (opus-4-1)");

    let mut first = attached_deck(&daemon).launch_with_fixture("minimal");
    first.wait_for_string("rec-card");
    command_mode(&first);
    first.wait_until_grid("rec-card shows its model", badged);
    first.send_keys(b"b");
    first.wait_for_string("Agent badge: hidden");
    first.wait_for_absence("ClaudeCode");
    first.send_keys(b"\x03");
    first.wait_for_string("Quit dot-agent-deck?");
    first.send_keys(b"\r");
    assert_eq!(
        first.wait_for_exit_within(Duration::from_secs(30)),
        Some(true),
        "the first TUI must detach:\n{}",
        first.snapshot_grid()
    );

    let second = attached_deck(&daemon)
        .with_env("HOME", first.home_dir().to_string_lossy().into_owned())
        .launch_with_fixture("minimal");
    second.wait_for_string("rec-card");
    second.wait_until_grid("rec-card shows its model again", badged);
}
