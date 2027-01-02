//! What an Ext 1 card holds between its divider and the next card's (issue
//! #104), filled line by line by the card's height.
//!
//! Upstream's card renderer fills a card in a few fixed sizes, so the card's
//! inside is drawn here instead. The status rows repeat those of
//! [`render_card_with_seat`](super::super::render_card_with_seat), whose
//! comments say why each is there; a change there has to be carried here.

use super::*;

/// The most tool calls a card shows.
const MOST_TOOLS: usize = 3;

/// The most prompts a card shows.
const MOST_PROMPTS: usize = 3;

/// A card of this many lines or more, divider included, labels its directory
/// `Dir:`.
const LABELLED_DIR_LINES: u16 = 4;

/// One status row, and how it wraps.
struct Status {
    text: String,
    style: Style,
    wrap: Wrap,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wrap {
    /// One line, cut with `…`.
    None,
    Characters,
    /// As [`Wrap::Characters`], the last line ending at a word.
    Words,
}

/// The status rows of `session`'s card, in upstream's order.
fn status_rows(session: &SessionState, is_placeholder: bool, now: DateTime<Utc>) -> Vec<Status> {
    let mut rows = Vec::new();
    let mut add = |text: String, status: &SessionStatus, wrap: Wrap| {
        rows.push(Status {
            text,
            style: Style::default().fg(palette::status_color(status)),
            wrap,
        });
    };
    if session.orchestration_orphaned {
        add(
            "Orphaned — delegation unavailable".to_string(),
            &SessionStatus::Error,
            Wrap::None,
        );
    }
    // A card with no agent shows only what is true of its pane.
    if !is_placeholder && session.status == SessionStatus::Blocked {
        let reason = session.blocked.as_ref();
        let label = reason
            .map(|r| r.kind)
            .unwrap_or(crate::state::BlockedKind::Unknown)
            .label();
        let now_ms = now.timestamp_millis();
        let resets = reason
            .and_then(|r| r.resets_at_ms)
            .filter(|&at| crate::quota_block::reset_at_is_plausible(at, now_ms))
            .and_then(|at| at.checked_sub(now_ms))
            .and_then(|ms| u64::try_from(ms).ok())
            .filter(|&ms| ms > 0)
            .map(|ms| {
                format!(
                    " · resets in {}",
                    crate::state::format_idle_elapsed(std::time::Duration::from_millis(ms))
                )
            })
            .unwrap_or_default();
        let text = match reason.and_then(|r| r.detail.as_deref()) {
            Some(detail) => format!("⚠ {label}{resets} — {detail}"),
            None => format!("⚠ {label}{resets}"),
        };
        add(text, &SessionStatus::Blocked, Wrap::None);
    }
    if !is_placeholder && let Some(notice) = session.delivery_notice() {
        add(notice.to_string(), &SessionStatus::Error, Wrap::Characters);
    }
    if !is_placeholder && let Some(reason) = session.status_reason() {
        add(reason, &session.status, Wrap::None);
    }
    if let Some(held) = session.input_held_notice() {
        add(held.to_string(), &SessionStatus::Blocked, Wrap::None);
    }
    if !is_placeholder && let Some(notice) = session.inbox_notice() {
        let is_agent_notice = session
            .card_inbox()
            .and_then(|inbox| inbox.agent_notice)
            .is_some_and(|agent| !agent.is_empty() && agent == notice);
        let wrap = if is_agent_notice {
            Wrap::Characters
        } else if session
            .card_inbox()
            .and_then(|inbox| inbox.hold_text())
            .is_some_and(|hold| hold == notice)
        {
            Wrap::Words
        } else {
            Wrap::None
        };
        add(notice, &SessionStatus::Blocked, wrap);
    }
    if !is_placeholder && let Some(reason) = session.shown_restore_warning() {
        add(
            crate::launch_mark::restore_warning_text(&reason),
            &SessionStatus::Blocked,
            Wrap::Characters,
        );
    }
    rows
}

/// Fill the card at `index`, which upstream's renderer has just drawn into
/// `card`: keep its borders and title, and draw the inside afresh.
///
/// In order, as lines allow: the name and directory with the inbox line; what
/// else needs saying; the last prompt; the newest tool calls; the earlier
/// prompts. A warning or a waiting question takes the directory's place. The
/// `Last`/`Tools` counters and the pull request badge take a line left free,
/// and otherwise end the first line.
pub(super) fn fill(frame: &mut Frame, card: Rect, ui: &UiState, deck: &Deck<'_>, index: usize) {
    if card.width < 3 || card.height < 3 {
        return;
    }
    let inner = Rect {
        x: card.x + 1,
        y: card.y + 1,
        width: card.width - 2,
        height: card.height - 2,
    };
    // A question the title had room for is not said again.
    let title: String = (card.x..card.right())
        .map(|x| frame.buffer_mut()[(x, card.y)].symbol().to_string())
        .collect();
    frame.render_widget(Clear, inner);
    // One column each side parts the content from the border.
    let content = Rect {
        x: inner.x.saturating_add(1),
        width: inner.width.saturating_sub(2),
        ..inner
    };
    let width = usize::from(content.width);
    let rows = usize::from(content.height);
    if rows == 0 || width == 0 {
        return;
    }
    let gap = CARD_NAME_ROW_GAP.len();

    let session = deck.sessions[index];
    let pane_id = session.pane_id.as_deref();
    let is_placeholder = session.agent_type == AgentType::None
        && pane_id
            .and_then(|pane_id| ui.pane_declared_agent.get(pane_id))
            .is_none_or(|declared| *declared == AgentType::None);

    // The name, looked up as upstream does it.
    let display_name = deck
        .session_ids
        .get(index)
        .and_then(|id| ui.display_names.get(*id))
        .or(session.display_name.as_ref());
    let seat = pane_id.and_then(|pane_id| deck.orchestrator_seats?.get(pane_id));
    let display_name = seat
        .filter(|seat| display_name.is_none_or(|shown| seat.replaces(shown)))
        .map(|seat| &seat.name)
        .or(display_name);
    let kind_label = pane_id
        .and_then(|pane_id| deck.dispatcher_labels?.get(pane_id))
        .map(String::as_str);
    let tidied = |text: &str| collapse_blanks(&text_beside_inbox_line(text));
    let name = display_name
        .map(|name| tidied(name))
        .filter(|name| drawn_width(name) > 0)
        .unwrap_or_else(|| {
            tidied(&crate::submitted_prompt::truncate_on_char_boundary(
                &session.session_id,
                11,
            ))
        });
    let name_style = if seat.is_some() || kind_label.is_some() {
        Style::default()
            .fg(palette::LEAD_NAME)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(palette::ROLE_NAME)
    };

    let cwd = session
        .cwd
        .as_deref()
        .and_then(|p| std::path::Path::new(p).file_name())
        .map(|n| tidied(&n.to_string_lossy()))
        .filter(|n| drawn_width(n) > 0)
        .unwrap_or_else(|| "—".to_string());

    // What a person has to know first: a lost role, then a question, then the
    // other reasons.
    let mut attention = status_rows(session, is_placeholder, deck.now);
    if let Some(question) = session
        .pending_question
        .as_ref()
        .filter(|_| !is_placeholder && !title.contains("QUESTION "))
    {
        let at = usize::from(session.orchestration_orphaned).min(attention.len());
        attention.insert(
            at,
            Status {
                text: question_badge_text(question, deck.now),
                style: Style::default()
                    .fg(palette::status_color(&SessionStatus::WaitingForInput))
                    .add_modifier(Modifier::BOLD),
                wrap: Wrap::None,
            },
        );
    }
    let mut attention = attention.into_iter();
    let mut warning = attention.next();
    let others: Vec<Status> = attention.collect();
    let background = if is_placeholder {
        None
    } else {
        session
            .background_work()
            .and_then(|work| background_work_label(&work, deck.now))
    };

    // The full inbox line, or the pending count where that leaves the rest of
    // the line too little.
    let inbox = session
        .card_inbox()
        .filter(|_| !is_placeholder)
        .and_then(|inbox| {
            let readable = width.saturating_sub(CARD_WARNING_READABLE + gap);
            inbox
                .full_text()
                .filter(|line| drawn_width(line) <= readable)
                .or_else(|| inbox.short_text())
                .or_else(|| inbox.full_text())
        });
    let inbox_width = inbox.as_deref().map_or(0, |line| drawn_width(line) + gap);
    let room = width.saturating_sub(inbox_width);
    let named = |columns: usize| card_name_text(&name, kind_label, columns, CARD_NAME_FLOOR);
    let width_of = |(name, label): &(String, String)| drawn_width(name) + drawn_width(label) + gap;

    // A notice too long for the first line moves, whole, to the lines below,
    // where the card has them.
    let moved = warning
        .as_ref()
        .is_some_and(|status| {
            rows > 1
                && status.wrap != Wrap::None
                && width_of(&named(width)) + drawn_width(&status.text) > room
        })
        .then(|| warning.take())
        .flatten();
    let first_is_moved = moved.is_some();

    let tool_count = recent_tool_lines(session, MOST_TOOLS).len();
    let status: Vec<Status> = moved.into_iter().chain(others).collect();
    let wraps = status.iter().filter(|row| row.wrap != Wrap::None).count();
    let other_rows = status.len() - wraps + usize::from(background.is_some());
    let notice_rows = (rows.saturating_sub(1 + tool_count + other_rows) / wraps.max(1))
        .clamp(1, CARD_AGENT_NOTICE_ROWS);
    let mut body: Vec<Line<'static>> = Vec::new();
    for Status { text, style, wrap } in status {
        let wrapped = match wrap {
            Wrap::Words => card_wrapped_rows_at_words(&text, width, notice_rows),
            Wrap::Characters if notice_rows > 1 => card_wrapped_rows(&text, width, notice_rows),
            _ => vec![truncate_with_ellipsis(&text, width)],
        };
        body.extend(
            wrapped
                .into_iter()
                .map(|row| Line::from(Span::styled(row, style))),
        );
    }
    if let Some(text) = background {
        body.push(Line::from(Span::styled(
            truncate_with_ellipsis(&text, width),
            text_primary(),
        )));
    }

    // The last prompt, then tool calls, then the prompts before it.
    let free = rows.saturating_sub(1 + body.len());
    let mut prompts = if is_placeholder {
        vec!["Launch an agent to get started".to_string()]
    } else {
        collect_recent_prompts(session, MOST_PROMPTS)
    };
    let last_prompt = usize::from(!prompts.is_empty()).min(free);
    let tools = recent_tool_lines(session, (free - last_prompt).min(MOST_TOOLS));
    let earlier = prompts
        .len()
        .saturating_sub(last_prompt)
        .min(free - last_prompt - tools.len());
    prompts.drain(..prompts.len() - last_prompt - earlier);
    let spare = free - prompts.len() - tools.len();
    // A blank line parts several prompts from the tools, where one is left for
    // the counters as well.
    let separator = earlier > 0 && !tools.is_empty() && spare >= 2;
    body.extend(prompts.into_iter().enumerate().map(|(i, prompt)| {
        let text = if is_placeholder {
            prompt
        } else {
            let prefix = if i == 0 { "Prmt: " } else { "      " };
            format!(
                "{prefix}{}",
                truncate_with_ellipsis(&prompt, width.saturating_sub(6))
            )
        };
        Line::from(Span::styled(text, text_primary()))
    }));
    if separator {
        body.push(Line::from(""));
    }
    body.extend(tools);

    let free_row = 1 + body.len() < rows;

    // The first line: the name, then the warning or the directory. With each
    // goes how much of it nothing else cuts into: all of a warning, and the
    // start of a directory's name.
    let (main, kept) = match warning {
        Some(warning) => {
            let kept = drawn_width(&warning.text);
            (Some((warning.text, warning.style)), kept)
        }
        None if first_is_moved => (None, 0),
        None => {
            let label = if inner.height + 1 >= LABELLED_DIR_LINES {
                CARD_DIR_LABEL
            } else {
                ""
            };
            let kept = drawn_width(label) + drawn_width(&cwd).min(CARD_WARNING_READABLE);
            (Some((format!("{label}{cwd}"), text_primary())), kept)
        }
    };
    // The name gives way to what follows it, down to its floor, and below that
    // only where the start of what follows would not show.
    let floor = drawn_width(&card_name_text(&name, None, CARD_NAME_FLOOR, CARD_NAME_FLOOR).0);
    let name_room = |beside: usize| {
        let least = floor.min(room.saturating_sub(gap + beside.min(CARD_WARNING_READABLE)));
        room.saturating_sub(gap + beside).max(least)
    };
    let mut shown_name = named(name_room(kept));
    let mut counters = None;
    let mut badge = Vec::new();
    if !free_row {
        let tool_calls = session.tool_count as usize;
        let elapsed = format_elapsed(session.last_activity, deck.now);
        let beside = |name_width: usize| {
            let budget = room.saturating_sub(name_width + kept + gap);
            // The label's own padding is not drawn here.
            let budget = u16::try_from(budget + 2).unwrap_or(u16::MAX);
            card_stats_border_label(budget, &elapsed, tool_calls)
                .map(|label| label.trim().to_string())
        };
        // The counters shorten before the name is cut to its floor for them.
        counters = beside(width_of(&shown_name));
        if counters.is_none()
            && let Some(label) = beside(floor + gap)
        {
            shown_name = named(name_room(kept + gap + drawn_width(&label)));
            counters = Some(label);
        }
        if let Some(pr) = session.pull_request.as_ref() {
            let used = width_of(&shown_name)
                + kept
                + counters
                    .as_ref()
                    .map_or(0, |label| drawn_width(label) + gap);
            let left = room.saturating_sub(used);
            if let Some(mut form) = pull_request_badge_forms(pr).into_iter().find(|form| {
                form.iter()
                    .map(|span| drawn_width(&span.content))
                    .sum::<usize>()
                    <= left
            }) {
                // Its trailing blank is not drawn at the end of the line.
                form.pop();
                badge = form;
            }
        }
    }

    let mut right: Vec<Span<'static>> = Vec::new();
    if let Some(line) = inbox {
        right.push(Span::styled(
            line,
            text_primary().add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(label) = counters {
        if !right.is_empty() {
            right.push(Span::raw(CARD_NAME_ROW_GAP));
        }
        right.push(Span::styled(label, text_primary()));
    }
    right.extend(badge);
    let right_width: usize = right.iter().map(|span| drawn_width(&span.content)).sum();
    let left_room = width.saturating_sub(right_width + if right_width > 0 { gap } else { 0 });
    let (name, label) = shown_name;
    let first: Vec<(String, Style)> = [(name, name_style), (label, name_style)]
        .into_iter()
        .chain(
            main.into_iter()
                .flat_map(|main| [(CARD_NAME_ROW_GAP.to_string(), Style::default()), main]),
        )
        .collect();
    let mut lines = vec![spread_spans(
        truncate_styled_segments(first, left_room),
        right,
        width,
    )];
    lines.extend(body);
    lines.truncate(rows);
    frame.render_widget(Paragraph::new(lines), content);

    if free_row {
        // The labels carry their own padding, so they span `inner`.
        let last = Rect {
            y: inner.bottom() - 1,
            height: 1,
            ..inner
        };
        let (badge, stats) = card_bottom_border_labels(
            inner.width,
            session.pull_request.as_ref(),
            &format_elapsed(session.last_activity, deck.now),
            session.tool_count as usize,
        );
        if let Some(badge) = badge {
            frame.render_widget(Line::from(badge), last);
        }
        if let Some(stats) = stats {
            let stats = Line::from(Span::styled(stats, text_primary()))
                .alignment(ratatui::layout::Alignment::Right);
            frame.render_widget(stats, last);
        }
    }
}

/// `left`, then `right` ending at column `width`.
fn spread_spans(
    mut left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    width: usize,
) -> Line<'static> {
    let drawn = |spans: &[Span<'static>]| -> usize {
        spans.iter().map(|span| drawn_width(&span.content)).sum()
    };
    let pad = width.saturating_sub(drawn(&left) + drawn(&right));
    left.push(Span::raw(" ".repeat(pad)));
    left.extend(right);
    Line::from(left)
}
