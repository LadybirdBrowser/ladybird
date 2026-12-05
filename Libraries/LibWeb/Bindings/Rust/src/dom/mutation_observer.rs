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
//! list and transient node set, which reference the nodes weakly, and its record queue. The surrounding agent's
//! pending mutation observers and the mutation observer microtask stay with the agent, in DOM/MutationObserver.cpp.

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{GcRefCell, MarkedVec, Trace, Value, Vm};
use libweb_rust::dom::mutation_observers::{
    InterestedObserver, MutationObserverCell, MutationRecordFacts, OBSERVE_ATTRIBUTE_OLD_VALUE, OBSERVE_ATTRIBUTES,
    OBSERVE_CHARACTER_DATA, OBSERVE_CHARACTER_DATA_OLD_VALUE, OBSERVE_CHILD_LIST, OBSERVE_HAS_ATTRIBUTE_FILTER,
    OBSERVE_SUBTREE, RegisteredObserversToRemove, has_registered_observer_of, remove_registered_observers_of,
    set_registered_observer,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use super::mutation_record::{MutationRecord, MutationRecordInit};
use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::{CppInterface, ToJs, sequence_to_js};
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_from_abi, wrap};
use crate::bindings::{CallContext, Exception, WebIdlResult};

unsafe extern "C" {
    /// The relevant agent's mutation observer counter, which the hook then increases by 1, see
    /// DOM/MutationObserver.cpp.
    fn web_mutation_observer_take_creation_index(global_object: *mut c_void) -> u64;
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

fn observer_cell(observer: Ref<MutationObserver>) -> &'static MutationObserverCell {
    // SAFETY: The caller keeps the observer alive for as long as libweb_rust looks at the reference, which it only
    //         compresses.
    unsafe { &*observer.as_ptr().cast_const().cast::<MutationObserverCell>() }
}

impl MutationObserver {
    // https://dom.spec.whatwg.org/#dom-mutationobserver-mutationobserver
    pub(crate) fn construct(cx: &mut CallContext, callback: CallbackFunction) -> WebIdlResult<Ref<Self>> {
        // 1. Set this’s callback to callback.
        // 2. Set this’s creation index to this’s relevant agent’s mutation observer counter.
        // 3. Increase this’s relevant agent’s mutation observer counter by 1.
        // SAFETY: The global object is live.
        let creation_index =
            unsafe { web_mutation_observer_take_creation_index(cx.realm().global_object().as_ptr().cast()) };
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
        cx: &mut CallContext,
        target: CppInterface,
        mut options: MutationObserverInit,
    ) -> WebIdlResult<()> {
        let target = DomNode::of_wrapper(&target.wrapper(), NodeClassId::Node)
            .expect("the bindings converted the value to a Node");
        // SAFETY: The wrapper keeps the node alive.
        let target = unsafe { CppCell::from_raw(core::ptr::from_ref(target.cell()).cast_mut().cast()) };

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
        // SAFETY: The node and the observer are live, and this runs on the main thread.
        let registered = unsafe { has_registered_observer_of(node_cell(&target), observer) };

        // 8. If registered is non-null:
        if registered {
            // 1. For each node of this’s transient node set: remove all transient registered observers whose source is
            //    registered from node’s registered observer list.
            for node in this.transient_node_set.borrow().iter() {
                let Some(node) = node.get() else {
                    continue;
                };
                // SAFETY: The nodes and the observer are live, and this runs on the main thread.
                unsafe {
                    remove_registered_observers_of(
                        node_cell(&node),
                        observer,
                        RegisteredObserversToRemove::TransientWithSource,
                        Some(node_cell(&target)),
                    );
                }
            }

            // 2. Set registered’s options to options.
            // SAFETY: The node and the observer are live, the filter's strings are held for the call, and this runs on
            //         the main thread.
            unsafe {
                set_registered_observer(node_cell(&target), observer, flags, ak::Span::new(&attribute_filter));
            }
        }
        // 9. Otherwise:
        else {
            // 1. Append a new registered observer whose observer is this and options is options to target’s registered observer list.
            // SAFETY: As above.
            unsafe {
                set_registered_observer(node_cell(&target), observer, flags, ak::Span::new(&attribute_filter));
            }

            // 2. Append a weak reference to target to this’s node list.
            this.node_list.borrow_mut().push(WeakCppCell::new(cx.vm(), &target));
        }
        Ok(())
    }

