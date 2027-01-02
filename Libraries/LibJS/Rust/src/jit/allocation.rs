/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How JIT code allocates cells itself (the allocation contract of `libjs_jit::snapshot::ObjectAllocationInfo` and
//! its siblings), and the runtime functions it calls when it cannot: plain objects in their size classes, arrays with
//! packed elements in ValueStorage cells, ropes, substrings and the function objects of closures.
//!
//! JIT code takes local free cells inline the same way the heap itself allocates. The contract's
//! `allocator` is the address returned by gc_heap_allocator_local_free_list().

use core::ptr::NonNull;

use libgc_api::layout::CELL_IDENTITY_HASH_STATE_OFFSET;
use libjs_jit::snapshot::{
    ArrayAllocationInfo, CellId, CellSlot, CellSlotHolds, ClosureTemplateSnapshot, EnvironmentTemplateSnapshot,
    FunctionAllocationInfo, FunctionEnvironmentFields, LexicalEnvironmentTemplateSnapshot, List, ObjectAllocationInfo,
    ObjectSizeClass, RopeAllocationInfo, SampleSlot, SnapshotWriter, StorageSizeClass, SubstringAllocationInfo,
};
use libjs_runtime_macros::{jit_abi, jit_function_address};

use super::offset;
use crate::bytecode::executable::Executable;
use crate::gc::class::{Extends, GcCell};
use crate::gc::defer_gc::{DeferGc, Deferred};
use crate::gc::visitor::{SlotKind, record_cell_slots};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::environment::{DeclarativeEnvironment, Environment, PrivateEnvironment};
use crate::layout::function_object::{CallEnvironmentTemplate, EcmascriptFunctionObject, FUNCTION_ENVIRONMENT_WORDS};
use crate::layout::member::NullableMember;
use crate::layout::object::Object;
use crate::layout::primitive_string::PrimitiveString;
use crate::layout::realm::Realm;
use crate::layout::shape::Shape;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::MAX_JS_STRING_LENGTH;
use crate::runtime::array::Array;
use crate::runtime::completion::Must;
use crate::runtime::declarative_environment::{DECLARATIVE_ENVIRONMENT_CELL_SIZES, inline_binding_size_class};
use crate::runtime::environment::ThisBindingStatus;
use crate::runtime::function_environment::{
    FUNCTION_ENVIRONMENT_CELL_SIZES, FUNCTION_ENVIRONMENT_FUNCTION_OBJECT_OFFSET,
    FUNCTION_ENVIRONMENT_THIS_VALUE_OFFSET, FunctionEnvironment,
};
use crate::runtime::object::{
    EMPTY_PLAIN_OBJECT_INLINE_CAPACITY, PLAIN_OBJECT_INLINE_CAPACITIES, plain_object_size_classes,
};
use crate::runtime::primitive_string::{
    INLINE_STRING_CAPACITY, ROPE_STRING_LHS_OFFSET, ROPE_STRING_MIN_LENGTH, ROPE_STRING_RHS_OFFSET, RopeString,
    SUBSTRING_SOURCE_OFFSET, Substring,
};
use crate::runtime::shared_function_instance_data::{ClosureCount, FunctionKind, SharedFunctionInstanceData};
use crate::runtime::value_storage::{self, SIZE_CLASS_CAPACITIES, VALUES_OFFSET};

fn size(size: usize) -> u32 {
    u32::try_from(size).expect("cells are smaller than 4 GiB")
}

fn address(local_free_list: Option<NonNull<core::ffi::c_void>>) -> u64 {
    local_free_list.map_or(0, |list| list.as_ptr() as u64)
}

/// Gives `word` the bytes of `cell` (of `size` bytes) as u64 words, first to last.
fn for_each_cell_word<T>(cell: Gc<T>, size: usize, mut word: impl FnMut(u64)) {
    for start in (0..size).step_by(8) {
        let mut bytes = [0u8; 8];
        let len = (size - start).min(8);
        // SAFETY: The cell is live and has `size` bytes, of which these `len` are some, and `bytes` has room for 8.
        unsafe { core::ptr::copy_nonoverlapping(cell.as_ptr().cast::<u8>().add(start), bytes.as_mut_ptr(), len) };
        // NB: A copy is a new cell, which has not been hashed, whatever the identity hash state of the sample is.
        if (start..start + len).contains(&CELL_IDENTITY_HASH_STATE_OFFSET) {
            bytes[CELL_IDENTITY_HASH_STATE_OFFSET - start] = 0;
        }
        word(u64::from_ne_bytes(bytes));
    }
}

/// The bytes of a cell, as words, and the slots in them that hold cells, which JIT code copies to make cells like it.
#[derive(Clone, Copy, Default)]
pub struct CellImage {
    pub words: List<u64>,
    pub slots: List<CellSlot>,
}

/// The image of the first `size` bytes of `cell`, if tracing the cell tells where all the cells in them are (see
/// record_cell_slots()). Only then may JIT code copy the bytes, since it must know which of them are cells.
fn cell_image<T>(snapshot: &mut SnapshotWriter, cell: Gc<T>, size: usize) -> Option<CellImage> {
    let recorded = record_cell_slots(cell, size);
    if !recorded.complete {
        return None;
    }
    let words = snapshot.begin();
    for_each_cell_word(cell, size, |word| snapshot.push(word));
    let words = snapshot.end(words);
    let slots = snapshot.begin();
    for (offset, kind) in recorded.slots {
        snapshot.push(CellSlot {
            offset,
            holds: match kind {
                SlotKind::Value => CellSlotHolds::Value,
                SlotKind::Cell => CellSlotHolds::Cell,
                SlotKind::CompressedCell => CellSlotHolds::CompressedCell,
                SlotKind::SelfPointer => CellSlotHolds::SelfPointer,
            },
        });
    }
    Some(CellImage {
        words,
        slots: snapshot.end(slots),
    })
}

/// Clears the `size` bytes at `offset` of `words`, which may share their word with other fields.
fn clear_bytes(words: &mut [u64], offset: usize, size: usize) {
    for byte in offset..offset + size {
        words[byte / 8] &= !(0xff << (8 * (byte % 8)));
    }
}

/// What JIT code needs to allocate cells itself, for code of `realm`. The templates come from cells allocated here,
/// so this may collect garbage.
pub struct AllocationInfos<'d> {
    pub object: ObjectAllocationInfo,
    pub array: ArrayAllocationInfo,
    pub rope: RopeAllocationInfo,
    pub substring: SubstringAllocationInfo,
    pub function: FunctionAllocationInfo,
    /// The cells the templates refer to that code embeds (the shape of new arrays).
    pub cells: Deferred<'d, Vec<Gc<CellHeader>>>,
}

