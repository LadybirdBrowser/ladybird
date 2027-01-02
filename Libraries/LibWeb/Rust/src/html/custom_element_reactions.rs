/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022-2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The custom element reactions: the custom element reaction queue that each element has, the custom element reactions
//! stack of the agent, enqueuing reactions, and invoking them.
//! https://html.spec.whatwg.org/multipage/custom-elements.html#custom-element-reactions
//!
//! The Rust bindings define the custom element definitions, and run the script of a reaction: they upgrade an element,
//! see Bindings/Rust/src/html/custom_element_algorithms.rs, and call a lifecycle callback with its arguments, see
//! Bindings/Rust/src/html/custom_element_reactions.rs.

use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::RefCell;
use core::cell::UnsafeCell;
use core::ptr::NonNull;
use libsnapshot_rust::SnapshotInParts;
use std::collections::VecDeque;

use libgc_api::Trace;
use libgc_api::WeakImpl;

use super::custom_element_registry::CallbackType;
use super::custom_element_registry::CustomElementDefinition;
use super::custom_element_registry::LifecycleCallback;
use super::custom_element_registry::custom_element_definition;
use super::custom_element_registry::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::rooted_nodes::elements_of_element_queues;
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::{BorrowedString, FlyStringField};
use crate::dom::trace::WrappableMember;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Queues a microtask that calls rust_html_process_the_backup_element_queue(), and that keeps `element` alive until
    /// then.
    fn web_dom_element_queue_a_microtask_to_process_the_backup_element_queue(element: NonNull<NodeCell>);
}

/// The arguments of a callback reaction.
pub enum CallbackReactionArguments {
    None,
    Adopted {
        old_document: NodeMember,
        new_document: NodeMember,
    },
    AttributeChanged {
        attribute_name: ak::Utf16FlyString,
        old_value: Option<ak::Utf16String>,
        new_value: Option<ak::Utf16String>,
        namespace: Option<ak::Utf16FlyString>,
    },
    FormAssociated {
        form: NodeMember,
    },
    FormDisabled {
        is_disabled: bool,
    },
}

/// An item of a custom element reaction queue.
enum CustomElementReaction {
    // https://html.spec.whatwg.org/multipage/custom-elements.html#upgrade-reaction
    // An upgrade reaction, which will upgrade the custom element and contains a custom element definition; or
    Upgrade {
        custom_element_definition: WrappableMember,
    },

    // https://html.spec.whatwg.org/multipage/custom-elements.html#callback-reaction
    // A callback reaction, which will call a lifecycle callback, and contains a callback function as well as a list of
    // arguments.
    Callback {
        callback: WrappableMember,
        arguments: CallbackReactionArguments,
    },

    /// A callback reaction whose callback is the fallback steps for connectedMoveCallback.
    ConnectedMoveCallback {
        disconnected_callback: WrappableMember,
        connected_callback: WrappableMember,
    },
}

// SAFETY: Visits the cells the reaction names, in memory the element owns.
unsafe impl Trace for CustomElementReaction {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        match self {
            Self::Upgrade {
                custom_element_definition,
            } => custom_element_definition.trace(visitor),
            Self::Callback { callback, arguments } => {
                callback.trace(visitor);
                match arguments {
                    CallbackReactionArguments::Adopted {
                        old_document,
                        new_document,
                    } => {
                        visitor.visit_member(old_document);
                        visitor.visit_member(new_document);
                    }
                    CallbackReactionArguments::FormAssociated { form } => visitor.visit_member(form),
                    CallbackReactionArguments::None
                    | CallbackReactionArguments::AttributeChanged { .. }
                    | CallbackReactionArguments::FormDisabled { .. } => {}
                }
            }
            Self::ConnectedMoveCallback {
                disconnected_callback,
                connected_callback,
            } => {
                disconnected_callback.trace(visitor);
                connected_callback.trace(visitor);
            }
        }
    }
}

/// The field of the extras of an element that holds its custom element reaction queue, from its first reaction on.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#custom-element-reaction-queue
// All elements have an associated custom element reaction queue, initially empty. Each item in the custom element
// reaction queue is of one of two types:
// NOTE: See CustomElementReaction.
#[derive(Default, SnapshotInParts)]
pub(crate) struct CustomElementReactionQueueField(
    #[snapshot(refused = "a custom element")] OnceCell<Box<UnsafeCell<VecDeque<CustomElementReaction>>>>,
);

impl CustomElementReactionQueueField {
    fn append(&self, reaction: CustomElementReaction) {
        // SAFETY: Nothing references the queue while a method here changes it.
        unsafe { (*self.0.get_or_init(Box::default).get()).push_back(reaction) };
    }

