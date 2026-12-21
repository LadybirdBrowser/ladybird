/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The display capture sessions of the browser, as Hub keeps them, and the rules by which Hub grants them.
//!
//! A renderer asks for a display on behalf of one of its documents. Hub refuses a document whose permissions policy,
//! context or tab keeps it from capturing, and any request while a selection is under way anywhere in the browser, as
//! the picker of the system is one piece of system UI. Otherwise the user selects a source in one of two ways, which
//! the request names: the renderer's ScreenCaptureServer asks the user in the system's picker, or the browser has the
//! user choose, in its own picker over the tab or, on Linux, in the dialog of the desktop's ScreenCast portal, and Hub
//! hands the server what was chosen, which the server takes as a selection. The server knows nothing of a request while
//! the user chooses. The user's choice in any picker is the consent: Hub keeps no permission and shows no prompt of its
//! own. A selected source becomes a session, which the renderer is granted by number, while Hub alone learns what the
//! source is called.
//!
//! Hub ends a session when its document goes away, its page or its tab closes, the user stops it, the system takes its
//! source back, or the renderer says that a capture it was granted did not start, and forgets it once the server says
//! that it ended, or once the server is gone. A selection that Hub gives up on is cancelled, and its request is
//! answered only when the server answers the selection, so that no other selection starts while the picker may still be
//! up. A choice that Hub gives up on is withdrawn and its request answered at once: an answer that crosses the
//! withdrawal names a session that Hub no longer knows. What Hub keeps for the server's sake along with a chosen
//! source, such as the capture item that only Hub can make on Windows, or the session of the portal that keeps the
//! source shared on Linux, is not kept here: the machine says when it may be released, which is once it forgets the
//! session.
//!
//! This is a state machine without I/O: what happens goes in, and the commands for the servers and the answers for the
//! renderers come out, in the order they are to be carried out.

#[cfg(windows)]
mod capture_items_windows;
#[path = "../../../../LibScreenCapture/ChosenSourcePayload.rs"]
pub mod chosen_source_payload;
pub mod chosen_sources;
pub mod ffi;
#[cfg(windows)]
#[path = "../../../../LibScreenCapture/ListedMonitorsWindows.rs"]
mod listed_monitors;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

/// A document, by the ID that the processes of the browser share.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DocumentId {
    pub namespace_id: u64,
    pub local_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceKind {
    Monitor,
    Window,
}

/// The kinds of source that a selection offers the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceKinds {
    pub monitors: bool,
    pub windows: bool,
}

/// Why a request was refused, as the renderer is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denial {
    CancelledByUser,
    NotAllowed,
    NotAvailable,
    AnotherRequestPending,
    Failed,
}

/// Why a selection failed, as the server says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionFailure {
    CancelledByUser,
    CancelledByHub,
    NotAvailable,
    Failed,
}

/// Why the browser had the user choose no source, other than that the user cancelled the choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChoiceFailure {
    /// The desktop has no way to share a source of a kind that the request offers.
    NotAvailable,
    Failed,
}

/// Who has the user select a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourcePicker {
    /// The renderer's ScreenCaptureServer, in the system's picker.
    Server,
    /// The browser, in its own picker or through the desktop's portal, whose choice Hub hands the server.
    Browser,
}

/// What the user chose in the browser's picker, as the UI says, or through the desktop's portal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub kind: SurfaceKind,
    /// The platform's handle of the source, such as that of a window, or the node of PipeWire that the portal named,
    /// which the server is handed. A synthetic source is no source of the platform, and has none.
    pub native_handle: Option<u64>,
    /// What the source is called, such as the title of a window, which Hub cuts to MAX_LABEL_BYTES.
    pub label: String,
    /// Whether the frames of the source show the cursor, where the choice settled that, as the desktop's portal does.
    pub shows_cursor: Option<bool>,
}

/// The longest label that a server is handed, in bytes, as ScreenCapture::ChosenSource allows.
pub const MAX_LABEL_BYTES: usize = 1024;

/// What the user selected, which only Hub learns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub kind: SurfaceKind,
    /// What the source is called, such as the title of a window.
    pub label: String,
}

