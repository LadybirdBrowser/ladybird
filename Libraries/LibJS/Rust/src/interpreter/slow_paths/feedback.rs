/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Slow paths record feedback for the optimizing JIT the way the profiling interpreter's fast paths do, and only
//! while the interpreter collects feedback, for frames it runs of executables that left the plain tier. They record
//! nothing for frames that JIT code runs, other than those of the calls it inlined. The executable of a frame that the
//! interpreter runs may have JIT code, which the frame exited from: what the frame runs next is what the code that
//! replaces it is compiled for (see `tier_up::compile_replacement()`).

use crate::bytecode::executable::Executable;
use crate::bytecode::executable::PropertyLookupCache;
use crate::bytecode::feedback::{
    CallSite, ExecutableFeedback, KeyedSite, are_closures_of_one_function, call_feedback_flags, keyed_feedback_bits,
};
use crate::bytecode::instruction::OpCode;
use crate::bytecode::instruction_at;
use crate::bytecode::op;
use crate::embedding::host::host_object::host_class_of;
use crate::gc::class::GcCell;
use crate::interpreter::vm::Vm;
use crate::layout::cell::CellHeader;
use crate::layout::cell::Gc;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::feedback::CallFeedbackForwarding;
use crate::layout::object::{IndexedStorageKind, Object};
use crate::layout::shape::Shape;
use crate::layout::value::Value;
use crate::runtime::array_iterator::ArrayIterator;
use crate::runtime::byte_length::ByteLength;
use crate::runtime::map_iterator::MapIterator;
use crate::runtime::object::PropertyKind;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::set_iterator::SetIterator;
use crate::runtime::string_iterator::StringIterator;
use crate::runtime::typed_array::TypedArrayBase;

/// Calls `record` with the feedback of the running executable, if the interpreter collects it for the running frame.
#[inline(always)]
fn record_for_running_executable(vm: &Vm, record: impl FnOnce(&ExecutableFeedback)) {
    if !vm.jit.collects_feedback() {
        return;
    }
    if vm.running_execution_context_ref().runs_jit_code.get() {
        return;
    }
    if let Some(feedback) = vm.current_executable().feedback() {
        record(feedback);
    }
}

/// Stores `value` in the bucket of value feedback slot `slot` of the running executable.
pub fn record_value(vm: &Vm, slot: u16, value: Value) {
    record_for_running_executable(vm, |feedback| {
        feedback.record_value(usize::from(slot), value.0);
    });
}

/// Stores `value` in the value bucket of the site of property lookup cache `cache` of the running executable.
#[inline]
pub fn record_cache_value(vm: &Vm, cache: u16, value: Value) {
    record_for_running_executable(vm, |feedback| {
        feedback.record_cache_value(u32::from(cache), value.0);
    });
}

/// Like `record_cache_value()`, for a value that `lookup_cache` had for a primitive base, which it remembers too.
#[inline]
pub fn record_cache_value_of_primitive(vm: &Vm, cache: u16, value: Value, lookup_cache: &PropertyLookupCache) {
    record_for_running_executable(vm, |feedback| {
        feedback.record_cache_value(u32::from(cache), value.0);
        lookup_cache.note_primitive();
    });
}

/// Stores `value` in the value bucket of the call site with call feedback slot `slot` of the running executable.
#[inline]
pub fn record_call_value(vm: &Vm, slot: u16, value: Value) {
    record_for_running_executable(vm, |feedback| {
        feedback.call_site(slot).value_bucket.set((value.0 >> 48) as u16);
    });
}

/// Records a callee of the call site with call feedback slot `slot`, and `flags`.
pub fn record_call(vm: &Vm, slot: u16, callee: Value, mut flags: u8) {
    record_for_running_executable(vm, |feedback| {
        let call = feedback.call_site(slot);
        // NB: Calls of other values throw, and the interpreter relies on the target being an object.
        if callee.is_object() {
            let target = callee.as_cell();
            if call.target() != Some(target) {
                match call.target() {
                    None => {
                        call.set_target(callee.as_object());
                    }
                    Some(first) => {
                        flags |= call_feedback_flags::POLYMORPHIC;
                        if !are_closures_of_one_function(first, target) {
                            flags |= call_feedback_flags::OTHER_FUNCTIONS;
                        }
                    }
                }
                if !callee.as_object().is_ecmascript_function_object() {
                    flags |= call_feedback_flags::SAW_NATIVE;
                }
            }
        }
        call.flags.set(call.flags.get() | flags);
    });
}

