//! What the card views draw (issue #104). These live here rather than under
//! `tests/` because the public render seams draw Classic only: a view is chosen
//! per tab by the run loop, which no seam goes through.

use super::super::tests::make_session;
use super::*;
use crate::event::{AgentEvent, LiveTarget, TargetKind, Writable};
use spec::spec;

const WIDTH: u16 = 60;
const ORCHESTRATION: DeckKey = DeckKey::Orchestration(1);

/// A tab's card column, drawn through the production `render_card_grid`.
struct TestDeck {
    ui: UiState,
    sessions: Vec<SessionState>,
    seats: HashMap<String, OrchestratorSeat>,
    dispatchers: HashMap<String, String>,
    observing: HashSet<String>,
    now: DateTime<Utc>,
    width: u16,
    height: u16,
}

impl TestDeck {
    /// One card per `(name, status)`, each on a pane of the same name.
    fn new(tab: DeckKey, height: u16, cards: &[(&str, SessionStatus)]) -> Self {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        ui.mode = UiMode::Normal;
        ui.selected_index = None;
        ui.card_views.show(Some(tab));
        let now = Utc::now();
        let sessions = cards
            .iter()
            .map(|(name, status)| {
                let mut session = make_session(status.clone());
                session.session_id = (*name).to_string();
                session.pane_id = Some((*name).to_string());
                session.cwd = Some("/work/api-svc".to_string());
                session.last_activity = now;
                ui.display_names
                    .insert((*name).to_string(), (*name).to_string());
                session
            })
            .collect();
        Self {
            ui,
            sessions,
            seats: HashMap::new(),
            dispatchers: HashMap::new(),
            observing: HashSet::new(),
            now,
            width: WIDTH,
            height,
        }
    }

    /// Give the card on `pane` the orchestrator's seat.
    fn with_lead(mut self, pane: &str) -> Self {
        self.seats.insert(
            pane.to_string(),
            OrchestratorSeat {
                name: pane.to_string(),
                roles: vec![pane.to_string()],
            },
        );
        self
    }

    /// `Ctrl+A`, `times` over, on the tab on screen.
    fn cycle(&mut self, times: usize) {
        for _ in 0..times {
            let tab = self.ui.card_views.current;
            self.ui.card_views.cycle(tab);
        }
    }

    fn buffer(&mut self) -> ratatui::buffer::Buffer {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        // As `render_frame` does before it draws.
        self.ui.card_rects.clear();
        self.ui.card_views.clear_frame();
        let sessions: Vec<&SessionState> = self.sessions.iter().collect();
        let ids: Vec<&String> = self.sessions.iter().map(|s| &s.session_id).collect();
        let mut terminal =
            Terminal::new(TestBackend::new(self.width, self.height)).expect("test terminal");
        terminal
            .draw(|frame| {
                render_card_grid(
                    frame,
                    frame.area(),
                    &mut self.ui,
                    &sessions,
                    &ids,
                    sessions.len(),
                    0,
                    self.now,
                    Some(&self.seats),
                    Some(&self.dispatchers),
                    &self.observing,
                );
            })
            .expect("the deck draws");
        terminal.backend().buffer().clone()
    }

    fn draw(&mut self) -> Vec<String> {
        let buffer = self.buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect()
    }

    /// A left press at `(column, row)` at `now`, as the run loop hands it over,
    /// selecting the card it is for. Returns that card and the click count.
    fn press(&mut self, column: u16, row: u16, now: std::time::Instant) -> Option<(usize, u8)> {
        let cards: Vec<(&String, &SessionState)> = self
            .sessions
            .iter()
            .map(|session| (&session.session_id, session))
            .collect();
        let pressed = press(&mut self.ui, column, row, now, &cards);
        if let Some((card, _)) = pressed {
            self.ui.selected_index = Some(card);
        }
        pressed
    }

    /// Where the last frame drew the card at `index`.
    fn rect_of(&self, index: usize) -> Rect {
        self.ui
            .card_rects
            .iter()
            .find(|(card, _)| *card == index)
            .unwrap_or_else(|| panic!("card {index} is not drawn"))
            .1
    }

    /// One wheel notch at `column`, as the run loop hands it over.
    fn wheel(&mut self, up: bool, column: u16) -> bool {
        use crossterm::event::{MouseEvent, MouseEventKind};
        let kind = if up {
            MouseEventKind::ScrollUp
        } else {
            MouseEventKind::ScrollDown
        };
        let event = MouseEvent {
            kind,
            column,
            row: 3,
            modifiers: KeyModifiers::NONE,
        };
        wheel(&mut self.ui, &event)
    }

    /// One key press in command mode, through the run loop's key handler.
    fn key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        let (ctrl, _input) =
            EmbeddedPaneController::for_scroll_seam_with_focused_pane("unused", 5, 20, b"", false);
        let ctrl = Arc::new(ctrl);
        let pane = Arc::clone(&ctrl) as Arc<dyn PaneController>;
        let mut tab_manager = TabManager::new(pane);
        let state: SharedState = Arc::new(tokio::sync::RwLock::new(AppState::default()));
        let mut snapshot = AppState::default();
        for session in &self.sessions {
            snapshot
                .sessions
                .insert(session.session_id.clone(), session.clone());
        }
        let filtered: Vec<(&String, &SessionState)> = self
            .sessions
            .iter()
            .map(|session| (&session.session_id, session))
            .collect();
        // As a drawn frame with the card column on screen leaves it.
        self.ui.sidebar_drawn = true;
        self.ui.status_message = None;
        handle_key_event(
            KeyEvent::new(code, modifiers),
            &mut self.ui,
            &*ctrl,
            &state,
            &mut tab_manager,
            &snapshot,
            &filtered,
            Rect::new(0, 0, 120, 40),
        );
    }

    fn status(&self) -> Option<&str> {
        self.ui
            .status_message
            .as_ref()
            .map(|(text, _)| text.as_str())
    }
}

