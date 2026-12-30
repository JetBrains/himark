// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The wire state of a session channel. Mirrors
//! `ahp::reducers::apply_action_to_session`.

use std::sync::Arc;

use ahp_types::actions::StateAction;
use ahp_types::common::{AnyValue, JsonObject};
use ahp_types::state::{
    AnnotationsSummary, Changeset, ChatSummary, ChildCustomization, Customization,
    CustomizationEnablement, ErrorInfo, McpServerStartingState, McpServerState,
    McpServerStoppedState, ProjectInfo, SessionActiveClient, SessionConfigSchema,
    SessionInputRequest, SessionLifecycle, SessionOrigin, SessionStatus, ToolDefinition,
};
use rpds::RedBlackTreeMapSync;

use crate::sequence::Sequence;
use crate::WireState;

/// A request of a variant the protocol does not know yet may have
/// no id: it keeps its row and is never found.
fn request_id(request: &SessionInputRequest) -> Option<&str> {
    match request {
        SessionInputRequest::ChatInput(request) => Some(&request.id),
        SessionInputRequest::ToolConfirmation(request) => Some(&request.id),
        SessionInputRequest::ToolClientExecution(request) => Some(&request.id),
        SessionInputRequest::ToolAuthentication(request) => Some(&request.id),
        SessionInputRequest::Unknown(value) => value.get("id").and_then(|id| id.as_str()),
    }
}

fn customization_id(customization: &Customization) -> Option<&str> {
    match customization {
        Customization::Plugin(plugin) => Some(&plugin.id),
        Customization::Directory(directory) => Some(&directory.id),
        Customization::McpServer(server) => Some(&server.id),
        Customization::Unknown(_) => None,
    }
}

fn child_id(child: &ChildCustomization) -> Option<&str> {
    match child {
        ChildCustomization::Agent(child) => Some(&child.id),
        ChildCustomization::Skill(child) => Some(&child.id),
        ChildCustomization::Prompt(child) => Some(&child.id),
        ChildCustomization::Rule(child) => Some(&child.id),
        ChildCustomization::Hook(child) => Some(&child.id),
        ChildCustomization::McpServer(child) => Some(&child.id),
        ChildCustomization::Unknown(_) => None,
    }
}

fn children(customization: &Customization) -> &[ChildCustomization] {
    match customization {
        Customization::Plugin(plugin) => plugin.children.as_deref().unwrap_or(&[]),
        Customization::Directory(directory) => directory.children.as_deref().unwrap_or(&[]),
        Customization::McpServer(_) | Customization::Unknown(_) => &[],
    }
}

fn children_mut(customization: &mut Customization) -> Option<&mut Vec<ChildCustomization>> {
    match customization {
        Customization::Plugin(plugin) => plugin.children.as_mut(),
        Customization::Directory(directory) => directory.children.as_mut(),
        Customization::McpServer(_) | Customization::Unknown(_) => None,
    }
}

/// The first scope decides; no scope at all means enabled.
fn enabled(enablement: &[CustomizationEnablement]) -> bool {
    match enablement.first() {
        Some(CustomizationEnablement::Global { enabled })
        | Some(CustomizationEnablement::Workspace { enabled, .. })
        | Some(CustomizationEnablement::Session { enabled }) => *enabled,
        Some(CustomizationEnablement::Unknown(_)) => false,
        None => true,
    }
}

fn set_enablement(customization: &mut Customization, enablement: &[CustomizationEnablement]) {
    let provenance = (!enablement.is_empty()).then(|| enablement.to_vec());
    match customization {
        Customization::Plugin(plugin) => plugin.enablement = provenance,
        Customization::Directory(directory) => directory.enabled = enabled(enablement),
        Customization::McpServer(server) => server.enablement = provenance,
        Customization::Unknown(_) => {}
    }
}

