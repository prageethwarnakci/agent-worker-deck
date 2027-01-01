//! Issue #33: each way a job opens and ends, read as the set of agents that
//! are waiting on work they handed out
//! ([`AgentPtyRegistry::observing_agents`]), through the real hub, task ledger
//! and unit records with `cat` stand-ins.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use spec::spec;

use super::dispatch_lifecycle_tests::{eventually, kill_child, spawn_cat};
use super::report_tests::{Team, team};
use super::*;
use crate::dispatched_units::{Dispatcher, EndReason, NewUnit, UnitKind};
use crate::event::{BroadcastMsg, WorkDoneMode};
use crate::inbox::Recipient;
use crate::report_recovery::TaskBinding;

fn set(agents: &[&str]) -> BTreeSet<String> {
    agents.iter().map(|agent| agent.to_string()).collect()
}

fn observing(team: &Team) -> BTreeSet<String> {
    team.registry().observing_agents()
}

fn unit(dispatcher_pane: &str, dispatcher_agent: &str, name: &str) -> NewUnit {
    NewUnit {
        name: name.to_string(),
        worktree: format!("/tmp/{name}").into(),
        branch: format!("unit/{name}"),
        clone_dir: "/tmp/clone".into(),
        existing_dir: false,
        dispatcher: Dispatcher {
            pane_id: dispatcher_pane.to_string(),
            agent_id: dispatcher_agent.to_string(),
        },
        kind: UnitKind::Single {
            pane_id: format!("{name}-pane"),
            agent_id: format!("{name}-agent"),
        },
        dispatched_at_ms: 1,
    }
}

/// Scenario: An orchestrator delegates a task to its worker. It is waiting from the delegation, still after the worker takes the task, and no longer once the worker reports it.
#[spec("daemon/observing/001")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observing_001_a_team_job_is_open_until_the_worker_reports() {
    let team = team("obs001");
    assert_eq!(observing(&team), set(&[]));
    let task = team.delegate("a task");
    assert_eq!(observing(&team), set(&[&team.orch]));
    team.acknowledge();
    assert_eq!(observing(&team), set(&[&team.orch]));
    team.report_task(&task, "done").await;
    assert_eq!(observing(&team), set(&[]));
}

/// Scenario: A delegation is still being posted, as while a `clear = true` worker restarts: the orchestrator is already waiting, and stops if the delegation is abandoned.
#[spec("daemon/observing/002")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observing_002_a_delegation_being_posted_counts() {
    let team = team("obs002");
    let hub = team.registry().inbox();
    let id = hub.mint_delegate_id(&team.worker_pane, Some(&team.orch));
    assert_eq!(observing(&team), set(&[&team.orch]));
    hub.abandon_post(id.as_str());
    assert_eq!(observing(&team), set(&[]));
}

/// Scenario: A worker sends a report that names no task and then exits. The report closes nothing, so the orchestrator goes on waiting until the exit closes the task.
#[spec("daemon/observing/003")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observing_003_a_report_without_a_task_leaves_it_open_until_the_worker_exits() {
    let team = team("obs003");
    team.delegate("a task");
    team.acknowledge();
    team.report(WorkDoneMode::Uncorrelated, "a note").await;
    assert_eq!(observing(&team), set(&[&team.orch]));
    kill_child(team.registry(), &team.worker);
    eventually("the task closes with the worker", || {
        observing(&team).is_empty()
    })
    .await;
}

/// Scenario: A newer task replaces the worker's open one and the orchestrator stays waiting; restarting the worker then supersedes it and the orchestrator waits on nothing.
#[spec("daemon/observing/004")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observing_004_superseding_closes_only_what_it_replaces() {
    let team = team("obs004");
    team.delegate("a task");
    team.delegate("its replacement");
    assert_eq!(observing(&team), set(&[&team.orch]));
    team.registry()
        .inbox()
        .supersede_delegates_to(&team.worker_pane);
    assert_eq!(observing(&team), set(&[]));
}

/// Scenario: An orchestrator has a task open with each of two workers. It goes on waiting when the first reports and stops when the second does.
#[spec("daemon/observing/005")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observing_005_the_last_of_two_reports_ends_the_wait() {
    let mut team = team("obs005");
    let second_pane = "obs005-reviewer".to_string();
    let second = spawn_cat(team.registry(), &second_pane);
    team.state
        .pane_role_map
        .insert(second_pane.clone(), "reviewer".to_string());
    let identity = team.state.pane_orchestration_map[&team.worker_pane].clone();
    team.state
        .pane_orchestration_map
        .insert(second_pane.clone(), identity);
    let first_task = team.delegate("a task");
    team.delegate_to(&second_pane, &second, "another task");
    team.acknowledge();
    team.report_task(&first_task, "done").await;
    assert_eq!(observing(&team), set(&[&team.orch]));
    team.registry().inbox().supersede_delegates_to(&second_pane);
    assert_eq!(observing(&team), set(&[]));
}

