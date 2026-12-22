/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The slow paths of the interpreter and of JIT code.

pub mod bindings;
pub mod calls;
pub mod control;
pub mod feedback;
pub mod operators;
pub mod property_access;

use core::ops::Deref;

use super::runtime_functions::{SlowPathControl, handle_asm_exception};
use super::vm::Vm;
use crate::bytecode::executable::PropertyLookupCache;
use crate::bytecode::property_access::Strict;
use crate::gc::root::{MarkedValues, MarkedVec};
use crate::layout::value::Value;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::utf16::Utf16Display;

pub(crate) use bindings::{
    create_lexical_environment, create_private_environment, create_variable_environment, delete_variable,
    dynamic_get_binding, dynamic_get_callee_and_this, dynamic_initialize_lexical_binding, dynamic_set_lexical_binding,
    dynamic_typeof_binding, enter_object_environment, get_binding, get_global, get_import, get_import_meta,
    get_new_target, get_resolved_binding, import_call, resolve_binding, resolve_global_binding, resolve_super_base,
    resolve_this_binding, set_global, set_lexical_binding, set_resolved_binding,
    set_variable_binding_of_block_function, typeof_global,
};
pub(crate) use calls::{
    bind_this_from_super_call, call, call_construct, call_construct_with_argument_array, call_direct_eval,
    call_direct_eval_with_argument_array, call_field_initializer, call_with_argument_array, call_with_rest_arguments,
    create_arguments, create_rest_params, get_argument, get_class_field_initializer_name, get_class_proto_parent,
    get_super_constructor, new_class, new_function, new_function_wide, set_function_name, stack_overflow, super_call,
    super_call_with_argument_array, super_call_with_forwarded_arguments, super_call_with_spread_arguments,
    try_inline_call,
};
pub(crate) use control::{
    add_disposable_resource, array_append, async_dispose_resources_step, r#await,
    create_async_from_sync_iterator_slow_path as create_async_from_sync_iterator, debugger, debugger_check_breakpoint,
    dispose_resources, fallback_handler, get_iterator, get_template_object, iterator_close_slow_path as iterator_close,
    iterator_next_unpack, iterator_step_slow_path as iterator_step, iterator_to_array, new_array,
    new_array_with_length, new_disposable_resource_stack, new_primitive_array, new_reference_error, new_regexp,
    new_type_error, throw, throw_const_assignment, throw_if_not_object, throw_if_nullish, throw_if_tdz,
    throw_not_a_function, r#yield, yield_iterator_result,
};
pub(crate) use operators::{
    add_values, bitwise_and_values, bitwise_not, bitwise_or_values, bitwise_xor_values, concat_string, decrement,
    div_values, exp_values, greater_than_equals_values, greater_than_values, helper_strictly_equals, helper_to_boolean,
    r#in, increment, instance_of, is_constructor, jump_greater_than_equals_values, jump_greater_than_values,
    jump_less_than_equals_values, jump_less_than_values, jump_loosely_equals_values, left_shift_values,
    less_than_equals_values, less_than_values, loosely_equals_values, loosely_inequals_values, mod_values, mul_values,
    postfix_decrement, postfix_increment, right_shift_values, sub_values, to_int32, to_length, to_object,
    to_primitive_with_string_hint, to_string, r#typeof, unary_minus, unary_plus, unsigned_right_shift_values,
};
pub(crate) use property_access::{
    add_private_methods, add_private_name, copy_object_excluding_properties, create_data_property_or_throw,
    define_field, delete_by_id, delete_by_value, get_by_id, get_by_id_cached_accessor, get_by_id_from_jit,
    get_by_id_with_this, get_by_value, get_by_value_from_jit, get_by_value_uncached, get_by_value_with_this,
    get_length, get_method, get_object_property_iterator, get_private_by_id, has_private_id,
    init_object_literal_property, new_object, new_object_with_no_prototype, object_property_iterator_next, put_by_id,
    put_by_id_from_jit, put_by_id_with_this, put_by_spread, put_by_value, put_by_value_from_jit, put_by_value_uncached,
    put_by_value_with_this, put_private_by_id, try_get_by_id_cache_on_primitive, try_get_by_value_cache,
    try_get_by_value_typed_array, try_put_by_id_cache, try_put_by_value_cache, try_put_by_value_holey_array,
    try_put_by_value_typed_array,
};

/// Values lent by their storage.
pub(crate) enum ValueSlice<'a> {
    Borrowed(&'a [Value]),
    Rooted(MarkedValues<'a, Value>),
}

impl Deref for ValueSlice<'_> {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        match self {
            Self::Borrowed(values) => values,
            Self::Rooted(values) => values,
        }
    }
}

/// An operand list, whose values are in an array when the list is too long for the instruction.
pub(super) enum OperandList<'a> {
    Inline(&'a [Value]),
    InArray(MarkedVec<'a, Value>),
}

impl OperandList<'_> {
    pub(super) fn values(&self) -> ValueSlice<'_> {
        match self {
            Self::Inline(values) => ValueSlice::Borrowed(values),
            Self::InArray(values) => ValueSlice::Rooted(values.values()),
        }
    }
}

