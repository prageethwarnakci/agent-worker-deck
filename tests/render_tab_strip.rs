//! PRD #80 M3 — L1 widget test for the tab-strip close affordance.
//!
//! Per PRD #77 Decision 2 this is an in-process test driving the
//! production tab-strip renderer through `render_tab_bar_to_buffer` (a
//! `TestBackend` wrapper, mirroring `render_button_bar_to_buffer`). No
//! subprocess, no PTY. File-layout-mirrors-catalog (Decision 7): catalog
//! ID `mouse/tabstrip/002`'s presence/absence half lands here with a
//! function name `<sub-area>_<NNN>_<short_suffix>` (Decision 17). The
//! click→close behavior half lives in `tests/e2e_mouse_tabstrip.rs`.
//!
//! M3 contract: Mode and Orchestration tabs carry a clickable `[×]` close
//! affordance; the Dashboard tab (always index 0) carries NONE. The
//! `closeable` mask passed to the renderer encodes that — `false` for the
//! Dashboard tab, `true` for Mode/Orchestration tabs.

use dot_agent_deck::palette;
use dot_agent_deck::state::SessionStatus;
use dot_agent_deck::ui::render_tab_bar_to_buffer;
use ratatui::style::{Color, Modifier};
use spec::spec;

/// Count the `×` close glyphs in the rendered single-row tab strip.
fn close_glyph_count(buffer: &ratatui::buffer::Buffer) -> usize {
    let area = buffer.area();
    (0..area.width)
        .filter(|&x| buffer[(x, 0)].symbol() == "×")
        .count()
}

/// The foreground color of `label`'s first character in the rendered
/// single-row tab strip. Locates the `" {label} "` padded segment
/// `render_tab_strip` writes for every tab and samples the cell right after
/// the leading pad space, so it survives label reordering / width changes as
/// long as the label text itself is unique in the row.
fn tab_label_fg(buffer: &ratatui::buffer::Buffer, label: &str) -> Color {
    let area = buffer.area();
    let row: String = (0..area.width)
        .map(|x| buffer[(x, 0)].symbol().to_string())
        .collect();
    let needle = format!(" {label} ");
    let start = row
        .find(&needle)
        .unwrap_or_else(|| panic!("label {label:?} not found in rendered tab strip row: {row:?}"));
    // `start` is the leading pad space; the label's own first character sits
    // one column to the right of it.
    buffer[((start + 1) as u16, 0)].fg
}

/// The `Modifier` flags of `label`'s first character in the rendered
/// single-row tab strip. Mirrors `tab_label_fg`'s cell-location logic so the
/// two stay in lockstep; used to assert `REVERSED`/`BOLD` presence/absence,
/// which a plain `fg` check cannot express.
fn tab_label_modifier(buffer: &ratatui::buffer::Buffer, label: &str) -> Modifier {
    let area = buffer.area();
    let row: String = (0..area.width)
        .map(|x| buffer[(x, 0)].symbol().to_string())
        .collect();
    let needle = format!(" {label} ");
    let start = row
        .find(&needle)
        .unwrap_or_else(|| panic!("label {label:?} not found in rendered tab strip row: {row:?}"));
    buffer[((start + 1) as u16, 0)].modifier
}

/// Scenario: Render the tab strip twice. First with only the Dashboard tab
/// (`closeable = [false]`) — the strip must contain NO `×` close glyph,
/// proving the Dashboard tab has no close affordance. Then with Dashboard
/// plus two closeable tabs (`closeable = [false, true, true]`) — exactly two `×` glyphs must render, one per closeable tab and
/// none for the Dashboard. RED until M3 renders the `[×]` affordance (today
/// `render_tab_strip` draws no close glyph at all).
#[spec("mouse/tabstrip/002")]
#[test]
fn tabstrip_002_close_glyph_on_orchestration_not_dashboard() {
    // Dashboard alone: never closeable → no close glyph anywhere.
    let dashboard_only = render_tab_bar_to_buffer(&["Dashboard"], &[false], 0, 80, &[None]);
    assert_eq!(
        close_glyph_count(&dashboard_only),
        0,
        "Dashboard tab must render no [×] close affordance, got {:?}",
        dashboard_only_text(&dashboard_only)
    );

    // Dashboard + two closeable tabs: only the two non-Dashboard tabs get
    // a close glyph, so exactly two `×` render. A third would mean the
    // Dashboard wrongly gained one; zero means the affordance is missing.
    let three_tabs = render_tab_bar_to_buffer(
        &["Dashboard", "demo", "squad"],
        &[false, true, true],
        0,
        80,
        &[None, None, None],
    );
    assert_eq!(
        close_glyph_count(&three_tabs),
        2,
        "Both closeable tabs must each render a [×] (and the Dashboard none), got {:?}",
        dashboard_only_text(&three_tabs)
    );
}

