#![cfg(all(feature = "e2e", unix))]

//! Orchestrator card names through the real attached TUI: the letters are kept
//! while the terminal UI is closed and reopened and the daemon keeps running.
//! The same file holds the dispatcher card labels (issue #37): a dispatcher's
//! card reads `Dispatcher` after its own name, lettered in a pool of its own
//! when several are open. The panes are shell stand-ins that spend no agent
//! credential.

dot_agent_deck_test_harness::link!();

use std::path::Path;
use std::time::Duration;

use common::{DaemonProc, TuiDeck};
use dot_agent_deck::agent_pty::{DOT_AGENT_DECK_PANE_ID, TabMembership};
use dot_agent_deck::authoring_seeds::AuthoringKind;
use dot_agent_deck::daemon_protocol::AttachRequest;
use dot_agent_deck::event::AgentType;
use spec::spec;

const WAIT: Duration = Duration::from_secs(60);

/// Start a one-role orchestration named `team` in `daemon`, and return its
/// agent's id.
fn start_orchestrator(daemon: &DaemonProc, cwd: &Path, team: &str) -> String {
    let cwd = cwd.to_str().expect("folder is UTF-8").to_string();
    let response = daemon
        .send_attach_request(&AttachRequest::StartAgent {
            command: Some("sh -c 'sleep 600'".into()),
            cwd: Some(cwd.clone()),
            rows: 24,
            cols: 80,
            env: vec![(DOT_AGENT_DECK_PANE_ID.into(), format!("names-{team}"))],
            display_name: Some("orchestrator".into()),
            tab_membership: Some(TabMembership::Orchestration {
                name: team.into(),
                role_index: 0,
                role_name: "orchestrator".into(),
                is_start_role: true,
                orchestration_cwd: Some(cwd),
                display_title: Some(team.into()),
                orchestration_id: Some(format!("names-{team}-run")),
            }),
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        })
        .expect("start the orchestrator over the attach socket");
    assert!(response.ok, "start {team}: {:?}", response.error);
    response.id.expect("a started agent has an id")
}

fn attach_tui(daemon: &DaemonProc, state_dir: &Path) -> TuiDeck {
    TuiDeck::builder()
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
        .launch_with_fixture("minimal")
}

/// Open `team`'s tab and wait for its orchestrator card to be titled `name`.
fn assert_card_name(deck: &TuiDeck, team: &str, name: &str) {
    // The tab's label may carry a marker between the name and the `[×]`.
    let (col, row) = deck.wait_for_in_grid(&format!("{team} ["));
    deck.click(col + 1, row);
    assert!(
        common::wait_until(WAIT, || common::card_is_named(&deck.snapshot_grid(), name)),
        "{team}'s orchestrator card must be titled {name:?}; grid:\n{}",
        deck.snapshot_grid()
    );
    let grid = deck.snapshot_grid();
    assert!(!grid.contains("ORCHESTRATOR"), "no badge:\n{grid}");
}

/// Close the terminal UI and leave the daemon and its agents running.
fn quit(mut deck: TuiDeck) {
    deck.send_keys(b"\x03");
    deck.wait_for_string("Quit dot-agent-deck?");
    deck.send_keys(b"\r");
    assert_eq!(
        deck.wait_for_exit_within(Duration::from_secs(10)),
        Some(true),
        "the TUI quits"
    );
}

/// Scenario: With one daemon running, attach and close the real TUI as orchestrations are started and stopped. A lone orchestrator reads `Orchestrator`; with a second they read `(A)` and `(B)`; stopping the first leaves plain `Orchestrator`; and a third takes `(A)` while the second shows `(B)` again, although the TUI was closed in between.
#[spec("orchestration/card-names/005")]
#[test]
fn card_names_005_letters_survive_closing_and_reopening_the_tui() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let state_dir = scratch.path().join("state");
    let folder = |team: &str| {
        let dir = scratch.path().join(team);
        std::fs::create_dir_all(&dir).expect("create the team's folder");
        dir
    };

    let first = start_orchestrator(&daemon, &folder("xteam"), "xteam");
    let deck = attach_tui(&daemon, &state_dir);
    assert_card_name(&deck, "xteam", "Orchestrator");
    quit(deck);

    start_orchestrator(&daemon, &folder("yteam"), "yteam");
    let deck = attach_tui(&daemon, &state_dir);
    assert_card_name(&deck, "xteam", "Orchestrator(A)");
    assert_card_name(&deck, "yteam", "Orchestrator(B)");
    quit(deck);

    let stopped = daemon
        .send_attach_request(&AttachRequest::StopAgent {
            id: first,
            keep_worktree: false,
        })
        .expect("stop the first orchestrator");
    assert!(stopped.ok, "stop: {:?}", stopped.error);
    let deck = attach_tui(&daemon, &state_dir);
    assert_card_name(&deck, "yteam", "Orchestrator");
    quit(deck);

    start_orchestrator(&daemon, &folder("zteam"), "zteam");
    let deck = attach_tui(&daemon, &state_dir);
    assert_card_name(&deck, "yteam", "Orchestrator(B)");
    assert_card_name(&deck, "zteam", "Orchestrator(A)");
}

