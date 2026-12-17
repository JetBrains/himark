// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The catalog's lifetime semantics over THE one store: records are
//! reached by their own session, disposal retracts everything a
//! session's row names, and the batch-tail sweep collects all-empty
//! sessions — unless a live window holds them.

use imba::store::Store;

use super::state::{Hosts, WindowGrip};
use ahp_chat::chats::Chats;
use ahp_wire::client::{ChatUri, HostId, SessionUri};

fn session(uri: &str) -> ahp_wire::SessionId {
    ahp_wire::SessionId {
        host: HostId::LOCAL,
        session: SessionUri::new(uri),
    }
}

fn store() -> Store {
    let mut store = Store::new();
    store.put(Hosts::default());
    store
}

/// Mint a chat into ITS session's collection — the mint door is the
/// one catalog consult; the record carries the collection id after.
fn put(store: &mut Store, session: &ahp_wire::SessionId, chat: &str) -> ChatUri {
    let uri = ChatUri::new(chat);
    let chats = Hosts::ensure_state(store, session).chats();
    let panel = ahp_chat::chat::ChatPanel::new(
        store,
        ::editor::test_document::test_ui(),
        session.host,
        session.session.clone(),
        chats,
        uri.clone(),
        Chats::catalog(store, chats).unwrap_or_else(ahp_chat::chats::Catalog::noop),
    );
    Chats::put(store, chats, uri.clone(), panel);
    uri
}

/// The cold read a test takes: session → collection → record.
fn chat_in(store: &Store, session: &ahp_wire::SessionId, uri: &ChatUri) -> bool {
    Hosts::state(store, session)
        .and_then(|state| Chats::chat_ref(store, state.chats(), uri))
        .is_some()
}

fn list_in(store: &Store, session: &ahp_wire::SessionId) -> Vec<ChatUri> {
    Hosts::state(store, session)
        .map(|state| Chats::list(store, state.chats()))
        .unwrap_or_default()
}

/// A chat is reached by its OWN session, whatever else a batch
/// touches — the pane road, whenever the window is not on the chat's
/// session, still finds the one record.
#[test]
fn a_chat_is_reached_by_its_own_session() {
    let mut store = store();
    let home = session("s-a");

    let uri = put(&mut store, &home, "chat:1");
    put(&mut store, &session("s-b"), "chat:other");

    assert!(
        chat_in(&store, &home, &uri),
        "the record is found by its own address"
    );
}

#[test]
fn a_sessions_chats_are_its_own() {
    let mut store = store();
    let a = session("s-a");
    let b = session("s-b");

    let mine = put(&mut store, &a, "chat:a");
    let theirs = put(&mut store, &b, "chat:b");

    assert_eq!(list_in(&store, &a), vec![mine]);
    assert_eq!(list_in(&store, &b), vec![theirs]);
}

/// The batch-tail sweep collects a session whose every collection
/// EMPTIED — and spares one a live window holds.
#[test]
fn the_sweep_collects_all_empty_sessions_unless_a_window_holds_them() {
    let mut store = store();
    let empty = session("s-empty");
    let held = session("s-held");

    // Both held content, so both are subject to the sweep: a row is
    // garbage when what it held goes away.
    put(&mut store, &empty, "chat:gone");
    put(&mut store, &held, "chat:gone");
    Hosts::sweep_empty(&mut store);
    for scope in [&empty, &held] {
        let chats = Hosts::ensure_state(&mut store, scope).chats();
        store.retract(chats);
    }

    let kept = held.clone();
    store.put(WindowGrip(std::sync::Arc::new(move |_, scope| {
        *scope == kept
    })));

    Hosts::sweep_empty(&mut store);

    assert!(
        Hosts::state(&store, &empty).is_none(),
        "the all-empty session left the catalog"
    );
    assert!(
        Hosts::state(&store, &held).is_some(),
        "a held session is not garbage, however empty"
    );
}