/// What Hub found out about the document that asks, from its own records. The renderer is not asked.
#[derive(Clone, Copy, Debug)]
pub struct AskingDocument {
    pub id: DocumentId,
    /// The view of the tab that the document is part of.
    pub tab: u64,
    pub is_allowed_by_permissions_policy: bool,
    pub is_secure_context: bool,
    /// Whether the tab is visible and focused, so that the user is looking at it.
    pub tab_has_user_attention: bool,
    /// Whether Hub gave the page activation for input of the user that nothing consumed before the page asked.
    pub page_has_transient_user_activation: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Request {
    /// The process that asks, which has a ScreenCaptureServer of its own.
    pub renderer: u64,
    /// The page of the process through which it asks, which the answer goes to.
    pub page: u64,
    /// The renderer's name for the request, which the answer carries.
    pub request_id: u64,
    /// None if the page hosts no active document with the ID that the renderer named, or the document is part of no tab.
    pub document: Option<AskingDocument>,
    pub surface_kinds: SurfaceKinds,
    /// Whether the page wants the cursor in the frames.
    pub show_cursor: bool,
    /// Who has the user select the source, which Hub decides, not the renderer.
    pub picker: SourcePicker,
}

/// A request that no renderer that follows the protocol sends.
#[derive(Debug, PartialEq, Eq)]
pub struct RendererMisbehaved(pub &'static str);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Launches the renderer's server if it has none, and has it ask the user to select a source for the session.
    StartSelection {
        renderer: u64,
        session: u64,
        surface_kinds: SurfaceKinds,
    },
    CancelSelection {
        renderer: u64,
        session: u64,
    },
    /// Has the user choose a source for the session, in the browser's picker over the tab, or through the desktop's
    /// portal, which settles with the choice whether the frames show the cursor. The picker tells the user which
    /// document asks, which may be one that the tab's own document embeds.
    RequestChoice {
        tab: u64,
        session: u64,
        renderer: u64,
        page: u64,
        document: DocumentId,
        surface_kinds: SurfaceKinds,
        show_cursor: bool,
    },
    /// Closes the browser's picker or the portal's dialog for the session, which may have been answered already.
    WithdrawChoice {
        tab: u64,
        session: u64,
    },
    /// Launches the renderer's server if it has none, and hands it the source that the user chose for the session.
    UseChosenSource {
        renderer: u64,
        session: u64,
        kind: SurfaceKind,
        native_handle: Option<u64>,
        label: String,
    },
    EndSession {
        renderer: u64,
        session: u64,
    },
    Grant {
        renderer: u64,
        page: u64,
        request_id: u64,
        session: u64,
        kind: SurfaceKind,
        shows_cursor: bool,
    },
    Deny {
        renderer: u64,
        page: u64,
        request_id: u64,
        denial: Denial,
    },
    /// What the tab shares, as shared_by() tells, changed.
    TabSharingChanged {
        tab: u64,
    },
    /// Hub forgot the session, so what it keeps for the source that the user chose for it may go.
    ReleaseChosenSource {
        session: u64,
    },
}

#[derive(Debug)]
enum SessionState {
    /// The user chooses in the browser's picker or the portal's dialog, and the server knows nothing of the session yet.
    Choosing {
        surface_kinds: SurfaceKinds,
    },
    /// The server shows the picker, or takes the source that the user chose. Once Hub gives up on the selection, this
    /// holds the answer that the request gets.
    Selecting {
        given_up_with: Option<Denial>,
    },
    Live(Source),
    /// Hub ended the session, and waits for the server to say that it did.
    Ending,
}

#[derive(Debug)]
struct Session {
    renderer: u64,
    page: u64,
    request_id: u64,
    document: DocumentId,
    tab: u64,
    state: SessionState,
    /// The kind of source that the user chose and the server was handed, which Hub may keep something for.
    chosen_kind: Option<SurfaceKind>,
    /// Whether the frames show the cursor: as the page wants, unless the user's choice settled it otherwise.
    shows_cursor: bool,
}

impl Session {
    fn denied_with(&self, denial: Denial) -> Command {
        Command::Deny {
            renderer: self.renderer,
            page: self.page,
            request_id: self.request_id,
            denial,
        }
    }
}

#[derive(Default)]
pub struct DisplayCapture {
    /// By session ID, which Hub chooses and never uses again, so that no server sees an ID twice.
    sessions: BTreeMap<u64, Session>,
    last_session_id: u64,
}

impl DisplayCapture {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn request(&mut self, request: Request) -> Result<Vec<Command>, RendererMisbehaved> {
        if !request.surface_kinds.monitors && !request.surface_kinds.windows {
            return Err(RendererMisbehaved(
                "A display capture request offers no kind of surface",
            ));
        }
        let deny = |denial| {
            Ok(vec![Command::Deny {
                renderer: request.renderer,
                page: request.page,
                request_id: request.request_id,
                denial,
            }])
        };
        let Some(document) = request.document else {
            return deny(Denial::NotAllowed);
        };
        if !document.is_allowed_by_permissions_policy
            || !document.is_secure_context
            || !document.tab_has_user_attention
            || !document.page_has_transient_user_activation
        {
            return deny(Denial::NotAllowed);
        }
        if self.is_selecting() {
            return deny(Denial::AnotherRequestPending);
        }

