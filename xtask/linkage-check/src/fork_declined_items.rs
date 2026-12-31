//! Rule `fork-declined-items` (issue #8): what this repository removed or turned
//! off must not come back with an upstream sync. A sync can re-add a file or a
//! workflow job as a clean, non-conflicting change that nobody reads, so a
//! local and CI gate has to notice it. `docs/develop/fork-sync-workflow.md`
//! lists what this repository changes; CLAUDE.md rule 32 names the jobs that
//! are turned off.
//!
//! What it checks:
//!
//! 1. `.mcp.json` is absent.
//! 2. Windows jobs stay off: a job whose id contains `windows`, or whose
//!    `runs-on` or `strategy` names Windows, carries the upstream-only gate. A
//!    `runs-on` that a file does not settle (an expression over `inputs`,
//!    `vars`, `needs`, `env`, `github`, `secrets` or `fromJSON`, or a matrix key
//!    whose matrix is an expression) counts as possibly Windows.
//! 3. Desktop app jobs and release bundles stay off: a job whose id starts with
//!    `desktop`, or which builds the bundle, carries the same gate. A build is
//!    seen through `tauri build`, `tauri bundle`, `bundle:app`, `tauri-action`
//!    and a `.sh` file named on a `run:` line, read relative to the step's
//!    `working-directory`, the job's default one or the repository root. A
//!    `cd` is not read: with neither directory named, a leading `../` is
//!    dropped, as if a `cd` into a subdirectory came before it. A script run
//!    by another script and a composite action are not followed.
//! 4. The other turned-off jobs keep their gate: `nix` and every job of the
//!    docs site, stale and main-red workflows carry the upstream-only gate, and
//!    `build-macos` stays off on pull requests.
//! 5. The release repository (`src/repo_identity.rs`) is this repository's own
//!    slug, so upstream's and any other slug are refused.
//! 6. Every workflow file is one already known here, so that a sync cannot add
//!    or rename one unseen. A new file is added to `KNOWN_WORKFLOWS` once it
//!    has been checked.
//!
//! 7. No workflow step publishes to a Homebrew tap: a step running
//!    `task homebrew-publish` carries the upstream-only gate (issue #24).
//!
//! **Only what files show.** A workflow can also be disabled in GitHub's
//! settings, which is how the release, release-publish, tag-release, agent
//! review and agentic maintenance workflows are off. No file records that, so
//! enabling one of them does not fail this check.
//!
//! Other upstream pointers (the bootstrap script, download URLs in scripts and
//! docs, the Taskfile's own Homebrew tasks) are not checked.

use std::path::{Component, Path, PathBuf};

use yaml_rust2::{Yaml, YamlLoader};

pub const NAME: &str = "fork-declined-items";

pub const SUMMARY: &str = "What this repository removed or turned off stays that way: no \
     `.mcp.json`, Windows, desktop app, docs site, stale, main-red and `nix` jobs gated off, \
     `build-macos` off on pull requests, a release repository that is this repository's own, no Homebrew tap publication, and no workflow \
     file this repository does not know. Workflows \
     disabled only in GitHub's settings are not visible to it.";

const OWN_SLUG: &str = "prageethwarnakci/agent-worker-deck";

/// The `if:` condition that turns a job off here.
const UPSTREAM_GATE: &str = "github.repository == 'vfarcic/dot-agent-deck'";

/// The condition that keeps `build-macos` off on pull requests.
const NOT_ON_PULL_REQUEST: &str = "github.event_name != 'pull_request'";

const WORKFLOW_DIR: &str = ".github/workflows";

/// The workflow files that have been checked here. A workflow is turned off in
/// GitHub's settings by its file, so a new or renamed one must not pass unseen.
const KNOWN_WORKFLOWS: &[&str] = &[
    "aarch64-crossbuild-check.yml",
    "agentics-maintenance.yml",
    "ci.yml",
    "docs-preview.yml",
    "docs-publish.yml",
    "docs.yml",
    "main-red-backstop.yml",
    "pr-review-batch.yml",
    "pr-review.lock.yml",
    "release-publish.yml",
    "release.yml",
    "rerun-unacquired.yml",
    "stale.yml",
    "tag-release.yml",
];