/// An agent event carrying what a card reads from its recent events.
fn card_event(session_id: &str) -> AgentEvent {
    AgentEvent {
        session_id: session_id.to_string(),
        agent_type: AgentType::ClaudeCode,
        event_type: EventType::ToolStart,
        tool_name: Some("Bash".to_string()),
        tool_detail: Some("ls".to_string()),
        cwd: None,
        timestamp: Utc::now(),
        user_prompt: None,
        metadata: HashMap::new(),
        pane_id: None,
        agent_id: None,
        agent_version: None,
        schema_version: None,
        live_target: None,
        background: None,
        background_revision: None,
        model: None,
    }
}

/// `count` idle cards named `card-01` onwards.
fn numbered_deck(count: usize, height: u16) -> TestDeck {
    let names: Vec<String> = (1..=count).map(|n| format!("card-{n:02}")).collect();
    let cards: Vec<(&str, SessionStatus)> = names
        .iter()
        .map(|name| (name.as_str(), SessionStatus::Idle))
        .collect();
    TestDeck::new(DeckKey::Dashboard, height, &cards)
}

/// Give `deck` an attached daemon's list that holds a saved task for agent
/// `held`, so `T` is bound.
fn hold_saved_task(deck: &mut TestDeck, held: &str) {
    use crate::interrupted_work::{
        AutoRestoreOutcome, AutoRestoreOutcomeKind, AutoRestorePhase, AutoRestoreStatus,
        InterruptedList,
    };
    let list = InterruptedList {
        auto_restore: Some(AutoRestoreStatus {
            process: "daemon".into(),
            phase: AutoRestorePhase::Settled,
            claimed: Vec::new(),
            outcomes: vec![AutoRestoreOutcome {
                attempt: "attempt".into(),
                name: None,
                outcome: AutoRestoreOutcomeKind::StartedOver,
                reason: None,
                message: None,
                successor_agent: Some(held.into()),
                saved_task_held: true,
            }],
            starting: Vec::new(),
            held: None,
            reason: None,
            decided_runs: None,
            dismissed: false,
        }),
        ..InterruptedList::default()
    };
    let incarnation = crate::daemon_client::Incarnation::from(Some("daemon".to_string()));
    interrupted_work_view::seam_record(&mut deck.ui);
    interrupted_work_view::sync(&mut deck.ui, &incarnation);
    let answer =
        interrupted_work_view::seam_answer(&deck.ui, Some(0), &InterruptedSeamStep::Listed(list))
            .expect("the list was asked for");
    interrupted_work_view::apply(&mut deck.ui, answer);
}

/// The rows of `screen` that start with one of `glyphs`, in the card column's
/// left edge.
fn rows_starting(screen: &[String], glyphs: &str) -> Vec<usize> {
    (0..screen.len())
        .filter(|&y| screen[y].chars().next().is_some_and(|c| glyphs.contains(c)))
        .collect()
}

/// The first row of `screen` holding `needle`.
fn row_of(screen: &[String], needle: &str) -> usize {
    screen
        .iter()
        .position(|row| row.contains(needle))
        .unwrap_or_else(|| panic!("no row holds {needle:?}:\n{}", screen.join("\n")))
}

fn shows(screen: &[String], needle: &str) -> bool {
    screen.iter().any(|row| row.contains(needle))
}

/// Every Ext 1 border row: the top, the shared dividers and the closing line.
const EXT1_BORDERS: &str = "┌┏├┡┢┣└┗";

/// Scenario: Draw an orchestrator, a working worker and two idle workers in
/// Ext 1. The cards share divider lines, the idle ones take one content line
/// each and the working one more, and every name sits inside its card.
#[spec("dashboard/card-views/001")]
#[test]
fn card_views_001_ext1_shares_lines_and_the_busy_cards_grow() {
    let mut deck = TestDeck::new(
        DeckKey::Dashboard,
        24,
        &[
            ("captain", SessionStatus::Idle),
            ("builder", SessionStatus::Working),
            ("idle-a", SessionStatus::Idle),
            ("idle-b", SessionStatus::Idle),
        ],
    )
    .with_lead("captain");
    deck.cycle(1);
    let screen = deck.draw();
    let drawn = screen.join("\n");

    let borders = rows_starting(&screen, EXT1_BORDERS);
    assert_eq!(borders.len(), 5, "four cards, five lines:\n{drawn}");
    assert_eq!(
        rows_starting(&screen, "├").len(),
        3,
        "neighbours share a line:\n{drawn}"
    );
    let lines: Vec<usize> = borders.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert_eq!(&lines[2..], [2, 2], "idle cards shrink:\n{drawn}");
    assert!(lines[1] > 2, "the working card grows:\n{drawn}");
    assert_eq!(borders[4], 22, "the cards fill the column:\n{drawn}");
    for (card, name) in ["captain", "builder", "idle-a", "idle-b"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(
            row_of(&screen, name),
            borders[card] + 1,
            "{name} is inside its card, not on the line:\n{drawn}"
        );
    }
    let idle = &screen[borders[2] + 1];
    assert!(
        idle.contains("api-svc") && idle.contains("Tools"),
        "an idle card's one line holds the directory and counters:\n{drawn}"
    );
}

/// Scenario: Draw a dispatcher's card and a worker's in Ext 1. The dispatcher's
/// name, inside its card, is followed by `· Dispatcher`.
#[spec("dashboard/card-views/002")]
#[test]
fn card_views_002_ext1_keeps_the_dispatcher_label_after_the_name() {
    let mut deck = TestDeck::new(
        DeckKey::Dashboard,
        20,
        &[
            ("my-project", SessionStatus::Idle),
            ("coder", SessionStatus::Idle),
        ],
    );
    deck.dispatchers
        .insert("my-project".to_string(), "Dispatcher".to_string());
    deck.cycle(1);
    let screen = deck.draw();

    let row = row_of(&screen, "my-project · Dispatcher");
    assert_eq!(rows_starting(&screen, "┌"), [row - 1], "{screen:#?}");
    assert!(
        !screen[row_of(&screen, "coder")].contains("Dispatcher"),
        "{screen:#?}"
    );
}

