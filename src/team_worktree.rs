//! The worktree a team opened from the TUI's start screen works in (issue 114):
//! `<repo>-<name>` beside the repository, created on a new branch from the
//! default branch of `origin`, or reused when it is already there.
//!
//! This is git and naming only; the screen that calls it is `ui_team_start.rs`.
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
/// worktree already, or the repository has no commit to cut a branch from.
pub fn detect(dir: &Path) -> Option<Repo> {
    if !crate::directory_listing::in_git_work_tree(dir) {
        return None;
    }
    let answer = git(
        dir,
        &[
            "rev-parse",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
            "--show-prefix",
        ],
        LOCAL_BOUND,
    )
    .ok()?;
    let mut lines = answer.split('\n');
    let root = PathBuf::from(lines.next()?);
    let git_dir = dir.join(lines.next()?);
    let common_dir = dir.join(lines.next()?);
    let prefix = lines.next().unwrap_or_default().to_string();
    if !same_path(&git_dir, &common_dir) || root.parent().is_none() {
        return None;
    }
    git(
        &root,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        LOCAL_BOUND,
    )
    .ok()?;
    Some(Repo {
        root,
        prefix,
        dir: dir.to_path_buf(),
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
        })
    }

    pub fn worktree_dir(&self) -> &Path {
        &self.worktree_dir
    }

    /// Whether one of the folders live teams run in is this worktree or inside
    /// it.
    pub fn is_taken(&self, live_team_dirs: &[String]) -> bool {
        let Ok(worktree) = std::fs::canonicalize(&self.worktree_dir) else {
            return false;
        };
        live_team_dirs
            .iter()
            .any(|dir| std::fs::canonicalize(dir).is_ok_and(|dir| dir.starts_with(&worktree)))
    }
}

/// A worktree [`prepare`] created, which [`Created::remove`] takes back when no
/// team was started in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    root: PathBuf,
    worktree_dir: PathBuf,
    branch: String,
    sha: String,
}

impl Created {
    /// Remove the worktree and its branch, unless either holds work: `git
    /// worktree remove` refuses a changed tree, and the branch is deleted only
    /// while it still points where it was cut.
    pub fn remove(&self) {
        let dir = self.worktree_dir.to_string_lossy();
        let branch_ref = format!("refs/heads/{}", self.branch);
        let unmoved = git(
            &self.root,
            &["rev-parse", "--verify", &branch_ref],
            LOCAL_BOUND,
        )
        .is_ok_and(|tip| tip.trim() == self.sha);
        if !unmoved {
            return;
        }
        let removed = git(&self.root, &["worktree", "remove", &dir], LOCAL_BOUND)
            .and_then(|_| git(&self.root, &["branch", "-D", &self.branch], LOCAL_BOUND));
        if let Err(error) = removed {
            tracing::warn!(%error, "team worktree: a worktree no team was started in was left");
        }
    }
}

/// A worktree ready for its team.
#[derive(Debug, Clone)]
pub struct Prepared {
    /// The folder the team works in.
    pub team_dir: PathBuf,
    /// The picked team, as the worktree's own config file loads it.
    pub config: OrchestrationConfig,
    /// `None` when the worktree was already there.
    pub created: Option<Created>,
    /// What the user is told beside the start.
    pub note: Option<String>,
}

/// [`prepare`] on a thread of its own.
pub struct Job {
    answer: Receiver<Result<Prepared, String>>,
}

impl Job {
    pub fn spawn(target: Target) -> Self {
        let (send, answer) = channel();
        std::thread::spawn(move || {
            let _ = send.send(prepare(&target));
        });
        Self { answer }
    }

    /// `None` while it is still running.
    pub fn poll(&self) -> Option<Result<Prepared, String>> {
        match self.answer.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err("preparing the worktree stopped".to_string()))
            }
        }
    }
}

