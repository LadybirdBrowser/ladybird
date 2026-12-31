/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The slow paths for literals, iterators, generators and control flow, and their helpers.

use ak::{Utf16FlyString, Utf16String};
use libjs_abi::{GetIteratorMode, SuspendKind, register};

use super::throw_error;
use crate::bytecode::executable::StaticPropertyLookupCacheSite;
use crate::bytecode::instruction_at;
use crate::bytecode::op;
use crate::bytecode::operand::{DisposableResourceKind, FINALLY_THROW, StringTableIndex};
use crate::debugger::PauseReason;
use crate::interpreter::runtime_functions::{SlowPathControl, asm_try, handle_asm_exception};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::function_object::FunctionObject;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::array::Array;
use crate::runtime::array_iterator::{
    ArrayIterator, iterated_array_like_element, iterated_array_like_length, makes_builtin_array_iterator,
    uses_builtin_array_iterator,
};
use crate::runtime::async_from_sync_iterator_prototype::create_async_from_sync_iterator;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Completion, CompletionType, Must, ThrowCompletionOr};
use crate::runtime::disposable_resource_stack::{AsyncDisposeResourcesStep, DisposableResourceStack};
use crate::runtime::environment::InitializeBindingHint;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::iterator::{
    IteratorHint, IteratorRecord, IteratorRecordImpl, get_iterator_from_method_impl, get_iterator_impl_with_cache,
    get_iterator_values, get_sync_iterator_method, iterator_close_with_cache, iterator_step, iterator_step_value,
};
use crate::runtime::map::Map;
use crate::runtime::map_iterator::map_iteration_is_unobservable;
use crate::runtime::object::{IndexedStorageKind, IntegrityLevel, NewElements, PropertyKind};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::regexp_object::{RegExpFlags, RegExpObject};
use crate::runtime::set::Set;
use crate::runtime::set_iterator::set_iteration_is_unobservable;
use crate::runtime::string_iterator::StringIterator;
use crate::utf16::{Utf16Display, Utf16View};

fn current_realm(vm: &Vm) -> Gc<Realm> {
    vm.current_realm().expect("slow paths run with a current realm")
}

fn create_type_error(vm: &Vm, realm: Gc<Realm>, message: &Utf16FlyString) -> Gc<Object> {
    ErrorKind::TypeError
        .create(vm, realm, Utf16View::of_fly_string(message).to_utf16_string())
        .upcast()
}

fn create_reference_error(vm: &Vm, realm: Gc<Realm>, message: &Utf16FlyString) -> Gc<Object> {
    ErrorKind::ReferenceError
        .create(vm, realm, Utf16View::of_fly_string(message).to_utf16_string())
        .upcast()
}

/// Reconstruct an iterator record outside indexed mode after the caller has ruled out exhaustion.
fn iterator_record_from_registers(iterator_object: Value, iterator_next: Value) -> IteratorRecordImpl {
    assert!(iterator_object.is_object());
    IteratorRecordImpl::new(Some(iterator_object.as_object()), iterator_next, false)
}

pub fn debugger_check_breakpoint(vm: &Vm, pc: u32) {
    // NB: The dispatch table is chosen when entering the interpreter, so we keep getting called
    //     for the rest of the frame even if the host detaches its debugger in the meantime.
    let Some(debugger) = vm.debugger() else {
        return;
    };

    // NB: Debugger callbacks must not inspect slots before Enter initializes them.
    if !vm.running_execution_context_ref().frame_initialized.get() {
        return;
    }

    let executable = vm.current_executable();
    debugger.register_executable(executable);
    let reason = if debugger.should_pause_on_next_bytecode_execution(&executable, pc) {
        Some(PauseReason::Entry)
    } else if executable.has_debugger_breakpoint_at(pc) {
        Some(PauseReason::Breakpoint)
    } else if debugger.should_pause_for_step(vm, &executable, pc) {
        Some(PauseReason::Step)
    } else {
        None
    };

    let did_pause = reason.is_some_and(|reason| debugger.pause_execution(vm, executable, pc, reason, None, false));
    debugger.set_did_pause_before_current_instruction(did_pause);
}

/// Every dispatch table entry of an interrupted VM leads here, which stops the interpreter (see
/// `Vm::request_interrupt()`).
pub fn fallback_handler(vm: &Vm, pc: u32) -> SlowPathControl {
    // NB: Every bytecode opcode has a DSL handler, so nothing else gets here.
    assert!(vm.interrupt_requested(), "every bytecode opcode has a handler");
    handle_asm_exception(vm, pc, vm.interrupt_exception())
}

