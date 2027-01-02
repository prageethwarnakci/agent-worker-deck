//! The card views this repository adds beside upstream's card grid (issue
//! #104). `Ctrl+A` in command mode cycles Classic, Ext 1 and Ext 2, per tab.
//!
//! Classic is upstream's [`render_card_grid`](super::render_card_grid),
//! untouched. The other two draw their cards with upstream's card renderer and
//! decide where each card goes and how tall it is; Ext 1 also fills the inside
//! of its cards itself. `src/ui.rs` holds the hooks into this module and nothing
//! else of the views.

mod content;
mod ext1;
mod ext2;
#[cfg(test)]
mod render_tests;

use super::*;

/// How long a card that turned idle stays as it was before a view hides or
/// shrinks it.
const REST_AFTER: chrono::TimeDelta = chrono::TimeDelta::seconds(5);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum View {
    #[default]
    Classic,
    /// Cards sharing divider lines, sized by what each is doing.
    SharedLines,
    /// Separate boxes of equal height.
    EqualBoxes,
}

impl View {
    fn next(self) -> Self {
        match self {
            View::Classic => View::SharedLines,
            View::SharedLines => View::EqualBoxes,
            View::EqualBoxes => View::Classic,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct DeckView {
    view: View,
    /// Whether the person asked for the idle cards [`View::EqualBoxes`] hides.
    show_idle: bool,
}

/// What the views remember, none of it across restarts.
#[derive(Debug, Default)]
pub(super) struct CardViews {
    decks: HashMap<DeckKey, DeckView>,
    /// The deck on screen. `None`, as on the render seams, draws Classic.
    current: Option<DeckKey>,
    /// The flat indices of the cards the last frame left out as idle.
    hidden: Vec<usize>,
    /// Where the last frame drew `+N idle` or `hide idle`.
    toggle: Option<Rect>,
    /// The card column of the last frame, where the wheel scrolls the cards.
    column: Option<Rect>,
    /// Set while the wheel has moved the window: the deck, selected card and
    /// mode it was moved under.
    held: Option<Pin>,
    /// The furthest the window of the last frame could be moved, in rows.
    max_offset: Option<usize>,
    /// The first press of the latest click on a card.
    pressed: Option<Pressed>,
    /// The cards not yet at rest, by session id: `None` while one is at work,
    /// else when a frame first saw it idle since. A card not in here is at rest.
    unrested: HashMap<String, Option<DateTime<Utc>>>,
}

/// A card pressed: the deck, the card's session and where it was drawn then.
#[derive(Debug)]
struct Pressed {
    deck: Option<DeckKey>,
    session_id: String,
    rect: Rect,
}

type Pin = (Option<DeckKey>, Option<usize>, UiMode);

impl CardViews {
    /// The tab the next frame draws.
    pub(super) fn show(&mut self, deck: Option<DeckKey>) {
        self.current = deck;
    }

    /// Forget what the last frame drew.
    pub(super) fn clear_frame(&mut self) {
        self.hidden.clear();
        self.toggle = None;
        self.column = None;
        self.max_offset = None;
    }

    /// What the frame being drawn allows the wheel: `max_offset` rows.
    pub(super) fn drawn(&mut self, max_offset: usize) {
        self.max_offset = Some(max_offset);
    }

    /// Give the window back to the selection, for a key that acts on the
    /// selected card.
    pub(super) fn release(&mut self) {
        self.held = None;
    }

    pub(super) fn cycle(&mut self, deck: Option<DeckKey>) {
        if let Some(deck) = deck {
            let entry = self.decks.entry(deck).or_default();
            entry.view = entry.view.next();
        }
        self.hidden.clear();
        self.held = None;
        self.pressed = None;
    }

    pub(super) fn toggle_idle(&mut self, deck: Option<DeckKey>) {
        if let Some(deck) = deck {
            let entry = self.decks.entry(deck).or_default();
            entry.show_idle = !entry.show_idle;
        }
    }

    /// Whether `(col, row)` is on the `+N idle` or `hide idle` line.
    pub(super) fn toggle_at(&self, col: u16, row: u16) -> bool {
        self.toggle
            .is_some_and(|rect| point_in_rect(&rect, col, row))
    }

    /// Move the card window one row. The selection stays where it is, because
    /// selecting a card also focuses its pane. The next frame clamps `offset`.
    fn scroll(&mut self, offset: &mut usize, selected: Option<usize>, mode: UiMode, up: bool) {
        // A notch that cannot move the window holds nothing.
        let max = self.max_offset.unwrap_or(usize::MAX);
        let at = (*offset).min(max);
        let next = if up {
            at.saturating_sub(1)
        } else {
            at.saturating_add(1).min(max)
        };
        if next != at {
            *offset = next;
            self.held = Some((self.current, selected, mode));
            // The next press is on whatever scrolled under the pointer.
            self.pressed = None;
        }
    }

    /// Whether the window stays where the wheel left it. A change of tab,
    /// selected card or mode hands it back to the selection.
    fn holds(&mut self, selected: Option<usize>, mode: UiMode) -> bool {
        if self.held != Some((self.current, selected, mode)) {
            self.held = None;
        }
        self.held.is_some()
    }

    /// Whether the card of session `id` is at work, or turned idle less than
    /// [`REST_AFTER`] ago, as of the last [`note_rest`].
    fn is_unrested(&self, id: &str) -> bool {
        self.unrested.contains_key(id)
    }

    /// The card the window has to keep on screen.
    pub(super) fn follow(&mut self, selected: Option<usize>, mode: UiMode) -> Option<usize> {
        if self.holds(selected, mode) {
            None
        } else {
            selected
        }
    }

    /// Carry a selection that a step put on a hidden card on to the next card
    /// shown, in the step's direction.
    pub(super) fn skip_hidden(&self, selected: &mut Option<usize>, total: usize, forward: bool) {
        let Some(index) = selected.as_mut() else {
            return;
        };
        for _ in 0..total {
            if !self.hidden.contains(index) {
                return;
            }
            *index = (*index + if forward { 1 } else { total - 1 }) % total;
        }
    }

    fn deck(&self) -> DeckView {
        self.current
            .and_then(|deck| self.decks.get(&deck))
            .copied()
            .unwrap_or_default()
    }
}

/// What [`render_card_grid`](super::render_card_grid) was asked to draw.
pub(super) struct Deck<'a> {
    pub(super) sessions: &'a [&'a SessionState],
    pub(super) session_ids: &'a [&'a String],
    pub(super) total_sessions: usize,
    pub(super) tick: u64,
    pub(super) now: DateTime<Utc>,
    pub(super) orchestrator_seats: Option<&'a HashMap<String, OrchestratorSeat>>,
    pub(super) dispatcher_labels: Option<&'a HashMap<String, String>>,
    pub(super) observing_agents: &'a HashSet<String>,
}

