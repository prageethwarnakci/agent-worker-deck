//! The worktree a team opened from the TUI's start screen works in (issue 114).
//!
//! Fast tier: these drive `dot_agent_deck::team_worktree` against real git
//! repositories that live in a tempdir of their own, with no PTY, daemon or
//! agent. What the start screen does with it is `e2e_team_worktree.rs`.

#![cfg(unix)]

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use dot_agent_deck::project_config::{OrchestrationConfig, load_project_config};
use dot_agent_deck::team_worktree::{
    Prepared, Target, TeamName, detect, picked_in, prepare, prepare_with,
};
use spec::spec;

// Issue #322: every fixture is a real repository and its worktrees, which must
// not land on the RAM-backed `/tmp` (as in `worktree_reclaim.rs`).
#[path = "../src/test_temp.rs"]
mod test_temp;

const CONFIG: &str = ".dot-agent-deck.toml";
const TEAM: &str = "[[orchestrations]]\nname = \"team\"\n\n\
                    [[orchestrations.roles]]\nname = \"lead\"\ncommand = \"cat\"\nstart = true\n\n\
                    [[orchestrations.roles]]\nname = \"coder\"\ncommand = \"cat\"\n";

/// A sandbox holding a repository `proj` with one commit on its default branch.
struct Fixture {
    _scratch: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    fn new(default_branch: &str) -> Self {
        let scratch = test_temp::tempdir().expect("scratch tempdir");
        let root = std::fs::canonicalize(scratch.path()).expect("canonicalize scratch");
        let repo = root.join("proj");
        std::fs::create_dir_all(&repo).expect("create repo dir");
        let fixture = Self {
            _scratch: scratch,
            root,
            repo,
        };
        let initial = format!("init.defaultBranch={default_branch}");
        fixture.git(&fixture.repo, &["-c", &initial, "init", "-q"]);
        fixture.write(CONFIG, TEAM);
        fixture.commit(&fixture.repo, "init");
        fixture
    }