/// Stringify the rendered row for assertion messages.
fn dashboard_only_text(buffer: &ratatui::buffer::Buffer) -> String {
    let area = buffer.area();
    (0..area.width)
        .map(|x| buffer[(x, 0)].symbol())
        .collect::<String>()
}

/// Scenario: Render the tab strip with an inactive orchestration tab whose panes
/// carry a mix of statuses: its label takes the colour of the highest-priority
/// one, and an all-Idle or all-Unknown tab takes the grey idle colour like any
/// other status. The Dashboard tab, which carries no status data, keeps the
/// plain label colour.
#[spec("tabs/orchestration/009")]
#[test]
fn orchestration_009_tab_label_colored_by_highest_priority_status() {
    use SessionStatus::*;

    // (a) Error outranks everything, even surrounded by several Idle panes.
    let buf = render_tab_bar_to_buffer(
        &["Dashboard", "squad"],
        &[false, true],
        0,
        80,
        &[None, Some(&[Idle, Error, Idle])],
    );
    assert_eq!(
        tab_label_fg(&buf, "squad"),
        Color::Red,
        "a tab with an Error pane among Idle panes must render its label Red"
    );

    // (b) No Error present; WaitingForInput outranks Working and Idle.
    let buf = render_tab_bar_to_buffer(
        &["Dashboard", "squad"],
        &[false, true],
        0,
        80,
        &[None, Some(&[Working, WaitingForInput, Idle])],
    );
    // Magenta, not Yellow: issue #579 moved the waiting role off yellow, which
    // measured 1.70:1 against a white terminal background. A tab label is read
    // text, so this is the surface the ratio matters most on
    // (`theme/contrast/002` asserts it).
    assert_eq!(
        tab_label_fg(&buf, "squad"),
        Color::Magenta,
        "a tab with a WaitingForInput pane (no Error present) must render its label Magenta"
    );

    // (c) Idle is a status like the others: an all-Idle tab, and one whose
    // agents report a status this build does not know, paint the idle grey.
    for statuses in [[Idle, Idle, Idle], [Unknown, Unknown, Unknown]] {
        let buf = render_tab_bar_to_buffer(
            &["Dashboard", "squad"],
            &[false, true],
            0,
            80,
            &[None, Some(&statuses)],
        );
        assert_eq!(
            tab_label_fg(&buf, "squad"),
            palette::STATUS_IDLE,
            "an inactive tab with {statuses:?} panes must paint its label in the idle colour"
        );
    }

    // (d) Thinking and Working present, nothing higher-priority -> Green,
    // since Working (priority 3) outranks Thinking (priority 4).
    let buf = render_tab_bar_to_buffer(
        &["Dashboard", "squad"],
        &[false, true],
        0,
        80,
        &[None, Some(&[Thinking, Working])],
    );
    assert_eq!(
        tab_label_fg(&buf, "squad"),
        Color::Green,
        "a tab with Working and Thinking panes (no higher-priority state) must render its \
         label Green — Working outranks Thinking"
    );

    // The Dashboard carries no status data and stays plain, inactive or active,
    // whatever the other tabs are doing.
    for (active, modifiers) in [
        (1, Modifier::empty()),
        (0, Modifier::REVERSED | Modifier::BOLD),
    ] {
        let buf = render_tab_bar_to_buffer(
            &["Dashboard", "squad"],
            &[false, true],
            active,
            80,
            &[None, Some(&[Error])],
        );
        assert_eq!(
            tab_label_fg(&buf, "Dashboard"),
            Color::Reset,
            "the Dashboard label must take no status colour (active tab {active})"
        );
        assert_eq!(
            tab_label_modifier(&buf, "Dashboard"),
            modifiers,
            "the Dashboard label's modifiers must be unchanged (active tab {active})"
        );
    }
}