fn set_child_enablement(child: &mut ChildCustomization, enablement: &[CustomizationEnablement]) {
    let enabled = Some(enabled(enablement));
    match child {
        ChildCustomization::Agent(child) => child.enabled = enabled,
        ChildCustomization::Skill(child) => child.enabled = enabled,
        ChildCustomization::Prompt(child) => child.enabled = enabled,
        ChildCustomization::Rule(child) => child.enabled = enabled,
        ChildCustomization::Hook(child) => child.enabled = enabled,
        ChildCustomization::McpServer(child) => {
            child.enablement = (!enablement.is_empty()).then(|| enablement.to_vec());
        }
        ChildCustomization::Unknown(_) => {}
    }
}

/// The top-level customizations. A plugin or a directory carries its
/// children inside; they are few and are copied with it when it
/// changes.
type Customizations = Sequence<Arc<Customization>>;

fn holds_child(customization: &Customization, id: &str) -> bool {
    children(customization)
        .iter()
        .any(|child| child_id(child) == Some(id))
}

/// Changes the top-level customization of an id. `None` when there is
/// none of this id, else what `change` answered; false leaves it as
/// it was.
fn change(
    customizations: &mut Customizations,
    id: &str,
    change: impl FnOnce(&mut Customization) -> bool,
) -> Option<bool> {
    let at = customizations.position(|held| customization_id(held) == Some(id))?;
    let mut customization = (**customizations.get(at)?).clone();
    let changed = change(&mut customization);
    if changed {
        customizations.set(at, Arc::new(customization));
    }
    Some(changed)
}

/// Changes the children of the first container that holds a child of
/// an id. False when there is none, or `change` answered so.
fn change_children(
    customizations: &mut Customizations,
    id: &str,
    change: impl FnOnce(&mut Vec<ChildCustomization>) -> bool,
) -> bool {
    let Some(at) = customizations.position(|held| holds_child(held, id)) else {
        return false;
    };
    let Some(container) = customizations.get(at) else {
        return false;
    };
    let mut container = (**container).clone();
    if !children_mut(&mut container).is_some_and(change) {
        return false;
    }
    customizations.set(at, Arc::new(container));
    true
}

/// Changes the first child of an id.
fn change_child(
    customizations: &mut Customizations,
    id: &str,
    change: impl FnOnce(&mut ChildCustomization) -> bool,
) -> bool {
    change_children(customizations, id, |children| {
        children
            .iter_mut()
            .find(|child| child_id(child) == Some(id))
            .is_some_and(change)
    })
}

/// A top-level customization of this id decides alone, and so does
/// the first child of it: one that is no MCP server ends the search.
fn set_mcp_server_state(
    customizations: &mut Customizations,
    id: &str,
    state: McpServerState,
    channel: Option<String>,
) -> bool {
    let top = change(customizations, id, |customization| match customization {
        Customization::McpServer(server) => {
            server.state = state.clone();
            server.channel = channel.clone();
            true
        }
        _ => false,
    });
    match top {
        Some(changed) => changed,
        None => change_child(customizations, id, |child| match child {
            ChildCustomization::McpServer(server) => {
                server.state = state;
                server.channel = channel;
                true
            }
            _ => false,
        }),
    }
}

/// A request that is work handed to a client, not a prompt, does not
/// wait for the user.
fn awaits_user(request: &SessionInputRequest) -> bool {
    !matches!(request, SessionInputRequest::ToolClientExecution(_))
}

/// The activity bits of a status; the flags above them are kept.
const ACTIVITY: u32 = (1 << 5) - 1;

fn with_flag(status: u32, flag: SessionStatus, set: bool) -> u32 {
    match set {
        true => status | flag.bits(),
        false => status & !flag.bits(),
    }
}

/// The fields that change seldom, copied together when one does.
#[derive(Clone, Debug)]
struct Head {
    provider: String,
    title: String,
    activity: Option<String>,
    origin: Option<SessionOrigin>,
    project: Option<ProjectInfo>,
    annotations: Option<AnnotationsSummary>,
    lifecycle: SessionLifecycle,
    creation_error: Option<ErrorInfo>,
    default_chat: Option<String>,
}

