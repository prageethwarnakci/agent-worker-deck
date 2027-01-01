//! Real-subprocess coverage for `dot-agent-deck daemon install` /
//! `daemon uninstall` on the systemd path (PRD #143; see `tests/CATALOG.md`'s
//! `daemon/service` section).
//!
//! The binary runs with a stand-in `systemctl` and `loginctl` first on `PATH`,
//! which record every call and answer `is-active` as the test says. The host's
//! own systemd user manager is never reached: these tests check what the
//! command writes and which service-manager calls it makes, which is where the
//! safety properties live — it never asks systemd to stop or restart anything.
//! The start-and-answer path, which needs a real daemon, is
//! `tests/e2e_daemon_service.rs`; the unit under a real systemd is the PRD's
//! recorded verification.
#![cfg(target_os = "linux")]

// Issue #322: fast-tier and does not link `tests/common/lib.rs`, so the
// crate's temp-root resolver is `#[path]`-included instead.
#[path = "../src/test_temp.rs"]
mod test_temp;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Output;

use spec::spec;

const SYSTEMCTL_STUB: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_LOG"
case "$*" in
  *is-active*) exit "${STUB_ACTIVE:-3}" ;;
  *FragmentPath*)
    printf '%s\n' "${STUB_FRAGMENT-$XDG_CONFIG_HOME/systemd/user/dot-agent-deck.service}" ;;
  *LoadState*) printf '%s\n' "${STUB_LOAD_STATE-}" ;;
  *DropInPaths*)
    [ -z "${STUB_DROP_INS_FAIL-}" ] || exit 1
    printf '%s\n' "${STUB_DROP_INS-}" ;;
esac
exit 0
"#;

const LOGINCTL_STUB: &str = "#!/bin/sh\nprintf 'no\\n'\n";

/// An isolated `HOME` with the built deck installed at `~/.local/bin`, the
/// stand-ins on `PATH`, and sandbox endpoint overrides.
struct Sandbox {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let dir = test_temp::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let bin = root.join("home/.local/bin");
        std::fs::create_dir_all(&bin).expect("create ~/.local/bin");
        std::os::unix::fs::symlink(
            env!("CARGO_BIN_EXE_dot-agent-deck"),
            bin.join("agent-worker-deck"),
        )
        .expect("install the built deck at ~/.local/bin");
        let stubs = root.join("stubs");
        std::fs::create_dir_all(&stubs).expect("create stub dir");
        for (name, body) in [("systemctl", SYSTEMCTL_STUB), ("loginctl", LOGINCTL_STUB)] {
            let path = stubs.join(name);
            std::fs::write(&path, body).expect("write stub");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("chmod stub");
        }
        Self { _dir: dir, root }
    }

    fn installed_binary(&self) -> PathBuf {
        self.root.join("home/.local/bin/agent-worker-deck")
    }

    fn unit(&self) -> PathBuf {
        self.root.join("config/systemd/user/dot-agent-deck.service")
    }

    fn attach_socket(&self) -> PathBuf {
        self.root.join("attach.sock")
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.join("systemctl.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn run(&self, subcommand: &str, service_active: bool, extra_env: &[(&str, &str)]) -> Output {
        let mut cmd = std::process::Command::new(self.installed_binary());
        cmd.args(["daemon", subcommand])
            .current_dir(&self.root)
            .env_clear()
            .env("HOME", self.root.join("home"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.join("stubs").display()),
            )
            .env("DOT_AGENT_DECK_SOCKET", self.root.join("hook.sock"))
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", self.attach_socket())
            .env("DOT_AGENT_DECK_STATE_DIR", self.root.join("state"))
            .env("DOT_AGENT_DECK_LOG", self.root.join("deck.log"))
            .env("STUB_LOG", self.root.join("systemctl.log"))
            .env("STUB_ACTIVE", if service_active { "0" } else { "3" });
        for (name, value) in extra_env {
            cmd.env(name, value);
        }
        cmd.output().expect("run the real deck binary")
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// No call may stop, restart or kill the unit: that would stop its agents.
fn assert_never_stops(calls: &[String]) {
    for call in calls {
        for word in [
            "--now",
            "stop",
            "restart",
            "kill",
            "try-restart",
            "reload-or-restart",
        ] {
            assert!(
                !call.split_whitespace().any(|w| w == word),
                "systemctl was asked to `{call}`, which stops a running daemon; calls={calls:?}"
            );
        }
    }
}

/// A suggestion to stop the unit must say what that costs the deck.
fn assert_warns_before_stopping(output: &str) {
    assert!(output.contains("systemctl --user stop"), "{output}");
    assert!(output.contains("ends the deck's agents"), "{output}");
    assert!(output.contains("agent-worker-deck daemon stop"), "{output}");
}

fn unit_line<'a>(unit: &'a str, prefix: &str) -> Vec<&'a str> {
    unit.lines().filter(|l| l.starts_with(prefix)).collect()
}

