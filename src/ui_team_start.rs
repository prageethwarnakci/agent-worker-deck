//! Issue 114: the start screen's side of [`crate::team_worktree`]. A team
//! picked in a repository's main checkout is first approved as it reads
//! there; only then is its worktree prepared. Once that is ready the same
//! `Action::SpawnPane` is sent again with that folder, so the trust check and
//! the published context read the worktree too.
//!
//! A team in its worktree still stands for a saved team held under the folder
//! it was picked in ([`picked_identity`]), as one opened in that folder does.
//!
//! While the worktree is prepared the form stays open and takes no input but
//! `Esc`, which cancels. A worktree created here in which no team was then
//! started (cancelled, not approved, refused) is removed again, unless an
//! agent works in it.

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};

use super::*;
use crate::team_worktree::{Failure, Job, Prepared, Target, TeamName};

/// `team` as it would be had it opened in the folder the user picked, when it
/// works in a worktree made or reused for it.
pub(super) fn picked_identity(team: &SavedTeamIdentity) -> Option<SavedTeamIdentity> {
    let picked = crate::team_worktree::picked_in(&TeamName {
        dir: PathBuf::from(&team.project),
        config: team.config_name.clone(),
        title: team.title.clone(),
    })?;
    Some(SavedTeamIdentity {
        project: comparable_project(picked.dir.to_str()?).into_owned(),
        config_name: picked.config,
        title: picked.title,
    })
}

/// Whether `folder` is where a team works that was picked in `dir`, in a
/// worktree made or reused for it, from the configuration `config_name`.
pub(super) fn works_for_a_pick(folder: &str, dir: &str, config_name: &str) -> bool {
    crate::team_worktree::picked_for_folder(Path::new(folder)).is_some_and(|picked| {
        picked.config == config_name
            && picked
                .dir
                .to_str()
                .is_some_and(|picked| comparable_project(picked) == comparable_project(dir))
    })
}

/// Whether `tab`, in its worktree, stands for the saved team `snap` of the
/// folder it was picked in.
pub(super) fn tab_stands_for(tab: OpenTeamTab<'_>, snap: &config::OrchestrationSnapshot) -> bool {
    let (title, cwd, config_name) = tab;
    picked_identity(&SavedTeamIdentity {
        project: cwd.to_string(),
        config_name: config_name.to_string(),
        title: title.to_string(),
    })
    .is_some_and(|picked| picked.is(snap))
}

/// Which of `held` a save leaves out because one of the `live` teams is saved
/// instead, one for one: first by the team's own folder, then by the folder it
/// was picked in.
pub(super) fn replaced_by_live(
    mut live: Vec<SavedTeamIdentity>,
    held: &[&config::SavedPane],
) -> Vec<bool> {
    fn take(teams: &mut Vec<SavedTeamIdentity>, saved: &config::SavedPane) -> bool {
        let found = saved
            .orchestration
            .as_ref()
            .and_then(|snap| teams.iter().position(|team| team.is(snap)));
        found.map(|index| teams.remove(index)).is_some()
    }
    let mut replaced: Vec<bool> = held.iter().map(|saved| take(&mut live, saved)).collect();
    if replaced.contains(&false) {
        let mut picked: Vec<SavedTeamIdentity> = live.iter().filter_map(picked_identity).collect();
        for (replaced, saved) in replaced.iter_mut().zip(held) {
            *replaced = *replaced || take(&mut picked, saved);
        }
    }
    replaced
}

/// What is under way between a submitted form and its team.
#[derive(Default)]
pub(super) struct TeamStart {
    pending: Option<Pending>,
    /// A worktree whose team has been asked for and has not yet started.
    handed_over: Option<Prepared>,
}

struct Pending {
    job: Job,
    target: Target,
    req: Box<NewPaneRequest>,
    status: String,
    cancelled: bool,
    /// The job's answer, held while another dialog is over the form.
    answer: Option<Result<Prepared, Failure>>,
}

/// The worktree `req`'s team needs, when it needs one.
pub(super) fn target(req: &NewPaneRequest) -> Option<Target> {
    let chosen = req.orchestration_config.as_ref()?;
    Target::new(&req.dir, &req.name, chosen)
}