pub fn allocation_infos<'d>(
    vm: &Vm,
    realm: Gc<Realm>,
    defer_gc: &'d DeferGc<'_>,
    snapshot: &mut SnapshotWriter,
) -> AllocationInfos<'d> {
    let heap = vm.heap();
    let inline = heap.inline_allocation_info();
    let heap_address = heap.raw() as u64;
    let heap_offset = |field: NonNull<usize>| {
        u32::try_from(field.as_ptr() as u64 - heap_address).expect("the counters are fields of the heap")
    };

    let object_template = Object::create(vm, realm, Some(realm.object_prototype()));
    // NB: Without an image, the template is empty, and code allocates objects through the runtime.
    let object_image = cell_image(snapshot, object_template, size_of::<Object>()).unwrap_or_default();
    let mut object = ObjectAllocationInfo {
        empty_object_inline_capacity: u32::from(EMPTY_PLAIN_OBJECT_INLINE_CAPACITY),
        heap: heap_address,
        heap_allocated_bytes_offset: heap_offset(inline.allocated_bytes_since_last_gc),
        heap_threshold_offset: heap_offset(inline.gc_bytes_threshold),
        local_cursor_offset: offset(inline.local_cursor_offset),
        local_end_offset: offset(inline.local_end_offset),
        local_stride_offset: offset(inline.local_stride_offset),
        template: object_image.words,
        template_slots: object_image.slots,
        shape_offset: offset(core::mem::offset_of!(Object, shape)),
        named_properties_offset: offset(core::mem::offset_of!(Object, named_properties)),
        inline_storage_offset: offset(core::mem::offset_of!(Object, inline_named_storage)),
        plain_inline_storage_offset: offset(core::mem::offset_of!(Object, indexed_elements)),
        inline_capacity_offset: offset(core::mem::offset_of!(Object, inline_named_capacity)),
        slow_path: jit_function_address!(libjs_jit_allocate_object),
        ..ObjectAllocationInfo::default()
    };
    // NB: Free lists are only popped inline where the heap gives their addresses (not in AddressSanitizer builds).
    if heap.local_free_list_of(Object::CLASS).is_some() {
        let size_classes = snapshot.begin();
        for (size_class, inline_capacity) in plain_object_size_classes(heap)
            .iter()
            .zip(&PLAIN_OBJECT_INLINE_CAPACITIES)
        {
            snapshot.push(ObjectSizeClass {
                allocator: address(size_class.local_free_list()),
                cell_size: size_class.cell_size(),
                inline_capacity: u32::from(*inline_capacity),
            });
        }
        object.size_classes = snapshot.end(size_classes);
    }

    let array_template = Array::create(vm, realm, 0, None).must();
    let array_shape = array_template.shape();
    let array_image = cell_image(snapshot, array_template, size_of::<Array>()).unwrap_or_default();
    // NB: Storage is only allocated inline where the heap gives the addresses of all the free lists it comes from.
    let storage_size_classes = snapshot.begin();
    let mut has_all_free_lists = true;
    for (size_class, capacity) in value_storage::size_classes(heap).iter().zip(SIZE_CLASS_CAPACITIES) {
        let allocator = address(size_class.local_free_list());
        has_all_free_lists &= allocator != 0;
        snapshot.push(StorageSizeClass {
            allocator,
            cell_size: size_class.cell_size(),
            capacity,
        });
    }
    if !has_all_free_lists {
        snapshot.drop_rows(&storage_size_classes);
    }
    let storage_size_classes = snapshot.end(storage_size_classes);
    let array = ArrayAllocationInfo {
        allocator: address(heap.local_free_list_of(Array::CLASS)),
        cell_size: size(size_of::<Array>()),
        template: array_image.words,
        template_slots: array_image.slots,
        shape: CellId::from_address(array_shape.as_ptr() as u64),
        storage_size_classes,
        storage_template: snapshot.add(&value_storage::cell_header_template()[..]),
        storage_values_offset: offset(VALUES_OFFSET),
        storage_capacity_offset: offset(value_storage::CAPACITY_OFFSET),
        slow_path: jit_function_address!(libjs_jit_allocate_array),
    };

    let part = vm.single_latin1_character_string(b' ');
    let rope = heap.allocate(|_| RopeString::new(part, part));
    let rope_image =
        string_image(snapshot, rope, &[ROPE_STRING_LHS_OFFSET, ROPE_STRING_RHS_OFFSET]).unwrap_or_default();
    let rope = RopeAllocationInfo {
        allocator: address(heap.local_free_list_of(RopeString::CLASS)),
        cell_size: size(size_of::<RopeString>()),
        template: rope_image.words,
        template_slots: rope_image.slots,
        lhs_offset: offset(ROPE_STRING_LHS_OFFSET),
        rhs_offset: offset(ROPE_STRING_RHS_OFFSET),
        length_offset: offset(core::mem::offset_of!(PrimitiveString, length_in_utf16_code_units)),
        min_length: ROPE_STRING_MIN_LENGTH,
        max_length: MAX_JS_STRING_LENGTH,
        slow_path: jit_function_address!(libjs_jit_concatenate_strings),
    };

    let substring = heap.allocate(|_| Substring::new(part, 0, 1));
    let substring_image = string_image(snapshot, substring, &[SUBSTRING_SOURCE_OFFSET]).unwrap_or_default();
    let substring = SubstringAllocationInfo {
        allocator: address(heap.local_free_list_of(Substring::CLASS)),
        cell_size: size(size_of::<Substring>()),
        template: substring_image.words,
        template_slots: substring_image.slots,
        inline_capacity: size(INLINE_STRING_CAPACITY),
    };

    let function = FunctionAllocationInfo {
        allocator: address(heap.local_free_list_of(EcmascriptFunctionObject::CLASS)),
        cell_size: size(size_of::<EcmascriptFunctionObject>()),
        slow_path: jit_function_address!(libjs_jit_clone_function),
    };

    AllocationInfos {
        object,
        array,
        rope,
        substring,
        function,
        cells: defer_gc.cover(vec![header_of(array_shape)]),
    }
}