/// Scenario: Render the tab strip with the orchestration tab as the ACTIVE tab,
/// once per status: its label takes that status colour, Idle included, and keeps
/// the REVERSED | BOLD highlight, so on screen the colour is the block behind the
/// label. The same tab left inactive takes the colour with neither modifier.
#[spec("tabs/orchestration/010")]
#[test]
fn orchestration_010_active_tab_takes_status_color_and_keeps_highlight() {
    use SessionStatus::*;

    let cases: [(&[SessionStatus], Color); 6] = [
        (&[Idle, Error, Idle], palette::STATUS_ERROR),
        (&[Working, WaitingForInput], palette::STATUS_WAITING),
        (&[Idle, Working], palette::STATUS_WORKING),
        (&[Idle, Thinking], palette::STATUS_THINKING),
        (&[Idle, Idle], palette::STATUS_IDLE),
        (&[Unknown], palette::STATUS_IDLE),
    ];

    for (statuses, colour) in cases {
        let render = |active| {
            render_tab_bar_to_buffer(
                &["Dashboard", "squad"],
                &[false, true],
                active,
                80,
                &[None, Some(statuses)],
            )
        };

        let active = render(1);
        assert_eq!(
            tab_label_fg(&active, "squad"),
            colour,
            "an ACTIVE tab with {statuses:?} panes must paint its label in the status colour"
        );
        assert_eq!(
            tab_label_modifier(&active, "squad"),
            Modifier::REVERSED | Modifier::BOLD,
            "an ACTIVE tab with {statuses:?} panes must keep the REVERSED | BOLD highlight"
        );

        let inactive = render(0);
        assert_eq!(
            tab_label_fg(&inactive, "squad"),
            colour,
            "an INACTIVE tab with {statuses:?} panes must paint its label in the status colour"
        );
        assert_eq!(
            tab_label_modifier(&inactive, "squad"),
            Modifier::empty(),
            "an INACTIVE tab must carry neither REVERSED nor BOLD"
        );
    }
}

/// The rendered single-row tab strip as a plain string.
fn rendered_row(buffer: &ratatui::buffer::Buffer) -> String {
    let area = buffer.area();
    (0..area.width)
        .map(|x| buffer[(x, 0)].symbol().to_string())
        .collect()
}

/// Scenario: Render the tab strip for a dispatched orchestration whose label
/// carries its per-run identity (`dispatch-team · issue-960`) — first wide
/// enough to fit, then narrow enough that the strip's trailing-ellipsis
/// truncation bites. Asserts the full run label paints when it fits, and that
/// when it does not the CANONICAL orchestration name still reads while the run
/// suffix is what gets elided — with the inverse label ordering as the control
/// that loses the canonical name instead.
#[spec("tabs/orchestration/013")]
#[test]
fn orchestration_013_dispatched_run_label_reads_name_first_under_truncation() {
    // The label a reattached dispatched orchestration comes back under
    // (issue #960) — `{name} · {cwd basename}`, produced once by
    // `spawn.rs`'s `dispatched_orchestration_display_title` and carried on
    // every role pane's `TabMembership`.
    const RUN_LABEL: &str = "dispatch-team · issue-960";
    const NAME: &str = "dispatch-team";

    // Wide: nothing is truncated, so the whole run identity is on screen and
    // the user can tell this tab from a sibling dispatch of the same
    // orchestration.
    let wide = render_tab_bar_to_buffer(
        &["Dashboard", RUN_LABEL],
        &[false, true],
        0,
        80,
        &[None, None],
    );
    assert!(
        rendered_row(&wide).contains(RUN_LABEL),
        "a dispatched tab's full run label must paint when it fits; row = {:?}",
        rendered_row(&wide)
    );

    // Narrow: `fit_tab_labels` gives each of the two tabs an equal per-tab cap
    // and `truncate_to_cap` keeps the HEAD, appending `…`. At width 33 the
    // overhead is 5 (two pads plus one divider), so the cap is 14 — one more
    // than `dispatch-team`, which is exactly the case worth pinning: the
    // canonical name survives whole and the run suffix is what goes.
    //
    // This is the claim `dispatched_orchestration_display_title`'s doc comment
    // makes — "`name` stays the PREFIX so the canonical label reads first and
    // survives the tab strip's trailing-ellipsis truncation" — asserted rather
    // than asserted-in-prose, since it is the whole reason for the field order.
    let narrow = render_tab_bar_to_buffer(
        &["Dashboard", RUN_LABEL],
        &[false, true],
        0,
        33,
        &[None, None],
    );
    let narrow_row = rendered_row(&narrow);
    assert!(
        narrow_row.contains(NAME),
        "under truncation the canonical orchestration name must still read; row = {narrow_row:?}"
    );
    assert!(
        narrow_row.contains('…'),
        "precondition: width 33 must actually truncate, or this proves nothing; \
         row = {narrow_row:?}"
    );
    assert!(
        !narrow_row.contains("issue-960"),
        "precondition: the run suffix is what should be elided at this width, so a row that \
         still holds it means the truncation never bit; row = {narrow_row:?}"
    );

    // The CONTROL that makes the ordering load-bearing rather than arbitrary:
    // the same two components in the opposite order lose the canonical name
    // entirely at the identical width. Without this, "the name reads first"
    // could be satisfied by any label that happens to be short enough.
    let inverted = render_tab_bar_to_buffer(
        &["Dashboard", "issue-960 · dispatch-team"],
        &[false, true],
        0,
        33,
        &[None, None],
    );
    let inverted_row = rendered_row(&inverted);
    assert!(
        !inverted_row.contains(NAME),
        "suffix-first ordering must LOSE the canonical name under the same truncation — if it \
         survives here, this width is not tight enough for the comparison to mean anything; \
         row = {inverted_row:?}"
    );
}