        self.last_session_id += 1;
        let session = self.last_session_id;
        let (state, command) = match request.picker {
            SourcePicker::Server => (
                SessionState::Selecting { given_up_with: None },
                Command::StartSelection {
                    renderer: request.renderer,
                    session,
                    surface_kinds: request.surface_kinds,
                },
            ),
            SourcePicker::Browser => (
                SessionState::Choosing {
                    surface_kinds: request.surface_kinds,
                },
                Command::RequestChoice {
                    tab: document.tab,
                    session,
                    renderer: request.renderer,
                    page: request.page,
                    document: document.id,
                    surface_kinds: request.surface_kinds,
                    show_cursor: request.show_cursor,
                },
            ),
        };
        self.sessions.insert(
            session,
            Session {
                renderer: request.renderer,
                page: request.page,
                request_id: request.request_id,
                document: document.id,
                tab: document.tab,
                state,
                chosen_kind: None,
                shows_cursor: request.show_cursor,
            },
        );
        Ok(vec![command])
    }

    /// The UI says what the user chose in the browser's picker of the tab, or the desktop's portal does. What is said of
    /// a session whose choice Hub withdrew, or that it never asked the tab about, changes nothing.
    pub fn choice_made(&mut self, tab: u64, session_id: u64, choice: Choice) -> Vec<Command> {
        let Some((session, surface_kinds)) = self.choosing_session_of(tab, session_id) else {
            return Vec::new();
        };
        let is_offered = match choice.kind {
            SurfaceKind::Monitor => surface_kinds.monitors,
            SurfaceKind::Window => surface_kinds.windows,
        };
        if !is_offered {
            let command = session.denied_with(Denial::Failed);
            self.sessions.remove(&session_id);
            return vec![command];
        }
        session.state = SessionState::Selecting { given_up_with: None };
        session.chosen_kind = Some(choice.kind);
        session.shows_cursor = choice.shows_cursor.unwrap_or(session.shows_cursor);
        let mut label = choice.label;
        if label.len() > MAX_LABEL_BYTES {
            label.truncate(label.floor_char_boundary(MAX_LABEL_BYTES));
        }
        vec![Command::UseChosenSource {
            renderer: session.renderer,
            session: session_id,
            kind: choice.kind,
            native_handle: choice.native_handle,
            label,
        }]
    }

    /// The user cancelled the browser's picker of the tab.
    pub fn choice_cancelled(&mut self, tab: u64, session_id: u64) -> Vec<Command> {
        self.deny_choice(tab, session_id, Denial::CancelledByUser)
    }

    /// The browser could not have the user choose a source for the session of the tab, as when the desktop's portal has
    /// no way to share one.
    pub fn choice_failed(&mut self, tab: u64, session_id: u64, failure: ChoiceFailure) -> Vec<Command> {
        let denial = match failure {
            ChoiceFailure::NotAvailable => Denial::NotAvailable,
            ChoiceFailure::Failed => Denial::Failed,
        };
        self.deny_choice(tab, session_id, denial)
    }

    fn deny_choice(&mut self, tab: u64, session_id: u64, denial: Denial) -> Vec<Command> {
        let Some((session, _)) = self.choosing_session_of(tab, session_id) else {
            return Vec::new();
        };
        let command = session.denied_with(denial);
        self.sessions.remove(&session_id);
        vec![command]
    }

    pub fn source_selected(&mut self, renderer: u64, session_id: u64, source: Source) -> Vec<Command> {
        let Some((session, given_up_with)) = self.selecting_session_of(renderer, session_id) else {
            return Vec::new();
        };
        // A server that took a source of another kind than the user chose would capture what the user did not choose.
        let is_not_what_was_chosen = session
            .chosen_kind
            .is_some_and(|chosen_kind| chosen_kind != source.kind);
        if let Some(denial) = given_up_with.or(is_not_what_was_chosen.then_some(Denial::Failed)) {
            // A server that selected the source before it heard that Hub gave up leaves the selection as it is.
            session.state = SessionState::Ending;
            return vec![
                Command::EndSession {
                    renderer,
                    session: session_id,
                },
                session.denied_with(denial),
            ];
        }
        let kind = source.kind;
        session.state = SessionState::Live(source);
        vec![
            Command::Grant {
                renderer,
                page: session.page,
                request_id: session.request_id,
                session: session_id,
                kind,
                shows_cursor: session.shows_cursor,
            },
            Command::TabSharingChanged { tab: session.tab },
        ]
    }

