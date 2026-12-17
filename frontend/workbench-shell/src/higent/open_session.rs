// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::sync::Arc;

use ::workbench::window::Windows;
use ahp_wire::client::ChatUri;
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
pub struct OpenNewSession {
    pub host: Option<HostId>,
}

impl HimarkCommand for OpenNewSession {
    fn id(&self) -> &'static str {
        "session.new"
    }

    fn name(&self) -> String {
        "New Session".to_owned()
    }

    fn perform(
        &self,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut crate::app::AppFx<'_>,
    ) {
        let Some(window) = crate::app::bound_window(self.id(), bound) else {
            return;
        };
        let seed = Windows::window_ref(store, window)
            .map(crate::workspace::entity_session)
            .filter(|session| session.names_session())
            .filter(|session| self.host.is_none_or(|host| host == session.host));
        let Some(host) = self
            .host
            .or(seed.as_ref().map(|session| session.host))
            .or_else(|| {
                store
                    .get::<ahp_wire::client::LocalHost>()
                    .and_then(|local| local.0)
            })
        else {
            eprintln!("[new-session] no host to create on");
            return;
        };
        let Some(client) = ahp_wire::client::Servers::client(store, host) else {
            eprintln!("[new-session] unregistered host {host:?}");
            return;
        };

        let mut working_directories = Vec::new();
        let mut options = ahp_wire::client::SessionOptions {
            provider: None,
            config: None,
            model: None,
        };
        if let Some(session) = &seed {
            if let Some(uris) = ahp_session::session::state::Hosts::uris(store, session.host) {
                for folder in ahp_session::session::folders::session_folders(store, session) {
                    working_directories.push(uris.uri_of(&folder).as_str().to_owned());
                }
            }
            if let Some(channel) = ahp_session::session::agents::Agents::channel(store, session) {
                if !channel.provider.is_empty() {
                    options.provider = Some(channel.provider.clone());
                }
                options.config = channel.config.as_ref().map(|config| config.values.clone());
            }
        }

        let server = host;
        fx.push(
            AnyEffect::new(ahp_wire::effects::CreateSessionEffect {
                client: client.session.clone(),
                working_directories,
                options,
            })
            .map(move |result| {
                crate::shell::windowed(
                    window,
                    Arc::new(OpenCreatedSession {
                        server,
                        open_chat: true,
                        initial_prompt: None,
                        result,
                    }),
                )
            }),
        );
    }
}

pub fn open_session(
    store: &mut Store,
    window: ::workbench::window::WindowId,
    server: HostId,
    session: SessionUri,
    open_chat: bool,
    fx: &mut crate::app::AppFx<'_>,
) {
    open_session_with(store, window, server, session, open_chat, None, fx)
}

pub(crate) fn open_session_with(
    store: &mut Store,
    window: ::workbench::window::WindowId,
    server: HostId,
    session: SessionUri,
    open_chat: bool,
    initial_prompt: Option<String>,
    fx: &mut crate::app::AppFx<'_>,
) {
    // A session this client already ENTERED has its mirror, its
    // poll chain and (in the window) its stashed workbench: the
    // switch is one store change, now — no trip to the host, whose
    // answer would only land the same channel again, and no wire
    // needed at all. The entry work follows as usual (it is
    // idempotent) to front the chat.
    let key = SessionId {
        host: server,
        session: session.clone(),
    };
    if let Some(channel) = ahp_session::session::agents::Agents::channel(store, &key) {
        crate::app::switch_session(store, window, key, fx);
        fx.follow_up(crate::shell::windowed(
            window,
            Arc::new(EnterSessionWork {
                server,
                session,
                open_chat,
                initial_prompt,
                default_chat: channel.default_chat.clone(),
            }),
        ));
        return;
    }
    let Some(client) = ahp_wire::client::Servers::client(store, server) else {
        eprintln!("[higent] open-session: unregistered server {server:?}");
        return;
    };
    let landing = session.clone();
    fx.push(
        AnyEffect::new(SubscribeSessionEffect {
            client: client.session.clone(),
            session,
        })
        .map(move |result| {
            crate::shell::windowed(
                window,
                Arc::new(OpenSubscribedSession {
                    server,
                    session: landing.clone(),
                    open_chat,
                    initial_prompt: initial_prompt.clone(),
                    result,
                }),
            )
        }),
    );
}

pub(crate) struct OpenSubscribedSession {
    pub server: HostId,
    pub session: SessionUri,

    pub open_chat: bool,

    pub initial_prompt: Option<String>,
    pub result: Result<ahp_types::state::SessionState, String>,
}