/// Scenario: A team's start role is `orchestrator` on the daemon, while the folder's config has since renamed it `boss`. One team is running when the real TUI attaches and a second starts while it is attached; both cards are titled as orchestrators.
#[spec("orchestration/card-names/010")]
#[test]
fn card_names_010_a_role_renamed_in_the_config_is_still_an_orchestrator() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let folder = |team: &str| {
        let dir = scratch.path().join(team);
        std::fs::create_dir_all(&dir).expect("create the team's folder");
        let config = format!(
            "[[orchestrations]]\nname = \"{team}\"\n\
             [[orchestrations.roles]]\nname = \"boss\"\ncommand = \"sh\"\nstart = true\n\
             [[orchestrations.roles]]\nname = \"coder\"\ncommand = \"sh\"\n"
        );
        std::fs::write(dir.join(".dot-agent-deck.toml"), config).expect("write the config");
        dir
    };

    start_orchestrator(&daemon, &folder("xteam"), "xteam");
    let deck = attach_tui(&daemon, &scratch.path().join("state"));
    assert_card_name(&deck, "xteam", "Orchestrator");
    start_orchestrator(&daemon, &folder("yteam"), "yteam");
    assert_card_name(&deck, "yteam", "Orchestrator(B)");
    assert_card_name(&deck, "xteam", "Orchestrator(A)");
}

/// Start a dashboard pane named `name` in `daemon` that runs a shell stand-in
/// and is recorded as a Claude Code agent, shaped as the New agent form starts
/// one: no tab, and `kind` as the authoring kind the start declares. A
/// dispatcher declares `Some(AuthoringKind::Dispatcher)`, a plain pane `None`.
/// Returns the agent's id.
fn start_pane(daemon: &DaemonProc, name: &str, kind: Option<AuthoringKind>) -> String {
    let response = daemon
        .send_attach_request(&AttachRequest::StartAgent {
            command: Some("sh -c 'sleep 600'".into()),
            cwd: None,
            rows: 24,
            cols: 80,
            env: vec![(DOT_AGENT_DECK_PANE_ID.into(), format!("label-{name}"))],
            display_name: Some(name.into()),
            tab_membership: None,
            agent_type: Some(AgentType::ClaudeCode),
            seed: None,
            authoring_kind: None,
            client_seeded_kind: kind,
            remember_command: false,
            from_snapshot: false,
        })
        .expect("start the pane over the attach socket");
    assert!(response.ok, "start {name}: {:?}", response.error);
    response.id.expect("a started agent has an id")
}

/// A dispatcher stand-in named `name`. Returns its agent id.
fn start_dispatcher(daemon: &DaemonProc, name: &str) -> String {
    start_pane(daemon, name, Some(AuthoringKind::Dispatcher))
}

/// Stop the agent `id` over the attach socket, as another client closing its
/// pane would.
fn stop_agent(daemon: &DaemonProc, id: &str) {
    let stopped = daemon
        .send_attach_request(&AttachRequest::StopAgent {
            id: id.to_string(),
            keep_worktree: false,
        })
        .expect("stop the agent over the attach socket");
    assert!(stopped.ok, "stop: {:?}", stopped.error);
}

/// What the card titled `name` shows after its name: `Dispatcher`,
/// `Dispatcher(B)`, ... `None` when nothing follows the name.
fn label_of(grid: &str, name: &str) -> Option<String> {
    let row = common::card_heading(grid, name)?.row;
    let after = row.strip_prefix(&format!("{name} · "))?;
    let label: String = after
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '(' | ')'))
        .collect();
    (!label.is_empty()).then_some(label)
}

