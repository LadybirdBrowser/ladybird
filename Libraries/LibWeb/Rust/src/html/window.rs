/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Windows, https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-window-object

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;
use libgc_api::capi::GCVisitor;
use libsnapshot_rust::SnapshotInParts;

use crate::dom::dispatch;
use crate::dom::event_target::{EVENT_TARGET_IS_WINDOW, EventTargetRef};
use crate::dom::node::NodeCell;
use crate::dom::node_core::DocumentMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::prefix::EventTargetPrefix;
use crate::dom::trace::{ForeignCellMember, WrappableMember};
use crate::stage::MayRunScript;

/// Laid out as C++'s GC::Member<HTML::WindowEnvironmentSettingsObject>.
#[derive(Trace)]
#[repr(transparent)]
pub struct WindowEnvironmentSettingsObjectMember(WrappableMember);

#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct WindowCore {
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-document-window
    #[snapshot(made_again = "with the document")]
    associated_document: DocumentMember,
    #[snapshot(made_again = "with the document")]
    environment_settings_object: WindowEnvironmentSettingsObjectMember,
    /// The Window of Bindings/Rust/src/html/window.rs.
    #[snapshot(made_again = "with the document, and the bindings answer for its fields")]
    state: ForeignCellMember,
    /// https://w3c.github.io/largest-contentful-paint/#has-dispatched-scroll-event
    // Each Window has has dispatched scroll event, a boolean which is initially set to false.
    #[gc(untraced)]
    #[snapshot(refused = "a page that has scrolled")]
    has_dispatched_scroll_event: Cell<bool>,
}

/// The start of every HTML::Window.
#[derive(SnapshotInParts)]
#[repr(C)]
pub struct WindowPrefix {
    #[snapshot(in_parts)]
    event_target: EventTargetPrefix,
    #[snapshot(in_parts)]
    core: WindowCore,
}

impl WindowPrefix {
    /// # Safety
    ///
    /// `window` must be the start of a live HTML::Window, which the caller keeps alive for `'a`.
    pub unsafe fn of<'a>(window: NonNull<c_void>) -> &'a Self {
        // SAFETY: Guaranteed by the caller; every Window starts with a WindowPrefix, which Window.cpp asserts.
        unsafe { window.cast().as_ref() }
    }
}

impl WindowCore {
    /// The core of the Window whose cell starts at `window`.
    ///
    /// # Safety
    ///
    /// `window` must be the start of a live HTML::Window, which the caller keeps alive for `'a`.
    #[inline(always)]
    pub unsafe fn of<'a>(window: NonNull<c_void>) -> &'a Self {
        // SAFETY: Guaranteed by the caller; every Window starts with a WindowPrefix, which Window.cpp asserts.
        unsafe { &window.cast::<WindowPrefix>().as_ref().core }
    }

    /// The core of the event target, which must be a Window.
    pub(crate) fn of_event_target(window: &EventTargetRef) -> &Self {
        assert!(
            window.core().flags() & EVENT_TARGET_IS_WINDOW != 0,
            "the event target is a Window"
        );
        // SAFETY: The event target is a live Window, whose cell starts where its EventTarget does.
        unsafe { Self::of(NonNull::from(window.cell()).cast()) }
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-document-window
    #[inline(always)]
    pub fn associated_document(&self) -> Option<NodeRef> {
        // SAFETY: A Window keeps its associated Document alive.
        self.associated_document
            .get()
            .map(|document| unsafe { NodeRef::from_pointer(document) })
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#relevant-settings-object
    #[inline(always)]
    pub fn relevant_settings_object(&self) -> NonNull<c_void> {
        self.environment_settings_object
            .0
            .get()
            .expect("a Window has a settings object once it is set up")
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-document-window
    pub fn set_associated_document(&self, document: &NodeCell) {
        // SAFETY: The reference to the cell shows that it is live.
        let document = unsafe { NodeRef::from_cell_unchecked(NonNull::from(document)) };
        self.associated_document.set(document.pointer());
    }

    #[inline(always)]
    pub fn state(&self) -> NonNull<c_void> {
        self.state
            .get()
            .expect("a Window has its state from its construction on")
    }

    /// https://w3c.github.io/largest-contentful-paint/#has-dispatched-scroll-event
    pub fn has_dispatched_scroll_event(&self) -> bool {
        self.has_dispatched_scroll_event.get()
    }

    pub(crate) fn set_has_dispatched_scroll_event(&self) {
        self.has_dispatched_scroll_event.set(true);
    }
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#fire-a-page-transition-event
///
/// `event_name` is the raw word of an interned string that the caller keeps alive.
///
/// Can run script, allocate and change the tree.
pub(crate) fn fire_a_page_transition_event(
    main_thread: &mut MayRunScript<'_>,
    window: EventTargetRef,
    event_name: usize,
    persisted: bool,
) {
    // To fire a page transition event named eventName at window (a Window) given persisted (a boolean),
    // fire an event named eventName at window, using PageTransitionEvent,
    // with the persisted attribute initialized to persisted,
    // the cancelable attribute initialized to true,
    // the bubbles attribute initialized to true,
    // NB: The event stays on the stack while listeners run, which keeps it alive.
    let event = dispatch::create_page_transition_event(main_thread, event_name, persisted);

    // and legacy target override flag set.
    let associated_document = WindowCore::of_event_target(&window)
        .associated_document()
        .expect("a Window that events are fired at has an associated Document");
    let mut legacy_output_did_listeners_throw = false;
    dispatch::dispatch_event(
        main_thread,
        event,
        window,
        associated_document.into(),
        &mut legacy_output_did_listeners_throw,
    );
}

/// # Safety
///
/// `core` must be the core of a live Window, and `visitor` a visitor LibGC passed its visit_edges().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_trace_window(core: &WindowCore, visitor: *mut GCVisitor) {
    // SAFETY: Guaranteed by the caller.
    core.trace(&mut unsafe { libgc_api::Visitor::from_raw(visitor) });
}
