//! The worktree a team opened from the TUI's start screen works in (issue 114):
//! `<repo>-<name>` beside the repository, created on a new branch from the
//! default branch of `origin`, or reused when it is already there.
//!
//! When that worktree's team file is missing or declares another team than the
//! one picked, the picked folder's file is copied into it ([`team_file`]).
//!
//! Which folder the team was picked in is noted in the worktree's git metadata
//! ([`picked_in`]), so a saved team held under that folder is still matched.
//!
//! This is git, naming and that copy; the screen that calls it is `ui_team_start.rs`.
//! `dispatch` has its own paths and base and does not come through here. The
//! worktree is created through [`crate::worktree::create_worktree_from`], so it
//! carries the ownership marker `worktree reclaim` reads, and closing the team
//! leaves it on disk.
//!
//! Every `git` here is built by [`crate::git_env`] and bounded in time and
//! output. The functions block: [`prepare`] is run on its own thread
//! ([`Job`]).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use crate::project_config::{OrchestrationConfig, ProjectConfig, resolve_orchestration_name};
use crate::untrusted_text::{REMOTE_MESSAGE_MAX_BYTES, display_line, escape_control_and_bidi};
use crate::worktree::{WorktreeCreation, create_worktree_from};
use crate::worktree_owner::Creator;

const CONFIG_FILE: &str = ".dot-agent-deck.toml";
/// A local `git` question. Also the bound on removing a worktree again.
const LOCAL_BOUND: Duration = Duration::from_secs(30);
const FETCH_BOUND: Duration = Duration::from_secs(20);
const LS_REMOTE_BOUND: Duration = Duration::from_secs(10);
const OUTPUT_CAP: usize = 1024 * 1024;
/// How many branch names are tried before giving up on a name.
const BRANCH_TRIES: u32 = 20;
/// A larger team file is not read.
const FILE_CAP: u64 = 1024 * 1024;
/// [`Copies`], in the worktree's git metadata folder.
const COPIES_FILE: &str = "team-copied-files.json";
/// [`Picked`], in the worktree's git metadata folder.
const PICKED_FILE: &str = "team-picked-in.json";

/// A repository's main checkout, as the picked folder sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// The main checkout's top folder.
    root: PathBuf,
    /// The picked folder relative to `root`, with git's trailing `/`; empty at
    /// the top.
    prefix: String,
    /// The picked folder itself.
    dir: PathBuf,
}

impl Repo {
    fn stem(&self) -> String {
        self.root
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repo".to_string())
    }

    /// The name part of the worktree and branch, from the typed Name, else the
    /// team's name. A leading `<repo>-` is dropped, so the form's suggested
    /// `<repo>-orchestrator-1` does not name the folder `<repo>-<repo>-…`.
    fn slug(&self, typed: &str, team: &str) -> String {
        let stem_dash = format!("{}-", self.stem());
        [typed.trim(), team.trim()]
            .into_iter()
            .map(|name| name.strip_prefix(&stem_dash).unwrap_or(name))
            // `sanitize_name` answers `dispatch` for a name with nothing to
            // keep, which is not a name for a team.
            .filter(|name| {
                name.contains("..") || name.chars().any(|c| c.is_alphanumeric() || c == '_')
            })
            .map(crate::dispatch::sanitize_name)
            .find(|slug| !slug.is_empty())
            .unwrap_or_else(|| "team".to_string())
    }

    fn worktree_dir(&self, slug: &str) -> PathBuf {
        self.root
            .parent()
            .unwrap_or(&self.root)
            .join(format!("{}-{slug}", self.stem()))
    }

    /// The folder in `worktree` that stands for the picked one.
    fn inside(&self, worktree: &Path) -> PathBuf {
        let prefix = self.prefix.trim_end_matches('/');
        if prefix.is_empty() {
            worktree.to_path_buf()
        } else {
            worktree.join(prefix)
        }
    }

    /// The folder a team named `typed` would work in.
    pub fn team_dir(&self, typed: &str, team: &str) -> PathBuf {
        self.inside(&self.worktree_dir(&self.slug(typed, team)))
    }
}