impl HimarkCommand for OpenSubscribedSession {
    fn id(&self) -> &'static str {
        "agent.open-session"
    }

    fn name(&self) -> String {
        "Open Agent Session".to_owned()
    }

    fn perform(
        &self,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut crate::app::AppFx<'_>,
    ) {
        let Some(window) = crate::app::bound_window(self.id(), bound) else {
            return;
        };
        let state = match &self.result {
            Ok(state) => state,
            Err(error) => {
                eprintln!("[higent] subscribe session failed: {error}");
                return;
            }
        };
        let key = SessionId {
            host: self.server,
            session: self.session.clone(),
        };

        ahp_session::session::channel::adopt_subscribed(store, &key, state);
        crate::app::switch_session(store, window, key.clone(), fx);

        fx.follow_up(crate::shell::windowed(
            window,
            Arc::new(EnterSessionWork {
                server: self.server,
                session: self.session.clone(),
                open_chat: self.open_chat,
                initial_prompt: self.initial_prompt.clone(),
                default_chat: state.default_chat.clone().map(ChatUri::new),
            }),
        ));
    }
}

struct EnterSessionWork {
    server: HostId,
    session: SessionUri,
    open_chat: bool,
    initial_prompt: Option<String>,
    default_chat: Option<ChatUri>,
}

impl HimarkCommand for EnterSessionWork {
    fn id(&self) -> &'static str {
        "agent.enter-session"
    }

    fn name(&self) -> String {
        "Enter Agent Session".to_owned()
    }

    fn perform(
        &self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut crate::app::AppFx<'_>,
    ) {
        let Some(window) = crate::app::bound_window(self.id(), bound) else {
            return;
        };
        let ui = ui;
        let key = SessionId {
            host: self.server,
            session: self.session.clone(),
        };
        let folders = ahp_session::session::folders::session_folders(store, &key);
        // The state of the session itself, not of the window: the
        // window can show another session when this follow-up runs.
        if let Some(state) = ahp_session::session::state::Hosts::state(store, &key).cloned() {
            fx.scope(crate::app::AppCommand::Verb, |fx| {
                ahp_changes::changes::sync_folders(
                    store,
                    state.changes_wire(),
                    &key.session,
                    state.folder_list(),
                    folders.clone(),
                    fx,
                )
            });
            fx.scope(crate::app::AppCommand::Verb, |fx| {
                for folder in folders {
                    ahp_comments::ensure(store, state.comments_wire(), &folder, fx);
                    ahp_lsp::diagnostics::ensure(store, state.diagnostics_wire(), &folder, fx);
                }
            });
        }
        // The poll is the session MIRROR's lifeline, not the chat's:
        // launched before the chat-open block so no early return in
        // it can orphan the channel mirror for good.
        fx.scope(crate::app::AppCommand::Verb, |fx| {
            ahp_session::session::driver::relaunch_session_poll(store, key.clone(), fx)
        });
        if let Some(chat) = self.default_chat.clone().filter(|_| self.open_chat) {
            let prompt = self
                .initial_prompt
                .clone()
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty());
            let mut entity = Windows::window(store, window).expect("the window entity");
            // The window switched to this session a batch ago; if it
            // has moved on since, the entry is abandoned — the chat
            // must not be filed into whatever session is there now.
            if crate::workspace::entity_session(&entity) != key {
                Windows::put(store, window, entity);
                return;
            }
            let pane = ahp_chat::chats::Chats::open_with(
                store,
                ui,
                crate::workspace::entity_state(&entity).chats(),
                self.server,
                self.session.clone(),
                chat,
                prompt,
            );

            let _ = entity.open_chat_panel(store, ui, pane, fx);
            Windows::put(store, window, entity);
        }
    }
}

pub struct OpenCreatedSession {
    pub server: HostId,

    pub open_chat: bool,

    pub initial_prompt: Option<String>,
    pub result: Result<SessionUri, String>,
}

impl HimarkCommand for OpenCreatedSession {
    fn id(&self) -> &'static str {
        "agent.open-created-session"
    }

    fn name(&self) -> String {
        "Open Created Session".to_owned()
    }

    fn perform(
        &self,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut crate::app::AppFx<'_>,
    ) {
        let Some(window) = crate::app::bound_window(self.id(), bound) else {
            return;
        };
        match &self.result {
            Ok(session) => open_session_with(
                store,
                window,
                self.server,
                session.clone(),
                self.open_chat,
                self.initial_prompt.clone(),
                fx,
            ),
            Err(error) => eprintln!("[higent] createSession failed: {error}"),
        }
    }
}

/// The HEADLESS create — the native shell's "new session": no
/// window to seed from, so the host falls back to the local
/// default and the provider to the server's own. The landing
/// enters the session the same headless way.
pub(crate) struct OpenSessionRow {
    pub(crate) server: HostId,
    pub(crate) session: SessionUri,
}

impl HimarkCommand for OpenSessionRow {
    fn id(&self) -> &'static str {
        "agent.open-session-row"
    }

    fn name(&self) -> String {
        "Open Session".to_owned()
    }

    fn perform(
        &self,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut crate::app::AppFx<'_>,
    ) {
        let Some(window) = crate::app::bound_window(self.id(), bound) else {
            return;
        };
        open_session(store, window, self.server, self.session.clone(), true, fx);
    }
}
