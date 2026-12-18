/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWebView's DisplayCaptureManager reaches the state machine. Each call that changes it
//! hands the commands it makes to a callback, in order, before it returns.

use std::ffi::c_void;

use crate::ffi_bytes::FfiBytes;
use crate::rust_panic::abort_on_panic;

use super::{
    AskingDocument, Choice, Command, Denial, DisplayCapture, DocumentId, Request, SelectionFailure, Source,
    SourcePicker, SurfaceKind, SurfaceKinds,
};

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum FfiDisplayCaptureSurfaceKind {
    Monitor,
    Window,
}

impl From<SurfaceKind> for FfiDisplayCaptureSurfaceKind {
    fn from(kind: SurfaceKind) -> Self {
        match kind {
            SurfaceKind::Monitor => Self::Monitor,
            SurfaceKind::Window => Self::Window,
        }
    }
}

impl From<FfiDisplayCaptureSurfaceKind> for SurfaceKind {
    fn from(kind: FfiDisplayCaptureSurfaceKind) -> Self {
        match kind {
            FfiDisplayCaptureSurfaceKind::Monitor => Self::Monitor,
            FfiDisplayCaptureSurfaceKind::Window => Self::Window,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum FfiDisplayCaptureDenial {
    CancelledByUser,
    NotAllowed,
    NotAvailable,
    AnotherRequestPending,
    Failed,
}

impl From<Denial> for FfiDisplayCaptureDenial {
    fn from(denial: Denial) -> Self {
        match denial {
            Denial::CancelledByUser => Self::CancelledByUser,
            Denial::NotAllowed => Self::NotAllowed,
            Denial::NotAvailable => Self::NotAvailable,
            Denial::AnotherRequestPending => Self::AnotherRequestPending,
            Denial::Failed => Self::Failed,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum FfiDisplayCaptureSelectionFailure {
    CancelledByUser,
    CancelledByHub,
    NotAvailable,
    Failed,
}

impl From<FfiDisplayCaptureSelectionFailure> for SelectionFailure {
    fn from(failure: FfiDisplayCaptureSelectionFailure) -> Self {
        match failure {
            FfiDisplayCaptureSelectionFailure::CancelledByUser => Self::CancelledByUser,
            FfiDisplayCaptureSelectionFailure::CancelledByHub => Self::CancelledByHub,
            FfiDisplayCaptureSelectionFailure::NotAvailable => Self::NotAvailable,
            FfiDisplayCaptureSelectionFailure::Failed => Self::Failed,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum FfiDisplayCaptureSourcePicker {
    Server,
    Browser,
}

impl From<FfiDisplayCaptureSourcePicker> for SourcePicker {
    fn from(picker: FfiDisplayCaptureSourcePicker) -> Self {
        match picker {
            FfiDisplayCaptureSourcePicker::Server => Self::Server,
            FfiDisplayCaptureSourcePicker::Browser => Self::Browser,
        }
    }
}

/// A request, see display_capture::Request and display_capture::AskingDocument.
#[repr(C)]
pub struct FfiDisplayCaptureRequest {
    pub renderer: u64,
    pub page: u64,
    pub request_id: u64,
    /// Whether the page hosts the active document that the renderer named, as part of a tab. Without one, the fields
    /// of the document are not read.
    pub has_document: bool,
    pub document_namespace_id: u64,
    pub document_local_id: u64,
    pub tab: u64,
    pub is_allowed_by_permissions_policy: bool,
    pub is_secure_context: bool,
    pub tab_has_user_attention: bool,
    pub page_has_transient_user_activation: bool,
    pub offer_monitors: bool,
    pub offer_windows: bool,
    pub show_cursor: bool,
    pub picker: FfiDisplayCaptureSourcePicker,
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum FfiDisplayCaptureEventKind {
    SourceSelected,
    SelectionFailed,
    SessionEnded,
    StartFailed,
    DocumentGone,
    PageClosed,
    TabClosed,
    Stop,
    ServerGone,
    ChoiceMade,
    ChoiceCancelled,
}

/// What happened, see the function of display_capture::DisplayCapture that its kind is named after, with the fields
/// that its kind has, and zeroes in the others. The label is lent for the call that hands the event over.
#[repr(C)]
pub struct FfiDisplayCaptureEvent {
    pub kind: FfiDisplayCaptureEventKind,
    pub renderer: u64,
    pub page: u64,
    pub session: u64,
    pub tab: u64,
    pub document_namespace_id: u64,
    pub document_local_id: u64,
    pub surface_kind: FfiDisplayCaptureSurfaceKind,
    pub label: FfiBytes,
    pub selection_failure: FfiDisplayCaptureSelectionFailure,
    pub native_handle: u64,
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum FfiDisplayCaptureCommandKind {
    StartSelection,
    CancelSelection,
    RequestChoice,
    WithdrawChoice,
    UseChosenSource,
    EndSession,
    Grant,
    Deny,
    TabSharingChanged,
}

/// A command, see display_capture::Command, with the fields that its kind has, and 0, false or no bytes in the others.
/// The label is lent for the call that the command is handed to.
#[repr(C)]
pub struct FfiDisplayCaptureCommand {
    pub kind: FfiDisplayCaptureCommandKind,
    pub renderer: u64,
    pub page: u64,
    pub request_id: u64,
    pub session: u64,
    pub tab: u64,
    /// The document that asks for the choice.
    pub document_namespace_id: u64,
    pub document_local_id: u64,
    pub offer_monitors: bool,
    pub offer_windows: bool,
    /// Whether the frames that a grant gives show the cursor.
    pub show_cursor: bool,
    pub surface_kind: FfiDisplayCaptureSurfaceKind,
    pub denial: FfiDisplayCaptureDenial,
    pub native_handle: u64,
    pub label: FfiBytes,
}

impl FfiDisplayCaptureCommand {
    fn new(kind: FfiDisplayCaptureCommandKind) -> Self {
        Self {
            kind,
            renderer: 0,
            page: 0,
            request_id: 0,
            session: 0,
            tab: 0,
            document_namespace_id: 0,
            document_local_id: 0,
            offer_monitors: false,
            offer_windows: false,
            show_cursor: false,
            surface_kind: FfiDisplayCaptureSurfaceKind::Monitor,
            denial: FfiDisplayCaptureDenial::Failed,
            native_handle: 0,
            label: FfiBytes::from_slice(&[]),
        }
    }

    fn from_command(command: &Command) -> Self {
        use FfiDisplayCaptureCommandKind as Kind;
        match *command {
            Command::StartSelection {
                renderer,
                session,
                surface_kinds,
            } => Self {
                renderer,
                session,
                offer_monitors: surface_kinds.monitors,
                offer_windows: surface_kinds.windows,
                ..Self::new(Kind::StartSelection)
            },
            Command::CancelSelection { renderer, session } => Self {
                renderer,
                session,
                ..Self::new(Kind::CancelSelection)
            },
            Command::RequestChoice {
                tab,
                session,
                renderer,
                page,
                document,
                surface_kinds,
            } => Self {
                tab,
                session,
                renderer,
                page,
                document_namespace_id: document.namespace_id,
                document_local_id: document.local_id,
                offer_monitors: surface_kinds.monitors,
                offer_windows: surface_kinds.windows,
                ..Self::new(Kind::RequestChoice)
            },
            Command::WithdrawChoice { tab, session } => Self {
                tab,
                session,
                ..Self::new(Kind::WithdrawChoice)
            },
            Command::UseChosenSource {
                renderer,
                session,
                kind,
                native_handle,
                ref label,
            } => Self {
                renderer,
                session,
                surface_kind: kind.into(),
                native_handle,
                label: FfiBytes::from_slice(label.as_bytes()),
                ..Self::new(Kind::UseChosenSource)
            },
            Command::EndSession { renderer, session } => Self {
                renderer,
                session,
                ..Self::new(Kind::EndSession)
            },
            Command::Grant {
                renderer,
                page,
                request_id,
                session,
                kind,
                shows_cursor,
            } => Self {
                renderer,
                page,
                request_id,
                session,
                surface_kind: kind.into(),
                show_cursor: shows_cursor,
                ..Self::new(Kind::Grant)
            },
            Command::Deny {
                renderer,
                page,
                request_id,
                denial,
            } => Self {
                renderer,
                page,
                request_id,
                denial: denial.into(),
                ..Self::new(Kind::Deny)
            },
            Command::TabSharingChanged { tab } => Self {
                tab,
                ..Self::new(Kind::TabSharingChanged)
            },
        }
    }
}

type OnCommand = unsafe extern "C" fn(ctx: *mut c_void, command: &FfiDisplayCaptureCommand);
type OnSharedSource =
    unsafe extern "C" fn(ctx: *mut c_void, session: u64, kind: FfiDisplayCaptureSurfaceKind, label: FfiBytes);
type OnSession = unsafe extern "C" fn(ctx: *mut c_void, session: u64);

/// # Safety
/// `on_command` must be safe to call with `ctx`, and copies the label of a command if it keeps it.
unsafe fn report_commands(commands: &[Command], ctx: *mut c_void, on_command: OnCommand) {
    for command in commands {
        let ffi_command = FfiDisplayCaptureCommand::from_command(command);
        // SAFETY: The caller says so.
        unsafe { on_command(ctx, &ffi_command) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn display_capture_create() -> *mut DisplayCapture {
    abort_on_panic(|| Box::into_raw(Box::new(DisplayCapture::new())))
}

/// Returns false, making no command, if the renderer asked for what no renderer that follows the protocol asks for.
///
/// # Safety
/// `on_command` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn display_capture_request(
    machine: &mut DisplayCapture,
    request: &FfiDisplayCaptureRequest,
    ctx: *mut c_void,
    on_command: OnCommand,
) -> bool {
    abort_on_panic(|| {
        let document = request.has_document.then_some(AskingDocument {
            id: DocumentId {
                namespace_id: request.document_namespace_id,
                local_id: request.document_local_id,
            },
            tab: request.tab,
            is_allowed_by_permissions_policy: request.is_allowed_by_permissions_policy,
            is_secure_context: request.is_secure_context,
            tab_has_user_attention: request.tab_has_user_attention,
            page_has_transient_user_activation: request.page_has_transient_user_activation,
        });
        let request = Request {
            renderer: request.renderer,
            page: request.page,
            request_id: request.request_id,
            document,
            surface_kinds: SurfaceKinds {
                monitors: request.offer_monitors,
                windows: request.offer_windows,
            },
            show_cursor: request.show_cursor,
            picker: request.picker.into(),
        };
        let Ok(commands) = machine.request(request) else {
            return false;
        };
        // SAFETY: The caller says so.
        unsafe { report_commands(&commands, ctx, on_command) };
        true
    })
}

/// # Safety
/// The label of the event must lend its bytes for the call, and `on_command` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn display_capture_handle_event(
    machine: &mut DisplayCapture,
    event: &FfiDisplayCaptureEvent,
    ctx: *mut c_void,
    on_command: OnCommand,
) {
    abort_on_panic(|| {
        use FfiDisplayCaptureEventKind as Kind;
        // SAFETY: The caller lends the bytes.
        let label = || unsafe { event.label.to_string_lossy() };
        let commands = match event.kind {
            Kind::SourceSelected => machine.source_selected(
                event.renderer,
                event.session,
                Source {
                    kind: event.surface_kind.into(),
                    label: label(),
                },
            ),
            Kind::SelectionFailed => {
                machine.selection_failed(event.renderer, event.session, event.selection_failure.into())
            }
            Kind::SessionEnded => machine.session_ended(event.renderer, event.session),
            Kind::StartFailed => machine.start_failed(event.renderer, event.page, event.session),
            Kind::DocumentGone => machine.document_gone(DocumentId {
                namespace_id: event.document_namespace_id,
                local_id: event.document_local_id,
            }),
            Kind::PageClosed => machine.page_closed(event.renderer, event.page),
            Kind::TabClosed => machine.tab_closed(event.tab),
            Kind::Stop => machine.stop(event.tab),
            Kind::ServerGone => machine.server_gone(event.renderer),
            Kind::ChoiceMade => machine.choice_made(
                event.tab,
                event.session,
                Choice {
                    kind: event.surface_kind.into(),
                    native_handle: event.native_handle,
                    label: label(),
                },
            ),
            Kind::ChoiceCancelled => machine.choice_cancelled(event.tab, event.session),
        };
        // SAFETY: The caller says so.
        unsafe { report_commands(&commands, ctx, on_command) };
    });
}

/// Calls `on_source` for each live session of the tab, with a label that it lends for the call.
///
/// # Safety
/// `on_source` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn display_capture_for_each_source_shared_by(
    machine: &DisplayCapture,
    tab: u64,
    ctx: *mut c_void,
    on_source: OnSharedSource,
) {
    abort_on_panic(|| {
        for (session, source) in machine.shared_by(tab) {
            let label = FfiBytes::from_slice(source.label.as_bytes());
            // SAFETY: The caller says so, and the label outlives the call.
            unsafe { on_source(ctx, session, source.kind.into(), label) };
        }
    });
}

/// # Safety
/// `on_session` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn display_capture_for_each_live_session_of_page(
    machine: &DisplayCapture,
    renderer: u64,
    page: u64,
    ctx: *mut c_void,
    on_session: OnSession,
) {
    abort_on_panic(|| {
        for session in machine.live_sessions_of_page(renderer, page) {
            // SAFETY: The caller says so.
            unsafe { on_session(ctx, session) };
        }
    });
}