/// The repository a team opened on `dir` gets a worktree of. `None` means the
/// team works in `dir` itself: `dir` is in no git repository, is in a linked
/// worktree already or in a submodule, or the repository has no commit to cut a
/// branch from.
pub fn detect(dir: &Path) -> Option<Repo> {
    if !crate::directory_listing::in_git_work_tree(dir) {
        return None;
    }
    let answer = git_before_approval(
        dir,
        &[
            "rev-parse",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
            "--show-prefix",
        ],
    )
    .ok()?;
    let mut lines = answer.split('\n');
    let root = PathBuf::from(lines.next()?);
    let git_dir = dir.join(lines.next()?);
    let common_dir = dir.join(lines.next()?);
    let prefix = lines.next().unwrap_or_default().to_string();
    if !same_path(&git_dir, &common_dir) || root.parent().is_none() || is_submodule(&root, &git_dir)
    {
        return None;
    }
    // Not `HEAD^{commit}`, which opens the commit: a partial clone that lacks
    // it would fetch it, running what its configuration names.
    git_before_approval(&root, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok()?;
    Some(Repo {
        root,
        prefix,
        dir: dir.to_path_buf(),
    })
}

/// Whether the repository at `root`, whose git folder is `git_dir`, is another's
/// submodule: its git folder is in a repository's `modules`, or the repository
/// around it lists it in `.gitmodules`. Told from files because git names a
/// superproject by reading its index, which in a partial clone can fetch a
/// missing object and so run what its configuration names, before the user
/// approved anything.
fn is_submodule(root: &Path, git_dir: &Path) -> bool {
    let in_modules = std::fs::canonicalize(git_dir).is_ok_and(|git_dir| {
        git_dir.ancestors().any(|dir| {
            dir.file_name().is_some_and(|name| name == "modules")
                && dir
                    .parent()
                    .is_some_and(|parent| parent.join("HEAD").is_file())
        })
    });
    in_modules || listed_in_gitmodules(root)
}

/// Whether the nearest repository around `root` names it in its `.gitmodules`.
fn listed_in_gitmodules(root: &Path) -> bool {
    let Some(outer) = root
        .ancestors()
        .skip(1)
        .find(|dir| dir.join(".git").exists())
    else {
        return false;
    };
    let Ok(relative) = root.strip_prefix(outer) else {
        return false;
    };
    let file = outer.join(".gitmodules");
    // Anything but a plain file, a FIFO say, is not read.
    if !std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let file = file.to_string_lossy();
    // Given a file, git reads that file alone: no include, and no object.
    let args = [
        "config",
        "--file",
        &file,
        "-z",
        "--get-regexp",
        r"^submodule\..*\.path$",
    ];
    git_before_approval(root, &args).is_ok_and(|entries| {
        entries
            .split('\0')
            .filter_map(|entry| entry.split_once('\n'))
            .any(|(_, path)| Path::new(path) == relative)
    })
}

/// One team's start that needs a worktree.
#[derive(Debug, Clone)]
pub struct Target {
    repo: Repo,
    worktree_dir: PathBuf,
    slug: String,
    /// The team as picked on the form, read from the picked folder.
    chosen: OrchestrationConfig,
    /// The Name as submitted; it titles the team unless empty.
    typed: String,
}

impl Target {
    /// `None` when the team works in `dir` itself ([`detect`]).
    pub fn new(dir: &Path, typed: &str, chosen: &OrchestrationConfig) -> Option<Self> {
        let repo = detect(dir)?;
        let slug = repo.slug(typed, &chosen.name);
        Some(Self {
            worktree_dir: repo.worktree_dir(&slug),
            repo,
            slug,
            chosen: chosen.clone(),
            typed: typed.to_string(),
        })
    }

    pub fn worktree_dir(&self) -> &Path {
        &self.worktree_dir
    }

    /// Whether one of `dirs`, folders something runs in, is this worktree or
    /// inside it.
    pub fn is_taken(&self, dirs: &[String]) -> bool {
        any_inside(dirs, &self.worktree_dir)
    }
}

/// Whether one of `dirs` is `worktree` or inside it.
fn any_inside(dirs: &[String], worktree: &Path) -> bool {
    let Ok(worktree) = std::fs::canonicalize(worktree) else {
        return false;
    };
    dirs.iter()
        .any(|dir| std::fs::canonicalize(dir).is_ok_and(|dir| dir.starts_with(&worktree)))
}

/// A worktree [`prepare`] created, which [`Created::remove`] takes back when no
/// team was started in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    root: PathBuf,
    worktree_dir: PathBuf,
    branch: String,
    sha: String,
    /// The team file [`team_file`] wrote into it, if it did.
    copied: Option<Copied>,
}

/// A team file copied into a worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Copied {
    path: PathBuf,
    /// `path` from the worktree's top, as git names it.
    relative: String,
    written: Vec<u8>,
    tracked: bool,
}

impl Created {
    /// [`Self::remove`], unless an agent works in the worktree. `agent_dirs`
    /// are the folders agents work in; `None`, when that is not known, keeps
    /// it. Answers what the user is told when it is kept for either reason.
    pub fn remove_unless_used(&self, agent_dirs: Option<&[String]>) -> Option<String> {
        match agent_dirs {
            None => self.left("it is not known whether an agent works in it"),
            Some(dirs) if any_inside(dirs, &self.worktree_dir) => self.left("an agent works in it"),
            Some(_) => self.remove(),
        }
    }

    /// What the user is told when the worktree stays; `None` once it is gone.
    fn left(&self, why: &str) -> Option<String> {
        self.worktree_dir.exists().then(|| {
            format!(
                "The worktree {} was left: {why}.",
                self.worktree_dir.to_string_lossy()
            )
        })
    }

    /// Remove the worktree and its branch, unless either holds work: `git
    /// worktree remove` refuses a changed tree, and the branch is deleted only
    /// while it still points where it was cut. A copied team file is not work:
    /// a tracked one is put back first. One edited since the copy keeps the
    /// worktree, because git would delete an ignored file without refusing.
    /// Answers what the user is told when the worktree stays.
    pub fn remove(&self) -> Option<String> {
        let dir = self.worktree_dir.to_string_lossy();
        let branch_ref = format!("refs/heads/{}", self.branch);
        let unmoved = git(
            &self.root,
            &["rev-parse", "--verify", &branch_ref],
            LOCAL_BOUND,
        )
        .is_ok_and(|tip| tip.trim() == self.sha);
        if !unmoved {
            return self.left("its branch is no longer where it was cut");
        }
        if let Some(copy) = &self.copied {
            let is_file = std::fs::symlink_metadata(&copy.path).is_ok_and(|m| m.is_file());
            if !is_file || read_bounded(&copy.path).as_ref() != Some(&copy.written) {
                tracing::warn!("team worktree: the copied team file changed; worktree left");
                return self.left("the copied team file was changed");
            }
            if copy.tracked {
                let file = format!(":(literal){}", copy.relative);
                let restore = [
                    "-c",
                    "core.hooksPath=/dev/null",
                    "checkout",
                    "-q",
                    "--",
                    &file,
                ];
                if let Err(error) = git(&self.worktree_dir, &restore, LOCAL_BOUND) {
                    tracing::warn!(%error, "team worktree: worktree left");
                    return self.left("the copied team file could not be put back");
                }
            }
        }
        if let Err(error) = git(&self.root, &["worktree", "remove", &dir], LOCAL_BOUND) {
            tracing::warn!(%error, "team worktree: a worktree no team was started in was left");
            return self.left("git did not remove it, so it may hold work");
        }
        if let Err(error) = git(&self.root, &["branch", "-D", &self.branch], LOCAL_BOUND) {
            tracing::warn!(%error, "team worktree: the branch of a removed worktree was left");
        }
        None
    }
}

/// A worktree ready for its team.
#[derive(Debug, Clone)]
pub struct Prepared {
    /// The folder the team works in.
    pub team_dir: PathBuf,
    /// The picked team, as the worktree's config file loads it.
    pub config: OrchestrationConfig,
    /// `None` when the worktree was already there.
    pub created: Option<Created>,
    /// What the user is told beside the start.
    pub note: Option<String>,
    /// What the user is told when no team was started: a worktree that was
    /// already there keeps the file copied into it.
    pub left_changed: Option<String>,
}