    pub fn selection_failed(&mut self, renderer: u64, session_id: u64, failure: SelectionFailure) -> Vec<Command> {
        let Some((session, given_up_with)) = self.selecting_session_of(renderer, session_id) else {
            return Vec::new();
        };
        let denial = given_up_with.unwrap_or(match failure {
            SelectionFailure::CancelledByUser => Denial::CancelledByUser,
            SelectionFailure::NotAvailable => Denial::NotAvailable,
            // Hub cancels only selections that it gave up on.
            SelectionFailure::CancelledByHub | SelectionFailure::Failed => Denial::Failed,
        });
        let mut commands = vec![session.denied_with(denial)];
        self.forget(session_id, &mut commands);
        commands
    }

    pub fn session_ended(&mut self, renderer: u64, session_id: u64) -> Vec<Command> {
        let Some(session) = self.sessions.get(&session_id) else {
            return Vec::new();
        };
        if session.renderer != renderer {
            return Vec::new();
        }
        let tab = session.tab;
        let mut commands = match session.state {
            // A selection ends with an answer to it, never with this, and the server knows nothing of a choice.
            SessionState::Choosing { .. } | SessionState::Selecting { .. } => return Vec::new(),
            SessionState::Live(_) => vec![Command::TabSharingChanged { tab }],
            SessionState::Ending => Vec::new(),
        };
        self.forget(session_id, &mut commands);
        commands
    }

    /// The renderer did not start capturing a session that was granted to its page, such as when the stream that it
    /// opened of the session failed, and is done with it. Hub ends the session as it ends one that the user stops. What
    /// the renderer says of any other session, such as one that the server ended meanwhile, changes nothing.
    pub fn start_failed(&mut self, renderer: u64, page: u64, session_id: u64) -> Vec<Command> {
        let Some(session) = self.sessions.get_mut(&session_id) else {
            return Vec::new();
        };
        let is_live_session_of_page =
            session.renderer == renderer && session.page == page && matches!(session.state, SessionState::Live(_));
        if !is_live_session_of_page {
            return Vec::new();
        }
        session.state = SessionState::Ending;
        vec![
            Command::EndSession {
                renderer,
                session: session_id,
            },
            Command::TabSharingChanged { tab: session.tab },
        ]
    }

    /// The document went away, as when its navigable navigated to another one or was removed.
    pub fn document_gone(&mut self, renderer: u64, page: u64, document: DocumentId) -> Vec<Command> {
        self.end_sessions_where(
            |_, session| session.renderer == renderer && session.page == page && session.document == document,
            Denial::Failed,
        )
    }

    pub fn page_closed(&mut self, renderer: u64, page: u64) -> Vec<Command> {
        self.end_sessions_where(
            |_, session| session.renderer == renderer && session.page == page,
            Denial::Failed,
        )
    }

    pub fn tab_closed(&mut self, tab: u64) -> Vec<Command> {
        self.end_sessions_where(|_, session| session.tab == tab, Denial::Failed)
    }

    /// The user stops what the tab shares, and the selection or choice it waits for.
    pub fn stop(&mut self, tab: u64) -> Vec<Command> {
        self.end_sessions_where(|_, session| session.tab == tab, Denial::CancelledByUser)
    }

    /// The system took back the source that the user chose for the session, as when the user stopped sharing it in the
    /// desktop's own controls, or the source went away. Hub ends that session as it ends one that the user stops, and a
    /// request that the server has yet to answer is denied as failed.
    pub fn source_taken_back(&mut self, session_id: u64) -> Vec<Command> {
        self.end_sessions_where(|id, _| id == session_id, Denial::Failed)
    }