/// Scenario: Draw ten idle cards in Ext 1 on a column that holds three, then
/// select the last one. The rest are counted as `+7 more`, and the selected
/// card is among those drawn.
#[spec("dashboard/card-views/003")]
#[test]
fn card_views_003_ext1_counts_the_cards_that_do_not_fit() {
    let names: Vec<String> = (1..=10).map(|n| format!("card-{n:02}")).collect();
    let cards: Vec<(&str, SessionStatus)> = names
        .iter()
        .map(|name| (name.as_str(), SessionStatus::Idle))
        .collect();
    let mut deck = TestDeck::new(DeckKey::Dashboard, 10, &cards);
    deck.cycle(1);

    let screen = deck.draw();
    assert!(shows(&screen, "+7 more"), "{screen:#?}");
    assert!(
        shows(&screen, "card-03") && !shows(&screen, "card-04"),
        "{screen:#?}"
    );

    deck.ui.selected_index = Some(9);
    let screen = deck.draw();
    assert!(
        shows(&screen, "card-10") && shows(&screen, "+7 more"),
        "{screen:#?}"
    );
}

/// Scenario: Draw an orchestrator and three working workers in Ext 2. Every box
/// is separate and the same height, the orchestrator's taking the lines left
/// over, and on a shorter column each is 3 lines.
#[spec("dashboard/card-views/004")]
#[test]
fn card_views_004_ext2_boxes_are_equal_and_the_lead_takes_the_rest() {
    let cards = [
        ("captain", SessionStatus::Working),
        ("alpha", SessionStatus::Working),
        ("bravo", SessionStatus::Working),
        ("charlie", SessionStatus::Working),
    ];
    for (height, tops, bottoms) in [
        (25, [1, 9, 14, 19], [8, 13, 18, 23]),
        (14, [1, 4, 7, 10], [3, 6, 9, 12]),
    ] {
        let mut deck = TestDeck::new(ORCHESTRATION, height, &cards).with_lead("captain");
        deck.cycle(2);
        let screen = deck.draw();
        let drawn = screen.join("\n");
        assert_eq!(rows_starting(&screen, "┌┏"), tops, "{drawn}");
        assert_eq!(rows_starting(&screen, "└┗"), bottoms, "{drawn}");
        for ((name, _), top) in cards.iter().zip(tops) {
            assert_eq!(row_of(&screen, name), top + 1, "{name} is inside:\n{drawn}");
        }
    }
}

/// An orchestration tab holding every kind of card Ext 2 keeps, and two idle
/// workers it hides.
fn deck_with_idle_workers(tab: DeckKey) -> TestDeck {
    let mut deck = TestDeck::new(
        tab,
        44,
        &[
            ("captain", SessionStatus::Idle),
            ("builder", SessionStatus::Working),
            ("sleeper-a", SessionStatus::Idle),
            ("sleeper-b", SessionStatus::Idle),
            ("owing", SessionStatus::Idle),
            ("watching", SessionStatus::Idle),
            ("orphan", SessionStatus::Idle),
        ],
    )
    .with_lead("captain");
    deck.ui.delegated_panes.insert("owing".to_string());
    deck.sessions[5].agent_id = Some("agent-watching".to_string());
    deck.observing.insert("agent-watching".to_string());
    deck.sessions[6].orchestration_orphaned = true;
    deck.cycle(2);
    deck
}

const KEPT: [&str; 5] = ["captain", "builder", "owing", "watching", "orphan"];

/// Scenario: Draw an orchestration tab in Ext 2 with two idle workers among
/// working, delegated, observing and warned ones. The two are counted as
/// `+2 idle` and the other cards keep their numbers; selecting an idle one
/// shows it, and a Dashboard hides nothing.
#[spec("dashboard/card-views/005")]
#[test]
fn card_views_005_ext2_hides_only_idle_workers_and_only_on_an_orchestration() {
    let mut deck = deck_with_idle_workers(ORCHESTRATION);
    let screen = deck.draw();
    let drawn = screen.join("\n");
    assert!(shows(&screen, "+2 idle"), "{drawn}");
    assert!(!shows(&screen, "sleeper"), "{drawn}");
    for (name, number) in KEPT.into_iter().zip([1, 2, 5, 6, 7]) {
        let title = &screen[row_of(&screen, &format!("│{name}")) - 1];
        assert!(
            title.contains(&format!(" {number} ")),
            "{name} is card {number}:\n{drawn}"
        );
    }

    deck.ui.selected_index = Some(2);
    let screen = deck.draw();
    assert!(
        shows(&screen, "sleeper-a") && !shows(&screen, "sleeper-b") && shows(&screen, "+1 idle"),
        "{screen:#?}"
    );

    let mut dashboard = deck_with_idle_workers(DeckKey::Dashboard);
    let screen = dashboard.draw();
    assert!(
        shows(&screen, "sleeper-a") && shows(&screen, "sleeper-b") && !shows(&screen, " idle"),
        "{screen:#?}"
    );
}