/// Why no worktree is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    why: String,
    /// What the user is told about a worktree made and then kept.
    pub kept: Option<String>,
}

impl From<String> for Failure {
    fn from(why: String) -> Self {
        Self { why, kept: None }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kept {
            Some(kept) => write!(f, "{}. {kept}", self.why),
            None => f.write_str(&self.why),
        }
    }
}

/// [`prepare`] on a thread of its own.
pub struct Job {
    answer: Receiver<Result<Prepared, Failure>>,
}

impl Job {
    pub fn spawn(target: Target, agent_dirs: fn() -> Option<Vec<String>>) -> Self {
        let (send, answer) = channel();
        std::thread::spawn(move || {
            let _ = send.send(attempt(&target, &agent_dirs));
        });
        Self { answer }
    }

    /// `None` while it is still running.
    pub fn poll(&self) -> Option<Result<Prepared, Failure>> {
        match self.answer.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err("preparing the worktree stopped".to_string().into()))
            }
        }
    }
}

/// A team as its saved layout tells it apart: the folder, the configuration's
/// name and the tab's title.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TeamName {
    pub dir: PathBuf,
    pub config: String,
    pub title: String,
}

/// The team a worktree was made or reused for, and what it would have been
/// had it opened in the picked folder.
#[derive(serde::Serialize, serde::Deserialize)]
struct Picked {
    worktree: TeamName,
    picked: TeamName,
}

/// Note where `prepared`'s team was picked. Best effort: without the note a
/// held saved team of the picked folder is kept.
fn note_pick(target: &Target, prepared: &Prepared) {
    let name = |dir: &Path, config: &str| TeamName {
        dir: dir.to_path_buf(),
        config: config.to_string(),
        title: if target.typed.is_empty() {
            config.to_string()
        } else {
            target.typed.clone()
        },
    };
    let note = Picked {
        worktree: name(&prepared.team_dir, &prepared.config.name),
        picked: name(&target.repo.dir, &target.chosen.name),
    };
    let written = crate::worktree_owner::git_dir_of(&target.worktree_dir)
        .ok_or_else(|| "its git folder was not found".to_string())
        .and_then(|git_dir| {
            let text = serde_json::to_vec(&note).map_err(|e| e.to_string())?;
            std::fs::write(git_dir.join(PICKED_FILE), text).map_err(|e| e.to_string())
        });
    if let Err(error) = written {
        tracing::warn!(%error, "team worktree: where the team was picked was not noted");
    }
}

/// For a team in a worktree made or reused for it, what it would have been had
/// it opened in the folder it was picked in. `None` for any other team: one in
/// another folder, or with another configuration or title. Runs no `git`.
pub fn picked_in(team: &TeamName) -> Option<TeamName> {
    let note = read_pick(&team.dir)?;
    let same = note.worktree.config == team.config && note.worktree.title == team.title;
    same.then_some(note.picked)
}

/// [`picked_in`] for a folder a team works in, whatever its title.
pub fn picked_for_folder(dir: &Path) -> Option<TeamName> {
    read_pick(dir).map(|note| note.picked)
}

/// The note of the worktree whose team works in `dir`. It is believed only
/// where it lies in the git folder of a linked worktree of the repository it
/// names: a `.git` file can point anywhere.
fn read_pick(dir: &Path) -> Option<Picked> {
    // A main checkout's `.git` is a folder, which holds no note.
    let git_dir = std::fs::canonicalize(git_dir_at(dir)?).ok()?;
    let note: Picked = serde_json::from_slice(&read_bounded(&git_dir.join(PICKED_FILE))?).ok()?;
    let worktrees = git_dir_at(&note.picked.dir)?.join("worktrees");
    let believed = git_dir
        .parent()
        .is_some_and(|parent| same_path(parent, &worktrees))
        && same_path(&note.worktree.dir, dir);
    believed.then_some(note)
}

/// The git folder of the checkout holding `dir`, read from its `.git`.
fn git_dir_at(dir: &Path) -> Option<PathBuf> {
    let (top, dot_git) = dir.ancestors().find_map(|dir| {
        let dot_git = dir.join(".git");
        std::fs::symlink_metadata(&dot_git)
            .ok()
            .map(|_| (dir, dot_git))
    })?;
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let link = String::from_utf8(read_bounded(&dot_git)?).ok()?;
    Some(top.join(link.strip_prefix("gitdir:")?.trim()))
}

/// [`prepare_with`] for a caller that has no agents to ask about.
pub fn prepare(target: &Target) -> Result<Prepared, String> {
    prepare_with(target, || Some(Vec::new()))
}

/// Create or reuse `target`'s worktree. Blocking. An `Err` is a sentence for
/// the user. A worktree this call created is then removed again, unless
/// `agent_dirs` keeps it ([`Created::remove_unless_used`]), which the sentence
/// says.
pub fn prepare_with(
    target: &Target,
    agent_dirs: impl Fn() -> Option<Vec<String>>,
) -> Result<Prepared, String> {
    attempt(target, &agent_dirs).map_err(|failed| failed.to_string())
}

fn attempt(
    target: &Target,
    agent_dirs: &dyn Fn() -> Option<Vec<String>>,
) -> Result<Prepared, Failure> {
    let prepared = create_or_reuse(target, agent_dirs)?;
    note_pick(target, &prepared);
    Ok(prepared)
}

