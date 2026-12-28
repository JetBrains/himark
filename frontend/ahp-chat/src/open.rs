// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::Pt;
use std::sync::Arc;

use documents::FetchDocumentEffect;
use imba::effect::EffectHandler;

pub fn document_for(
    languages: &editor::reparse::SyntaxLanguages,
    name: &str,
    source: &str,
    store: &imba::store::Store,
    ui: &imba::ui::UiCtx,
    theme: &editor::theme::Theme,
) -> editor::document::Document {
    document_of(
        languages,
        name,
        text::text::Text::from_string_exact(source),
        store,
        ui,
        theme,
    )
}

/// `document_for` over a rope that exists already.
pub fn document_of(
    languages: &editor::reparse::SyntaxLanguages,
    name: &str,
    text: text::text::Text,
    store: &imba::store::Store,
    ui: &imba::ui::UiCtx,
    theme: &editor::theme::Theme,
) -> editor::document::Document {
    let extension = name.rsplit('.').next().unwrap_or("").to_lowercase();
    // Markdown is just another registered language ("md" is an
    // alias); anything the registry does not know opens as PLAIN
    // TEXT — code-set, no syntax — never as markdown.
    let language = match extension.as_str() {
        known if languages.knows(known) => Some(known),
        _ => None,
    };
    let mut document = match language {
        Some(language) => {
            editor::document::Document::from_language(text, language, languages, store, ui, theme)
        }
        None => editor::document::Document::plain_text(text),
    };
    if let Some(enrichers) = ::editor::env::Enrichers::of(store) {
        document.enrich_now(&enrichers, store, ui, theme);
    }
    document
}

/// The chat's diff cell, built off the UI thread: fetch both sides over
/// the client, then run the seeded pair recipe (two parses, the diff, the
/// marks) in the background_layout. The cell only lays the editors.
pub struct BuildFileEditHandler {
    pub caller: imba::effect::EffectCaller,
    pub background_layout: Arc<editor::env::BackgroundLayout>,
    pub languages: Arc<editor::reparse::SyntaxLanguages>,
    pub diff_policy: Arc<dyn ::editor::diff::DiffPolicy>,
}

impl EffectHandler<crate::file_edit::BuildFileEditEffect> for BuildFileEditHandler {
    async fn handle(
        &self,
        effect: crate::file_edit::BuildFileEditEffect,
    ) -> Result<crate::file_edit::BuiltFileEdit, String> {
        let contents = self
            .caller
            .call(ahp_wire::effects::FetchFileEditEffect {
                client: effect.client,
                before: effect.before,
                after: effect.after,
            })
            .await
            .ok_or_else(|| "the build was cancelled".to_owned())??;
        let theme = self.background_layout.theme();
        Ok(self.background_layout.with_ctx(|store, ui| {
            crate::file_edit::build_file_edit(
                &effect.name,
                &contents,
                &self.languages,
                &self.diff_policy,
                store,
                ui,
                &theme,
            )
        }))
    }
}

/// The ONE off-thread step both diff roads share (docs/editor/diff-canvas.md
/// §4): ensure each side is a registered document. An OPEN side passes
/// through by id; a CLOSED side is fetched and built here (the landing
/// registers it). No diff runs here — the diff view's normalize lane
/// computes it from the registered documents (docs/no-diff-on-ui-thread).
#[derive(Clone)]
pub struct DiffOpenShop {
    pub caller: imba::effect::EffectCaller,
    pub background_layout: Arc<editor::env::BackgroundLayout>,
    pub languages: Arc<editor::reparse::SyntaxLanguages>,
}

impl DiffOpenShop {
    /// Resolve a side to the thing the landing installs, and whether it
    /// was reachable. An open side passes through; a closed side is
    /// fetched and built (registered at the landing, at its location).
    async fn resolve(
        &self,
        input: documents::diff_views::DiffSideInput,
    ) -> (documents::diff_views::DiffSide, bool) {
        match input {
            documents::diff_views::DiffSideInput::Open(document) => {
                (documents::diff_views::DiffSide::Open(document), true)
            }
            documents::diff_views::DiffSideInput::Closed(location) => {
                // The working-copy side of a diff is the file's own
                // document; a revision or an empty side is a text.
                let opens = ahp_wire::fs::opens_as_document(&location);
                let (text, channel) = match opens {
                    true => match self
                        .caller
                        .call(documents::OpenDocumentEffect {
                            location: location.clone(),
                        })
                        .await
                    {
                        Some(Ok(opened)) => (Some(opened.text), opened.channel),
                        Some(Err(_)) | None => (None, None),
                    },
                    false => (
                        self.caller
                            .call(FetchDocumentEffect {
                                location: location.clone(),
                            })
                            .await
                            .flatten()
                            .map(text::text::Text::from_string_exact),
                        None,
                    ),
                };
                let present = text.is_some();
                let text = text.unwrap_or_else(|| text::text::Text::from_string_exact(""));
                let document = self.background_layout.with_ctx(|store, ui| {
                    document_of(
                        &self.languages,
                        location.name(),
                        text,
                        store,
                        ui,
                        &self.background_layout.theme(),
                    )
                });
                (
                    documents::diff_views::DiffSide::Built {
                        location,
                        document: documents::BuiltDocument { document },
                        channel,
                    },
                    present,
                )
            }
        }
    }

    pub async fn open_pair(
        &self,
        old: documents::diff_views::DiffSideInput,
        new: documents::diff_views::DiffSideInput,
        width: Pt,
    ) -> documents::diff_views::OpenedDiffPair {
        let (old_side, old_present) = self.resolve(old).await;
        let (new_side, new_present) = self.resolve(new).await;
        documents::diff_views::OpenedDiffPair {
            old: old_side,
            new: new_side,
            width,
            failed: !old_present && !new_present,
        }
    }
}

pub struct OpenDiffPairHandler(pub DiffOpenShop);

impl EffectHandler<documents::diff_views::OpenDiffPairEffect> for OpenDiffPairHandler {
    async fn handle(
        &self,
        effect: documents::diff_views::OpenDiffPairEffect,
    ) -> documents::diff_views::OpenedDiffPair {
        self.0.open_pair(effect.old, effect.new, effect.width).await
    }
}

/// The diff canvas's per-item build (docs/editor/diff-canvas.md §4): both
/// fetches, both documents, the Myers pass and the mark prep all run
/// here, off the UI thread; the landing only mounts editors.
pub struct BuildDocumentHandler(
    pub Arc<editor::env::BackgroundLayout>,
    pub Arc<editor::reparse::SyntaxLanguages>,
);

impl EffectHandler<documents::BuildDocumentEffect> for BuildDocumentHandler {
    async fn handle(&self, effect: documents::BuildDocumentEffect) -> documents::BuiltDocument {
        let theme = self.0.theme();
        let document = self.0.with_ctx(|store, ui| {
            document_for(
                &self.1,
                effect.location.name(),
                &effect.text,
                store,
                ui,
                &theme,
            )
        });

        documents::BuiltDocument { document }
    }
}