/// Scenario: With the deck installed at `~/.local/bin` in an isolated home, a stand-in `systemctl` that reports the service already active, and sandbox socket and doorbell overrides set, run `dot-agent-deck daemon install`. It writes the unit under `$XDG_CONFIG_HOME/systemd/user/` running that installed path with the idle shutdown off, the socket and doorbell overrides carried and `OOMPolicy=continue`, enables it without starting or restarting anything, says the OOM policy already applies to the running service, and prints the lingering advice the stand-in `loginctl` calls for. Reinstalling without the doorbell variables removes their saved overrides without restarting the service.
#[spec("daemon/service/001")]
#[test]
fn daemon_service_001_install_writes_the_unit_and_leaves_a_running_service_running() {
    let sandbox = Sandbox::new();
    let out = sandbox.run(
        "install",
        true,
        &[
            ("DOT_AGENT_DECK_DOORBELL_CLAUDE", "0"),
            ("DOT_AGENT_DECK_DOORBELL_CODEX", "on"),
        ],
    );
    let stdout = text(&out.stdout);
    assert!(
        out.status.success(),
        "install failed: status={:?} stdout={stdout} stderr={}",
        out.status,
        text(&out.stderr)
    );

    let unit = std::fs::read_to_string(sandbox.unit()).expect("the unit was written");
    assert_eq!(
        unit_line(&unit, "ExecStart="),
        vec![
            format!(
                "ExecStart=\"{}\" daemon serve",
                sandbox.installed_binary().display()
            )
            .as_str()
        ],
        "the unit must run the installed path, not the cargo artifact behind it; unit:\n{unit}"
    );
    let env = unit_line(&unit, "Environment=");
    for expected in [
        "Environment=\"DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0\"".to_string(),
        "Environment=\"DOT_AGENT_DECK_DOORBELL_CLAUDE=0\"".to_string(),
        "Environment=\"DOT_AGENT_DECK_DOORBELL_CODEX=on\"".to_string(),
        format!(
            "Environment=\"DOT_AGENT_DECK_ATTACH_SOCKET={}\"",
            sandbox.attach_socket().display()
        ),
        format!(
            "Environment=\"DOT_AGENT_DECK_SOCKET={}\"",
            sandbox.root.join("hook.sock").display()
        ),
        format!(
            "Environment=\"DOT_AGENT_DECK_STATE_DIR={}\"",
            sandbox.root.join("state").display()
        ),
        format!(
            "Environment=\"XDG_CONFIG_HOME={}\"",
            sandbox.root.join("config").display()
        ),
    ] {
        assert!(
            env.contains(&expected.as_str()),
            "missing {expected}; unit:\n{unit}"
        );
    }
    assert_eq!(
        env.len(),
        7,
        "the idle setting and the shell's endpoint, directory and doorbell overrides: {env:?}"
    );
    assert_eq!(unit_line(&unit, "Restart="), vec!["Restart=on-failure"]);
    // Issue #2665: one OOM-killed build must not stop the unit and with it
    // every agent.
    assert_eq!(unit_line(&unit, "OOMPolicy="), vec!["OOMPolicy=continue"]);
    assert_eq!(
        unit_line(&unit, "WantedBy="),
        vec!["WantedBy=default.target"]
    );

    let calls = sandbox.calls();
    assert!(
        calls.contains(&"--user daemon-reload".to_string()),
        "{calls:?}"
    );
    assert!(
        calls.contains(&"--user enable dot-agent-deck.service".to_string()),
        "{calls:?}"
    );
    assert_never_stops(&calls);
    assert!(stdout.contains("already running"), "{stdout}");
    // `daemon-reload` alone applies the OOM policy to the running service.
    assert!(stdout.contains("its OOMPolicy applies now"), "{stdout}");
    assert!(stdout.contains("enable-linger"), "{stdout}");

    let again = sandbox.run("install", true, &[]);
    assert!(again.status.success(), "{}", text(&again.stderr));
    let unit = std::fs::read_to_string(sandbox.unit()).expect("the unit was rewritten");
    assert!(!unit.contains("DOT_AGENT_DECK_DOORBELL_"), "{unit}");
    assert_never_stops(&sandbox.calls());
}