fn header_of<T: Extends<CellHeader>>(cell: Gc<T>) -> Gc<CellHeader> {
    cell.upcast()
}

/// The image of a deferred string with its child pointers cleared.
fn string_image<T>(snapshot: &mut SnapshotWriter, string: Gc<T>, children: &[usize]) -> Option<CellImage> {
    let image = cell_image(snapshot, string, size_of::<T>())?;
    // NB: A snapshot that had no room for the words does not have all of them (see `Snapshot::is_complete()`).
    if snapshot.is_complete() {
        for &offset in children {
            clear_bytes(&mut snapshot[image.words], offset, 4);
        }
    }
    Some(image)
}

/// The size class of the environments of calls with room for `binding_count` binding values in their cells, as
/// `FunctionEnvironmentFreeLists` numbers them: 0 for none, and the inline binding size class plus one otherwise, past
/// DECLARATIVE_CALL_ENVIRONMENT_SIZE_CLASSES for declarative environments.
fn function_environment_size_class(has_function_fields: bool, binding_count: usize) -> Option<usize> {
    let size_class = match inline_binding_size_class(binding_count) {
        Some(size_class) => size_class + 1,
        None if binding_count == 0 => 0,
        None => return None,
    };
    Some(
        size_class
            + if has_function_fields {
                0
            } else {
                DECLARATIVE_CALL_ENVIRONMENT_SIZE_CLASSES
            },
    )
}

