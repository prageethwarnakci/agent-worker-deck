#![cfg(unix)]

//! Fast coverage for the model name behind the agent badge (issue #12): the
//! wire field, what the deck keeps of it, and which hook payloads supply it.
//! Events and snapshots are built and read as JSON, the form they cross the
//! sockets in.

#[path = "../src/test_temp.rs"]
mod test_temp;

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use dot_agent_deck::event::{AgentEvent, AgentType};
use dot_agent_deck::state::{AppState, SessionSnapshot};
use serde_json::{Value, json};
use spec::spec;

const PANE: &str = "badge-model-pane";

fn event_json(event_type: &str, second: u32, model: Option<&str>) -> Value {
    let mut event = json!({
        "session_id": "badge-model",
        "agent_type": "claude_code",
        "event_type": event_type,
        "timestamp": format!("2026-12-30T12:00:{second:02}Z"),
        "pane_id": PANE,
    });
    if let Some(model) = model {
        event["model"] = json!(model);
    }
    event
}

fn apply(state: &mut AppState, event: Value) {
    let event: AgentEvent = serde_json::from_value(event).expect("parse the AgentEvent");
    state.apply_event(event);
}

/// The snapshot a reconnecting TUI would receive for the only session.
fn snapshot_json(state: &AppState) -> Value {
    let session = state.sessions.values().next().expect("one session");
    serde_json::to_value(session.live_snapshot()).expect("serialize the snapshot")
}

/// Scenario: Parse an event and a session snapshot that carry `model` and serialize them again, then do the same without it. The model survives the round trip, and a payload from an older build parses and gains no `model` key.
#[spec("dashboard/agent-badge/006")]
#[test]
fn agent_badge_006_model_is_an_optional_wire_field() {
    let round_trip_event = |value: Value| {
        let event: AgentEvent = serde_json::from_value(value).expect("parse the AgentEvent");
        serde_json::to_value(event).expect("serialize the AgentEvent")
    };
    let round_trip_snapshot = |value: Value| {
        let snapshot: SessionSnapshot =
            serde_json::from_value(value).expect("parse the SessionSnapshot");
        serde_json::to_value(snapshot).expect("serialize the SessionSnapshot")
    };

    let old = round_trip_event(event_json("session_start", 0, None));
    assert!(old.get("model").is_none(), "an unset model was sent: {old}");
    let old = round_trip_snapshot(json!({"status": "Idle", "tool_count": 0}));
    assert!(old.get("model").is_none(), "an unset model was sent: {old}");

    let new = round_trip_event(event_json("session_start", 0, Some("Opus")));
    assert_eq!(new["model"], "Opus", "AgentEvent dropped its model: {new}");
    let new = round_trip_snapshot(json!({"status": "Idle", "tool_count": 0, "model": "Opus"}));
    assert_eq!(
        new["model"], "Opus",
        "SessionSnapshot dropped its model: {new}"
    );
}

/// Scenario: Feed one session a model, a different one, then an event with none, and read the snapshot after each. Then feed a model holding bidi, zero-width and control characters, the card title's `·` separator, and an over-long one, and check what the snapshot keeps.
#[spec("dashboard/agent-badge/007")]
#[test]
fn agent_badge_007_snapshot_keeps_the_latest_clean_bounded_model() {
    let mut state = AppState::default();
    state.register_pane(PANE.to_string());

    apply(&mut state, event_json("session_start", 0, Some("Opus")));
    let snapshot = snapshot_json(&state);
    assert_eq!(snapshot["model"], "Opus", "no model kept: {snapshot}");

    apply(&mut state, event_json("thinking", 1, Some("Haiku")));
    assert_eq!(snapshot_json(&state)["model"], "Haiku", "not replaced");

    apply(&mut state, event_json("tool_start", 2, None));
    assert_eq!(
        snapshot_json(&state)["model"],
        "Haiku",
        "an event without a model cleared it"
    );

    apply(&mut state, event_json("thinking", 3, Some("Opus · other")));
    assert_eq!(
        snapshot_json(&state)["model"],
        "Opus  other",
        "a model name cannot contain the title separator"
    );

    let hostile = "Son\u{202e}net\u{200b}\u{7}-ev\u{1b}il";
    apply(&mut state, event_json("thinking", 4, Some(hostile)));
    assert_eq!(snapshot_json(&state)["model"], "Sonnet-evil");

    let long = "m".repeat(60);
    apply(&mut state, event_json("thinking", 5, Some(&long)));
    let snapshot = snapshot_json(&state);
    let kept = snapshot["model"].as_str().expect("a model string");
    let letters = kept.chars().filter(|c| *c == 'm').count();
    assert!(
        kept.chars().count() <= 40 && (37..=40).contains(&letters),
        "the model must be cut to 40, got {kept:?}"
    );
}