/// Start preparing `target`, keeping the submitted form on screen.
pub(super) fn begin(
    ui: &mut UiState,
    target: Target,
    req: Box<NewPaneRequest>,
    form: Option<NewPaneFormState>,
) {
    let shown = escape(&target.worktree_dir().to_string_lossy());
    let refusal = if ui.team_start.pending.is_some() {
        Some("a cancelled worktree is still being finished; try again in a moment".to_string())
    } else {
        occupied(&target)
    };
    if let Some(why) = refusal {
        restore_form_after_refusal(ui, form, team_not_started(&why));
        return;
    }
    let status = format!("Preparing the worktree {shown}\u{2026} (Esc cancels)");
    ui.pending_last_command = None;
    restore_form_after_refusal(ui, form, status.clone());
    ui.team_start.pending = Some(Pending {
        job: Job::spawn(target.clone(), agent_dirs),
        target,
        req,
        status,
        cancelled: false,
        answer: None,
    });
}

/// Why `target`'s team may not start in its worktree now: a team or a single
/// agent works there, or the daemon does not say.
fn occupied(target: &Target) -> Option<String> {
    let dir = escape(&target.worktree_dir().to_string_lossy());
    let Some(agents) = listed_agents() else {
        return Some(format!(
            "it could not be told whether a team is already running in {dir}, because the daemon \
             did not list its agents"
        ));
    };
    if target.is_taken(&team_dirs(&agents)) {
        Some(format!(
            "a team is already running in {dir}; choose another name"
        ))
    } else if target.is_taken(&all_dirs(&agents)) {
        Some(format!(
            "an agent is already working in {dir}; choose another name"
        ))
    } else {
        None
    }
}

/// Whether `ev` is to be dropped because the form's worktree is being
/// prepared. `Esc` cancels; `Ctrl+c` still asks to quit.
pub(super) fn swallows(ui: &mut UiState, ev: &Event) -> bool {
    if ui.mode != UiMode::NewPaneForm {
        return false;
    }
    let Some(pending) = ui.team_start.pending.as_mut().filter(|p| !p.cancelled) else {
        return false;
    };
    match ev {
        Event::Key(key)
            if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            false
        }
        Event::Key(key) => {
            if key.kind == KeyEventKind::Press && key.code == KeyCode::Esc {
                pending.cancelled = true;
                ui.status_message = Some((
                    "Team not started: cancelled.".to_string(),
                    std::time::Instant::now(),
                ));
            }
            true
        }
        Event::Mouse(_) | Event::Paste(_) => true,
        _ => false,
    }
}

/// Once a frame: start the team whose worktree is ready, and settle one that
/// was asked for.
#[allow(clippy::too_many_arguments)]
pub(super) fn tick(
    ui: &mut UiState,
    pane: &dyn PaneController,
    state: &SharedState,
    tab_manager: &mut TabManager,
    snapshot: &AppState,
    filtered: &[(&String, &SessionState)],
    frame_area: Rect,
) {
    settle(ui);
    let Some(pending) = ui.team_start.pending.as_mut() else {
        return;
    };
    let Some(answer) = pending.answer.take().or_else(|| pending.job.poll()) else {
        if !pending.cancelled {
            ui.status_message = Some((pending.status.clone(), std::time::Instant::now()));
        }
        return;
    };
    if !pending.cancelled && !matches!(ui.mode, UiMode::NewPaneForm | UiMode::Normal) {
        pending.answer = Some(answer);
        return;
    }
    let Some(Pending {
        target,
        mut req,
        cancelled,
        ..
    }) = ui.team_start.pending.take()
    else {
        return;
    };
    match answer {
        Ok(prepared) if cancelled => abandon(ui, &prepared),
        Err(failed) if cancelled => {
            if let Some(kept) = &failed.kept {
                say(ui, kept);
            }
        }
        Err(failed) => {
            let form = ui.new_pane_form.take();
            restore_form_after_refusal(ui, form, team_not_started(&failed.to_string()));
        }
        Ok(prepared) => {
            // Another client may have started a team or an agent there during
            // the wait.
            if let Some(why) = occupied(&target) {
                let form = ui.new_pane_form.take();
                restore_form_after_refusal(ui, form, team_not_started(&why));
                abandon(ui, &prepared);
                return;
            }
            req.dir = prepared.team_dir.clone();
            req.orchestration_config = Some(prepared.config.clone());
            ui.submitted_orchestration_form = ui.new_pane_form.take();
            ui.mode = UiMode::Normal;
            ui.status_message = None;
            ui.team_start.handed_over = Some(prepared);
            let opened = dispatch_action(
                Action::SpawnPane(req),
                ui,
                pane,
                state,
                tab_manager,
                snapshot,
                filtered,
                None,
                frame_area,
            );
            // The review opens by itself here, after a wait: a key already on
            // its way must not answer it.
            let _ = wait_before_answering(ui, opened);
            settle(ui);
        }
    }
}

