/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members with typed entries, see Libraries/LibJS/ABI/src/host_member.rs. The bindings define one adapter for
//! each list of arguments that entries take, which all the members with such entries share: the native function of a
//! member only calls the adapter with the record of the member. The adapter checks the this value as the record says,
//! converts the arguments, calls the entry and checks the world of what it returns. These are the steps that all the
//! adapters share.

use libjs_rust::api::{
    ErrorKind, ErrorType, Gc, HostAddress, HostMember, HostMemberKind, HostReceiver, Object, RawNativeFunctionPointer,
    RawNativeFunctionResult, Realm, Throw, ThrowCompletionOr, Value, Vm, host_class_of,
};

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{SecurityCheckType, perform_a_security_check};
use crate::bindings::world_boundary::verify_value_is_of_world_of_realm;

/// The record of a member with a typed entry: the description that the runtime and the JIT read, and the entry, of
/// the type of the entries of the member's adapter.
///
/// The generated bindings define every entry as an `unsafe extern "C" fn`, with the contract of
/// Libraries/LibJS/ABI/src/host_member.rs: the caller passes a wrapper that passed the receiver check of the member
/// (this_host_wrapper() checks it), the realm of the member's native function, and runs it in an execution context.
/// The adapters of the generated bindings are its only callers.
pub(crate) struct TypedHostMember<Entry: 'static> {
    pub(crate) member: HostMember,
    pub(crate) entry: Entry,
}

/// The wrapper that a member with a typed entry runs on, if the this value passes the receiver check of the member.
/// A nullish this value stands for the global object of the current realm.
/// https://webidl.spec.whatwg.org/#implementation-check-an-object
#[inline(always)]
pub(crate) fn this_host_wrapper(vm: &Vm, member: &HostMember) -> ThrowCompletionOr<Gc<Object>> {
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        if passes_receiver_check(&object, member.receiver) {
            return Ok(object);
        }
    }
    fails_receiver_check(vm, this_value, member)
}

#[inline(always)]
fn passes_receiver_check(object: &Object, receiver: HostReceiver) -> bool {
    match receiver {
        // NB: This is is_host_instance_of() for the class at the address.
        HostReceiver::HostClass(class) => {
            let mut host_class = host_class_of(object);
            while let Some(current) = host_class {
                if core::ptr::eq(core::ptr::from_ref(current).cast(), class.address()) {
                    return true;
                }
                host_class = current.parent_class();
            }
            false
        }
        HostReceiver::Node(ids) => DomNode::of_wrapper_with_class_id_in(object, ids).is_some(),
    }
}

#[cold]
#[inline(never)]
fn fails_receiver_check(vm: &Vm, this_value: Value, member: &HostMember) -> ThrowCompletionOr<Gc<Object>> {
    // NB: This runs after the check above, which no Window or Location object passes.
    perform_a_security_check(vm, this_value, member.identifier, security_check_type(member))?;
    vm.throw_completion(
        ErrorKind::TypeError,
        ErrorType::NotAnObjectOfType,
        &[&member.interface_name],
    )
}

fn security_check_type(member: &HostMember) -> SecurityCheckType {
    match member.kind {
        HostMemberKind::Operation => SecurityCheckType::Method,
        HostMemberKind::Getter => SecurityCheckType::Getter,
        HostMemberKind::Setter => SecurityCheckType::Setter,
    }
}

/// Throws the TypeError of a call of an operation with fewer arguments than it takes. A setter takes undefined for
/// a missing value.
#[inline(always)]
pub(crate) fn check_host_argument_count(vm: &Vm, member: &HostMember, count: usize) -> ThrowCompletionOr<()> {
    if vm.argument_count() < count && member.kind == HostMemberKind::Operation {
        return too_few_arguments(vm, member, count);
    }
    Ok(())
}

#[cold]
#[inline(never)]
fn too_few_arguments(vm: &Vm, member: &HostMember, count: usize) -> ThrowCompletionOr<()> {
    if count == 1 {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::BadArgCountOne, &[&member.identifier]);
    }
    vm.throw_completion(
        ErrorKind::TypeError,
        ErrorType::BadArgCountMany,
        &[&member.identifier, &count],
    )
}

/// Checks that what the entry of a member returns or throws is of the wrapper world of `realm`, the realm of the
/// native function of the member, as web_native!() checks what a native function returns.
#[inline(always)]
pub(crate) fn verify_host_result(vm: &Vm, realm: Gc<Realm>, result: &RawNativeFunctionResult, member: &HostMember) {
    let value = result.value();
    if !value.is_object() {
        return;
    }
    verify_value_is_of_world_of_realm(vm, realm, value, "the result of the native function", &|| {
        format!("{}.{}", member.interface_name, member.identifier)
    });
}

/// The completion of an adapter whose steps threw before it called the entry: in the check of the this value, or in
/// the conversion of an argument, which may run script.
#[cold]
#[inline(never)]
pub(crate) fn host_adapter_threw(vm: &Vm, member: &HostMember, throw: Throw) -> RawNativeFunctionResult {
    let result = RawNativeFunctionResult::from_completion(Err(throw));
    let realm = vm.current_realm().expect("a native function runs in a realm");
    verify_host_result(vm, realm, &result, member);
    result
}

/// Registers the members with typed entries with the VM, for the JIT to find by their native functions.
pub(crate) fn install_host_members(vm: &Vm) {
    vm.host_classes()
        .borrow_mut()
        .set_host_members(&super::generated::host_members::HOST_MEMBERS);
}

/// The address of the native function of a member, for its HostMember.
pub(crate) const fn native_address(function: RawNativeFunctionPointer) -> HostAddress {
    match function {
        Some(function) => HostAddress::new(function as *const ()),
        None => panic!("a member has a native function"),
    }
}
