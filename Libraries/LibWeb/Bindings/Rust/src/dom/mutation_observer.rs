/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MutationObserver, https://dom.spec.whatwg.org/#interface-mutationobserver
//!
//! The registered observer lists of the nodes are libweb_rust's, see Rust/src/dom/mutation_observers.rs, which works
//! out the observers that a mutation record reaches. An observer here holds its callback, its creation index, its node
//! list and transient node set, which reference the nodes weakly, and its record queue. What the surrounding agent
//! keeps for the observers and for the slots whose assignment changed is in [`MutationObserversOfAgent`].

use core::cell::{Cell, RefCell};
use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String, fly_string};
use libjs_rust::api::{GcRefCell, MarkedVec, Trace, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, EVENT_INIT_BUBBLES, OnMainThread};
use libweb_rust::dom::mutation_observers::{
    InterestedObserver, MutationObserverCell, MutationRecordFacts, MutationRecordType, OBSERVE_ATTRIBUTE_OLD_VALUE,
    OBSERVE_ATTRIBUTES, OBSERVE_CHARACTER_DATA, OBSERVE_CHARACTER_DATA_OLD_VALUE, OBSERVE_CHILD_LIST,
    OBSERVE_HAS_ATTRIBUTE_FILTER, OBSERVE_SUBTREE, RegisteredObserversToRemove, has_registered_observer_of,
    remove_registered_observers_of, set_registered_observer,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use super::mutation_record::{MutationRecord, MutationRecordInit};
use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi};
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::node::node_of;
use crate::dom::node_list::create_static_node_list;
use crate::html::environments::agent_data;
use crate::html::microtask_queue::queue_a_microtask_to_notify_mutation_observers;

/// What a similar-origin window agent keeps for the mutation observers and the slots of its nodes.
#[derive(Default, Trace)]
pub(crate) struct MutationObserversOfAgent {
    // https://dom.spec.whatwg.org/#mutation-observer-compound-microtask-queued-flag
    // Each similar-origin window agent has a mutation observer microtask queued (a boolean), which is initially false.
    mutation_observer_microtask_queued: Cell<bool>,

    // https://dom.spec.whatwg.org/#mutation-observer-list
    // Each similar-origin window agent also has pending mutation observers (a set of zero or more MutationObserver
    // objects), which is initially empty.
    pending_mutation_observers: GcRefCell<Vec<Ref<MutationObserver>>>,

    // https://dom.spec.whatwg.org/#mutation-observer-counter
    // Each similar-origin window agent also has a mutation observer counter (a number), which is initially 0.
    mutation_observer_counter: Cell<u64>,

    // https://dom.spec.whatwg.org/#signal-slot-list
    // Each similar-origin window agent has signal slots (a set of slots), which is initially empty.
    signal_slots: GcRefCell<Vec<CppCell>>,
}

impl MutationObserversOfAgent {
    /// Appends the observer to the pending mutation observers.
    fn append_pending_mutation_observer(&self, vm: &Vm, observer: Ref<MutationObserver>) {
        let mut pending_mutation_observers = self.pending_mutation_observers.borrow_mut(vm);
        let is_pending = pending_mutation_observers
            .iter()
            .any(|pending| pending.as_ptr() == observer.as_ptr());
        if !is_pending {
            pending_mutation_observers.push(observer);
        }
    }

    // https://dom.spec.whatwg.org/#queue-a-mutation-observer-compound-microtask
    fn queue_a_mutation_observer_microtask(&self, vm: &Vm) {
        // 1. If the surrounding agent’s mutation observer microtask queued is true, then return.
        // 2. Set the surrounding agent’s mutation observer microtask queued to true.
        if self.mutation_observer_microtask_queued.replace(true) {
            return;
        }

        // 3. Queue a microtask to notify mutation observers.
        queue_a_microtask_to_notify_mutation_observers(vm);
    }
}