/// The local free list function environments of a size class (see `function_environment_size_class()`) come from,
/// and the size of their cells, if the heap gives the address of the list.
fn function_environment_size_class_allocator(vm: &Vm, size_class: usize) -> Option<(NonNull<core::ffi::c_void>, u32)> {
    let heap = vm.heap();
    if size_class >= DECLARATIVE_CALL_ENVIRONMENT_SIZE_CLASSES {
        let size_class = size_class - DECLARATIVE_CALL_ENVIRONMENT_SIZE_CLASSES;
        if size_class == 0 {
            return Some((
                heap.local_free_list_of(DeclarativeEnvironment::CLASS)?,
                size(size_of::<DeclarativeEnvironment>()),
            ));
        }
        let size_class =
            heap.size_classes::<DeclarativeEnvironment>(&DECLARATIVE_ENVIRONMENT_CELL_SIZES)[size_class - 1];
        return Some((size_class.local_free_list()?, size_class.cell_size()));
    }
    if size_class == 0 {
        return Some((
            heap.local_free_list_of(FunctionEnvironment::CLASS)?,
            size(size_of::<FunctionEnvironment>()),
        ));
    }
    let size_class = heap.size_classes::<FunctionEnvironment>(&FUNCTION_ENVIRONMENT_CELL_SIZES)[size_class - 1];
    Some((size_class.local_free_list()?, size_class.cell_size()))
}

/// The local free list function environments with room for `binding_count` binding values in their cells come from,
/// and the size of their cells, if they have room for that many and the heap gives the address of the list.
fn function_environment_allocator(
    vm: &Vm,
    has_function_fields: bool,
    binding_count: usize,
) -> Option<(NonNull<core::ffi::c_void>, u32)> {
    function_environment_size_class_allocator(vm, function_environment_size_class(has_function_fields, binding_count)?)
}

/// The number of entries of `FunctionEnvironmentFreeLists`, a power of two above the number of size classes.
pub const FUNCTION_ENVIRONMENT_FREE_LIST_COUNT: usize = 32;

/// Where the size classes of declarative environments start in `FunctionEnvironmentFreeLists`.
const DECLARATIVE_CALL_ENVIRONMENT_SIZE_CLASSES: usize = FUNCTION_ENVIRONMENT_FREE_LIST_COUNT / 2;
const _: () = assert!(FUNCTION_ENVIRONMENT_CELL_SIZES.len() < DECLARATIVE_CALL_ENVIRONMENT_SIZE_CLASSES);
const _: () = assert!(DECLARATIVE_ENVIRONMENT_CELL_SIZES.len() < DECLARATIVE_CALL_ENVIRONMENT_SIZE_CLASSES);

/// A list that is always empty, for the size classes whose free lists JIT code does not pop. It is never written: JIT
/// code only pops lists that are not empty.
static EMPTY_FREE_LIST: u64 = 0;

/// The addresses of the local free lists of the function environment size classes (see
/// `function_environment_size_class()`), which call stubs pop the environments of calls from, by the size class of
/// the callee's `CallEnvironmentTemplate` masked into the table. Size classes without an address and the entries past
/// the size classes have a list that is always empty, which sends the stub to the runtime.
pub struct FunctionEnvironmentFreeLists(Box<[core::cell::Cell<u64>; FUNCTION_ENVIRONMENT_FREE_LIST_COUNT]>);

impl Default for FunctionEnvironmentFreeLists {
    fn default() -> Self {
        let empty = core::ptr::from_ref(&EMPTY_FREE_LIST) as u64;
        Self(Box::new(core::array::from_fn(|_| core::cell::Cell::new(empty))))
    }
}

