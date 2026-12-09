/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The dialog element, https://html.spec.whatwg.org/multipage/interactive-elements.html#the-dialog-element
//!
//! A dialog element keeps its is modal flag in the class state of its core, where the style engine reads it for
//! :modal, and the rest of its state in its payload. The open dialogs list and the dialog pointerdown target of a
//! document are in its rarer extras, see dom/rare_extras.rs. C++ keeps the focusing steps and the events, which the
//! algorithms here reach through hooks.

use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::UnsafeCell;

use libgc_api::Trace;

use crate::dom::attributes::remove_an_attribute_by_name;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::element::Element;
use crate::dom::element_core::DIALOG_IS_MODAL;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::hooks;
use crate::dom::hooks::DialogStep;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::hooks::PopoverStep;
use crate::dom::hooks::ToggleTaskTracker;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::queries::flat_tree_ancestor_html_element;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::slots::NodeListField;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::units_equal_ascii;
use crate::dom::top_layer;
use crate::html::button;
use crate::html::close_watcher;
use crate::html::close_watcher::ElementCloseWatcher;
use crate::html::focus;
use crate::html::popover;
use crate::html::popover::LightDismissEventType;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::equals_ignoring_case;
use crate::html::presentational_hints::has_attribute;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The open attribute of dialog elements, a short string, which is its own interned string.
const OPEN: usize = ak::utf16_short_string_raw("open").expect("open is a short string");

/// The state of a dialog element, but for its is modal flag, which is in the class state of its core.
#[derive(Trace)]
#[repr(C)]
pub struct DialogCore {
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-request-close-source-element
    request_close_source_element: NodeMember,
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#previously-focused-element
    previously_focused_element: NodeMember,
    /// Whether the close watcher is not null. The close watcher itself is the one of the element in the close watcher
    /// manager of its window, see html/close_watcher.rs.
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-close-watcher
    #[gc(untraced = "a flag holds no cells")]
    has_close_watcher: Cell<bool>,
    /// Whether the old state of the dialog toggle task tracker is "open", rather than "closed".
    /// https://html.spec.whatwg.org/multipage/interaction.html#toggle-task-old-state
    #[gc(untraced = "a flag holds no cells")]
    toggle_old_state_is_open: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#enable-close-watcher-for-requestclose()
    #[gc(untraced = "a flag holds no cells")]
    enable_close_watcher_for_request_close: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-returnvalue
    #[gc(untraced = "a string holds no cells")]
    return_value: UnsafeCell<ak::Utf16String>,
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-request-close-return-value
    #[gc(untraced = "a string holds no cells")]
    request_close_return_value: UnsafeCell<Option<ak::Utf16String>>,
    /// The task of the dialog toggle task tracker, as the id of the task in its task queue, or 0 where the tracker is
    /// null.
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-toggle-task-tracker
    #[gc(untraced = "a task id holds no cells")]
    toggle_task_id: Cell<u64>,
}

const _: () = assert!(size_of::<DialogCore>() == 40);

impl RustPayload for DialogCore {
    const NAME: &'static str = "HTMLDialogElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            // Each dialog element has a request close source element, which is an Element or null, initially null.
            request_close_source_element: NodeMember::null(),
            // Each HTML element has a previously focused element which is null or an element, and it is initially null.
            previously_focused_element: NodeMember::null(),
            // Each dialog element has a close watcher, which is a close watcher or null, initially null.
            has_close_watcher: Cell::new(false),
            // When the element is created, it must be set to the empty string.
            return_value: UnsafeCell::new(ak::Utf16String::default()),
            // Each dialog element has a request close return value, which is a string or null, initially null.
            request_close_return_value: UnsafeCell::new(None),
            // Each dialog element has a dialog toggle task tracker, which is a toggle task tracker or null, initially
            // null.
            toggle_task_id: Cell::new(0),
            toggle_old_state_is_open: Cell::new(false),
            // Each dialog element has an enable close watcher for request close boolean, initially false.
            enable_close_watcher_for_request_close: Cell::new(false),
        }
    }

    /// Frees the strings, as LibGC destroys the element.
    fn release(&self) {
        // SAFETY: Nothing borrows the strings of an element that is being destroyed.
        unsafe {
            drop(core::mem::take(&mut *self.return_value.get()));
            drop((*self.request_close_return_value.get()).take());
        }
    }
}

/// The class of the dialog elements, whose state is a DialogCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<DialogCore>();

/// The core of `dialog`, a dialog element.
#[inline(always)]
fn dialog_core(dialog: &NodeRef) -> &DialogCore {
    assert!(dialog.class_id() == NodeClassId::HTMLDialogElement);
    // SAFETY: The payload of a dialog element is a DialogCore.
    unsafe { dialog.payload::<DialogCore>() }
}

/// `dialog` as an element, to read its attributes, for as long as `main_thread` is borrowed.
fn as_element<'a>(main_thread: &'a MainThread<'_>, dialog: NodeRef) -> Element<'a> {
    dialog
        .read(main_thread)
        .as_element()
        .expect("a dialog element is an element")
}

