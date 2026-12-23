// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

pub type Uri = String;

/// The key of `InitializeResult._meta` under which a host lists the
/// extensions that it serves, by the names of [`extension`]. A host
/// that has no such key serves none of them.
pub const EXTENSIONS_KEY: &str = "extensions";

/// The names of the extensions (docs/ahp/ahp-ext.md).
pub mod extension {
    pub const DOCUMENTS: &str = "documents";
    pub const SEARCH: &str = "search";
    pub const LSP: &str = "lsp";
    pub const HISTORY: &str = "history";
    pub const LOCATIONS: &str = "locations";
}

pub mod documents;
pub mod history;
pub mod locations;
pub mod lsp;
pub mod mirror;
pub mod search;
pub mod text;
