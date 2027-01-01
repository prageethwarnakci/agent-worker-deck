//! Issue #33: which agents are still waiting on work they handed out, shown as
//! `Observing` over an idle status.
//!
//! A display state only: no [`crate::state::SessionStatus`] says it, so message
//! delivery and the close refusal keep reading the status underneath. The
//! daemon derives the set of agents from its own records
//! ([`crate::agent_pty::AgentPtyRegistry::observing_agents`]): the delegations
//! still being posted and the open tasks of the task ledger, by the
//! orchestrator each reports to, and every live dispatched unit, by its
//! dispatcher. It broadcasts the whole set when a record changes it, and marks
//! each listed [`crate::agent_pty::AgentRecord`] for a client that connects
//! later. Both are additive, so no `PROTOCOL_VERSION` bump: an older client
//! reads the broadcast as `Unknown` and ignores the record's field.
//!
//! The same broadcast carries the other side: the panes of the delegated
//! workers that still owe a report, whose idle card reads `Idle (delegated)`.
//! It is a further optional field, and no record is marked with it: a new
//! subscription gets it from the set sent again after its snapshot.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, broadcast};

use crate::agent_pty::{AgentPtyRegistry, AgentRecord};
use crate::event::BroadcastMsg;

/// Most agents a client keeps from one broadcast.
pub const MAX_OBSERVING_AGENTS: usize = 4096;

/// The payload of [`BroadcastMsg::Observing`]: every agent that is waiting on
/// work it handed out, by agent id. It replaces what a client holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservingAgents {
    #[serde(default)]
    pub agent_ids: Vec<String>,
    /// The panes of the delegated workers that still owe a report. Absent when
    /// there are none, and from a daemon that does not say.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delegated_pane_ids: Vec<String>,
}

impl ObservingAgents {
    /// What a client keeps of a daemon's set: ids spelled as the deck spells
    /// them, at most [`MAX_OBSERVING_AGENTS`] of them.
    pub fn sanitized(mut self) -> Self {
        self.agent_ids
            .retain(|id| crate::agent_pty::is_valid_pane_id_env(id));
        self.agent_ids.truncate(MAX_OBSERVING_AGENTS);
        self.delegated_pane_ids
            .retain(|id| crate::agent_pty::is_valid_pane_id_env(id));
        self.delegated_pane_ids.truncate(MAX_OBSERVING_AGENTS);
        self
    }
}

/// Where the records the set is derived from say they changed.
#[derive(Debug, Default)]
pub struct Changes {
    notify: Notify,
    /// Set by a subscription that took a snapshot, with whether any record in
    /// it was marked: the set is then sent again, changed or not.
    repeat: Mutex<Option<bool>>,
}

impl Changes {
    /// A record the set is derived from changed.
    pub fn changed(&self) {
        self.notify.notify_one();
    }

    /// A new subscription took a snapshot of the agents. A change made between
    /// the records it read and the last set sent would otherwise leave it with
    /// a mark no later broadcast clears, so the current set is sent again.
    pub fn repeat(&self, snapshot_marked_any: bool) {
        {
            let mut repeat = self.repeat.lock().unwrap_or_else(|e| e.into_inner());
            *repeat = Some(repeat.unwrap_or(false) | snapshot_marked_any);
        }
        self.notify.notify_one();
    }

    /// Test seam: whether a change is waiting to be read, taking it.
    #[cfg(test)]
    pub(crate) fn take_wake(&self) -> bool {
        use std::future::Future;
        let notified = std::pin::pin!(self.notify.notified());
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        notified.poll(&mut context).is_ready()
    }