/// Wait for the card named `name` to be on the dashboard, then for its name row
/// to read `<name> · <label>`. The first wait tells a card that is missing from one
/// that is there without its label.
fn assert_label(deck: &TuiDeck, name: &str, label: &str) {
    assert!(
        common::wait_until(WAIT, || common::card_is_named(&deck.snapshot_grid(), name)),
        "{name}'s card must be on the dashboard; grid:\n{}",
        deck.snapshot_grid()
    );
    let shown = common::wait_until(WAIT, || {
        label_of(&deck.snapshot_grid(), name).as_deref() == Some(label)
    });
    let grid = deck.snapshot_grid();
    assert!(
        shown,
        "{name}'s card must read `{name} · {label}` on its name row, but what follows its name is {:?}; \
         grid:\n{grid}",
        label_of(&grid, name)
    );
}

/// Wait until `names` read `Dispatcher(A)` and `Dispatcher(B)`, one each in
/// either order, and return the one holding `A` and the one holding `B`. Which
/// takes `A` follows the card order, so the tests do not pick it.
fn wait_for_letters<'a>(deck: &TuiDeck, names: [&'a str; 2]) -> (&'a str, &'a str) {
    let holders = |grid: &str| match (label_of(grid, names[0]), label_of(grid, names[1])) {
        (Some(first), Some(second)) => match (first.as_str(), second.as_str()) {
            ("Dispatcher(A)", "Dispatcher(B)") => Some((names[0], names[1])),
            ("Dispatcher(B)", "Dispatcher(A)") => Some((names[1], names[0])),
            _ => None,
        },
        _ => None,
    };
    let lettered = common::wait_until(WAIT, || holders(&deck.snapshot_grid()).is_some());
    let grid = deck.snapshot_grid();
    assert!(
        lettered,
        "{} and {} must read Dispatcher(A) and Dispatcher(B), one each, but what follows their \
         names is {:?} and {:?}; grid:\n{grid}",
        names[0],
        names[1],
        label_of(&grid, names[0]),
        label_of(&grid, names[1])
    );
    holders(&grid).unwrap_or_else(|| panic!("the letters changed under the read; grid:\n{grid}"))
}

/// Leave pane input when the focused pane holds the keyboard, so that the next
/// key reaches the deck and not the pane.
fn leave_pane_input(deck: &TuiDeck) {
    if deck.snapshot_grid().contains("[Command Mode Ctrl+D]") {
        deck.send_keys(b"\x04"); // Ctrl+D -> command mode
        deck.wait_for_absence("[Command Mode Ctrl+D]");
    }
}

/// Open a dispatcher named `name` from the New agent form, as a person does:
/// Ctrl+n, Space for the deck's own folder, the dispatcher mode, the name, a
/// stand-in command that needs no agent binary, and the `[Submit]` button.
fn open_dispatcher_from_form(deck: &TuiDeck, name: &str) {
    leave_pane_input(deck);
    deck.send_keys(b"\x0e"); // Ctrl+n -> directory picker
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" "); // confirm the deck's folder -> the form
    deck.wait_for_string("No mode");
    // Left x8: `dispatcher` is the first mode and the cycler stops there.
    deck.send_keys(b"\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D");
    deck.wait_for_string("dispatcher mode");
    deck.send_keys(b"\r"); // Mode -> Name
    deck.send_keys(&[0x7f; 96]); // clear the name the form proposes
    deck.send_keys(name.as_bytes());
    deck.send_keys(b"\r"); // Name -> Command
    deck.send_keys(&[0x7f; 400]); // clear the command the form proposes
    deck.send_keys(b"sleep 600");
    let (col, row) = deck.wait_for_in_grid("[Submit]");
    deck.click(col, row);
    deck.wait_for_absence("[Submit]");
}