/// Scenario: Click `+2 idle` on an Ext 2 orchestration tab, then click the
/// `hide idle` line that replaces it. The first click shows every card and the
/// second hides the idle ones again.
#[spec("dashboard/card-views/006")]
#[test]
fn card_views_006_ext2_the_idle_line_shows_and_hides_the_idle_cards() {
    let mut deck = deck_with_idle_workers(ORCHESTRATION);
    let click = |deck: &mut TestDeck, text: &str| {
        let screen = deck.draw();
        let row = row_of(&screen, text);
        let column = screen[row].find(text).expect("the row holds it") as u16;
        assert!(deck.ui.card_views.toggle_at(column, row as u16));
        assert!(!deck.ui.card_views.toggle_at(column, row as u16 - 1));
        deck.ui.card_views.toggle_idle(Some(ORCHESTRATION));
    };

    click(&mut deck, "+2 idle");
    let screen = deck.draw();
    assert!(
        shows(&screen, "sleeper-a") && shows(&screen, "sleeper-b") && !shows(&screen, "+2 idle"),
        "{screen:#?}"
    );

    click(&mut deck, "hide idle");
    let screen = deck.draw();
    assert!(
        shows(&screen, "+2 idle") && !shows(&screen, "sleeper"),
        "{screen:#?}"
    );
}

/// Scenario: In each of the three views, draw more cards than the column holds
/// with the first selected, and turn the wheel over the column. The cards
/// scroll while the selection stays on the first card, and a wheel notch
/// outside the column is not taken.
#[spec("dashboard/card-views/007")]
#[test]
fn card_views_007_the_wheel_scrolls_the_cards_and_leaves_the_selection() {
    let names: Vec<String> = (1..=20).map(|n| format!("card-{n:02}")).collect();
    let cards: Vec<(&str, SessionStatus)> = names
        .iter()
        .map(|name| (name.as_str(), SessionStatus::Idle))
        .collect();
    for view in 0..3 {
        let mut deck = TestDeck::new(DeckKey::Dashboard, 14, &cards);
        deck.cycle(view);
        deck.ui.selected_index = Some(0);
        let before = deck.draw();
        assert!(shows(&before, "card-01"), "view {view}: {before:#?}");

        assert!(!deck.wheel(false, WIDTH), "view {view}");
        assert_eq!(deck.draw(), before, "view {view}");

        assert!(deck.wheel(false, 3), "view {view}");
        let scrolled = deck.draw();
        assert!(!shows(&scrolled, "card-01"), "view {view}: {scrolled:#?}");
        assert!(!shows(&scrolled, "▸"), "view {view}: {scrolled:#?}");
        assert_eq!(deck.ui.selected_index, Some(0), "view {view}");
        // It stays there on the frames that follow.
        assert_eq!(deck.draw(), scrolled, "view {view}");

        assert!(deck.wheel(true, 3), "view {view}");
        assert_eq!(deck.draw(), before, "view {view}");
    }
}

/// Scenario: Draw a deck as a tab starts, and again after `Ctrl+A` three times.
/// Both match what the card grid draws without the views, while the Dashboard
/// keeps Classic as an orchestration tab is in Ext 1.
#[spec("dashboard/card-views/008")]
#[test]
fn card_views_008_classic_is_unchanged_and_each_tab_keeps_its_view() {
    let cards = [
        ("alpha", SessionStatus::Working),
        ("bravo", SessionStatus::Idle),
    ];
    let mut deck = TestDeck::new(DeckKey::Dashboard, 30, &cards);
    let borrowed: Vec<(&SessionState, Option<&str>)> = deck
        .sessions
        .iter()
        .map(|session| (session, Some(session.session_id.as_str())))
        .collect();
    let (upstream, _) =
        render_card_grid_to_buffer(&borrowed, None, 0, deck.now, WIDTH, deck.height);

    assert_eq!(deck.buffer(), upstream, "a tab starts in Classic");
    deck.cycle(1);
    assert_ne!(deck.buffer(), upstream);
    deck.cycle(2);
    assert_eq!(deck.buffer(), upstream, "the third Ctrl+A is Classic again");

    deck.ui.card_views.show(Some(ORCHESTRATION));
    deck.cycle(1);
    assert_ne!(deck.buffer(), upstream);
    deck.ui.card_views.show(Some(DeckKey::Dashboard));
    assert_eq!(deck.buffer(), upstream);
    deck.ui.card_views.show(Some(ORCHESTRATION));
    assert_ne!(deck.buffer(), upstream);
}

/// Scenario: Press `Ctrl+A` in command mode over one card, which grows from its
/// Classic height to the whole column. Pressed again while the agent's pane
/// takes input, the pane receives it and the view stays.
#[spec("dashboard/card-views/009")]
#[test]
fn card_views_009_ctrl_a_cycles_in_command_mode_and_reaches_a_focused_pane() {
    let ctrl_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
    let mut seam = CopyModeSeam::new(120, 30, b"").with_card();
    // The run loop names the tab before each frame.
    seam.ui.card_views.show(Some(DeckKey::Dashboard));
    let bottom = |seam: &mut CopyModeSeam| {
        let buffer = seam.render_frame();
        (0..buffer.area.height)
            .rfind(|&y| matches!(buffer[(0, y)].symbol(), "└" | "┗"))
            .expect("the card is drawn")
    };
    let classic = bottom(&mut seam);

    seam.key(ctrl_a);
    let ext1 = bottom(&mut seam);
    assert!(ext1 > classic, "Ext 1 fills the column: {classic} {ext1}");

    seam.ui.mode = UiMode::PaneInput;
    seam.forwarded();
    seam.key(ctrl_a);
    assert_eq!(seam.forwarded(), [0x01], "the agent gets Ctrl+A");
    seam.ui.mode = UiMode::Normal;
    assert_eq!(bottom(&mut seam), ext1, "the view did not change");
}