    fn command(&self, dir: &Path) -> Command {
        // Same standing as `common::fixture_git`: the single bare constructor
        // this file's every other `git` goes through.
        let mut cmd = Command::new("git"); // linkage-check:allow-bare-git
        cmd.current_dir(dir);
        for var in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
            "GIT_DISCOVERY_ACROSS_FILESYSTEM",
        ] {
            cmd.env_remove(var);
        }
        let absent = self.root.join("no-such-gitconfig");
        cmd.env("GIT_CONFIG_GLOBAL", &absent)
            .env("GIT_CONFIG_SYSTEM", &absent)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", &self.root)
            .env("XDG_CONFIG_HOME", &self.root)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@t.t")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@t.t")
            .env("GIT_CEILING_DIRECTORIES", &self.root);
        cmd
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.command(dir).args(args).output().expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.repo.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create dir");
        std::fs::write(path, contents).expect("write file");
    }

    /// Commit everything in `dir` and answer the new commit.
    fn commit(&self, dir: &Path, message: &str) -> String {
        self.git(dir, &["add", "-A"]);
        self.git(dir, &["commit", "-q", "--allow-empty", "-m", message]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    /// Stop tracking the team file, leaving it in the picked folder.
    fn untrack_config(&self) {
        self.git(&self.repo, &["rm", "-q", "--cached", CONFIG]);
        self.git(&self.repo, &["commit", "-qm", "untrack"]);
    }

    /// Give `proj` a bare `origin` whose default branch is `default_branch`.
    fn add_origin(&self, default_branch: &str) -> PathBuf {
        let origin = self.root.join("origin.git");
        std::fs::create_dir_all(&origin).expect("create origin dir");
        let initial = format!("init.defaultBranch={default_branch}");
        self.git(&origin, &["-c", &initial, "init", "-q", "--bare"]);
        let url = origin.to_string_lossy().into_owned();
        self.git(&self.repo, &["remote", "add", "origin", &url]);
        self.git(&self.repo, &["push", "-q", "origin", default_branch]);
        origin
    }

    fn team_in(&self, dir: &Path) -> OrchestrationConfig {
        load_project_config(dir)
            .expect("load the project config")
            .expect("a project config")
            .orchestrations
            .remove(0)
    }

    /// The team in `proj`, after its second role is set to run `command`.
    fn edit_team(&self, command: &str) -> OrchestrationConfig {
        self.write(CONFIG, &team_running(command));
        self.team_in(&self.repo)
    }

    fn target(&self, name: &str) -> Target {
        let team = self.team_in(&self.repo);
        Target::new(&self.repo, name, &team).expect("a repository with a commit")
    }

    /// The folder a team named `name` works in, beside `proj`.
    fn beside(&self, name: &str) -> PathBuf {
        self.root.join(format!("proj-{name}"))
    }
}

fn team_running(command: &str) -> String {
    TEAM.replace(
        "name = \"coder\"\ncommand = \"cat\"",
        &format!("name = \"coder\"\ncommand = \"{command}\""),
    )
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn note_of(prepared: &Prepared) -> &str {
    prepared.note.as_deref().unwrap_or_default()
}

fn saved_file(worktree: &Path, number: u32) -> PathBuf {
    dot_agent_deck::worktree_owner::git_dir_of(worktree)
        .expect("the worktree has a git folder")
        .join(format!("saved-team-file-{number}.toml"))
}

/// Scenario: `origin`'s default branch is `trunk` and has a commit the local repository has not fetched, and the local checkout stands on another branch with its own commit. Preparing a team's worktree creates `../proj-one` on the new branch `agent/team-one` at origin's newest commit, marks it as the deck's and leaves the checkout where it was.
#[spec("worktree/team/001")]
#[test]
fn team_001_a_new_worktree_is_cut_from_the_latest_default_branch_of_origin() {
    let fx = Fixture::new("trunk");
    let origin = fx.add_origin("trunk");
    let other = fx.root.join("other");
    let url = origin.to_string_lossy().into_owned();
    fx.git(&fx.root, &["clone", "-q", &url, "other"]);
    let newest = fx.commit(&other, "newer on origin");
    fx.git(&other, &["push", "-q", "origin", "trunk"]);
    fx.git(&fx.repo, &["checkout", "-q", "-b", "side"]);
    let side = fx.commit(&fx.repo, "only here");

    let target = fx.target("one");
    assert_eq!(target.worktree_dir(), fx.beside("one"));
    let prepared = prepare(&target).expect("create the worktree");

    let worktree = fx.beside("one");
    assert_eq!(prepared.team_dir, worktree);
    assert_eq!(fx.git(&worktree, &["rev-parse", "HEAD"]), newest);
    assert_eq!(
        fx.git(&worktree, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "agent/team-one"
    );
    assert!(dot_agent_deck::worktree_owner::is_marked(&worktree));
    assert_eq!(
        note_of(&prepared),
        "Worktree on the new branch agent/team-one."
    );
    assert_eq!(fx.git(&fx.repo, &["rev-parse", "HEAD"]), side);
}

/// Scenario: With no `origin`, and then with an `origin` that cannot be reached, a team's worktree is cut from the local default branch and the note says which. A branch left behind under the wanted name is not moved (the new one takes `-2`), and a team picked in a subfolder works in that subfolder of the worktree.
#[spec("worktree/team/002")]
#[test]
fn team_002_without_origin_the_local_default_branch_is_used_and_said() {
    let fx = Fixture::new("main");
    fx.write(&format!("sub/{CONFIG}"), TEAM);
    let main = fx.commit(&fx.repo, "a subfolder team");
    fx.git(&fx.repo, &["branch", "agent/team-one"]);
    fx.git(&fx.repo, &["checkout", "-q", "-b", "side"]);
    let side = fx.commit(&fx.repo, "only here");

    let sub = fx.repo.join("sub");
    let team = fx.team_in(&sub);
    let target = Target::new(&sub, "one", &team).expect("a repository");
    let prepared = prepare(&target).expect("create the worktree");
    assert_eq!(prepared.team_dir, fx.beside("one").join("sub"));
    assert_eq!(fx.git(&prepared.team_dir, &["rev-parse", "HEAD"]), main);
    assert_eq!(
        fx.git(&prepared.team_dir, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "agent/team-one-2"
    );
    assert_eq!(fx.git(&fx.repo, &["rev-parse", "agent/team-one"]), main);
    let note = note_of(&prepared);
    for want in [
        "There is no origin: cut from local main.",
        "Branch agent/team-one was already there and is left as it is.",
    ] {
        assert!(note.contains(want), "missing {want:?} in {note:?}");
    }
    assert_ne!(main, side);

    let gone = fx.root.join("no-such-origin.git");
    let url = gone.to_string_lossy().into_owned();
    fx.git(&fx.repo, &["remote", "add", "origin", &url]);
    let offline = prepare(&fx.target("two")).expect("create the worktree offline");
    assert_eq!(fx.git(&offline.team_dir, &["rev-parse", "HEAD"]), main);
    let note = note_of(&offline);
    assert!(
        note.contains("origin could not be fetched: cut from local main."),
        "{note:?}"
    );
}

/// Scenario: Prepare a team's worktree, commit in it and leave an uncommitted file, then move `main` on. Preparing the same name again reuses the folder exactly as it is and offers nothing to remove.
#[spec("worktree/team/003")]
#[test]
fn team_003_a_worktree_already_there_is_reused_as_it_is() {
    let fx = Fixture::new("main");
    let first = prepare(&fx.target("one")).expect("create");
    let worktree = first.team_dir;
    let work = fx.commit(&worktree, "the team's work");
    std::fs::write(worktree.join("unsaved.txt"), "half done").expect("write");
    fx.commit(&fx.repo, "main moves on");

    let again = prepare(&fx.target("one")).expect("reuse");
    assert_eq!(again.team_dir, worktree);
    assert_eq!(again.created, None);
    assert_eq!(fx.git(&worktree, &["rev-parse", "HEAD"]), work);
    assert_eq!(read(&worktree.join("unsaved.txt")), "half done");
    assert_eq!(
        note_of(&again),
        format!("Reused the worktree {}.", worktree.display())
    );
    assert_eq!(again.left_changed, None);
}

/// Scenario: Put at the worktree's path, in turn, a plain directory, a file, another clone of the repository and another repository's linked worktree. Each is refused with nothing changed. A live team inside a team's worktree marks it taken, and one in the main checkout or in a folder that only shares the prefix does not.
#[spec("worktree/team/004")]
#[test]
fn team_004_something_else_at_the_path_and_a_second_team_are_refused() {
    let fx = Fixture::new("main");
    std::fs::create_dir_all(fx.beside("plain")).expect("create");
    std::fs::write(fx.beside("plain").join("mine.txt"), "mine").expect("write");
    std::fs::write(fx.beside("file"), "a file").expect("write");
    let url = fx.repo.to_string_lossy().into_owned();
    fx.git(&fx.root, &["clone", "-q", &url, "proj-clone"]);
    let stranger = Fixture::new("main");
    let foreign = fx.beside("foreign").to_string_lossy().into_owned();
    stranger.git(&stranger.repo, &["worktree", "add", "-q", &foreign]);

    for name in ["plain", "file", "clone", "foreign"] {
        let why = prepare(&fx.target(name)).expect_err(name);
        assert!(
            why.contains("already exists and is not a worktree of this repository")
                && why.contains("choose another name"),
            "{name}: {why}"
        );
    }
    assert_eq!(read(&fx.beside("plain").join("mine.txt")), "mine");
    assert_eq!(read(&fx.beside("file")), "a file");
    assert_eq!(fx.git(&fx.repo, &["branch", "--list", "agent/*"]), "");

    prepare(&fx.target("one")).expect("create");
    std::fs::create_dir_all(fx.beside("one").join("sub")).expect("create");
    std::fs::create_dir_all(fx.beside("one2")).expect("create");
    let target = fx.target("one");
    let live = |dir: PathBuf| vec![dir.to_string_lossy().into_owned()];
    assert!(target.is_taken(&live(fx.beside("one"))));
    assert!(target.is_taken(&live(fx.beside("one").join("sub"))));
    assert!(!target.is_taken(&live(fx.beside("one2"))));
    assert!(!target.is_taken(&live(fx.repo.clone())));
}

/// Scenario: Ask for a worktree from a folder outside git, from a linked worktree and from a repository with no commit. None gets one, while a subfolder of a main checkout does.
#[spec("worktree/team/005")]
#[test]
fn team_005_outside_git_in_a_linked_worktree_or_unborn_the_folder_is_used() {
    let fx = Fixture::new("main");
    let team = fx.team_in(&fx.repo);

    let plain = fx.root.join("plain");
    std::fs::create_dir_all(&plain).expect("create");
    let linked = fx.root.join("linked");
    let path = linked.to_string_lossy().into_owned();
    fx.git(&fx.repo, &["worktree", "add", "-q", &path]);
    let unborn = fx.root.join("unborn");
    std::fs::create_dir_all(&unborn).expect("create");
    fx.git(&unborn, &["init", "-q"]);

    for dir in [&plain, &linked, &unborn] {
        assert_eq!(detect(dir), None, "{}", dir.display());
        assert!(
            Target::new(dir, "one", &team).is_none(),
            "{}",
            dir.display()
        );
    }
    let sub = fx.repo.join("sub");
    std::fs::create_dir_all(&sub).expect("create");
    assert!(detect(&sub).is_some());
}

/// Scenario: The team file is not tracked, so a new worktree has none. It is copied in, listed in the repository's `info/exclude` so that neither checkout's `git status` shows it, and the note says it was copied. A worktree file that already declares the picked team is left alone.
#[spec("worktree/team/006")]
#[test]
fn team_006_a_missing_team_file_is_copied_and_excluded() {
    let fx = Fixture::new("main");
    fx.untrack_config();

    let prepared = prepare(&fx.target("one")).expect("create");
    let worktree = fx.beside("one");
    assert_eq!(read(&worktree.join(CONFIG)), TEAM);
    assert_eq!(fx.git(&worktree, &["status", "--porcelain"]), "");
    assert_eq!(fx.git(&fx.repo, &["status", "--porcelain"]), "");
    assert!(read(&fx.repo.join(".git/info/exclude")).contains(CONFIG));
    assert!(
        note_of(&prepared)
            .contains("Copied .dot-agent-deck.toml from the folder you picked into the worktree."),
        "{:?}",
        prepared.note
    );

    let mine = format!("{TEAM}# the team's own note\n");
    std::fs::write(worktree.join(CONFIG), &mine).expect("write");
    let again = prepare(&fx.target("one")).expect("reuse");
    assert_eq!(read(&worktree.join(CONFIG)), mine);
    assert_eq!(again.left_changed, None);
}

/// Scenario: The picked folder's tracked team file has an uncommitted change to the team, so the new worktree's differs. The picked text is copied over it and the note says git shows it as changed. On the next reuse with a further change, the replaced file is saved in the worktree's git folder and the note names it.
#[spec("worktree/team/007")]
#[test]
fn team_007_a_differing_tracked_file_is_replaced_and_the_old_one_saved() {
    let fx = Fixture::new("main");
    let team = fx.edit_team("first");
    let target = Target::new(&fx.repo, "one", &team).expect("a repository");
    let prepared = prepare(&target).expect("create");
    let worktree = fx.beside("one");
    assert_eq!(prepared.config.roles, team.roles);
    assert_eq!(read(&worktree.join(CONFIG)), team_running("first"));
    assert!(
        fx.git(&worktree, &["status", "--porcelain"])
            .contains(CONFIG)
    );
    let note = note_of(&prepared);
    assert!(note.contains("git shows it as changed"), "{note:?}");
    assert!(!saved_file(&worktree, 1).exists());

    let team = fx.edit_team("second");
    let target = Target::new(&fx.repo, "one", &team).expect("a repository");
    let again = prepare(&target).expect("reuse");
    assert_eq!(read(&worktree.join(CONFIG)), team_running("second"));
    let saved = saved_file(&worktree, 1);
    assert_eq!(read(&saved), team_running("first"));
    let left = again.left_changed.as_deref().unwrap_or_default();
    assert!(
        left.contains(&saved.to_string_lossy().into_owned()),
        "{left:?}"
    );
}

/// Scenario: The picked team file is a link to another file in the repository, and the worktree gets a regular file with its text. A worktree's own team file that is a link is saved as that link's target and replaced, and a subfolder that leaves the worktree by a link is refused with nothing written outside and no worktree left.
#[spec("worktree/team/008")]
#[test]
fn team_008_linked_team_files_are_copied_as_text_and_never_followed_outward() {
    let fx = Fixture::new("main");
    fx.untrack_config();
    std::fs::remove_file(fx.repo.join(CONFIG)).expect("remove");
    fx.write("deploy/team.toml", TEAM);
    fx.commit(&fx.repo, "the real file");
    symlink("deploy/team.toml", fx.repo.join(CONFIG)).expect("link");

    prepare(&fx.target("one")).expect("create");
    let there = fx.beside("one").join(CONFIG);
    assert!(!there.is_symlink());
    assert_eq!(read(&there), TEAM);

    std::fs::remove_file(&there).expect("remove");
    symlink("no-such-file", &there).expect("link");
    prepare(&fx.target("one")).expect("reuse");
    assert!(!there.is_symlink());
    assert_eq!(read(&saved_file(&fx.beside("one"), 1)), "no-such-file");

    // `sub` is committed as a link out of the repository, and is a real folder
    // with a team file only in the picked checkout.
    let outside = fx.root.join("outside");
    std::fs::create_dir_all(&outside).expect("create");
    symlink(&outside, fx.repo.join("sub")).expect("link");
    fx.commit(&fx.repo, "sub leads out");
    std::fs::remove_file(fx.repo.join("sub")).expect("unlink");
    fx.write(&format!("sub/{CONFIG}"), TEAM);
    let sub = fx.repo.join("sub");
    let target = Target::new(&sub, "two", &fx.team_in(&sub)).expect("a repository");
    let why = prepare(&target).expect_err("refused");
    assert!(why.contains("is a link that leaves it"), "{why}");
    assert_eq!(
        std::fs::read_dir(&outside).expect("read").count(),
        0,
        "nothing may be written outside the worktree"
    );
    assert!(!fx.beside("two").exists());
}

/// Scenario: Take back a worktree no team was started in: an untouched one goes, with its branch. One holding a new file, and one whose branch has a commit, are both kept.
#[spec("worktree/team/009")]
#[test]
fn team_009_an_unused_worktree_is_removed_only_while_it_holds_no_work() {
    let fx = Fixture::new("main");
    let clean = prepare(&fx.target("clean")).expect("create");
    let dirty = prepare(&fx.target("dirty")).expect("create");
    let moved = prepare(&fx.target("moved")).expect("create");
    std::fs::write(dirty.team_dir.join("work.txt"), "work").expect("write");
    fx.commit(&moved.team_dir, "work");

    for prepared in [&clean, &dirty, &moved] {
        prepared.created.as_ref().expect("created").remove();
    }
    assert!(!clean.team_dir.exists());
    assert_eq!(
        fx.git(&fx.repo, &["branch", "--list", "agent/team-clean"]),
        ""
    );
    assert_eq!(read(&dirty.team_dir.join("work.txt")), "work");
    assert!(moved.team_dir.exists());
    assert!(
        !fx.git(&fx.repo, &["branch", "--list", "agent/team-moved"])
            .is_empty()
    );
}

/// Scenario: Ask to take back a worktree no team was started in while an agent works in it or in a folder inside it, and when the agents' folders are not known: both times it is kept and the reason is answered. With agents only elsewhere it is removed.
#[spec("worktree/team/012")]
#[test]
fn team_012_a_worktree_an_agent_works_in_is_kept() {
    let fx = Fixture::new("main");
    let prepared = prepare(&fx.target("one")).expect("create");
    let created = prepared.created.as_ref().expect("created");
    let dir = prepared.team_dir.clone();
    std::fs::create_dir(dir.join("sub")).expect("create");
    let text = |path: &Path| path.to_string_lossy().into_owned();

    for inside in [text(&dir), text(&dir.join("sub"))] {
        let kept = created.remove_unless_used(Some(&[inside]));
        assert!(
            kept.as_deref()
                .is_some_and(|why| why.contains("an agent works in it")),
            "{kept:?}"
        );
        assert!(dir.exists());
    }
    let kept = created.remove_unless_used(None);
    assert!(
        kept.as_deref()
            .is_some_and(|why| why.contains("it is not known")),
        "{kept:?}"
    );
    assert!(dir.exists());

    assert_eq!(created.remove_unless_used(Some(&[text(&fx.repo)])), None);
    assert!(!dir.exists());
}

/// Scenario: In a repository set up as a partial clone whose checked-out commit is missing, with an ssh command in its git configuration that leaves a mark, ask which repository a folder's team would get a worktree of: it is answered and the command never runs. Asking git to open that commit does run it.
#[spec("worktree/team/019")]
#[test]
fn team_019_asking_for_the_repository_fetches_nothing() {
    use std::os::unix::fs::PermissionsExt as _;
    let fx = Fixture::new("main");
    let marker = fx.root.join("ssh-ran");
    let script = fx.root.join("ssh.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
    )
    .expect("write script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make executable");
    let head = fx.git(&fx.repo, &["rev-parse", "HEAD"]);
    let head = head.trim();
    for (key, value) in [
        ("core.repositoryformatversion", "1"),
        ("extensions.partialClone", "origin"),
        ("remote.origin.url", "ssh://example.invalid/proj"),
        ("remote.origin.promisor", "true"),
        ("core.sshCommand", script.to_str().expect("utf-8")),
    ] {
        fx.git(&fx.repo, &["config", key, value]);
    }
    let (folder, object) = head.split_at(2);
    std::fs::remove_file(fx.repo.join(".git/objects").join(folder).join(object))
        .expect("remove the commit");

    assert!(detect(&fx.repo).is_some());
    assert!(!marker.exists(), "nothing the configuration names ran");

    // The set-up is armed: a question that opens the commit runs the script.
    let _ = fx
        .command(&fx.repo)
        .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .output()
        .expect("run git");
    assert!(marker.exists());
}

/// Scenario: Prepare a worktree for a team that neither the repository nor the picked folder declares as picked, so it is refused after the worktree is made: while an agent works in it, or when that is not known, the worktree stays and the refusal says why. With no agent in it, it is removed.
#[spec("worktree/team/020")]
#[test]
fn team_020_a_refused_team_file_keeps_a_worktree_an_agent_works_in() {
    let fx = Fixture::new("main");
    let refused = |name: &str, dirs: &dyn Fn(&Path) -> Option<Vec<String>>| {
        let mut team = load_project_config(&fx.repo)
            .expect("load")
            .expect("config")
            .orchestrations
            .remove(0);
        team.roles[1].command = "other".to_string();
        let target = Target::new(&fx.repo, name, &team).expect("a repository");
        let worktree = target.worktree_dir().to_path_buf();
        let why = prepare_with(&target, || dirs(&worktree)).expect_err("refused");
        assert!(why.contains("differs"), "{why}");
        (why, worktree)
    };

    let (why, worktree) = refused("used", &|dir| {
        Some(vec![dir.to_string_lossy().into_owned()])
    });
    assert!(why.contains("an agent works in it"), "{why}");
    assert!(worktree.exists());

    let (why, worktree) = refused("unknown", &|_| None);
    assert!(why.contains("it is not known"), "{why}");
    assert!(worktree.exists());

    let (why, worktree) = refused("unused", &|_| Some(Vec::new()));
    assert!(!why.contains("was left"), "{why}");
    assert!(!worktree.exists());
}

/// Scenario: Take back a worktree that holds work, once one with a new file and once one whose copied team file was edited, with no agent in either. Each is kept, and the answer names the worktree and says it was left.
#[spec("worktree/team/022")]
#[test]
fn team_022_a_worktree_kept_for_its_work_is_said() {
    let fx = Fixture::new("main");
    let kept = |name: &str, prepared: &Prepared| {
        let answer = prepared
            .created
            .as_ref()
            .expect("created")
            .remove_unless_used(Some(&[]));
        assert!(prepared.team_dir.exists(), "{name}: the worktree is kept");
        let dir = prepared.team_dir.to_string_lossy().into_owned();
        assert!(
            answer
                .as_deref()
                .is_some_and(|why| why.contains(&dir) && why.contains("left")),
            "{name}: the user must be told the worktree was left, got {answer:?}"
        );
    };

    let dirty = prepare(&fx.target("dirty")).expect("create");
    std::fs::write(dirty.team_dir.join("work.txt"), "work").expect("write");
    kept("a new file", &dirty);

    fx.untrack_config();
    let edited = prepare(&fx.target("edited")).expect("create");
    std::fs::write(edited.team_dir.join(CONFIG), "# mine\n").expect("edit the copy");
    kept("an edited copy", &edited);
}

/// Scenario: `origin` was fetched once and is now unreachable, and the repository has no local default branch and stands on a feature branch with its own commit. The team's worktree is cut from the last fetched default branch of `origin`, not from the feature branch.
#[spec("worktree/team/024")]
#[test]
fn team_024_offline_without_a_local_default_branch_the_fetched_one_is_used() {
    let fx = Fixture::new("main");
    fx.add_origin("main");
    fx.git(&fx.repo, &["fetch", "-q", "origin"]);
    let fetched = fx.git(&fx.repo, &["rev-parse", "refs/remotes/origin/main"]);
    fx.git(&fx.repo, &["checkout", "-q", "-b", "feature"]);
    let feature = fx.commit(&fx.repo, "feature work");
    fx.git(&fx.repo, &["branch", "-q", "-D", "main"]);
    let gone = fx.root.join("gone.git").to_string_lossy().into_owned();
    fx.git(&fx.repo, &["remote", "set-url", "origin", &gone]);

    let prepared = prepare(&fx.target("one")).expect("create");
    let head = fx.git(&prepared.team_dir, &["rev-parse", "HEAD"]);
    assert_ne!(fetched, feature, "precondition: the two commits differ");
    assert_eq!(
        head, fetched,
        "the worktree must start at the fetched default branch of origin; note: {:?}",
        prepared.note
    );
}

/// Scenario: The repository's `info/exclude` is a link to a file outside it, and the team file is untracked. Preparing a worktree copies the team file and leaves the linked file as it was.
#[spec("worktree/team/027")]
#[test]
fn team_027_a_linked_exclude_file_is_not_written_through() {
    let fx = Fixture::new("main");
    fx.untrack_config();
    let outside = fx.root.join("outside-exclude");
    std::fs::write(&outside, "# mine\n").expect("write");
    let exclude = fx.repo.join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().expect("parent")).expect("create");
    let _ = std::fs::remove_file(&exclude);
    symlink(&outside, &exclude).expect("link");

    let prepared = prepare(&fx.target("one")).expect("create");
    assert_eq!(read(&prepared.team_dir.join(CONFIG)), TEAM);
    assert_eq!(
        read(&outside),
        "# mine\n",
        "nothing may be written through the link"
    );
}

#[derive(Clone, Default)]
struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log lock").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Scenario: `origin` answers a fetch with an error that holds a line of its own making, a terminal control sequence and half a megabyte of text. The log records that the fetch failed without any of it starting a log line, without the control character and at a bounded length.
#[spec("worktree/team/028")]
#[test]
fn team_028_a_remote_cannot_forge_or_flood_the_log() {
    use std::os::unix::fs::PermissionsExt as _;
    let fx = Fixture::new("main");
    fx.add_origin("main");
    let script = fx.root.join("upload-pack.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf 'refused\\nFORGED-LOG-LINE \\033[31m\\n' >&2\n\
         head -c 524288 /dev/zero | tr '\\0' x >&2\nexit 1\n",
    )
    .expect("write script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make executable");
    fx.git(
        &fx.repo,
        &[
            "config",
            "remote.origin.uploadpack",
            script.to_str().expect("utf-8"),
        ],
    );

    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let target = fx.target("one");
    tracing::subscriber::with_default(subscriber, || prepare(&target)).expect("create");

    let log = String::from_utf8_lossy(&captured.0.lock().expect("log lock")).into_owned();
    let start: String = log.chars().take(400).collect();
    assert!(
        log.contains("git fetch origin failed") && log.contains("FORGED-LOG-LINE"),
        "precondition: the remote's text reached the log: {start:?}"
    );
    assert!(
        !log.lines()
            .any(|line| line.trim_start().starts_with("FORGED-LOG-LINE")),
        "the remote's text must not start a log line: {start:?}"
    );
    assert!(!log.contains('\u{1b}'), "no control character: {start:?}");
    assert!(log.len() < 64 * 1024, "the log holds {} bytes", log.len());
}

/// Scenario: The untracked team file is readable by its owner alone. The copy in a new worktree stays so, and so does the saved old file when a later reuse replaces it; the record of the copy does not hold its text.
#[spec("worktree/team/029")]
#[test]
fn team_029_a_private_team_file_stays_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let fx = Fixture::new("main");
    fx.untrack_config();
    std::fs::set_permissions(fx.repo.join(CONFIG), std::fs::Permissions::from_mode(0o600))
        .expect("chmod");
    let others = |path: &Path| {
        std::fs::metadata(path)
            .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()))
            .permissions()
            .mode()
            & 0o077
    };

    let prepared = prepare(&fx.target("one")).expect("create");
    let copy = prepared.team_dir.join(CONFIG);
    assert_eq!(others(&copy), 0, "the copy is readable by others");
    let git_dir = fx.git(&prepared.team_dir, &["rev-parse", "--absolute-git-dir"]);
    let record = read(&Path::new(&git_dir).join("team-copied-files.json"));
    assert!(
        record.contains(CONFIG) && !record.contains("[[orchestrations"),
        "the record must name the file and not hold its text: {record}"
    );

    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    let team = fx.edit_team("second");
    let target = Target::new(&fx.repo, "one", &team).expect("a repository");
    prepare(&target).expect("reuse");
    let saved = saved_file(&fx.beside("one"), 1);
    assert_eq!(others(&saved), 0, "the saved file is readable by others");
    assert_eq!(others(&copy), 0, "the new copy is readable by others");
}

