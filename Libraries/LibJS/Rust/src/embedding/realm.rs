/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Realms, their intrinsics and their host-defined data, and the host-defined data of JobCallback Records.
//!
//! Every function here runs on the thread that owns the VM. Realms, objects and job callbacks cross as the addresses
//! of their cells, which stay alive while something keeps them alive, conservative stack scanning included. A
//! host-defined cell is a cell of the VM's heap, normally one of the embedder's C++ GC cells, which the record that
//! holds it keeps alive.

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::embedding::abi_types::{CellAbi, JSRealm, cell_from_abi, cell_into_abi, completion_into_abi, vm_from_abi};
use crate::gc::foreign::ForeignCellSlot;
use crate::layout::cell::Gc;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::host_class::{JSCompletion, JSObject, JSVM};
use crate::layout::object::Object;
use crate::layout::realm::Realm;
use crate::layout::value::Value;
use crate::runtime::job_callback::JobCallback;

/// A JobCallback Record, which C only ever sees behind a pointer.
pub struct JSJobCallback {
    _opaque: [u8; 0],
}

impl CellAbi for JSJobCallback {
    type Cell = JobCallback;
}

/// What InitializeHostDefinedRealm calls for an object created in a host-defined manner: the realm's global object, or
/// the this value of its global environment. It gets the `context` it was passed with, and the realm, whose
/// intrinsics exist but whose global object and global environment do not yet. It must return an object.
pub type JSCreateRealmObjectCallback =
    Option<unsafe extern "C" fn(context: *mut c_void, realm: *mut JSRealm) -> *mut JSObject>;

/// A slot holding `cell`, or an empty one for null.
///
/// # Safety
///
/// `cell` must be null or the address of a live cell of the VM's heap.
pub(crate) unsafe fn host_defined_slot_of(cell: *mut c_void) -> ForeignCellSlot {
    let slot = ForeignCellSlot::empty();
    // SAFETY: The caller passes null or a live cell, which the slot keeps alive from now on.
    unsafe { slot.set(NonNull::new(cell)) };
    slot
}

/// InitializeHostDefinedRealm: creates a realm with its intrinsics, global object and global environment, and runs
/// it in a new execution context, which it constructs in `new_context` and pushes onto the execution context stack.
/// The context's realm is the new realm, and the context stays on the stack, as the running execution context, until
/// the caller pops it.
///
/// `new_context` is storage for an execution context without slots, at least JS_LAYOUT_EXECUTION_CONTEXT_SIZE bytes
/// aligned to JS_LAYOUT_EXECUTION_CONTEXT_ALIGN, which the caller owns and keeps alive while the context is on the
/// stack. An embedder that allocates contexts can pass one without slots that is on no stack, which is constructed
/// anew.
///
/// Without a create_global_object callback the global object is an ordinary global object. Without a
/// create_global_this_value callback the this value of the global environment is the global object. The callbacks may
/// call back into the VM; they run while the new context is the running execution context.
///
/// Main thread only.
///
/// # Safety
///
/// `vm` must be the live VM, `new_context` must be storage as described, and each callback must return a live object
/// of the VM. The object that create_global_object returns must not have any properties yet, as the realm gives it the
/// default global bindings all at once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_realm_initialize_host_defined_realm(
    vm: *mut JSVM,
    new_context: *mut c_void,
    create_global_object: JSCreateRealmObjectCallback,
    create_global_object_context: *mut c_void,
    create_global_this_value: JSCreateRealmObjectCallback,
    create_global_this_value_context: *mut c_void,
) -> JSCompletion {
    // SAFETY: The caller passes the live VM.
    let vm = unsafe { vm_from_abi(vm) };
    let new_context = new_context.cast::<ExecutionContext>();
    assert!(
        !new_context.is_null() && new_context.is_aligned(),
        "the embedder passes aligned storage for the realm's execution context"
    );
    // SAFETY: The caller passes storage for a context without slots, which nothing else uses.
    let new_context = unsafe {
        ExecutionContext::initialize_at(new_context, 0, 0, 0);
        &*new_context
    };
    let call = |callback: unsafe extern "C" fn(*mut c_void, *mut JSRealm) -> *mut JSObject,
                context: *mut c_void,
                realm: Gc<Realm>| {
        // SAFETY: The embedder's callback creates an object for the realm, which is live.
        let object = unsafe { callback(context, cell_into_abi(realm)) };
        // SAFETY: The callback returns a live object of the VM.
        unsafe { cell_from_abi(object) }
    };
    let create_global_object =
        create_global_object.map(|callback| move |realm| call(callback, create_global_object_context, realm));
    let create_global_this_value =
        create_global_this_value.map(|callback| move |realm| call(callback, create_global_this_value_context, realm));
    let result = Realm::initialize_host_defined_realm_in(
        vm,
        new_context,
        create_global_object
            .as_ref()
            .map(|callback| callback as &dyn Fn(Gc<Realm>) -> Gc<Object>),
        create_global_this_value
            .as_ref()
            .map(|callback| callback as &dyn Fn(Gc<Realm>) -> Gc<Object>),
        crate::runtime::realm::DefaultGlobalBindings::DefinedWithRealm,
    );
    completion_into_abi(result.map(|_| ()))
}

/// A JobCallback Record of `callback`, a function object, with `custom_data` as its [[HostDefined]], or none for null,
/// as HostMakeJobCallback creates it. The record keeps the cell alive. Main thread only.
///
/// # Safety
///
/// `vm` must be the live VM, `callback` a live function object of it, and `custom_data` null or a live cell of the
/// VM's heap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_realm_job_callback_create(
    vm: *mut JSVM,
    callback: *mut JSObject,
    custom_data: *mut c_void,
) -> *mut JSJobCallback {
    // SAFETY: The caller passes the live VM.
    let vm = unsafe { vm_from_abi(vm) };
    // SAFETY: The caller passes a live object.
    let callback = unsafe { cell_from_abi(callback) };
    assert!(callback.is_function(), "a JobCallback Record calls a function object");
    // SAFETY: The caller passes null or a live cell.
    let custom_data = unsafe { host_defined_slot_of(custom_data) };
    let job_callback = JobCallback::create(vm, Value::from_object(callback).as_function(), custom_data);
    cell_into_abi(job_callback)
}
