//! Ext 1: every card on screen, cards one above another sharing a divider line,
//! and the busy ones taking the spare lines (issue #104).
//!
//! Each card is upstream's card drawn one line taller than its place, so that
//! the next card's top border overwrites its bottom one. Upstream draws the
//! borders and the title; [`content`] fills the inside.

use super::*;

/// The lines of the shortest card: its divider and one line of content.
const MIN_CARD_LINES: u16 = 2;

/// The narrowest card, one wider than upstream's floor so that the card column
/// of an 80-column deck stays single.
const NARROWEST_CARD: u16 = 41;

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

    let held = ui.card_views.holds(ui.selected_index, ui.mode);
    // The card rows drawn, as (row index, height).
    let shown: Vec<(usize, u16)> = if rows_fit(rows, body.height) {
        ui.card_views.drawn(0);
        if !held {
            ui.scroll_offset = 0;
        }
        let active_rows: Vec<bool> = (0..rows)
            .map(|row| row_of(row).any(|index| ui.card_views.is_unrested(deck.session_ids[index])))
            .collect();
        row_heights(body.height.saturating_sub(1), &lead_rows, &active_rows)
            .into_iter()
            .enumerate()
            .collect()
    } else {
        // Two lines are the closing line's and the `+K more` line's.
        let room = (lines.saturating_sub(2) / min).max(1);
        let selected_row = ui
            .selected_index
            .map(|selected| selected / cols)
            .filter(|row| *row < rows);
        // The wheel moves the run of rows drawn, which stays while it has the
        // selected row. Otherwise the run starts at the top and the selected row
        // takes the last place.
        let in_window = selected_row
            .is_some_and(|row| (ui.scroll_offset..ui.scroll_offset + room).contains(&row));
        if !held && !in_window {
            ui.scroll_offset = 0;
        }
        ui.scroll_offset = clamp_scroll_offset(ui.scroll_offset, rows, room);
        ui.card_views.drawn(rows.saturating_sub(room));
        let mut kept: Vec<usize> = (ui.scroll_offset..rows).take(room).collect();
        if !held
            && let Some(selected) = selected_row
            && !kept.contains(&selected)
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
            // An exited role's card is upstream's through and through.
            if !draw_card(frame, card, ui, deck, index, CardDensity::Compact) {
                content::fill(frame, card, ui, deck, index);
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
/// A worker that turned idle counts as active for [`REST_AFTER`] more.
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