/// The array of an array literal with `elements`, where the empty value is a hole.
pub fn new_array(
    vm: &Vm,
    pc: u32,
    instruction: &op::NewArray,
    values: &mut op::NewArrayValues,
    elements: &[Value],
) -> SlowPathControl {
    let array = Array::create_from(vm, current_realm(vm), elements);
    values.dst = Value::from_object(array);
    SlowPathControl::continue_at(pc + instruction.length())
}

pub fn new_primitive_array(
    vm: &Vm,
    pc: u32,
    instruction: &op::NewPrimitiveArray,
    values: &mut op::NewPrimitiveArrayValues,
) -> SlowPathControl {
    let array = Array::create_with_elements(vm, current_realm(vm), |defer_gc| {
        NewElements::from_values(vm, defer_gc, instruction.elements())
    });
    values.dst = Value::from_object(array);
    SlowPathControl::continue_at(pc + instruction.length())
}

pub fn new_array_with_length(vm: &Vm, pc: u32, values: &mut op::NewArrayWithLengthValues) -> SlowPathControl {
    let length = values.array_length.as_f64() as u64;
    let array = asm_try!(vm, pc, Array::create(vm, current_realm(vm), length, None));
    values.dst = Value::from_object(array);
    SlowPathControl::continue_at(pc + op::NewArrayWithLength::LENGTH)
}

fn is_packed_unmapped_arguments(realm: Gc<Realm>, object: &Object) -> bool {
    // The original shape tells us where to find length, but its value can change.
    object.shape() == realm.unmapped_arguments_object_shape()
        && object.indexed_storage_kind() == IndexedStorageKind::Packed
        && object.get_direct(realm.unmapped_arguments_object_length_offset())
            == Value::from_f64(f64::from(object.indexed_packed_element_count()))
}

pub fn array_append(
    vm: &Vm,
    pc: u32,
    instruction: &op::ArrayAppend,
    values: &mut op::ArrayAppendValues,
) -> SlowPathControl {
    let rhs = values.src;
    let lhs_array = values.dst.as_object();
    debug_assert!(lhs_array.is_array_exotic_object());
    let lhs_size = lhs_array.indexed_array_like_size();

    if instruction.is_spread {
        if rhs.is_string()
            && (lhs_size == 0
                || (lhs_array.indexed_storage_kind() == IndexedStorageKind::Packed
                    && rhs.as_string().length_in_utf16_code_units() <= (u32::MAX - lhs_size) as usize))
            && realm_watchpoints::strings_are_iterated_with_builtin_iterators(vm, current_realm(vm))
        {
            if lhs_size == 0 {
                StringIterator::fill_array(vm, &lhs_array, rhs.as_string(), 0);
            } else {
                StringIterator::append_to_array(vm, &lhs_array, rhs.as_string());
            }
            return SlowPathControl::continue_at(pc + op::ArrayAppend::LENGTH);
        }
        let source = rhs.is_object().then(|| rhs.as_object());
        let rhs_set = source.and_then(|object| object.downcast::<Set>());
        let rhs_map = source.and_then(|object| object.downcast::<Map>());
        let mut iterator_record = None;

        if let Some(source) = source
            && matches!(
                lhs_array.indexed_storage_kind(),
                IndexedStorageKind::None | IndexedStorageKind::Packed
            )
        {
            let iterator_method = asm_try!(
                vm,
                pc,
                rhs.get_method_with_cache(
                    vm,
                    &PropertyKey::from(vm.well_known_symbols().iterator),
                    vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::ArrayAppendIteratorMethod),
                )
            );
            let Some(iterator_method) = iterator_method else {
                return throw_error(vm, pc, ErrorKind::TypeError, ErrorType::NotIterable, &[&rhs]);
            };

            // OPTIMIZATION: The built-in array iterator yields the packed elements of a simple array
            //               or unmapped arguments whose length still matches the number of elements.
            let realm = current_realm(vm);
            if uses_builtin_array_iterator(vm, realm, iterator_method)
                && (source.is_simple_packed_array() || is_packed_unmapped_arguments(realm, &source))
                && source.indexed_packed_element_count() <= u32::MAX - lhs_size
            {
                lhs_array.indexed_append_dense_elements_of(&source);
                return SlowPathControl::continue_at(pc + op::ArrayAppend::LENGTH);
            }

            // OPTIMIZATION: Iterating a Set or Map with its original iteration functions cannot be observed, and no
            //               user code runs while we append, so the collection storage can be read directly.
            if let Some(rhs_set) = rhs_set
                && set_iteration_is_unobservable(vm, current_realm(vm), iterator_method)
                && rhs_set.set_size() <= (u32::MAX - lhs_size) as usize
            {
                rhs_set.for_each_value(|value| lhs_array.indexed_append(value, DEFAULT_ATTRIBUTES));
                return SlowPathControl::continue_at(pc + op::ArrayAppend::LENGTH);
            }
            if let Some(rhs_map) = rhs_map
                && map_iteration_is_unobservable(vm, current_realm(vm), iterator_method)
                && rhs_map.map_size() <= (u32::MAX - lhs_size) as usize
            {
                // NB: Creating the entry arrays can trigger garbage collection, which does not modify maps.
                let realm = current_realm(vm);
                rhs_map.for_each_entry(|key, value| {
                    let entry = Array::create_from(vm, realm, &[key, value]);
                    lhs_array.indexed_append(Value::from_object(entry), DEFAULT_ATTRIBUTES);
                });
                return SlowPathControl::continue_at(pc + op::ArrayAppend::LENGTH);
            }

            // OPTIMIZATION: Making a builtin array iterator cannot be observed, so take its steps without one.
            if makes_builtin_array_iterator(vm, realm, &source, iterator_method) {
                let mut index = 0.0;
                while let Some((element, next_index)) = asm_try!(vm, pc, fast_array_mode_step(vm, &source, index)) {
                    lhs_array.indexed_append(element, DEFAULT_ATTRIBUTES);
                    index = next_index.as_f64();
                }
                return SlowPathControl::continue_at(pc + op::ArrayAppend::LENGTH);
            }

            iterator_record = Some(asm_try!(
                vm,
                pc,
                get_iterator_from_method_impl(vm, rhs, iterator_method)
            ));
        }

        if let Some(iterator_record) = iterator_record {
            loop {
                let iterator_value = asm_try!(vm, pc, iterator_step_value(vm, &iterator_record));
                let Some(iterator_value) = iterator_value else {
                    break;
                };
                lhs_array.indexed_append(iterator_value, DEFAULT_ATTRIBUTES);
            }
            return SlowPathControl::continue_at(pc + op::ArrayAppend::LENGTH);
        }

        let result = get_iterator_values(vm, rhs, |iterator_value| {
            lhs_array.indexed_append(iterator_value, DEFAULT_ATTRIBUTES);
            None
        });
        if result.is_error() {
            return handle_asm_exception(vm, pc, result.value());
        }
    } else {
        lhs_array.indexed_append(rhs, DEFAULT_ATTRIBUTES);
    }

    SlowPathControl::continue_at(pc + op::ArrayAppend::LENGTH)
}