/// Scenario: Take the snapshot of a session that reported a model, send it as JSON to a fresh TUI state the way reconnect hydration does, and check the rebuilt session still has the model.
#[spec("dashboard/agent-badge/008")]
#[test]
fn agent_badge_008_model_survives_snapshot_hydration() {
    let mut daemon = AppState::default();
    daemon.register_pane(PANE.to_string());
    apply(&mut daemon, event_json("session_start", 0, Some("Opus")));
    let wire = snapshot_json(&daemon).to_string();
    let snapshot: SessionSnapshot = serde_json::from_str(&wire).expect("parse the snapshot");

    let mut tui = AppState::default();
    tui.register_pane(PANE.to_string());
    tui.seed_hydrated_session(
        PANE.to_string(),
        None,
        Some(AgentType::ClaudeCode),
        Some("badge-model-agent".to_string()),
        Some(&snapshot),
    );

    let rebuilt = snapshot_json(&tui);
    assert_eq!(
        rebuilt["model"], "Opus",
        "the model was lost on reconnect: snapshot={wire} rebuilt={rebuilt}"
    );
}

/// Run `hook --agent <agent>` on `payload` and return the event it emits.
fn invoke_hook(agent: &str, payload: &str) -> Value {
    let temp = test_temp::tempdir().expect("create the hook socket directory");
    let socket = temp.path().join("hook.sock");
    let listener = UnixListener::bind(&socket).expect("bind the hook socket");
    listener
        .set_nonblocking(true)
        .expect("make the hook listener nonblocking");

    let mut child = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["hook", "--agent", agent])
        .env("HOME", temp.path())
        .env("DOT_AGENT_DECK_SOCKET", &socket)
        .env("DOT_AGENT_DECK_PANE_ID", PANE)
        .env("DOT_AGENT_DECK_AGENT_ID", "badge-model-agent")
        .env_remove("DOT_AGENT_DECK_PANE_CAPABILITY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the hook command");
    child
        .stdin
        .take()
        .expect("hook stdin")
        .write_all(payload.as_bytes())
        .expect("write the hook payload");
    let output = child.wait_with_output().expect("wait for the hook command");
    assert!(output.status.success(), "hook failed: {output:?}");

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_nonblocking(false).expect("blocking read");
                let mut text = String::new();
                stream.read_to_string(&mut text).expect("read the frame");
                let event = text
                    .lines()
                    .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                    .find(|frame| frame.get("event_type").is_some());
                if let Some(event) = event {
                    return event;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("accept the hook connection: {e}"),
        }
    }
    panic!("the {agent} hook emitted no event");
}

/// Scenario: Run the real hook command on a Claude Code `SessionStart` and a Codex `PostToolUse` payload carrying `model`, and check each emitted event carries it. A `model` that is not a string must not lose the event, and a Claude Code subagent's model is not reported.
#[spec("dashboard/agent-badge/009")]
#[test]
fn agent_badge_009_claude_and_codex_hooks_report_the_model() {
    let claude = |model: Value| {
        json!({
            "session_id": "badge-claude",
            "hook_event_name": "SessionStart",
            "source": "startup",
            "model": model,
        })
        .to_string()
    };
    let event = invoke_hook("claude-code", &claude(json!({"id": "opus"})));
    assert_eq!(event["event_type"], "session_start", "event lost: {event}");

    let event = invoke_hook("claude-code", &claude(json!("claude-opus-4-1")));
    assert_eq!(event["model"], "claude-opus-4-1", "Claude Code: {event}");

    let tool = |subagent: Option<&str>| {
        let mut payload = json!({
            "session_id": "badge-claude",
            "hook_event_name": "PreToolUse",
            "model": "claude-haiku-4-5",
            "tool_name": "Bash",
            "tool_use_id": "shell-0",
            "tool_input": {"command": "true"},
        });
        if let Some(id) = subagent {
            payload["agent_id"] = json!(id);
        }
        invoke_hook("claude-code", &payload.to_string())
    };
    let event = tool(None);
    assert_eq!(event["model"], "claude-haiku-4-5", "tool hook: {event}");
    let event = tool(Some("agent-badge-child"));
    assert!(event.get("model").is_none(), "subagent's model: {event}");

    let codex = json!({
        "session_id": "badge-codex",
        "turn_id": "badge-turn",
        "hook_event_name": "PostToolUse",
        "model": "gpt-5.1-codex-mini",
        "tool_name": "Bash",
        "tool_use_id": "shell-1",
        "tool_input": {"command": "true"},
        "tool_response": "Exit code: 0\nOutput:\n",
    });
    let event = invoke_hook("codex", &codex.to_string());
    assert_eq!(event["model"], "gpt-5.1-codex-mini", "Codex: {event}");
}

/// Scenario: Run the real hook command on a captured Antigravity `PostToolUse` payload, which names its model in `modelName`, and check the emitted event carries it as `model`.
#[spec("dashboard/agent-badge/010")]
#[test]
fn agent_badge_010_antigravity_hooks_report_the_model() {
    let payload = include_str!("fixtures/antigravity/post-tool-use-run-command.json");
    let native: Value = serde_json::from_str(payload).expect("parse the fixture");
    assert!(native["modelName"].is_string(), "fixture names no model");

    let event = invoke_hook("antigravity", payload);
    assert_eq!(event["model"], native["modelName"], "Antigravity: {event}");
}