/// Scenario: The worktree already holds a file with the name the copy is first written under. Replacing the team file leaves that file as it was.
#[spec("worktree/team/030")]
#[test]
fn team_030_a_file_already_there_is_not_deleted_by_the_copy() {
    let fx = Fixture::new("main");
    fx.untrack_config();
    prepare(&fx.target("one")).expect("create");
    let mine = fx
        .beside("one")
        .join(format!("{CONFIG}.{}.new", std::process::id()));
    std::fs::write(&mine, "mine").expect("write");

    let team = fx.edit_team("second");
    let target = Target::new(&fx.repo, "one", &team).expect("a repository");
    let _ = prepare(&target);
    assert_eq!(std::fs::read_to_string(&mine).ok().as_deref(), Some("mine"));
}

/// Scenario: A folder that is no worktree carries a `.git` file pointing at a git folder of its own, with a note naming another repository as the folder its team was picked in. The note is not believed.
#[spec("worktree/team/031")]
#[test]
fn team_031_a_note_outside_the_picked_repository_is_not_believed() {
    let fx = Fixture::new("main");
    let forged = fx.root.join("forged");
    let git_dir = forged.join("fake");
    std::fs::create_dir_all(&git_dir).expect("create");
    std::fs::write(
        forged.join(".git"),
        format!("gitdir: {}\n", git_dir.display()),
    )
    .expect("write .git");
    std::fs::write(
        git_dir.join("gitdir"),
        format!("{}\n", forged.join(".git").display()),
    )
    .expect("write the back link");
    let named = |dir: &Path| {
        serde_json::json!({
            "dir": dir.to_str().expect("utf-8"),
            "config": "team",
            "title": "One",
        })
    };
    std::fs::write(
        git_dir.join("team-picked-in.json"),
        serde_json::json!({ "worktree": named(&forged), "picked": named(&fx.repo) }).to_string(),
    )
    .expect("write the note");

    let team = TeamName {
        dir: forged.clone(),
        config: "team".to_string(),
        title: "One".to_string(),
    };
    assert_eq!(picked_in(&team), None);
}

