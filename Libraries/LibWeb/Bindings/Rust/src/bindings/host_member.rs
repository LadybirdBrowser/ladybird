/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members with entries, see Libraries/LibJS/ABI/src/host_member.rs. The native function of such a member only
//! checks the this value as the member says and goes on to the entry of the member, which runs everything else that
//! the native function of a member without an entry runs after its check of the this value: the native function of a
//! member of a node interface is node_adapter() with the constants of the member, and that of any other member passes
//! its HostMember to host_class_adapter(), which they share.

use core::convert::Infallible;

use libjs_rust::api::{
    ErrorKind, ErrorType, Gc, HostAddress, HostMember, HostMemberKind, HostReceiver, NodeClassIds, Object,
    RawNativeFunctionPointer, RawNativeFunctionResult, Throw, ThrowCompletionOr, Value, Vm, host_class_of,
};

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{SecurityCheckType, perform_a_security_check};
use crate::bindings::world_boundary::verify_value_is_of_world_of_realm;

/// The steps of the native function of a member with an entry, from its HostMember alone: the check of the this value,
/// then the entry. The native functions themselves run node_adapter() or host_class_adapter(), and code that has only
/// the record, such as the default toJSON() steps, runs this.
///
/// The this value of the common call is a wrapper that passes the check, and on its way to the entry nothing stays
/// live across a call, so that the adapter keeps no registers and calls the entry with a jump. Every other this value
/// goes to host_adapter_slow().
pub(crate) extern "C" fn host_adapter(vm: &Vm, member: &'static HostMember) -> RawNativeFunctionResult {
    let HostReceiver::Node(ids) = member.receiver() else {
        return host_class_adapter(vm, member);
    };
    let this_value = vm.this_value();
    if this_value.is_object() {
        let object = this_value.as_object();
        if DomNode::is_wrapper_with_class_id_in(&object, ids) {
            // SAFETY: See call_host_entry().
            return unsafe { call_host_entry(vm, member, object) };
        }
    }
    host_adapter_slow(vm, member)
}

/// The class ids of the receiver check and the entry of a member of a node interface, known at compile time, on a type
/// that only stands for the member, for node_adapter().
///
/// # Safety
///
/// `ENTRY` is the entry of the member and `IDS` are the class ids of its receiver check, as its HostMember has them.
pub(crate) unsafe trait NodeHostMember {
    const IDS: NodeClassIds;
    const ENTRY: unsafe extern "C" fn(&Vm, Gc<Object>) -> RawNativeFunctionResult;
}

/// host_adapter() for a member of a node interface, which the native function of the member inlines with the class ids
/// and the entry of the member as constants: the check of the this value, then a jump to the entry.
#[inline(always)]
pub(crate) extern "C" fn node_adapter<Member: NodeHostMember>(
    vm: &Vm,
    member: &'static HostMember,
) -> RawNativeFunctionResult {
    let this_value = vm.this_value();
    if this_value.is_object() {
        let object = this_value.as_object();
        if DomNode::is_wrapper_with_class_id_in(&object, Member::IDS) {
            // SAFETY: See call_host_entry(): NodeHostMember vouches that these are the entry and the ids of the member.
            return unsafe { (Member::ENTRY)(vm, object) };
        }
    }
    host_adapter_slow(vm, member)
}

/// host_adapter() for a member whose receiver check is that of a host class.
#[inline(never)]
pub(crate) extern "C" fn host_class_adapter(vm: &Vm, member: &'static HostMember) -> RawNativeFunctionResult {
    let this_value = vm.this_value();
    if this_value.is_object() {
        let object = this_value.as_object();
        if passes_receiver_check(&object, member.receiver()) {
            // SAFETY: See call_host_entry().
            return unsafe { call_host_entry(vm, member, object) };
        }
    }
    host_adapter_slow(vm, member)
}

/// host_adapter() for a this value that is no wrapper which passes the check: a nullish this value stands for the
/// global object of the current realm, and any other value that fails the check throws.
/// https://webidl.spec.whatwg.org/#implementation-check-an-object
#[cold]
#[inline(never)]
extern "C" fn host_adapter_slow(vm: &Vm, member: &'static HostMember) -> RawNativeFunctionResult {
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        if passes_receiver_check(&object, member.receiver()) {
            // SAFETY: See call_host_entry().
            return unsafe { call_host_entry(vm, member, object) };
        }
    }
    let Err(throw) = fails_receiver_check(vm, this_value, member);
    host_adapter_threw(vm, member, throw)
}