impl FunctionEnvironmentFreeLists {
    /// The address of the table, after filling it in from the VM's heap.
    pub fn address(&self, vm: &Vm) -> u64 {
        let size_classes = (0..=FUNCTION_ENVIRONMENT_CELL_SIZES.len()).chain(
            DECLARATIVE_CALL_ENVIRONMENT_SIZE_CLASSES
                ..=DECLARATIVE_CALL_ENVIRONMENT_SIZE_CLASSES + DECLARATIVE_ENVIRONMENT_CELL_SIZES.len(),
        );
        for size_class in size_classes {
            if let Some((allocator, _)) = function_environment_size_class_allocator(vm, size_class) {
                self.0[size_class].set(allocator.as_ptr() as u64);
            }
        }
        self.0.as_ptr() as u64
    }
}

/// Gives the calls of `function` the template of their function environments (see `CallEnvironmentTemplate`) that
/// call stubs allocate them with, made from `environment`, which the runtime just made and bound `this` in for a call
/// of it, if they have none yet and JIT code can allocate them itself.
pub fn make_call_environment_template(vm: &Vm, function: Gc<EcmascriptFunctionObject>, environment: Gc<Environment>) {
    let shared_data = function.shared_data();
    if !shared_data.call_environment_template.is_null() {
        return;
    }
    let Some(environment) = environment.downcast::<DeclarativeEnvironment>() else {
        return;
    };
    let has_function_fields = environment.downcast::<FunctionEnvironment>().is_some();
    let binding_count = shared_data.function_environment_bindings_count();
    let Some(size_class) = function_environment_size_class(has_function_fields, binding_count) else {
        return;
    };
    let Some((_, cell_size)) = function_environment_size_class_allocator(vm, size_class) else {
        return;
    };
    let has_inline_binding_values = binding_count != 0;
    if !environment.rare_data.is_null()
        || environment.binding_values_are_inline() != has_inline_binding_values
        || environment.binding_count.get() as usize != binding_count
        || (has_inline_binding_values && environment.shape.get().is_none())
    {
        return;
    }
    let cell_bytes = if has_function_fields {
        size_of::<FunctionEnvironment>()
    } else {
        size_of::<DeclarativeEnvironment>()
    };
    // A one past the last slot tells the shared call stub when to stop.
    let initial_values =
        (1u32 << binding_count) | environment.shape.get().map_or(0, |shape| shape.inline_undefined_mask);
    let mut template = CallEnvironmentTemplate {
        initial_values,
        header: CellHeader::for_class(CallEnvironmentTemplate::CLASS),
        size_class: size_class as u64,
        cell_size: u64::from(cell_size),
        binding_values_offset: if has_inline_binding_values {
            offset(cell_bytes)
        } else {
            0
        },
        binds_this: u64::from(function.uses_this()),
        has_function_fields: u64::from(has_function_fields),
        words: [0; FUNCTION_ENVIRONMENT_WORDS],
    };
    let mut word_count = 0;
    for_each_cell_word(environment, cell_bytes, |word| {
        template.words[word_count] = word;
        word_count += 1;
    });
    for (offset, size) in [
        (core::mem::offset_of!(DeclarativeEnvironment, binding_values), 8),
        (
            core::mem::offset_of!(Environment, outer),
            size_of::<NullableMember<Environment>>(),
        ),
    ] {
        clear_bytes(&mut template.words, offset, size);
    }
    if has_function_fields {
        clear_bytes(&mut template.words, FUNCTION_ENVIRONMENT_FUNCTION_OBJECT_OFFSET, 4);
        clear_bytes(&mut template.words, FUNCTION_ENVIRONMENT_THIS_VALUE_OFFSET, 8);
    }
    shared_data
        .call_environment_template
        .set(Some(vm.heap().allocate(|_| template)));
}