/// Scenario: Install the unit with a stand-in `systemctl`, then run `dot-agent-deck daemon uninstall` while the stand-in reports the service still active. The unit file is removed and the service disabled without being stopped, and the output says the daemon is still running and how to stop it; a second uninstall reports there is nothing installed and still succeeds.
#[spec("daemon/service/002")]
#[test]
fn daemon_service_002_uninstall_removes_the_unit_and_never_stops_the_daemon() {
    let sandbox = Sandbox::new();
    assert!(sandbox.run("install", true, &[]).status.success());
    assert!(sandbox.unit().exists());

    let out = sandbox.run("uninstall", true, &[]);
    let stdout = text(&out.stdout);
    assert!(
        out.status.success(),
        "uninstall failed: {stdout} {}",
        text(&out.stderr)
    );
    assert!(!sandbox.unit().exists(), "the unit file is still there");
    let calls = sandbox.calls();
    assert!(
        calls.contains(&"--user disable dot-agent-deck.service".to_string()),
        "{calls:?}"
    );
    assert_never_stops(&calls);
    assert!(stdout.contains("still running"), "{stdout}");
    assert!(stdout.contains("daemon stop"), "{stdout}");

    let again = sandbox.run("uninstall", false, &[]);
    assert!(again.status.success(), "{}", text(&again.stderr));
    assert!(
        text(&again.stdout).contains("not installed"),
        "{}",
        text(&again.stdout)
    );
}

/// Scenario: Run `dot-agent-deck daemon install` with `DOT_AGENT_DECK_STATE_DIR` set to a relative path. It refuses, naming the variable, before writing a unit or calling `systemctl`, because a service would resolve that path from a different directory than the shell.
#[spec("daemon/service/003")]
#[test]
fn daemon_service_003_install_refuses_a_relative_override_before_touching_anything() {
    let sandbox = Sandbox::new();
    let out = sandbox.run("install", false, &[("DOT_AGENT_DECK_STATE_DIR", "state")]);
    let stderr = text(&out.stderr);
    assert!(
        !out.status.success(),
        "install accepted a relative override"
    );
    assert!(
        !stderr.contains("Usage:"),
        "clap did not recognise `daemon install`: {stderr}"
    );
    assert!(stderr.contains("DOT_AGENT_DECK_STATE_DIR"), "{stderr}");
    assert!(!sandbox.unit().exists(), "a unit was written anyway");
    assert!(
        sandbox.calls().is_empty(),
        "systemctl was called: {:?}",
        sandbox.calls()
    );
}

/// Scenario: Run `dot-agent-deck daemon install` with a stand-in `systemctl` that reports loading `dot-agent-deck.service` from `/etc/systemd/user/` rather than from the file the command just wrote. It fails, naming both paths, before enabling or starting anything, instead of starting a unit other than the one it wrote.
#[spec("daemon/service/005")]
#[test]
fn daemon_service_005_install_refuses_when_systemd_loads_another_unit_file() {
    let sandbox = Sandbox::new();
    let out = sandbox.run(
        "install",
        false,
        &[("STUB_FRAGMENT", "/etc/systemd/user/dot-agent-deck.service")],
    );
    let stderr = text(&out.stderr);
    assert!(
        !out.status.success(),
        "install accepted a unit systemd does not load"
    );
    assert!(
        stderr.contains("/etc/systemd/user/dot-agent-deck.service"),
        "{stderr}"
    );
    assert!(
        stderr.contains(&sandbox.unit().display().to_string()),
        "{stderr}"
    );
    let calls = sandbox.calls();
    assert!(
        !calls.iter().any(|c| c.contains("enable")),
        "systemctl was asked to enable after the mismatch: {calls:?}"
    );
}