/// Scenario: Draw ten idle cards in Ext 1 on a column that holds three, wheel to
/// cards 5 to 7 and press card 6 twice, drawing between the presses. The cards
/// stay where they were, and the second press is a double click on card 6.
#[spec("dashboard/card-views/012")]
#[test]
fn card_views_012_ext1_a_double_click_after_the_wheel_stays_on_its_card() {
    let names: Vec<String> = (1..=10).map(|n| format!("card-{n:02}")).collect();
    let cards: Vec<(&str, SessionStatus)> = names
        .iter()
        .map(|name| (name.as_str(), SessionStatus::Idle))
        .collect();
    let mut deck = TestDeck::new(DeckKey::Dashboard, 10, &cards);
    deck.cycle(1);
    deck.ui.selected_index = Some(0);
    deck.draw();
    for _ in 0..4 {
        assert!(deck.wheel(false, 3));
        deck.draw();
    }
    let screen = deck.draw();
    assert!(
        shows(&screen, "card-05") && shows(&screen, "card-07") && !shows(&screen, "card-04"),
        "{screen:#?}"
    );

    let card = deck.rect_of(5);
    let now = std::time::Instant::now();
    assert_eq!(deck.press(card.x + 3, card.y + 1, now), Some((5, 1)));
    deck.draw();
    assert_eq!(deck.rect_of(5), card, "the window stays");
    let later = now + std::time::Duration::from_millis(100);
    assert_eq!(deck.press(card.x + 3, card.y + 1, later), Some((5, 2)));
}

/// Scenario: On an orchestration tab in Ext 2 with an idle worker selected, press
/// a working card twice low down, drawing between the presses. The idle card
/// hides and another card moves under the pointer, and the second press is still
/// a double click on the first card. Two quick presses on different cards are
/// two single clicks, and a card closed after its first press gets no second.
#[spec("dashboard/card-views/013")]
#[test]
fn card_views_013_a_double_click_stays_on_the_card_its_first_press_selected() {
    let mut deck = TestDeck::new(
        ORCHESTRATION,
        24,
        &[
            ("captain", SessionStatus::Working),
            ("sleeper", SessionStatus::Idle),
            ("bravo", SessionStatus::Working),
            ("charlie", SessionStatus::Working),
            ("delta", SessionStatus::Working),
        ],
    )
    .with_lead("captain");
    deck.cycle(2);
    deck.ui.selected_index = Some(1);
    deck.draw();

    let card = deck.rect_of(2);
    let (column, row) = (card.x + 3, card.bottom() - 2);
    let now = std::time::Instant::now();
    let after = |millis| now + std::time::Duration::from_millis(millis);
    assert_eq!(deck.press(column, row, now), Some((2, 1)));
    deck.draw();
    assert_eq!(
        hit_test_card(&deck.ui.card_rects, column, row),
        Some(3),
        "the cards moved"
    );
    assert!(press_repeats(&deck.ui, column, row, after(100)));
    assert_eq!(deck.press(column, row, after(100)), Some((2, 2)));

    // Another card, quickly.
    deck.draw();
    let other = deck.rect_of(4);
    assert_eq!(
        deck.press(other.x + 3, other.y + 1, after(200)),
        Some((4, 1))
    );

    deck.sessions.remove(4);
    deck.ui.selected_index = None;
    deck.draw();
    assert_eq!(deck.press(other.x + 3, other.y + 1, after(300)), None);
}

/// Ten idle cards in Classic on a column that holds three, wheeled to cards 5
/// to 7, with the first card still selected.
fn classic_wheeled_to_card_five() -> TestDeck {
    let names: Vec<String> = (1..=10).map(|n| format!("card-{n:02}")).collect();
    let cards: Vec<(&str, SessionStatus)> = names
        .iter()
        .map(|name| (name.as_str(), SessionStatus::Idle))
        .collect();
    let mut deck = TestDeck::new(DeckKey::Dashboard, 20, &cards);
    deck.ui.selected_index = Some(0);
    deck.draw();
    for _ in 0..4 {
        assert!(deck.wheel(false, 3));
        deck.draw();
    }
    let screen = deck.draw();
    assert!(
        shows(&screen, "card-05") && shows(&screen, "card-07") && !shows(&screen, "card-04"),
        "{screen:#?}"
    );
    deck
}

/// Scenario: In Classic, wheel to cards 5 to 7, press card 6, wheel one notch
/// down, draw and press the same place again. Card 7 is there now, and the
/// second press is a single click on it.
#[spec("dashboard/card-views/014")]
#[test]
fn card_views_014_classic_a_wheel_notch_between_presses_starts_a_new_click() {
    let mut deck = classic_wheeled_to_card_five();
    let card = deck.rect_of(5);
    let now = std::time::Instant::now();
    assert_eq!(deck.press(card.x + 3, card.y + 1, now), Some((5, 1)));
    deck.draw();
    assert!(deck.wheel(false, 3));
    deck.draw();
    assert_eq!(deck.rect_of(6), card, "the window moved");
    let later = now + std::time::Duration::from_millis(100);
    assert_eq!(deck.press(card.x + 3, card.y + 1, later), Some((6, 1)));
}

/// Scenario: In Classic, wheel to cards 5 to 7, then wheel one more notch and
/// press card 6 before the deck is drawn again. The window moves on the next
/// frame, and a second press in the same place is a double click on card 6.
#[spec("dashboard/card-views/015")]
#[test]
fn card_views_015_classic_a_double_click_after_an_undrawn_notch_stays_on_its_card() {
    let mut deck = classic_wheeled_to_card_five();
    let card = deck.rect_of(5);
    let now = std::time::Instant::now();
    assert!(deck.wheel(false, 3));
    assert_eq!(deck.press(card.x + 3, card.y + 1, now), Some((5, 1)));
    deck.draw();
    assert_eq!(deck.rect_of(6), card, "the window moved");
    let later = now + std::time::Duration::from_millis(100);
    assert_eq!(deck.press(card.x + 3, card.y + 1, later), Some((5, 2)));
}

