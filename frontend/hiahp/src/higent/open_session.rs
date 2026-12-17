// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use ahp_wire::client::HostId;
use ahp_wire::client::SessionUri;
use ahp_wire::effects::SubscribeSessionEffect;
use ahp_wire::SessionId;
use himark::commands::HimarkCommand;
use imba::effect::AnyEffect;
use imba::store::Store;

/// ⌘N: a NEW SESSION is a regular chat. The session is created
/// immediately — inheriting the current session's host, folders and
/// agent config when one is showing — and the landing fronts the
/// ordinary chat panel on it; the first message is a normal send.
/// Model, effort and permission mode live in the session toolbar,
/// folders in the add-folder road; `Hosts::sweep_empty` reaps a
/// session that never gets a word. (This replaced the composer
/// form — new_session.rs, 2.4k lines — 2026-10-10.)
pub struct CreateHeadless {
    pub host: Option<HostId>,
}

impl imba::command::DynamicOnceCommand for CreateHeadless {
    fn perform(
        self: Box<Self>,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
    ) {
        create(store, self.host, None, Vec::new(), None, fx);
    }
}

/// What a headless entry answers whoever asked for it, once: the
/// session it entered, or why it entered none.
pub type Entered = Box<dyn FnOnce(&mut Store, Result<SessionId, String>) + Send + Sync>;

fn answer(store: &mut Store, entered: Option<Entered>, result: Result<SessionId, String>) {
    if let Some(entered) = entered {
        entered(store, result);
    }
}

/// Create a session on `host` (or the local default) for `provider`
/// over `folders` (the host's directory uris), then enter it.
pub fn create(
    store: &mut Store,
    host: Option<HostId>,
    provider: Option<String>,
    folders: Vec<String>,
    entered: Option<Entered>,
    fx: &mut imba::command::Fx<'_>,
) {
    let host = host.or_else(|| {
        store
            .get::<ahp_wire::client::LocalHost>()
            .and_then(|local| local.0)
    });
    let seat = host.and_then(|host| Some((host, ahp_wire::client::Servers::client(store, host)?)));
    match seat {
        Some((host, client)) => {
            fx.push(
                AnyEffect::new(ahp_wire::effects::CreateSessionEffect {
                    client: client.session.clone(),
                    working_directories: folders,
                    options: ahp_wire::client::SessionOptions {
                        provider,
                        config: None,
                        model: None,
                    },
                })
                .map(move |result| match result {
                    Ok(session) => imba::command::Verb::once(Enter {
                        server: host,
                        session,
                        entered,
                    }),
                    Err(error) => imba::command::Verb::once(HeadlessFailed { error, entered }),
                }),
            );
        }
        None => {
            eprintln!("[new-session] no registered host to create on: {host:?}");
            answer(
                store,
                entered,
                Err("there is no registered host to create a session on".to_owned()),
            );
        }
    }
}

/// The HEADLESS session entry — subscribe, adopt, ensure the
/// wires, relaunch the poll. No window switches, no chat opens:
/// the shell mounts the session's views itself.
pub struct EnterHeadless {
    pub server: HostId,
    pub session: SessionUri,
}

impl imba::command::DynamicOnceCommand for EnterHeadless {
    fn perform(
        self: Box<Self>,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
    ) {
        enter(store, self.server, self.session, None, fx);
    }
}

/// `EnterHeadless` with someone waiting for the answer.
struct Enter {
    server: HostId,
    session: SessionUri,
    entered: Option<Entered>,
}

impl imba::command::DynamicOnceCommand for Enter {
    fn perform(
        self: Box<Self>,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
    ) {
        enter(store, self.server, self.session, self.entered, fx);
    }
}

/// Enter a session headlessly; `entered` hears the landing.
pub fn enter(
    store: &mut Store,
    server: HostId,
    session: SessionUri,
    entered: Option<Entered>,
    fx: &mut imba::command::Fx<'_>,
) {
    match ahp_wire::client::Servers::client(store, server) {
        Some(client) => {
            fx.push(
                AnyEffect::new(SubscribeSessionEffect {
                    client: client.session.clone(),
                    session: session.clone(),
                })
                .map(move |result| {
                    imba::command::Verb::once(EnteredHeadless {
                        server,
                        session,
                        result,
                        entered,
                    })
                }),
            );
        }
        None => {
            eprintln!("[higent] enter-session: unregistered server {server:?}");
            answer(store, entered, Err("the host is not registered".to_owned()));
        }
    }
}

struct EnteredHeadless {
    server: HostId,
    session: SessionUri,
    result: Result<ahp_types::state::SessionState, String>,
    entered: Option<Entered>,
}

impl imba::command::DynamicOnceCommand for EnteredHeadless {
    fn perform(
        self: Box<Self>,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
    ) {
        let key = SessionId {
            host: self.server,
            session: self.session,
        };
        match self.result {
            Ok(state) => {
                adopt(store, &key, &state, fx);
                answer(store, self.entered, Ok(key));
            }
            Err(error) => {
                eprintln!("[higent] subscribe session failed: {error}");
                answer(store, self.entered, Err(error));
            }
        }
    }
}

/// The subscribe answer becomes the session's channel mirror, and
/// the session's wires and poll stand over it.
fn adopt(
    store: &mut Store,
    key: &SessionId,
    state: &ahp_types::state::SessionState,
    fx: &mut imba::command::Fx<'_>,
) {
    ahp_session::session::channel::adopt_subscribed(store, key, state);
    let row = ahp_session::session::state::Hosts::ensure_state(store, key);
    let folders = ahp_session::session::folders::session_folders(store, key);
    ahp_changes::changes::sync_folders(
        store,
        row.changes_wire(),
        &key.session,
        row.folder_list(),
        folders.clone(),
        fx,
    );
    for folder in folders {
        ahp_comments::ensure(store, row.comments_wire(), &folder, fx);
        ahp_lsp::diagnostics::ensure(store, row.diagnostics_wire(), &folder, fx);
    }
    ahp_session::session::driver::relaunch_session_poll(store, key.clone(), fx);
}

struct HeadlessFailed {
    error: String,
    entered: Option<Entered>,
}

impl imba::command::DynamicOnceCommand for HeadlessFailed {
    fn perform(
        self: Box<Self>,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        _fx: &mut imba::command::Fx<'_>,
    ) {
        eprintln!("[higent] createSession failed: {}", self.error);
        answer(store, self.entered, Err(self.error));
    }
}

pub struct ShowSession {
    pub origin: himark::bridge::ViewBridgeId,
    pub server: ahp_wire::client::HostId,
    pub session: ahp_wire::client::SessionUri,
}

impl imba::command::DynamicOnceCommand for ShowSession {
    fn perform(
        self: Box<Self>,
        store: &mut imba::store::Store,
        ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
    ) {
        let key = ahp_wire::SessionId {
            host: self.server,
            session: self.session.clone(),
        };
        Box::new(EnterHeadless {
            server: self.server,
            session: self.session,
        })
        .perform(store, ui, fx);
        himark::shell::navigate_origin(store, ui, self.origin, crate::places::ChatPlace(key), fx);
    }
}