/// Scenario: Run `dot-agent-deck daemon install` from the deck cargo built, in an isolated home with no installed deck there or on `PATH`. It refuses before writing a unit or calling `systemctl`, and the refusal is about the service it was asked to install: it tells the user to run `daemon install` from an installed deck, rather than speaking of agent hook config and pointing at `hooks install`, which installs no service.
#[spec("daemon/service/013")]
#[test]
fn daemon_service_013_install_from_a_build_is_refused_in_daemon_install_terms() {
    let sandbox = Sandbox::new();
    let home = sandbox.root.join("home-without-a-deck");
    std::fs::create_dir_all(&home).expect("create the bare home");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["daemon", "install"])
        .current_dir(&sandbox.root)
        .env_clear()
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", sandbox.root.join("config"))
        .env("PATH", sandbox.root.join("stubs"))
        .env("DOT_AGENT_DECK_SOCKET", sandbox.root.join("hook.sock"))
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", sandbox.attach_socket())
        .env("DOT_AGENT_DECK_STATE_DIR", sandbox.root.join("state"))
        .env("DOT_AGENT_DECK_LOG", sandbox.root.join("deck.log"))
        .env("STUB_LOG", sandbox.root.join("systemctl.log"))
        .output()
        .expect("run the built deck");
    let stderr = text(&out.stderr);
    assert!(
        !out.status.success(),
        "install accepted a cargo build artifact: {stderr}"
    );
    assert!(!sandbox.unit().exists(), "a unit was written anyway");
    assert!(
        sandbox.calls().is_empty(),
        "systemctl was called: {:?}",
        sandbox.calls()
    );
    assert!(
        !stderr.contains("hooks install") && !stderr.contains("agent hook config"),
        "the refusal is worded for installing agent hooks: {stderr}"
    );
    // `daemon install: ` prefixes every error the command prints, so the
    // remedy is matched as the command the user is told to run.
    assert!(
        stderr.contains("agent-worker-deck daemon install"),
        "the refusal does not tell the user to run `agent-worker-deck daemon install` from an \
         installed deck: {stderr}"
    );
}

/// Scenario: In an isolated home, leave a unit under the deck's service name that runs another program which exists, then run `dot-agent-deck daemon install`. It fails, naming that program and what to do, the unit is byte for byte as it was, nothing else is written beside it and `systemctl` is never called.
#[spec("daemon/service/014")]
#[test]
fn daemon_service_014_install_leaves_another_programs_service_alone() {
    let sandbox = Sandbox::new();
    let other = sandbox.root.join("other/dot-agent-deck");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::write(&other, "#!/bin/sh\n").unwrap();
    let before = format!(
        "[Service]\nExecStart=\"{}\" daemon serve\n",
        other.display()
    );
    let units = sandbox.unit().parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&units).unwrap();
    std::fs::write(sandbox.unit(), &before).unwrap();

    let out = sandbox.run("install", false, &[]);
    let stderr = text(&out.stderr);
    assert!(
        !out.status.success(),
        "install replaced another program's service: {}",
        text(&out.stdout)
    );
    assert!(stderr.contains(&other.display().to_string()), "{stderr}");
    assert!(
        stderr.contains("agent-worker-deck daemon install"),
        "{stderr}"
    );
    assert_eq!(std::fs::read_to_string(sandbox.unit()).unwrap(), before);
    assert_eq!(std::fs::read_dir(&units).unwrap().count(), 1);
    assert!(
        sandbox.calls().is_empty(),
        "systemctl was called: {:?}",
        sandbox.calls()
    );
}

/// Scenario: In an isolated home, run `dot-agent-deck daemon install` over a unit that runs a program that no longer exists, then over one that runs the running deck by its build path. Each time the unit is rewritten to run the installed deck.
#[spec("daemon/service/015")]
#[test]
fn daemon_service_015_install_replaces_its_own_or_a_dead_service() {
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.unit().parent().unwrap()).unwrap();
    for program in [
        sandbox.root.join("removed/dot-agent-deck"),
        PathBuf::from(env!("CARGO_BIN_EXE_dot-agent-deck")),
    ] {
        std::fs::write(
            sandbox.unit(),
            format!(
                "[Service]\nExecStart=\"{}\" daemon serve\n",
                program.display()
            ),
        )
        .unwrap();
        let out = sandbox.run("install", true, &[]);
        assert!(
            out.status.success(),
            "install refused to replace a unit running {}: {}",
            program.display(),
            text(&out.stderr)
        );
        let unit = std::fs::read_to_string(sandbox.unit()).unwrap();
        assert_eq!(
            unit_line(&unit, "ExecStart="),
            vec![
                format!(
                    "ExecStart=\"{}\" daemon serve",
                    sandbox.installed_binary().display()
                )
                .as_str()
            ],
            "{unit}"
        );
    }
}