/// A NEWBORN row is empty because nothing landed in it yet, not
/// because its content went away — and the sweep runs between the
/// mint and the fill (every guard drop, every window transaction,
/// every batch tail). Collecting it there would pull the ids out from
/// under the caller mid-setup: the mint door hands back a row whose
/// collections are already retracted, and the fill lands in a
/// collection nothing can reach.
#[test]
fn the_sweep_spares_a_row_that_has_not_been_filled_yet() {
    let mut store = store();
    let fresh = session("s-fresh");

    let chats = Hosts::ensure_state(&mut store, &fresh).chats();
    Hosts::sweep_empty(&mut store);

    assert!(
        Hosts::state(&store, &fresh).is_some(),
        "the newborn row survives the sweep that lands before its content"
    );

    let uri = put(&mut store, &fresh, "chat:1");
    assert_eq!(
        Hosts::ensure_state(&mut store, &fresh).chats(),
        chats,
        "and it is the SAME row — the ids the caller took still name it"
    );
    Hosts::sweep_empty(&mut store);
    assert!(chat_in(&store, &fresh, &uri), "the fill stuck");
}

/// The session is the LIFETIME of its chats.
#[test]
fn letting_a_session_go_takes_its_chats() {
    let mut store = store();
    let home = session("s-a");

    let uri = put(&mut store, &home, "chat:1");
    Hosts::dispose_state(&mut store, &home);

    assert!(!chat_in(&store, &home, &uri));
    assert!(list_in(&store, &home).is_empty());
}

/// Disposal is the whole ceremony: the session row leaves `Hosts`
/// and every entity that the SESSION owns retracts from the table —
/// nothing session-scoped can outlive its session
/// (docs/entities.md step 2). The documents, the change sets and
/// the history are the host's: they stay until the host is retired
/// (docs/ahp/host-and-session.md).
#[test]
fn disposal_retracts_every_session_entity() {
    let mut store = store();
    let home = session("s-a");

    put(&mut store, &home, "chat:1");
    let row = Hosts::ensure_state(&mut store, &home);
    store.update_entity(row.recents, |_recents: &mut recents::RecentLocations| {});
    store.update_entity(row.trees, |_trees| {});
    store.update_entity(row.terminals, |_terminals| {});

    assert!(Hosts::state(&store, &home).is_some(), "the row is live");
    Hosts::dispose_state(&mut store, &home);

    assert!(Hosts::state(&store, &home).is_none(), "the row is gone");
    assert!(store.entity(row.chats).is_none());
    assert!(store.entity(row.trees).is_none());
    assert!(store.entity(row.recents).is_none());
    assert!(store.entity(row.comments).is_none());
    assert!(store.entity(row.terminals).is_none());
    assert!(store.entity(row.scratch_names).is_none());
    assert!(
        store.entity(row.changes).is_some() && store.entity(row.history).is_some(),
        "the change sets and the history are the host's"
    );

    // And the sweep resurrects nothing.
    Hosts::sweep_empty(&mut store);
    assert!(Hosts::state(&store, &home).is_none());

    // The host goes: what it owned goes with it.
    Hosts::retire(&mut store, home.host);
    assert!(store.entity(row.changes).is_none());
    assert!(store.entity(row.history).is_none());
    assert!(store.entity(row.changes_wire).is_none());
    assert!(store.entity(row.history_wire).is_none());
    assert!(store.entity(row.diagnostics_wire).is_none());
}