    // https://dom.spec.whatwg.org/#dom-mutationobserver-disconnect
    pub(crate) fn disconnect(this: &Ref<Self>, cx: &mut CallContext) -> WebIdlResult<()> {
        // 1. For each node of this’s node list, remove any registered observer from node’s registered observer list for which this is the observer.
        let observer = observer_cell(*this);
        for node in this.node_list.borrow().iter() {
            // FIXME: Is this correct?
            let Some(node) = node.get() else {
                continue;
            };
            // SAFETY: The node and the observer are live, and this runs on the main thread.
            unsafe {
                remove_registered_observers_of(node_cell(&node), observer, RegisteredObserversToRemove::All, None);
            }
        }

        // 2. Remove transient registered observers for this.
        Self::remove_transient_registered_observers(this);

        // 3. Empty this’s node list.
        this.node_list.borrow_mut().clear();

        // 4. Empty this’s record queue.
        this.record_queue.borrow_mut(cx.vm()).clear();
        Ok(())
    }

    // https://dom.spec.whatwg.org/#dom-mutationobserver-takerecords
    pub(crate) fn take_records<'vm>(
        &self,
        cx: &mut CallContext<'vm>,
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
    fn remove_transient_registered_observers(this: &Ref<Self>) {
        // 1. For each node of observer’s transient node set: remove all transient registered observers whose observer is
        //    observer from node’s registered observer list.
        let observer = observer_cell(*this);
        let transient_node_set = core::mem::take(&mut *this.transient_node_set.borrow_mut());
        for node in &transient_node_set {
            let Some(node) = node.get() else {
                continue;
            };
            // SAFETY: The node and the observer are live, and this runs on the main thread.
            unsafe {
                remove_registered_observers_of(
                    node_cell(&node),
                    observer,
                    RegisteredObserversToRemove::Transient,
                    None,
                );
            }
        }

        // 2. Empty observer’s transient node set.
        // NB: Taking the set above emptied it.
    }

    fn invoke_callback(this: Ref<Self>, vm: &Vm, records: &MarkedVec<'_, Ref<MutationRecord>>) {
        let cx = &CallContext::new(vm, this.callback.callback_context_realm());
        let Ok(wrapped_records) = sequence_to_js(cx, records.to_vec(), |record| record.to_js(cx)) else {
            unreachable!("creating an array of wrappers throws nothing");
        };
        let wrapped_observer = Value::from_object(wrap(cx, this));
        this.callback
            .invoke_with_this_and_report(vm, wrapped_observer, &[wrapped_records, wrapped_observer]);
    }
}

/// The creation index of the observer, which notifying the mutation observers sorts them by.
#[unsafe(no_mangle)]
pub extern "C" fn web_mutation_observer_creation_index(observer: &InterfaceCell) -> u64 {
    observer.implementation::<MutationObserver>().creation_index
}

/// Steps 6.1 to 6.4 of notifying mutation observers, for the observer, see DOM/MutationObserver.cpp.
/// https://dom.spec.whatwg.org/#notify-mutation-observers
#[unsafe(no_mangle)]
pub extern "C" fn web_mutation_observer_notify(observer: &InterfaceCell) {
    let vm = observer.vm();
    let mutation_observer = observer.object::<MutationObserver>();

    // 1. Let records be a clone of mo’s record queue.
    // 2. Empty mo’s record queue.
    let records = mutation_observer.take_record_queue(vm);

    // 3. Remove transient registered observers for mo.
    MutationObserver::remove_transient_registered_observers(&mutation_observer);

    // 4. If records is not empty, then invoke mo’s callback with « records, mo » and "report", and with
    //    callback this value mo.
    if !records.is_empty() {
        MutationObserver::invoke_callback(mutation_observer, vm, &records);
    }
}