pub fn get_template_object(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetTemplateObject,
    values: &mut op::GetTemplateObjectValues,
) -> SlowPathControl {
    let executable = vm.current_executable();
    let cache = executable.template_object_cache(instruction.site);

    if let Some(cached_template_object) = cache.cached_template_object() {
        values.dst = Value::from_object(cached_template_object);
        return SlowPathControl::continue_at(pc + op::GetTemplateObject::LENGTH);
    }

    let strings = &executable.code().template_strings()[instruction.site as usize];
    let realm = current_realm(vm);
    let count = strings.len() as u64;
    let template_object = Array::create(vm, realm, count, None).must();
    let raw_object = Array::create(vm, realm, count, None).must();

    let enumerable = PropertyAttributes::new(Attribute::ENUMERABLE);
    let value_of = |string: StringTableIndex| {
        let string = &executable.string_table()[string.0 as usize];
        Value::from_string(PrimitiveString::create_interned(vm, string))
    };
    for (index, string) in strings.iter().enumerate() {
        let index = crate::u32_from_usize(index);
        template_object.indexed_put(index, string.cooked.map_or(Value::UNDEFINED, value_of), enumerable);
        raw_object.indexed_put(index, value_of(string.raw), enumerable);
    }

    raw_object.set_integrity_level(vm, IntegrityLevel::Frozen).must();
    template_object.define_direct_property(
        vm,
        &NAMES.raw,
        Value::from_object(raw_object),
        PropertyAttributes::default(),
    );
    template_object.set_integrity_level(vm, IntegrityLevel::Frozen).must();

    cache.set_cached_template_object(template_object);
    values.dst = Value::from_object(template_object);
    SlowPathControl::continue_at(pc + op::GetTemplateObject::LENGTH)
}