/// Scenario: A task carried over a daemon restart names no orchestrator until that agent comes back and adopts it.
#[spec("daemon/observing/006")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observing_006_a_carried_over_task_counts_once_adopted() {
    let team = team("obs006");
    let hub = team.registry().inbox();
    assert!(hub.carry_over_task(
        "task-carried",
        TaskBinding {
            worker_pane: team.worker_pane.clone(),
            worker_agent: team.worker.clone(),
            instance: Some(team.instance.clone()),
            role: "coder".to_string(),
            orchestrator: None,
            arm_id: None,
            seq: None,
        },
        &|| true,
    ));
    assert_eq!(observing(&team), set(&[]));
    assert!(hub.adopt_task_orchestrator(
        "task-carried",
        &team.worker_pane,
        &team.worker,
        Recipient::bound(&team.orch_pane, &team.orch),
    ));
    assert_eq!(observing(&team), set(&[&team.orch]));
}

/// Scenario: An agent dispatches a separate unit. It is waiting while the unit runs, still after the unit reports or its process exits, and no longer once the unit is closed.
#[spec("daemon/observing/007")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observing_007_a_unit_is_open_until_it_is_closed() {
    let registry = AgentPtyRegistry::new();
    let id = registry.dispatched_units().register(unit("p", "a1", "one"));
    assert_eq!(registry.observing_agents(), set(&["a1"]));
    registry.dispatched_units().mark_completed_unit(&id, 2);
    assert_eq!(registry.observing_agents(), set(&["a1"]));
    registry.dispatched_units().note_exited(&id);
    assert_eq!(registry.observing_agents(), set(&["a1"]));
    registry
        .dispatched_units()
        .end(&id, EndReason::ClosedByVerb, 3);
    assert_eq!(registry.observing_agents(), set(&[]));
}

/// Scenario: A unit carried over with no dispatcher counts for nobody until the dispatcher's successor adopts it.
#[spec("daemon/observing/008")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observing_008_a_carried_over_unit_counts_once_adopted() {
    let registry = AgentPtyRegistry::new();
    assert!(
        registry
            .dispatched_units()
            .carry_over("u-old-1", unit("", "", "old"))
    );
    assert_eq!(registry.observing_agents(), set(&[]));
    assert!(registry.dispatched_units().adopt_dispatcher(
        "u-old-1",
        Dispatcher {
            pane_id: "p".to_string(),
            agent_id: "a2".to_string(),
        },
    ));
    assert_eq!(registry.observing_agents(), set(&["a2"]));
}

/// Scenario: A worker is delegated a task and takes it. Its pane owes a report from the delegation until the report is in, and the broadcast names the pane for that long.
#[spec("daemon/observing/018")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observing_018_the_workers_pane_owes_a_report_until_it_is_in() {
    let team = team("obs018");
    let owing = || team.registry().waiting_sets().1;
    assert_eq!(owing(), set(&[]));
    let task = team.delegate("a task");
    assert_eq!(owing(), set(&[&team.worker_pane]));
    team.acknowledge();
    assert_eq!(owing(), set(&[&team.worker_pane]));

    let (tx, mut rx) = tokio::sync::broadcast::channel(64);
    let broadcaster = tokio::spawn(crate::observing::run_broadcast(
        Arc::clone(team.registry()),
        tx,
    ));
    assert_eq!(
        next_update(&mut rx).await.delegated_pane_ids,
        std::slice::from_ref(&team.worker_pane)
    );
    team.report_task(&task, "done").await;
    assert!(next_update(&mut rx).await.delegated_pane_ids.is_empty());
    assert_eq!(owing(), set(&[]));
    broadcaster.abort();
}

async fn next_set(rx: &mut tokio::sync::broadcast::Receiver<BroadcastMsg>) -> Vec<String> {
    next_update(rx).await.agent_ids
}

async fn next_update(
    rx: &mut tokio::sync::broadcast::Receiver<BroadcastMsg>,
) -> crate::observing::ObservingAgents {
    let received = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(BroadcastMsg::Observing(update)) = rx.recv().await {
                return update;
            }
        }
    })
    .await;
    received.expect("an observing broadcast")
}

/// Scenario: The daemon broadcasts the waiting agents each time a team job or a unit changes them, and sends the set again for a new subscription that saw a marked record.
#[spec("daemon/observing/009")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observing_009_each_change_of_the_set_is_broadcast() {
    let team = team("obs009");
    let (tx, mut rx) = tokio::sync::broadcast::channel(64);
    let broadcaster = tokio::spawn(crate::observing::run_broadcast(
        Arc::clone(team.registry()),
        tx,
    ));
    let task = team.delegate("a task");
    assert_eq!(next_set(&mut rx).await, vec![team.orch.clone()]);
    let unit_id = team
        .registry()
        .dispatched_units()
        .register(unit("p", "zz-dispatcher", "one"));
    assert_eq!(
        next_set(&mut rx).await,
        vec![team.orch.clone(), "zz-dispatcher".to_string()]
    );
    team.acknowledge();
    team.report_task(&task, "done").await;
    assert_eq!(next_set(&mut rx).await, vec!["zz-dispatcher".to_string()]);
    team.registry().observing_changes().repeat(false);
    assert_eq!(next_set(&mut rx).await, vec!["zz-dispatcher".to_string()]);
    team.registry()
        .dispatched_units()
        .end(&unit_id, EndReason::ClosedByVerb, 2);
    assert_eq!(next_set(&mut rx).await, Vec::<String>::new());
    broadcaster.abort();
}