fn has_open_attribute(main_thread: &MainThread<'_>, dialog: NodeRef) -> bool {
    has_attribute(as_element(main_thread, dialog), "open")
}

/// The open dialogs list and the dialog pointerdown target of a document, which its rarer extras keep from the first
/// time a dialog of the document is opened.
struct DialogLists {
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#open-dialogs-list
    open_dialogs_list: NodeListField,
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-pointerdown-target
    dialog_pointerdown_target: NodeMember,
}

impl Drop for DialogLists {
    fn drop(&mut self) {
        self.open_dialogs_list.free();
    }
}

/// The field of the rarer extras of a document that holds its DialogLists.
#[derive(Default)]
pub(crate) struct DialogListsField(OnceCell<Box<DialogLists>>);

// SAFETY: Visits the elements of the list and the target in place, in memory that the document owns, which only the
//         dialog algorithms grow, write and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for DialogListsField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(lists) = self.0.get() else {
            return;
        };
        lists.open_dialogs_list.trace(visitor);
        // SAFETY: See above.
        unsafe { visitor.visit_owned_slots(&lists.dialog_pointerdown_target) };
    }
}

/// The DialogLists of `document`, if a dialog of it was ever opened.
fn dialog_lists<'a>(document: NodeRef) -> Option<&'a DialogLists> {
    rare_extras(document)?
        .rarer()?
        .dialog_lists
        .0
        .get()
        .map(|lists| &**lists)
}

/// The DialogLists of `document`, which are allocated if no dialog of it was ever opened.
fn ensure_dialog_lists<'a>(main_thread: &mut MainThread<'_>, document: NodeRef) -> &'a DialogLists {
    ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .dialog_lists
        .0
        .get_or_init(|| {
            Box::new(DialogLists {
                // Each Document has an open dialogs list, which is a list of dialog elements, initially empty.
                open_dialogs_list: NodeListField::new(),
                // Each Document has a dialog pointerdown target, which is an HTML dialog element or null, initially
                // null.
                dialog_pointerdown_target: NodeMember::null(),
            })
        })
}

/// The is modal flag of `dialog`, a dialog element.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#is-modal
#[inline(always)]
pub(crate) fn is_modal(dialog: NodeRef) -> bool {
    dialog
        .element_core()
        .expect("a dialog element is an element")
        .class_state()
        & DIALOG_IS_MODAL
        != 0
}

/// Whether `document` is blocked by a modal dialog: whether its top layer contains a modal dialog element.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#blocked-by-a-modal-dialog
pub(crate) fn document_is_blocked_by_a_modal_dialog(document: NodeRef) -> bool {
    (0..top_layer::top_layer_len(document)).rev().any(|index| {
        let element = top_layer::top_layer_element(document, index);
        element.class_id().is_a(NodeClassId::HTMLDialogElement) && is_modal(element)
    })
}

/// Sets the is modal flag of `dialog` to `is_modal`, and tells the style engine where it changes. Returns whether it
/// changed.
fn set_is_modal(main_thread: &mut MainThread<'_>, dialog: NodeRef, is_modal: bool) -> bool {
    let core = dialog.element_core().expect("a dialog element is an element");
    let state = core.class_state();
    if (state & DIALOG_IS_MODAL != 0) == is_modal {
        return false;
    }
    core.set_class_state(if is_modal {
        state | DIALOG_IS_MODAL
    } else {
        state & !DIALOG_IS_MODAL
    });
    hooks::dialog_step(main_thread, dialog, DialogStep::ModalStateChanged, is_modal);
    true
}

/// An exception that the dialog algorithms throw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogException {
    /// An "InvalidStateError" DOMException, as the dialog already has an open attribute.
    AlreadyOpen,
    /// An "InvalidStateError" DOMException, as the node document of the dialog is not fully active.
    DocumentNotFullyActive,
    /// An "InvalidStateError" DOMException, as the dialog is not connected.
    NotConnected,
    /// An "InvalidStateError" DOMException, as the dialog is in the popover showing state.
    OpenAsPopover,
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#queue-a-dialog-toggle-event-task
fn queue_a_dialog_toggle_event_task(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    mut old_state_is_open: bool,
    new_state_is_open: bool,
    source: Option<NodeRef>,
) {
    let core = dialog_core(&element);

    // 1. If element's dialog toggle task tracker is not null, then:
    let task_id = core.toggle_task_id.get();
    if task_id != 0 {
        // 1. Set oldState to element's dialog toggle task tracker's old state.
        old_state_is_open = core.toggle_old_state_is_open.get();

        // 2. Remove element's dialog toggle task tracker's task from its task queue.
        hooks::remove_task(main_thread, task_id);

        // 3. Set element's dialog toggle task tracker to null.
        core.toggle_task_id.set(0);
    }

    // 2. Queue an element task given the DOM manipulation task source and element to run the following steps:
    //    1. Fire an event named toggle at element, using ToggleEvent, with the oldState attribute initialized to
    //       oldState, the newState attribute initialized to newState, and the source attribute initialized to source.
    //    2. Set element's dialog toggle task tracker to null.
    // NB: C++ runs the task, whose second step calls rust_html_toggle_task_ran().
    let task_id = hooks::queue_toggle_event_task(
        main_thread,
        element,
        ToggleTaskTracker::Dialog,
        old_state_is_open,
        new_state_is_open,
        source,
    );

    // 3. Set element's dialog toggle task tracker to a struct with task set to the just-queued task and old state set
    //    to oldState.
    core.toggle_task_id.set(task_id);
    core.toggle_old_state_is_open.set(old_state_is_open);
}