pub fn new_regexp(vm: &Vm, pc: u32, instruction: &op::NewRegExp, values: &mut op::NewRegExpValues) -> SlowPathControl {
    let realm = current_realm(vm);
    let executable = vm.current_executable();
    let regexp_object = RegExpObject::create_with_pattern_and_flags(
        vm,
        realm,
        Utf16String::from(executable.get_string(&instruction.source_index)),
        RegExpFlags::from_bits(instruction.flags),
    );
    regexp_object.set_realm(realm);
    regexp_object.set_legacy_features_enabled(true);
    // OPTIMIZATION: Every RegExp object of the literal has the same pattern and flags, so a new one does not have to look
    //               its compiled regex up by them.
    let regex = executable.regex_of_literal(pc, || vm.regex_cache().get(&regexp_object.regex_cache_key()));
    regexp_object.set_cached_regex(regex);
    values.dst = Value::from_object(regexp_object);
    SlowPathControl::continue_at(pc + op::NewRegExp::LENGTH)
}

pub fn new_reference_error(
    vm: &Vm,
    pc: u32,
    instruction: &op::NewReferenceError,
    values: &mut op::NewReferenceErrorValues,
) -> SlowPathControl {
    let realm = current_realm(vm);
    let executable = vm.current_executable();
    values.dst = Value::from_object(create_reference_error(
        vm,
        realm,
        executable.get_string(&instruction.error_string),
    ));
    SlowPathControl::continue_at(pc + op::NewReferenceError::LENGTH)
}

pub fn new_type_error(
    vm: &Vm,
    pc: u32,
    instruction: &op::NewTypeError,
    values: &mut op::NewTypeErrorValues,
) -> SlowPathControl {
    let realm = current_realm(vm);
    let executable = vm.current_executable();
    values.dst = Value::from_object(create_type_error(
        vm,
        realm,
        executable.get_string(&instruction.error_string),
    ));
    SlowPathControl::continue_at(pc + op::NewTypeError::LENGTH)
}

// NB: Where GetIterator can skip making an array or string iterator, the iterator register holds the
//     index of the next element as a number, and the next register holds the object or string. The done
//     register tells when the iteration is done. IteratorNextUnpack, IteratorStep and IteratorToArray step
//     the iterable directly. IteratorClose can materialize the iterator at the current index for a return
//     method. Other iterator records always hold an object in the iterator register.

/// The index of the next element in an iteration kept in registers.
fn iteration_index(iterator_object: Value) -> Option<f64> {
    iterator_object.is_number().then(|| iterator_object.as_f64())
}

/// The array of an iteration in fast array mode, or `None` if GetIterator must make an iterator for `iterable` whose
/// iterator method is `method`. The array iterator that the method would make has the builtin next method, and only
/// that method reads the array.
fn fast_array_mode_array(vm: &Vm, iterable: Value, method: Gc<FunctionObject>) -> Option<Gc<Object>> {
    if !iterable.is_object() {
        return None;
    }
    let array = iterable.as_object();
    makes_builtin_array_iterator(vm, current_realm(vm), &array, method).then_some(array)
}

/// The next step of an iteration in fast array mode at `index`, like %ArrayIteratorPrototype%.next ( ): the element
/// and the index after it, or `None` once the iteration is done.
#[inline(always)]
fn fast_array_mode_step(vm: &Vm, array: &Object, index: f64) -> ThrowCompletionOr<Option<(Value, Value)>> {
    let index = index as u64;
    if index >= iterated_array_like_length(vm, array)? {
        return Ok(None);
    }
    let element = iterated_array_like_element(vm, array, index)?;
    Ok(Some((element, Value::from_f64((index + 1) as f64))))
}

/// The next element at `index`, also advancing the iterator and done registers.
fn indexed_iterator_next(
    vm: &Vm,
    index: f64,
    iterator_object: &mut Value,
    iterator_next: Value,
    iterator_done: &mut Value,
) -> ThrowCompletionOr<Option<Value>> {
    debug_assert!(!iterator_done.as_bool());
    if iterator_next.is_string() {
        let Some((value, next)) = StringIterator::step_at(vm, iterator_next.as_string(), index as u32) else {
            *iterator_done = Value::TRUE;
            return Ok(None);
        };
        *iterator_object = Value::from_i32(next as i32);
        return Ok(Some(value));
    }
    match fast_array_mode_step(vm, &iterator_next.as_object(), index) {
        Ok(Some((element, next_index))) => {
            *iterator_object = next_index;
            Ok(Some(element))
        }
        step => {
            *iterator_done = Value::TRUE;
            step.map(|_| None)
        }
    }
}