/// Scenario: A repository holds a submodule with a team file, and an old-style one with its own `.git` folder listed in `.gitmodules`. Asking for a worktree from either, or from a folder inside, gets none, even after the first is dropped from `.gitmodules`; the superproject still gets one.
#[spec("worktree/team/034")]
#[test]
fn team_034_a_submodule_folder_is_used_as_it_is() {
    let fx = Fixture::new("main");
    let library = Fixture::new("main");
    let url = library.repo.to_string_lossy().into_owned();
    fx.git(
        &fx.repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &url,
            "mod",
        ],
    );
    fx.commit(&fx.repo, "add the submodule");
    let submodule = fx.repo.join("mod");
    std::fs::create_dir_all(submodule.join("inner")).expect("create");
    assert!(
        submodule.join(".git").is_file(),
        "precondition: a submodule"
    );

    let team = fx.team_in(&submodule);
    for dir in [submodule.clone(), submodule.join("inner")] {
        assert_eq!(
            detect(&dir),
            None,
            "a submodule folder gets no worktree: {}",
            dir.display()
        );
        assert!(Target::new(&dir, "one", &team).is_none());
    }
    assert!(detect(&fx.repo).is_some());

    let old_style = fx.repo.join("vendor/old");
    std::fs::create_dir_all(old_style.join("inner")).expect("create");
    fx.git(&old_style, &["init", "-q"]);
    fx.commit(&old_style, "init");
    assert!(
        detect(&old_style).is_some(),
        "precondition: nothing lists it yet"
    );
    fx.git(
        &fx.repo,
        &[
            "config",
            "--file",
            ".gitmodules",
            "submodule.old.path",
            "vendor/old",
        ],
    );
    for dir in [old_style.clone(), old_style.join("inner")] {
        assert_eq!(
            detect(&dir),
            None,
            "a listed submodule gets no worktree: {}",
            dir.display()
        );
    }

    std::fs::remove_file(fx.repo.join(".gitmodules")).expect("remove .gitmodules");
    assert_eq!(
        detect(&submodule),
        None,
        "its git folder is still the superproject's"
    );
}

