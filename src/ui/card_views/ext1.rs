//! Ext 1: every card on screen, cards one above another sharing a divider line,
//! and the busy ones taking the spare lines (issue #104).
//!
//! Each card is upstream's card drawn one line taller than its place, so that
//! the next card's top border overwrites its bottom one. What upstream writes on
//! the bottom border is rewritten inside the card.

use super::*;

/// The lines of the shortest card: its divider and one line of content.
const MIN_CARD_LINES: u16 = 2;

/// The narrowest card, one wider than upstream's floor so that the card column
/// of an 80-column deck stays single.
const NARROWEST_CARD: u16 = 41;

/// The columns of a directory's name that the counters do not cut into.
const DIR_KEPT: usize = 16;

pub(super) fn render(frame: &mut Frame, area: Rect, ui: &mut UiState, deck: &Deck<'_>) -> Rect {
    let (body, stats) = body_and_stats(area);
    let total = deck.sessions.len();
    let lines = usize::from(body.height);
    let min = usize::from(MIN_CARD_LINES);
    let cols = columns(total, area.width, body.height);
    ui.columns = cols;
    let rows = total.div_ceil(cols);
    let row_of = |row: usize| (row * cols)..((row * cols + cols).min(total));
    let lead_rows: Vec<bool> = (0..rows)
        .map(|row| row_of(row).any(|index| deck.is_lead(index)))
        .collect();

    // The card rows drawn, as (row index, height).
    let shown: Vec<(usize, u16)> = if rows_fit(rows, body.height) {
        let active_rows: Vec<bool> = (0..rows)
            .map(|row| row_of(row).any(|index| card_is_active(ui, deck, deck.sessions[index])))
            .collect();
        row_heights(body.height.saturating_sub(1), &lead_rows, &active_rows)
            .into_iter()
            .enumerate()
            .collect()
    } else {
        // Two lines are the closing line's and the `+K more` line's.
        let room = (lines.saturating_sub(2) / min).max(1);
        let mut kept: Vec<usize> = (0..room.min(rows)).collect();
        if let Some(selected) = ui.selected_index.map(|selected| selected / cols)
            && selected >= room
            && selected < rows
            && let Some(last) = kept.last_mut()
        {
            *last = selected;
        }
        let height = u16::try_from(lines.saturating_sub(1).clamp(1, min)).unwrap_or(1);
        // The line left over goes to a lead's card.
        let spare = u16::from(lines.saturating_sub(2) > room * min);
        let favoured = kept.iter().position(|row| lead_rows[*row]).unwrap_or(0);
        kept.into_iter()
            .enumerate()
            .map(|(i, row)| (row, height + if i == favoured { spare } else { 0 }))
            .collect()
    };

    draw_title(frame, area, ui, deck, "");
    let mut y = body.y;
    for (position, (row, height)) in shown.iter().enumerate() {
        let row_area = Rect {
            y,
            // Its own bottom border, which the next row's top overwrites.
            height: height.saturating_add(1),
            ..body
        }
        .intersection(body);
        for (col, index) in row_of(*row).enumerate() {
            let card = column(row_area, cols, col);
            if card.width < 2 || card.height == 0 {
                continue;
            }
            // Nothing of the card above may stay in the line the two share.
            frame.render_widget(Clear, card);
            let ended = draw_card(frame, card, ui, deck, index, density_for(card.height));
            if !ended {
                write_counters(frame, card, deck, index);
            }
            let is_selected = ui.selected_index == Some(index);
            plain_bottom(frame, card, is_selected, ui.mode);
            if position > 0 {
                let above = shown[position - 1].0 * cols + col;
                let below_selected = ui.selected_index == Some(above);
                paint_divider(frame, card, below_selected, is_selected, ui.mode);
            }
            ui.card_rects.push((
                index,
                Rect {
                    height: (*height).min(card.height),
                    ..card
                },
            ));
        }
        y = y.saturating_add(*height);
    }

    let drawn: usize = shown.iter().map(|(row, _)| row_of(*row).len()).sum();
    let more = total - drawn;
    let more_line = Rect {
        y: y.saturating_add(1),
        height: 1,
        ..body
    };
    if more > 0 && more_line.bottom() <= body.bottom() {
        frame.render_widget(
            Paragraph::new(format!("  +{more} more")).style(text_primary()),
            more_line,
        );
    }
    stats
}