pub fn get_iterator(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetIterator,
    values: &mut op::GetIteratorValues,
) -> SlowPathControl {
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    if instruction.mode == GetIteratorMode::Async as u8 {
        let iterator_record = asm_try!(
            vm,
            pc,
            get_iterator_impl_with_cache(vm, values.iterable, IteratorHint::Async, cache)
        );
        super::feedback::record_iterator_kind(
            vm,
            instruction.keyed_feedback,
            values.iterable,
            Some(iterator_record.iterator()),
        );
        values.dst_iterator_object = Value::from_object(iterator_record.iterator());
        values.dst_iterator_next = iterator_record.next_method();
        values.dst_iterator_done = Value::from_bool(iterator_record.done());
        return SlowPathControl::continue_at(pc + op::GetIterator::LENGTH);
    }

    // OPTIMIZATION: The same sites that allow an array iterator in registers can keep a string and a code
    //               unit index. Neither the iterator lookup nor reading its next method can run user code.
    let allow_index = instruction.mode == GetIteratorMode::SyncAllowFastArray as u8;
    if allow_index
        && values.iterable.is_string()
        && realm_watchpoints::strings_are_iterated_with_builtin_iterators(vm, current_realm(vm))
    {
        super::feedback::record_iterator_kind(vm, instruction.keyed_feedback, values.iterable, None);
        values.dst_iterator_object = Value::from_i32(0);
        values.dst_iterator_next = values.iterable;
        values.dst_iterator_done = Value::FALSE;
        return SlowPathControl::continue_at(pc + op::GetIterator::LENGTH);
    }

    let method = asm_try!(vm, pc, get_sync_iterator_method(vm, values.iterable, cache));
    // OPTIMIZATION: Calling %Array.prototype.values% and getting the next method of the array iterator it makes
    //               cannot be observed, so fast array mode skips both.
    if allow_index && let Some(array) = fast_array_mode_array(vm, values.iterable, method) {
        super::feedback::record_iterator_kind(vm, instruction.keyed_feedback, values.iterable, None);
        values.dst_iterator_object = Value::from_i32(0);
        values.dst_iterator_next = Value::from_object(array);
        values.dst_iterator_done = Value::FALSE;
        return SlowPathControl::continue_at(pc + op::GetIterator::LENGTH);
    }

    let iterator_record = asm_try!(vm, pc, get_iterator_from_method_impl(vm, values.iterable, method));
    super::feedback::record_iterator_kind(
        vm,
        instruction.keyed_feedback,
        values.iterable,
        Some(iterator_record.iterator()),
    );
    values.dst_iterator_object = Value::from_object(iterator_record.iterator());
    values.dst_iterator_next = iterator_record.next_method();
    values.dst_iterator_done = Value::from_bool(iterator_record.done());
    SlowPathControl::continue_at(pc + op::GetIterator::LENGTH)
}

pub fn iterator_close_slow_path(
    vm: &Vm,
    pc: u32,
    instruction: &op::IteratorClose,
    values: &mut op::IteratorCloseValues,
) -> SlowPathControl {
    // NB: The thrown value can be undefined.
    let completion = if instruction.exception.get().is_some() {
        Completion::new(CompletionType::Throw, values.exception)
    } else {
        Completion::normal(Value::UNDEFINED)
    };
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);

    let iterator_record = if let Some(index) = iteration_index(values.iterator_object) {
        // NB: Without a return method, closing an indexed iterator does nothing.
        let realm = current_realm(vm);
        if values.iterator_next.is_string() {
            if realm_watchpoints::string_iterator_return_watchpoint_set(vm, realm).is_some() {
                return SlowPathControl::continue_at(pc + op::IteratorClose::LENGTH);
            }
            let iterator = StringIterator::create(vm, realm, values.iterator_next.as_string());
            iterator.position.set(index as u32);
            IteratorRecordImpl::new(Some(iterator.upcast()), Value::UNDEFINED, false)
        } else {
            if realm_watchpoints::array_iterators_have_no_return(vm, realm) {
                return SlowPathControl::continue_at(pc + op::IteratorClose::LENGTH);
            }
            let iterator = ArrayIterator::create(vm, realm, values.iterator_next, PropertyKind::Value);
            iterator.index.set(index as u64);
            IteratorRecordImpl::new(Some(iterator.upcast()), Value::UNDEFINED, false)
        }
    } else {
        iterator_record_from_registers(values.iterator_object, values.iterator_next)
    };

    asm_try!(
        vm,
        pc,
        iterator_close_with_cache(vm, &iterator_record, completion, cache).into_throw_completion_or()
    );
    SlowPathControl::continue_at(pc + op::IteratorClose::LENGTH)
}