/// The operand list of `values`, which are copied out of the array they are in if `is_in_array`.
pub(super) fn operand_list<'a>(vm: &'a Vm, is_in_array: bool, values: &'a [Value]) -> OperandList<'a> {
    if !is_in_array {
        return OperandList::Inline(values);
    }
    let array = values[0].as_object();
    let length = array.indexed_array_like_size();
    let list = MarkedVec::with_capacity(vm, length as usize);
    for index in 0..length {
        list.push(array.indexed_get(index).expect("a dense array").value);
    }
    OperandList::InArray(list)
}

/// Throws a new error and hands it to the interpreter.
#[cold]
pub(crate) fn throw_error(
    vm: &Vm,
    pc: u32,
    kind: ErrorKind,
    error_type: ErrorType,
    arguments: &[&dyn Utf16Display],
) -> SlowPathControl {
    match vm.throw_completion::<()>(kind, error_type, arguments) {
        Err(throw) => handle_asm_exception(vm, pc, throw.value()),
        Ok(()) => unreachable!("throw_completion always throws"),
    }
}

/// Whether the code at the bytecode offset `pc` of the running executable is strict.
pub(super) fn strict_at(vm: &Vm, pc: u32) -> Strict {
    if vm.current_executable().is_strict_at(pc) {
        Strict::Yes
    } else {
        Strict::No
    }
}

/// The VM a helper receives as an integer argument.
fn vm_from_helper_argument<'vm>(argument: u64) -> &'vm Vm {
    // SAFETY: The interpreter passes the VM it runs on, whose address escaped to it through the FFI call that started
    // it, and the VM outlives every call the interpreter makes into the runtime.
    unsafe { &*core::ptr::with_exposed_provenance::<Vm>(argument as usize) }
}

/// The profiling interpreter calls this when the running frame's executable has used up its tier-up budget. The
/// pc is shifted left by one, and the low bit says whether a loop back edge (rather than a function entry) used up
/// the budget.
pub(crate) fn helper_tier_up_check(vm: u64, encoded_pc: u64) -> u64 {
    crate::jit::tier_up::tier_up_check(vm_from_helper_argument(vm), encoded_pc) as u64
}

pub(crate) fn helper_coerce_this(vm: u64) -> u64 {
    let vm = vm_from_helper_argument(vm);
    let frame = vm.running_execution_context().expect("a frame is running");
    // SAFETY: The running execution context is live.
    crate::interpreter::execution_context::coerce_this(vm, unsafe { frame.as_ref() });
    0
}

pub(crate) fn helper_enter_jit_code(vm: u64) -> u64 {
    crate::jit::entry_exit::helper_enter_jit_code(vm_from_helper_argument(vm)) as u64
}

pub(crate) fn helper_enter_jit_code_after_catch(vm: u64, pc: u64) -> u64 {
    crate::jit::entry_exit::helper_enter_jit_code_after_catch(vm_from_helper_argument(vm), pc as u32) as u64
}

pub(crate) fn helper_single_digit_string(vm: u64, digit: u64) -> u64 {
    crate::runtime::number_prototype::NumberPrototype::single_digit_string(vm_from_helper_argument(vm), digit as u32).0
}

pub(crate) fn helper_single_ascii_character_string(vm: u64, encoded_value: u64) -> u64 {
    operators::helper_single_ascii_character_string(vm_from_helper_argument(vm), encoded_value)
}

/// Apply the first cache entry's shape transition. The interpreter already matched the object's
/// shape, including its dictionary generation, and initializes the slot immediately on success.
pub(crate) fn try_add_own_property(encoded_base: u64, entry_address: u64) -> u64 {
    use crate::bytecode::executable::PropertyLookupCacheEntry;
    use crate::bytecode::property_access::prepare_cached_property_addition;
    let object = Value::from_bits(encoded_base).as_object();
    // SAFETY: The interpreter passes the first entry of the running instruction's cache.
    // Growing named storage cannot run script or collect garbage, so the entry stays live.
    let entry = unsafe { &*core::ptr::with_exposed_provenance::<PropertyLookupCacheEntry>(entry_address as usize) };
    if !prepare_cached_property_addition(object, entry, None) {
        return 0;
    }
    // The interpreter writes the value before any further calls can move the storage.
    object
        .named_slot_to_initialize(entry.property_offset.get())
        .expose_provenance() as u64
}

pub(crate) fn can_cache_property_absence(encoded_base: u64) -> u64 {
    u64::from(
        Value::from_bits(encoded_base)
            .as_object()
            .is_cacheable_for_property_absence(),
    )
}

pub(crate) fn try_get_by_id_cache(encoded_base: u64, cache_address: u64) -> u64 {
    // SAFETY: The interpreter passes the address of one of the running executable's property lookup caches.
    let cache = unsafe { &*core::ptr::with_exposed_provenance::<PropertyLookupCache>(cache_address as usize) };
    property_access::try_get_by_id_cache(Value::from_bits(encoded_base), cache).0
}

pub(crate) fn helper_return_promise_to_caller(vm: u64, encoded_value: u64) -> u64 {
    let vm = vm_from_helper_argument(vm);
    control::return_promise_to_caller(vm, Value::from_bits(encoded_value)).0 as u64
}

pub(crate) fn helper_handle_raw_native_exception(vm: u64, encoded_exception: u64) -> u64 {
    let vm = vm_from_helper_argument(vm);
    calls::handle_raw_native_exception(vm, Value::from_bits(encoded_exception)).0 as u64
}