/// Scenario: With a plain pane already on the dashboard, open the New agent form in the real TUI, choose dispatcher mode, name the pane `my-project` and start it. Its name row reads `my-project · Dispatcher` with no letter, and the plain pane's name row has nothing after its name.
#[spec("dispatch/card-label/001")]
#[test]
fn card_label_001_a_dispatcher_opened_from_the_form_reads_dispatcher() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let state_dir = scratch.path().join("state");

    start_pane(&daemon, "plain-notes", None);
    let deck = attach_tui(&daemon, &state_dir);
    assert!(
        common::wait_until(WAIT, || common::card_is_named(
            &deck.snapshot_grid(),
            "plain-notes"
        )),
        "the plain pane's card must be on the dashboard; grid:\n{}",
        deck.snapshot_grid()
    );

    open_dispatcher_from_form(&deck, "my-project");
    assert!(
        daemon
            .wait_for_agent_where(
                |record| record.display_name.as_deref() == Some("my-project")
                    && record.authoring_kind == Some(AuthoringKind::Dispatcher),
                WAIT,
            )
            .is_some(),
        "the form must start my-project as a dispatcher; the daemon holds {:?}",
        daemon.agent_records()
    );

    assert_label(&deck, "my-project", "Dispatcher");
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains("Dispatcher("),
        "a lone dispatcher carries no letter:\n{grid}"
    );
    assert!(
        label_of(&grid, "plain-notes").is_none(),
        "a pane that is not a dispatcher carries no label:\n{grid}"
    );
}

/// Scenario: Start two dispatcher stand-ins on the daemon and attach the real TUI: they read `Dispatcher(A)` and `Dispatcher(B)`. Stop the one holding `A` from outside the TUI and the other reads plain `Dispatcher`; then open a third dispatcher from the form, which takes `Dispatcher(A)` while the older one shows `Dispatcher(B)` again.
#[spec("dispatch/card-label/002")]
#[test]
fn card_label_002_letters_stay_with_their_pane_until_it_closes() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let state_dir = scratch.path().join("state");

    let alpha = start_dispatcher(&daemon, "alpha-proj");
    let beta = start_dispatcher(&daemon, "beta-proj");
    let deck = attach_tui(&daemon, &state_dir);
    let (holds_a, holds_b) = wait_for_letters(&deck, ["alpha-proj", "beta-proj"]);

    // The pane holding `A` closes: its card goes, and the other reads plain.
    let id_of_a = if holds_a == "alpha-proj" {
        &alpha
    } else {
        &beta
    };
    stop_agent(&daemon, id_of_a);
    let settled = common::wait_until(WAIT, || {
        let grid = deck.snapshot_grid();
        !common::card_is_named(&grid, holds_a)
            && label_of(&grid, holds_b).as_deref() == Some("Dispatcher")
    });
    let grid = deck.snapshot_grid();
    assert!(
        settled,
        "with {holds_a} stopped its card must go and {holds_b} must read plain Dispatcher, but \
         what follows {holds_b}'s name is {:?}; grid:\n{grid}",
        label_of(&grid, holds_b)
    );

    // A new dispatcher takes the lowest free letter; the older one keeps its own.
    open_dispatcher_from_form(&deck, "gamma-proj");
    let lettered = common::wait_until(WAIT, || {
        let grid = deck.snapshot_grid();
        label_of(&grid, "gamma-proj").as_deref() == Some("Dispatcher(A)")
            && label_of(&grid, holds_b).as_deref() == Some("Dispatcher(B)")
    });
    let grid = deck.snapshot_grid();
    assert!(
        lettered,
        "the new dispatcher must read Dispatcher(A) and {holds_b}, which held B, Dispatcher(B), \
         but what follows their names is {:?} and {:?}; grid:\n{grid}",
        label_of(&grid, "gamma-proj"),
        label_of(&grid, holds_b)
    );
}

/// Scenario: Start one orchestration and one dispatcher stand-in on the daemon and attach the real TUI. The orchestrator's card reads plain `Orchestrator` and the dispatcher's card reads plain `Dispatcher`, because the two kinds are lettered apart and neither takes a letter from the other.
#[spec("dispatch/card-label/003")]
#[test]
fn card_label_003_dispatchers_and_orchestrators_are_lettered_apart() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let state_dir = scratch.path().join("state");
    let team_folder = scratch.path().join("xteam");
    std::fs::create_dir_all(&team_folder).expect("create the team's folder");

    start_orchestrator(&daemon, &team_folder, "xteam");
    start_dispatcher(&daemon, "my-project");
    let deck = attach_tui(&daemon, &state_dir);

    assert_card_name(&deck, "xteam", "Orchestrator");
    // Attaching can select the orchestration's tab; the dispatcher's card is on
    // the Dashboard.
    let (col, row) = deck.wait_for_in_grid("Dashboard");
    deck.click(col + 1, row);
    assert_label(&deck, "my-project", "Dispatcher");
}