    fn take_first(&self) -> Option<CustomElementReaction> {
        // SAFETY: As above.
        unsafe { (*self.0.get()?.get()).pop_front() }
    }

    fn clear(&self) {
        if let Some(queue) = self.0.get() {
            // SAFETY: As above. The queue is replaced before its old reactions go away.
            drop(unsafe { core::mem::take(&mut *queue.get()) });
        }
    }
}

// SAFETY: Visits the reactions in place, in memory the element owns, which only the algorithms here change while it
//         lives, never a finalizer or sweep callback, and never while a collection runs.
unsafe impl Trace for CustomElementReactionQueueField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        if let Some(queue) = self.0.get() {
            // SAFETY: See above.
            for reaction in unsafe { &*queue.get() } {
                reaction.trace(visitor);
            }
        }
    }
}

/// The custom element reactions stack of the agent.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#custom-element-reactions-stack
///
/// Each item in the stack is an element queue, which is initially empty as well. Each item in an element queue is an
/// element. (The elements are not necessarily custom yet, since this queue is used for upgrades as well.)
// NB: Every agent has a thread of its own, and only the main thread has nodes, so there is one stack.
// NB: The queues share one rooted list. Only the top queue takes elements,
// so the caller can keep its start on the call stack until it pops the queue.
struct CustomElementReactionsStack {
    has_element_queue: Cell<bool>,
    // https://html.spec.whatwg.org/multipage/custom-elements.html#backup-element-queue
    // Each custom element reactions stack has an associated backup element queue, which an initially-empty element
    // queue.
    backup_element_queue: RefCell<VecDeque<WeakImpl>>,

    // https://html.spec.whatwg.org/multipage/custom-elements.html#processing-the-backup-element-queue
    // To prevent reentrancy when processing the backup element queue, each custom element reactions stack also has a
    // processing the backup element queue flag, initially unset.
    processing_the_backup_element_queue: Cell<bool>,
}

// SAFETY: Only the main thread, which alone has nodes, reads or writes the stack.
unsafe impl Sync for CustomElementReactionsStack {}

static CUSTOM_ELEMENT_REACTIONS_STACK: CustomElementReactionsStack = CustomElementReactionsStack {
    has_element_queue: Cell::new(false),
    backup_element_queue: RefCell::new(VecDeque::new()),
    processing_the_backup_element_queue: Cell::new(false),
};

/// The capacity up to which the list of the elements of the element queues keeps its storage once the stack is empty.
const ELEMENT_QUEUES_CAPACITY_TO_KEEP: usize = 64;

#[must_use]
pub(crate) struct ElementQueue {
    start: usize,
    had_outer_queue: bool,
}

/// Pushes a new element queue onto the custom element reactions stack.
#[inline(always)]
pub(crate) fn push_element_queue(main_thread: &mut MainThread<'_>) -> ElementQueue {
    ElementQueue {
        start: elements_of_element_queues(main_thread).len(),
        had_outer_queue: CUSTOM_ELEMENT_REACTIONS_STACK.has_element_queue.replace(true),
    }
}

/// Pops the element queue, restoring the enclosing queue before invoking any reactions.
#[inline(always)]
pub(crate) fn pop_element_queue_and_invoke_reactions(main_thread: &mut MayRunScript<'_>, queue: ElementQueue) {
    let ElementQueue { start, had_outer_queue } = queue;
    CUSTOM_ELEMENT_REACTIONS_STACK.has_element_queue.set(had_outer_queue);

    // OPTIMIZATION: Invoking the custom element reactions in an empty queue does nothing.
    if elements_of_element_queues(main_thread).len() != start {
        invoke_reactions_in_popped_element_queue(main_thread, start);
    }
}