impl Deck<'_> {
    /// Whether the card at `index` is an orchestrator's or a dispatcher's.
    fn is_lead(&self, index: usize) -> bool {
        self.sessions[index]
            .pane_id
            .as_deref()
            .is_some_and(|pane_id| {
                self.orchestrator_seats
                    .is_some_and(|seats| seats.contains_key(pane_id))
                    || self
                        .dispatcher_labels
                        .is_some_and(|labels| labels.contains_key(pane_id))
            })
    }
}

/// The first press's card, where a press at `(col, row)` is a later press of
/// its double click: within the click window, and where that card was.
fn pressed_again(ui: &UiState, col: u16, row: u16, now: std::time::Instant) -> Option<&Pressed> {
    let repeats = LastClick::next_count(ui.last_click, now, col, row, ClickRegion::Card) > 1;
    ui.card_views.pressed.as_ref().filter(|pressed| {
        repeats && pressed.deck == ui.card_views.current && point_in_rect(&pressed.rect, col, row)
    })
}

/// Whether a press at `(col, row)` belongs to the card already pressed, whatever
/// is drawn under it now.
pub(super) fn press_repeats(ui: &UiState, col: u16, row: u16, now: std::time::Instant) -> bool {
    pressed_again(ui, col, row, now).is_some()
}

