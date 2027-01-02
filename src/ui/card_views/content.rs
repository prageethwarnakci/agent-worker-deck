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
///
/// The name, its label and the inbox line are fitted by Classic's
/// [`fit_name_row`] over Classic's width, the columns between the borders, and
/// the first line gives up its side padding where they need them. The counters
/// come next, and the directory takes what is left.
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

    let inbox = session.card_inbox().filter(|_| !is_placeholder);
    // The columns a Classic card of this width fits its name row into.
    let columns = usize::from(inner.width);
    let fit = |warning: Option<&Status>| {
        let warning = warning.map(|status| {
            let whole = drawn_width(&status.text);
            FoldedWarning {
                whole,
                readable: whole.min(CARD_WARNING_READABLE),
            }
        });
        fit_name_row(&name, kind_label, inbox.as_ref(), warning, columns)
    };
    let beside = |text: &str| gap + drawn_width(text);

    // A notice too long for the first line moves, whole, to the lines below,
    // where the card has them.
    let moved = warning
        .as_ref()
        .is_some_and(|status| {
            let (name, label, line) = fit(None);
            rows > 1
                && status.wrap != Wrap::None
                && drawn_width(&name)
                    + drawn_width(&label)
                    + line.as_deref().map_or(0, beside)
                    + beside(&status.text)
                    > columns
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

    // The first line: the name, then the warning or the directory.
    let (name, label, inbox_line) = fit(warning.as_ref());
    let used = drawn_width(&name) + drawn_width(&label);
    let needed = used
        + inbox_line.as_deref().map_or(0, beside)
        + warning.as_ref().map_or(0, |status| beside(&status.text));
    let first_area = Rect {
        height: 1,
        ..if needed > width { inner } else { content }
    };
    let line_width = usize::from(first_area.width);
    let dir_label = if inner.height + 1 >= LABELLED_DIR_LINES {
        CARD_DIR_LABEL
    } else {
        ""
    };

    let mut right: Vec<Span<'static>> = Vec::new();
    if let Some(line) = &inbox_line {
        right.push(Span::styled(
            line.clone(),
            text_primary().add_modifier(Modifier::BOLD),
        ));
    }
    if !free_row {
        // What the name, the inbox line and a warning leave.
        let mut left = line_width.saturating_sub(
            used + inbox_line.as_deref().map_or(0, beside)
                + warning.as_ref().map_or(0, |status| beside(&status.text)),
        );
        // The label's own padding is not drawn here.
        let budget = u16::try_from(left.saturating_sub(gap) + 2).unwrap_or(u16::MAX);
        if let Some(counters) = card_stats_border_label(
            budget,
            &format_elapsed(session.last_activity, deck.now),
            session.tool_count as usize,
        ) {
            let counters = counters.trim().to_string();
            left = left.saturating_sub(beside(&counters));
            if !right.is_empty() {
                right.push(Span::raw(CARD_NAME_ROW_GAP));
            }
            right.push(Span::styled(counters, text_primary()));
        }
        if let Some(pr) = session.pull_request.as_ref() {
            // The badge leaves the start of the directory's name.
            if warning.is_none() && !first_is_moved {
                left = left.saturating_sub(
                    gap + drawn_width(dir_label) + drawn_width(&cwd).min(CARD_WARNING_READABLE),
                );
            }
            if let Some(mut form) = pull_request_badge_forms(pr).into_iter().find(|form| {
                form.iter()
                    .map(|span| drawn_width(&span.content))
                    .sum::<usize>()
                    <= left
            }) {
                // Its trailing blank is not drawn at the end of the line.
                form.pop();
                right.extend(form);
            }
        }
    }

    let right_width: usize = right.iter().map(|span| drawn_width(&span.content)).sum();
    let left_room = line_width.saturating_sub(right_width + if right_width > 0 { gap } else { 0 });
    let main = match warning {
        Some(warning) => Some((warning.text, warning.style)),
        None if first_is_moved => None,
        None => directory_text(dir_label, &cwd, left_room.saturating_sub(used + gap))
            .map(|text| (text, text_primary())),
    };
    let first: Vec<(String, Style)> = [(name, name_style), (label, name_style)]
        .into_iter()
        .chain(
            main.into_iter()
                .flat_map(|main| [(CARD_NAME_ROW_GAP.to_string(), Style::default()), main]),
        )
        .collect();
    let first = spread_spans(
        truncate_styled_segments(first, left_room),
        right,
        line_width,
    );
    frame.render_widget(Paragraph::new(first), first_area);
    body.truncate(rows - 1);
    let below = Rect {
        y: content.y + 1,
        height: content.height - 1,
        ..content
    };
    frame.render_widget(Paragraph::new(body), below);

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

/// The directory as `columns` hold it, cut with `…`, and nothing where they
/// hold less than its label and two columns of its name.
fn directory_text(label: &str, cwd: &str, columns: usize) -> Option<String> {
    (columns >= drawn_width(label) + drawn_width(cwd).min(2))
        .then(|| truncate_with_ellipsis(&format!("{label}{cwd}"), columns))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_directory_is_cut_and_then_dropped() {
        assert_eq!(directory_text("", "deck", 4).as_deref(), Some("deck"));
        assert_eq!(
            directory_text("", "worker-deck", 4).as_deref(),
            Some("wor…")
        );
        assert_eq!(directory_text("", "worker-deck", 1), None);
        assert_eq!(directory_text(CARD_DIR_LABEL, "deck", 7), None);
    }
}
