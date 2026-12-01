/*
 * Copyright (c) 2024-present, the Ladybird developers.
 * Copyright (c) 2024, Felipe Muñoz Mazur <felipe.munoz.mazur@protonmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Close watchers and the close watcher manager of a Window,
//! https://html.spec.whatwg.org/multipage/interaction.html#close-requests-and-close-watchers
//!
//! A Window points at its close watcher manager from a CloseWatcherManagerField, allocated the first time it is needed,
//! and traces it from its visit_edges(). The groups of the manager own the close watchers, so a close watcher is active
//! for as long as a group holds it, and destroying it drops it. Who established a close watcher finds it again by what
//! it does: a popover or a dialog element has at most one active close watcher of its kind, and a CloseWatcher object
//! at most one internal close watcher, so each keeps only whether its close watcher is null, and asks the manager of its
//! window for the rest. Each close watcher also has an id that its manager never hands out again, which the algorithms
//! here hold across the script that the cancel action runs, as the close watcher may be destroyed, and another one
//! established for the same element, while it runs.
//!
//! The cancel and close actions of a CloseWatcher object fire events at it, which the Rust bindings do through the
//! functions they hand over as they establish its internal close watcher, see Bindings/Rust/src/html/close_watcher.rs.
//! The state of the window itself and the cancel event of dialogs are C++'s, which the algorithms here reach through
//! hooks.

use core::cell::Cell;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;
use libgc_api::capi::GCVisitor;

use crate::dom::event_target::EventTargetCell;
use crate::dom::event_target::EventTargetRef;
use crate::dom::hooks;
use crate::dom::hooks::WindowStep;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::trace::WrappableMember;
use crate::html::dialog;
use crate::html::popover;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The id of a close watcher, unique among those its manager ever established.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseWatcherId(u64);

/// What a close watcher does: its cancel action, close action and get enabled state.
enum CloseWatcherAction {
    /// The popover close watcher of an HTML element.
    /// https://html.spec.whatwg.org/multipage/popover.html#popover-close-watcher
    Popover(NodeMember),
    /// The close watcher of a dialog element.
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-close-watcher
    Dialog(NodeMember),
    /// The internal close watcher of a CloseWatcher object, which the Rust bindings own.
    /// https://html.spec.whatwg.org/multipage/interaction.html#internal-close-watcher
    Script(WrappableMember),
}

/// A CloseWatcherAction held on the stack, across script.
#[derive(Clone, Copy)]
enum HeldAction {
    Popover(NodeRef),
    Dialog(NodeRef),
    Script(NonNull<c_void>),
}

impl CloseWatcherAction {
    fn hold(&self) -> HeldAction {
        // SAFETY: The manager keeps the cells of its close watchers alive, and the held action is kept on the stack.
        match self {
            Self::Popover(element) => HeldAction::Popover(
                unsafe { NodeRef::from_member(element) }.expect("a popover close watcher has its element"),
            ),
            Self::Dialog(dialog) => HeldAction::Dialog(
                unsafe { NodeRef::from_member(dialog) }.expect("a dialog close watcher has its dialog"),
            ),
            Self::Script(object) => HeldAction::Script(object.get().expect("a script close watcher has its object")),
        }
    }

    fn is(&self, kind: ElementCloseWatcher, element: NodeRef) -> bool {
        let ((Self::Popover(member), ElementCloseWatcher::Popover)
        | (Self::Dialog(member), ElementCloseWatcher::Dialog)) = (self, kind)
        else {
            return false;
        };
        member.get() == Some(element.pointer())
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#close-watcher
struct CloseWatcher {
    id: CloseWatcherId,
    /// The cancel action, close action and get enabled state.
    action: CloseWatcherAction,
    /// https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-is-running-cancel-action
    is_running_cancel_action: Cell<bool>,
}

/// https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-manager
struct CloseWatcherManager {
    /// https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-manager-groups
    groups: UnsafeCell<Vec<Vec<CloseWatcher>>>,
    /// https://html.spec.whatwg.org/multipage/interaction.html#allowed-number-of-groups
    allowed_number_of_groups: Cell<u32>,
    /// https://html.spec.whatwg.org/multipage/interaction.html#next-user-interaction-allows-a-new-group
    next_user_interaction_allows_a_new_group: Cell<bool>,
    /// The id of the next close watcher the manager establishes.
    next_id: Cell<u64>,
}

impl CloseWatcherManager {
    fn new() -> Self {
        Self {
            // Groups, a list of lists of close watchers, initially empty.
            groups: UnsafeCell::new(Vec::new()),
            // Allowed number of groups, a number, initially 1.
            allowed_number_of_groups: Cell::new(1),
            // Next user interaction allows a new group, a boolean, initially true.
            next_user_interaction_allows_a_new_group: Cell::new(true),
            next_id: Cell::new(1),
        }
    }

    /// The groups, read for as long as the borrow lasts, during which nothing may call out of this module.
    fn groups(&self) -> &Vec<Vec<CloseWatcher>> {
        // SAFETY: Only the main thread writes the groups, through groups_mut(), whose borrow ends before anything reads
        //         them again. Tracing reads them while the main thread is stopped.
        unsafe { &*self.groups.get() }
    }

    /// The groups, written for as long as the borrow lasts, during which nothing may call out of this module.
    #[allow(clippy::mut_from_ref)]
    fn groups_mut(&self) -> &mut Vec<Vec<CloseWatcher>> {
        // SAFETY: See groups(); no other borrow of the groups is held while this one is.
        unsafe { &mut *self.groups.get() }
    }

    /// The close watcher with `id`, if it is active.
    fn find(&self, id: CloseWatcherId) -> Option<&CloseWatcher> {
        self.groups()
            .iter()
            .flatten()
            .find(|close_watcher| close_watcher.id == id)
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-active
    fn is_active(&self, id: CloseWatcherId) -> bool {
        // A close watcher closeWatcher is active if closeWatcher's window's close watcher manager's groups contains any
        // list which contains closeWatcher.
        self.find(id).is_some()
    }
}

/// A field of HTML::Window that points at its close watcher manager, or is null until the window needs one.
#[repr(C)]
pub struct CloseWatcherManagerField {
    manager: Cell<*mut c_void>,
}

const _: () = assert!(size_of::<CloseWatcherManagerField>() == 8 && align_of::<CloseWatcherManagerField>() == 8);

impl CloseWatcherManagerField {
    /// The manager, if the window has one.
    fn get<'a>(&self) -> Option<&'a CloseWatcherManager> {
        // SAFETY: The field points at a manager that only this module allocates and frees, and that lives as long as
        //         the window.
        unsafe { self.manager.get().cast::<CloseWatcherManager>().as_ref() }
    }

    /// The manager, which is allocated if the window has none yet.
    fn ensure<'a>(&self) -> &'a CloseWatcherManager {
        if self.manager.get().is_null() {
            self.manager
                .set(Box::into_raw(Box::new(CloseWatcherManager::new())).cast());
        }
        self.get().expect("the manager was allocated")
    }
}

// SAFETY: Visits the elements and objects of the close watchers in place, in the allocation the window owns, which only
//         the algorithms here grow, write and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for CloseWatcherManagerField {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(manager) = self.get() else {
            return;
        };
        // SAFETY: Tracing runs while the main thread, which alone writes the groups, is stopped.
        let groups = unsafe { &*manager.groups.get() };
        for close_watcher in groups.iter().flatten() {
            // SAFETY: See above.
            unsafe {
                match &close_watcher.action {
                    CloseWatcherAction::Popover(element) | CloseWatcherAction::Dialog(element) => {
                        visitor.visit_owned_slots(element);
                    }
                    CloseWatcherAction::Script(object) => visitor.visit_owned_slots(object),
                }
            }
        }
    }
}

/// The close watcher manager of `window`, which is allocated if it has none yet.
fn manager_of<'a>(main_thread: &mut MainThread<'_>, window: EventTargetRef) -> &'a CloseWatcherManager {
    let field = hooks::close_watcher_manager(main_thread, window);
    // SAFETY: The window owns the field, and outlives the borrow, which nothing holds across script.
    unsafe { field.as_ref() }.ensure()
}

/// The close watcher manager of `window`, if it has one.
fn existing_manager_of<'a>(
    main_thread: &mut MainThread<'_>,
    window: EventTargetRef,
) -> Option<&'a CloseWatcherManager> {
    let field = hooks::close_watcher_manager(main_thread, window);
    // SAFETY: See manager_of().
    unsafe { field.as_ref() }.get()
}

/// Whether `window`'s associated Document is fully active.
fn associated_document_is_fully_active(main_thread: &mut MainThread<'_>, window: EventTargetRef) -> bool {
    hooks::window_step(main_thread, window, WindowStep::AssociatedDocumentIsFullyActive)
}

/// What the Rust bindings do for the internal close watchers of CloseWatcher objects.
pub struct CloseWatcherScriptOps {
    /// Fires an event named cancel at the CloseWatcher object whose cell starts at `object`, with the cancelable
    /// attribute initialized to `cancelable`, and answers the result.
    pub fire_cancel_event: unsafe fn(object: NonNull<c_void>, cancelable: bool) -> bool,
    /// Fires an event named close at the CloseWatcher object whose cell starts at `object`.
    pub fire_close_event: unsafe fn(object: NonNull<c_void>),
}

/// The operations of the Rust bindings, which they hand over with the first internal close watcher they establish,
/// before any close watcher acts as one, and which never change after that.
#[repr(transparent)]
struct RegisteredScriptOps(Cell<Option<&'static CloseWatcherScriptOps>>);

// SAFETY: Only the main thread, which establishes and runs every close watcher, reads and writes the table.
unsafe impl Sync for RegisteredScriptOps {}

static SCRIPT_OPS: RegisteredScriptOps = RegisteredScriptOps(Cell::new(None));

fn script_ops() -> &'static CloseWatcherScriptOps {
    SCRIPT_OPS
        .0
        .get()
        .expect("a script close watcher is established with the operations of the Rust bindings")
}

/// Runs the cancel action of a close watcher that does `action`, given `can_prevent_close`.
///
/// Can run script, allocate and change the tree.
fn run_cancel_action(main_thread: &mut MainThread<'_>, action: HeldAction, can_prevent_close: bool) -> bool {
    match action {
        // - cancelAction being to return true.
        HeldAction::Popover(_) => true,
        // - cancelAction given canPreventClose being to return the result of firing an event named cancel at dialog,
        //   with the cancelable attribute initialized to canPreventClose.
        HeldAction::Dialog(dialog) => hooks::fire_cancel_event(main_thread, dialog, can_prevent_close),
        // - cancelAction given canPreventClose being to return the result of firing an event named cancel at this, with
        //   the cancelable attribute initialized to canPreventClose.
        // SAFETY: The object is live, held on the stack.
        HeldAction::Script(object) => unsafe { (script_ops().fire_cancel_event)(object, can_prevent_close) },
    }
}

/// Runs the close action of a close watcher that does `action`.
///
/// Can run script, allocate and change the tree.
fn run_close_action(main_thread: &mut MainThread<'_>, action: HeldAction) {
    match action {
        // - closeAction being to hide a popover given element, true, true, false, and null.
        HeldAction::Popover(element) => popover::close_watcher_close_action(main_thread, element),
        // - closeAction being to close the dialog given dialog, dialog's request close return value, and dialog's
        //   request close source element.
        HeldAction::Dialog(dialog) => dialog::close_watcher_close_action(main_thread, dialog),
        // - closeAction being to fire an event named close at this.
        // SAFETY: The object is live, held on the stack.
        HeldAction::Script(object) => unsafe { (script_ops().fire_close_event)(object) },
    }
}

/// Runs the get enabled state of a close watcher that does `action`.
///
/// Runs no script, and leaves the tree as it is.
fn get_enabled_state(main_thread: &MainThread<'_>, action: HeldAction) -> bool {
    match action {
        // - getEnabledState being to return true.
        HeldAction::Popover(_) | HeldAction::Script(_) => true,
        // - getEnabledState being to return true if dialog's enable close watcher for request close is true or dialog's
        //   computed closed-by state is not None; otherwise false.
        HeldAction::Dialog(dialog) => dialog::close_watcher_is_enabled(main_thread, dialog),
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#establish-a-close-watcher
fn establish_a_close_watcher(
    main_thread: &mut MainThread<'_>,
    window: EventTargetRef,
    action: CloseWatcherAction,
) -> CloseWatcherId {
    // 1. Assert: window's associated Document is fully active.
    assert!(associated_document_is_fully_active(main_thread, window));

    // 2. Let closeWatcher be a new close watcher, with
    //    window: window
    //    cancel action: cancelAction
    //    close action: closeAction
    //    is running cancel action: false
    //    get enabled state: getEnabledState
    // 3. Let manager be window's close watcher manager.
    let manager = manager_of(main_thread, window);
    let id = CloseWatcherId(manager.next_id.get());
    manager.next_id.set(id.0 + 1);
    let close_watcher = CloseWatcher {
        id,
        action,
        is_running_cancel_action: Cell::new(false),
    };

    // 4. If manager's groups's size is less than manager's allowed number of groups, then append « closeWatcher » to
    //    manager's groups.
    let groups = manager.groups_mut();
    if groups.len() < manager.allowed_number_of_groups.get() as usize {
        groups.push(vec![close_watcher]);
    }
    // 5. Otherwise:
    else {
        // 1. Assert: manager's groups's size is at least 1 in this branch, since manager's allowed number of groups is
        //    always at least 1.
        // 2. Append closeWatcher to manager's groups's last item.
        groups
            .last_mut()
            .expect("the allowed number of groups is at least 1")
            .push(close_watcher);
    }

    // 6. Set manager's next user interaction allows a new group to true.
    manager.next_user_interaction_allows_a_new_group.set(true);

    // 7. Return closeWatcher.
    id
}

/// https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-request-close
fn request_to_close(
    main_thread: &mut MainThread<'_>,
    window: EventTargetRef,
    id: CloseWatcherId,
    require_history_action_activation: bool,
) -> bool {
    let manager = manager_of(main_thread, window);

    // 1. If closeWatcher is not active, then return true.
    let Some(close_watcher) = manager.find(id) else {
        return true;
    };
    let action = close_watcher.action.hold();
    let is_running_cancel_action = close_watcher.is_running_cancel_action.get();

    // 2. If the result of running closeWatcher's get enabled state is false, then return true.
    if !get_enabled_state(main_thread, action) {
        return true;
    }

    // 3. If closeWatcher's is running cancel action is true, then return true.
    if is_running_cancel_action {
        return true;
    }

    // 4. Let window be closeWatcher's window.
    // 5. If window's associated Document is not fully active, then return true.
    if !associated_document_is_fully_active(main_thread, window) {
        return true;
    }

    // 6. Let canPreventClose be true if requireHistoryActionActivation is false, or if window's close watcher
    //    manager's groups's size is less than window's close watcher manager's allowed number of groups, and window has
    //    history-action activation; otherwise false.
    let can_prevent_close = !require_history_action_activation
        || (manager.groups().len() < manager.allowed_number_of_groups.get() as usize
            && hooks::window_step(main_thread, window, WindowStep::HasHistoryActionActivation));

    // 7. Set closeWatcher's is running cancel action to true.
    // NB: The close watcher is active, which find() answered above, and nothing changed the groups since.
    manager
        .find(id)
        .expect("the close watcher is still active")
        .is_running_cancel_action
        .set(true);

    // 8. Let shouldContinue be the result of running closeWatcher's cancel action given canPreventClose.
    let should_continue = run_cancel_action(main_thread, action, can_prevent_close);

    // 9. Set closeWatcher's is running cancel action to false.
    // NB: The cancel action may have destroyed the close watcher, whose flag nothing reads anymore.
    if let Some(close_watcher) = manager.find(id) {
        close_watcher.is_running_cancel_action.set(false);
    }

    // 10. If shouldContinue is false, then:
    if !should_continue {
        // 1. Assert: canPreventClose is true.
        assert!(can_prevent_close);

        // 2. Consume history-action user activation given window.
        hooks::window_step(main_thread, window, WindowStep::ConsumeHistoryActionUserActivation);

        // 3. Return false.
        return false;
    }

    // 11. Close closeWatcher.
    close(main_thread, window, id, action);

    // 12. Return true.
    true
}

/// https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-close
fn close(main_thread: &mut MainThread<'_>, window: EventTargetRef, id: CloseWatcherId, action: HeldAction) {
    // 1. If closeWatcher is not active, then return.
    if !manager_of(main_thread, window).is_active(id) {
        return;
    }

    // 2. If the result of running closeWatcher's get enabled state is false, then return.
    if !get_enabled_state(main_thread, action) {
        return;
    }

    // 3. If closeWatcher's window's associated Document is not fully active, then return.
    if !associated_document_is_fully_active(main_thread, window) {
        return;
    }

    // 4. Destroy closeWatcher.
    destroy(main_thread, window, id);

    // 5. Run closeWatcher's close action.
    run_close_action(main_thread, action);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-destroy
fn destroy(main_thread: &mut MainThread<'_>, window: EventTargetRef, id: CloseWatcherId) {
    // 1. Let manager be closeWatcher's window's close watcher manager.
    let Some(manager) = existing_manager_of(main_thread, window) else {
        return;
    };
    let groups = manager.groups_mut();

    // 2. For each group of manager's groups: remove closeWatcher from group.
    for group in groups.iter_mut() {
        group.retain(|close_watcher| close_watcher.id != id);
    }

    // 3. Remove any item from manager's groups that is empty.
    groups.retain(|group| !group.is_empty());
}

/// The kind of close watcher that an element establishes, of which it has at most one active at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ElementCloseWatcher {
    Popover,
    Dialog,
}

/// The window whose close watcher manager holds the close watchers of `element`: the relevant global object that they
/// were established given, which is the Window of its node document, as the element stays connected for as long as it
/// has a close watcher.
fn window_of_element(element: NodeRef) -> Option<EventTargetRef> {
    element.document().window()
}

/// The active close watcher of `kind` of `element`, if it has one.
fn find_element_close_watcher(
    main_thread: &mut MainThread<'_>,
    kind: ElementCloseWatcher,
    element: NodeRef,
) -> Option<(EventTargetRef, CloseWatcherId)> {
    let window = window_of_element(element)?;
    let manager = existing_manager_of(main_thread, window)?;
    let id = manager
        .groups()
        .iter()
        .flatten()
        .find(|close_watcher| close_watcher.action.is(kind, element))?
        .id;
    Some((window, id))
}

/// Establishes a close watcher of `kind` given the relevant global object of `element`, whose actions are those of
/// that kind for the element.
/// https://html.spec.whatwg.org/multipage/interaction.html#establish-a-close-watcher
///
/// Allocates. Runs no script, and leaves the tree as it is.
pub(crate) fn establish_for_element(main_thread: &mut MainThread<'_>, kind: ElementCloseWatcher, element: NodeRef) {
    let window = window_of_element(element).expect("a fully active document has a window");
    let member = NodeMember::null();
    member.set(Some(element.pointer()));
    let action = match kind {
        ElementCloseWatcher::Popover => CloseWatcherAction::Popover(member),
        ElementCloseWatcher::Dialog => CloseWatcherAction::Dialog(member),
    };
    establish_a_close_watcher(main_thread, window, action);
}

/// Requests to close the close watcher of `kind` of `element` with false, if it is active.
/// https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-request-close
///
/// Can run script, allocate and change the tree.
pub(crate) fn request_to_close_for_element(
    main_thread: &mut MainThread<'_>,
    kind: ElementCloseWatcher,
    element: NodeRef,
) {
    // NB: A close watcher that is no longer active returns true at once.
    if let Some((window, id)) = find_element_close_watcher(main_thread, kind, element) {
        request_to_close(main_thread, window, id, false);
    }
}

/// Destroys the close watcher of `kind` of `element`, if it is active.
/// https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-destroy
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn destroy_for_element(main_thread: &mut MainThread<'_>, kind: ElementCloseWatcher, element: NodeRef) {
    if let Some((window, id)) = find_element_close_watcher(main_thread, kind, element) {
        destroy(main_thread, window, id);
    }
}

/// Why the CloseWatcher constructor throws an "InvalidStateError" DOMException.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseWatcherException {
    /// The navigable of the window has been destroyed, as that of a removed iframe is.
    NavigableDestroyed,
    /// The associated Document of the window is not fully active.
    DocumentNotFullyActive,
}

/// The window that the Rust bindings hand over as the start of its cell.
///
/// # Safety
///
/// `window` must be the start of a live Window, which the caller keeps alive for the call.
unsafe fn window_from_bindings(window: NonNull<c_void>, main_thread: &MainThread<'_>) -> EventTargetRef {
    // SAFETY: Guaranteed by the caller; a Window starts with its event target.
    unsafe { EventTargetRef::from_cell(window.cast::<EventTargetCell>().as_ref(), main_thread) }
}

/// Steps 1 to 3 of the CloseWatcher constructor for the object whose cell starts at `object`, whose relevant global
/// object is the Window whose cell starts at `window`, which answer the id of its internal close watcher. The bindings
/// add the abort algorithm of step 3, and set the internal close watcher of the object.
/// https://html.spec.whatwg.org/multipage/interaction.html#dom-closewatcher
///
/// # Safety
///
/// `window` and `object` must be live, and the call must be made on the main thread.
pub unsafe fn establish_for_script(
    window: NonNull<c_void>,
    object: NonNull<c_void>,
    ops: &'static CloseWatcherScriptOps,
) -> Result<CloseWatcherId, CloseWatcherException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let window = unsafe { window_from_bindings(window, &main_thread) };
    SCRIPT_OPS.0.set(Some(ops));

    // AD-HOC: Not in spec explicitly, but this should account for detached iframes too. See
    //         /close-watcher/frame-removal.html WPT.
    if hooks::window_step(&mut main_thread, window, WindowStep::NavigableHasBeenDestroyed) {
        return Err(CloseWatcherException::NavigableDestroyed);
    }

    // 1. If this's relevant global object's associated Document is not fully active, then throw an
    //    "InvalidStateError" DOMException.
    if !associated_document_is_fully_active(&mut main_thread, window) {
        return Err(CloseWatcherException::DocumentNotFullyActive);
    }

    // 2. Let closeWatcher be the result of establishing a close watcher given this's relevant global object, with:
    //    - cancelAction given canPreventClose being to return the result of firing an event named cancel at this, with
    //      the cancelable attribute initialized to canPreventClose.
    //    - closeAction being to fire an event named close at this.
    //    - getEnabledState being to return true.
    let member = WrappableMember::null();
    member.set(object);
    Ok(establish_a_close_watcher(
        &mut main_thread,
        window,
        CloseWatcherAction::Script(member),
    ))
}

/// Requests to close the internal close watcher `id` of a CloseWatcher object whose window starts at `window` with
/// false.
/// https://html.spec.whatwg.org/multipage/interaction.html#dom-closewatcher-requestclose
///
/// # Safety
///
/// `window` must be live, and the call must be made on the main thread.
pub unsafe fn request_to_close_for_script(window: NonNull<c_void>, id: CloseWatcherId) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let window = unsafe { window_from_bindings(window, &main_thread) };
    request_to_close(&mut main_thread, window, id, false);
}

/// Closes the internal close watcher `id` of a CloseWatcher object whose window starts at `window`.
/// https://html.spec.whatwg.org/multipage/interaction.html#dom-closewatcher-close
///
/// # Safety
///
/// `window` must be live, and the call must be made on the main thread.
pub unsafe fn close_for_script(window: NonNull<c_void>, id: CloseWatcherId) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let window = unsafe { window_from_bindings(window, &main_thread) };
    let Some(close_watcher) = manager_of(&mut main_thread, window).find(id) else {
        return;
    };
    let action = close_watcher.action.hold();
    close(&mut main_thread, window, id, action);
}

/// Destroys the internal close watcher `id` of a CloseWatcher object whose window starts at `window`.
/// https://html.spec.whatwg.org/multipage/interaction.html#dom-closewatcher-destroy
///
/// # Safety
///
/// `window` must be live, and the call must be made on the main thread.
pub unsafe fn destroy_for_script(window: NonNull<c_void>, id: CloseWatcherId) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let window = unsafe { window_from_bindings(window, &main_thread) };
    destroy(&mut main_thread, window, id);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#process-close-watchers
///
/// # Safety
///
/// `window` must be a live Window, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_process_close_watchers(window: &EventTargetCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The window is live.
    let window = unsafe { EventTargetRef::from_cell(window, &main_thread) };
    let Some(manager) = existing_manager_of(&mut main_thread, window) else {
        // NB: A window without a manager has no groups, and its allowed number of groups is 1.
        return false;
    };

    // 1. Let processedACloseWatcher be false.
    let mut processed_a_close_watcher = false;

    // 2. If window's close watcher manager's groups is not empty:
    if !manager.groups().is_empty() {
        // 1. Let group be the last item in window's close watcher manager's groups.
        // NB: Ambiguous spec wording. We copy the group to avoid modifying the original while iterating.
        //     See https://github.com/whatwg/html/issues/10240
        //     The copy holds the elements of the close watchers in a rooted list, as the get enabled state of a dialog
        //     close watcher that an earlier one destroyed still reads its dialog. That of any other close watcher
        //     returns true, and requesting to close one that is no longer active reads nothing of it.
        // SAFETY: The call is made on the main thread.
        processed_a_close_watcher = unsafe {
            with_rooted_node_list(|elements| {
                let group: Vec<(CloseWatcherId, Option<usize>)> = manager
                    .groups()
                    .last()
                    .expect("the groups are not empty")
                    .iter()
                    .map(|close_watcher| {
                        let dialog = match close_watcher.action.hold() {
                            HeldAction::Dialog(dialog) => {
                                elements.push(dialog);
                                Some(elements.len() - 1)
                            }
                            HeldAction::Popover(_) | HeldAction::Script(_) => None,
                        };
                        (close_watcher.id, dialog)
                    })
                    .collect();

                let mut processed_a_close_watcher = false;

                // 2. For each closeWatcher of group, in reverse order:
                for &(id, dialog) in group.iter().rev() {
                    // 1. If the result of running closeWatcher's get enabled state is true, set processedACloseWatcher
                    //    to true.
                    let enabled = match dialog {
                        Some(index) => get_enabled_state(&main_thread, HeldAction::Dialog(elements.get(index))),
                        None => true,
                    };
                    if enabled {
                        processed_a_close_watcher = true;
                    }

                    // 2. Let shouldProceed be the result of requesting to close closeWatcher with true.
                    let should_proceed = request_to_close(&mut main_thread, window, id, true);

                    // 3. If shouldProceed is false, then break.
                    if !should_proceed {
                        break;
                    }
                }
                processed_a_close_watcher
            })
        };
    }

    // 3. If window's close watcher manager's allowed number of groups is greater than 1, decrement it by 1.
    let allowed_number_of_groups = manager.allowed_number_of_groups.get();
    if allowed_number_of_groups > 1 {
        manager.allowed_number_of_groups.set(allowed_number_of_groups - 1);
    }

    // 4. Return processedACloseWatcher.
    processed_a_close_watcher
}

/// https://html.spec.whatwg.org/multipage/interaction.html#notify-the-close-watcher-manager-about-user-activation
///
/// # Safety
///
/// `field` must be the close watcher manager field of a live Window, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_notify_the_close_watcher_manager_about_user_activation(
    field: &CloseWatcherManagerField,
) {
    // 1. Let manager be window's close watcher manager.
    let manager = field.ensure();

    // 2. If manager's next user interaction allows a new group is true, then increment manager's allowed number of
    //    groups.
    if manager.next_user_interaction_allows_a_new_group.get() {
        manager
            .allowed_number_of_groups
            .set(manager.allowed_number_of_groups.get().saturating_add(1));
    }

    // 3. Set manager's next user interaction allows a new group to false.
    manager.next_user_interaction_allows_a_new_group.set(false);
}

/// Traces the close watchers of the manager `field` points at, for the visit_edges() of its Window.
///
/// # Safety
///
/// `field` must be the close watcher manager field of a live Window, and `visitor` a visitor LibGC passed its
/// visit_edges().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_trace_close_watcher_manager(
    field: &CloseWatcherManagerField,
    visitor: *mut GCVisitor,
) {
    // SAFETY: Guaranteed by the caller.
    field.trace(&mut unsafe { libgc_api::Visitor::from_raw(visitor) });
}

/// Frees the manager `field` points at, as its Window is destroyed.
///
/// # Safety
///
/// Nothing may read the manager after this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_close_watcher_manager_destroy(field: &CloseWatcherManagerField) {
    let manager = field.manager.replace(core::ptr::null_mut());
    if !manager.is_null() {
        // SAFETY: The manager was allocated as a Box, and nothing reads it anymore.
        drop(unsafe { Box::from_raw(manager.cast::<CloseWatcherManager>()) });
    }
}