pub fn iterator_next_unpack(
    vm: &Vm,
    pc: u32,
    _instruction: &op::IteratorNextUnpack,
    values: &mut op::IteratorNextUnpackValues,
) -> SlowPathControl {
    if values.iterator_done.as_bool() {
        values.dst_value = Value::UNDEFINED;
        return SlowPathControl::continue_at(pc + op::IteratorNextUnpack::LENGTH);
    }

    if let Some(index) = iteration_index(values.iterator_object) {
        let element = indexed_iterator_next(
            vm,
            index,
            &mut values.iterator_object,
            values.iterator_next,
            &mut values.iterator_done,
        );
        let element = asm_try!(vm, pc, element);
        values.dst_value = element.unwrap_or(Value::UNDEFINED);
        return SlowPathControl::continue_at(pc + op::IteratorNextUnpack::LENGTH);
    }

    let iterator_record = iterator_record_from_registers(values.iterator_object, values.iterator_next);
    let iteration_result_or_error = iterator_step_value(vm, &iterator_record);
    if iterator_record.done() {
        values.iterator_done = Value::TRUE;
    }

    values.dst_value = asm_try!(vm, pc, iteration_result_or_error).unwrap_or(Value::UNDEFINED);

    SlowPathControl::continue_at(pc + op::IteratorNextUnpack::LENGTH)
}

pub fn iterator_step_slow_path(
    vm: &Vm,
    pc: u32,
    _instruction: &op::IteratorStep,
    values: &mut op::IteratorStepValues,
) -> SlowPathControl {
    // The generator skips elisions once the iterator is exhausted.
    debug_assert!(!values.iterator_done.as_bool());
    if let Some(index) = iteration_index(values.iterator_object) {
        let element = indexed_iterator_next(
            vm,
            index,
            &mut values.iterator_object,
            values.iterator_next,
            &mut values.iterator_done,
        );
        asm_try!(vm, pc, element);
        return SlowPathControl::continue_at(pc + op::IteratorStep::LENGTH);
    }

    let iterator_record = iterator_record_from_registers(values.iterator_object, values.iterator_next);
    let result = iterator_step(vm, &iterator_record);
    if iterator_record.done() {
        values.iterator_done = Value::TRUE;
    }
    asm_try!(vm, pc, result);
    SlowPathControl::continue_at(pc + op::IteratorStep::LENGTH)
}

pub fn iterator_to_array(vm: &Vm, pc: u32, values: &mut op::IteratorToArrayValues) -> SlowPathControl {
    let array = Array::create(vm, current_realm(vm), 0, None).must();
    let mut index: u64 = 0;

    // NB: The elements of a pattern before its rest element can run out the iterator, which then has nothing left.
    if values.iterator_done_property.as_bool() {
        values.dst = Value::from_object(array);
        return SlowPathControl::continue_at(pc + op::IteratorToArray::LENGTH);
    }

    if let Some(mut iterated_index) = iteration_index(values.iterator_object) {
        if values.iterator_next_method.is_string() {
            StringIterator::fill_array(
                vm,
                &array,
                values.iterator_next_method.as_string(),
                iterated_index as usize,
            );
            values.dst = Value::from_object(array);
            return SlowPathControl::continue_at(pc + op::IteratorToArray::LENGTH);
        }
        let iterated_array = values.iterator_next_method.as_object();
        // OPTIMIZATION: Reading packed elements cannot be observed, so copy them all at once.
        if iterated_array.is_simple_packed_array() {
            let length = iterated_array.indexed_array_like_size();
            let start = (iterated_index as u32).min(length);
            array.set_dense_slice(&iterated_array, start, length - start);
        } else {
            while let Some((element, next_index)) =
                asm_try!(vm, pc, fast_array_mode_step(vm, &iterated_array, iterated_index))
            {
                array
                    .create_data_property_or_throw(vm, &PropertyKey::from_number(index), element)
                    .must();
                index += 1;
                iterated_index = next_index.as_f64();
            }
        }
        values.dst = Value::from_object(array);
        return SlowPathControl::continue_at(pc + op::IteratorToArray::LENGTH);
    }

    let iterator_record = iterator_record_from_registers(values.iterator_object, values.iterator_next_method);

    loop {
        let Some(value) = asm_try!(vm, pc, iterator_step_value(vm, &iterator_record)) else {
            values.dst = Value::from_object(array);
            return SlowPathControl::continue_at(pc + op::IteratorToArray::LENGTH);
        };

        array
            .create_data_property_or_throw(vm, &PropertyKey::from_number(index), value)
            .must();
        index += 1;
    }
}