/// Calls the entry of the member on the wrapper.
///
/// # Safety
/// The wrapper must have passed the receiver check of the member, and this must run in the execution context of the
/// member's native function, as the adapters do.
// NB: With the C calling convention, the completion of the entry goes back as the entry returned it, so the call can
//     be a jump. A Rust function would split the completion into its fields and put them together again.
#[inline(always)]
unsafe extern "C" fn call_host_entry(
    vm: &Vm,
    member: &'static HostMember,
    object: Gc<Object>,
) -> RawNativeFunctionResult {
    // SAFETY: HostMember::new() vouched that the entry of the member is a function of this type, whose contract the
    //         caller keeps: the wrapper passed the receiver check of the member, and this runs in the execution context
    //         of the native function of the member.
    unsafe {
        let entry: unsafe extern "C" fn(&Vm, Gc<Object>) -> RawNativeFunctionResult =
            core::mem::transmute(member.entry().address());
        entry(vm, object)
    }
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
        HostReceiver::Node(ids) => DomNode::is_wrapper_with_class_id_in(object, ids),
    }
}

#[cold]
#[inline(never)]
fn fails_receiver_check(vm: &Vm, this_value: Value, member: &HostMember) -> ThrowCompletionOr<Infallible> {
    let check_type = match member.kind() {
        HostMemberKind::Operation => SecurityCheckType::Method,
        HostMemberKind::Getter => SecurityCheckType::Getter,
        HostMemberKind::Setter => SecurityCheckType::Setter,
    };
    // NB: This runs after the check above, which no Window or Location object passes.
    perform_a_security_check(vm, this_value, member.identifier(), check_type)?;
    vm.throw_completion(
        ErrorKind::TypeError,
        ErrorType::NotAnObjectOfType,
        &[&member.interface_name()],
    )
}

/// The completion of host_adapter() when the check of the this value threw, which web_native!() checks as it checks
/// what a native function throws.
#[cold]
#[inline(never)]
fn host_adapter_threw(vm: &Vm, member: &HostMember, throw: Throw) -> RawNativeFunctionResult {
    let realm = vm.current_realm().expect("a native function runs in a realm");
    verify_value_is_of_world_of_realm(vm, realm, throw.value(), "the result of the native function", &|| {
        format!("{}.{}", member.interface_name(), member.identifier())
    });
    RawNativeFunctionResult::from_completion(Err(throw))
}

/// The completion of an entry, which is checked to be of the wrapper world of the current realm, the realm of the
/// member's native function, as web_native!() checks what a native function returns or throws. `name` names the
/// member for the message of a failure.
#[inline(always)]
pub(crate) fn host_entry_result(
    vm: &Vm,
    completion: ThrowCompletionOr<Value>,
    name: &'static str,
) -> RawNativeFunctionResult {
    let result = RawNativeFunctionResult::from_completion(completion);
    let value = result.value();
    // NB: This is the first check of verify_value_is_of_world_of_realm(), which the common completion passes.
    if value.is_object() && Some(value.as_object().shape().realm()) != vm.current_realm() {
        verify_host_entry_result(vm, value, name);
    }
    result
}

#[cold]
#[inline(never)]
fn verify_host_entry_result(vm: &Vm, value: Value, name: &'static str) {
    let realm = vm.current_realm().expect("a native function runs in a realm");
    verify_value_is_of_world_of_realm(vm, realm, value, "the result of the native function", &|| name.into());
}