fn create_or_reuse(
    target: &Target,
    agent_dirs: &dyn Fn() -> Option<Vec<String>>,
) -> Result<Prepared, Failure> {
    if std::fs::symlink_metadata(&target.worktree_dir).is_ok() {
        return Ok(reuse(target)?);
    }
    let repo = &target.repo;
    let base = base(&repo.root)?;
    let mut branch = format!("agent/team-{}", target.slug);
    let mut left_alone = None;
    for attempt in 2..=BRANCH_TRIES + 1 {
        match add_worktree(target, &branch, &base.sha)? {
            WorktreeCreation::Created => {
                let mut created = Created {
                    root: repo.root.clone(),
                    worktree_dir: target.worktree_dir.clone(),
                    branch: branch.clone(),
                    sha: base.sha,
                    copied: None,
                };
                let file = match team_file(target, false) {
                    Ok(file) => file,
                    // Another client may have started agents in it since.
                    Err(why) => {
                        return Err(Failure {
                            why,
                            kept: created.remove_unless_used(agent_dirs().as_deref()),
                        });
                    }
                };
                created.copied = file.copied;
                let note = [
                    base.note,
                    left_alone.map(|old: String| {
                        format!("Branch {old} was already there and is left as it is.")
                    }),
                    Some(format!("Worktree on the new branch {branch}.")),
                    file.note,
                ];
                return Ok(Prepared {
                    team_dir: repo.inside(&target.worktree_dir),
                    config: file.config,
                    created: Some(created),
                    note: Some(note.into_iter().flatten().collect::<Vec<_>>().join(" ")),
                    left_changed: None,
                });
            }
            WorktreeCreation::AlreadyClaimed => return Ok(reuse(target)?),
            WorktreeCreation::BranchExists => {
                left_alone.get_or_insert_with(|| branch.clone());
                branch = format!("agent/team-{}-{attempt}", target.slug);
            }
        }
    }
    Err(format!(
        "every branch name for '{}' is taken; choose another name",
        target.slug
    )
    .into())
}

fn add_worktree(target: &Target, branch: &str, sha: &str) -> Result<WorktreeCreation, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("could not create the worktree: {e}"))?;
    runtime
        .block_on(create_worktree_from(
            &target.repo.root,
            &target.worktree_dir,
            branch,
            Creator {
                kind: "team",
                subject: target.slug.clone(),
                launch: None,
            },
            Some(sha),
        ))
        .map_err(|e| {
            let why = e.rsplit_once("): ").map_or(e.as_str(), |(_, why)| why);
            format!(
                "could not create {}: {why}",
                target.worktree_dir.to_string_lossy()
            )
        })
}

/// Take a directory that is already at the worktree's path, if it is a linked
/// worktree of this repository.
fn reuse(target: &Target) -> Result<Prepared, String> {
    let dir = &target.worktree_dir;
    let shown = dir.to_string_lossy().into_owned();
    if !is_linked_worktree_of(dir, &target.repo.root) {
        return Err(format!(
            "{shown} already exists and is not a worktree of this repository; choose another name"
        ));
    }
    let file = team_file(target, true)?;
    let mut note = format!("Reused the worktree {shown}.");
    if let Some(copied) = &file.note {
        note = format!("{note} {copied}");
    }
    Ok(Prepared {
        team_dir: target.repo.inside(dir),
        config: file.config,
        created: None,
        note: Some(note),
        left_changed: file.note,
    })
}

/// The team a worktree runs, and the copy that made it so.
struct TeamFile {
    config: OrchestrationConfig,
    copied: Option<Copied>,
    /// What the user is told about the copy.
    note: Option<String>,
}

/// The worktree's team file when it declares the picked team. Otherwise the
/// picked folder's file is copied over it, after the old one of a `reused`
/// worktree is saved in that worktree's git metadata folder.
fn team_file(target: &Target, reused: bool) -> Result<TeamFile, String> {
    let worktree = &target.worktree_dir;
    let team_dir = target.repo.inside(worktree);
    let there = read_bounded(&team_dir.join(CONFIG_FILE))
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|contents| same_team(target, &contents, &team_dir, "the worktree").ok());
    if let Some(config) = there {
        return Ok(TeamFile {
            config,
            copied: None,
            note: None,
        });
    }

    let (contents, permissions) = picked_file(&target.repo)?;
    let config = same_team(target, &contents, &team_dir, "the folder you picked")?;
    let path = writable_team_file(worktree, &target.repo.prefix)?;
    let relative = std::fs::canonicalize(worktree)
        .ok()
        .and_then(|top| path.strip_prefix(top).ok()?.to_str().map(str::to_string))
        .ok_or_else(|| format!("could not name the worktree's {CONFIG_FILE}"))?;
    let saved = if reused {
        save_old(worktree, &path)?
    } else {
        None
    };
    replace(&path, contents.as_bytes(), &permissions)
        .map_err(|e| format!("could not copy {CONFIG_FILE} into the worktree: {e}"))?;
    if let Err(error) = record_copy(worktree, &relative, &contents) {
        tracing::warn!(%error, "team worktree: the copied team file was not recorded");
    }

    let pathspec = format!(":(literal){relative}");
    let tracked = git(
        worktree,
        &["ls-files", "--error-unmatch", "--", &pathspec],
        LOCAL_BOUND,
    )
    .is_ok();
    let mut note = format!("Copied {CONFIG_FILE} from the folder you picked into the worktree.");
    if let Some(saved) = saved {
        note = format!(
            "{note} The old one is saved as {}.",
            saved.to_string_lossy()
        );
    }
    if tracked {
        let status = ["status", "--porcelain", "--", &pathspec];
        if git(worktree, &status, LOCAL_BOUND).is_ok_and(|out| !out.is_empty()) {
            note.push_str(" It is tracked there, so git shows it as changed.");
        }
    } else if let Err(error) = exclude(worktree, &relative) {
        tracing::warn!(%error, "team worktree: the copied team file was not excluded");
        note.push_str(" git status still lists it.");
    }
    Ok(TeamFile {
        config,
        copied: Some(Copied {
            path,
            relative,
            written: contents.into_bytes(),
            tracked,
        }),
        note: Some(note),
    })
}

/// A digest of each team file copied into a worktree, as written, by its path
/// from the worktree's top. Kept in the worktree's git metadata folder.
type Copies = std::collections::BTreeMap<String, String>;

fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Empty when there is no record; `Err` when there is one that cannot be read.
fn read_copies(git_dir: &Path) -> Result<Copies, String> {
    let path = git_dir.join(COPIES_FILE);
    let unreadable = || "the record of the copied team file could not be read".to_string();
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Copies::new()),
        Err(_) => return Err(unreadable()),
        Ok(_) => {}
    }
    read_bounded(&path)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(unreadable)
}