// https://dom.spec.whatwg.org/#notify-mutation-observers
pub(crate) fn notify_mutation_observers(vm: &Vm) {
    let agent = agent_data(vm);
    let surrounding_agent = &agent.mutation_observers;

    // 1. Set the surrounding agent’s mutation observer microtask queued to false.
    surrounding_agent.mutation_observer_microtask_queued.set(false);

    // 2. Let notifyList be the result of sorting the surrounding agent’s pending mutation observers in ascending order,
    //    with a being less than b if a’s creation index is less than b’s creation index.
    // 3. Empty the surrounding agent’s pending mutation observers.
    let notify_list = MarkedVec::new(vm);
    {
        let mut pending_mutation_observers = surrounding_agent.pending_mutation_observers.borrow_mut(vm);
        pending_mutation_observers.sort_unstable_by_key(|observer| observer.creation_index);
        for observer in pending_mutation_observers.drain(..) {
            notify_list.push(observer);
        }
    }

    // 4. Let signalSet be a clone of the surrounding agent’s signal slots.
    // 5. Empty the surrounding agent’s signal slots.
    let signal_set = MarkedVec::new(vm);
    for slot in surrounding_agent.signal_slots.borrow_mut(vm).drain(..) {
        signal_set.push(node_of(node_cell(&slot)));
    }

    // 6. For each mo of notifyList:
    for observer in notify_list.values().iter().copied() {
        MutationObserver::notify(observer, vm);
    }

    // 7. For each slot of signalSet, fire an event named slotchange, with its bubbles attribute set to true, at slot.
    for slot in signal_set.values().iter() {
        dom_bindings::fire_an_event(
            on_main_thread(vm),
            slot.cell(),
            &fly_string!("slotchange"),
            EVENT_INIT_BUBBLES,
        );
    }
}

// https://dom.spec.whatwg.org/#dictdef-mutationobserverinit
pub(crate) struct MutationObserverInit {
    pub(crate) child_list: bool,
    pub(crate) attributes: Option<bool>,
    pub(crate) character_data: Option<bool>,
    pub(crate) subtree: bool,
    pub(crate) attribute_old_value: Option<bool>,
    pub(crate) character_data_old_value: Option<bool>,
    pub(crate) attribute_filter: Option<Vec<Utf16String>>,
}

// https://dom.spec.whatwg.org/#mutationobserver
#[derive(Trace)]
pub(crate) struct MutationObserver {
    // https://dom.spec.whatwg.org/#concept-mo-callback
    callback: CallbackFunction,

    // https://dom.spec.whatwg.org/#mutationobserver-creation-index
    #[gc(untraced)]
    creation_index: u64,

    // https://dom.spec.whatwg.org/#mutationobserver-node-list
    // Registered observers in a node’s registered observer list have a weak reference to the node.
    #[gc(untraced = "the references are weak")]
    node_list: RefCell<Vec<WeakCppCell>>,

    // https://dom.spec.whatwg.org/#mutationobserver-transient-node-set
    #[gc(untraced = "the references are weak")]
    transient_node_set: RefCell<Vec<WeakCppCell>>,

    // https://dom.spec.whatwg.org/#concept-mo-queue
    record_queue: GcRefCell<Vec<Ref<MutationRecord>>>,
}

impl Wrappable for MutationObserver {}

fn node_cell(node: &CppCell) -> &NodeCell {
    // SAFETY: The cell is a live node, kept alive for as long as the CppCell.
    unsafe { &*node.as_ptr().cast_const().cast::<NodeCell>() }
}

fn cell_of(node: &NodeCell) -> CppCell {
    // SAFETY: A reference to a node's cell is that of a live cell.
    unsafe { CppCell::from_raw(core::ptr::from_ref(node).cast_mut().cast()) }
}

fn observer_cell(observer: Ref<MutationObserver>) -> &'static MutationObserverCell {
    // SAFETY: The caller keeps the observer alive for as long as libweb_rust looks at the reference, which it only
    //         compresses.
    unsafe { &*observer.as_ptr().cast_const().cast::<MutationObserverCell>() }
}

impl MutationObserver {
    // https://dom.spec.whatwg.org/#dom-mutationobserver-mutationobserver
    pub(crate) fn construct(cx: &BrandedCallContext<'_>, callback: CallbackFunction) -> WebIdlResult<Ref<Self>> {
        // 1. Set this’s callback to callback.
        // 2. Set this’s creation index to this’s relevant agent’s mutation observer counter.
        // 3. Increase this’s relevant agent’s mutation observer counter by 1.
        // NB: MutationObserver is exposed only in windows, whose relevant agent is the one of the thread.
        let counter = &agent_data(cx.vm()).mutation_observers.mutation_observer_counter;
        let creation_index = counter.get();
        counter.set(creation_index + 1);
        Ok(allocate(cx.vm(), |_| Self {
            callback,
            creation_index,
            node_list: RefCell::default(),
            transient_node_set: RefCell::default(),
            record_queue: GcRefCell::default(),
        }))
    }