pub fn create_async_from_sync_iterator_slow_path(
    vm: &Vm,
    pc: u32,
    values: &mut op::CreateAsyncFromSyncIteratorValues,
) -> SlowPathControl {
    let iterator = values.iterator.as_object();
    let next_method = values.next_method;
    let done = values.done.as_bool();

    let iterator_record = IteratorRecord::create(vm, Some(iterator), next_method, done);
    let async_from_sync_iterator = create_async_from_sync_iterator(vm, iterator_record);

    let realm = current_realm(vm);
    let iterator_object = Object::create(vm, realm, None);
    iterator_object.define_direct_property(
        vm,
        &NAMES.iterator,
        Value::from_object(async_from_sync_iterator.iterator()),
        DEFAULT_ATTRIBUTES,
    );
    iterator_object.define_direct_property(
        vm,
        &NAMES.nextMethod,
        async_from_sync_iterator.next_method(),
        DEFAULT_ATTRIBUTES,
    );
    iterator_object.define_direct_property(
        vm,
        &NAMES.done,
        Value::from_bool(async_from_sync_iterator.done()),
        DEFAULT_ATTRIBUTES,
    );

    values.dst = Value::from_object(iterator_object);
    SlowPathControl::continue_at(pc + op::CreateAsyncFromSyncIterator::LENGTH)
}

pub fn new_disposable_resource_stack(
    vm: &Vm,
    pc: u32,
    values: &mut op::NewDisposableResourceStackValues,
) -> SlowPathControl {
    values.dst = DisposableResourceStack::to_value(DisposableResourceStack::create(vm));
    SlowPathControl::continue_at(pc + op::NewDisposableResourceStack::LENGTH)
}

pub fn add_disposable_resource(
    vm: &Vm,
    pc: u32,
    instruction: &op::AddDisposableResource,
    values: &mut op::AddDisposableResourceValues,
) -> SlowPathControl {
    let hint = if instruction.hint == DisposableResourceKind::AsyncDispose as u32 {
        InitializeBindingHint::AsyncDispose
    } else {
        InitializeBindingHint::SyncDispose
    };
    let stack = DisposableResourceStack::from_value(values.stack);
    asm_try!(vm, pc, stack.add_disposable_resource(vm, values.value, hint, None));
    SlowPathControl::continue_at(pc + op::AddDisposableResource::LENGTH)
}

/// The completion of a scope as the bytecode keeps it while it disposes of the resources of the scope: a throw
/// completion if its type is the throw type of a finally context, and a normal one otherwise. The resources are
/// disposed of the same way for every other type.
fn completion_of_scope(completion_type: Value, completion_value: Value) -> Completion {
    if completion_type.is_int32() && completion_type.as_i32() == FINALLY_THROW {
        Completion::new(CompletionType::Throw, completion_value)
    } else {
        Completion::normal(Value::UNDEFINED)
    }
}

pub fn dispose_resources(vm: &Vm, pc: u32, values: &mut op::DisposeResourcesValues) -> SlowPathControl {
    let stack = DisposableResourceStack::from_value(values.stack);
    let completion = completion_of_scope(values.completion_type, values.completion_value);
    let result = stack.dispose_resources(vm, completion);
    if result.is_error() {
        return handle_asm_exception(vm, pc, result.value());
    }
    SlowPathControl::continue_at(pc + op::DisposeResources::LENGTH)
}

pub fn async_dispose_resources_step(
    vm: &Vm,
    pc: u32,
    values: &mut op::AsyncDisposeResourcesStepValues,
) -> SlowPathControl {
    let stack = DisposableResourceStack::from_value(values.stack);
    let completion = completion_of_scope(values.completion_type, values.completion_value);
    let await_completion = if values.await_completion_type.is_int32()
        && values.await_completion_type.as_i32() == CompletionType::Throw as i32
    {
        Completion::new(CompletionType::Throw, values.await_completion_value)
    } else {
        Completion::normal(values.await_completion_value)
    };
    match asm_try!(
        vm,
        pc,
        stack.async_dispose_resources_step(vm, completion, await_completion)
    ) {
        AsyncDisposeResourcesStep::Await(value) => {
            values.done = Value::from_bool(false);
            values.awaited_value = value;
        }
        AsyncDisposeResourcesStep::Done => {
            values.done = Value::from_bool(true);
            values.awaited_value = Value::UNDEFINED;
        }
    }
    SlowPathControl::continue_at(pc + op::AsyncDisposeResourcesStep::LENGTH)
}

pub fn debugger(vm: &Vm, pc: u32) -> SlowPathControl {
    // NB: Don't pause twice if the debugger trampoline already paused before this instruction.
    if let Some(debugger) = vm.debugger()
        && !debugger.did_pause_before_current_instruction()
    {
        debugger.pause_execution(
            vm,
            vm.current_executable(),
            pc,
            PauseReason::DebuggerStatement,
            None,
            false,
        );
    }
    SlowPathControl::continue_at(pc + op::Debugger::LENGTH)
}