/// Workflows in which every job is turned off.
const OFF_WORKFLOWS: &[&str] = &[
    "docs.yml",
    "docs-preview.yml",
    "docs-publish.yml",
    "stale.yml",
    "main-red-backstop.yml",
];

/// Single turned-off jobs that no id or content pattern below recognises.
const OFF_JOBS: &[(&str, &str)] = &[("ci.yml", "nix")];

const POINTER: &str = "this repository removed or turned it off (CLAUDE.md rule 32, \
     docs/develop/fork-sync-workflow.md)";

/// Run the rule over the checkout at `root`. An empty vector is a pass. An
/// absent input is not a failure, so synthetic fixture repositories pass.
pub fn run(root: &Path) -> Vec<String> {
    let mut failures = Vec::new();
    check_mcp_json(root, &mut failures);
    check_workflows(root, &mut failures);
    check_release_repository(root, &mut failures);
    failures
}

fn check_mcp_json(root: &Path, failures: &mut Vec<String>) {
    // `symlink_metadata`, so a dangling link counts as well.
    if root.join(".mcp.json").symlink_metadata().is_ok() {
        failures.push(format!(".mcp.json exists: {POINTER}"));
    }
}

fn check_workflows(root: &Path, failures: &mut Vec<String>) {
    let dir = root.join(WORKFLOW_DIR);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            failures.push(format!("cannot read {WORKFLOW_DIR}: {e}"));
            return;
        }
    };
    let mut files: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    files.sort();
    for path in files {
        let Some(file) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !(file.ends_with(".yml") || file.ends_with(".yaml")) {
            continue;
        }
        if !KNOWN_WORKFLOWS.contains(&file) {
            failures.push(format!(
                "{WORKFLOW_DIR}/{file}: unknown workflow file; check whether it must be turned \
                 off here (CLAUDE.md rule 32), then add it to `KNOWN_WORKFLOWS` in \
                 xtask/linkage-check/src/fork_declined_items.rs"
            ));
        }
        let docs = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|text| YamlLoader::load_from_str(&text).map_err(|e| e.to_string()));
        match docs {
            Ok(docs) => {
                for doc in &docs {
                    check_jobs(root, file, doc, failures);
                }
            }
            Err(e) => failures.push(format!("cannot read {WORKFLOW_DIR}/{file}: {e}")),
        }
    }
}

fn check_jobs(root: &Path, file: &str, doc: &Yaml, failures: &mut Vec<String>) {
    let Some(jobs) = doc["jobs"].as_hash() else {
        return;
    };
    for (id, job) in jobs {
        let Some(id) = id.as_str() else { continue };
        check_tap_publish(file, id, job, failures);
        // A bare `if: false` is a YAML boolean, not a string.
        let condition = match &job["if"] {
            Yaml::String(s) => s.as_str(),
            Yaml::Boolean(false) => "false",
            _ => "",
        };

        let kind = if is_windows_job(id, job) {
            Some("Windows job")
        } else if is_desktop_job(root, id, job) {
            Some("desktop app job")
        } else if OFF_WORKFLOWS.contains(&file) || OFF_JOBS.contains(&(file, id)) {
            Some("turned-off job")
        } else {
            None
        };
        if let Some(kind) = kind
            && !requires(condition, UPSTREAM_GATE)
        {
            // Gating a matrix job would also turn off the other systems.
            let remedy = if any_string(&job["strategy"], &names_windows) {
                ", or, if the job also builds other systems, remove the Windows leg from its \
                 matrix instead"
            } else if runner_cannot_be_read(job)
                && !names_windows(id)
                && !any_string(&job["runs-on"], &names_windows)
            {
                ". Its `runs-on` could not be read from the file, so it counts as possibly \
                 Windows; a runner written out in the file also passes"
            } else {
                ""
            };
            failures.push(format!(
                "{WORKFLOW_DIR}/{file}: {kind} `{id}` is turned on; its `if:` must require \
                 `{UPSTREAM_GATE}`{remedy}: {POINTER}"
            ));
        }

        if file == "ci.yml" && id == "build-macos" && !requires(condition, NOT_ON_PULL_REQUEST) {
            failures.push(format!(
                "{WORKFLOW_DIR}/{file}: `{id}` is turned on for pull requests; its `if:` must \
                 require `{NOT_ON_PULL_REQUEST}`: {POINTER}"
            ));
        }
    }
}