/// ORs `bits` into keyed feedback slot `slot`.
#[inline]
pub fn record_keyed_bits(vm: &Vm, slot: u16, bits: u32) {
    record_for_running_executable(vm, |feedback| {
        let keyed = feedback.keyed_site(slot);
        keyed.bits.set(keyed.bits.get() | bits);
    });
}

/// Record the kind of iterator and whether it is the iterable itself in the keyed feedback for IteratorStep
/// and IteratorNextUnpack. In indexed mode the iterable determines the kind without an iterator object.
#[inline(always)]
pub fn record_iterator_kind(vm: &Vm, slot: u16, iterable: Value, iterator: Option<Gc<Object>>) {
    // OPTIMIZATION: Array destructuring gets an iterator for each array. Without feedback, it only tests that.
    if vm.jit.collects_feedback() {
        record_iterator_kind_of(vm, slot, iterable, iterator);
    }
}

#[inline(never)]
fn record_iterator_kind_of(vm: &Vm, slot: u16, iterable: Value, iterator: Option<Gc<Object>>) {
    record_for_running_executable(vm, |feedback| {
        let element_kind = |array: Value| {
            if !array.is_object() {
                return 0;
            }
            let object = array.as_object();
            if object.has_magical_length_property() {
                keyed_feedback_bits::MAGICAL_LENGTH
            } else if let Some(view) = object.downcast::<TypedArrayBase>() {
                keyed_feedback_bits::typed_array_bit(view.kind() as u8)
            } else {
                0
            }
        };
        let kind = match iterator {
            None if iterable.is_string() => keyed_feedback_bits::STRING_ITERATOR,
            None => keyed_feedback_bits::FAST_ARRAY_MODE | element_kind(iterable),
            Some(iterator) if let Some(array_iterator) = iterator.downcast::<ArrayIterator>() => {
                element_kind(array_iterator.array.get())
                    | keyed_feedback_bits::ARRAY_ITERATOR
                    | match array_iterator.iteration_kind.0 {
                        PropertyKind::Key => keyed_feedback_bits::ARRAY_KEYS,
                        PropertyKind::KeyAndValue => keyed_feedback_bits::ARRAY_ENTRIES,
                        PropertyKind::Value => 0,
                    }
            }
            Some(iterator) if iterator.downcast::<MapIterator>().is_some() => keyed_feedback_bits::MAP_ITERATOR,
            Some(iterator) if iterator.downcast::<SetIterator>().is_some() => keyed_feedback_bits::SET_ITERATOR,
            Some(iterator) if iterator.downcast::<StringIterator>().is_some() => keyed_feedback_bits::STRING_ITERATOR,
            Some(_) => keyed_feedback_bits::OTHER_ITERATOR,
        };
        let itself = match iterator {
            Some(iterator) if Value::from_object(iterator) == iterable => keyed_feedback_bits::ITERATED_ITERATOR,
            _ => 0,
        };
        let bits = kind | itself;
        let keyed = feedback.keyed_site(slot);
        keyed.bits.set(keyed.bits.get() | bits);
    });
}

/// Records the key and element kinds of a keyed access of `property` on `base`.
#[inline]
pub fn record_keyed(vm: &Vm, slot: u16, base: Value, property: Value) {
    record_for_running_executable(vm, |feedback| {
        record_keyed_access(vm, feedback.keyed_site(slot), base, property);
    });
}

/// Records the access and the result of a GetByValue, like record_keyed() and record_cache_value().
pub fn record_get_by_value(vm: &Vm, instruction: &op::GetByValue, values: &op::GetByValueValues) {
    record_for_running_executable(vm, |feedback| {
        feedback.record_cache_value(u32::from(instruction.cache), values.dst.0);
        let keyed = feedback.keyed_site(instruction.keyed_feedback);
        record_keyed_access(vm, keyed, values.base, values.property);
    });
}