/// Create or reuse `target`'s worktree. Blocking. An `Err` is a sentence for
/// the user, and leaves nothing this call made behind.
pub fn prepare(target: &Target) -> Result<Prepared, String> {
    if std::fs::symlink_metadata(&target.worktree_dir).is_ok() {
        return reuse(target);
    }
    let repo = &target.repo;
    let base = base(&repo.root)?;
    // Before anything is created: the worktree must run the team that was
    // picked, and its file is the base commit's.
    let file = format!("{}:{}{CONFIG_FILE}", base.sha, repo.prefix);
    let contents = git(&repo.root, &["show", &file], LOCAL_BOUND).map_err(|_| {
        format!(
            "{} has no {CONFIG_FILE}; commit and push it, then try again",
            base.name
        )
    })?;
    let team_dir = repo.inside(&target.worktree_dir);
    let config = same_team(target, &contents, &team_dir, &base.name)?;

    let mut branch = format!("agent/team-{}", target.slug);
    let mut left_alone = None;
    for attempt in 2..=BRANCH_TRIES + 1 {
        match add_worktree(target, &branch, &base.sha)? {
            WorktreeCreation::Created => {
                let note = [
                    base.note,
                    left_alone.map(|old: String| {
                        format!("Branch {old} was already there and is left as it is.")
                    }),
                    Some(format!("Worktree on the new branch {branch}.")),
                ];
                return Ok(Prepared {
                    team_dir,
                    config,
                    created: Some(Created {
                        root: repo.root.clone(),
                        worktree_dir: target.worktree_dir.clone(),
                        branch,
                        sha: base.sha,
                    }),
                    note: Some(note.into_iter().flatten().collect::<Vec<_>>().join(" ")),
                });
            }
            WorktreeCreation::AlreadyClaimed => return reuse(target),
            WorktreeCreation::BranchExists => {
                left_alone.get_or_insert_with(|| branch.clone());
                branch = format!("agent/team-{}-{attempt}", target.slug);
            }
        }
    }
    Err(format!(
        "every branch name for '{}' is taken; choose another name",
        target.slug
    ))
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
/// worktree of this repository and runs the picked team.
fn reuse(target: &Target) -> Result<Prepared, String> {
    let dir = &target.worktree_dir;
    let shown = dir.to_string_lossy().into_owned();
    if !is_linked_worktree_of(dir, &target.repo.root) {
        return Err(format!(
            "{shown} already exists and is not a worktree of this repository; choose another name"
        ));
    }
    let team_dir = target.repo.inside(dir);
    let contents = std::fs::read_to_string(team_dir.join(CONFIG_FILE))
        .map_err(|_| format!("the worktree {shown} has no {CONFIG_FILE}; choose another name"))?;
    let config = same_team(
        target,
        &contents,
        &team_dir,
        &format!("the worktree {shown}"),
    )?;
    Ok(Prepared {
        team_dir,
        config,
        created: None,
        note: Some(format!("Reused the worktree {shown}.")),
    })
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
                "the '{}' team in {place} differs from the one picked here; bring the two to the \
                 same text, then try again",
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
    /// `origin/main`, or `local main`.
    name: String,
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
        .inspect_err(|error| tracing::warn!(%error, "team worktree: git fetch origin failed"))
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
        return Ok(Base {
            sha,
            name: format!("origin/{name}"),
            note: None,
        });
    }

    let why = match (has_origin, fetched) {
        (false, _) => "There is no origin",
        (true, false) => "origin could not be fetched",
        (true, true) => "origin names no default branch",
    };
    let local = default.and_then(|name| {
        resolve(&format!("refs/heads/{name}")).map(|sha| (sha, format!("local {name}")))
    });
    let (sha, name) = local
        .or_else(|| resolve("HEAD").map(|sha| (sha, "the checked-out commit".to_string())))
        .ok_or_else(|| "the repository has no commit to start from".to_string())?;
    Ok(Base {
        note: Some(format!("{why}: cut from {name}.")),
        sha,
        name,
    })
}

fn same_path(a: &Path, b: &Path) -> bool {
    matches!(
        (std::fs::canonicalize(a), std::fs::canonicalize(b)),
        (Ok(a), Ok(b)) if a == b
    )
}

/// `git -C <dir> <args>` under `bound`: its stdout, or why it failed. It never
/// asks for a password: no terminal prompt, no askpass window, and ssh in batch
/// mode. Blocks, on a thread of its own so that a caller may be inside a
/// runtime.
fn git(dir: &Path, args: &[&str], bound: Duration) -> Result<String, String> {
    let dir = dir.to_string_lossy();
    let mut full = vec!["-C", &dir];
    full.extend_from_slice(args);
    let mut command = crate::git_env::git_async();
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GCM_INTERACTIVE", "never");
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
}