/// One host, one row: two rows that answer the same identity are the
/// same host by two roads. The designated LOCAL row always stays;
/// otherwise the newcomer leaves. The retired row's hook fires, the
/// generation moves, and a row with no identity is nobody's twin.
#[test]
fn a_second_row_with_the_same_identity_is_retired() {
    use super::agents::Agents;
    use super::state::HostRetiredHooks;
    let mut store = store();
    let socket = HostId::LOCAL;
    let tailnet = HostId::from_raw(7);
    let other = HostId::from_raw(9);
    Agents::seed(&mut store, socket, "himark Agent Host");
    Agents::seed(&mut store, tailnet, "andreys-macbook-pro");
    Agents::seed(&mut store, other, "studio");
    store.put(ahp_wire::client::LocalHost(Some(socket)));
    let retired = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    {
        let retired = retired.clone();
        HostRetiredHooks::install(
            &mut store,
            std::sync::Arc::new(move |_store, id, _identity| retired.lock().expect("log").push(id)),
        );
    }
    let before = Hosts::generation(&store);

    // The tailnet row answers first, then the socket row answers the
    // same id: the socket row is local, so the TAILNET row goes.
    Agents::set_identity(&mut store, tailnet, None, None, Some("abc".to_owned()));
    assert_eq!(Hosts::retire_duplicate(&mut store, tailnet), None);
    Agents::set_identity(&mut store, socket, None, None, Some("abc".to_owned()));
    assert_eq!(Hosts::retire_duplicate(&mut store, socket), Some(tailnet));
    let ids: Vec<HostId> = Hosts::list(&store).into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, vec![socket, other]);
    assert_eq!(*retired.lock().expect("log"), vec![tailnet]);
    assert!(Hosts::generation(&store) > before);

    // A newcomer twinning a CONNECTED non-local row leaves itself.
    Agents::set_identity(&mut store, other, None, None, Some("xyz".to_owned()));
    Agents::set_status(&mut store, other, super::state::HostStatus::Connected);
    let late = HostId::from_raw(11);
    Agents::seed(&mut store, late, "studio again");
    Agents::set_identity(&mut store, late, None, None, Some("xyz".to_owned()));
    assert_eq!(Hosts::retire_duplicate(&mut store, late), Some(late));
    assert!(Hosts::host(&store, other).is_some());
    assert!(Hosts::host(&store, late).is_none());

    // …but a twin whose link is down is the dead road: the newcomer
    // has just answered, so the twin goes.
    Agents::set_status(&mut store, other, super::state::HostStatus::Reconnecting);
    let renamed = HostId::from_raw(12);
    Agents::seed(&mut store, renamed, "studio-1");
    Agents::set_identity(&mut store, renamed, None, None, Some("xyz".to_owned()));
    assert_eq!(Hosts::retire_duplicate(&mut store, renamed), Some(other));
    assert!(Hosts::host(&store, renamed).is_some());

    // No identity, no twin.
    let mute = HostId::from_raw(13);
    Agents::seed(&mut store, mute, "VS Code Agent Host");
    assert_eq!(Hosts::retire_duplicate(&mut store, mute), None);
}

/// A session's change notification carries any part of its summary:
/// the provider, the origin and the meta merge like the rest.
#[test]
fn a_changed_session_merges_its_provider_origin_and_meta() {
    use super::agents::Agents;
    let mut store = store();
    let host = HostId::from_raw(3);
    Agents::seed(&mut store, host, "studio");
    let summary: ahp_types::state::SessionSummary = serde_json::from_value(serde_json::json!({
        "provider": "claude",
        "title": "a session",
        "status": 1,
        "resource": "ahp-session:/s1",
        "createdAt": "2026-12-12T00:00:00Z",
        "modifiedAt": "2026-12-12T00:00:00Z",
    }))
    .expect("a summary");
    Agents::add_sessions(&mut store, host, vec![summary], true);

    let origin = ahp_types::state::SessionOrigin::Unknown(serde_json::json!({ "kind": "fork" }));
    let meta: serde_json::Map<String, serde_json::Value> =
        std::iter::once(("pinned".to_owned(), serde_json::json!(true))).collect();
    Agents::apply_event(
        &mut store,
        host,
        ahp_wire::client::ServerEvent::SessionChanged {
            session: SessionUri::new("ahp-session:/s1"),
            changes: ahp_types::notifications::PartialSessionSummary {
                provider: Some("codex".to_owned()),
                origin: Some(origin.clone()),
                meta: Some(meta.clone()),
                ..Default::default()
            },
        },
    );

    let held = Hosts::host(&store, host).expect("the host");
    let merged = held
        .summary(&SessionUri::new("ahp-session:/s1"))
        .expect("the summary");
    assert_eq!(merged.provider, "codex");
    assert_eq!(merged.origin, Some(origin));
    assert_eq!(merged.meta, Some(meta));
    assert_eq!(
        merged.title, "a session",
        "what the change did not name stays"
    );
}