#[derive(Clone, Debug)]
struct Config {
    schema: Arc<SessionConfigSchema>,
    values: RedBlackTreeMapSync<String, AnyValue>,
}

#[derive(Clone, Debug)]
pub struct SessionState {
    head: Arc<Head>,
    status: u32,
    chats: Sequence<Arc<ChatSummary>>,
    working_directories: Option<Sequence<Arc<str>>>,
    active_clients: Sequence<Arc<SessionActiveClient>>,
    config: Option<Config>,
    customizations: Option<Customizations>,
    changesets: Option<Arc<[Changeset]>>,
    input_needed: Option<Sequence<Arc<SessionInputRequest>>>,

    server_tools: Option<Arc<[ToolDefinition]>>,
    meta: Option<Arc<JsonObject>>,
}

impl SessionState {
    pub fn provider(&self) -> &str {
        &self.head.provider
    }

    pub fn title(&self) -> &str {
        &self.head.title
    }

    /// A bitset of `SessionStatus`.
    pub fn status(&self) -> u32 {
        self.status
    }

    pub fn activity(&self) -> Option<&str> {
        self.head.activity.as_deref()
    }

    pub fn origin(&self) -> Option<&SessionOrigin> {
        self.head.origin.as_ref()
    }

    pub fn project(&self) -> Option<&ProjectInfo> {
        self.head.project.as_ref()
    }

    pub fn annotations(&self) -> Option<&AnnotationsSummary> {
        self.head.annotations.as_ref()
    }

    pub fn lifecycle(&self) -> &SessionLifecycle {
        &self.head.lifecycle
    }

    pub fn creation_error(&self) -> Option<&ErrorInfo> {
        self.head.creation_error.as_ref()
    }

    pub fn chats(&self) -> impl Iterator<Item = &ChatSummary> + '_ {
        self.chats.iter().map(|chat| &**chat)
    }

    pub fn chat(&self, resource: &str) -> Option<&ChatSummary> {
        self.chats().find(|chat| chat.resource == resource)
    }

    pub fn default_chat(&self) -> Option<&str> {
        self.head.default_chat.as_deref()
    }

    pub fn working_directories(&self) -> Option<impl Iterator<Item = &str> + '_> {
        self.working_directories
            .as_ref()
            .map(|directories| directories.iter().map(|directory| &**directory))
    }

    pub fn active_clients(&self) -> impl Iterator<Item = &SessionActiveClient> + '_ {
        self.active_clients.iter().map(|client| &**client)
    }

    pub fn active_client(&self, client_id: &str) -> Option<&SessionActiveClient> {
        self.active_clients()
            .find(|client| client.client_id == client_id)
    }

    pub fn config_schema(&self) -> Option<&SessionConfigSchema> {
        self.config.as_ref().map(|config| &*config.schema)
    }

    /// The config values by key, in the order of the keys.
    pub fn config_values(&self) -> Option<impl Iterator<Item = (&str, &AnyValue)> + '_> {
        self.config.as_ref().map(|config| {
            config
                .values
                .iter()
                .map(|(key, value)| (key.as_str(), value))
        })
    }

    pub fn config_value(&self, key: &str) -> Option<&AnyValue> {
        self.config.as_ref()?.values.get(key)
    }

    /// The top-level customizations; each carries its children.
    pub fn customizations(&self) -> Option<impl Iterator<Item = &Customization> + '_> {
        self.customizations
            .as_ref()
            .map(|customizations| customizations.iter().map(|customization| &**customization))
    }

    /// The top-level customization of an id.
    pub fn customization(&self, id: &str) -> Option<&Customization> {
        self.customizations()?
            .find(|customization| customization_id(customization) == Some(id))
    }

    pub fn changesets(&self) -> Option<&[Changeset]> {
        self.changesets.as_deref()
    }

    pub fn input_needed(&self) -> Option<impl Iterator<Item = &SessionInputRequest> + '_> {
        self.input_needed
            .as_ref()
            .map(|requests| requests.iter().map(|request| &**request))
    }

    pub fn input_request(&self, id: &str) -> Option<&SessionInputRequest> {
        self.input_needed()?
            .find(|request| request_id(request) == Some(id))
    }

    pub fn server_tools(&self) -> Option<&[ToolDefinition]> {
        self.server_tools.as_deref()
    }

    pub fn meta(&self) -> Option<&JsonObject> {
        self.meta.as_deref()
    }

    /// A request that waits for the user makes the activity "input
    /// needed". With none left a turn falls back to "in progress",
    /// and an idle session stays idle.
    fn follow_input_needed(&mut self) {
        let input_needed = SessionStatus::InputNeeded.bits();
        let awaits_user = self
            .input_needed()
            .is_some_and(|mut requests| requests.any(awaits_user));
        self.status = match awaits_user {
            false => self.status & !(input_needed & !SessionStatus::InProgress.bits()),
            true => (self.status & !ACTIVITY) | input_needed,
        };
    }
}