fn check_tap_publish(file: &str, id: &str, job: &Yaml, failures: &mut Vec<String>) {
    let gated = |node: &Yaml| {
        node["if"]
            .as_str()
            .is_some_and(|condition| requires(condition, UPSTREAM_GATE))
    };
    for step in job["steps"].as_vec().into_iter().flatten() {
        let publishes = step["run"]
            .as_str()
            .is_some_and(|run| run.contains("task homebrew-publish"));
        if publishes && !gated(step) && !gated(job) {
            failures.push(format!(
                "{WORKFLOW_DIR}/{file}: job `{id}` publishes a Homebrew formula to upstream's \
                 tap; the step's `if:` must require `{UPSTREAM_GATE}`: {POINTER}"
            ));
        }
    }
}

fn is_windows_job(id: &str, job: &Yaml) -> bool {
    names_windows(id)
        || any_string(&job["runs-on"], &names_windows)
        || any_string(&job["strategy"], &names_windows)
        || runner_cannot_be_read(job)
}

/// A `runs-on` that a file does not settle, so it may reach Windows: an
/// expression over `inputs`, `vars`, `needs`, `env`, `github`, `secrets` or
/// `fromJSON`, or a matrix key whose matrix is itself an expression.
fn runner_cannot_be_read(job: &Yaml) -> bool {
    any_string(&job["runs-on"], &|s| {
        let s = s.to_ascii_lowercase();
        s.contains("${{")
            && ([
                "fromjson", "inputs.", "vars.", "needs.", "env.", "github.", "secrets.",
            ]
            .iter()
            .any(|source| s.contains(source))
                || (s.contains("matrix.")
                    && any_string(&job["strategy"]["matrix"], &|m| m.contains("${{"))))
    })
}

fn names_windows(s: &str) -> bool {
    s.to_ascii_lowercase().contains("windows")
}

/// What a command line or script that builds the desktop bundle contains.
const DESKTOP_BUILD_MARKERS: &[&str] = &["tauri build", "tauri bundle", "bundle:app"];

fn builds_desktop(line: &str) -> bool {
    !line.trim_start().starts_with('#')
        && DESKTOP_BUILD_MARKERS
            .iter()
            .any(|marker| line.contains(marker))
}

fn is_desktop_job(root: &Path, id: &str, job: &Yaml) -> bool {
    id.starts_with("desktop")
        || job["steps"].as_vec().is_some_and(|steps| {
            steps.iter().any(|step| {
                step["uses"]
                    .as_str()
                    .is_some_and(|uses| uses.to_ascii_lowercase().contains("tauri-action"))
                    || step["run"].as_str().is_some_and(|run| {
                        run.lines().any(|line| {
                            builds_desktop(line)
                                || runs_desktop_build_script(
                                    root,
                                    working_directory(job, step),
                                    line,
                                )
                        })
                    })
            })
        })
}

/// The directory a `run:` step starts in, where the file says: its own
/// `working-directory`, else the job's default.
fn working_directory<'a>(job: &'a Yaml, step: &'a Yaml) -> Option<&'a str> {
    step["working-directory"]
        .as_str()
        .or_else(|| job["defaults"]["run"]["working-directory"].as_str())
        .filter(|dir| !dir.contains("${{"))
}

/// `word` under `dir`, both relative to the repository root, or `None` where
/// that is absolute or leads out of the checkout.
fn path_in_checkout(dir: &str, word: &str) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    for part in Path::new(dir).join(word).components() {
        match part {
            Component::Normal(name) => path.push(name),
            Component::CurDir => {}
            Component::ParentDir if path.pop() => {}
            _ => return None,
        }
    }
    Some(path)
}