/// A unit at `path` that runs `program`, as its text.
fn write_unit(path: &std::path::Path, program: &std::path::Path) -> String {
    let unit = format!(
        "[Service]\nExecStart=\"{}\" daemon serve\n",
        program.display()
    );
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, &unit).unwrap();
    unit
}

/// A program that exists and is not this deck.
fn another_program(sandbox: &Sandbox) -> PathBuf {
    let other = sandbox.root.join("other/dot-agent-deck");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::write(&other, "#!/bin/sh\n").unwrap();
    other
}

/// Scenario: In an isolated home, leave a unit under the deck's service name that runs another program which exists, then run `dot-agent-deck daemon uninstall`. It fails, naming that program, the unit stays byte for byte and `systemctl` is never called; once the program is gone the same command removes the unit.
#[spec("daemon/service/016")]
#[test]
fn daemon_service_016_uninstall_leaves_another_programs_service_alone() {
    let sandbox = Sandbox::new();
    let other = another_program(&sandbox);
    let before = write_unit(&sandbox.unit(), &other);

    let out = sandbox.run("uninstall", false, &[]);
    let stderr = text(&out.stderr);
    assert!(
        !out.status.success(),
        "uninstall removed another program's service: {}",
        text(&out.stdout)
    );
    assert!(stderr.contains(&other.display().to_string()), "{stderr}");
    assert!(
        stderr.contains("nothing was disabled or removed"),
        "{stderr}"
    );
    assert_eq!(std::fs::read_to_string(sandbox.unit()).unwrap(), before);
    assert!(
        sandbox.calls().is_empty(),
        "systemctl was called: {:?}",
        sandbox.calls()
    );

    std::fs::remove_file(&other).unwrap();
    let out = sandbox.run("uninstall", false, &[]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!sandbox.unit().exists(), "the unit file is still there");
}

/// Scenario: In an isolated home with no unit at the deck's path, have the stand-in `systemctl` report loading `dot-agent-deck.service` from another directory, where it runs another program which exists, then run `dot-agent-deck daemon uninstall`. It fails, naming that file and program, without asking `systemctl` to disable anything.
#[spec("daemon/service/017")]
#[test]
fn daemon_service_017_uninstall_does_not_disable_a_unit_loaded_from_elsewhere() {
    let sandbox = Sandbox::new();
    let other = another_program(&sandbox);
    let elsewhere = sandbox.root.join("elsewhere/dot-agent-deck.service");
    let before = write_unit(&elsewhere, &other);

    let out = sandbox.run(
        "uninstall",
        false,
        &[("STUB_FRAGMENT", elsewhere.to_str().unwrap())],
    );
    let stderr = text(&out.stderr);
    assert!(
        !out.status.success(),
        "uninstall went ahead: {}",
        text(&out.stdout)
    );
    assert!(
        stderr.contains(&elsewhere.display().to_string()),
        "{stderr}"
    );
    assert!(stderr.contains(&other.display().to_string()), "{stderr}");
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), before);
    let calls = sandbox.calls();
    assert!(
        !calls.iter().any(|c| c.contains("disable")),
        "systemctl was asked to disable: {calls:?}"
    );
}

/// Scenario: In an isolated home, mask the deck's service with a link to `/dev/null` at the unit's path, then run `dot-agent-deck daemon install` and `daemon uninstall`. Each fails saying the service is masked and naming `systemctl --user unmask`, the link stays and `systemctl` is never called.
#[spec("daemon/service/018")]
#[test]
fn daemon_service_018_a_masked_unit_is_left_masked() {
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.unit().parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("/dev/null", sandbox.unit()).unwrap();
    for subcommand in ["install", "uninstall"] {
        let out = sandbox.run(subcommand, false, &[]);
        let stderr = text(&out.stderr);
        assert!(
            !out.status.success(),
            "{subcommand} went ahead: {}",
            text(&out.stdout)
        );
        assert!(stderr.contains("is masked"), "{stderr}");
        assert!(stderr.contains("systemctl --user unmask"), "{stderr}");
        assert_eq!(
            std::fs::read_link(sandbox.unit()).unwrap(),
            PathBuf::from("/dev/null")
        );
    }
    assert!(sandbox.calls().is_empty(), "{:?}", sandbox.calls());
}