/// See [`pop_element_queue_and_invoke_reactions`], where the popped queue, whose elements start at `start`, is not empty.
#[inline(never)]
fn invoke_reactions_in_popped_element_queue(main_thread: &mut MayRunScript<'_>, start: usize) {
    // NB: The list keeps its storage for the next queues, unless it grew large and the stack is empty again.
    let shrink = |elements: &mut RootedNodes<'_>| {
        elements.truncate(start);
        if !CUSTOM_ELEMENT_REACTIONS_STACK.has_element_queue.get()
            && elements.capacity() > ELEMENT_QUEUES_CAPACITY_TO_KEEP
        {
            elements.clear_and_free();
        }
    };

    let mut elements = elements_of_element_queues(main_thread);
    // OPTIMIZATION: Most queues have one element, which needs no list of its own.
    if elements.len() == start + 1 {
        let mut element = Some(elements.last());
        shrink(&mut elements);
        invoke_custom_element_reactions(main_thread, &mut |_| element.take().map(Some));
        return;
    }

    with_rooted_nodes(main_thread, |main_thread, queue| {
        let mut elements = elements_of_element_queues(main_thread);
        queue.reserve(elements.len() - start);
        for index in start..elements.len() {
            queue.push(elements.get(index));
        }
        shrink(&mut elements);

        let mut index = 0;
        invoke_custom_element_reactions(main_thread, &mut |_| {
            let element = (index < queue.len()).then(|| queue.get(index));
            index += 1;
            element.map(Some)
        });
    });
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#enqueue-an-element-on-the-appropriate-element-queue
///
/// Runs no script, and leaves the tree as it is.
fn enqueue_an_element_on_the_appropriate_element_queue(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. Let reactionsStack be element's relevant agent's custom element reactions stack.
    let reactions_stack = &CUSTOM_ELEMENT_REACTIONS_STACK;

    // 2. If reactionsStack is empty, then:
    if !reactions_stack.has_element_queue.get() {
        // 1. Add element to reactionsStack's backup element queue.
        // SAFETY: The element is the start of a live cell, of the heap of the main thread.
        let weak_element = unsafe { WeakImpl::for_cell(NonNull::from(element.cell()).cast()) };
        reactions_stack
            .backup_element_queue
            .borrow_mut()
            .push_back(weak_element);

        // 2. If reactionsStack's processing the backup element queue flag is set, then return.
        if reactions_stack.processing_the_backup_element_queue.get() {
            return;
        }

        // 3. Set reactionsStack's processing the backup element queue flag.
        reactions_stack.processing_the_backup_element_queue.set(true);

        // 4. Queue a microtask to perform the following steps:
        // NB: See rust_html_process_the_backup_element_queue().
        // SAFETY: The element is live.
        unsafe {
            web_dom_element_queue_a_microtask_to_process_the_backup_element_queue(NonNull::from(element.cell()));
        }
        return;
    }

    // 3. Otherwise, add element to element's relevant agent's current element queue.
    // https://html.spec.whatwg.org/multipage/custom-elements.html#current-element-queue
    // NB: The current element queue is the element queue at the top of the stack, which ends where the list does.
    elements_of_element_queues(main_thread).push(element);
}

/// The steps of the microtask that enqueuing an element on the appropriate element queue queues, for C++.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#enqueue-an-element-on-the-appropriate-element-queue
///
/// # Safety
///
/// The call must be made on the main thread. It runs script.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_process_the_backup_element_queue() {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { may_run_script() };
    let reactions_stack = &CUSTOM_ELEMENT_REACTIONS_STACK;

    // 1. Invoke custom element reactions in reactionsStack's backup element queue.
    // NB: The reactions can add elements to the queue, whose reactions are then invoked here too.
    invoke_custom_element_reactions(&mut main_thread, &mut |main_thread| {
        let element = reactions_stack.backup_element_queue.borrow_mut().pop_front()?;
        // SAFETY: The queue holds elements, and the cell is live.
        Some(
            element
                .cell()
                .map(|cell| unsafe { NodeRef::from_cell(cell.cast().as_ref(), main_thread) }),
        )
    });

    // 2. Unset reactionsStack's processing the backup element queue flag.
    reactions_stack.processing_the_backup_element_queue.set(false);
}

/// Adds `reaction` to the custom element reaction queue of `element`.
fn add_to_custom_element_reaction_queue(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    reaction: CustomElementReaction,
) {
    ensure_rare_extras(main_thread, element)
        .custom_element_reaction_queue
        .append(reaction);
}