impl WireState for SessionState {
    type Wire = ahp_types::state::SessionState;

    fn of_wire(wire: Self::Wire) -> Self {
        Self {
            head: Arc::new(Head {
                provider: wire.provider,
                title: wire.title,
                activity: wire.activity,
                origin: wire.origin,
                project: wire.project,
                annotations: wire.annotations,
                lifecycle: wire.lifecycle,
                creation_error: wire.creation_error,
                default_chat: wire.default_chat,
            }),
            status: wire.status,
            chats: wire.chats.into_iter().map(Arc::new).collect(),
            working_directories: wire
                .working_directories
                .map(|directories| directories.into_iter().map(Arc::from).collect()),
            active_clients: wire.active_clients.into_iter().map(Arc::new).collect(),
            config: wire.config.map(|config| Config {
                schema: Arc::new(config.schema),
                values: config.values.into_iter().collect(),
            }),
            customizations: wire
                .customizations
                .map(|customizations| customizations.into_iter().map(Arc::new).collect()),
            changesets: wire.changesets.map(Arc::from),
            input_needed: wire
                .input_needed
                .map(|requests| requests.into_iter().map(Arc::new).collect()),
            server_tools: wire.server_tools.map(Arc::from),
            meta: wire.meta.map(Arc::new),
        }
    }

    fn to_wire(&self) -> Self::Wire {
        let head = &*self.head;
        ahp_types::state::SessionState {
            provider: head.provider.clone(),
            title: head.title.clone(),
            status: self.status,
            activity: head.activity.clone(),
            origin: head.origin.clone(),
            project: head.project.clone(),
            working_directories: self
                .working_directories()
                .map(|directories| directories.map(str::to_owned).collect()),
            annotations: head.annotations.clone(),
            lifecycle: head.lifecycle.clone(),
            creation_error: head.creation_error.clone(),
            server_tools: self.server_tools.as_deref().map(<[_]>::to_vec),
            active_clients: self.active_clients().cloned().collect(),
            chats: self.chats().cloned().collect(),
            default_chat: head.default_chat.clone(),
            config: self
                .config
                .as_ref()
                .map(|config| ahp_types::state::SessionConfigState {
                    schema: (*config.schema).clone(),
                    values: config
                        .values
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect(),
                }),
            customizations: self
                .customizations()
                .map(|customizations| customizations.cloned().collect()),
            changesets: self.changesets.as_deref().map(<[_]>::to_vec),
            input_needed: self
                .input_needed()
                .map(|requests| requests.cloned().collect()),
            meta: self.meta.as_deref().cloned(),
        }
    }

