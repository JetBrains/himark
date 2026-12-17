// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! `lsp/reload` (docs/ahp/ahp-lsp.md §5.1): the host stops the
//! language servers of a session's workspace and decides again
//! which servers serve it.

use std::sync::Arc;

use ahp_wire::client::LspClient;
use imba::command::{Fx, Verb};
use imba::effect::{AnyEffect, EffectHandler};
use imba::store::Store;

use crate::enrich::EnrichWire;

pub struct LspReloadEffect {
    pub client: Arc<dyn LspClient>,

    /// The session whose workspace is reloaded.
    pub session: ahp_wire::client::SessionUri,
}

impl std::fmt::Display for LspReloadEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("lsp reload")
    }
}

impl imba::effect::Effect for LspReloadEffect {
    /// The ids of the servers that stopped.
    type Result = Result<Vec<String>, String>;
}

pub struct HandleLspReload;

impl EffectHandler<LspReloadEffect> for HandleLspReload {
    async fn handle(&self, effect: LspReloadEffect) -> Result<Vec<String>, String> {
        effect.client.lsp_reload(effect.session).await
    }
}

/// Ask the host to restart the language servers of the workspace of
/// `session`. The landing makes the open documents of `enrich` ask
/// the new servers.
pub fn reload(
    client: Arc<dyn LspClient>,
    session: ahp_wire::client::SessionUri,
    enrich: imba::store::Id<EnrichWire>,
    fx: &mut Fx<'_>,
) {
    let _ = fx.push(
        AnyEffect::new(LspReloadEffect { client, session })
            .map(move |result| Verb::Dynamic(Arc::new(ReloadLanded { enrich, result }))),
    );
}

struct ReloadLanded {
    enrich: imba::store::Id<EnrichWire>,
    result: Result<Vec<String>, String>,
}

impl imba::command::DynamicCommand for ReloadLanded {
    fn id(&self) -> &'static str {
        "lsp.reload.landed"
    }
    fn name(&self) -> String {
        "Language Servers Reloaded".to_owned()
    }
    fn perform(&self, store: &mut Store, _ui: &imba::ui::UiCtx, _fx: &mut Fx<'_>) {
        match &self.result {
            Ok(stopped) => {
                eprintln!("[lsp] the host restarts the language servers: {stopped:?} stopped");
                crate::enrich::ask_all_again(store, self.enrich);
            }
            Err(error) => eprintln!("[lsp] the reload of the language servers failed: {error}"),
        }
    }
}