/// Steps 5.1 and 5.2 of queuing a mutation record, for each of the interested observers. The type is the raw word of
/// an interned string, and the lists of added and removed nodes are NodeLists, which C++ makes.
/// https://dom.spec.whatwg.org/#queue-a-mutation-record
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments, reason = "the algorithm takes these arguments")]
pub extern "C" fn web_mutation_observer_enqueue_records(
    record_type: usize,
    target: *mut c_void,
    facts: &MutationRecordFacts,
    added_nodes: *mut c_void,
    removed_nodes: *mut c_void,
    previous_sibling: *mut c_void,
    next_sibling: *mut c_void,
    interested_observers: ak::Span<'_, InterestedObserver>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ passes the raw word of a live interned string, and the raw words of the strings of the facts, which
    //         the caller holds.
    let (record_type, attribute_name, attribute_namespace, old_value) = unsafe {
        (
            Utf16FlyString::from_raw_borrowed(record_type),
            (facts.name != 0).then(|| Utf16FlyString::from_raw_borrowed(facts.name)),
            (facts.namespace_uri != 0).then(|| Utf16FlyString::from_raw_borrowed(facts.namespace_uri)),
            (!facts.old_value_is_null).then(|| Utf16String::from_raw_borrowed(facts.old_value)),
        )
    };
    let cell = |cell: *mut c_void| {
        // SAFETY: C++ passes live cells, which it roots for the call, or null.
        NonNull::new(cell).map(|cell| unsafe { CppCell::from_raw(cell.as_ptr()) })
    };
    let (target, added_nodes, removed_nodes) = (
        cell(target).expect("a record has a target"),
        cell(added_nodes).expect("a record has added nodes"),
        cell(removed_nodes).expect("a record has removed nodes"),
    );

    // 5. For each observer → mappedOldValue of interestedObservers:
    for interested_observer in interested_observers.as_slice() {
        // SAFETY: The registered observer lists keep the observers alive, and C++ defers collection for the call.
        let observer = unsafe { cell_from_abi::<MutationObserver>(interested_observer.observer.cast_mut()) };

        // 1. Let record be a new MutationRecord object with its type set to type, target set to target, attributeName
        //    set to name, attributeNamespace set to namespace, oldValue set to mappedOldValue, addedNodes set to
        //    addedNodes, removedNodes set to removedNodes, previousSibling set to previousSibling, and nextSibling
        //    set to nextSibling.
        let record = allocate(vm, |_| {
            MutationRecord::new(MutationRecordInit {
                r#type: record_type.clone(),
                target: target.clone(),
                added_nodes: added_nodes.clone(),
                removed_nodes: removed_nodes.clone(),
                previous_sibling: cell(previous_sibling),
                next_sibling: cell(next_sibling),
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
    }
}

/// Step 6 of adding transient registered observers: appends a weak reference to the node to the observer's transient
/// node set, unless it holds one already.
/// https://dom.spec.whatwg.org/#add-transient-registered-observers
#[unsafe(no_mangle)]
pub extern "C" fn web_mutation_observer_append_to_transient_node_set(observer: &InterfaceCell, node: *mut c_void) {
    let vm = observer.vm();
    // SAFETY: C++ passes a live node.
    let node = unsafe { CppCell::from_raw(node) };
    let observer = observer.implementation::<MutationObserver>();
    let mut transient_node_set = observer.transient_node_set.borrow_mut();
    if transient_node_set.iter().any(|transient_node| {
        transient_node
            .get()
            .is_some_and(|transient_node| transient_node.as_ptr() == node.as_ptr())
    }) {
        return;
    }
    transient_node_set.push(WeakCppCell::new(vm, &node));
}
