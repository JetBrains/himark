// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The wire state of an annotations channel. Mirrors
//! `ahp::reducers::apply_action_to_annotations`.

use std::sync::Arc;

use ahp_types::actions::StateAction;
use ahp_types::common::JsonObject;
use ahp_types::state::{AnnotationEntry, AnnotationOrigin, TextRange};

use crate::sequence::Sequence;
use crate::WireState;

/// One annotation. Its entries are a list of their own, so that an
/// entry set or removed costs that entry and not the others.
#[derive(Clone, Debug)]
pub struct Annotation {
    /// Everything but the entries, which are left empty in it.
    head: Arc<ahp_types::state::Annotation>,
    entries: Sequence<Arc<AnnotationEntry>>,
}

impl Annotation {
    pub fn id(&self) -> &str {
        &self.head.id
    }

    pub fn origin(&self) -> &AnnotationOrigin {
        &self.head.origin
    }

    pub fn resource(&self) -> &str {
        &self.head.resource
    }

    pub fn range(&self) -> Option<&TextRange> {
        self.head.range.as_ref()
    }

    pub fn resolved(&self) -> bool {
        self.head.resolved
    }

    pub fn meta(&self) -> Option<&JsonObject> {
        self.head.meta.as_ref()
    }

    pub fn entries(&self) -> impl Iterator<Item = &AnnotationEntry> + '_ {
        self.entries.iter().map(|entry| &**entry)
    }

    pub fn entry(&self, id: &str) -> Option<&AnnotationEntry> {
        self.entries().find(|entry| entry.id == id)
    }

    fn of_wire(mut wire: ahp_types::state::Annotation) -> Self {
        let entries = std::mem::take(&mut wire.entries);
        Self {
            head: Arc::new(wire),
            entries: entries.into_iter().map(Arc::new).collect(),
        }
    }

    fn of_action(wire: &ahp_types::state::Annotation) -> Self {
        Self {
            head: Arc::new(ahp_types::state::Annotation {
                id: wire.id.clone(),
                origin: wire.origin.clone(),
                resource: wire.resource.clone(),
                range: wire.range.clone(),
                resolved: wire.resolved,
                entries: Vec::new(),
                meta: wire.meta.clone(),
            }),
            entries: wire.entries.iter().cloned().map(Arc::new).collect(),
        }
    }

    fn to_wire(&self) -> ahp_types::state::Annotation {
        let mut wire = (*self.head).clone();
        wire.entries = self.entries().cloned().collect();
        wire
    }
}

#[derive(Clone, Debug)]
pub struct AnnotationsState {
    annotations: Sequence<Annotation>,
}

impl AnnotationsState {
    pub fn annotations(&self) -> impl Iterator<Item = &Annotation> + '_ {
        self.annotations.iter()
    }

    pub fn annotation(&self, id: &str) -> Option<&Annotation> {
        self.annotations().find(|annotation| annotation.id() == id)
    }

    /// Changes the first annotation of an id where it stands. False
    /// when there is none, or `change` answered so.
    fn change(&mut self, id: &str, change: impl FnOnce(&mut Annotation) -> bool) -> bool {
        let Some(at) = self.annotations.position(|annotation| annotation.id() == id) else {
            return false;
        };
        let Some(annotation) = self.annotations.get(at) else {
            return false;
        };
        let mut annotation = annotation.clone();
        if !change(&mut annotation) {
            return false;
        }
        self.annotations.set(at, annotation);
        true
    }
}

impl WireState for AnnotationsState {
    type Wire = ahp_types::state::AnnotationsState;

    fn of_wire(wire: Self::Wire) -> Self {
        Self {
            annotations: wire
                .annotations
                .into_iter()
                .map(Annotation::of_wire)
                .collect(),
        }
    }

    fn to_wire(&self) -> Self::Wire {
        ahp_types::state::AnnotationsState {
            annotations: self.annotations().map(Annotation::to_wire).collect(),
        }
    }

    fn apply(&mut self, action: &StateAction) -> bool {
        match action {
            StateAction::AnnotationsSet(a) => {
                self.annotations
                    .put(Annotation::of_action(&a.annotation), |held| {
                        held.id() == a.annotation.id
                    });
                true
            }
            StateAction::AnnotationsUpdated(a) => self.change(&a.annotation_id, |annotation| {
                let head = Arc::make_mut(&mut annotation.head);
                if let Some(origin) = &a.origin {
                    head.origin = origin.clone();
                }
                if let Some(resource) = &a.resource {
                    head.resource = resource.clone();
                }
                if let Some(range) = &a.range {
                    head.range = Some(range.clone());
                }
                if let Some(resolved) = a.resolved {
                    head.resolved = resolved;
                }
                true
            }),
            StateAction::AnnotationsRemoved(a) => self
                .annotations
                .remove_first(|annotation| annotation.id() == a.annotation_id),
            StateAction::AnnotationsEntrySet(a) => self.change(&a.annotation_id, |annotation| {
                annotation
                    .entries
                    .put(Arc::new(a.entry.clone()), |held| held.id == a.entry.id);
                true
            }),
            StateAction::AnnotationsEntryRemoved(a) => self
                .change(&a.annotation_id, |annotation| {
                    annotation.entries.remove_first(|entry| entry.id == a.entry_id)
                }),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests;