    // https://dom.spec.whatwg.org/#dom-mutationobserver-observe
    pub(crate) fn observe(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        target: CppInterface,
        mut options: MutationObserverInit,
    ) -> WebIdlResult<()> {
        let target = DomNode::of_wrapper(&target.wrapper(), NodeClassId::Node)
            .expect("the bindings converted the value to a Node");
        let target = cell_of(target.cell());

        // 1. If either options["attributeOldValue"] or options["attributeFilter"] exists, and options["attributes"] does not exist, then set options["attributes"] to true.
        if (options.attribute_old_value.is_some() || options.attribute_filter.is_some()) && options.attributes.is_none()
        {
            options.attributes = Some(true);
        }

        // 2. If options["characterDataOldValue"] exists and options["characterData"] does not exist, then set options["characterData"] to true.
        if options.character_data_old_value.is_some() && options.character_data.is_none() {
            options.character_data = Some(true);
        }

        // 3. If none of options["childList"], options["attributes"], and options["characterData"] is true, then throw a TypeError.
        if !options.child_list && options.attributes != Some(true) && options.character_data != Some(true) {
            return Err(Exception::type_error(
                "Options must have one of childList, attributes or characterData set to true.",
            ));
        }

        // 4. If options["attributeOldValue"] is true and options["attributes"] is false, then throw a TypeError.
        // NOTE: If attributeOldValue is present, attributes will be present because of step 1.
        if options.attribute_old_value == Some(true) && options.attributes == Some(false) {
            return Err(Exception::type_error(
                "attributes must be true if attributeOldValue is true.",
            ));
        }

        // 5. If options["attributeFilter"] is present and options["attributes"] is false, then throw a TypeError.
        // NOTE: If attributeFilter is present, attributes will be present because of step 1.
        if options.attribute_filter.is_some() && options.attributes == Some(false) {
            return Err(Exception::type_error(
                "attributes must be true if attributeFilter is present.",
            ));
        }

        // 6. If options["characterDataOldValue"] is true and options["characterData"] is false, then throw a TypeError.
        // NOTE: If characterDataOldValue is present, characterData will be present because of step 2.
        if options.character_data_old_value == Some(true) && options.character_data == Some(false) {
            return Err(Exception::type_error(
                "characterData must be true if characterDataOldValue is true.",
            ));
        }

        // NB: libweb_rust keeps the registered observer lists, with the options as OBSERVE_* flags.
        let mut flags = 0;
        if options.child_list {
            flags |= OBSERVE_CHILD_LIST;
        }
        if options.attributes == Some(true) {
            flags |= OBSERVE_ATTRIBUTES;
        }
        if options.character_data == Some(true) {
            flags |= OBSERVE_CHARACTER_DATA;
        }
        if options.subtree {
            flags |= OBSERVE_SUBTREE;
        }
        if options.attribute_old_value == Some(true) {
            flags |= OBSERVE_ATTRIBUTE_OLD_VALUE;
        }
        if options.character_data_old_value == Some(true) {
            flags |= OBSERVE_CHARACTER_DATA_OLD_VALUE;
        }
        if options.attribute_filter.is_some() {
            flags |= OBSERVE_HAS_ATTRIBUTE_FILTER;
        }
        let attribute_filter: Vec<Utf16FlyString> = options
            .attribute_filter
            .unwrap_or_default()
            .iter()
            .map(Utf16FlyString::from_utf16_string)
            .collect();
        let attribute_filter: Vec<usize> = attribute_filter.iter().map(Utf16FlyString::raw_identity).collect();
        let observer = observer_cell(*this);

        // 7. Let registered be the registered observer in target’s registered observer list that is not a transient
        //    registered observer and whose observer is this, if any; otherwise null.
        let registered = has_registered_observer_of(cx, node_cell(&target), observer);

        // 8. If registered is non-null:
        if registered {
            // 1. For each node of this’s transient node set: remove all transient registered observers whose source is
            //    registered from node’s registered observer list.
            for node in this.transient_node_set.borrow().iter() {
                let Some(node) = node.get() else {
                    continue;
                };
                remove_registered_observers_of(
                    cx,
                    node_cell(&node),
                    observer,
                    RegisteredObserversToRemove::TransientWithSource,
                    Some(node_cell(&target)),
                );
            }

            // 2. Set registered’s options to options.
            // SAFETY: The node and the observer are live, the filter's strings are held for the call, and this runs on
            //         the main thread.
            unsafe {
                set_registered_observer(
                    cx,
                    node_cell(&target),
                    observer,
                    flags,
                    ak::Span::new(&attribute_filter),
                );
            }
        }
        // 9. Otherwise:
        else {
            // 1. Append a new registered observer whose observer is this and options is options to target’s registered observer list.
            // SAFETY: As above.
            unsafe {
                set_registered_observer(
                    cx,
                    node_cell(&target),
                    observer,
                    flags,
                    ak::Span::new(&attribute_filter),
                );
            }

            // 2. Append a weak reference to target to this’s node list.
            this.node_list.borrow_mut().push(WeakCppCell::new(cx.vm(), &target));
        }
        Ok(())
    }