pub fn throw(vm: &Vm, pc: u32, values: &op::ThrowValues) -> SlowPathControl {
    // A throw statement throws its value anew, even one that was thrown before and never caught by a catch clause.
    vm.did_throw(values.src, pc);
    handle_asm_exception(vm, pc, values.src)
}

pub fn throw_if_tdz(vm: &Vm, pc: u32, values: &op::ThrowIfTDZValues) -> SlowPathControl {
    let value = values.src;
    if value.is_empty() {
        let executable = vm.current_executable();
        let instruction = instruction_at::<op::ThrowIfTDZ>(&executable, pc);
        // NB: A local in a slot too high for an operand is checked in a temporary, which has no name.
        let name: &dyn Utf16Display = match executable.variable_name_of(instruction.src.index()) {
            Some(name) => name,
            None => &value,
        };
        return throw_error(
            vm,
            pc,
            ErrorKind::ReferenceError,
            ErrorType::BindingNotInitialized,
            &[name],
        );
    }
    SlowPathControl::continue_at(pc + op::ThrowIfTDZ::LENGTH)
}

pub fn throw_if_not_object(vm: &Vm, pc: u32, values: &op::ThrowIfNotObjectValues) -> SlowPathControl {
    let src = values.src;
    if !src.is_object() {
        return throw_error(vm, pc, ErrorKind::TypeError, ErrorType::NotAnObject, &[&src]);
    }
    SlowPathControl::continue_at(pc + op::ThrowIfNotObject::LENGTH)
}

pub fn throw_if_nullish(vm: &Vm, pc: u32, values: &op::ThrowIfNullishValues) -> SlowPathControl {
    let value = values.src;
    if value.is_nullish() {
        return throw_error(vm, pc, ErrorKind::TypeError, ErrorType::NotObjectCoercible, &[&value]);
    }
    SlowPathControl::continue_at(pc + op::ThrowIfNullish::LENGTH)
}

pub fn throw_not_a_function(vm: &Vm, pc: u32, values: &op::ThrowNotAFunctionValues) -> SlowPathControl {
    throw_error(vm, pc, ErrorKind::TypeError, ErrorType::NotAFunction, &[&values.src])
}

pub fn throw_const_assignment(vm: &Vm, pc: u32) -> SlowPathControl {
    throw_error(vm, pc, ErrorKind::TypeError, ErrorType::InvalidAssignToConst, &[])
}

fn suspend(vm: &Vm, continuation: u32, kind: SuspendKind, value: Value) -> SlowPathControl {
    let context = vm.running_execution_context_ref();
    context.yield_continuation.set(continuation);
    context.suspend_kind.set(kind);
    let value = if value.is_empty() { Value::UNDEFINED } else { value };
    context.register(register::RETURN_VALUE).set(value);
    context.register(register::EXCEPTION).set(Value::EMPTY);
    if context.returns_promise_to_caller.get() {
        return return_promise_to_caller(vm, value);
    }
    SlowPathControl::EXIT
}

/// Ends the call of the async function in the running frame, an inline frame, whose code returned `value` or awaits
/// it for the first time: the interpreter continues in the frame's caller, unless that waits in native code.
#[inline(never)]
pub(crate) fn return_promise_to_caller(vm: &Vm, value: Value) -> SlowPathControl {
    let returns_to_native_caller = vm.running_execution_context_ref().returns_to_native_caller.get();
    vm.return_promise_from_running_frame(Ok(value));
    if returns_to_native_caller {
        return SlowPathControl::EXIT;
    }
    SlowPathControl::dispatch_at(vm.running_execution_context_ref().program_counter.get())
}

pub fn r#await(vm: &Vm, pc: u32, values: &op::AwaitValues) -> SlowPathControl {
    suspend(vm, pc + op::Await::LENGTH, SuspendKind::Await, values.argument)
}

pub fn r#yield(vm: &Vm, pc: u32, values: &op::YieldValues) -> SlowPathControl {
    suspend(vm, pc + op::Yield::LENGTH, SuspendKind::Yield, values.value)
}

pub fn yield_iterator_result(vm: &Vm, pc: u32, values: &op::YieldIteratorResultValues) -> SlowPathControl {
    suspend(
        vm,
        pc + op::YieldIteratorResult::LENGTH,
        SuspendKind::YieldIteratorResult,
        values.value,
    )
}