fn record_copy(worktree: &Path, relative: &str, written: &str) -> Result<(), String> {
    let git_dir = crate::worktree_owner::git_dir_of(worktree)
        .ok_or_else(|| "its git folder was not found".to_string())?;
    let mut copies = read_copies(&git_dir)?;
    copies.insert(relative.to_string(), digest(written.as_bytes()));
    let text = serde_json::to_vec(&copies).map_err(|e| e.to_string())?;
    std::fs::write(git_dir.join(COPIES_FILE), text).map_err(|e| e.to_string())
}

/// A team file copied into `worktree`, changed since, that git does not track,
/// so that `git status` may not show the change. `Err` when the record of the
/// copies cannot be read, so whether one changed is not known.
pub(crate) fn edited_copy(worktree: &Path) -> Result<Option<String>, String> {
    let Some(git_dir) = crate::worktree_owner::git_dir_of(worktree) else {
        return Ok(None);
    };
    let copies = read_copies(&git_dir)?;
    Ok(copies.into_iter().find_map(|(relative, written)| {
        let path = worktree.join(&relative);
        let unchanged = match std::fs::symlink_metadata(&path) {
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            Ok(meta) => {
                meta.is_file() && read_bounded(&path).is_some_and(|now| digest(&now) == written)
            }
        };
        let pathspec = format!(":(literal){relative}");
        let tracked = || {
            git(
                worktree,
                &["ls-files", "--error-unmatch", "--", &pathspec],
                LOCAL_BOUND,
            )
            .is_ok()
        };
        (!unchanged && !tracked()).then_some(relative)
    }))
}

/// A regular file's bytes, following a link; `None` for anything else.
fn read_bounded(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    // Asked before the open: opening a FIFO blocks.
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= FILE_CAP) {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(FILE_CAP)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// The picked folder's team file, which may be a link only to a file inside
/// the repository.
fn picked_file(repo: &Repo) -> Result<(String, std::fs::Permissions), String> {
    let path = repo.dir.join(CONFIG_FILE);
    let shown = path.to_string_lossy().into_owned();
    let unreadable = || format!("{shown} could not be read");
    let real = std::fs::canonicalize(&path).map_err(|_| unreadable())?;
    let root = std::fs::canonicalize(&repo.root).map_err(|_| unreadable())?;
    if !real.starts_with(root) {
        return Err(format!(
            "{shown} is a link that leaves the repository, so it is not copied"
        ));
    }
    let permissions = std::fs::metadata(&real)
        .map_err(|_| unreadable())?
        .permissions();
    read_bounded(&real)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|contents| (contents, permissions))
        .ok_or_else(unreadable)
}

/// Where the team file of `worktree` is written: its folders are made as
/// needed, and none may lead out of the worktree.
fn writable_team_file(worktree: &Path, prefix: &str) -> Result<PathBuf, String> {
    let refused = || {
        format!(
            "{CONFIG_FILE} cannot be copied into {}: a folder on the way is a link that leaves it, \
             or is not a folder",
            worktree.to_string_lossy()
        )
    };
    let top = std::fs::canonicalize(worktree).map_err(|_| refused())?;
    let mut folder = top.clone();
    for part in Path::new(prefix).components() {
        let next = folder.join(part);
        if std::fs::symlink_metadata(&next).is_err() {
            std::fs::create_dir(&next).map_err(|_| refused())?;
        }
        folder = std::fs::canonicalize(&next).map_err(|_| refused())?;
        if !folder.starts_with(&top) || !folder.is_dir() {
            return Err(refused());
        }
    }
    Ok(folder.join(CONFIG_FILE))
}

/// Keep what is at `path` in the worktree's git metadata folder, under a name
/// not used before. A link is kept as the text of its target.
fn save_old(worktree: &Path, path: &Path) -> Result<Option<PathBuf>, String> {
    use std::io::Write as _;
    let failed = |why: &str| format!("the worktree's {CONFIG_FILE} could not be saved: {why}");
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(failed(&e.to_string())),
    };
    // A link's own permissions say nothing, so its text is kept private.
    let permissions = meta.is_file().then(|| meta.permissions());
    let old = if meta.is_symlink() {
        std::fs::read_link(path)
            .map_err(|e| failed(&e.to_string()))?
            .into_os_string()
            .into_encoded_bytes()
    } else if meta.is_file() {
        std::fs::read(path).map_err(|e| failed(&e.to_string()))?
    } else {
        return Err(failed("it is not a file"));
    };
    let git_dir = crate::worktree_owner::git_dir_of(worktree)
        .ok_or_else(|| failed("its git folder was not found"))?;
    for number in 1..=1000 {
        let saved = git_dir.join(format!("saved-team-file-{number}.toml"));
        match create_like(&saved, permissions.as_ref()) {
            Ok(mut file) => {
                file.write_all(&old)
                    .and_then(|()| file.sync_all())
                    .map_err(|e| failed(&e.to_string()))?;
                return Ok(Some(saved));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(failed(&e.to_string())),
        }
    }
    Err(failed("too many are saved already"))
}

/// Create the new file `path`, readable and writable by no more than `like`
/// allows; by its owner alone when `like` is `None`.
fn create_like(path: &Path, like: Option<&std::fs::Permissions>) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        options.mode(like.map_or(0o600, |like| like.mode() & 0o666));
    }
    #[cfg(not(unix))]
    let _ = like;
    options.open(path)
}