/// A repository whose `origin/main`, fetched and then out of reach, is one
/// commit ahead of local `main`. Answers the fetched commit.
fn fetched_ahead_of_main(fx: &Fixture) -> String {
    let origin = fx.add_origin("main");
    let url = origin.to_string_lossy().into_owned();
    fx.git(&fx.root, &["clone", "-q", &url, "other"]);
    let other = fx.root.join("other");
    let newest = fx.commit(&other, "newer on origin");
    fx.git(&other, &["push", "-q", "origin", "main"]);
    fx.git(&fx.repo, &["fetch", "-q", "origin"]);
    let gone = fx.root.join("gone.git").to_string_lossy().into_owned();
    fx.git(&fx.repo, &["remote", "set-url", "origin", &gone]);
    newest
}

/// Scenario: `origin` was fetched and is now unreachable, and local `main` is behind the fetched `origin/main`. The worktree is cut from the fetched commit. After local `main` takes that commit in and adds its own, a second worktree is cut from local `main`.
#[spec("worktree/team/035")]
#[test]
fn team_035_offline_the_newest_main_on_the_machine_is_used() {
    let fx = Fixture::new("main");
    let fetched = fetched_ahead_of_main(&fx);
    assert_ne!(fx.git(&fx.repo, &["rev-parse", "main"]), fetched);

    let prepared = prepare(&fx.target("one")).expect("create");
    assert_eq!(
        fx.git(&prepared.team_dir, &["rev-parse", "HEAD"]),
        fetched,
        "local main is behind, so the fetched origin/main is the newest; note: {:?}",
        prepared.note
    );
    let note = note_of(&prepared);
    assert!(note.contains("origin/main"), "{note:?}");

    fx.git(&fx.repo, &["merge", "-q", "--ff-only", "origin/main"]);
    let local = fx.commit(&fx.repo, "only here");
    let prepared = prepare(&fx.target("two")).expect("create");
    assert_eq!(fx.git(&prepared.team_dir, &["rev-parse", "HEAD"]), local);
    let note = note_of(&prepared);
    assert!(note.contains("local main"), "{note:?}");
}

