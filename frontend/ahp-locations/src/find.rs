// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::sync::Arc;

use crate::FindEffect;
use ahp_wire::client::SearchAsk;
use ahp_wire::fs::ClientDirectory;
use editor::{location::ResourceLocation, location::ResourceType};
use himark_ahp_ext_types::search::{SearchKind, SearchTarget};
use imba::effect::EffectHandler;

const PATH_CAP: usize = 128;

pub struct NativeFindHandler {
    pub directory: Arc<ClientDirectory>,
}

/// An `@` completion's file search: the same walk as `FindEffect`.
impl EffectHandler<editor::completion::PathCompletionEffect> for NativeFindHandler {
    async fn handle(
        &self,
        effect: editor::completion::PathCompletionEffect,
    ) -> Vec<ResourceLocation> {
        EffectHandler::<FindEffect>::handle(
            self,
            FindEffect {
                folders: effect.folders,
                term: effect.term,
            },
        )
        .await
    }
}

impl EffectHandler<FindEffect> for NativeFindHandler {
    /// One ask spans all the folders, so the host shares the cap
    /// between them. A session's folders live on one client; a folder
    /// of another authority is skipped, as in `routes`.
    async fn handle(&self, effect: FindEffect) -> Vec<ResourceLocation> {
        let served = effect
            .folders
            .iter()
            .filter(|_| !effect.term.is_empty())
            .find_map(|folder| {
                ahp_wire::fs::client_of(&self.directory, folder)
                    .map(|seat| (folder.authority().clone(), seat))
            });
        match served {
            Some((authority, (client, session))) => {
                let folders: Vec<(&ResourceLocation, String)> = effect
                    .folders
                    .iter()
                    .filter(|folder| folder.authority().as_str() == authority.as_str())
                    .map(|folder| (folder, folder_uri(folder)))
                    .collect();
                let ask = SearchAsk {
                    folders: folders.iter().map(|(_, uri)| uri.clone()).collect(),
                    query: effect.term.clone(),
                    kind: SearchKind::Fuzzy,
                    case_sensitive: false,
                    target: SearchTarget::Path,
                    limit: PATH_CAP,
                };
                client
                    .resources
                    .search(session, ask)
                    .await
                    .map(|answer| {
                        answer
                            .hits
                            .iter()
                            .filter_map(|uri| {
                                folders.iter().find_map(|(folder, prefix)| {
                                    location_under(folder, prefix, uri)
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
            None => Vec::new(),
        }
    }
}

fn folder_uri(folder: &ResourceLocation) -> String {
    ahp_wire::client::ResourceUriMap::uri_of(&ahp_wire::uris::FileUris, folder).into_string()
}

fn location_under(folder: &ResourceLocation, prefix: &str, uri: &str) -> Option<ResourceLocation> {
    let rest = uri.strip_prefix(prefix)?.strip_prefix('/')?;
    let mut location = folder.clone();
    let mut segments = rest
        .split('/')
        .filter(|segment| !segment.is_empty())
        .peekable();
    segments.peek()?;
    while let Some(segment) = segments.next() {
        let kind = match segments.peek() {
            Some(_) => ResourceType::directory(),
            None => ResourceType::document(),
        };
        location = location.child(kind, segment);
    }
    Some(location)
}