/// Records the result of a GetByValue whose access record_keyed() recorded, like record_cache_value(). A site whose
/// keyed feedback saw host objects with an indexed getter and that read `undefined` at an int32 index, which their items
/// never are, read past their end, which reads the prototype chain like a read past the end of an array.
#[inline]
pub fn record_get_by_value_result(vm: &Vm, instruction: &op::GetByValue, property: Value, value: Value) {
    record_for_running_executable(vm, |feedback| {
        feedback.record_cache_value(u32::from(instruction.cache), value.0);
        if !value.is_undefined() || !property.is_int32() || property.as_i32() < 0 {
            return;
        }
        let keyed = feedback.keyed_site(instruction.keyed_feedback);
        let bits = keyed.bits.get();
        if bits & keyed_feedback_bits::DIRECT_INDEXED_GETTER != 0 {
            keyed.bits.set(bits | keyed_feedback_bits::OUT_OF_BOUNDS);
        }
    });
}

fn record_keyed_access(vm: &Vm, keyed: KeyedSite<'_>, base: Value, property: Value) {
    keyed.bits.set(keyed.bits.get() | keyed_bits(vm, keyed, base, property));
}

/// The keyed feedback bits of an access of `property` on `base`, noting a string or symbol key as the last key.
fn keyed_bits(vm: &Vm, keyed: KeyedSite<'_>, base: Value, property: Value) -> u32 {
    if property.is_int32() {
        let Ok(index) = u32::try_from(property.as_i32()) else {
            return keyed_feedback_bits::OTHER_KEY | keyed_feedback_bits::OTHER_ELEMENTS;
        };
        if !base.is_object() {
            return keyed_feedback_bits::OTHER_KEY | keyed_feedback_bits::OTHER_ELEMENTS;
        }
        let object = base.as_object();
        let mut bits = keyed_feedback_bits::INT32_INDEX;
        if let Some(typed_array) = object.downcast::<TypedArrayBase>() {
            bits |= keyed_feedback_bits::typed_array_bit(typed_array.kind() as u8);
            match typed_array.array_length() {
                ByteLength::Length(length) if (index as usize) < length => {}
                _ => bits |= keyed_feedback_bits::OUT_OF_BOUNDS,
            }
        } else if object.is_platform_object()
            && let Some(class) = host_class_of(&object)
            && let Some(getter) = vm.host_classes().borrow().direct_indexed_getter()
            && getter.classes.contains(&(core::ptr::from_ref(class) as u64))
        {
            // These objects get indexed properties from their embedder, outside ordinary indexed storage.
            bits |= keyed_feedback_bits::DIRECT_INDEXED_GETTER;
        } else {
            bits |= match object.indexed_storage_kind() {
                // An empty array can take the packed path for its first element. Writing
                // a higher index would leave a hole and cannot use the append path.
                IndexedStorageKind::None if index == 0 && object.has_magical_length_property() => {
                    keyed_feedback_bits::PACKED
                }
                IndexedStorageKind::Packed => keyed_feedback_bits::PACKED,
                IndexedStorageKind::Shared => keyed_feedback_bits::PACKED | keyed_feedback_bits::SHARED_ELEMENTS,
                IndexedStorageKind::Holey => keyed_feedback_bits::HOLEY,
                _ => return bits | keyed_feedback_bits::OTHER_ELEMENTS | keyed_feedback_bits::OUT_OF_BOUNDS,
            };
            // NB: Stores that fill holes or grow the storage, and loads of holes, are out of bounds.
            if !object.indexed_has(index) {
                bits |= keyed_feedback_bits::OUT_OF_BOUNDS;
            }
        }
        return bits;
    }

    let mut bits = keyed_feedback_bits::OTHER_ELEMENTS;
    if property.is_string() || property.is_symbol() {
        bits |= if property.is_string() {
            keyed_feedback_bits::STRING_KEY
        } else {
            keyed_feedback_bits::SYMBOL_KEY
        };
        let key = property.as_cell();
        if keyed.last_key() != Some(key) {
            if keyed.last_key().is_some() {
                bits |= keyed_feedback_bits::MULTIPLE_KEYS;
            }
            keyed.set_last_key(key);
        }
    } else {
        bits |= keyed_feedback_bits::OTHER_KEY;
    }
    bits
}

/// Records in the call feedback of the Call instruction at `pc` of `frame`, whose first callee is `callee`, that the
/// callee forwarded the call to `target`, while the interpreter collects feedback.
pub fn record_forwarded_call(
    vm: &Vm,
    frame: &ExecutionContext,
    pc: u32,
    callee: Gc<CellHeader>,
    target: Gc<CellHeader>,
    forwarding: CallFeedbackForwarding,
    argument_count: usize,
) {
    with_call_site(vm, frame, pc, callee, |call| {
        call.record_forwarded_call(target, forwarding, argument_count);
    });
}