/// Scenario: Start a dispatcher stand-in on the daemon before any TUI attaches, then attach the real TUI, close it and attach again, starting a second dispatcher in between and stopping the first before the last attach. Each time the TUI builds its cards from what the daemon holds: a lone dispatcher reads `Dispatcher`, two read `Dispatcher(A)` and `Dispatcher(B)`, and the one left reads `Dispatcher` again.
#[spec("dispatch/card-label/004")]
#[test]
fn card_label_004_a_dispatcher_started_before_the_tui_attached_is_labelled() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let state_dir = scratch.path().join("state");

    let first = start_dispatcher(&daemon, "alpha-proj");
    let deck = attach_tui(&daemon, &state_dir);
    assert_label(&deck, "alpha-proj", "Dispatcher");
    leave_pane_input(&deck);
    quit(deck);

    start_dispatcher(&daemon, "beta-proj");
    let deck = attach_tui(&daemon, &state_dir);
    wait_for_letters(&deck, ["alpha-proj", "beta-proj"]);
    leave_pane_input(&deck);
    quit(deck);

    stop_agent(&daemon, &first);
    let deck = attach_tui(&daemon, &state_dir);
    assert_label(&deck, "beta-proj", "Dispatcher");
    let grid = deck.snapshot_grid();
    assert!(
        !common::card_is_named(&grid, "alpha-proj"),
        "the stopped dispatcher's card must not come back:\n{grid}"
    );
}

/// Scenario: Start three dispatcher stand-ins on one daemon and attach the real TUI: they read `Dispatcher(A)`, `Dispatcher(B)` and `Dispatcher(C)`. Close the TUI, stop the one holding `A` from outside, and attach again to the same running daemon: the other two read the letters they held before, and a dispatcher opened from the form takes the free `Dispatcher(A)`.
#[spec("dispatch/card-label/012")]
#[test]
fn card_label_012_letters_survive_closing_and_reopening_the_tui() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let state_dir = scratch.path().join("state");

    let names = ["alpha-proj", "beta-proj", "gamma-proj"];
    let ids: Vec<String> = names
        .iter()
        .map(|name| start_dispatcher(&daemon, name))
        .collect();
    let deck = attach_tui(&daemon, &state_dir);
    let letters_of = |deck: &TuiDeck| -> Vec<Option<String>> {
        let grid = deck.snapshot_grid();
        names.iter().map(|name| label_of(&grid, name)).collect()
    };
    let all_lettered = |letters: &[Option<String>]| {
        let mut shown: Vec<&str> = letters.iter().flatten().map(String::as_str).collect();
        shown.sort_unstable();
        shown == ["Dispatcher(A)", "Dispatcher(B)", "Dispatcher(C)"]
    };
    let lettered = common::wait_until(WAIT, || all_lettered(&letters_of(&deck)));
    let before = letters_of(&deck);
    assert!(
        lettered,
        "the three dispatchers must read Dispatcher(A), (B) and (C), but they read {before:?}; \
         grid:\n{}",
        deck.snapshot_grid()
    );
    leave_pane_input(&deck);
    quit(deck);

    // The one holding `A` closes while no TUI is open.
    let a = before
        .iter()
        .position(|label| label.as_deref() == Some("Dispatcher(A)"))
        .expect("one holds A");
    stop_agent(&daemon, &ids[a]);

    let deck = attach_tui(&daemon, &state_dir);
    let expected: Vec<Option<String>> = before
        .iter()
        .enumerate()
        .map(|(index, label)| if index == a { None } else { label.clone() })
        .collect();
    let kept = common::wait_until(WAIT, || letters_of(&deck) == expected);
    assert!(
        kept,
        "after the TUI reopens the two left must keep their letters {expected:?}, but they read \
         {:?}; grid:\n{}",
        letters_of(&deck),
        deck.snapshot_grid()
    );

    // A new dispatcher takes the letter that is free.
    open_dispatcher_from_form(&deck, "delta-proj");
    assert!(
        common::wait_until(WAIT, || label_of(&deck.snapshot_grid(), "delta-proj")
            .as_deref()
            == Some("Dispatcher(A)")),
        "the new dispatcher must take the free Dispatcher(A); grid:\n{}",
        deck.snapshot_grid()
    );
    assert_eq!(
        letters_of(&deck),
        expected,
        "and the two older ones keep theirs"
    );
}
