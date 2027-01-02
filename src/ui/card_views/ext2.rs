//! Ext 2: separate boxes of equal height, the idle workers of an orchestration
//! tab hidden behind `+N idle` (issue #104).

use super::*;

/// The lines of the shortest box.
const MIN_BOX: u16 = 3;

pub(super) fn render(frame: &mut Frame, area: Rect, ui: &mut UiState, deck: &Deck<'_>) -> Rect {
    let (body, stats) = body_and_stats(area);
    let total = deck.sessions.len();

    // The card the keys act on, which stays on a deck with no highlight too.
    let target = dashboard_focus_target(ui, total);
    // The cards an orchestration tab may leave out. Under a `/` filter, every
    // card that matches it is shown.
    let idle: Vec<usize> = if matches!(ui.card_views.current, Some(DeckKey::Orchestration(_)))
        && ui.filter_text.trim().is_empty()
    {
        (0..total)
            .filter(|&index| {
                let session = deck.sessions[index];
                target != Some(index)
                    && !deck.is_lead(index)
                    && !ui.card_views.is_unrested(deck.session_ids[index])
                    && !card_reads_delegated(ui, &ui.delegated_panes, session)
                    && !card_reads_observing(ui, deck.observing_agents, session)
            })
            .collect()
    } else {
        Vec::new()
    };
    let show_idle = ui.card_views.deck().show_idle;
    let hidden = if show_idle { Vec::new() } else { idle.clone() };
    let cards: Vec<usize> = (0..total).filter(|index| !hidden.contains(index)).collect();

    // The line under the cards that hides and shows the idle ones.
    let toggle_text = (!idle.is_empty()).then(|| {
        if show_idle {
            "  hide idle".to_string()
        } else {
            format!("  +{} idle", idle.len())
        }
    });
    let lines = body.height.saturating_sub(u16::from(toggle_text.is_some()));

    let preferred = grid_columns(area.width);
    let widest = max_columns_for_width(area.width).max(preferred);
    let fits = |cols: &usize| cards.len().div_ceil(*cols) * usize::from(MIN_BOX) <= lines.into();
    let fitting = (preferred..=widest).find(fits);
    let cols = fitting.unwrap_or(preferred);
    ui.columns = cols;
    let rows: Vec<&[usize]> = cards.chunks(cols).collect();

    // Boxes share the column evenly where they fit, and are Classic's where they
    // do not: its density, scrolled.
    let heights: Vec<u16> = if fitting.is_some() {
        let lead_rows: Vec<bool> = rows
            .iter()
            .map(|row| row.iter().any(|&index| deck.is_lead(index)))
            .collect();
        box_heights(lines, &lead_rows)
    } else {
        vec![CardDensity::Compact.card_height(); rows.len()]
    };
    let visible = if fitting.is_some() {
        rows.len()
    } else {
        usize::from(lines / CardDensity::Compact.card_height()).max(1)
    };
    if let Some(selected) = ui.card_views.follow(ui.selected_index, ui.mode)
        && let Some(position) = cards.iter().position(|&index| index == selected)
    {
        let row = position / cols;
        if row < ui.scroll_offset {
            ui.scroll_offset = row;
        } else if row >= ui.scroll_offset + visible {
            ui.scroll_offset = row + 1 - visible;
        }
    }
    ui.scroll_offset = clamp_scroll_offset(ui.scroll_offset, rows.len(), visible);
    ui.card_views.drawn(rows.len().saturating_sub(visible));
    let end = (ui.scroll_offset + visible).min(rows.len());
    let above = ui.scroll_offset * cols;
    let below = cards.len().saturating_sub(end * cols);
    draw_title(frame, area, ui, deck, &scroll_indicator(above, below));

    let mut y = body.y;
    let cards_bottom = body.y.saturating_add(lines);
    for row in ui.scroll_offset..end {
        let row_area = Rect {
            y,
            height: heights[row],
            ..body
        }
        .intersection(Rect {
            height: lines,
            ..body
        });
        for (col, &index) in rows[row].iter().enumerate() {
            let card = column(row_area, cols, col);
            if card.is_empty() {
                continue;
            }
            draw_card(frame, card, ui, deck, index, density_for(card.height));
            ui.card_rects.push((index, card));
        }
        y = y.saturating_add(heights[row]).min(cards_bottom);
    }

    if let Some(text) = toggle_text {
        let line = Rect {
            y,
            height: 1,
            ..body
        }
        .intersection(body);
        if !line.is_empty() {
            frame.render_widget(Paragraph::new(text).style(text_primary()), line);
            ui.card_views.toggle = Some(line);
        }
    }
    ui.card_views.hidden = hidden;
    stats
}

/// The height of each row of boxes on `lines` lines: all the same, and the
/// orchestrator's or dispatcher's rows share the remainder as well.
fn box_heights(lines: u16, lead_rows: &[bool]) -> Vec<u16> {
    let Some(rows) = u16::try_from(lead_rows.len()).ok().filter(|rows| *rows > 0) else {
        return Vec::new();
    };
    let leads = lead_rows.iter().filter(|lead| **lead).count();
    let mut remainder = even_split(usize::from(lines % rows), leads);
    lead_rows
        .iter()
        .map(|lead| {
            let extra = if *lead { remainder.next() } else { None };
            lines / rows + u16::try_from(extra.unwrap_or(0)).unwrap_or(0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_box_is_the_same_and_the_lead_takes_the_remainder() {
        assert_eq!(box_heights(23, &[true, false, false, false]), [8, 5, 5, 5]);
        assert_eq!(box_heights(23, &[false, false, false, false]), [5; 4]);
    }
}