/// Whether `line` runs a script of this checkout that itself builds the
/// desktop bundle.
fn runs_desktop_build_script(root: &Path, dir: Option<&str>, line: &str) -> bool {
    if line.trim_start().starts_with('#') {
        return false;
    }
    line.split_whitespace()
        .map(|word| word.trim_matches(|c| c == '"' || c == '\''))
        .filter(|word| word.ends_with(".sh") && !word.contains("${{") && !word.starts_with('/'))
        .filter_map(|word| {
            let path = match dir {
                Some(dir) => path_in_checkout(dir, word),
                // With no directory named, a leading `../` is taken to follow
                // a `cd` into a subdirectory.
                None => {
                    let word = word.strip_prefix("./").unwrap_or(word);
                    path_in_checkout("", word.trim_start_matches("../"))
                }
            }?;
            let path = root.join(path);
            // A FIFO named `*.sh` would block the read.
            if !path.is_file() {
                return None;
            }
            std::fs::read_to_string(path).ok()
        })
        .any(|script| script.lines().any(builds_desktop))
}

fn any_string(node: &Yaml, pred: &dyn Fn(&str) -> bool) -> bool {
    match node {
        Yaml::String(s) => pred(s),
        Yaml::Array(items) => items.iter().any(|item| any_string(item, pred)),
        Yaml::Hash(map) => map.values().any(|value| any_string(value, pred)),
        _ => false,
    }
}

/// Whether the `if:` expression can only be true when `wanted` is: `wanted` is
/// one of its top-level `&&` terms, and no top-level `||` gets around it.
///
/// GitHub reads a value with any text outside a single `${{ }}`, a trailing
/// newline included, as a non-empty string, which is always true. So a value
/// holding `${{` counts only when it is exactly one wrapper.
///
/// A value is read the way GitHub reads it: a string that is not a `${{ }}`
/// wrapper is itself the expression, so a YAML-quoted `false` is the constant
/// false. A string literal written as that expression (`'false'`) is a
/// non-empty string and is true, so it is not off. GitHub collapses a lone
/// literal in a wrapper, `${{ 'false' }}`, to the plain `false` and so treats
/// the job as off; this check reads it as on, which only asks for a gate.
///
/// A term that is the constant `false`, bare, in parentheses or in `${{ }}`,
/// turns the job off whatever `wanted` is.
fn requires(condition: &str, wanted: &str) -> bool {
    let expr = if condition.contains("${{") {
        match condition
            .strip_prefix("${{")
            .and_then(|rest| rest.strip_suffix("}}"))
        {
            Some(inner) if !inner.contains("${{") && !inner.contains("}}") => inner,
            _ => return false,
        }
    } else {
        condition
    };

    let mut terms = Vec::new();
    let (mut depth, mut quoted, mut start) = (0i32, false, 0);
    let mut chars = expr.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let doubled = chars.peek().is_some_and(|&(_, next)| next == c);
        match c {
            '\'' => quoted = !quoted,
            _ if quoted => {}
            '(' => depth += 1,
            ')' => depth -= 1,
            '|' if depth == 0 && doubled => return false,
            '&' if depth == 0 && doubled => {
                terms.push(&expr[start..at]);
                chars.next();
                start = at + 2;
            }
            _ => {}
        }
    }
    terms.push(&expr[start..]);
    terms.iter().any(|term| {
        term.split_whitespace().collect::<Vec<_>>().join(" ") == wanted || is_constant_false(term)
    })
}

/// `false`, `(false)`, `((false))` and `${{ false }}`, in any spacing.
fn is_constant_false(term: &str) -> bool {
    let mut term = term.trim();
    loop {
        let inner = term
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(')'))
            .or_else(|| {
                term.strip_prefix("${{")
                    .and_then(|rest| rest.strip_suffix("}}"))
            });
        match inner {
            Some(inner) => term = inner.trim(),
            None => return term == "false",
        }
    }
}