/// Put `contents` at `path` by a rename, which replaces a link rather than
/// writing through it. The file is no more open than `source`'s permissions,
/// nor than those of a file already at `path`.
fn replace(path: &Path, contents: &[u8], source: &std::fs::Permissions) -> std::io::Result<()> {
    use std::io::Write as _;
    let new = path.with_file_name(format!("{CONFIG_FILE}.{}.new", std::process::id()));
    #[allow(unused_mut)]
    let mut permissions = source.clone();
    #[cfg(unix)]
    if let Ok(old) = std::fs::symlink_metadata(path)
        && old.is_file()
    {
        use std::os::unix::fs::PermissionsExt as _;
        permissions.set_mode(source.mode() & old.permissions().mode());
    }
    // A file already under the temporary name is not ours to delete.
    let mut file = create_like(&new, Some(&permissions))?;
    let written = file
        .write_all(contents)
        .and_then(|()| std::fs::rename(&new, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    written
}

/// Keep the untracked `relative` out of `git status` through the repository's
/// `info/exclude`, adding its line once.
fn exclude(worktree: &Path, relative: &str) -> Result<(), String> {
    let ignored = || {
        git(
            worktree,
            &["check-ignore", "-q", "--", relative],
            LOCAL_BOUND,
        )
        .is_ok()
    };
    if ignored() {
        return Ok(());
    }
    let common = git(worktree, &["rev-parse", "--git-common-dir"], LOCAL_BOUND)?;
    let info = worktree.join(common.trim_end_matches('\n')).join("info");
    let path = info.join("exclude");
    let mut line = String::from("/");
    for c in relative.chars() {
        if matches!(c, '\\' | '*' | '?' | '[') {
            line.push('\\');
        }
        line.push(c);
    }
    // As the deck's other writer of this file: no link is followed, a large
    // file is left alone, and the line is appended.
    let linked = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink());
    if linked(&info) || linked(&path) {
        return Err("info/exclude is behind a link".to_string());
    }
    let text = match std::fs::symlink_metadata(&path) {
        Ok(_) => read_bounded(&path).ok_or_else(|| "info/exclude is not read".to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.to_string()),
    };
    if !text
        .split(|b| *b == b'\n')
        .any(|old| old == line.as_bytes())
    {
        if text.last().is_some_and(|b| *b != b'\n') {
            line.insert(0, '\n');
        }
        line.push('\n');
        std::fs::create_dir_all(&info)
            .and_then(|()| append(&path, line.as_bytes()))
            .map_err(|e| e.to_string())?;
    }
    if ignored() {
        Ok(())
    } else {
        Err("an ignore rule of the repository takes it back".to_string())
    }
}

fn append(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options.open(path)?.write_all(bytes)
}

/// The team in `contents` that is the picked one, named as a load from
/// `team_dir` names it. `Err` when `contents` would run anything else.
fn same_team(
    target: &Target,
    contents: &str,
    team_dir: &Path,
    place: &str,
) -> Result<OrchestrationConfig, String> {
    let chosen = &target.chosen;
    toml::from_str::<ProjectConfig>(contents)
        .ok()
        .and_then(|config| {
            config.orchestrations.into_iter().find(|o| {
                resolve_orchestration_name(&o.name, &target.repo.dir) == chosen.name
                    && o.roles == chosen.roles
                    && o.on_demand == chosen.on_demand
            })
        })
        .map(|mut team| {
            // A block with no name is loaded under its folder's.
            if team.name.is_empty() {
                team.name = resolve_orchestration_name(&team.name, team_dir);
            }
            team
        })
        .ok_or_else(|| {
            format!(
                "the '{}' team in {place} differs from the one picked here; pick it again",
                chosen.name
            )
        })
}

fn is_linked_worktree_of(dir: &Path, root: &Path) -> bool {
    let Ok(answer) = git(
        dir,
        &[
            "rev-parse",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
        ],
        LOCAL_BOUND,
    ) else {
        return false;
    };
    let lines: Vec<&str> = answer.lines().collect();
    let [top, git_dir, common_dir] = lines[..] else {
        return false;
    };
    let common_dir = dir.join(common_dir);
    same_path(dir, Path::new(top))
        && !same_path(&dir.join(git_dir), &common_dir)
        && git(root, &["rev-parse", "--git-common-dir"], LOCAL_BOUND)
            .is_ok_and(|ours| same_path(&common_dir, &root.join(ours.trim_end())))
}

/// The commit a new worktree is cut from.
struct Base {
    sha: String,
    note: Option<String>,
}

fn base(root: &Path) -> Result<Base, String> {
    let resolve = |reference: &str| {
        let commit = format!("{reference}^{{commit}}");
        git(
            root,
            &["rev-parse", "--verify", "--quiet", &commit],
            LOCAL_BOUND,
        )
        .ok()
        .map(|sha| sha.trim().to_string())
    };
    let has_origin = git(root, &["remote", "get-url", "origin"], LOCAL_BOUND).is_ok();
    let fetched = has_origin
        && git(
            root,
            &[
                "-c",
                "gc.auto=0",
                "-c",
                "maintenance.auto=false",
                "fetch",
                "origin",
            ],
            FETCH_BOUND,
        )
        .inspect_err(|error| {
            // The remote writes part of this text.
            let error = display_line(&escape_control_and_bidi(error), REMOTE_MESSAGE_MAX_BYTES);
            tracing::warn!(%error, "team worktree: git fetch origin failed");
        })
        .is_ok();

    let asked = fetched
        .then(|| {
            git(
                root,
                &["ls-remote", "--symref", "origin", "HEAD"],
                LS_REMOTE_BOUND,
            )
            .ok()
        })
        .flatten()
        .and_then(|answer| {
            answer.lines().find_map(|line| {
                line.strip_prefix("ref: refs/heads/")
                    .and_then(|rest| rest.split_whitespace().next())
                    .map(str::to_string)
            })
        });
    let recorded = || {
        git(
            root,
            &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
            LOCAL_BOUND,
        )
        .ok()
        .and_then(|full| {
            full.trim()
                .strip_prefix("refs/remotes/origin/")
                .map(str::to_string)
        })
    };
    let default = asked.or_else(recorded).or_else(|| {
        ["main", "master"]
            .into_iter()
            .find(|name| {
                resolve(&format!("refs/remotes/origin/{name}")).is_some()
                    || resolve(&format!("refs/heads/{name}")).is_some()
            })
            .map(str::to_string)
    });

    if fetched
        && let Some(name) = default.as_deref()
        && let Some(sha) = resolve(&format!("refs/remotes/origin/{name}"))
    {
        return Ok(Base { sha, note: None });
    }

    let why = match (has_origin, fetched) {
        (false, _) => "There is no origin",
        (true, false) => "origin could not be fetched",
        (true, true) => "origin names no default branch",
    };
    // The newest of the default branch on this machine: the one last fetched
    // from `origin`, unless the local branch already contains it.
    let newest = default.and_then(|name| {
        let local = resolve(&format!("refs/heads/{name}"));
        let remote = resolve(&format!("refs/remotes/origin/{name}"));
        let contained = |local: &str, remote: &str| {
            git(
                root,
                &["merge-base", "--is-ancestor", remote, local],
                LOCAL_BOUND,
            )
            .is_ok()
        };
        match (local, remote) {
            (Some(local), Some(remote)) if !contained(&local, &remote) => {
                Some((remote, format!("origin/{name} as last fetched")))
            }
            (Some(local), _) => Some((local, format!("local {name}"))),
            (None, remote) => remote.map(|sha| (sha, format!("origin/{name} as last fetched"))),
        }
    });
    let (sha, name) = newest
        .or_else(|| resolve("HEAD").map(|sha| (sha, "the checked-out commit".to_string())))
        .ok_or_else(|| "the repository has no commit to start from".to_string())?;
    Ok(Base {
        note: Some(format!("{why}: cut from {name}.")),
        sha,
    })
}

fn same_path(a: &Path, b: &Path) -> bool {
    matches!(
        (std::fs::canonicalize(a), std::fs::canonicalize(b)),
        (Ok(a), Ok(b)) if a == b
    )
}

/// A question asked before the user approved anything: [`git`], and git is told
/// to fetch no missing object and to use no transport. The second is there
/// because git before 2.45 ignores the first.
fn git_before_approval(dir: &Path, args: &[&str]) -> Result<String, String> {
    let env = [("GIT_NO_LAZY_FETCH", "1"), ("GIT_ALLOW_PROTOCOL", "")];
    git_with(dir, args, LOCAL_BOUND, &env)
}

/// `git -C <dir> <args>` under `bound`: its stdout, or why it failed. It never
/// asks for a password: no terminal prompt, no askpass window, and ssh in batch
/// mode. Blocks, on a thread of its own so that a caller may be inside a
/// runtime.
fn git(dir: &Path, args: &[&str], bound: Duration) -> Result<String, String> {
    git_with(dir, args, bound, &[])
}

/// [`git`] with `env` set on top.
fn git_with(
    dir: &Path,
    args: &[&str],
    bound: Duration,
    env: &[(&str, &str)],
) -> Result<String, String> {
    let dir = dir.to_string_lossy();
    let mut full = vec!["-C", &dir];
    full.extend_from_slice(args);
    let mut command = crate::git_env::git_async();
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GCM_INTERACTIVE", "never")
        .envs(env.iter().copied());
    if matches!(args, [.., "fetch", "origin"] | ["ls-remote", ..])
        && std::env::var_os("GIT_SSH").is_none()
    {
        let ssh = std::env::var("GIT_SSH_COMMAND")
            .ok()
            .or_else(|| {
                git(
                    Path::new(dir.as_ref()),
                    &["config", "core.sshCommand"],
                    LOCAL_BOUND,
                )
                .ok()
            })
            .map(|ssh| ssh.trim().to_string())
            .filter(|ssh| !ssh.is_empty())
            .unwrap_or_else(|| "ssh".to_string());
        command.env("GIT_SSH_COMMAND", format!("{ssh} -o BatchMode=yes"));
    }
    let output = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())?
                    .block_on(crate::worktree::output_bounded(
                        command,
                        crate::git_env::GIT,
                        &full,
                        bound,
                        OUTPUT_CAP,
                        OUTPUT_CAP,
                    ))
            })
            .join()
            .unwrap_or_else(|_| Err("git could not be run".to_string()))
    })?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    String::from_utf8(output.stdout).map_err(|_| "git answered with a non-UTF-8 path".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEAM: &str = "[[orchestrations]]\nname = \"team\"\n\n\
                        [[orchestrations.roles]]\nname = \"lead\"\ncommand = \"cat\"\nstart = true\n\n\
                        [[orchestrations.roles]]\nname = \"coder\"\ncommand = \"cat\"\n";

    fn run(repo: &Path, sandbox: &Path, args: &[&str]) {
        let out = crate::git_env::fixture_git(repo, sandbox)
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    fn fixture() -> (tempfile::TempDir, PathBuf, OrchestrationConfig) {
        let sandbox = crate::test_temp::tempdir().expect("tempdir");
        let repo = sandbox.path().join("proj");
        std::fs::create_dir_all(&repo).expect("create repo");
        run(
            &repo,
            sandbox.path(),
            &["-c", "init.defaultBranch=main", "init", "-q"],
        );
        std::fs::write(repo.join(CONFIG_FILE), TEAM).expect("write config");
        run(&repo, sandbox.path(), &["add", CONFIG_FILE]);
        run(&repo, sandbox.path(), &["commit", "-qm", "init"]);
        let team = crate::project_config::load_project_config(&repo)
            .expect("load")
            .expect("config")
            .orchestrations
            .remove(0);
        (sandbox, repo, team)
    }

    #[test]
    fn names_stay_one_folder_beside_the_repository() {
        let repo = Repo {
            root: PathBuf::from("/w/my.app"),
            prefix: "sub/".to_string(),
            dir: PathBuf::from("/w/my.app/sub"),
        };
        assert_eq!(repo.slug("my.app-orchestrator-1", "team"), "orchestrator-1");
        assert_eq!(repo.slug("fix/a b.c", "team"), "fix-a-b-c");
        assert_eq!(repo.slug("  ", "team"), "team");
        assert_eq!(repo.slug("///", "…"), "team");
        assert_eq!(
            repo.team_dir("x", "team"),
            PathBuf::from("/w/my.app-x").join("sub")
        );
    }

    #[test]
    fn a_folder_outside_git_is_used_as_it_is() {
        let dir = crate::test_temp::tempdir().expect("tempdir");
        assert_eq!(detect(dir.path()), None);
    }

    #[test]
    fn a_worktree_is_created_then_reused_and_is_not_nested() {
        let (_sandbox, repo, team) = fixture();
        let target = Target::new(&repo, "one", &team).expect("a repository");
        let first = prepare(&target).expect("create");
        assert!(first.created.is_some());
        assert!(crate::worktree_owner::is_marked(&first.team_dir));
        assert_eq!(detect(&first.team_dir), None);
        let second = prepare(&target).expect("reuse");
        assert_eq!(second.created, None);
        assert_eq!(second.team_dir, first.team_dir);
        first.created.expect("created").remove();
        assert!(!target.worktree_dir().exists());
    }

    #[test]
    fn another_directory_or_another_team_is_refused_and_nothing_is_made() {
        let (sandbox, repo, mut team) = fixture();
        std::fs::create_dir_all(sandbox.path().join("proj-taken")).expect("create");
        let taken = Target::new(&repo, "taken", &team).expect("a repository");
        assert!(
            prepare(&taken)
                .expect_err("refused")
                .contains("already exists")
        );

        team.roles[1].command = "other".to_string();
        let changed = Target::new(&repo, "changed", &team).expect("a repository");
        assert!(prepare(&changed).expect_err("refused").contains("differs"));
        assert!(!changed.worktree_dir().exists());
    }

    #[test]
    fn the_picked_folder_is_known_for_that_team_alone() {
        let (sandbox, repo, _) = fixture();
        let sub = repo.join("sub");
        std::fs::create_dir_all(&sub).expect("create");
        std::fs::write(sub.join(CONFIG_FILE), TEAM).expect("write config");
        run(&repo, sandbox.path(), &["add", "sub"]);
        run(&repo, sandbox.path(), &["commit", "-qm", "sub"]);
        let team = crate::project_config::load_project_config(&sub)
            .expect("load")
            .expect("config")
            .orchestrations
            .remove(0);
        let target = Target::new(&sub, "One team", &team).expect("a repository");
        let prepared = prepare(&target).expect("create");
        let named = |dir: &Path, title: &str| TeamName {
            dir: dir.to_path_buf(),
            config: "team".to_string(),
            title: title.to_string(),
        };
        let picked = picked_in(&named(&prepared.team_dir, "One team")).expect("noted");
        assert!(same_path(&picked.dir, &sub));
        assert_eq!(
            (picked.config.as_str(), picked.title.as_str()),
            ("team", "One team")
        );
        assert_eq!(picked_in(&named(&prepared.team_dir, "Another")), None);
        assert_eq!(picked_in(&named(target.worktree_dir(), "One team")), None);
        assert_eq!(picked_in(&named(&sub, "One team")), None);
    }

    fn output(dir: &Path, args: &[&str]) -> String {
        git(dir, args, LOCAL_BOUND).expect("git")
    }

    /// The team in the picked folder, edited so its second role runs `command`.
    fn edit_team(repo: &Path, command: &str) -> OrchestrationConfig {
        let text = TEAM.replace(
            "name = \"coder\"\ncommand = \"cat\"",
            &format!("name = \"coder\"\ncommand = \"{command}\""),
        );
        std::fs::write(repo.join(CONFIG_FILE), text).expect("edit config");
        crate::project_config::load_project_config(repo)
            .expect("load")
            .expect("config")
            .orchestrations
            .remove(0)
    }

    #[test]
    fn a_tracked_file_that_differs_is_replaced_and_put_back_on_removal() {
        let (_sandbox, repo, _) = fixture();
        let team = edit_team(&repo, "other");
        let target = Target::new(&repo, "one", &team).expect("a repository");
        let prepared = prepare(&target).expect("create");
        assert_eq!(prepared.config.roles, team.roles);
        assert!(prepared.note.expect("note").contains("shows it as changed"));
        prepared.created.expect("created").remove();
        assert!(!target.worktree_dir().exists());
    }

    #[test]
    fn an_untracked_file_is_copied_excluded_once_and_the_old_one_is_saved() {
        let (sandbox, repo, _) = fixture();
        run(
            &repo,
            sandbox.path(),
            &["rm", "-q", "--cached", CONFIG_FILE],
        );
        run(&repo, sandbox.path(), &["commit", "-qm", "untrack"]);
        let team = edit_team(&repo, "first");
        let target = Target::new(&repo, "one", &team).expect("a repository");
        let first = prepare(&target).expect("create");
        let worktree = target.worktree_dir().to_path_buf();
        assert_eq!(output(&worktree, &["status", "--porcelain"]), "");

        let team = edit_team(&repo, "second");
        let again = Target::new(&repo, "one", &team).expect("a repository");
        let second = prepare(&again).expect("reuse");
        assert!(second.left_changed.expect("note").contains("saved as"));
        let git_dir = crate::worktree_owner::git_dir_of(&worktree).expect("git dir");
        let saved = std::fs::read_to_string(git_dir.join("saved-team-file-1.toml"));
        assert!(saved.expect("saved").contains("first"));
        let excluded = std::fs::read_to_string(repo.join(".git/info/exclude")).expect("exclude");
        assert_eq!(excluded.matches(CONFIG_FILE).count(), 1);

        // Edited since the first copy, so that creation no longer removes it.
        first.created.expect("created").remove();
        assert!(worktree.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_repository_is_not_copied_or_written_through() {
        use std::os::unix::fs::symlink;
        let (sandbox, repo, _) = fixture();
        let team = edit_team(&repo, "other");
        let outside = sandbox.path().join("outside.toml");
        std::fs::rename(repo.join(CONFIG_FILE), &outside).expect("move");
        symlink(&outside, repo.join(CONFIG_FILE)).expect("link");
        let target = Target::new(&repo, "one", &team).expect("a repository");
        assert!(prepare(&target).expect_err("refused").contains("leaves"));
        assert!(!target.worktree_dir().exists());

        std::fs::remove_file(repo.join(CONFIG_FILE)).expect("unlink");
        std::fs::copy(&outside, repo.join(CONFIG_FILE)).expect("restore");
        prepare(&target).expect("create");
        let there = target.worktree_dir().join(CONFIG_FILE);
        std::fs::write(&outside, "kept").expect("outside");
        std::fs::remove_file(&there).expect("remove");
        symlink(&outside, &there).expect("link");
        prepare(&target).expect("reuse");
        assert_eq!(std::fs::read_to_string(&outside).expect("read"), "kept");
        assert!(!there.is_symlink());
    }
}