/// The template of the function environments that calls of `function` get (see `EnvironmentTemplateSnapshot`), if the
/// function needs one and JIT code can allocate it itself: when the environment has its final shape from the start and
/// room for its binding values in its cell, and the heap gives the address of the local free list it comes from. This
/// allocates a sample, so it may collect garbage. The template refers to the function, its shape and its outer
/// environment, which `cell` gets.
pub fn function_environment_template(
    vm: &Vm,
    function: Gc<EcmascriptFunctionObject>,
    snapshot: &mut SnapshotWriter,
    mut cell: impl FnMut(Gc<CellHeader>) -> CellId,
) -> Option<EnvironmentTemplateSnapshot> {
    if !function.function_environment_needed() {
        return None;
    }
    let shared_data = function.shared_data();
    let binding_count = shared_data.function_environment_bindings_count();
    let has_function_fields = shared_data.function_environment_has_this_binding();
    let (allocator, cell_size) = function_environment_allocator(vm, has_function_fields, binding_count)?;
    let sample = function
        .inline_call_environment(vm, None)?
        .downcast::<DeclarativeEnvironment>()?;
    // NB: Calls that bind `this` store it in the environment, as resolve_and_bind_this() does.
    let binds_this = has_function_fields && function.uses_this();
    if binds_this {
        sample
            .downcast::<FunctionEnvironment>()?
            .bind_this_value(vm, Value::UNDEFINED)
            .must();
    }
    if !sample.rare_data.is_null() || sample.binding_values_are_inline() != (binding_count != 0) {
        return None;
    }
    let shape = sample.shape.get();
    if shape.is_none() && binding_count != 0 {
        return None;
    }
    let header_size = if has_function_fields {
        size_of::<FunctionEnvironment>()
    } else {
        size_of::<DeclarativeEnvironment>()
    };
    let image = cell_image(snapshot, sample, header_size + binding_count * size_of::<Value>())?;
    let cells = snapshot.begin();
    if let Some(shape) = shape {
        snapshot.push(cell(header_of(shape)));
    }
    if let Some(outer) = sample.outer.get() {
        snapshot.push(cell(header_of(outer)));
    }
    snapshot.push(cell(header_of(function)));
    let cells = snapshot.end(cells);
    Some(EnvironmentTemplateSnapshot {
        allocator: allocator.as_ptr() as u64,
        cell_size,
        words: image.words,
        slots: image.slots,
        inline_values_offset: if binding_count != 0 { offset(header_size) } else { 0 },
        binding_values_offset: offset(core::mem::offset_of!(DeclarativeEnvironment, binding_values)),
        binds_this,
        this_value_offset: offset(FUNCTION_ENVIRONMENT_THIS_VALUE_OFFSET),
        cells,
    })
}

/// Allocation templates for the lexical and variable environments of `executable` that fit in a cell,
/// indexed by layout. This allocates samples, so it may collect garbage. The templates refer to their
/// shapes, which `cell` gets.
pub fn lexical_environment_templates(
    vm: &Vm,
    executable: Gc<Executable>,
    realm: Gc<Realm>,
    snapshot: &mut SnapshotWriter,
    mut cell: impl FnMut(Gc<CellHeader>) -> CellId,
) -> List<Option<LexicalEnvironmentTemplateSnapshot>> {
    let heap = vm.heap();
    let templates = snapshot.begin();
    let layout_with_this_value = executable
        .lazy_environment()
        .and_then(|environment| environment.layout_with_this_value);
    for index in 0..executable.environment_shape_count() {
        let has_function_fields = layout_with_this_value == Some(index);
        let template = (|| {
            let shape = executable.environment_shape(index);
            let binding_count = shape.map_or(0, |shape| shape.size());
            let (allocator, cell_size) = match inline_binding_size_class(binding_count) {
                _ if has_function_fields => function_environment_allocator(vm, true, binding_count)?,
                Some(size_class) => {
                    let size_class =
                        heap.size_classes::<DeclarativeEnvironment>(&DECLARATIVE_ENVIRONMENT_CELL_SIZES)[size_class];
                    (size_class.local_free_list()?, size_class.cell_size())
                }
                None if binding_count == 0 => (
                    heap.local_free_list_of(DeclarativeEnvironment::CLASS)?,
                    size(size_of::<DeclarativeEnvironment>()),
                ),
                None => return None,
            };
            let outer = Some(realm.global_environment().upcast());
            let (sample, header_size) = if has_function_fields {
                let sample = FunctionEnvironment::create(vm, outer, shape);
                sample.set_this_binding_status(ThisBindingStatus::Uninitialized);
                sample.bind_this_value(vm, Value::UNDEFINED).must();
                (sample.upcast(), size_of::<FunctionEnvironment>())
            } else {
                let sample = DeclarativeEnvironment::create_with_shape(vm, outer, shape);
                (sample, size_of::<DeclarativeEnvironment>())
            };
            if !sample.rare_data.is_null() || sample.binding_values_are_inline() != (binding_count != 0) {
                return None;
            }
            let image = cell_image(snapshot, sample, header_size + binding_count * size_of::<Value>())?;
            Some(LexicalEnvironmentTemplateSnapshot {
                allocator: allocator.as_ptr() as u64,
                cell_size,
                words: image.words,
                slots: image.slots,
                inline_values_offset: if binding_count != 0 { offset(header_size) } else { 0 },
                binding_values_offset: offset(core::mem::offset_of!(DeclarativeEnvironment, binding_values)),
                outer_offset: offset(core::mem::offset_of!(Environment, outer)),
                shape: shape.map(|shape| cell(header_of(shape))),
                function_fields: has_function_fields.then(|| FunctionEnvironmentFields {
                    this_value_offset: offset(FUNCTION_ENVIRONMENT_THIS_VALUE_OFFSET),
                    function_object_offset: offset(FUNCTION_ENVIRONMENT_FUNCTION_OBJECT_OFFSET),
                }),
            })
        })();
        snapshot.push(template);
    }
    snapshot.end(templates)
}