    // https://dom.spec.whatwg.org/#dom-mutationobserver-disconnect
    pub(crate) fn disconnect(this: &Ref<Self>, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // 1. For each node of this’s node list, remove any registered observer from node’s registered observer list for which this is the observer.
        let observer = observer_cell(*this);
        for node in this.node_list.borrow().iter() {
            // FIXME: Is this correct?
            let Some(node) = node.get() else {
                continue;
            };
            remove_registered_observers_of(cx, node_cell(&node), observer, RegisteredObserversToRemove::All, None);
        }

        // 2. Remove transient registered observers for this.
        Self::remove_transient_registered_observers(this, cx);

        // 3. Empty this’s node list.
        this.node_list.borrow_mut().clear();

        // 4. Empty this’s record queue.
        this.record_queue.borrow_mut(cx.vm()).clear();
        Ok(())
    }

    // https://dom.spec.whatwg.org/#dom-mutationobserver-takerecords
    pub(crate) fn take_records<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, Ref<MutationRecord>>> {
        Ok(self.take_record_queue(cx.vm()))
    }

    fn take_record_queue<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, Ref<MutationRecord>> {
        // 1. Let records be a clone of this’s record queue.
        let records = MarkedVec::new(vm);
        let mut record_queue = self.record_queue.borrow_mut(vm);
        for record in record_queue.iter() {
            records.push(*record);
        }

        // 2. Empty this’s record queue.
        record_queue.clear();

        // 3. Return records.
        records
    }

    // https://dom.spec.whatwg.org/#remove-transient-registered-observers
    fn remove_transient_registered_observers(this: &Ref<Self>, cx: impl OnMainThread) {
        // 1. For each node of observer’s transient node set: remove all transient registered observers whose observer is
        //    observer from node’s registered observer list.
        let observer = observer_cell(*this);
        let transient_node_set = core::mem::take(&mut *this.transient_node_set.borrow_mut());
        for node in &transient_node_set {
            let Some(node) = node.get() else {
                continue;
            };
            remove_registered_observers_of(
                cx,
                node_cell(&node),
                observer,
                RegisteredObserversToRemove::Transient,
                None,
            );
        }

        // 2. Empty observer’s transient node set.
        // NB: Taking the set above emptied it.
    }

    /// Steps 6.1 to 6.4 of notifying mutation observers, for the observer.
    // https://dom.spec.whatwg.org/#notify-mutation-observers
    fn notify(this: Ref<Self>, vm: &Vm) {
        // 1. Let records be a clone of mo’s record queue.
        // 2. Empty mo’s record queue.
        let records = this.take_record_queue(vm);

        // 3. Remove transient registered observers for mo.
        Self::remove_transient_registered_observers(&this, on_main_thread(vm));

        // 4. If records is not empty, then invoke mo’s callback with « records, mo » and "report", and with callback
        //    this value mo.
        if !records.is_empty() {
            this.callback.invoke_and_report(vm, this, (&records, this));
        }
    }
}