    fn take_repeat(&self) -> Option<bool> {
        self.repeat.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

/// Mark each of `records` whose agent is observing.
pub fn attach_observing(registry: &AgentPtyRegistry, records: &mut [AgentRecord]) {
    let observing = registry.observing_agents();
    for record in records {
        record.observing = observing.contains(&record.id);
    }
}

/// Broadcast the set each time the records change it. `daemon serve` runs it
/// for the daemon's lifetime.
pub async fn run_broadcast(
    registry: Arc<AgentPtyRegistry>,
    event_tx: broadcast::Sender<BroadcastMsg>,
) {
    let changes = Arc::clone(registry.observing_changes());
    let mut sent = (BTreeSet::new(), BTreeSet::new());
    loop {
        changes.notify.notified().await;
        let repeat = changes.take_repeat();
        // Reading takes the inbox's lock, so off the runtime's workers.
        let reader = Arc::clone(&registry);
        let read = tokio::task::spawn_blocking(move || reader.waiting_sets()).await;
        let Ok(sets) = read else {
            tracing::warn!("could not read who is waiting on handed-out work");
            continue;
        };
        let again = repeat.is_some_and(|marked| marked || !sets.0.is_empty() || !sets.1.is_empty());
        if sets != sent || again {
            let _ = event_tx.send(BroadcastMsg::Observing(ObservingAgents {
                agent_ids: sets.0.iter().cloned().collect(),
                delegated_pane_ids: sets.1.iter().cloned().collect(),
            }));
            sent = sets;
        }
    }
}

#[cfg(test)]
mod tests {
    use spec::spec;

    use super::*;
    use crate::state::AppState;

    fn record(observing: bool) -> AgentRecord {
        let mut record: AgentRecord =
            serde_json::from_value(serde_json::json!({"id": "a1", "pane_id_env": "p1"}))
                .expect("a record an older daemon sends");
        assert!(!record.observing, "absent reads as not observing");
        record.observing = observing;
        record
    }

    /// Scenario: A client built before this change reads the new broadcast as an unknown kind and ignores the record's new field; a new client reads an older daemon's record as not observing, and an unmarked record carries no new field.
    #[spec("daemon/observing/011")]
    #[test]
    fn observing_011_older_and_newer_builds_read_each_other() {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum OlderBroadcast {
            WorktreeKept {},
            #[serde(other)]
            Unknown,
        }
        #[derive(Deserialize)]
        struct OlderRecord {
            id: String,
        }

        let sent = serde_json::to_string(&BroadcastMsg::Observing(ObservingAgents {
            agent_ids: vec!["a1".to_string()],
            ..Default::default()
        }))
        .unwrap();
        assert!(matches!(
            serde_json::from_str::<OlderBroadcast>(&sent).unwrap(),
            OlderBroadcast::Unknown
        ));
        assert!(matches!(
            serde_json::from_str::<BroadcastMsg>(&sent).unwrap(),
            BroadcastMsg::Observing(update) if update.agent_ids == ["a1"]
        ));

        let marked = serde_json::to_value(record(true)).unwrap();
        assert_eq!(marked["observing"], serde_json::json!(true));
        let older: OlderRecord = serde_json::from_value(marked).unwrap();
        assert_eq!(older.id, "a1");
        let unmarked = serde_json::to_value(record(false)).unwrap();
        assert!(unmarked.get("observing").is_none(), "{unmarked}");
    }

    /// Scenario: A daemon names the panes of the workers that owe a report beside the waiting agents; a terminal UI holds them until a later broadcast or a fresh listing, a daemon that sends none reads as none, and an empty set adds no field.
    #[spec("daemon/observing/017")]
    #[test]
    fn observing_017_the_owing_panes_travel_as_an_optional_field() {
        let sent: ObservingAgents =
            serde_json::from_str(r#"{"agent_ids":[],"delegated_pane_ids":["p1","not valid!"]}"#)
                .unwrap();
        let mut state = AppState::default();
        state.apply_observing(&sent.sanitized());
        assert_eq!(state.delegated_panes, ["p1".to_string()].into());

        let older: ObservingAgents = serde_json::from_str(r#"{"agent_ids":["a1"]}"#).unwrap();
        assert!(older.delegated_pane_ids.is_empty());
        let unmarked = serde_json::to_value(&older).unwrap();
        assert!(unmarked.get("delegated_pane_ids").is_none(), "{unmarked}");

        state.take_observing(&[record(false)]);
        assert!(state.delegated_panes.is_empty());
    }

    /// Scenario: A terminal UI takes the waiting agents from the listing when it connects, then replaces them with each broadcast.
    #[spec("daemon/observing/012")]
    #[test]
    fn observing_012_a_client_takes_the_listing_then_each_broadcast() {
        let mut state = AppState::default();
        state.take_observing(&[record(true)]);
        assert!(state.observing_agents.contains("a1"));
        state.apply_observing(&ObservingAgents {
            agent_ids: vec!["a2".to_string()],
            ..Default::default()
        });
        assert!(!state.observing_agents.contains("a1"));
        assert!(state.observing_agents.contains("a2"));
        state.take_observing(&[record(false)]);
        assert!(state.observing_agents.is_empty());
    }

    /// The listing path holds ids to the same spelling and count as a broadcast.
    #[test]
    fn take_observing_keeps_only_valid_ids_up_to_the_cap() {
        let marked = |id: &str| {
            let mut record = record(true);
            record.id = id.to_string();
            record
        };
        let mut state = AppState::default();
        state.take_observing(&[marked("a1"), marked("not valid!"), marked("")]);
        assert_eq!(state.observing_agents.len(), 1);
        assert!(state.observing_agents.contains("a1"));

        let many: Vec<AgentRecord> = (0..MAX_OBSERVING_AGENTS + 10)
            .map(|n| marked(&n.to_string()))
            .collect();
        state.take_observing(&many);
        assert_eq!(state.observing_agents.len(), MAX_OBSERVING_AGENTS);
    }
}