/// Scenario: In each view, draw cards that all fit, turn the wheel down over
/// the column, then shrink the column with the last card selected, or add cards
/// with the first selected. The selected card is still on screen.
#[spec("dashboard/card-views/016")]
#[test]
fn card_views_016_a_wheel_notch_with_every_card_shown_does_not_hold_the_window() {
    let mut lost = Vec::new();
    for view in 0..3 {
        // A shorter column, with the last card selected.
        for notch in [false, true] {
            let mut deck = numbered_deck(6, 60);
            deck.cycle(view);
            deck.ui.selected_index = Some(5);
            let screen = deck.draw();
            assert!(
                shows(&screen, "card-01") && shows(&screen, "card-06"),
                "view {view}: every card fits: {screen:#?}"
            );
            if notch {
                assert!(deck.wheel(false, 3), "view {view}");
                deck.draw();
            }
            deck.height = 10;
            let screen = deck.draw();
            if !shows(&screen, "card-06") {
                assert!(notch, "view {view}: lost without the wheel: {screen:#?}");
                lost.push(format!(
                    "view {view}, shorter column:\n{}",
                    screen.join("\n")
                ));
            }
        }
        // New cards, with the first card selected.
        let mut deck = numbered_deck(3, 14);
        deck.cycle(view);
        deck.ui.selected_index = Some(0);
        let screen = deck.draw();
        assert!(shows(&screen, "card-03"), "view {view}: {screen:#?}");
        assert!(deck.wheel(false, 3), "view {view}");
        deck.draw();
        deck.sessions
            .extend(numbered_deck(12, 14).sessions.split_off(3));
        let screen = deck.draw();
        if !shows(&screen, "card-01") {
            lost.push(format!("view {view}, new cards:\n{}", screen.join("\n")));
        }
    }
    assert!(
        lost.is_empty(),
        "a wheel notch over cards that all fit held the window and left the selected card off \
         screen:\n{}",
        lost.join("\n")
    );
}

/// Scenario: In each view, wheel the selected first card out of sight and press
/// `o`, `T` or, on a view-only card, `Enter`. Each key answers for the selected
/// card, and the next frame shows that card again.
#[spec("dashboard/card-views/017")]
#[test]
fn card_views_017_a_key_on_a_card_the_wheel_hid_brings_it_back() {
    let keys = [
        ("o", KeyCode::Char('o'), KeyModifiers::NONE),
        ("T", KeyCode::Char('T'), KeyModifiers::SHIFT),
        ("Enter", KeyCode::Enter, KeyModifiers::NONE),
    ];
    let mut hidden = Vec::new();
    for view in 0..3 {
        for (name, code, modifiers) in keys {
            let mut deck = numbered_deck(10, 14);
            deck.cycle(view);
            deck.ui.selected_index = Some(0);
            // Only the selected card has no pull request and no held task.
            for session in deck.sessions.iter_mut().skip(1) {
                session.pull_request = Some(
                    serde_json::from_value(serde_json::json!({
                        "number": 7,
                        "url": "https://example.invalid/pr/7",
                        "state": "open"
                    }))
                    .expect("a pull request"),
                );
            }
            deck.sessions[0].agent_id = Some("agent-selected".to_string());
            let mut view_only = card_event("card-01");
            view_only.live_target = Some(LiveTarget {
                kind: TargetKind::Process,
                writable: Writable::HistoryOnly,
            });
            deck.sessions[0].recent_events.push_back(view_only);
            hold_saved_task(&mut deck, "agent-elsewhere");
            let expected = match name {
                "o" => "This agent has no pull request.",
                "T" => crate::interrupted_work::SAVED_TASK_SELECT,
                _ => non_live_input_feedback(Writable::HistoryOnly).expect("view-only feedback"),
            };

            deck.draw();
            for _ in 0..8 {
                assert!(deck.wheel(false, 3), "view {view}");
                deck.draw();
            }
            let screen = deck.draw();
            assert!(!shows(&screen, "card-01"), "view {view}: {screen:#?}");

            deck.key(code, modifiers);
            assert_eq!(
                deck.status(),
                Some(expected),
                "view {view}: {name} acts on the selected card"
            );
            assert_eq!(deck.ui.selected_index, Some(0), "view {view}: {name}");
            let screen = deck.draw();
            if !shows(&screen, "card-01") {
                hidden.push(format!("view {view} {name}"));
            }
        }
    }
    assert!(
        hidden.is_empty(),
        "keys acted on a selected card left out of sight by the wheel: {hidden:?}"
    );
}

/// Scenario: Draw a card in Ext 1 that has waited on a question for 59m 59s, at
/// widths from 24 to 100 columns, with a model named `opus` and again with one
/// named `QUESTION v`. Wherever the first shows the question, so does the second.
#[spec("dashboard/card-views/018")]
#[test]
fn card_views_018_ext1_a_model_name_does_not_hide_the_question() {
    // The longer the wait, the longer the badge the title has to find room for.
    const WAITED: &str = "QUESTION 59m 59s";
    let draw = |model: &str, width: u16| {
        let mut deck = TestDeck::new(
            DeckKey::Dashboard,
            12,
            &[("asker", SessionStatus::WaitingForInput)],
        );
        deck.width = width;
        let mut event = card_event("asker");
        event.model = Some(model.to_string());
        deck.sessions[0].recent_events.push_back(event);
        deck.sessions[0].pending_question = Some(
            serde_json::from_value(serde_json::json!({
                "id": "q1",
                "kind": "permission",
                "questions": [{ "prompt": "Allow?", "options": [] }],
                "raised_at_ms": deck.now.timestamp_millis() - 3_599_000,
                "channel": "unsupported"
            }))
            .expect("a pending question"),
        );
        deck.cycle(1);
        deck.draw()
    };
    let mut control = 0;
    let mut lost = Vec::new();
    for width in 24..=100 {
        if !shows(&draw("opus", width), WAITED) {
            continue;
        }
        control += 1;
        if !shows(&draw("QUESTION v", width), WAITED) {
            lost.push(width);
        }
    }
    assert!(control > 0, "the question is drawn at some width");
    assert!(
        lost.is_empty(),
        "a model name holding `QUESTION ` hid the question at widths {lost:?}:\n{}",
        draw("QUESTION v", lost[0]).join("\n")
    );
}

