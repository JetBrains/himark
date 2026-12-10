// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use imba::store::Store;

/// The restart of the language servers as a plugin.
pub struct LspReloadPlugin;

impl himark::plugin::Plugin for LspReloadPlugin {
    fn install(&self, app: &mut himark::app::Himark, _cx: &himark::plugin::PluginContext) {
        app.perform_batch(vec![himark::app::AppCommand::Register(
            std::sync::Arc::new(RestartLanguageServers),
        )]);
    }
}

/// Asks the host of the session to stop its language servers and to
/// read the project configuration again (docs/ahp/ahp-lsp.md §5.1).
pub struct RestartLanguageServers;

impl himark::commands::HimarkCommand for RestartLanguageServers {
    fn id(&self) -> &'static str {
        "lsp.reload"
    }

    fn name(&self) -> String {
        "Restart Language Servers".to_owned()
    }

    fn perform(
        &self,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut himark::app::AppFx<'_>,
    ) {
        // The session and its host both ride the walk, so the command
        // works from every shell.
        let session = bound.bound::<ahp_wire::SessionId>().cloned();
        let state = crate::engine::bound_session(self.id(), bound);
        let client = session
            .as_ref()
            .and_then(|session| ahp_wire::client::Servers::client(store, session.host));
        match (session, state, client) {
            (Some(session), Some(state), Some(client)) => {
                fx.scope(himark::app::AppCommand::Verb, |fx| {
                    ahp_lsp::reload::reload(client.lsp, session.session, state.enrich_wire(), fx)
                });
            }
            _ => eprintln!(
                "[shell] no connected session is bound — dropped: {}",
                self.id()
            ),
        }
    }
}