/// A left press at `(col, row)`: the card it is for, as an index into `cards`,
/// and its click count, recorded in `ui.last_click`. `None` where it is for no
/// card.
///
/// The cards can move between the presses of a double click, in every view, so
/// a later press stays with the first press's card, by session id. A press
/// elsewhere than on that card starts a new click.
pub(super) fn press(
    ui: &mut UiState,
    col: u16,
    row: u16,
    now: std::time::Instant,
    cards: &[(&String, &SessionState)],
) -> Option<(usize, u8)> {
    let (card, count) = if let Some(first) = pressed_again(ui, col, row, now) {
        let card = cards.iter().position(|(id, _)| **id == first.session_id)?;
        let count = LastClick::next_count(ui.last_click, now, col, row, ClickRegion::Card);
        (card, count)
    } else {
        let card = hit_test_card(&ui.card_rects, col, row)?;
        let deck = ui.card_views.current;
        ui.card_views.pressed = ui
            .card_rects
            .iter()
            .find(|(index, _)| *index == card)
            .zip(cards.get(card))
            .map(|(&(_, rect), (id, _))| Pressed {
                deck,
                session_id: (*id).clone(),
                rect,
            });
        (card, 1)
    };
    ui.last_click = Some(LastClick {
        at: now,
        col,
        row,
        count,
        region: ClickRegion::Card,
    });
    Some((card, count))
}

/// Scroll the cards, in any view, where `mouse` is a wheel notch over the card
/// column. Returns whether it was one.
pub(super) fn wheel(ui: &mut UiState, mouse: &crossterm::event::MouseEvent) -> bool {
    let up = match mouse.kind {
        crossterm::event::MouseEventKind::ScrollUp => true,
        crossterm::event::MouseEventKind::ScrollDown => false,
        _ => return false,
    };
    let over_cards = ui
        .card_views
        .column
        .is_some_and(|rect| point_in_rect(&rect, mouse.column, mouse.row));
    if over_cards {
        ui.card_views
            .scroll(&mut ui.scroll_offset, ui.selected_index, ui.mode, up);
    }
    over_cards
}

/// Draw the deck in the current tab's view and return the stats bar's rect, or
/// `None`, having drawn nothing, where the view is Classic.
pub(super) fn render(
    frame: &mut Frame,
    area: Rect,
    ui: &mut UiState,
    deck: &Deck<'_>,
) -> Option<Rect> {
    ui.card_views.column = Some(area);
    // In Classic too, so that a change of view does not restart the wait.
    note_rest(ui, deck);
    match ui.card_views.deck().view {
        View::Classic => None,
        View::SharedLines => Some(ext1::render(frame, area, ui, deck)),
        View::EqualBoxes => Some(ext2::render(frame, area, ui, deck)),
    }
}

/// Note which of the deck's cards are at work and since when the others have
/// been idle. A card first seen idle is at rest at once: only one a frame has
/// seen at work waits [`REST_AFTER`].
fn note_rest(ui: &mut UiState, deck: &Deck<'_>) {
    let mut unrested = std::mem::take(&mut ui.card_views.unrested);
    for (session, &id) in deck.sessions.iter().zip(deck.session_ids) {
        if card_is_active(ui, deck, session) {
            unrested.insert(id.clone(), None);
        } else if let Some(since) = unrested.get_mut(id) {
            since.get_or_insert(deck.now);
        }
    }
    // A card last seen at work and no longer drawn turned idle at a time not
    // known, so it is forgotten.
    let drawn: HashSet<&String> = deck.session_ids.iter().copied().collect();
    unrested.retain(|id, since| match since {
        Some(since) => deck.now.signed_duration_since(*since) < REST_AFTER,
        None => drawn.contains(id),
    });
    ui.card_views.unrested = unrested;
}