/// Defines the entry, the record and the native function of a member, for the generated bindings, which write one
/// row of it for each member with an entry:
///
/// `host_member!(RECORD, NATIVE, entry, receiver, Kind, interface_name, "identifier", |vm, cx, implementation| {
/// steps })`
///
/// The receiver says how the members of the interface check the this value and find what they run on in a wrapper
/// that passed the check: `node Class` for the nodes of a class, and for the other interfaces the wrapper class and
/// `implementation` for an exact class, `receiver` for an interface with subclasses, `event` for an event base
/// or `cpp` for a C++ interface.
macro_rules! host_member {
    ($record:ident, $native:ident, $entry:ident, $($receiver:ident)+, $kind:ident, $interface_name:expr, $identifier:literal,
     |$vm:ident, $cx:ident, $implementation:ident| $steps:block) => {
        /// The entry of a member, see HostMember::new().
        pub(super) unsafe extern "C" fn $entry($vm: &Vm, object: Gc<Object>) -> RawNativeFunctionResult {
            // SAFETY: The caller keeps the contract of the entry, which runs in the execution context of the member's
            //         native function.
            unsafe { core::hint::assert_unchecked($vm.running_execution_context().is_some()) };
            let $implementation = $crate::bindings::host_member::host_member!(@implementation object, $($receiver)+);
            let $cx = CallContext::new($vm, object.shape().realm());
            let steps = || -> ThrowCompletionOr<Value> { $steps };
            $crate::bindings::host_member::host_entry_result(
                $vm,
                steps(),
                concat!(module_path!(), "::", stringify!($entry)),
            )
        }

        // SAFETY: The entry above is a static function of the entry type, and finds what the member runs on in a wrapper
        //         that passed the receiver check of the record. The native function below runs that check and then the
        //         entry, as the steps of the member's native function: node_adapter() with the ids and the entry of
        //         this record, or host_class_adapter() with this record.
        pub(super) static $record: HostMember = unsafe {
            HostMember::new(
                $crate::bindings::host_member::native_address($native),
                HostAddress::new($entry as *const ()),
                $crate::bindings::host_member::host_member!(@receiver $($receiver)+),
                HostMemberKind::$kind,
                $interface_name,
                $identifier,
            )
        };

        pub(super) static $native: RawNativeFunctionPointer =
            $crate::bindings::host_member::host_member!(@native $record, $entry, $($receiver)+);
    };
    (@native $record:ident, $entry:ident, node $class:ident) => {{
        struct Member;
        // SAFETY: These are the entry and the ids of the record above.
        unsafe impl $crate::bindings::host_member::NodeHostMember for Member {
            const IDS: NodeClassIds = $crate::bindings::host_member::host_member!(@ids $class);
            const ENTRY: unsafe extern "C" fn(&Vm, Gc<Object>) -> RawNativeFunctionResult = $entry;
        }
        raw_native_returning_result!($crate::bindings::host_member::node_adapter::<Member>, &$record)
    }};
    (@native $record:ident, $entry:ident, $wrapper_class:ident $how:ident) => {
        raw_native_returning_result!($crate::bindings::host_member::host_class_adapter, &$record)
    };
    (@receiver node $class:ident) => {
        HostReceiver::Node($crate::bindings::host_member::host_member!(@ids $class))
    };
    (@ids $class:ident) => {
        NodeClassIds::new(node_class_id_range(node_classes::$class::ID))
    };
    (@receiver $wrapper_class:ident $how:ident) => {
        HostReceiver::HostClass(HostAddress::new(core::ptr::from_ref(&super::wrapper_classes::$wrapper_class).cast()))
    };
    (@implementation $object:ident, node $class:ident) => {
        // SAFETY: The caller of an entry passes a wrapper that passed the receiver check of the member.
        unsafe { DomNode::<node_classes::$class>::of_checked_wrapper(&$object) }
    };
    (@implementation $object:ident, $wrapper_class:ident implementation) => {
        implementation_of($object)
    };
    (@implementation $object:ident, $wrapper_class:ident receiver) => {
        // SAFETY: The caller of an entry passes a wrapper that passed the receiver check of the member.
        unsafe { Receiver::<Implementation>::of_checked_wrapper($object) }
    };
    (@implementation $object:ident, $wrapper_class:ident event) => {
        // SAFETY: The caller of an entry passes a wrapper that passed the receiver check of the member.
        unsafe { crate::dom::event::event_of_wrapper($object) }
    };
    (@implementation $object:ident, $wrapper_class:ident cpp) => {
        // SAFETY: The caller of an entry passes a wrapper that passed the receiver check of the member.
        unsafe { CppInterface::from_wrapper($object) }
    };
}

pub(crate) use host_member;

/// Registers the members with entries with the VM, for the JIT to find by their native functions.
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