    fn apply(&mut self, action: &StateAction) -> bool {
        match action {
            StateAction::SessionReady(_) => {
                // The lifecycle alone: the status is not touched.
                Arc::make_mut(&mut self.head).lifecycle = SessionLifecycle::Ready;
                true
            }
            StateAction::SessionCreationFailed(a) => {
                let head = Arc::make_mut(&mut self.head);
                head.lifecycle = SessionLifecycle::Failed;
                head.creation_error = Some(a.error.clone());
                true
            }
            StateAction::SessionChatAdded(a) => {
                let chat = Arc::new(a.summary.clone());
                self.chats
                    .put(chat.clone(), |held| held.resource == chat.resource);
                true
            }
            StateAction::SessionChatRemoved(a) => {
                if !self.chats.remove_first(|chat| chat.resource == a.chat) {
                    return false;
                }
                if self.head.default_chat.as_ref() == Some(&a.chat) {
                    Arc::make_mut(&mut self.head).default_chat = None;
                }
                true
            }
            StateAction::SessionChatUpdated(a) => {
                let Some(at) = self.chats.position(|chat| chat.resource == a.chat) else {
                    return false;
                };
                let Some(chat) = self.chats.get(at) else {
                    return false;
                };
                let mut chat = (**chat).clone();
                let changes = &a.changes;
                if let Some(title) = &changes.title {
                    chat.title = title.clone();
                }
                if let Some(status) = changes.status {
                    chat.status = status;
                }
                if let Some(activity) = &changes.activity {
                    chat.activity = Some(activity.clone());
                }
                if let Some(modified_at) = &changes.modified_at {
                    chat.modified_at = modified_at.clone();
                }
                if let Some(origin) = &changes.origin {
                    chat.origin = Some(origin.clone());
                }
                if let Some(working_directories) = &changes.working_directories {
                    chat.working_directories = Some(working_directories.clone());
                }
                self.chats.set(at, Arc::new(chat));
                true
            }
            StateAction::SessionDefaultChatChanged(a) => {
                Arc::make_mut(&mut self.head).default_chat = a.default_chat.clone();
                true
            }
            StateAction::SessionTitleChanged(a) => {
                Arc::make_mut(&mut self.head).title = a.title.clone();
                true
            }
            StateAction::SessionIsReadChanged(a) => {
                self.status = with_flag(self.status, SessionStatus::IsRead, a.is_read);
                true
            }
            StateAction::SessionIsArchivedChanged(a) => {
                self.status = with_flag(self.status, SessionStatus::IsArchived, a.is_archived);
                true
            }
            StateAction::SessionActivityChanged(a) => {
                Arc::make_mut(&mut self.head).activity = a.activity.clone();
                true
            }
            StateAction::SessionChangesetsChanged(a) => {
                self.changesets = a.changesets.as_deref().map(Arc::from);
                true
            }
            StateAction::SessionConfigChanged(a) => {
                let Some(config) = self.config.as_mut() else {
                    return false;
                };
                if a.replace.unwrap_or(false) {
                    config.values = RedBlackTreeMapSync::new_sync();
                }
                for (key, value) in &a.config {
                    config.values.insert_mut(key.clone(), value.clone());
                }
                true
            }
            StateAction::SessionMetaChanged(a) => {
                self.meta = a.meta.clone().map(Arc::new);
                true
            }
            StateAction::SessionServerToolsChanged(a) => {
                self.server_tools = Some(Arc::from(a.tools.as_slice()));
                true
            }
            StateAction::SessionActiveClientSet(a) => {
                let client = Arc::new(a.active_client.clone());
                self.active_clients
                    .put(client.clone(), |held| held.client_id == client.client_id);
                true
            }
            StateAction::SessionActiveClientRemoved(a) => self
                .active_clients
                .remove_first(|client| client.client_id == a.client_id),
            StateAction::SessionWorkingDirectorySet(a) => {
                let directories = self.working_directories.get_or_insert_with(Sequence::new);
                if directories.position(|held| **held == *a.directory).is_some() {
                    return false;
                }
                directories.push(Arc::from(a.directory.as_str()));
                true
            }
            StateAction::SessionWorkingDirectoryRemoved(a) => {
                self.working_directories
                    .as_mut()
                    .is_some_and(|directories| {
                        directories.remove_first(|held| **held == *a.directory)
                    })
            }
            StateAction::SessionWorkingDirectoryReplaced(a) => {
                let Some(directories) = self.working_directories.as_mut() else {
                    return false;
                };
                let Some(at) = directories.position(|held| **held == *a.directory) else {
                    return false;
                };
                // The replacement is held once at most afterwards. One
                // that stands earlier stays, and the directory leaves;
                // else the directory's row takes it, and every other
                // row of it leaves.
                let held = directories.position(|held| **held == *a.replacement);
                if held.is_some_and(|held| held < at) {
                    directories.remove(at);
                    return true;
                }
                let replacement: Arc<str> = Arc::from(a.replacement.as_str());
                *directories = directories
                    .iter()
                    .enumerate()
                    .filter(|(index, held)| *index == at || ***held != *replacement)
                    .map(|(index, held)| match index == at {
                        true => replacement.clone(),
                        false => held.clone(),
                    })
                    .collect();
                true
            }
            StateAction::SessionInputNeededSet(a) => {
                let request = Arc::new(a.request.clone());
                let Some(id) = request_id(&request) else {
                    return false;
                };
                let requests = self.input_needed.get_or_insert_with(Sequence::new);
                requests.put(request.clone(), |held| request_id(held) == Some(id));
                self.follow_input_needed();
                true
            }
            StateAction::SessionInputNeededRemoved(a) => {
                let Some(requests) = self.input_needed.as_mut() else {
                    return false;
                };
                if !requests.remove_first(|held| request_id(held) == Some(a.id.as_str())) {
                    return false;
                }
                if requests.is_empty() {
                    self.input_needed = None;
                }
                self.follow_input_needed();
                true
            }
            StateAction::SessionCustomizationsChanged(a) => {
                self.customizations =
                    Some(a.customizations.iter().cloned().map(Arc::new).collect());
                true
            }
            StateAction::SessionCustomizationToggled(a) => {
                let Some(customizations) = self.customizations.as_mut() else {
                    return false;
                };
                let top = change(customizations, &a.id, |customization| {
                    set_enablement(customization, &a.enablement);
                    true
                });
                match top {
                    Some(changed) => changed,
                    None => change_child(customizations, &a.id, |child| {
                        set_child_enablement(child, &a.enablement);
                        true
                    }),
                }
            }
            StateAction::SessionCustomizationUpdated(a) => {
                // As the reference: the list comes to be even when the
                // customization, of a kind unknown here, has no id to
                // go by and the action applies to nothing.
                let customizations = self.customizations.get_or_insert_with(Sequence::new);
                let Some(id) = customization_id(&a.customization) else {
                    return false;
                };
                customizations.put(Arc::new(a.customization.clone()), |held| {
                    customization_id(held) == Some(id)
                });
                true
            }
            StateAction::SessionCustomizationRemoved(a) => {
                let Some(customizations) = self.customizations.as_mut() else {
                    return false;
                };
                let id = Some(a.id.as_str());
                customizations.remove_first(|held| customization_id(held) == id)
                    || change_children(customizations, &a.id, |children| {
                        let child = children.iter().position(|child| child_id(child) == id);
                        child.map(|at| children.remove(at)).is_some()
                    })
            }
            StateAction::SessionMcpServerStateChanged(a) => {
                self.customizations.as_mut().is_some_and(|customizations| {
                    set_mcp_server_state(customizations, &a.id, a.state.clone(), a.channel.clone())
                })
            }
            StateAction::SessionMcpServerStartRequested(a) => {
                self.customizations.as_mut().is_some_and(|customizations| {
                    set_mcp_server_state(
                        customizations,
                        &a.id,
                        McpServerState::Starting(McpServerStartingState {}),
                        None,
                    )
                })
            }
            StateAction::SessionMcpServerStopRequested(a) => {
                self.customizations.as_mut().is_some_and(|customizations| {
                    set_mcp_server_state(
                        customizations,
                        &a.id,
                        McpServerState::Stopped(McpServerStoppedState {}),
                        None,
                    )
                })
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests;