/// Scenario: Draw four idle cards in Ext 1 on columns that give each 2 lines,
/// 3 lines and 4 lines. Every card names its directory after `Dir:`.
#[spec("dashboard/card-views/019")]
#[test]
fn card_views_019_ext1_short_cards_label_the_directory() {
    let mut unlabelled = Vec::new();
    for (height, lines) in [(11, 2), (15, 3), (19, 4)] {
        let mut deck = numbered_deck(4, height);
        deck.cycle(1);
        let screen = deck.draw();
        let borders = rows_starting(&screen, EXT1_BORDERS);
        assert_eq!(
            borders.windows(2).map(|p| p[1] - p[0]).collect::<Vec<_>>(),
            [lines; 4],
            "{screen:#?}"
        );
        let row = &screen[borders[0] + 1];
        assert!(row.contains("api-svc"), "{screen:#?}");
        if !row
            .split_once("api-svc")
            .is_some_and(|(before, _)| before.trim_end().ends_with("Dir:"))
        {
            unlabelled.push(format!("{lines} lines: {row}"));
        }
    }
    assert!(
        unlabelled.is_empty(),
        "cards showing the directory without a label:\n{}",
        unlabelled.join("\n")
    );
}

/// Scenario: Draw cards with very long, control-character and wide-character
/// names, directories, models, prompts and tool calls in all three views, on
/// both kinds of tab, at sizes down to nothing, then wheel and click them.
/// Nothing panics.
#[spec("dashboard/card-views/020")]
#[test]
fn card_views_020_small_sizes_and_unusual_text_draw_without_panic() {
    let texts = [
        "x".repeat(600),
        "a\u{1b}[31mb\n\r\tc\u{7}\u{0}d\u{9b}e".to_string(),
        "漢字のとても長い名前🚀👩‍👩‍👧‍👦".repeat(12),
        "e\u{301}\u{200b}\u{200d}\u{202e}אבג".repeat(20),
        String::new(),
        "   ".to_string(),
    ];
    let widths = [0u16, 1, 2, 3, 4, 5, 6, 8, 12, 20, 40, 41, 60, 83, 200];
    let heights = [0u16, 1, 2, 3, 4, 5, 6, 8, 12, 30];
    let now = std::time::Instant::now();
    for tab in [DeckKey::Dashboard, ORCHESTRATION] {
        for view in 0..3 {
            let cards = [
                ("c0", SessionStatus::Working),
                ("c1", SessionStatus::WaitingForInput),
                ("c2", SessionStatus::Blocked),
                ("c3", SessionStatus::Idle),
                ("c4", SessionStatus::Idle),
                ("c5", SessionStatus::Error),
            ];
            let mut deck = TestDeck::new(tab, 30, &cards).with_lead("c0");
            deck.dispatchers
                .insert("c1".to_string(), "Dispatcher(B)".to_string());
            for (session, text) in deck.sessions.iter_mut().zip(&texts) {
                deck.ui
                    .display_names
                    .insert(session.session_id.clone(), text.clone());
                session.cwd = Some(format!("/work/{text}"));
                session.last_user_prompt = Some(text.clone());
                session.first_prompts = vec![text.clone(); 3];
                let mut event = card_event(&session.session_id);
                event.model = Some(text.clone());
                event.tool_name = Some(text.clone());
                event.tool_detail = Some(text.clone());
                session.recent_events.push_back(event);
                session.tool_count = u32::MAX;
            }
            deck.cycle(view);
            for width in widths {
                for height in heights {
                    deck.width = width;
                    deck.height = height;
                    deck.ui.selected_index = Some(5);
                    deck.draw();
                    deck.wheel(false, 0);
                    deck.draw();
                    deck.press(0, 2, now);
                    deck.draw();
                }
            }
        }
    }
}

/// Scenario: On an orchestration tab in Ext 2 with an idle worker selected,
/// press the bottom line of a working card and draw. The idle worker hides and
/// its `+1 idle` line appears under the pointer, and the second press is still a
/// double click on the card rather than a click on the line.
#[spec("dashboard/card-views/021")]
#[test]
fn card_views_021_the_idle_line_appearing_under_a_double_click_is_not_clicked() {
    let mut deck = TestDeck::new(
        ORCHESTRATION,
        20,
        &[
            ("captain", SessionStatus::Working),
            ("sleeper", SessionStatus::Idle),
            ("bravo", SessionStatus::Working),
        ],
    )
    .with_lead("captain");
    deck.cycle(2);
    deck.ui.selected_index = Some(1);
    let screen = deck.draw();
    assert!(!shows(&screen, " idle"), "{screen:#?}");

    let card = deck.rect_of(2);
    let (column, row) = (card.x + 3, card.bottom() - 1);
    let now = std::time::Instant::now();
    assert!(!deck.ui.card_views.toggle_at(column, row));
    assert_eq!(deck.press(column, row, now), Some((2, 1)));
    let screen = deck.draw();
    assert!(screen[usize::from(row)].contains("+1 idle"), "{screen:#?}");

    // The two the run loop asks before it toggles the idle cards.
    let later = now + std::time::Duration::from_millis(100);
    assert!(deck.ui.card_views.toggle_at(column, row));
    assert!(press_repeats(&deck.ui, column, row, later));
    assert_eq!(deck.press(column, row, later), Some((2, 2)));
    // Once the double click is over, the line is clickable.
    let after = now + std::time::Duration::from_millis(900);
    assert!(!press_repeats(&deck.ui, column, row, after));
}

/// An orchestrator and a worker at work, a second worker to turn `Idle`, and
/// one that is `Idle` from the first frame.
fn deck_with_a_worker_to_rest(height: u16, view: usize) -> TestDeck {
    let mut deck = TestDeck::new(
        ORCHESTRATION,
        height,
        &[
            ("captain", SessionStatus::Working),
            ("builder", SessionStatus::Working),
            ("sleeper", SessionStatus::Working),
            ("resting", SessionStatus::Idle),
        ],
    )
    .with_lead("captain");
    deck.cycle(view);
    deck
}