/// The rows between the title and the stats bar, and the stats bar.
fn body_and_stats(area: Rect) -> (Rect, Rect) {
    let body = Rect {
        y: area.y.saturating_add(1),
        height: area.height.saturating_sub(2),
        ..area
    }
    .intersection(area);
    let stats = Rect {
        y: area.bottom().saturating_sub(1),
        height: 1,
        ..area
    }
    .intersection(area);
    (body, stats)
}

fn draw_title(frame: &mut Frame, area: Rect, ui: &mut UiState, deck: &Deck<'_>, scroll_hint: &str) {
    let row = Rect { height: 1, ..area }.intersection(area);
    let title = Paragraph::new(deck_title_line(
        deck.sessions.len(),
        deck.total_sessions,
        scroll_hint,
        title_attention(ui),
        area.width,
    ));
    frame.render_widget(title, row);
    if !row.is_empty() {
        record_attention_hits(ui, frame.buffer_mut(), row);
    }
}

/// The rect of column `col` of `cols` in `row`, split as upstream's grid is.
fn column(row: Rect, cols: usize, col: usize) -> Rect {
    let constraints = (0..cols).map(|_| Constraint::Ratio(1, cols as u32));
    Layout::horizontal(constraints).split(row)[col]
}

/// The richest density whose card is no taller than `height`.
fn density_for(height: u16) -> CardDensity {
    [
        CardDensity::Spacious,
        CardDensity::Normal,
        CardDensity::Compact,
    ]
    .into_iter()
    .find(|density| density.card_height() <= height)
    .unwrap_or(CardDensity::Minimal)
}

/// `total` in `parts` parts that differ by at most one, the earlier ones taking
/// the odd units.
fn even_split(total: usize, parts: usize) -> impl Iterator<Item = usize> {
    (0..parts).map(move |part| total / parts + usize::from(part < total % parts))
}

/// Draw the card at `index` into `area` with upstream's card renderer. Returns
/// whether it is an exited role's card.
///
/// What is handed to the renderer is looked up as
/// [`render_card_grid`](super::render_card_grid) does it, whose comments say
/// why; a change there has to be carried here.
fn draw_card(
    frame: &mut Frame,
    area: Rect,
    ui: &UiState,
    deck: &Deck<'_>,
    index: usize,
    density: CardDensity,
) -> bool {
    let session = deck.sessions[index];
    let id = deck.session_ids.get(index).copied();
    let pane_id = session.pane_id.as_deref();
    let is_selected = ui.selected_index == Some(index);
    let card_number = u8::try_from(index + 1).ok();
    if let Some(ended) = pane_id.and_then(|pane_id| {
        ended_role_for(
            ui,
            pane_id,
            session.agent_id.as_deref(),
            &session.incarnation,
        )
    }) {
        render_ended_role_card(frame, area, ended, is_selected, card_number, ui.mode);
        return true;
    }
    let display_name = id
        .and_then(|id| ui.display_names.get(id))
        .or(session.display_name.as_ref());
    let seat = pane_id.and_then(|pane_id| deck.orchestrator_seats?.get(pane_id));
    let display_name = seat
        .filter(|seat| display_name.is_none_or(|shown| seat.replaces(shown)))
        .map(|seat| &seat.name)
        .or(display_name);
    let kind_label = pane_id
        .and_then(|pane_id| deck.dispatcher_labels?.get(pane_id))
        .map(String::as_str);
    let settling = id.is_some_and(|id| ui.idle_settling.contains_key(id));
    render_card_with_seat(
        frame,
        area,
        session,
        if settling { 0 } else { deck.tick },
        is_selected,
        display_name,
        kind_label,
        card_number,
        density,
        ui.mode,
        pane_id.and_then(|pane_id| ui.pane_declared_agent.get(pane_id)),
        deck.now,
        card_reads_observing(ui, deck.observing_agents, session),
        card_reads_delegated(ui, &ui.delegated_panes, session),
        !ui.agent_badge_hidden,
        seat.is_some(),
    );
    false
}