/// `Environment* libjs_jit_create_lexical_environment(VM*, Environment* parent, Executable*, u32 layout)`: allocates a declarative environment for JIT code.
///
/// JIT code calls this with its VM, a live parent environment and the executable of its frame.
#[jit_abi]
pub extern "C" fn libjs_jit_create_lexical_environment(
    vm: &Vm,
    parent: Gc<Environment>,
    executable: Gc<Executable>,
    layout: u32,
) -> *mut DeclarativeEnvironment {
    DeclarativeEnvironment::create_with_shape(vm, Some(parent), executable.environment_shape(layout)).as_ptr()
}

/// `Environment* libjs_jit_create_function_environment(VM*, Environment* parent, u64 this_value, u32 layout)`: allocates
/// the function environment of the running frame for JIT code.
///
/// JIT code calls this with its VM, a live parent environment and the `this` value of its frame.
#[jit_abi]
pub extern "C" fn libjs_jit_create_function_environment(
    vm: &Vm,
    parent: Gc<Environment>,
    this_value: Value,
    layout: u32,
) -> *mut FunctionEnvironment {
    FunctionEnvironment::create_for_running_frame(vm, parent, this_value, layout).as_ptr()
}

/// The sample of each closure template with its words, by shared function data index.
pub type ClosureTemplates = Vec<Option<(Gc<EcmascriptFunctionObject>, CellImage)>>;

/// The closures JIT code of `executable`, whose frames run `function`, creates with each `NewFunction` (by shared
/// function data index) by copying a sample (see `FunctionAllocationInfo`), or None for those it cannot.
pub fn closure_templates<'d>(
    vm: &Vm,
    executable: Gc<Executable>,
    function: Gc<EcmascriptFunctionObject>,
    defer_gc: &'d DeferGc<'_>,
    snapshot: &mut SnapshotWriter,
) -> Deferred<'d, ClosureTemplates> {
    defer_gc.cover(
        (0..executable.shared_function_data_count())
            .map(|index| {
                let shared_data = executable.shared_function_data(u32::try_from(index).ok()?);
                closure_template(vm, function, shared_data, snapshot)
            })
            .collect(),
    )
}

fn closure_template(
    vm: &Vm,
    function: Gc<EcmascriptFunctionObject>,
    shared_data: Gc<SharedFunctionInstanceData>,
    snapshot: &mut SnapshotWriter,
) -> Option<(Gc<EcmascriptFunctionObject>, CellImage)> {
    // NB: Only the closures of plain functions are copies of each other apart from their environments.
    if shared_data.kind() != FunctionKind::Normal || shared_data.is_class_constructor() {
        return None;
    }
    // NB: Closures JIT code copies are not counted, so it only copies those of functions that have several already
    //     (see SharedFunctionInstanceData::closure_count()). The sample is one more.
    if shared_data.closure_count() != ClosureCount::Many {
        return None;
    }
    let realm = function.realm()?;
    let sample = EcmascriptFunctionObject::create_from_function_data_with_prototype(
        vm,
        realm,
        shared_data,
        None,
        None,
        realm.function_prototype(),
    );
    if !sample.can_be_copied() {
        return None;
    }
    let image = cell_image(snapshot, sample, size_of::<EcmascriptFunctionObject>())?;
    Some((sample, image))
}

/// The slots that hold the samples of the closure templates of JIT code, each in a box of its own, so that its address
/// stays the same. The code passes the address of a slot to `libjs_jit_clone_function()` and keeps it in the
/// descriptions of the closures it never allocated, rather than embedding the sample, so that the sample can move: the
/// code keeps the slots, and visits them as owned values (see Visitor::visit_owned_values()).
pub type SampleSlots = Vec<Box<Value>>;