/// Empties the custom element reaction queue of `element`.
pub(crate) fn empty_custom_element_reaction_queue(element: NodeRef) {
    if let Some(extras) = rare_extras(element) {
        extras.custom_element_reaction_queue.clear();
    }
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#enqueue-a-custom-element-upgrade-reaction
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn enqueue_a_custom_element_upgrade_reaction(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    definition: CustomElementDefinition,
) {
    // 1. Add a new upgrade reaction to element's custom element reaction queue, with custom element definition
    //    definition.
    let custom_element_definition = WrappableMember::null();
    custom_element_definition.set(definition.cell());
    add_to_custom_element_reaction_queue(
        main_thread,
        element,
        CustomElementReaction::Upgrade {
            custom_element_definition,
        },
    );

    // 2. Enqueue an element on the appropriate element queue given element.
    enqueue_an_element_on_the_appropriate_element_queue(main_thread, element);
}

/// The callback that a field of a reaction holds, if any.
fn callback_of(member: &WrappableMember) -> Option<CallbackType> {
    // SAFETY: The callback fields of the reactions hold live callbacks, see callback_member().
    member
        .get()
        .map(|callback| unsafe { CallbackType::from_cell(callback) })
}

/// The field of a reaction that holds `callback`.
fn callback_member(callback: Option<CallbackType>) -> WrappableMember {
    let member = WrappableMember::null();
    if let Some(callback) = callback {
        member.set(callback.cell());
    }
    member
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#enqueue-a-custom-element-callback-reaction
///
/// Runs no script, and leaves the tree as it is.
fn enqueue_a_custom_element_callback_reaction_with_arguments(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    callback_name: LifecycleCallback,
    arguments: CallbackReactionArguments,
) {
    // 1. Let definition be element's custom element definition.
    let definition = custom_element_definition(element).expect("the element has a custom element definition");

    // 2. Let callback be the value of the entry in definition's lifecycle callbacks with key callbackName.
    let callback = definition.lifecycle_callback(callback_name);

    // 3. If callbackName is "connectedMoveCallback" and callback is null:
    if callback_name == LifecycleCallback::ConnectedMoveCallback && callback.is_none() {
        // 1. Let disconnectedCallback be the value of the entry in definition's lifecycle callbacks with key
        //    "disconnectedCallback".
        let disconnected_callback = definition.lifecycle_callback(LifecycleCallback::DisconnectedCallback);

        // 2. Let connectedCallback be the value of the entry in definition's lifecycle callbacks with key
        //    "connectedCallback".
        let connected_callback = definition.lifecycle_callback(LifecycleCallback::ConnectedCallback);

        // 3. If connectedCallback and disconnectedCallback are null, then return.
        if connected_callback.is_none() && disconnected_callback.is_none() {
            return;
        }

        // 4. Set callback to the following steps.
        add_to_custom_element_reaction_queue(
            main_thread,
            element,
            CustomElementReaction::ConnectedMoveCallback {
                disconnected_callback: callback_member(disconnected_callback),
                connected_callback: callback_member(connected_callback),
            },
        );
        enqueue_an_element_on_the_appropriate_element_queue(main_thread, element);
        return;
    }

    // 3. If callback is null, then return.
    let Some(callback) = callback else {
        return;
    };

    // 5. If callbackName is "attributeChangedCallback":
    if callback_name == LifecycleCallback::AttributeChangedCallback {
        // 1. Let attributeName be the first element of args.
        let CallbackReactionArguments::AttributeChanged { attribute_name, .. } = &arguments else {
            unreachable!("an attributeChangedCallback has the arguments of one");
        };

        // 2. If definition's observed attributes does not contain attributeName, then return.
        if !definition.observes_attribute(BorrowedString::of(attribute_name)) {
            return;
        }
    }

    // 6. Add a new callback reaction to element's custom element reaction queue, with callback function callback and
    //    arguments args.
    add_to_custom_element_reaction_queue(
        main_thread,
        element,
        CustomElementReaction::Callback {
            callback: callback_member(Some(callback)),
            arguments,
        },
    );

    // 7. Enqueue an element on the appropriate element queue given element.
    enqueue_an_element_on_the_appropriate_element_queue(main_thread, element);
}

/// Enqueues a custom element callback reaction with `element`, `callback_name`, and « ».
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn enqueue_a_custom_element_callback_reaction(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    callback_name: LifecycleCallback,
) {
    enqueue_a_custom_element_callback_reaction_with_arguments(
        main_thread,
        element,
        callback_name,
        CallbackReactionArguments::None,
    );
}

/// Enqueues a custom element callback reaction with `element`, callback name "adoptedCallback", and « `old_document`,
/// `new_document` ».
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn enqueue_an_adopted_callback_reaction(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    old_document: NodeRef,
    new_document: NodeRef,
) {
    let arguments = CallbackReactionArguments::Adopted {
        old_document: NodeMember::new(old_document.pointer()),
        new_document: NodeMember::new(new_document.pointer()),
    };
    enqueue_a_custom_element_callback_reaction_with_arguments(
        main_thread,
        element,
        LifecycleCallback::AdoptedCallback,
        arguments,
    );
}

/// Enqueues a custom element callback reaction with `element`, callback name "attributeChangedCallback", and
/// « `attribute_name`, the old value, the new value, `namespace` ». `values` gives the old and the new value.
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn enqueue_an_attribute_changed_callback_reaction(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute_name: &FlyStringField,
    namespace: Option<&FlyStringField>,
    values: impl FnOnce() -> (Option<ak::Utf16String>, Option<ak::Utf16String>),
) {
    // OPTIMIZATION: A definition is told of the attributes it observes only, which are few of those that change, so
    //               the arguments of the others are never put together.
    let definition = custom_element_definition(element).expect("the element has a custom element definition");
    if !definition.observes_attribute(BorrowedString::of(attribute_name)) {
        return;
    }

    let (old_value, new_value) = values();
    enqueue_a_custom_element_callback_reaction_with_arguments(
        main_thread,
        element,
        LifecycleCallback::AttributeChangedCallback,
        CallbackReactionArguments::AttributeChanged {
            attribute_name: attribute_name.to_fly_string(),
            old_value,
            new_value,
            namespace: namespace.map(FlyStringField::to_fly_string),
        },
    );
}

/// Enqueues a custom element callback reaction with `element`, a form-associated custom element, callback name
/// "formAssociatedCallback", and « `form` ».
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn enqueue_a_form_associated_callback_reaction(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    form: Option<NodeRef>,
) {
    let form = form.map_or_else(NodeMember::null, |form| NodeMember::new(form.pointer()));
    enqueue_a_custom_element_callback_reaction_with_arguments(
        main_thread,
        element,
        LifecycleCallback::FormAssociatedCallback,
        CallbackReactionArguments::FormAssociated { form },
    );
}

/// Enqueues a custom element callback reaction with `element`, a form-associated custom element, callback name
/// "formDisabledCallback", and « `is_disabled` ».
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn enqueue_a_form_disabled_callback_reaction(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    is_disabled: bool,
) {
    enqueue_a_custom_element_callback_reaction_with_arguments(
        main_thread,
        element,
        LifecycleCallback::FormDisabledCallback,
        CallbackReactionArguments::FormDisabled { is_disabled },
    );
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#invoke-custom-element-reactions
///
/// `dequeue` dequeues from queue: it gives none once queue is empty, and none for an element that was collected since it
/// was added. Runs script.
fn invoke_custom_element_reactions(
    main_thread: &mut MayRunScript<'_>,
    dequeue: &mut dyn FnMut(&mut MainThread<'_>) -> Option<Option<NodeRef>>,
) {
    // 1. While queue is not empty:
    //    1. Let element be the result of dequeuing from queue.
    while let Some(element) = dequeue(main_thread) {
        let Some(element) = element else {
            continue;
        };

        // 2. Let reactions be element's custom element reaction queue.
        // 3. Repeat until reactions is empty:
        //    1. Remove the first element of reactions, and let reaction be that element. Switch on reaction's type:
        // NB: The reactions can give the element its first extras, so they are read again each time.
        while let Some(reaction) =
            rare_extras(element).and_then(|extras| extras.custom_element_reaction_queue.take_first())
        {
            match &reaction {
                // -> upgrade reaction
                //      Upgrade element using reaction's custom element definition.
                // If this throws an exception, catch it, and report it for reaction's custom element definition's
                // constructor's corresponding JavaScript object's associated realm's global object.
                CustomElementReaction::Upgrade {
                    custom_element_definition,
                } => {
                    let definition = custom_element_definition
                        .get()
                        .expect("an upgrade reaction has a definition");
                    // SAFETY: The reaction holds a live definition.
                    let definition = unsafe { CustomElementDefinition::from_cell(definition) };
                    (hooks().upgrade_an_element_and_report.get(main_thread))(element.cell(), definition);
                }

                // -> callback reaction
                //      Invoke reaction's callback function with reaction's arguments and "report", and callback this
                //      value set to element.
                CustomElementReaction::Callback { callback, arguments } => {
                    let callback = callback_of(callback).expect("a callback reaction has a callback");
                    (hooks().invoke_callback_reaction.get(main_thread))(element.cell(), callback, arguments);
                }

                // -> callback reaction with connectedMoveCallback fallback steps
                CustomElementReaction::ConnectedMoveCallback {
                    disconnected_callback,
                    connected_callback,
                } => {
                    //      If disconnectedCallback is not null, then call disconnectedCallback with no arguments.
                    if let Some(callback) = callback_of(disconnected_callback) {
                        (hooks().invoke_callback_reaction.get(main_thread))(
                            element.cell(),
                            callback,
                            &CallbackReactionArguments::None,
                        );
                    }

                    //      If connectedCallback is not null, then call connectedCallback with no arguments.
                    if let Some(callback) = callback_of(connected_callback) {
                        (hooks().invoke_callback_reaction.get(main_thread))(
                            element.cell(),
                            callback,
                            &CallbackReactionArguments::None,
                        );
                    }
                }
            }
        }
    }
}