fn with_call_site(
    vm: &Vm,
    frame: &ExecutionContext,
    pc: u32,
    callee: Gc<CellHeader>,
    record: impl FnOnce(CallSite<'_>),
) {
    if !vm.jit.collects_feedback() {
        return;
    }
    let Some(executable) = frame.executable.get() else {
        return;
    };
    let executable = Executable::from_head(executable);
    let Some(feedback) = executable.feedback() else {
        return;
    };
    let bytecode = executable.bytecode();
    if pc as usize >= bytecode.len() || bytecode[pc as usize] != OpCode::Call as u8 {
        return;
    }
    let call = instruction_at::<op::Call>(&executable, pc);
    let call_feedback = feedback.call_site(call.call_feedback);
    if call_feedback.target() != Some(callee) {
        return;
    }
    record(call_feedback);
}

/// record_forwarded_call() for the call that the running frame, the frame the interpreter's call fast path built for a
/// raw native function, runs for its caller.
pub fn record_forwarded_call_from_native(
    vm: &Vm,
    target: Gc<CellHeader>,
    forwarding: CallFeedbackForwarding,
    argument_count: usize,
) {
    with_native_call_site(vm, |call| {
        call.record_forwarded_call(target, forwarding, argument_count);
    });
}

/// Record a shape determined by an argument, e.g. the empty shape
/// obtained for Object.create's prototype argument.
pub fn record_argument_shape(vm: &Vm, shape: Gc<Shape>) {
    with_native_call_site(vm, |call| {
        if call.flags.get() & call_feedback_flags::NO_SINGLE_ARGUMENT_SHAPE == 0 {
            call.record_argument_shape(Some(shape));
        }
    });
}

/// Only constant string names on plain objects can use this feedback.
/// In particular, keep the proxy slow path free of feedback lookups.
#[inline]
pub fn record_property_test_argument(vm: &Vm, object: Gc<Object>, key: &PropertyKey) {
    if key.is_string() && core::ptr::eq(object.class(), Object::CLASS) && !object.shape().is_dictionary() {
        record_argument_shape(vm, object.shape());
    }
}

/// Record the shape when a builtin enumerates own properties of a plain
/// object without indices. JIT code checks both facts at the call site.
pub fn record_own_keys_argument(vm: &Vm, argument: Value) {
    with_native_call_site(vm, |call| {
        use call_feedback_flags::{NO_SINGLE_ARGUMENT_SHAPE, NON_DEFAULT_ARGUMENT_PROPERTIES};

        let flags = call.flags.get();
        let both = NO_SINGLE_ARGUMENT_SHAPE | NON_DEFAULT_ARGUMENT_PROPERTIES;
        if flags & both == both {
            return;
        }
        let Some(object) = argument.is_object().then(|| argument.as_object()).filter(|object| {
            core::ptr::eq(object.class(), Object::CLASS)
                && object.indexed_array_like_size() == 0
                && !object.has_unimplemented_properties()
                && !object.has_static_placeholders()
        }) else {
            call.flags.set(flags | both);
            return;
        };
        let shape = object.shape();
        if !shape.has_default_string_properties_in_order() {
            call.flags.set(flags | NON_DEFAULT_ARGUMENT_PROPERTIES);
        }
        if flags & NO_SINGLE_ARGUMENT_SHAPE == 0 {
            call.record_argument_shape((!shape.is_dictionary()).then_some(shape));
        }
    });
}

fn with_native_call_site(vm: &Vm, record: impl FnOnce(CallSite<'_>)) {
    if !vm.jit.collects_feedback() {
        return;
    }
    let native_frame = vm.running_execution_context_ref();
    // NB: The interpreter's call fast path runs raw native functions in a frame without an executable, linked to the
    //     caller at its Call.
    let caller = native_frame.caller_frame.get();
    if native_frame.executable.get().is_some() || caller.is_null() {
        return;
    }
    let Some(function) = native_frame.function.get() else {
        return;
    };
    // SAFETY: A frame's caller outlives it.
    let caller = unsafe { &*caller };
    let function = function.upcast::<CellHeader>();
    with_call_site(vm, caller, caller.program_counter.get(), function, record);
}