/// Scenario: In an isolated home, make the unit's path a link to a unit file kept elsewhere, then run `dot-agent-deck daemon install` and `daemon uninstall`. Each fails naming the link's target, the link and the target stay as they were and `systemctl` is never called.
#[spec("daemon/service/019")]
#[test]
fn daemon_service_019_a_linked_unit_file_is_left_alone() {
    let sandbox = Sandbox::new();
    let target = sandbox.root.join("dotfiles/dot-agent-deck.service");
    let before = write_unit(&target, &sandbox.installed_binary());
    std::fs::create_dir_all(sandbox.unit().parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, sandbox.unit()).unwrap();
    for subcommand in ["install", "uninstall"] {
        let out = sandbox.run(subcommand, false, &[]);
        let stderr = text(&out.stderr);
        assert!(
            !out.status.success(),
            "{subcommand} went ahead: {}",
            text(&out.stdout)
        );
        assert!(stderr.contains(&target.display().to_string()), "{stderr}");
        assert_eq!(std::fs::read_link(sandbox.unit()).unwrap(), target);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), before);
    }
    assert!(sandbox.calls().is_empty(), "{:?}", sandbox.calls());
}

/// Scenario: In an isolated home with no unit at the deck's path, have the stand-in `systemctl` report the service as masked, then run `dot-agent-deck daemon install`. It fails saying the service is masked, writes no unit and asks `systemctl` to enable nothing.
#[spec("daemon/service/020")]
#[test]
fn daemon_service_020_install_leaves_a_mask_held_elsewhere() {
    let sandbox = Sandbox::new();
    let out = sandbox.run("install", false, &[("STUB_LOAD_STATE", "masked")]);
    let stderr = text(&out.stderr);
    assert!(!out.status.success(), "{}", text(&out.stdout));
    assert!(stderr.contains("is masked"), "{stderr}");
    assert!(!sandbox.unit().exists(), "a unit was written anyway");
    let calls = sandbox.calls();
    assert!(!calls.iter().any(|c| c.contains("enable")), "{calls:?}");
}

/// A drop-in named `name` holding `body`, and its path.
fn write_drop_in(sandbox: &Sandbox, name: &str, body: &str) -> PathBuf {
    let dir = sandbox.unit().with_extension("service.d");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    path
}

/// Scenario: In an isolated home, have the stand-in `systemctl` report a drop-in that only sets environment and restart settings, and run `dot-agent-deck daemon install`, which enables the service. Then add a drop-in whose `ExecStart` runs another program and install again: it fails naming that file and program, without enabling or starting anything.
#[spec("daemon/service/021")]
#[test]
fn daemon_service_021_install_does_not_start_a_drop_ins_other_program() {
    let sandbox = Sandbox::new();
    let harmless = write_drop_in(
        &sandbox,
        "env.conf",
        "[Service]\nEnvironment=A=1\nRestart=always\n",
    );
    let out = sandbox.run(
        "install",
        true,
        &[("STUB_DROP_INS", harmless.to_str().unwrap())],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));

    let other = another_program(&sandbox);
    let replacing = write_drop_in(
        &sandbox,
        "run.conf",
        &format!("[Service]\nExecStart=\nExecStart={}\n", other.display()),
    );
    let before = sandbox.calls().len();
    let drop_ins = format!("{} {}", harmless.display(), replacing.display());
    let out = sandbox.run("install", false, &[("STUB_DROP_INS", &drop_ins)]);
    let stderr = text(&out.stderr);
    assert!(!out.status.success(), "{}", text(&out.stdout));
    assert!(
        stderr.contains(&replacing.display().to_string()),
        "{stderr}"
    );
    assert!(stderr.contains(&other.display().to_string()), "{stderr}");
    let calls = sandbox.calls().split_off(before);
    assert!(
        !calls
            .iter()
            .any(|c| c.contains("enable") || c.contains("--user start")),
        "{calls:?}"
    );
}