/// Steps 5 and 6 of queuing a mutation record for the target, for the interested observers, of which there is one at
/// least. libweb_rust calls this through its DOM hooks, with the raw words of the strings of the record in the facts.
/// https://dom.spec.whatwg.org/#queue-a-mutation-record
#[unsafe(no_mangle)]
pub extern "C" fn web_mutation_observer_enqueue_records(
    target: &NodeCell,
    facts: &MutationRecordFacts,
    added_nodes: ak::Span<'_, &NodeCell>,
    removed_nodes: ak::Span<'_, &NodeCell>,
    previous_sibling: Option<&NodeCell>,
    next_sibling: Option<&NodeCell>,
    interested_observers: ak::Span<'_, InterestedObserver>,
) {
    let vm = Vm::of_this_thread();
    let agent = agent_data(vm);
    let surrounding_agent = &agent.mutation_observers;
    let record_type = match facts.record_type {
        MutationRecordType::ChildList => fly_string!("childList"),
        MutationRecordType::Attributes => fly_string!("attributes"),
        MutationRecordType::CharacterData => fly_string!("characterData"),
    };
    // SAFETY: The caller holds the strings of the facts.
    let (attribute_name, attribute_namespace, old_value) = unsafe {
        (
            (facts.name != 0).then(|| Utf16FlyString::from_raw_borrowed(facts.name)),
            (facts.namespace_uri != 0).then(|| Utf16FlyString::from_raw_borrowed(facts.namespace_uri)),
            (!facts.old_value_is_null).then(|| Utf16String::from_raw_borrowed(facts.old_value)),
        )
    };
    let added_nodes = create_static_node_list(vm, added_nodes.as_slice());
    let removed_nodes = create_static_node_list(vm, removed_nodes.as_slice());

    // 5. For each observer → mappedOldValue of interestedObservers:
    for interested_observer in interested_observers.as_slice() {
        // SAFETY: The registered observer lists of the inclusive ancestors of the target, which the caller roots, keep
        //         the observers alive.
        let observer = unsafe { cell_from_abi::<MutationObserver>(interested_observer.observer.cast_mut()) };

        // 1. Let record be a new MutationRecord object with its type set to type, target set to target, attributeName
        //    set to name, attributeNamespace set to namespace, oldValue set to mappedOldValue, addedNodes set to
        //    addedNodes, removedNodes set to removedNodes, previousSibling set to previousSibling, and nextSibling
        //    set to nextSibling.
        let record = allocate(vm, |_| {
            MutationRecord::new(MutationRecordInit {
                r#type: record_type.clone(),
                target: cell_of(target),
                added_nodes,
                removed_nodes,
                previous_sibling: previous_sibling.map(cell_of),
                next_sibling: next_sibling.map(cell_of),
                attribute_name: attribute_name.clone(),
                attribute_namespace: attribute_namespace.clone(),
                old_value: if interested_observer.mapped_old_value {
                    old_value.clone()
                } else {
                    None
                },
            })
        });

        // 2. Enqueue record to observer’s record queue.
        observer.record_queue.borrow_mut(vm).push(record);

        // 3. Append observer to the surrounding agent’s pending mutation observers.
        surrounding_agent.append_pending_mutation_observer(vm, observer);
    }

    // 6. Queue a mutation observer microtask.
    surrounding_agent.queue_a_mutation_observer_microtask(vm);
}

/// Steps 1.6 to 1.8 of adding transient registered observers, for the observer of a new transient registered observer
/// of the node, which its registered observer list keeps alive. libweb_rust calls this through its DOM hooks.
/// https://dom.spec.whatwg.org/#add-transient-registered-observers
///
/// # Safety
///
/// `observer` must be the live cell of a MutationObserver.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_mutation_observer_transient_registered_observer_added(
    observer: *const c_void,
    node: &NodeCell,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    let observer = unsafe { cell_from_abi::<MutationObserver>(observer.cast_mut()) };
    let node = cell_of(node);

    // 6. Append a weak reference to node to observer’s transient node set.
    {
        let mut transient_node_set = observer.transient_node_set.borrow_mut();
        let is_in_set = transient_node_set.iter().any(|transient_node| {
            transient_node
                .get()
                .is_some_and(|transient_node| transient_node.as_ptr() == node.as_ptr())
        });
        if !is_in_set {
            transient_node_set.push(WeakCppCell::new(vm, &node));
        }
    }

    // 7. Append observer to the surrounding agent’s pending mutation observers.
    let agent = agent_data(vm);
    agent.mutation_observers.append_pending_mutation_observer(vm, observer);

    // 8. Queue a mutation observer microtask.
    agent.mutation_observers.queue_a_mutation_observer_microtask(vm);
}

/// Signals a slot change for the slot. libweb_rust calls this through its DOM hooks.
/// https://dom.spec.whatwg.org/#signal-a-slot-change
#[unsafe(no_mangle)]
pub extern "C" fn web_mutation_observer_signal_a_slot_change(slot: &NodeCell) {
    let vm = Vm::of_this_thread();
    let agent = agent_data(vm);

    // 1. Append slot to slot’s relevant agent’s signal slots.
    // NB: The signal slots are a set, so a slot that is in it already stays where it is.
    {
        let slot = cell_of(slot);
        let mut signal_slots = agent.mutation_observers.signal_slots.borrow_mut(vm);
        if !signal_slots
            .iter()
            .any(|signal_slot| signal_slot.as_ptr() == slot.as_ptr())
        {
            signal_slots.push(slot);
        }
    }

    // 2. Queue a mutation observer microtask.
    agent.mutation_observers.queue_a_mutation_observer_microtask(vm);
}