/// Scenario: Build the strip label of two orchestration tabs through the
/// production `orchestration_tab_label` — one rebuilt from daemon role metadata
/// that no longer matches `.dot-agent-deck.toml` (issue #554), one that still
/// matches — and render the strip. The drifted tab's label must read its name
/// between a `!` prefix and a `[config drift]` suffix, and the matching tab must
/// carry no marker. Then crowd the strip until the suffix is truncated away: the
/// `!` prefix and the name must still read.
#[spec("tabs/orchestration/014")]
#[test]
fn orchestration_014_config_drift_marker_paints_on_the_drifted_tab_only() {
    use dot_agent_deck::tab::OrchestrationStatus;
    use dot_agent_deck::ui::{
        CONFIG_DRIFT_TAB_MARKER, CONFIG_DRIFT_TAB_PREFIX, orchestration_tab_label,
    };

    let drifted = orchestration_tab_label("review", &OrchestrationStatus::Delegated, true);
    let clean = orchestration_tab_label("build", &OrchestrationStatus::Delegated, false);
    let buf = render_tab_bar_to_buffer(
        &["Dashboard", &drifted, &clean],
        &[false, true, true],
        0,
        100,
        &[None, None, None],
    );
    let row = rendered_row(&buf);
    assert!(
        row.contains(&format!(
            "{CONFIG_DRIFT_TAB_PREFIX} review [active] {CONFIG_DRIFT_TAB_MARKER}"
        )),
        "the drifted tab must paint its name, status and the drift marker; row = {row:?}"
    );
    assert!(
        row.contains("build [active]"),
        "precondition: the clean tab must paint; row = {row:?}"
    );
    assert_eq!(
        row.matches(CONFIG_DRIFT_TAB_MARKER).count(),
        1,
        "only the drifted tab may carry the marker; row = {row:?}"
    );

    // Under truncation (Greptile on PR #1281): the strip keeps the HEAD of a
    // label, so the spelled-out suffix is what goes first. The one-column
    // prefix must still be there, followed by the orchestration name.
    let narrow = render_tab_bar_to_buffer(
        &["Dashboard", &drifted, "other-tab-one", "other-tab-two"],
        &[false, true, true, true],
        0,
        60,
        &[None, None, None, None],
    );
    let narrow_row = rendered_row(&narrow);
    assert!(
        !narrow_row.contains(CONFIG_DRIFT_TAB_MARKER) && narrow_row.contains('…'),
        "precondition: this width must truncate the spelled-out marker away, or this proves \
         nothing; row = {narrow_row:?}"
    );
    assert!(
        narrow_row.contains(&format!(" {CONFIG_DRIFT_TAB_PREFIX} review")),
        "the drift prefix and the orchestration name must survive truncation; row = {narrow_row:?}"
    );
}
