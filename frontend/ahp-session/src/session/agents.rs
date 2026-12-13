// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use super::state::{Host, HostStatus, Hosts};
use ahp_types::notifications::PartialSessionSummary;
use ahp_types::state::{AgentInfo, SessionSummary};
use ahp_wire::client::SessionChannel;
use ahp_wire::client::{HostId, ServerEvent};
use ahp_wire::SessionId;
use imba::store::Store;

#[derive(Clone, Default)]
pub struct Agents {
    latest_turns: rpds::HashTrieMapSync<SessionId, String>,
}

impl Agents {
    pub fn seed(store: &mut Store, server: HostId, name: impl Into<String>) {
        Hosts::ensure_row(store, server, name.into());
    }

    pub fn list(store: &Store) -> Vec<(HostId, Host)> {
        Hosts::list(store)
    }

    pub fn record(store: &Store, server: HostId) -> Option<Host> {
        Hosts::host(store, server)
    }

    fn update_record(store: &mut Store, server: HostId, mutate: impl FnOnce(&mut Host)) {
        Hosts::update(store, server, mutate);
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn set_status(store: &mut Store, server: HostId, status: HostStatus) {
        Self::update_record(store, server, |record| {
            record.status = status;
            record.touched();
        });
    }

    pub(crate) fn set_agents(store: &mut Store, server: HostId, agents: Vec<AgentInfo>) {
        Self::update_record(store, server, |record| {
            record.agents = agents.into_iter().collect();
            record.touched();
        });
    }

    /// Who the host says it is, as the connect answered it. A host
    /// that says nothing keeps what it had (a reconnect never blanks
    /// a heading).
    pub fn set_identity(
        store: &mut Store,
        server: HostId,
        machine: Option<String>,
        os: Option<String>,
        identity: Option<String>,
    ) {
        Self::update_record(store, server, |record| {
            if machine.is_some() {
                record.machine = machine.clone();
            }
            if os.is_some() {
                record.os = os.clone();
            }
            if identity.is_some() {
                record.identity = identity.clone();
            }
            record.touched();
        });
    }

    /// The host's suggested browse root, as the connect answered it.
    pub(crate) fn set_home(store: &mut Store, server: HostId, home: Option<String>) {
        Self::update_record(store, server, |record| {
            record.home = home.clone();
            record.touched();
        });
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn add_sessions(
        store: &mut Store,
        server: HostId,
        sessions: Vec<SessionSummary>,
        first: bool,
    ) {
        Self::update_record(store, server, |record| {
            record.sessions_listed(sessions, first);
        });
    }

    pub(crate) fn apply_event(store: &mut Store, server: HostId, event: ServerEvent) {
        match event {
            ServerEvent::SessionAdded(summary) => {
                Self::update_record(store, server, |record| record.session_added(summary));
            }
            ServerEvent::SessionRemoved(session) => {
                Self::update_record(store, server, |record| {
                    record.session_removed(&session);
                    record.states.remove_mut(&session);
                });
                // The session is the LIFETIME of its session: the row
                // goes, and every entity it named retracts with it.
                crate::session::state::Hosts::dispose_state(
                    store,
                    &ahp_wire::SessionId {
                        host: server,
                        session,
                    },
                );
            }
            ServerEvent::SessionChanged { session, changes } => {
                Self::update_record(store, server, |record| {
                    record.session_changed(&session, changes.modified_at.is_some(), |summary| {
                        merge_summary(summary, &changes)
                    });
                });
            }
            ServerEvent::AgentsChanged(agents) => Self::set_agents(store, server, agents),
        }
    }

    pub fn note_turn(
        store: &mut Store,
        server: HostId,
        chat: &ahp_wire::client::ChatUri,
        turn: &str,
    ) {
        let session = Hosts::host(store, server).and_then(|host| {
            host.states
                .iter()
                .find(|(_, channel)| {
                    channel
                        .chats
                        .iter()
                        .any(|summary| summary.resource == chat.as_str())
                })
                .map(|(session, _)| session.clone())
        });
        let Some(session) = session else {
            return;
        };
        let key = SessionId {
            host: server,
            session,
        };
        store.update::<Agents>(|agents| {
            agents.latest_turns.insert_mut(key, turn.to_owned());
        });
    }

    pub fn latest_turn(store: &Store, key: &SessionId) -> Option<String> {
        store.get::<Agents>()?.latest_turns.get(key).cloned()
    }

    pub fn live_session(store: &Store, workspace: &SessionId) -> Option<SessionId> {
        let live = Hosts::host_ref(store, workspace.host)?
            .states
            .contains_key(&workspace.session);
        live.then(|| workspace.clone())
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn set_channel(store: &mut Store, key: &SessionId, channel: SessionChannel) {
        let session = key.session.clone();
        Self::update_record(store, key.host, |record| {
            record.put_channel(session, channel);
        });
    }

    pub fn channel(store: &Store, key: &SessionId) -> Option<SessionChannel> {
        Hosts::host_ref(store, key.host)?
            .states
            .get(&key.session)
            .cloned()
    }
}

fn merge_summary(summary: &mut SessionSummary, changes: &PartialSessionSummary) {
    if let Some(provider) = &changes.provider {
        summary.provider = provider.clone();
    }
    if let Some(origin) = &changes.origin {
        summary.origin = Some(origin.clone());
    }
    if let Some(meta) = &changes.meta {
        summary.meta = Some(meta.clone());
    }
    if let Some(title) = &changes.title {
        summary.title = title.clone();
    }
    if let Some(status) = changes.status {
        summary.status = status;
    }
    if let Some(activity) = &changes.activity {
        summary.activity = Some(activity.clone());
    }
    if let Some(project) = &changes.project {
        summary.project = Some(project.clone());
    }
    if let Some(directories) = &changes.working_directories {
        summary.working_directories = Some(directories.clone());
    }
    if let Some(annotations) = &changes.annotations {
        summary.annotations = Some(annotations.clone());
    }
    if let Some(modified) = &changes.modified_at {
        summary.modified_at = modified.clone();
    }
    if let Some(changed) = &changes.changes {
        summary.changes = Some(changed.clone());
    }
}