    /// The renderer's server is gone, with every session it had, and Hub has no word of them to wait for. A choice, which
    /// the server knows nothing of, goes on.
    pub fn server_gone(&mut self, renderer: u64) -> Vec<Command> {
        let mut commands = Vec::new();
        self.sessions.retain(|id, session| {
            if session.renderer != renderer {
                return true;
            }
            match session.state {
                SessionState::Choosing { .. } => return true,
                SessionState::Selecting { given_up_with } => {
                    commands.push(session.denied_with(given_up_with.unwrap_or(Denial::Failed)));
                }
                SessionState::Live(_) => push_tab_sharing_changed(&mut commands, session.tab),
                SessionState::Ending => {}
            }
            if session.chosen_kind.is_some() {
                commands.push(Command::ReleaseChosenSource { session: *id });
            }
            false
        });
        commands
    }

    /// The live sessions of the tab, by ID, and what each shares.
    pub fn shared_by(&self, tab: u64) -> impl Iterator<Item = (u64, &Source)> {
        self.sessions
            .iter()
            .filter_map(move |(id, session)| match &session.state {
                SessionState::Live(source) if session.tab == tab => Some((*id, source)),
                _ => None,
            })
    }

    /// The live sessions that the page asked for, by ID.
    pub fn live_sessions_of_page(&self, renderer: u64, page: u64) -> impl Iterator<Item = u64> {
        self.sessions.iter().filter_map(move |(id, session)| {
            let is_of_page = session.renderer == renderer && session.page == page;
            (is_of_page && matches!(session.state, SessionState::Live(_))).then_some(*id)
        })
    }

    /// Whether the user selects or chooses a source for a request anywhere in the browser.
    pub fn is_selecting(&self) -> bool {
        self.sessions.values().any(|session| {
            matches!(
                session.state,
                SessionState::Choosing { .. } | SessionState::Selecting { .. }
            )
        })
    }

    /// The session, if the renderer's server is selecting its source, and the answer for its request if Hub gave up on
    /// the selection. What the server says of any other session is late or false, and changes nothing.
    fn selecting_session_of(&mut self, renderer: u64, session_id: u64) -> Option<(&mut Session, Option<Denial>)> {
        let session = self.sessions.get_mut(&session_id)?;
        if session.renderer != renderer {
            return None;
        }
        let SessionState::Selecting { given_up_with } = session.state else {
            return None;
        };
        Some((session, given_up_with))
    }

    /// The session, if the user chooses its source in the browser's picker over the tab, and the kinds it offers.
    fn choosing_session_of(&mut self, tab: u64, session_id: u64) -> Option<(&mut Session, SurfaceKinds)> {
        let session = self.sessions.get_mut(&session_id)?;
        if session.tab != tab {
            return None;
        }
        let SessionState::Choosing { surface_kinds } = session.state else {
            return None;
        };
        Some((session, surface_kinds))
    }

    /// Forgets the session, and says so if Hub may keep something for a source that the user chose for it.
    fn forget(&mut self, session_id: u64, commands: &mut Vec<Command>) {
        if let Some(session) = self.sessions.remove(&session_id)
            && session.chosen_kind.is_some()
        {
            commands.push(Command::ReleaseChosenSource { session: session_id });
        }
    }

    fn end_sessions_where(&mut self, ends: impl Fn(u64, &Session) -> bool, denial: Denial) -> Vec<Command> {
        let mut commands = Vec::new();
        let mut tabs_that_changed = Vec::new();
        let mut choices_given_up = Vec::new();
        for (id, session) in self.sessions.iter_mut().filter(|(id, session)| ends(**id, session)) {
            let is_live = matches!(session.state, SessionState::Live(_));
            if matches!(session.state, SessionState::Choosing { .. }) {
                choices_given_up.push(*id);
                commands.push(Command::WithdrawChoice {
                    tab: session.tab,
                    session: *id,
                });
                commands.push(session.denied_with(denial));
            } else if let SessionState::Selecting {
                given_up_with: given_up_with @ None,
            } = &mut session.state
            {
                *given_up_with = Some(denial);
                commands.push(Command::CancelSelection {
                    renderer: session.renderer,
                    session: *id,
                });
            } else if is_live {
                session.state = SessionState::Ending;
                commands.push(Command::EndSession {
                    renderer: session.renderer,
                    session: *id,
                });
                if !tabs_that_changed.contains(&session.tab) {
                    tabs_that_changed.push(session.tab);
                }
            }
        }
        for id in choices_given_up {
            self.sessions.remove(&id);
        }
        commands.extend(
            tabs_that_changed
                .into_iter()
                .map(|tab| Command::TabSharingChanged { tab }),
        );
        commands
    }
}

fn push_tab_sharing_changed(commands: &mut Vec<Command>, tab: u64) {
    let command = Command::TabSharingChanged { tab };
    if !commands.contains(&command) {
        commands.push(command);
    }
}