/// Whether `rows` card rows of [`MIN_CARD_LINES`] and the closing line fit in
/// `lines` lines.
fn rows_fit(rows: usize, lines: u16) -> bool {
    rows == 0 || rows * usize::from(MIN_CARD_LINES) < usize::from(lines)
}

/// The columns for `cards` cards: the width's own, widened only where that is
/// what shows every card.
fn columns(cards: usize, width: u16, lines: u16) -> usize {
    let preferred = grid_columns(width);
    let widest = usize::from(width / NARROWEST_CARD).max(preferred);
    (preferred..=widest)
        .find(|cols| rows_fit(cards.div_ceil(*cols), lines))
        .unwrap_or(preferred)
}

/// The height of each card row, top to bottom, where `lead_rows` says which
/// rows hold an orchestrator's or a dispatcher's card, `active_rows` which hold
/// a card that is not at rest, and the rows share `lines` lines, the closing
/// line not among them. The caller passes no more than
/// `lines / MIN_CARD_LINES` rows.
///
/// While a worker row is active, every row starts at [`MIN_CARD_LINES`] and
/// shares out the spare lines: with `A` active worker rows and `D` lead rows
/// the leads together take `spare * 2D / (A + 2D)`, rounded half up, and the
/// active rows split the rest. An idle worker row takes none.
///
/// While none is, a lead row counts as two: with `W` worker rows and `D` lead
/// rows a lead takes `lines * 2 / (W + 2D)` lines, rounded half up and capped
/// so that each worker row keeps [`MIN_CARD_LINES`], and the workers split the
/// rest. Where the rows are all of one kind they split `lines` the same way.
fn row_heights(lines: u16, lead_rows: &[bool], active_rows: &[bool]) -> Vec<u16> {
    let lines = usize::from(lines);
    let min = usize::from(MIN_CARD_LINES);
    let leads = lead_rows.iter().filter(|lead| **lead).count();
    let workers = lead_rows.len() - leads;
    let active: Vec<bool> = lead_rows
        .iter()
        .zip(active_rows)
        .map(|(lead, active)| !lead && *active)
        .collect();
    let growing = active.iter().filter(|active| **active).count();

    let heights: Vec<usize> = if growing > 0 {
        let spare = lines.saturating_sub(lead_rows.len() * min);
        let shares = growing + 2 * leads;
        let to_leads = (4 * leads * spare + shares) / (2 * shares);
        let mut lead_parts = even_split(to_leads, leads);
        let mut active_parts = even_split(spare - to_leads, growing);
        lead_rows
            .iter()
            .zip(&active)
            .map(|(lead, active)| {
                let part = if *lead {
                    lead_parts.next()
                } else if *active {
                    active_parts.next()
                } else {
                    None
                };
                min + part.unwrap_or(0)
            })
            .collect()
    } else {
        // Whether the lead rows take `lead` and stay out of the split.
        let apart = leads > 0 && workers > 0;
        let (lead, rest, sharers) = if apart {
            let shares = workers + 2 * leads;
            let kept = workers * min;
            let lead =
                ((4 * lines + shares) / (2 * shares)).min(lines.saturating_sub(kept) / leads);
            (lead, lines.saturating_sub(leads * lead), workers)
        } else {
            (0, lines, lead_rows.len())
        };
        let mut parts = even_split(rest, sharers);
        lead_rows
            .iter()
            .map(|is_lead| {
                if *is_lead && apart {
                    lead
                } else {
                    parts.next().unwrap_or(0)
                }
            })
            .collect()
    };
    heights
        .into_iter()
        .map(|height| u16::try_from(height).unwrap_or(u16::MAX))
        .collect()
}