#[test]
fn the_sessions_list_is_ordered_and_keyed_and_stamped_by_its_writes() {
    use super::agents::Agents;
    let mut store = store();
    let host = HostId::from_raw(4);
    Agents::seed(&mut store, host, "studio");
    let summary = |uri: &str, title: &str| -> ahp_types::state::SessionSummary {
        serde_json::from_value(serde_json::json!({
            "provider": "claude",
            "title": title,
            "status": 1,
            "resource": uri,
            "createdAt": "2026-12-12T00:00:00Z",
            "modifiedAt": "2026-12-12T00:00:00Z",
        }))
        .expect("a summary")
    };
    let held = |store: &Store| Hosts::host(store, host).expect("the host");
    let titles = |store: &Store| -> Vec<String> {
        held(store)
            .sessions()
            .map(|summary| summary.title.clone())
            .collect()
    };
    let uri = |raw: &str| SessionUri::new(raw);

    Agents::add_sessions(
        &mut store,
        host,
        vec![summary("s:/1", "one"), summary("s:/2", "two")],
        true,
    );
    Agents::add_sessions(&mut store, host, vec![summary("s:/3", "three")], false);
    assert_eq!(titles(&store), ["one", "two", "three"]);
    assert_eq!(held(&store).session_count(), 3);
    assert_eq!(
        held(&store)
            .session_at(2)
            .map(|summary| summary.title.as_str()),
        Some("three")
    );
    assert_eq!(
        held(&store)
            .summary(&uri("s:/2"))
            .map(|summary| summary.title.as_str()),
        Some("two"),
        "a summary is found by its key"
    );

    // A change that carries no new stamp merges where the session
    // stands; one that does moves it to the head.
    let listed = held(&store).sessions_revision();
    let shown = (held(&store).revision(), Hosts::generation(&store));
    let changed = |store: &mut Store, session: &str, changes| {
        Agents::apply_event(
            store,
            host,
            ahp_wire::client::ServerEvent::SessionChanged {
                session: SessionUri::new(session),
                changes,
            },
        )
    };
    changed(
        &mut store,
        "s:/2",
        ahp_types::notifications::PartialSessionSummary {
            title: Some("two!".to_owned()),
            ..Default::default()
        },
    );
    assert_eq!(titles(&store), ["one", "two!", "three"]);
    changed(
        &mut store,
        "s:/3",
        ahp_types::notifications::PartialSessionSummary {
            modified_at: Some("2026-12-13T00:00:00Z".to_owned()),
            ..Default::default()
        },
    );
    assert_eq!(titles(&store), ["three", "one", "two!"]);
    Agents::apply_event(
        &mut store,
        host,
        ahp_wire::client::ServerEvent::SessionAdded(summary("s:/1", "one again")),
    );
    assert_eq!(
        titles(&store),
        ["one again", "three", "two!"],
        "added leads, once"
    );
    Agents::apply_event(
        &mut store,
        host,
        ahp_wire::client::ServerEvent::SessionRemoved(uri("s:/3")),
    );
    assert_eq!(titles(&store), ["one again", "two!"]);
    assert!(held(&store).summary(&uri("s:/3")).is_none());
    assert_eq!(held(&store).session_count(), 2);

    // The list's stamp moved with its writes; the record's own did
    // not, though the catalog's generation did.
    assert_ne!(held(&store).sessions_revision(), listed);
    assert_eq!(held(&store).revision(), shown.0);
    assert_ne!(Hosts::generation(&store), shown.1);
    let hosts_shown = store.get::<Hosts>().expect("the catalog").revision();

    // A channel is stamped by the write that put it, and leaves both
    // of the host's stamps alone.
    let key = ahp_wire::SessionId {
        host,
        session: uri("s:/1"),
    };
    let listed = held(&store).sessions_revision();
    Agents::set_channel(&mut store, &key, Default::default());
    let first = Agents::channel(&store, &key).expect("the channel").revision;
    Agents::set_channel(&mut store, &key, Default::default());
    let second = Agents::channel(&store, &key).expect("the channel").revision;
    assert_ne!(first, second, "each put is its own stamp");
    assert_eq!(held(&store).sessions_revision(), listed);
    assert_eq!(held(&store).revision(), shown.0);
    assert_eq!(
        store.get::<Hosts>().expect("the catalog").revision(),
        hosts_shown,
        "the hosts list shows nothing new"
    );

    // The record's own fields move its stamp and the catalog's.
    Agents::set_status(&mut store, host, super::state::HostStatus::Connected);
    assert_ne!(held(&store).revision(), shown.0);
    assert_ne!(
        store.get::<Hosts>().expect("the catalog").revision(),
        hosts_shown
    );
    assert_eq!(held(&store).sessions_revision(), listed);
}