/// The closure templates as the snapshot carries them, with the samples in slots added to `sample_slots`. `cell` notes
/// a cell the snapshot refers to: the samples, until the code is installed, and the cells the words refer to, which
/// the code embeds.
pub fn closure_template_snapshots(
    templates: ClosureTemplates,
    mut cell: impl FnMut(Gc<CellHeader>) -> CellId,
    sample_slots: &mut SampleSlots,
    _defer_gc: &DeferGc<'_>,
    snapshot: &mut SnapshotWriter,
) -> List<Option<ClosureTemplateSnapshot>> {
    let rows = snapshot.begin();
    for template in templates {
        snapshot.push(template.map(|(sample, image)| {
            cell(sample.upcast());
            let slot = Box::new(Value::from_object(sample.upcast::<Object>()));
            let sample_slot = SampleSlot(core::ptr::from_ref::<Value>(&slot).expose_provenance() as u64);
            sample_slots.push(slot);
            ClosureTemplateSnapshot {
                sample_slot,
                shape: cell(sample.shape().upcast()),
                shared_data: cell(sample.shared_data().upcast()),
                words: image.words,
                slots: image.slots,
                inline_executable: None,
            }
        }));
    }
    snapshot.end(rows)
}

/// `Object* libjs_jit_allocate_object(VM*, Shape*, u32 reserve)`: a plain object of the shape, every named property
/// undefined, with room for `reserve` properties inline if a size class has room for them.
///
/// JIT code calls this with its VM and a live shape.
#[jit_abi]
pub extern "C" fn libjs_jit_allocate_object(vm: &Vm, shape: Gc<Shape>, reserve: u32) -> *mut Object {
    Object::create_with_premade_shape_and_reserve(vm, shape, reserve).as_ptr()
}

/// `PrimitiveString* libjs_jit_concatenate_strings(VM*, PrimitiveString* lhs, PrimitiveString* rhs)`: the concatenation of
/// `lhs` and `rhs`.
///
/// JIT code calls this with its VM and live non-empty strings, whose lengths add up to at most `MAX_JS_STRING_LENGTH`.
#[jit_abi]
pub extern "C" fn libjs_jit_concatenate_strings(
    vm: &Vm,
    lhs: Gc<PrimitiveString>,
    rhs: Gc<PrimitiveString>,
) -> *mut PrimitiveString {
    PrimitiveString::concatenate_non_empty(vm, lhs, rhs).as_ptr()
}

/// `Array* libjs_jit_allocate_array(VM*, u32 count)`: an array of the running realm with `count` packed undefined
/// elements.
///
/// JIT code calls this with its VM.
#[jit_abi]
pub extern "C" fn libjs_jit_allocate_array(vm: &Vm, count: u32) -> *mut Array {
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    let array = Array::create(vm, realm, 0, None).must();
    array.set_indexed_property_elements_to_undefined(count);
    array.as_ptr()
}

/// `ECMAScriptFunctionObject* libjs_jit_clone_function(VM*, Value const* sample_slot, Environment*,
/// PrivateEnvironment*)`: a closure like the sample of a closure template, with the given environments.
///
/// JIT code calls this with its VM, a slot that holds a sample, which the code keeps (see `SampleSlots`), and live
/// environments (or null private environment).
#[jit_abi]
pub extern "C" fn libjs_jit_clone_function(
    vm: &Vm,
    sample_slot: &Value,
    environment: Option<Gc<Environment>>,
    private_environment: Option<Gc<PrivateEnvironment>>,
) -> *mut EcmascriptFunctionObject {
    clone_function(vm, sample_in(sample_slot), environment, private_environment).as_ptr()
}

/// The sample a slot of `SampleSlots` holds.
pub fn sample_in(sample_slot: &Value) -> Gc<EcmascriptFunctionObject> {
    sample_slot
        .as_cell()
        .downcast::<EcmascriptFunctionObject>()
        .expect("a sample slot holds an ECMAScript function")
}

/// A closure like the sample of a closure template, with the given environments.
pub fn clone_function(
    vm: &Vm,
    sample: Gc<EcmascriptFunctionObject>,
    environment: Option<Gc<Environment>>,
    private_environment: Option<Gc<PrivateEnvironment>>,
) -> Gc<EcmascriptFunctionObject> {
    let realm = sample.realm().expect("an ECMAScript function has a realm");
    EcmascriptFunctionObject::create_from_function_data_with_prototype(
        vm,
        realm,
        sample.shared_data(),
        environment,
        private_environment,
        realm.function_prototype(),
    )
}