/// Whether `session`'s card is more than at rest. A card is at rest only when it
/// reads idle (any idle form) or has no agent and it has no background work,
/// warning, question or held message. An exited role's card is not at rest.
///
/// The warnings are the status rows and the held marker
/// [`render_card_with_seat`] and [`content`] draw, and have to be kept in step
/// with them.
fn card_is_active(ui: &UiState, deck: &Deck<'_>, session: &SessionState) -> bool {
    let pane_id = session.pane_id.as_deref();
    let ended = pane_id.is_some_and(|pane_id| {
        ended_role_for(
            ui,
            pane_id,
            session.agent_id.as_deref(),
            &session.incarnation,
        )
        .is_some()
    });
    if ended
        || session.orchestration_orphaned
        || session.input_held_notice().is_some()
        || session
            .card_inbox()
            .and_then(|inbox| inbox.attention_words())
            .is_some()
    {
        return true;
    }
    let delegated = card_reads_delegated(ui, &ui.delegated_panes, session);
    if !delegated && card_reads_observing(ui, deck.observing_agents, session) {
        return true;
    }
    let has_agent = session.agent_type != AgentType::None
        || pane_id
            .and_then(|pane_id| ui.pane_declared_agent.get(pane_id))
            .is_some_and(|declared| *declared != AgentType::None);
    // A card with no agent shows no status, question or background work.
    has_agent
        && (!matches!(session.status, SessionStatus::Idle | SessionStatus::Unknown)
            || session.pending_question.is_some()
            || session.delivery_notice().is_some()
            || session.status_reason().is_some()
            || session.inbox_notice().is_some()
            || session.shown_restore_warning().is_some()
            || session
                .background_work()
                .and_then(|work| background_work_label(&work, deck.now))
                .is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deck_starts_in_classic_and_cycles_back_to_it() {
        let mut views = CardViews::default();
        assert_eq!(views.deck().view, View::Classic);
        views.show(Some(DeckKey::Dashboard));
        for view in [View::SharedLines, View::EqualBoxes, View::Classic] {
            views.cycle(Some(DeckKey::Dashboard));
            assert_eq!(views.deck().view, view);
        }
    }

    #[test]
    fn each_tab_keeps_its_own_view() {
        let mut views = CardViews::default();
        views.cycle(Some(DeckKey::Orchestration(1)));
        views.show(Some(DeckKey::Dashboard));
        assert_eq!(views.deck().view, View::Classic);
        views.show(Some(DeckKey::Orchestration(1)));
        assert_eq!(views.deck().view, View::SharedLines);
    }

    #[test]
    fn the_wheel_holds_the_window_until_the_selection_moves() {
        let mut views = CardViews::default();
        let mut offset = 0;
        views.scroll(&mut offset, Some(0), UiMode::Normal, true);
        assert_eq!(views.follow(Some(0), UiMode::Normal), Some(0));
        views.scroll(&mut offset, Some(0), UiMode::Normal, false);
        assert_eq!(offset, 1);
        assert_eq!(views.follow(Some(0), UiMode::Normal), None);
        assert_eq!(views.follow(Some(1), UiMode::Normal), Some(1));
        assert_eq!(views.follow(Some(0), UiMode::Normal), Some(0));
    }

    #[test]
    fn a_step_passes_over_hidden_cards_both_ways() {
        let views = CardViews {
            hidden: vec![0, 2, 3],
            ..CardViews::default()
        };
        let mut selected = Some(2);
        views.skip_hidden(&mut selected, 5, true);
        assert_eq!(selected, Some(4));
        let mut selected = Some(0);
        views.skip_hidden(&mut selected, 5, false);
        assert_eq!(selected, Some(4));
    }
}