/// Scenario: `origin` is unreachable, and local `main` and the fetched `origin/main` have each moved on. Local `main` does not contain the fetched commit, so the worktree is cut from `origin/main`.
#[spec("worktree/team/036")]
#[test]
fn team_036_offline_a_diverged_local_main_gives_way_to_origin() {
    let fx = Fixture::new("main");
    let fetched = fetched_ahead_of_main(&fx);
    let local = fx.commit(&fx.repo, "only here");

    let prepared = prepare(&fx.target("one")).expect("create");
    let head = fx.git(&prepared.team_dir, &["rev-parse", "HEAD"]);
    assert_ne!(local, fetched, "precondition: the two commits differ");
    assert_eq!(head, fetched, "note: {:?}", prepared.note);
}

/// Scenario: A folder holds a repository of its own inside a partial clone with a sparse index, a missing folder object, and an ssh command and a credential helper (behind a bundle address and a proxy) that each leave a mark. With a `git` that ignores `GIT_NO_LAZY_FETCH`, as git before 2.45 does, asking for the folder's repository answers it and runs neither.
#[spec("worktree/team/043")]
#[test]
fn team_043_asking_runs_nothing_when_git_ignores_the_lazy_fetch_switch() {
    use std::os::unix::fs::PermissionsExt as _;
    let fx = Fixture::new("main");
    let script = |path: &Path, body: String| {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("write a script");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("make executable");
    };
    let marker = fx.root.join("ssh-ran");
    let ssh = fx.root.join("ssh.sh");
    script(&ssh, format!("touch '{}'\nexit 1", marker.display()));
    let helper_marker = fx.root.join("helper-ran");
    let helper = fx.root.join("helper.sh");
    script(
        &helper,
        format!("touch '{}'\nexit 1", helper_marker.display()),
    );
    let helper = format!("!{}", helper.display());

    fx.write("kept/file", "kept");
    fx.write("left/file", "left");
    fx.commit(&fx.repo, "two folders");
    fx.git(
        &fx.repo,
        &["sparse-checkout", "init", "--cone", "--sparse-index"],
    );
    fx.git(&fx.repo, &["sparse-checkout", "set", "kept"]);
    let tree = fx.git(&fx.repo, &["rev-parse", "HEAD:left"]);
    let (folder, object) = tree.split_at(2);
    std::fs::remove_file(fx.repo.join(".git/objects").join(folder).join(object))
        .expect("remove the folder object");
    for (key, value) in [
        ("core.repositoryformatversion", "1"),
        ("extensions.partialClone", "origin"),
        ("remote.origin.url", "ssh://example.invalid/proj"),
        ("remote.origin.promisor", "true"),
        ("core.sshCommand", ssh.to_str().expect("utf-8")),
        ("fetch.bundleURI", "http://127.0.0.1:9/bundle"),
        ("http.proxy", "http://user@127.0.0.1:9"),
        ("credential.helper", helper.as_str()),
    ] {
        fx.git(&fx.repo, &["config", key, value]);
    }
    let picked = fx.repo.join("picked");
    std::fs::create_dir_all(&picked).expect("create");
    fx.git(&picked, &["init", "-q"]);
    fx.git(&picked, &["commit", "-q", "--allow-empty", "-m", "init"]);

    let path = std::env::var_os("PATH").expect("PATH");
    let real = std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|git| git.is_file())
        .expect("git on PATH");
    let bin = fx.root.join("old-git");
    std::fs::create_dir_all(&bin).expect("create");
    script(
        &bin.join("git"),
        format!("unset GIT_NO_LAZY_FETCH\nexec '{}' \"$@\"", real.display()),
    );
    let shimmed = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path)))
        .expect("join PATH");
    // SAFETY: nextest runs each test in a process of its own, and the stand-in
    // passes every call on to the real git.
    unsafe {
        std::env::set_var("PATH", shimmed);
        // An exemption for 127.0.0.1 would bypass the proxy that asks for the
        // password.
        std::env::remove_var("no_proxy");
        std::env::remove_var("NO_PROXY");
    }

    assert!(
        detect(&picked).is_some(),
        "a repository of its own gets a worktree"
    );
    assert!(!marker.exists(), "nothing the configuration names may run");
    assert!(
        !helper_marker.exists(),
        "nothing the configuration names may run"
    );

    // The set-up is armed: the same question, unguarded, runs the command.
    let _ = fx
        .command(&picked)
        .args(["rev-parse", "--show-superproject-working-tree"])
        .output()
        .expect("run git");
    assert!(marker.exists());
    assert!(helper_marker.exists());
}