/// The second step of the task that a dialog toggle event task queued, which sets the dialog toggle task tracker of
/// `dialog` to null.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#queue-a-dialog-toggle-event-task
pub(crate) fn toggle_task_ran(dialog: NodeRef) {
    // 2. Set element's dialog toggle task tracker to null.
    dialog_core(&dialog).toggle_task_id.set(0);
}

/// Adds an open attribute to `dialog`, whose value is the empty string.
fn add_open_attribute(main_thread: &mut MainThread<'_>, dialog: NodeRef) {
    set_an_attribute_value(main_thread, dialog, OPEN, ak::Utf16String::default(), 0, 0);
}

/// Removes the open attribute of `dialog`.
fn remove_open_attribute(main_thread: &mut MainThread<'_>, dialog: NodeRef) {
    // SAFETY: The interned local name lives for as long as the program does.
    let open = unsafe { BorrowedString::from_raw(OPEN) };
    remove_an_attribute_by_name(main_thread, dialog, open);
}

/// The focused area of the node document of `dialog`, or null for the viewport.
fn focused_area(main_thread: &mut MainThread<'_>, dialog: NodeRef) -> Option<NodeRef> {
    hooks::popover_step(main_thread, dialog.document(), PopoverStep::FocusedArea, None)
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-show
pub(crate) fn show(main_thread: &mut MainThread<'_>, this: NodeRef) -> Result<(), DialogException> {
    // 1. If this has an open attribute and the is modal flag of this is false, then return.
    if has_open_attribute(main_thread, this) && !is_modal(this) {
        return Ok(());
    }

    // 2. If this has an open attribute, then throw an "InvalidStateError" DOMException.
    if has_open_attribute(main_thread, this) {
        return Err(DialogException::AlreadyOpen);
    }

    // 3. If the result of firing an event named beforetoggle, using ToggleEvent, with the cancelable attribute
    //    initialized to true, the oldState attribute initialized to "closed", and the newState attribute initialized
    //    to "open" at this is false, then return.
    if !hooks::fire_beforetoggle_event(main_thread, this, true, false, None) {
        return Ok(());
    }

    // 4. If this has an open attribute, then return.
    if has_open_attribute(main_thread, this) {
        return Ok(());
    }

    // 5. Queue a dialog toggle event task given this, "closed", "open", and null.
    queue_a_dialog_toggle_event_task(main_thread, this, false, true, None);

    // 6. Add an open attribute to this, whose value is the empty string.
    add_open_attribute(main_thread, this);

    // 7. Set this's previously focused element to the focused element.
    let focused_element = focused_area(main_thread, this);
    dialog_core(&this)
        .previously_focused_element
        .set(focused_element.map(NodeRef::pointer));

    // 8. Let document be this's node document.
    // 9. Let hideUntil be the result of running topmost popover ancestor given this, document's showing hint popover
    //    list, null, and false.
    // 10. If hideUntil is null, then set hideUntil to the result of running topmost popover ancestor given this,
    //     document's showing auto popover list, null, and false.
    // 11. If hideUntil is null, then set hideUntil to document.
    // 12. Run hide all popovers until given hideUntil, false, and true.
    popover::hide_all_popovers_until_topmost_popover_ancestor(main_thread, this);

    // 13. Run the dialog focusing steps given this.
    focus::run_dialog_focusing_steps(main_thread, this);

    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-showmodal
pub(crate) fn show_modal(main_thread: &mut MainThread<'_>, this: NodeRef) -> Result<(), DialogException> {
    // The showModal() method steps are to show a modal dialog given this and null.
    show_a_modal_dialog(main_thread, this, None)
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#show-a-modal-dialog
fn show_a_modal_dialog(
    main_thread: &mut MainThread<'_>,
    subject: NodeRef,
    source: Option<NodeRef>,
) -> Result<(), DialogException> {
    // 1. If subject has an open attribute and is modal of subject is true, then return.
    if has_open_attribute(main_thread, subject) && is_modal(subject) {
        return Ok(());
    }

    // 2. If subject has an open attribute, then throw an "InvalidStateError" DOMException.
    if has_open_attribute(main_thread, subject) {
        return Err(DialogException::AlreadyOpen);
    }

    // 3. If subject's node document is not fully active, then throw an "InvalidStateError" DOMException.
    if !hooks::is_fully_active(main_thread, subject.document()) {
        return Err(DialogException::DocumentNotFullyActive);
    }

    // 4. If subject is not connected, then throw an "InvalidStateError" DOMException.
    if !subject.is_connected() {
        return Err(DialogException::NotConnected);
    }

    // 5. If subject is in the popover showing state, then throw an "InvalidStateError" DOMException.
    if popover::is_showing(subject) {
        return Err(DialogException::OpenAsPopover);
    }

    // 6. If the result of firing an event named beforetoggle, using ToggleEvent, with the cancelable attribute
    //    initialized to true, the oldState attribute initialized to "closed", the newState attribute initialized to
    //    "open", and the source attribute initialized to source at subject is false, then return.
    if !hooks::fire_beforetoggle_event(main_thread, subject, true, false, source) {
        return Ok(());
    }

    // 7. If subject has an open attribute, then return.
    if has_open_attribute(main_thread, subject) {
        return Ok(());
    }

    // 8. If subject is not connected, then return.
    if !subject.is_connected() {
        return Ok(());
    }

    // 9. If subject is in the popover showing state, then return.
    if popover::is_showing(subject) {
        return Ok(());
    }

    // 10. Queue a dialog toggle event task given subject, "closed", "open", and source.
    queue_a_dialog_toggle_event_task(main_thread, subject, false, true, source);

    // 11. Add an open attribute to subject, whose value is the empty string.
    add_open_attribute(main_thread, subject);

    // 12. Assert: subject's close watcher is not null.
    assert!(dialog_core(&subject).has_close_watcher.get());

    // 13. Set is modal of subject to true.
    let modal_state_changed = set_is_modal(main_thread, subject, true);

    // 14. Set subject's node document to be blocked by the modal dialog subject.
    // NB: The document is blocked by the topmost modal dialog in its top layer, so the inertness that blocking gives
    //     is updated once step 15 has added subject to it.

    // 15. If subject's node document's top layer does not already contain subject, then add an element to the top
    //     layer given subject.
    // AD-HOC: A dialog closed and re-shown before removals were processed is contained only as a pending removal;
    //         adding again cancels that pending removal.
    if !top_layer::is_contained_in_top_layer(subject) || top_layer::is_contained_in_pending_top_layer_removals(subject)
    {
        top_layer::add_an_element_to_the_top_layer(main_thread, subject);
    }
    if modal_state_changed {
        hooks::dialog_step(main_thread, subject, DialogStep::BlockingChanged, true);
    }

    // 16. Set subject's previously focused element to the focused element.
    let focused_element = focused_area(main_thread, subject);
    dialog_core(&subject)
        .previously_focused_element
        .set(focused_element.map(NodeRef::pointer));

    // 17. Let document be subject's node document.
    // 18. Let hideUntil be the result of running topmost popover ancestor given subject, document's showing hint
    //     popover list, null, and false.
    // 19. If hideUntil is null, then set hideUntil to the result of running topmost popover ancestor given subject,
    //     document's showing auto popover list, null, and false.
    // 20. If hideUntil is null, then set hideUntil to document.
    // 21. Run hide all popovers until given hideUntil, false, and true.
    popover::hide_all_popovers_until_topmost_popover_ancestor(main_thread, subject);

    // 22. Run the dialog focusing steps given subject.
    focus::run_dialog_focusing_steps(main_thread, subject);

    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-close
pub(crate) fn close(main_thread: &mut MainThread<'_>, this: NodeRef, return_value: Option<ak::Utf16String>) {
    // 1. If returnValue is not given, then set it to null.
    // 2. Close the dialog this with returnValue and null.
    close_the_dialog(main_thread, this, return_value, None);
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-requestclose
pub(crate) fn request_close(main_thread: &mut MainThread<'_>, this: NodeRef, return_value: Option<ak::Utf16String>) {
    // 1. If returnValue is not given, then set it to null.
    // 2. Request to close the dialog this with returnValue and null.
    request_to_close_the_dialog(main_thread, this, return_value, None);
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-request-close
fn request_to_close_the_dialog(
    main_thread: &mut MainThread<'_>,
    subject: NodeRef,
    return_value: Option<ak::Utf16String>,
    source: Option<NodeRef>,
) {
    // 1. If subject does not have an open attribute, then return.
    if !has_open_attribute(main_thread, subject) {
        return;
    }

    // 2. If subject is not connected or subject's node document is not fully active, then return.
    if !subject.is_connected() || !hooks::is_fully_active(main_thread, subject.document()) {
        return;
    }

    // 3. Assert: subject's close watcher is not null.
    let core = dialog_core(&subject);
    assert!(core.has_close_watcher.get());

    // 4. Set subject's enable close watcher for request close to true.
    core.enable_close_watcher_for_request_close.set(true);

    // 5. Set subject's request close return value to returnValue.
    set_request_close_return_value(core, return_value);

    // 6. Set subject's request close source element to source.
    core.request_close_source_element.set(source.map(NodeRef::pointer));

    // 7. Request to close subject's close watcher with false.
    close_watcher::request_to_close_for_element(main_thread, ElementCloseWatcher::Dialog, subject);

    // 8. Set subject's enable close watcher for request close to false.
    core.enable_close_watcher_for_request_close.set(false);
}

/// Sets the request close return value of the dialog whose core is `core` to `value`.
fn set_request_close_return_value(core: &DialogCore, value: Option<ak::Utf16String>) {
    // SAFETY: Nothing borrows the request close return value across a change to it.
    let old_value = unsafe { core::ptr::replace(core.request_close_return_value.get(), value) };
    drop(old_value);
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-returnvalue
pub(crate) fn return_value(this: NodeRef) -> ak::Utf16String {
    // The returnValue IDL attribute, on getting, must return the last value to which it was set.
    // SAFETY: Nothing writes the return value while it is read.
    unsafe { (*dialog_core(&this).return_value.get()).clone() }
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-returnvalue
pub(crate) fn set_return_value(this: NodeRef, value: ak::Utf16String) {
    // On setting, it must be set to the new value.
    // SAFETY: Nothing borrows the return value across a change to it.
    let old_value = unsafe { core::ptr::replace(dialog_core(&this).return_value.get(), value) };
    drop(old_value);
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-closedby
pub(crate) fn closed_by(main_thread: &MainThread<'_>, this: NodeRef) -> ak::Utf16String {
    // The closedBy getter steps are to return the keyword corresponding to the computed closed-by state given this.
    let keyword = match computed_closed_by_state(main_thread, this) {
        ClosedByState::Any => "any",
        ClosedByState::CloseRequest => "closerequest",
        ClosedByState::None => "none",
    };
    ak::Utf16String::from_ascii(keyword.as_bytes())
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-closedby
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#xattr-reflectsetter
pub(crate) fn set_closed_by(main_thread: &mut MainThread<'_>, this: NodeRef, value: ak::Utf16String) {
    // NB: closedBy is [ReflectSetter], whose setter steps set the closedby content attribute to the given value.
    let local_name = ak::Utf16FlyString::from_utf8("closedby");
    set_an_attribute_value(main_thread, this, local_name.raw_identity(), value, 0, 0);
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#close-the-dialog
pub(crate) fn close_the_dialog(
    main_thread: &mut MainThread<'_>,
    subject: NodeRef,
    result: Option<ak::Utf16String>,
    source: Option<NodeRef>,
) {
    // 1. If subject does not have an open attribute, then return.
    if !has_open_attribute(main_thread, subject) {
        return;
    }

    // 2. Fire an event named beforetoggle, using ToggleEvent, with the oldState attribute initialized to "open", the
    //    newState attribute initialized to "closed", and the source attribute initialized to source at subject.
    hooks::fire_beforetoggle_event(main_thread, subject, false, true, source);

    // 3. If subject does not have an open attribute, then return.
    if !has_open_attribute(main_thread, subject) {
        return;
    }

    // 4. Queue a dialog toggle event task given subject, "open", "closed", and source.
    queue_a_dialog_toggle_event_task(main_thread, subject, true, false, source);

    // 5. Remove subject's open attribute.
    remove_open_attribute(main_thread, subject);

    // 6. If is modal of subject is true, then request an element to be removed from the top layer given subject.
    if is_modal(subject) {
        top_layer::request_an_element_to_be_removed_from_the_top_layer(main_thread, subject);
    }

    // 7. Let wasModal be the value of subject's is modal flag.
    let was_modal = is_modal(subject);

    // 8. Set is modal of subject to false.
    // NB: The document is no longer blocked by subject, which only a pending removal keeps in the top layer.
    if set_is_modal(main_thread, subject, false) {
        hooks::dialog_step(main_thread, subject, DialogStep::BlockingChanged, false);
    }

    // 9. If result is not null, then set subject's returnValue attribute to result.
    if let Some(result) = result {
        set_return_value(subject, result);
    }

    let core = dialog_core(&subject);

    // 10. Set subject's request close return value to null.
    set_request_close_return_value(core, None);

    // 11. Set subject's request close source element to null.
    core.request_close_source_element.set(None);

    // 12. If subject's previously focused element is not null, then:
    // SAFETY: The element keeps its previously focused element alive.
    if let Some(element) = unsafe { NodeRef::from_member(&core.previously_focused_element) } {
        // 1. Let element be subject's previously focused element.
        // 2. Set subject's previously focused element to null.
        core.previously_focused_element.set(None);

        // 3. If subject's node document's focused area of the document's DOM anchor is a shadow-including inclusive
        //    descendant of subject, or wasModal is true, then run the focusing steps for element; the viewport should
        //    not be scrolled by doing this step.
        let focused_element = focused_area(main_thread, subject);
        let is_focus_within_dialog =
            focused_element.is_some_and(|focused| is_shadow_including_inclusive_descendant_of(focused, subject));
        if is_focus_within_dialog || was_modal {
            hooks::popover_step(
                main_thread,
                element,
                PopoverStep::RunFocusingStepsWithoutScrolling,
                None,
            );
        }
    }

    // 13. Queue an element task on the user interaction task source given the subject element to fire an event named
    //     close at subject.
    hooks::dialog_step(main_thread, subject, DialogStep::QueueCloseEventTask, false);
}

/// A state of the closedby attribute, as a computed closed-by state.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#attr-dialog-closedby
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClosedByState {
    Any,
    CloseRequest,
    None,
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#computed-closed-by-state
fn computed_closed_by_state(main_thread: &MainThread<'_>, dialog: NodeRef) -> ClosedByState {
    let state = attribute(as_element(main_thread, dialog), "closedby").and_then(|closedby| {
        let closedby = closedby.units();
        if equals_ignoring_case(closedby, "any") {
            Some(ClosedByState::Any)
        } else if equals_ignoring_case(closedby, "closerequest") {
            Some(ClosedByState::CloseRequest)
        } else if equals_ignoring_case(closedby, "none") {
            Some(ClosedByState::None)
        } else {
            None
        }
    });

    // 1. If the state of dialog's closedby attribute is Auto:
    // NB: The missing value default and the invalid value default are both the Auto state.
    let Some(state) = state else {
        // 1. If dialog's is modal is true, then return Close Request.
        if is_modal(dialog) {
            return ClosedByState::CloseRequest;
        }

        // 2. Return None.
        return ClosedByState::None;
    };

    // 2. Return the state of dialog's closedby attribute.
    state
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#set-the-dialog-close-watcher
fn set_the_dialog_close_watcher(main_thread: &mut MainThread<'_>, dialog: NodeRef) {
    let core = dialog_core(&dialog);

    // 1. Assert: dialog's close watcher is null.
    assert!(!core.has_close_watcher.get());

    // 2. Assert: dialog has an open attribute and dialog's node document is fully active.
    assert!(has_open_attribute(main_thread, dialog));

    // 3. Set dialog's close watcher to the result of establishing a close watcher given dialog's relevant global
    //    object, with:
    //    - cancelAction given canPreventClose being to return the result of firing an event named cancel at dialog,
    //      with the cancelable attribute initialized to canPreventClose.
    //    - closeAction being to close the dialog given dialog, dialog's request close return value, and dialog's
    //      request close source element.
    //    - getEnabledState being to return true if dialog's enable close watcher for request close is true or dialog's
    //      computed closed-by state is not None; otherwise false.
    close_watcher::establish_for_element(main_thread, ElementCloseWatcher::Dialog, dialog);
    core.has_close_watcher.set(true);
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-setup-steps
fn run_dialog_setup_steps(main_thread: &mut MainThread<'_>, subject: NodeRef) {
    // 1. Assert: subject has an open attribute.
    assert!(has_open_attribute(main_thread, subject));

    // 2. Assert: subject is connected.
    assert!(subject.is_connected());

    // 3. Assert: subject's node document's open dialogs list does not contain subject.
    let lists = ensure_dialog_lists(main_thread, subject.document());
    assert!(!lists.open_dialogs_list.contains(subject));

    // 4. Add subject to subject's node document's open dialogs list.
    lists.open_dialogs_list.push(subject);

    // 5. Set the dialog close watcher with subject.
    set_the_dialog_close_watcher(main_thread, subject);
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-cleanup-steps
fn run_dialog_cleanup_steps(main_thread: &mut MainThread<'_>, subject: NodeRef) {
    // 1. Remove subject from subject's node document's open dialogs list.
    if let Some(lists) = dialog_lists(subject.document())
        && let Some(index) = lists.open_dialogs_list.position(subject)
    {
        lists.open_dialogs_list.remove(index);
    }

    // 2. If subject's close watcher is not null, then:
    let core = dialog_core(&subject);
    if core.has_close_watcher.get() {
        // 1. Destroy subject's close watcher.
        close_watcher::destroy_for_element(main_thread, ElementCloseWatcher::Dialog, subject);

        // 2. Set subject's close watcher to null.
        core.has_close_watcher.set(false);
    }
}

/// Whether `command`, the value the command getter of a button returns, is in the state whose keyword is `keyword`.
fn command_is(command: &ak::Utf16String, keyword: &str) -> bool {
    units_equal_ascii(command.as_units(), keyword)
}

/// The is valid command steps of dialog elements.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#the-dialog-element:is-valid-command-steps
pub(crate) fn is_valid_command(command: &ak::Utf16String) -> bool {
    // 1. If command is in the Close state, the Request Close state, or the Show Modal state, then return true.
    // 2. Return false.
    command_is(command, "close") || command_is(command, "request-close") || command_is(command, "show-modal")
}

/// The command steps of dialog elements.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#the-dialog-element:command-steps
pub(crate) fn command_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    source: NodeRef,
    command: &ak::Utf16String,
) {
    // 1. If element is in the popover showing state, then return.
    if popover::is_showing(element) {
        return;
    }

    // 2. If command is in the Close state and element has an open attribute, then close the dialog given element with
    //    source's optional value and source.
    if command_is(command, "close") && has_open_attribute(main_thread, element) {
        let optional_value = button::optional_value(main_thread, source);
        close_the_dialog(main_thread, element, optional_value, Some(source));
    }

    // 3. If command is in the Request Close state and element has an open attribute, then request to close the dialog
    //    element with source's optional value and source.
    if command_is(command, "request-close") && has_open_attribute(main_thread, element) {
        let optional_value = button::optional_value(main_thread, source);
        request_to_close_the_dialog(main_thread, element, optional_value, Some(source));
    }

    // 4. If command is the Show Modal state and element does not have an open attribute, then show a modal dialog given
    //    element and source.
    if command_is(command, "show-modal") && !has_open_attribute(main_thread, element) {
        show_a_modal_dialog(main_thread, element, Some(source))
            .unwrap_or_else(|_| unreachable!("the activation behavior only shows a connected dialog"));
    }
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#nearest-clicked-dialog
fn nearest_clicked_dialog(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    client_x: f64,
    client_y: f64,
) -> Option<NodeRef> {
    // To find the nearest clicked dialog, given a PointerEvent event:

    // 1. Let target be event's target.
    // NB: C++ passes the target, which the event does not have yet.

    // 2. If target is a dialog element, target has an open attribute, target's is modal is true, and event's clientX
    //    and clientY are outside the bounds of target, then return null.
    if target.class_id() == NodeClassId::HTMLDialogElement
        && has_open_attribute(main_thread, target)
        && is_modal(target)
        && !hooks::bounding_client_rect_contains(main_thread, target, client_x, client_y)
    {
        return None;
    }

    // 3. Let currentNode be target.
    let mut current_node = target;

    // 4. While currentNode is not null:
    loop {
        // 1. If currentNode is a dialog element and currentNode has an open attribute, then return currentNode.
        if current_node.class_id() == NodeClassId::HTMLDialogElement && has_open_attribute(main_thread, current_node) {
            return Some(current_node);
        }

        // 2. Set currentNode to currentNode's parent in the flat tree.
        // NB: Only HTML elements are dialog elements, so the search goes on at the nearest flat tree ancestor that is
        //     one.
        current_node = flat_tree_ancestor_html_element(current_node)?;
    }

    // 5. Return null.
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#light-dismiss-open-dialogs
fn light_dismiss_open_dialogs(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    event_type: LightDismissEventType,
    client_x: f64,
    client_y: f64,
) {
    // To light dismiss open dialogs, given a PointerEvent event:

    // 1. Assert: event's isTrusted attribute is true.
    // 2. Let document be event's target's node document.
    // NB: C++ asserts that the event is trusted, and passes its target, which the event does not have yet.
    let document = target.document();

    // 3. If document's open dialogs list is empty, then return.
    let Some(lists) = dialog_lists(document) else {
        return;
    };
    if lists.open_dialogs_list.is_empty() {
        return;
    }

    // 4. Let ancestor be the result of running nearest clicked dialog given event.
    let ancestor = nearest_clicked_dialog(main_thread, target, client_x, client_y);

    // 5. If event's type is "pointerdown", then set document's dialog pointerdown target to ancestor.
    if event_type == LightDismissEventType::PointerDown {
        lists.dialog_pointerdown_target.set(ancestor.map(NodeRef::pointer));
    }

    // 6. If event's type is "pointerup", then:
    if event_type == LightDismissEventType::PointerUp {
        // 1. Let sameTarget be true if ancestor is document's dialog pointerdown target.
        let same_target = ancestor.map(NodeRef::pointer) == lists.dialog_pointerdown_target.get();

        // 2. Set document's dialog pointerdown target to null.
        lists.dialog_pointerdown_target.set(None);

        // 3. If sameTarget is false, then return.
        if !same_target {
            return;
        }

        // 4. Let topmostDialog be the last element of document's open dialogs list.
        let open_dialogs = &lists.open_dialogs_list;
        let topmost_dialog = open_dialogs.get(open_dialogs.len() - 1);

        // 5. If ancestor is topmostDialog, then return.
        if ancestor == Some(topmost_dialog) {
            return;
        }

        // 6. If topmostDialog's computed closed-by state is not Any, then return.
        if computed_closed_by_state(main_thread, topmost_dialog) != ClosedByState::Any {
            return;
        }

        // 7. Assert: topmostDialog's close watcher is not null.
        assert!(dialog_core(&topmost_dialog).has_close_watcher.get());

        // 8. Request to close topmostDialog's close watcher with false.
        // NB: This requests to close the dialog with null and null, as its requestClose() method does, which enables
        //     its close watcher for the request.
        request_to_close_the_dialog(main_thread, topmost_dialog, None, None);
    }
}

/// The insertion steps of dialog elements.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#the-dialog-element:html-element-insertion-steps
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    // The dialog HTML element insertion steps, given insertedNode, are:

    // 1. If insertedNode's node document is not fully active, then return.
    if !hooks::is_fully_active(main_thread, inserted_node.document()) {
        return;
    }

    // 2. If insertedNode has an open attribute and is connected, then run the dialog setup steps given insertedNode.
    if has_open_attribute(main_thread, inserted_node) && inserted_node.is_connected() {
        run_dialog_setup_steps(main_thread, inserted_node);
    }
}

/// The removing steps of dialog elements.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#the-dialog-element:html-element-removing-steps
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    removed_node: NodeRef,
    _: IsSubtreeRoot,
    _: NodeRef,
    _: NodeRef,
) {
    // The dialog HTML element removing steps, given removedNode, isSubtreeRoot, and oldAncestor are:

    // 1. If removedNode has an open attribute, then run the dialog cleanup steps given removedNode.
    if has_open_attribute(main_thread, removed_node) {
        run_dialog_cleanup_steps(main_thread, removed_node);
    }

    // 2. If removedNode's node document's top layer contains removedNode, then remove an element from the top layer
    //    immediately given removedNode.
    if top_layer::is_contained_in_top_layer(removed_node) {
        top_layer::remove_an_element_from_the_top_layer_immediately(main_thread, removed_node);
    }

    // 3. Set is modal of removedNode to false.
    if set_is_modal(main_thread, removed_node, false) {
        hooks::dialog_step(main_thread, removed_node, DialogStep::BlockingChanged, false);
    }
}

/// The attribute change steps of dialog elements.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#the-dialog-element:concept-element-attributes-change-ext
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    // The following attribute change steps, given element, localName, oldValue, value, and namespace are used for
    // dialog elements:

    // 1. If namespace is not null, then return.
    if name.namespace().is_some() {
        return;
    }

    // 2. If localName is not open, then return.
    if !units_equal_ascii(name.local_name().units(), "open") {
        return;
    }

    let has_old_value = old_value.is_some();
    let has_value = has_open_attribute(main_thread, element);
    hooks::dialog_step(main_thread, element, DialogStep::OpenStateChanged, has_value);

    // 3. If value is null and oldValue is not null, then run the dialog cleanup steps given element.
    if !has_value && has_old_value {
        run_dialog_cleanup_steps(main_thread, element);
    }

    // 4. If element's node document is not fully active, then return.
    if !hooks::is_fully_active(main_thread, element.document()) {
        return;
    }

    // 5. If element is not connected, then return.
    if !element.is_connected() {
        return;
    }

    // 6. If value is not null and oldValue is null, then run the dialog setup steps given element.
    if has_value && !has_old_value {
        run_dialog_setup_steps(main_thread, element);
    }
}

/// The closeAction of the close watcher of `dialog`, which is to close the dialog given dialog, dialog's request close
/// return value, and dialog's request close source element.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#set-the-dialog-close-watcher
pub(crate) fn close_watcher_close_action(main_thread: &mut MainThread<'_>, dialog: NodeRef) {
    let core = dialog_core(&dialog);
    // SAFETY: Nothing writes the request close return value while it is read.
    let request_close_return_value = unsafe { (*core.request_close_return_value.get()).clone() };
    // SAFETY: The element keeps its request close source element alive.
    let request_close_source_element = unsafe { NodeRef::from_member(&core.request_close_source_element) };
    close_the_dialog(
        main_thread,
        dialog,
        request_close_return_value,
        request_close_source_element,
    );
}

/// The getEnabledState of the close watcher of `dialog`, which is to return true if dialog's enable close watcher for
/// request close is true or dialog's computed closed-by state is not None; otherwise false.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#set-the-dialog-close-watcher
pub(crate) fn close_watcher_is_enabled(main_thread: &MainThread<'_>, dialog: NodeRef) -> bool {
    dialog_core(&dialog).enable_close_watcher_for_request_close.get()
        || computed_closed_by_state(main_thread, dialog) != ClosedByState::None
}

/// Runs light dismiss activities for a trusted pointer event of `event_type` whose target is `target`, and whose
/// clientX and clientY are `client_x` and `client_y`.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#run-light-dismiss-activities
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_run_light_dismiss_activities(
    target: &NodeCell,
    event_type: LightDismissEventType,
    client_x: f64,
    client_y: f64,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let target = unsafe { NodeRef::from_cell(target, &main_thread) };

    // To run light dismiss activities, given a PointerEvent event:

    // 1. Run light dismiss open popovers with event.
    popover::light_dismiss_open_popovers(&mut main_thread, target, event_type);

    // 2. Run light dismiss open dialogs with event.
    light_dismiss_open_dialogs(&mut main_thread, target, event_type, client_x, client_y);
}