/// Scenario: Install the unit, have the stand-in `systemctl` report a drop-in whose `ExecStart` runs another program and the service as active, then run `dot-agent-deck daemon uninstall`. The unit is removed, the drop-in stays, and the output names the drop-in and says what is running may not be the deck's daemon instead of calling it that.
#[spec("daemon/service/022")]
#[test]
fn daemon_service_022_uninstall_does_not_call_a_drop_ins_program_the_daemon() {
    let sandbox = Sandbox::new();
    assert!(sandbox.run("install", true, &[]).status.success());
    let other = another_program(&sandbox);
    let replacing = write_drop_in(
        &sandbox,
        "run.conf",
        &format!("[Service]\nExecStart=\nExecStart={}\n", other.display()),
    );
    let out = sandbox.run(
        "uninstall",
        true,
        &[("STUB_DROP_INS", replacing.to_str().unwrap())],
    );
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!sandbox.unit().exists(), "the unit file is still there");
    assert!(replacing.exists());
    assert!(
        stdout.contains(&replacing.display().to_string()),
        "{stdout}"
    );
    assert!(stdout.contains("may not be the deck's daemon"), "{stdout}");
    assert_warns_before_stopping(&stdout);
    assert!(
        !stdout.contains("the daemon the service started"),
        "{stdout}"
    );
    assert_never_stops(&sandbox.calls());
}

/// Scenario: In an isolated home, have the stand-in `systemctl` report the service as active and a drop-in whose `ExecStart` runs another program, and run `dot-agent-deck daemon install`: it fails saying what is running has to be stopped, and what stopping costs. Take the drop-in away and install again while the service is still active and no daemon answers: the output says so and that it has to be stopped.
#[spec("daemon/service/023")]
#[test]
fn daemon_service_023_install_says_the_running_program_must_be_stopped() {
    let sandbox = Sandbox::new();
    let other = another_program(&sandbox);
    let replacing = write_drop_in(
        &sandbox,
        "run.conf",
        &format!("[Service]\nExecStart=\nExecStart={}\n", other.display()),
    );
    let out = sandbox.run(
        "install",
        true,
        &[("STUB_DROP_INS", replacing.to_str().unwrap())],
    );
    let stderr = text(&out.stderr);
    assert!(!out.status.success(), "{}", text(&out.stdout));
    assert!(stderr.contains("is running now"), "{stderr}");
    assert_warns_before_stopping(&stderr);

    std::fs::remove_file(&replacing).unwrap();
    let out = sandbox.run("install", true, &[]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(stdout.contains("no daemon answers"), "{stdout}");
    assert_warns_before_stopping(&stdout);
    assert_never_stops(&sandbox.calls());
}

/// Scenario: In an isolated home, have the stand-in `systemctl` fail the query for the service's drop-ins. `dot-agent-deck daemon install` fails without enabling anything; `daemon uninstall`, with the service active, removes the unit and says what is running may not be the deck's daemon.
#[spec("daemon/service/024")]
#[test]
fn daemon_service_024_a_failed_drop_in_query_is_not_no_drop_ins() {
    let sandbox = Sandbox::new();
    let failing = [("STUB_DROP_INS_FAIL", "1")];
    let out = sandbox.run("install", false, &failing);
    let stderr = text(&out.stderr);
    assert!(!out.status.success(), "{}", text(&out.stdout));
    assert!(stderr.contains("DropInPaths"), "{stderr}");
    let calls = sandbox.calls();
    assert!(!calls.iter().any(|c| c.contains("enable")), "{calls:?}");

    let out = sandbox.run("uninstall", true, &failing);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!sandbox.unit().exists(), "the unit file is still there");
    assert!(stdout.contains("could not be checked"), "{stdout}");
    assert!(
        !stdout.contains("the daemon the service started"),
        "{stdout}"
    );
    assert_warns_before_stopping(&stdout);
    assert_never_stops(&sandbox.calls());
}

/// Scenario: Have the stand-in `systemctl` report the service as masked by a file in `/etc/systemd/user`, then run `dot-agent-deck daemon install`. It fails naming that file and the `--global` command, and does not suggest `systemctl --user unmask`, which cannot remove it.
#[spec("daemon/service/025")]
#[test]
fn daemon_service_025_a_system_wide_mask_is_named_with_a_command_that_removes_it() {
    let sandbox = Sandbox::new();
    let mask = "/etc/systemd/user/dot-agent-deck.service";
    let out = sandbox.run(
        "install",
        false,
        &[("STUB_LOAD_STATE", "masked"), ("STUB_FRAGMENT", mask)],
    );
    let stderr = text(&out.stderr);
    assert!(!out.status.success(), "{}", text(&out.stdout));
    assert!(stderr.contains(mask), "{stderr}");
    assert!(
        stderr.contains("sudo systemctl --global unmask"),
        "{stderr}"
    );
    assert!(!stderr.contains("systemctl --user unmask"), "{stderr}");
    assert!(!sandbox.unit().exists(), "a unit was written anyway");
}