fn check_release_repository(root: &Path, failures: &mut Vec<String>) {
    const SEAM: &str = "src/repo_identity.rs";
    let text = match std::fs::read_to_string(root.join(SEAM)) {
        Ok(text) => text,
        // `src/version.rs` reads the seam, so where it exists the seam must
        // too: a moved seam would otherwise silence this check.
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && !root.join("src/version.rs").is_file() =>
        {
            return;
        }
        Err(e) => {
            failures.push(format!(
                "cannot read {SEAM}, so the release repository is unchecked: {e}"
            ));
            return;
        }
    };
    let slugs: Vec<&str> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("derive_repo_identity!(\""))
        .filter_map(|rest| rest.split_once('"'))
        .map(|(slug, _)| slug)
        .collect();
    match slugs.as_slice() {
        [slug] if slug.eq_ignore_ascii_case(OWN_SLUG) => {}
        [slug] => failures.push(format!(
            "{SEAM} points the release repository at `{slug}`, not at `{OWN_SLUG}`: if this \
             repository was renamed, `OWN_SLUG` in xtask/linkage-check/src/fork_declined_items.rs \
             is what changes; if an upstream sync restored upstream's slug, restore this \
             repository's in {SEAM} (docs/develop/fork-sync-workflow.md)"
        )),
        _ => failures.push(format!(
            "{SEAM}: expected one `derive_repo_identity!(\"<owner>/<repo>\")` line, found {}, so \
             the release repository is unchecked",
            slugs.len()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("tempdir");
        for (rel, contents) in files {
            let path = tmp.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        tmp
    }

    fn failures_for(rel: &str, contents: &str) -> Vec<String> {
        run(tree(&[(rel, contents)]).path())
    }

    /// One workflow holding one job, `body` being its indented keys.
    fn job(file: &str, id: &str, body: &str) -> Vec<String> {
        failures_for(
            &format!("{WORKFLOW_DIR}/{file}"),
            &format!("jobs:\n  {id}:\n{body}"),
        )
    }

    fn gated() -> String {
        format!("    if: {UPSTREAM_GATE} && needs.changes.outputs.linux_jobs != 'false'\n")
    }

    fn assert_one_failure(failures: &[String], needle: &str) {
        assert_eq!(failures.len(), 1, "got {failures:?}");
        assert!(failures[0].contains(needle), "got {failures:?}");
    }

    #[test]
    fn this_checkout_passes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert_eq!(run(&root), Vec::<String>::new());
    }

    #[test]
    fn an_empty_tree_passes() {
        assert_eq!(run(tree(&[]).path()), Vec::<String>::new());
    }

    #[test]
    fn a_homebrew_publish_step_must_be_gated() {
        let step = "    runs-on: ubuntu-latest\n    steps:\n      - run: task homebrew-publish\n";
        assert_one_failure(
            &failures_for(
                ".github/workflows/release-publish.yml",
                &format!("jobs:\n  publish:\n{step}"),
            ),
            "publishes a Homebrew formula",
        );
        let gated = format!("{step}        if: {UPSTREAM_GATE}\n");
        assert_eq!(
            failures_for(
                ".github/workflows/release-publish.yml",
                &format!("jobs:\n  publish:\n{gated}"),
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn mcp_json_fails() {
        assert_one_failure(&failures_for(".mcp.json", "{}\n"), ".mcp.json exists");
        assert!(failures_for("docs/.mcp.json.md", "text\n").is_empty());
    }

    #[test]
    fn a_windows_job_must_be_gated() {
        for (id, body) in [
            ("build-windows", "    runs-on: ubuntu-latest\n"),
            ("portable", "    runs-on: windows-latest\n"),
            ("labelled", "    runs-on: [self-hosted, Windows]\n"),
            (
                "matrixed",
                "    strategy:\n      matrix:\n        include:\n          - os: windows-11-arm\n    runs-on: ${{ matrix.os }}\n",
            ),
        ] {
            assert_one_failure(&job("ci.yml", id, body), "Windows job");
            let body = format!("{}{body}", gated());
            assert_eq!(job("ci.yml", id, &body), Vec::<String>::new(), "{id}");
        }
        assert!(job("ci.yml", "test", "    runs-on: ubuntu-latest\n").is_empty());
    }

    #[test]
    fn a_desktop_job_or_bundle_must_be_gated() {
        for (file, id, body) in [
            ("ci.yml", "desktop-web", "    runs-on: ubuntu-latest\n"),
            (
                "release.yml",
                "bundle",
                "    steps:\n      - run: |\n          pnpm tauri build\n",
            ),
        ] {
            assert_one_failure(&job(file, id, body), "desktop app job");
            let body = format!("{}{body}", gated());
            assert_eq!(job(file, id, &body), Vec::<String>::new(), "{id}");
        }
        let comment = "    steps:\n      - run: |\n          # unlike tauri build\n          ls\n";
        assert!(job("ci.yml", "test", comment).is_empty());
    }

    #[test]
    fn a_turned_off_job_must_stay_gated() {
        let body = "    runs-on: ubuntu-latest\n";
        let off = OFF_WORKFLOWS
            .iter()
            .map(|file| (*file, "any"))
            .chain(OFF_JOBS.iter().copied());
        for (file, id) in off {
            assert_one_failure(&job(file, id, body), "turned-off job");
            let body = format!("{}{body}", gated());
            assert_eq!(job(file, id, &body), Vec::<String>::new(), "{file}");
        }
        assert!(job("release.yml", "nix", body).is_empty());
    }

    #[test]
    fn build_macos_stays_off_pull_requests() {
        let on = "    if: github.event_name != 'workflow_dispatch'\n";
        assert_one_failure(&job("ci.yml", "build-macos", on), "on for pull requests");
        let off = format!("    if: {NOT_ON_PULL_REQUEST} && inputs.build_macos\n");
        assert!(job("ci.yml", "build-macos", &off).is_empty());
    }

    #[test]
    fn a_gate_counts_only_as_a_required_term() {
        for condition in [
            UPSTREAM_GATE.to_string(),
            format!("${{{{ {UPSTREAM_GATE} && !inputs.skip }}}}"),
            format!("always() && (a || b)\n  && {UPSTREAM_GATE}"),
        ] {
            assert!(requires(&condition, UPSTREAM_GATE), "{condition}");
        }
        for condition in [
            String::new(),
            "github.repository != 'vfarcic/dot-agent-deck'".to_string(),
            format!("{UPSTREAM_GATE} || always()"),
            format!("a && {UPSTREAM_GATE} || b"),
            format!("a || ({UPSTREAM_GATE})"),
            format!("!({UPSTREAM_GATE})"),
            format!("contains('&& {UPSTREAM_GATE} &&', x)"),
            // Always true to GitHub: text outside a single `${{ }}`.
            format!("${{{{ {UPSTREAM_GATE} }}}}\n"),
            format!("${{{{ inputs.x }}}} && {UPSTREAM_GATE}"),
            format!("{UPSTREAM_GATE} && ${{{{ inputs.x }}}}"),
            format!("${{{{ inputs.x }}}} && {UPSTREAM_GATE} && ${{{{ inputs.y }}}}"),
            format!("${{{{ inputs.x }}}} && {UPSTREAM_GATE} }}}}"),
        ] {
            assert!(!requires(&condition, UPSTREAM_GATE), "{condition}");
        }
    }

    #[test]
    fn an_unknown_workflow_file_fails() {
        let body = format!("{}    runs-on: ubuntu-latest\n", gated());
        for file in ["nightly.yml", "release-v2.yaml"] {
            assert_one_failure(&job(file, "any", &body), "unknown workflow file");
        }
        for file in KNOWN_WORKFLOWS {
            assert_eq!(job(file, "any", &body), Vec::<String>::new(), "{file}");
        }
        assert!(failures_for(".github/workflows/notes.md", "text\n").is_empty());
    }

    #[test]
    fn a_runner_that_a_file_does_not_settle_counts_as_windows() {
        for body in [
            "    runs-on: ${{ fromJSON(needs.plan.outputs.runners) }}\n",
            "    runs-on: ${{ inputs.runner }}\n",
            "    runs-on: ${{ vars.RUNNER }}\n",
            "    strategy:\n      matrix:\n        os: ${{ fromJSON(needs.plan.outputs.os) }}\n    runs-on: ${{ matrix.os }}\n",
        ] {
            assert_one_failure(&job("ci.yml", "portable", body), "Windows job");
            assert_one_failure(&job("ci.yml", "portable", body), "could not be read");
            let body = format!("{}{body}", gated());
            assert_eq!(job("ci.yml", "portable", &body), Vec::<String>::new());
        }
        let listed = "    strategy:\n      matrix:\n        os: [ubuntu-latest, macos-latest]\n    runs-on: ${{ matrix.os }}\n";
        assert!(job("ci.yml", "test", listed).is_empty());
    }

    #[test]
    fn a_step_that_builds_the_desktop_bundle_indirectly_must_be_gated() {
        let script = (
            "scripts/bundle-desktop.sh",
            "#!/bin/sh\n# not tauri build\npnpm tauri build --bundles app\n",
        );
        for (run, uses) in [
            ("      - run: ./scripts/bundle-desktop.sh --release\n", true),
            ("      - run: bash \"scripts/bundle-desktop.sh\"\n", true),
            ("      - run: pnpm bundle:app\n", false),
            ("      - run: cargo tauri bundle\n", false),
            ("      - uses: tauri-apps/tauri-action@v0\n", false),
        ] {
            let jobs = |gate: &str| format!("jobs:\n  package:\n{gate}    steps:\n{run}");
            let files = |gate: &str| {
                let mut files = vec![(".github/workflows/release.yml", jobs(gate))];
                if uses {
                    files.push((script.0, script.1.to_string()));
                }
                let files: Vec<(&str, &str)> =
                    files.iter().map(|(a, b)| (*a, b.as_str())).collect();
                run_files(&files)
            };
            assert_one_failure(&files(""), "desktop app job");
            assert_eq!(files(&gated()), Vec::<String>::new(), "{run}");
        }
        // A script that only mentions the build in a comment is not one.
        let quiet = run_files(&[
            (
                ".github/workflows/ci.yml",
                "jobs:\n  test:\n    steps:\n      - run: scripts/quiet.sh\n",
            ),
            ("scripts/quiet.sh", "# tauri build\nls\n"),
        ]);
        assert!(quiet.is_empty(), "got {quiet:?}");
        // The same step fails once the script builds, so it is read.
        let loud = run_files(&[
            (
                ".github/workflows/ci.yml",
                "jobs:\n  test:\n    steps:\n      - run: scripts/quiet.sh\n",
            ),
            ("scripts/quiet.sh", "tauri build\n"),
        ]);
        assert_one_failure(&loud, "desktop app job");
    }

    #[test]
    fn a_script_is_looked_up_in_the_steps_working_directory() {
        let built = "pnpm tauri build\n";
        for body in [
            "    steps:\n      - run: ./scripts/x.sh\n        working-directory: desktop\n",
            "    defaults:\n      run:\n        working-directory: desktop\n    steps:\n      - run: scripts/x.sh\n",
        ] {
            let workflow = format!("jobs:\n  package:\n{body}");
            let found = run_files(&[
                (".github/workflows/ci.yml", &workflow),
                ("desktop/scripts/x.sh", built),
            ]);
            assert_one_failure(&found, "desktop app job");
            // The root's script of that name is not the one the step runs.
            let other = run_files(&[
                (".github/workflows/ci.yml", &workflow),
                ("scripts/x.sh", built),
            ]);
            assert!(other.is_empty(), "got {other:?}");
        }
    }

    #[test]
    fn a_script_path_stays_inside_the_checkout() {
        assert_eq!(
            path_in_checkout("desktop", "../scripts/x.sh"),
            Some(PathBuf::from("scripts/x.sh"))
        );
        assert_eq!(path_in_checkout("", "a/../../x.sh"), None);
        assert_eq!(path_in_checkout("..", "x.sh"), None);
        assert_eq!(path_in_checkout("/etc", "x.sh"), None);
    }

    fn run_files(files: &[(&str, &str)]) -> Vec<String> {
        run(tree(files).path())
    }

    #[test]
    fn a_constant_false_condition_reads_as_off() {
        for condition in [
            "false",
            "(false)",
            "((false))",
            "${{ false }}",
            "${{false}}",
            "${{ (false) }}",
            "false && github.event_name == 'push'",
            "needs.changes.outputs.x == 'true' && (false)",
        ] {
            assert!(requires(condition, UPSTREAM_GATE), "{condition}");
            assert!(requires(condition, NOT_ON_PULL_REQUEST), "{condition}");
        }
        for condition in [
            "true",
            "(true)",
            "falsey",
            "${{ !false }}",
            "false || x",
            "x || false",
            "'false'",
            "${{ 'false' }}",
        ] {
            assert!(!requires(condition, UPSTREAM_GATE), "{condition}");
        }
    }

    #[test]
    fn a_job_turned_off_by_if_false_passes() {
        for condition in ["false", "(false)", "${{ false }}"] {
            let body = format!("    if: {condition}\n    runs-on: windows-latest\n");
            assert_eq!(job("ci.yml", "portable", &body), Vec::<String>::new());
        }
        // A YAML-quoted false is the string `false`, which GitHub reads as the
        // expression false. A string literal written as the expression is true.
        // GitHub treats `${{ 'false' }}` as off; the check reads it as on.
        for quoted in ["'false'", "\"false\""] {
            let body = format!("    if: {quoted}\n    runs-on: windows-latest\n");
            assert_eq!(job("ci.yml", "portable", &body), Vec::<String>::new());
        }
        for literal in ["\"'false'\"", "${{ 'false' }}"] {
            let body = format!("    if: {literal}\n    runs-on: windows-latest\n");
            assert_one_failure(&job("ci.yml", "portable", &body), "Windows job");
        }
        let on = "    if: true\n    runs-on: windows-latest\n";
        assert_one_failure(&job("ci.yml", "portable", on), "Windows job");
        let macos = job("ci.yml", "build-macos", "    if: false\n");
        assert!(macos.is_empty(), "got {macos:?}");
    }

    #[test]
    fn a_windows_matrix_entry_also_offers_removing_the_leg() {
        let matrixed = "    strategy:\n      matrix:\n        os: [ubuntu-latest, windows-latest]\n    runs-on: ${{ matrix.os }}\n";
        assert_one_failure(
            &job("release.yml", "build", matrixed),
            "remove the Windows leg",
        );
        let plain = job("ci.yml", "portable", "    runs-on: windows-latest\n");
        assert!(
            !plain[0].contains("remove the Windows leg"),
            "got {plain:?}"
        );
    }

    #[test]
    fn an_unparsable_workflow_fails() {
        assert_one_failure(
            &failures_for(".github/workflows/ci.yml", "jobs: [\n"),
            "cannot read",
        );
    }

    #[test]
    fn the_release_repository_must_not_be_upstream() {
        let seam = |slug: &str| {
            failures_for(
                "src/repo_identity.rs",
                &format!("derive_repo_identity!(\"{slug}\");\n"),
            )
        };
        assert!(seam(OWN_SLUG).is_empty());
        assert!(seam("PrageethWarnakCI/Agent-Worker-Deck").is_empty());
        assert_one_failure(&seam("vfarcic/dot-agent-deck"), "not at");
        assert_one_failure(&seam("vfarcic/dot-agent-deck"), "was renamed");
        assert_one_failure(&seam("vfarcic/dot-agent-deck"), "upstream sync");
        assert_one_failure(&seam("VFarcic/Dot-Agent-Deck"), "not at");
        assert_one_failure(&seam("someone-else/agent-worker-deck"), "not at");
        assert_one_failure(&seam("owner/agent-worker-deck"), "not at");
    }

    #[test]
    fn a_moved_or_reshaped_release_seam_fails() {
        assert_one_failure(
            &failures_for("src/version.rs", "\n"),
            "release repository is unchecked",
        );
        assert_one_failure(
            &failures_for("src/repo_identity.rs", "pub const SLUG: &str = \"a/b\";\n"),
            "found 0",
        );
    }
}