/// Give the card on `deck` at `index` `status` at `millis` after `start`, the
/// deck's clock moved there, and draw.
fn at(
    deck: &mut TestDeck,
    start: DateTime<Utc>,
    millis: i64,
    status: Option<(usize, SessionStatus)>,
) -> Vec<String> {
    deck.now = start + chrono::Duration::milliseconds(millis);
    if let Some((index, status)) = status {
        deck.sessions[index].status = status;
        deck.sessions[index].last_activity = deck.now;
    }
    deck.draw()
}

/// Scenario: On an orchestration tab in Ext 2, one worker is `Idle` from the
/// first frame and another turns `Idle` later, by the clock the deck is drawn
/// with. The first is hidden at once; the second stays for 5 seconds and is
/// then hidden.
#[spec("dashboard/card-views/024")]
#[test]
fn card_views_024_ext2_hides_a_card_only_after_5_seconds_idle() {
    let mut deck = deck_with_a_worker_to_rest(44, 2);
    let start = deck.now;
    let screen = at(&mut deck, start, 0, None);
    assert!(
        shows(&screen, "+1 idle") && !shows(&screen, "resting") && shows(&screen, "sleeper"),
        "a card Idle when first seen is hidden at once: {screen:#?}"
    );

    for millis in [1_000, 3_000, 5_900] {
        let status = (millis == 1_000).then_some((2, SessionStatus::Idle));
        let screen = at(&mut deck, start, millis, status);
        assert!(
            shows(&screen, "sleeper") && shows(&screen, "+1 idle"),
            "Idle for {} ms, the card must still be shown:\n{}",
            millis - 1_000,
            screen.join("\n")
        );
    }
    let screen = at(&mut deck, start, 6_100, None);
    assert!(
        !shows(&screen, "sleeper") && shows(&screen, "+2 idle"),
        "Idle for 5.1 s, the card is hidden:\n{}",
        screen.join("\n")
    );
}

/// Scenario: In Ext 2, a worker turns `Idle`, goes back to work 3 seconds later
/// and turns `Idle` again. It is on screen on every frame until 5 seconds after
/// the second `Idle`, and then hidden.
#[spec("dashboard/card-views/025")]
#[test]
fn card_views_025_a_card_back_at_work_within_5_seconds_never_moves() {
    let mut deck = deck_with_a_worker_to_rest(44, 2);
    let start = deck.now;
    at(&mut deck, start, 0, None);
    let card = deck.rect_of(2);

    for (millis, status) in [
        (1_000, Some(SessionStatus::Idle)),
        (4_000, Some(SessionStatus::Working)),
        (5_000, Some(SessionStatus::Idle)),
        (6_500, None),
        (9_900, None),
    ] {
        let screen = at(&mut deck, start, millis, status.map(|status| (2, status)));
        assert!(
            shows(&screen, "sleeper") && shows(&screen, "+1 idle"),
            "at {millis} ms the card must still be shown:\n{}",
            screen.join("\n")
        );
        assert_eq!(deck.rect_of(2), card, "at {millis} ms the card never moves");
    }
    let screen = at(&mut deck, start, 10_100, None);
    assert!(
        !shows(&screen, "sleeper") && shows(&screen, "+2 idle"),
        "5.1 s after the second Idle the card is hidden:\n{}",
        screen.join("\n")
    );
}

/// Scenario: In Ext 1, a worker that is `Idle` from the first frame is drawn
/// two lines tall at once. A working one that turns `Idle` keeps its height for
/// 5 seconds and then shrinks to two lines.
#[spec("dashboard/card-views/026")]
#[test]
fn card_views_026_ext1_shrinks_a_card_only_after_5_seconds_idle() {
    let mut deck = deck_with_a_worker_to_rest(24, 1);
    let start = deck.now;
    at(&mut deck, start, 0, None);
    let working = deck.rect_of(2).height;
    assert!(working > 2, "a working card is taller: {working}");
    assert_eq!(deck.rect_of(3).height, 2, "first seen Idle, shrunk at once");

    for millis in [1_000, 3_000, 5_900] {
        let status = (millis == 1_000).then_some((2, SessionStatus::Idle));
        let screen = at(&mut deck, start, millis, status);
        assert_eq!(
            deck.rect_of(2).height,
            working,
            "Idle for {} ms, the card keeps its height:\n{}",
            millis - 1_000,
            screen.join("\n")
        );
    }
    let screen = at(&mut deck, start, 6_100, None);
    assert_eq!(
        deck.rect_of(2).height,
        2,
        "Idle for 5.1 s, the card shrinks:\n{}",
        screen.join("\n")
    );
}

/// Scenario: On an orchestration tab in Ext 2, apply a `/` filter that two idle
/// workers match. Both are shown, with no `+N idle` line.
#[spec("dashboard/card-views/027")]
#[test]
fn card_views_027_ext2_shows_the_idle_cards_a_filter_matches() {
    let mut deck = TestDeck::new(
        ORCHESTRATION,
        30,
        &[
            ("captain", SessionStatus::Working),
            ("sleeper-a", SessionStatus::Idle),
            ("sleeper-b", SessionStatus::Idle),
        ],
    )
    .with_lead("captain");
    deck.cycle(2);
    let screen = deck.draw();
    assert!(shows(&screen, "+2 idle"), "{screen:#?}");

    // As the run loop hands the deck over with the filter applied: the text,
    // and only the cards that match it.
    deck.ui.filter_text = "sleeper".to_string();
    deck.sessions.remove(0);
    let screen = deck.draw();
    assert!(
        shows(&screen, "sleeper-a") && shows(&screen, "sleeper-b") && !shows(&screen, " idle"),
        "every card the filter matches is shown:\n{}",
        screen.join("\n")
    );
}