/// Redraw a card's bottom border with nothing written on it.
fn plain_bottom(frame: &mut Frame, card: Rect, is_selected: bool, mode: UiMode) {
    if card.height < 2 {
        return;
    }
    let horizontal = match card_border_glyph(is_selected, mode).0 {
        BorderType::Thick => "━",
        _ => "─",
    };
    let y = card.bottom() - 1;
    let buffer = frame.buffer_mut();
    let style = buffer[(card.x, y)].style();
    for x in card.x + 1..card.right() - 1 {
        let cell = &mut buffer[(x, y)];
        cell.reset();
        cell.set_symbol(horizontal);
        cell.set_style(style);
    }
}

/// Turn the top border of a card that has one above it into their shared
/// divider, in the selected style where the card above is selected.
fn paint_divider(
    frame: &mut Frame,
    card: Rect,
    below_selected: bool,
    is_selected: bool,
    mode: UiMode,
) {
    let (left, right) = match (below_selected, is_selected) {
        (false, false) => ("├", "┤"),
        (true, false) => ("┡", "┩"),
        (false, true) => ("┢", "┪"),
        (true, true) => ("┣", "┫"),
    };
    let (_, emphasis) = card_border_glyph(true, mode);
    let selected = Style::default()
        .fg(palette::SELECTED)
        .add_modifier(emphasis)
        .remove_modifier(Modifier::DIM);
    let buffer = frame.buffer_mut();
    for (x, glyph) in [(card.x, left), (card.right() - 1, right)] {
        let cell = &mut buffer[(x, card.y)];
        cell.set_symbol(glyph);
        if below_selected {
            cell.set_style(selected);
        }
    }
    if below_selected && !is_selected {
        for x in card.x + 1..card.right() - 1 {
            let cell = &mut buffer[(x, card.y)];
            if cell.symbol() == "─" {
                cell.set_symbol("━");
                cell.set_style(selected);
            }
        }
    }
}

/// Write the `Last:` and `Tools:` counters and the pull request badge inside the
/// card: on its last line where that is free, and otherwise at the right of its
/// directory line, or of its first line where it shows none.
fn write_counters(frame: &mut Frame, card: Rect, deck: &Deck<'_>, index: usize) {
    let session = deck.sessions[index];
    if card.height < 3 || card.width < 3 {
        return;
    }
    let inner = Rect {
        x: card.x + 1,
        y: card.y + 1,
        width: card.width - 2,
        height: card.height - 2,
    };
    let elapsed = format_elapsed(session.last_activity, deck.now);
    let tools = session.tool_count as usize;
    let pull_request = session.pull_request.as_ref();
    let buffer = frame.buffer_mut();

    let last = inner.bottom() - 1;
    if text_end(buffer, inner, last) == 0 {
        let row = Rect {
            y: last,
            height: 1,
            ..inner
        };
        let (badge, stats) = card_bottom_border_labels(inner.width, pull_request, &elapsed, tools);
        if let Some(badge) = badge {
            frame.render_widget(Line::from(badge), row);
        }
        if let Some(stats) = stats {
            let stats = Line::from(Span::styled(stats, text_primary()))
                .alignment(ratatui::layout::Alignment::Right);
            frame.render_widget(stats, row);
        }
        return;
    }

    let dir = (inner.y..inner.bottom())
        .find_map(|y| column_of(buffer, inner, y, CARD_DIR_LABEL.trim_end()).map(|at| (y, at)));
    let (y, dir_at) = match dir {
        Some((y, at)) => (y, Some(at)),
        None => (inner.y, None),
    };
    let width = usize::from(inner.width);
    let end = text_end(buffer, inner, y);
    // The counters' words, in the longest form `room` columns and a gap hold.
    let label_in = |room: usize| {
        let budget = u16::try_from(room + 2).unwrap_or(u16::MAX);
        card_stats_border_label(budget, &elapsed, tools).map(|label| label.trim().to_string())
    };
    let gap = CARD_NAME_ROW_GAP.len();

    // A lead card's inbox line ends at the right edge: move it left and follow
    // it.
    let right_aligned = (end == width && deck.is_lead(index))
        .then(|| {
            (1..width).rev().find(|&x| {
                let symbol = buffer[(inner.x + x as u16, y)].symbol();
                symbol.starts_with(crate::inbox_display::GLYPH)
            })
        })
        .flatten();
    if let Some(segment) = right_aligned {
        let blank = |x: usize| buffer[(inner.x + x as u16, y)].symbol() == " ";
        let run = (0..segment).rev().take_while(|&x| blank(x)).count();
        let Some(label) = label_in(run.saturating_sub(2 * gap)) else {
            return;
        };
        let shift = drawn_width(&label) + gap;
        for x in segment..width {
            let cell = buffer[(inner.x + x as u16, y)].clone();
            buffer[(inner.x + (x - shift) as u16, y)] = cell;
        }
        for x in width - shift..width {
            buffer[(inner.x + x as u16, y)].reset();
        }
        put_right(buffer, inner, y, &label);
        return;
    }

    let mut label = label_in(width.saturating_sub(end + gap));
    if label.is_none()
        && let Some(at) = dir_at
    {
        // A long directory name gives up its end.
        let kept = at + CARD_DIR_LABEL.len() + DIR_KEPT;
        label = label_in(width.saturating_sub(kept.min(end) + gap));
        if let Some(label) = &label {
            let cut = width - drawn_width(label) - gap - 1;
            if cut > 0 && drawn_width(buffer[(inner.x + cut as u16 - 1, y)].symbol()) > 1 {
                buffer[(inner.x + cut as u16 - 1, y)].set_symbol(" ");
            }
            buffer[(inner.x + cut as u16, y)].set_symbol("…");
            for x in cut + 1..width {
                buffer[(inner.x + x as u16, y)].reset();
            }
        }
    }
    let Some(label) = label else {
        return;
    };
    let left = width.saturating_sub(text_end(buffer, inner, y) + gap);
    let badge = pull_request.and_then(|pr| {
        pull_request_badge_forms(pr).into_iter().find(|form| {
            let badge: usize = form.iter().map(|span| drawn_width(&span.content)).sum();
            drawn_width(&label) + gap + badge <= left
        })
    });
    match badge {
        Some(badge) => {
            let mut spans = vec![Span::styled(label, text_primary()), Span::raw(" ")];
            spans.extend(badge);
            let line = Line::from(spans).alignment(ratatui::layout::Alignment::Right);
            let row = Rect {
                y,
                height: 1,
                ..inner
            };
            let used = line.width().min(width) as u16;
            let row = Rect {
                x: inner.right() - used,
                width: used,
                ..row
            };
            frame.render_widget(line, row);
        }
        None => put_right(buffer, inner, y, &label),
    }
}