/// Decide what became of the worktree handed to `Action::SpawnPane`: its team
/// is open, the trust prompt is still asking, or nothing was started.
fn settle(ui: &mut UiState) {
    if ui.trust_prompt.is_some() {
        return;
    }
    let Some(prepared) = ui.team_start.handed_over.take() else {
        return;
    };
    let dir = prepared.team_dir.display().to_string();
    let started = ui.pane_metadata.values().any(|saved| {
        saved
            .orchestration
            .as_ref()
            .is_some_and(|team| team.project_path == dir)
    });
    if !started {
        abandon(ui, &prepared);
    } else if let Some(note) = &prepared.note {
        say(ui, note);
    }
}

/// No team was started in `prepared`'s worktree.
fn abandon(ui: &mut UiState, prepared: &Prepared) {
    if let Some(created) = &prepared.created
        && let Some(kept) = created.remove_unless_used(agent_dirs().as_deref())
    {
        say(ui, &kept);
    }
    if let Some(note) = &prepared.left_changed {
        say(ui, note);
    }
}

/// The daemon's agents; `None` when it does not say.
fn listed_agents() -> Option<Vec<crate::agent_pty::AgentRecord>> {
    let answer =
        send_daemon_request_blocking(&crate::daemon_protocol::AttachRequest::ListAgents).ok()?;
    if !answer.ok {
        return None;
    }
    answer.agent_records
}

/// The folders the teams of `agents` run in.
fn team_dirs(agents: &[crate::agent_pty::AgentRecord]) -> Vec<String> {
    agents
        .iter()
        .filter_map(|agent| match &agent.tab_membership {
            Some(TabMembership::Orchestration {
                orchestration_cwd, ..
            }) => orchestration_cwd.clone(),
            _ => None,
        })
        .collect()
}

/// Every folder `agents` or their teams work in.
fn all_dirs(agents: &[crate::agent_pty::AgentRecord]) -> Vec<String> {
    let mut dirs = team_dirs(agents);
    dirs.extend(agents.iter().filter_map(|agent| agent.cwd.clone()));
    dirs
}

/// The folders the daemon's agents work in; `None` when it does not say.
fn agent_dirs() -> Option<Vec<String>> {
    listed_agents().map(|agents| all_dirs(&agents))
}

/// Add `note` after what the status line says.
fn say(ui: &mut UiState, note: &str) {
    let said = ui
        .status_message
        .take()
        .map_or_else(String::new, |(text, _)| {
            format!("{}. ", text.trim_end_matches('.'))
        });
    ui.status_message = Some((format!("{said}{}", escape(note)), std::time::Instant::now()));
}

fn escape(text: &str) -> String {
    crate::untrusted_text::escape_control_and_bidi(text)
}

/// The start screen's line naming the worktree a selected team will work in,
/// the start of the folder giving way where `width` columns do not hold it.
pub(super) fn folder_line(form: &NewPaneFormState, width: usize) -> Option<String> {
    let repo = form.team_repo.as_ref()?;
    let team = form.selected_orchestration()?;
    let dir = repo.team_dir(&form.name, &team.name);
    const LABEL: &str = "  Folder: ";
    const KIND: &str = " (worktree)";
    let dir = escape(&dir.to_string_lossy());
    let room = width.saturating_sub(LABEL.len() + KIND.len());
    Some(format!("{LABEL}{}{KIND}", keep_end(&dir, room)))
}

/// `text`, or `…` and as much of its end as `columns` hold.
fn keep_end(text: &str, columns: usize) -> String {
    if drawn_width(text) <= columns {
        return text.to_string();
    }
    let end = text
        .char_indices()
        .map(|(at, _)| &text[at..])
        .find(|end| drawn_width(end) < columns)
        .unwrap_or_default();
    format!("\u{2026}{end}")
}