/// The column of `inner` after the last one of row `y` that shows something.
fn text_end(buffer: &ratatui::buffer::Buffer, inner: Rect, y: u16) -> usize {
    (0..inner.width)
        .rev()
        .find_map(|x| {
            let symbol = buffer[(inner.x + x, y)].symbol();
            (symbol != " ").then(|| usize::from(x) + drawn_width(symbol).max(1))
        })
        .unwrap_or(0)
        .min(usize::from(inner.width))
}

/// The column of `inner` at which row `y` first shows `text`, which is ASCII.
fn column_of(buffer: &ratatui::buffer::Buffer, inner: Rect, y: u16, text: &str) -> Option<usize> {
    let length = u16::try_from(text.len()).ok()?;
    (0..=inner.width.checked_sub(length)?)
        .find(|&start| {
            (start..start + length)
                .map(|x| buffer[(inner.x + x, y)].symbol())
                .collect::<String>()
                == text
        })
        .map(usize::from)
}

fn put_right(buffer: &mut ratatui::buffer::Buffer, inner: Rect, y: u16, label: &str) {
    let width = u16::try_from(drawn_width(label)).unwrap_or(u16::MAX);
    if width <= inner.width {
        buffer.set_string(inner.right() - width, y, label, text_primary());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_worker_rows_stay_at_two_lines_while_another_works() {
        let heights = row_heights(39, &[true, false, false], &[false, true, false]);
        assert_eq!(heights, vec![24, 13, 2]);
    }

    #[test]
    fn a_lead_counts_as_two_while_no_worker_is_active() {
        let heights = row_heights(40, &[true, false, false, false], &[false; 4]);
        assert_eq!(heights, vec![16, 8, 8, 8]);
    }
}
