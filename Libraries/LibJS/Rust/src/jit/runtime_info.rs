/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What generated code needs to know about the runtime: the addresses of the functions it calls, and the offsets
//! and encodings of the fields it accesses, from the same layout types the interpreter is compiled against.

use core::mem::offset_of;
use std::sync::OnceLock;

use libjs_abi::value as nan_box;
use libjs_jit::bytecode::OpCode;
use libjs_jit::codegen::{SlowPathCall, slow_path_call};
use libjs_jit::snapshot::{
    BigIntOperationAddresses, CellId, DynamicCallLayout, Float64FunctionAddresses, HelperCallAddresses,
    IntrinsicHelpers, RawNativeResult, RuntimeInfo, RuntimeLayout, RuntimeOffsets, SlowPath, TypeofStrings,
};
use libjs_runtime_macros::jit_function_address;

use super::allocation::{AllocationInfos, FUNCTION_ENVIRONMENT_FREE_LIST_COUNT};
use super::entry_table::{JIT_ENTRY_SLOT_MASK, JIT_ENTRY_TABLE_OWNERS_OFFSET};
use super::offset;
use crate::build_configuration::HEAP_REGION_OFFSET_MASK;
use crate::bytecode::executable::{
    MAX_MEGAMORPHIC_VM_CACHE_LESSONS, MAX_NUMBER_OF_SHAPES_TO_REMEMBER, MEGAMORPHIC_DATA_TAG,
    MEGAMORPHIC_HASH_MULTIPLIER, MEGAMORPHIC_INDEX_BITS, MEGAMORPHIC_PRIMARY_ENTRIES_OFFSET,
    MEGAMORPHIC_SECONDARY_ENTRIES_OFFSET, MEGAMORPHIC_VM_CACHE_LESSONS_OFFSET,
};
use crate::gc::class::{BLOCK_CLASS_OFFSET, BLOCK_CLASS_TAIL_TAG, BLOCK_SIZE, Class, GcCell};
use crate::gc::defer_gc::DeferGc;
use crate::interpreter::runtime_functions::runtime_function_addresses;
use crate::interpreter::vm::{
    KEY_CONCATENATION_CACHE_SIZE, KeyConcatenationCacheEntry, LARGE_NUMERIC_STRING_CACHE_SIZE,
    NUMERIC_STRING_CACHE_SIZE, NumericStringCacheEntry, Vm,
};
use crate::layout::accessor::Accessor;
use crate::layout::cell::Gc;
use crate::layout::environment::{
    DeclarativeEnvironment, Environment, GlobalDeclarativeEnvironment, PrivateEnvironment,
};
use crate::layout::executable::ExecutableHead;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::function_object::{
    CallEnvironmentTemplate, ECMASCRIPT_FUNCTION_OBJECT_ENVIRONMENT_OFFSET,
    ECMASCRIPT_FUNCTION_OBJECT_SHARED_DATA_OFFSET, EcmascriptFunctionObjectWithRareData, FUNCTION_ENVIRONMENT_WORDS,
    NATIVE_FUNCTION_TABLE_INDEX_MASK, NativeFunction, NativeFunctionTableEntry, SharedFunctionInstanceData,
    asm_call_metadata, ecmascript_function_flags,
};
use crate::layout::object::{
    INDEXED_ELEMENTS_HEADER_SIZE, IndexedStorageKind, Object, TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID, TypedArrayBase,
    array_flags, object_flag, typed_array_kind,
};
use crate::layout::primitive_string::{DEFERRED_KIND_MASK, DeferredKind, INTERNED_FLAG, InlineString, PrimitiveString};
use crate::layout::property_lookup_cache::{
    GlobalVariableCache, ObjectPropertyIteratorCacheData, ObjectPropertyIteratorFastPath,
    PROPERTY_LOOKUP_CACHE_DATA_TAG_MASK, PROPERTY_LOOKUP_CACHE_KEYED_GENERIC_DATA,
    PROPERTY_LOOKUP_CACHE_POLYMORPHIC_DATA_TAG, PropertyLookupCacheEntry, PropertyLookupCacheEntryType,
};
use crate::layout::realm::Realm;
use crate::layout::shape::{Shape, WatchpointSet};
use crate::layout::value::Value;
use crate::layout::vm::VmHead;
use crate::runtime::array_buffer::ArrayBuffer;
use crate::runtime::array_iterator::ArrayIterator;
use crate::runtime::bound_function::BoundFunction;
use crate::runtime::data_view::DataView;
use crate::runtime::date::Date;
use crate::runtime::function_environment::{
    FUNCTION_ENVIRONMENT_FUNCTION_OBJECT_OFFSET, FUNCTION_ENVIRONMENT_THIS_VALUE_OFFSET,
};
use crate::runtime::object::{ObjectMethods, PropertyKind};
use crate::runtime::proxy_object::ProxyObject;
use crate::runtime::shape::{ROOM_FOR_MORE_PROPERTIES, shape_flag};
use crate::runtime::value_storage;

// JIT code compresses and decodes the compressed cell pointers of cells like the runtime does.
const _: () =
    assert!(libjs_jit::snapshot::COMPRESSED_POINTER_SHIFT as u32 == libgc_api::member::COMPRESSED_POINTER_SHIFT);

include!(concat!(env!("OUT_DIR"), "/jit_slow_paths.rs"));

fn slow_path(opcode: OpCode, functions: &[(&'static str, usize)]) -> Option<SlowPath> {
    let call = slow_path_call(opcode).filter(|call| *call != SlowPathCall::JitCall)?;
    let (function_call, index) =
        slow_path_function(opcode).unwrap_or_else(|| panic!("{} has no slow path", opcode.name()));
    assert_eq!(call, function_call, "the calling convention of {}", opcode.name());
    let (symbol, address) = functions[index];
    Some(SlowPath {
        symbol,
        address: address as u64,
    })
}

/// The addresses of the runtime functions JIT code calls, which every compile job's runtime info has.
pub struct RuntimeFunctionAddresses {
    /// The slow path JIT code calls for each generic opcode, indexed by opcode.
    slow_paths: &'static [Option<SlowPath>],
    try_get_by_id_cache: u64,
    try_put_by_id_cache: u64,
    raw_native_exception: u64,
    to_boolean: u64,
    strictly_equals: u64,
}

impl RuntimeFunctionAddresses {
    /// Looks the addresses up in the runtime's function table, which JitState does once (see
    /// `JitState::runtime_function_addresses()`).
    pub fn look_up() -> Self {
        let addresses = runtime_function_addresses();
        let address = |symbol: &str| {
            addresses
                .iter()
                .find(|(name, _)| *name == symbol)
                .map(|(_, address)| *address as u64)
                .unwrap_or_else(|| panic!("the runtime has no function {symbol}"))
        };
        // NB: The table holds addresses of functions, which are the same for every VM of the process.
        static SLOW_PATHS: OnceLock<Box<[Option<SlowPath>]>> = OnceLock::new();
        Self {
            slow_paths: SLOW_PATHS.get_or_init(|| {
                (0..=u8::MAX)
                    .map_while(OpCode::from_u8)
                    .map(|opcode| slow_path(opcode, &addresses))
                    .collect()
            }),
            try_get_by_id_cache: address("asm_try_get_by_id_cache"),
            try_put_by_id_cache: address("asm_try_put_by_id_cache"),
            raw_native_exception: address("asm_helper_handle_raw_native_exception"),
            to_boolean: address("asm_helper_to_boolean"),
            strictly_equals: address("asm_helper_strictly_equals"),
        }
    }
}

fn runtime_offsets() -> RuntimeOffsets {
    RuntimeOffsets {
        execution_context_program_counter: offset(offset_of!(ExecutionContext, program_counter)),
        execution_context_lexical_environment: offset(offset_of!(ExecutionContext, lexical_environment)),
        execution_context_private_environment: offset(offset_of!(ExecutionContext, private_environment_in_frame)),
        execution_context_frame_initialized: offset(offset_of!(ExecutionContext, frame_initialized)),
        execution_context_executable: offset(offset_of!(ExecutionContext, executable)),
        executable_idle_collection_count: offset(offset_of!(ExecutableHead, idle_collection_count)),
        execution_context_slots: offset(size_of::<ExecutionContext>()),
        vm_running_execution_context: offset(offset_of!(VmHead, running_execution_context)),
        vm_current_realm: offset(offset_of!(VmHead, current_realm)),
        vm_jit_native_stack_limit: offset(offset_of!(Vm, jit_native_stack_limit)),
        private_environment_outer: offset(offset_of!(PrivateEnvironment, outer)),
        object_flags: offset(offset_of!(Object, flags)),
        vm_interpreter_stack_top: offset(offset_of!(VmHead, interpreter_stack.top)),
        vm_interpreter_stack_limit: offset(offset_of!(VmHead, interpreter_stack.limit)),
        object_shape: offset(offset_of!(Object, shape)),
        object_named_properties: offset(offset_of!(Object, named_properties)),
        shape_dictionary_generation: offset(offset_of!(Shape, dictionary_generation)),
        prototype_chain_validity_valid: offset(offset_of!(WatchpointSet, valid)),
        accessor_getter: offset(offset_of!(Accessor, getter)),
        accessor_setter: offset(offset_of!(Accessor, setter)),
        execution_context_function: offset(offset_of!(ExecutionContext, function)),
        execution_context_realm_without_function: offset(offset_of!(ExecutionContext, realm_without_function)),
        execution_context_variable_environment: offset(offset_of!(ExecutionContext, variable_environment_in_frame)),
        execution_context_frame_id: offset(offset_of!(ExecutionContext, frame_id)),
        execution_context_yield_continuation: offset(offset_of!(ExecutionContext, yield_continuation)),
        execution_context_suspend_kind: offset(offset_of!(ExecutionContext, suspend_kind)),
        execution_context_caller_is_construct: offset(offset_of!(ExecutionContext, caller_is_construct)),
        execution_context_this_value: offset(offset_of!(ExecutionContext, this_value)),
        execution_context_caller_frame: offset(offset_of!(ExecutionContext, caller_frame)),
        execution_context_passed_argument_count: offset(offset_of!(ExecutionContext, passed_argument_count)),
        execution_context_caller_return_pc: offset(offset_of!(ExecutionContext, caller_return_pc)),
        execution_context_caller_dst_raw: offset(offset_of!(ExecutionContext, caller_dst_raw)),
        execution_context_slot_count: offset(offset_of!(
            ExecutionContext,
            registers_and_constants_and_locals_and_arguments_count
        )),
        execution_context_argument_count: offset(offset_of!(ExecutionContext, argument_count)),
        execution_context_returns_to_native_caller: offset(offset_of!(ExecutionContext, returns_to_native_caller)),
        execution_context_runs_jit_code: offset(offset_of!(ExecutionContext, runs_jit_code)),
        execution_context_caller_is_derived_construct: offset(offset_of!(
            ExecutionContext,
            caller_is_derived_construct
        )),
        execution_context_returns_promise_to_caller: offset(offset_of!(ExecutionContext, returns_promise_to_caller)),
        execution_context_new_target: offset(offset_of!(ExecutionContext, new_target)),
        ecmascript_function_environment: offset(ECMASCRIPT_FUNCTION_OBJECT_ENVIRONMENT_OFFSET),
        ecmascript_function_private_environment: offset(offset_of!(
            EcmascriptFunctionObjectWithRareData,
            private_environment
        )),
        object_class_bits: offset(offset_of!(Object, class_bits)),
        ecmascript_function_flag_has_rare_data: ecmascript_function_flags::HAS_RARE_DATA.into(),
    }
}

fn runtime_layout() -> RuntimeLayout {
    let entry = |field: usize| offset(offset_of!(GlobalVariableCache, entry) + field);
    RuntimeLayout {
        object_indexed_elements: offset(offset_of!(Object, indexed_elements)),
        object_indexed_storage_kind: offset(offset_of!(Object, indexed_storage_kind)),
        object_indexed_array_like_size: offset(offset_of!(Object, indexed_array_like_size)),
        indexed_elements_capacity: -(INDEXED_ELEMENTS_HEADER_SIZE as i32),
        indexed_storage_kind_none: IndexedStorageKind::None as u8,
        indexed_storage_kind_packed: IndexedStorageKind::Packed as u8,
        indexed_storage_kind_holey: IndexedStorageKind::Holey as u8,
        indexed_elements_max_cell_capacity: value_storage::MAX_CELL_CAPACITY,
        object_flag_is_extensible: object_flag::IS_EXTENSIBLE,
        object_flag_has_magical_length: object_flag::HAS_MAGICAL_LENGTH_PROPERTY,
        object_class: core::ptr::from_ref(Object::CLASS) as u64,
        object_flag_may_interfere: object_flag::MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS,
        array_flags: offset(offset_of!(Object, class_bits)),
        array_flag_length_not_writable: array_flags::LENGTH_NOT_WRITABLE,
        array_flag_is_proxy_target: array_flags::IS_PROXY_TARGET,
        shape_prototype: offset(offset_of!(Shape, prototype)),
        object_flag_is_typed_array: object_flag::IS_TYPED_ARRAY,
        object_flag_is_htmldda: object_flag::IS_HTMLDDA,
        object_flag_is_platform_object: object_flag::IS_PLATFORM_OBJECT,
        host_object_host_class: offset(offset_of!(crate::layout::host_object::HostObject, host_class)),
        host_object_wrappable: offset(offset_of!(crate::layout::host_object::HostObject, wrappable)),
        host_class_parent: offset(offset_of!(crate::layout::host_class::JSHostClass, parent)),
        object_flag_is_global_object: object_flag::IS_GLOBAL_OBJECT,
        object_flag_has_properties_beyond_shape: object_flag::HAS_PROPERTIES_BEYOND_SHAPE,
        object_flag_requires_slow_add_own_property: object_flag::REQUIRES_SLOW_ADD_OWN_PROPERTY,
        // NB: Named properties beyond the inline storage live in storage with its capacity in front, like indexed
        //     elements.
        named_properties_capacity: -(INDEXED_ELEMENTS_HEADER_SIZE as i32),
        shape_property_count: offset(offset_of!(Shape, property_count)),
        shape_flags: offset(offset_of!(Shape, flags)),
        shape_flag_objects_outgrow_storage: shape_flag::OBJECTS_OUTGROW_STORAGE,
        room_for_more_properties: ROOM_FOR_MORE_PROPERTIES as u8,
        typed_array_cached_data_offset: offset(offset_of!(TypedArrayBase, window.cached_data_offset)),
        typed_array_cached_data_offset_invalid: TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID as u64,
        typed_array_array_length: offset(offset_of!(TypedArrayBase, window.length.length)),
        typed_array_byte_offset: offset(offset_of!(TypedArrayBase, window.byte_offset)),
        typed_array_viewed_array_buffer: offset(offset_of!(TypedArrayBase, storage.viewed_array_buffer)),
        array_buffer_shared_store_data_offset: offset(offset_of!(ArrayBuffer, shared_store_data_offset)),
        typed_array_kind: offset(offset_of!(TypedArrayBase, kind)),
        typed_array_kind_uint8: typed_array_kind::UINT8,
        typed_array_kind_uint8_clamped: typed_array_kind::UINT8_CLAMPED,
        typed_array_kind_uint16: typed_array_kind::UINT16,
        typed_array_kind_uint32: typed_array_kind::UINT32,
        typed_array_kind_int8: typed_array_kind::INT8,
        typed_array_kind_int16: typed_array_kind::INT16,
        typed_array_kind_int32: typed_array_kind::INT32,
        typed_array_kind_float32: typed_array_kind::FLOAT32,
        typed_array_kind_float64: typed_array_kind::FLOAT64,
        primitive_storage_cage_offset_mask: crate::gc::primitive_storage::cage_offset_mask() as u64,
        primitive_string_length: offset(offset_of!(PrimitiveString, length_in_utf16_code_units)),
        primitive_string_storage: offset(offset_of!(PrimitiveString, storage)),
        primitive_string_is_interned: offset(offset_of!(PrimitiveString, deferred_kind_and_flags)),
        primitive_string_interned_mask: INTERNED_FLAG,
        primitive_string_deferred_kind_mask: DEFERRED_KIND_MASK,
        primitive_string_deferred_kind_inline: DeferredKind::Inline as u8,
        primitive_string_inline_storage: offset(offset_of!(InlineString, characters)),
        utf16_short_string_flag: ak::SHORT_STRING_FLAG as u8,
        utf16_short_string_byte_count_shift: ak::SHORT_STRING_BYTE_COUNT_SHIFT as u8,
        utf16_static_string_tag: ak::STATIC_STRING_TAG as u8,
        // NB: Filled in by runtime_info().
        utf16_static_string_data: 0,
        utf16_string_data_flags: offset(offset_of!(ak::Utf16StringDataHeader, flags)),
        utf16_string_data_has_utf16_storage: ak::HAS_UTF16_STORAGE,
        utf16_string_data_storage: offset(size_of::<ak::Utf16StringDataHeader>()),
        // NB: Filled in by runtime_info().
        single_ascii_character_strings: 0,
        function_object_builtin: offset(offset_of!(Object, class_bits)),
        // NB: Filled in by runtime_info().
        empty_string: 0,
        typeof_strings: TypeofStrings::default(),
        fly_string_cache: 0,
        fly_string_hash_multiplier: crate::runtime::primitive_string::FLY_STRING_HASH_MULTIPLIER,
        fly_string_hash_shift: crate::runtime::primitive_string::FLY_STRING_HASH_SHIFT,
        key_concatenation_cache: 0,
        key_concatenation_cache_mask: (KEY_CONCATENATION_CACHE_SIZE - 1) as u32,
        key_concatenation_cache_entry_size: size_of::<KeyConcatenationCacheEntry>() as u32,
        key_concatenation_cache_lhs: offset(offset_of!(KeyConcatenationCacheEntry, lhs)),
        key_concatenation_cache_rhs: offset(offset_of!(KeyConcatenationCacheEntry, rhs)),
        key_concatenation_cache_string: offset(offset_of!(KeyConcatenationCacheEntry, string)),
        numeric_string_cache: 0,
        numeric_string_cache_size: NUMERIC_STRING_CACHE_SIZE as u32,
        large_numeric_string_cache: 0,
        large_numeric_string_cache_mask: (LARGE_NUMERIC_STRING_CACHE_SIZE - 1) as u32,
        large_numeric_string_cache_entry_size: size_of::<NumericStringCacheEntry>() as u32,
        large_numeric_string_cache_number: offset(offset_of!(NumericStringCacheEntry, number)),
        large_numeric_string_cache_string: offset(offset_of!(NumericStringCacheEntry, string)),
        environment_outer: offset(offset_of!(Environment, outer)),
        native_function_realm: offset(offset_of!(NativeFunction, realm)),
        realm_random_number_generator_state: offset(offset_of!(Realm, random_number_generator_state)),
        array_iterator_class: core::ptr::from_ref(ArrayIterator::CLASS) as u64,
        array_iterator_array: offset(offset_of!(ArrayIterator, array)),
        array_iterator_index: offset(offset_of!(ArrayIterator, index)),
        array_iterator_kind: offset(offset_of!(ArrayIterator, iteration_kind)),
        array_iterator_kind_value: PropertyKind::Value as u8,
        proxy_object_class: core::ptr::from_ref(ProxyObject::CLASS) as u64,
        proxy_target: offset(ProxyObject::TARGET_OFFSET),
        proxy_handler: offset(ProxyObject::HANDLER_OFFSET),
        proxy_is_revoked: offset(ProxyObject::IS_REVOKED_OFFSET),
        date_class: core::ptr::from_ref(Date::CLASS) as u64,
        date_value: offset(offset_of!(Date, date_value)),
        data_view_class: core::ptr::from_ref(DataView::CLASS) as u64,
        declarative_environment_binding_values: offset(offset_of!(DeclarativeEnvironment, binding_values)),
        declarative_environment_serial: offset(offset_of!(GlobalDeclarativeEnvironment, serial_number)),
        realm_global_object: offset(offset_of!(Realm, global_object)),
        realm_global_declarative_environment: offset(offset_of!(Realm, global_declarative_environment)),
        executable_global_variable_caches: offset(offset_of!(ExecutableHead, global_variable_caches.data)),
        global_variable_cache_size: offset(size_of::<GlobalVariableCache>()),
        global_variable_cache_environment_serial: offset(offset_of!(GlobalVariableCache, environment_serial_number)),
        global_variable_cache_environment_binding_index: offset(offset_of!(
            GlobalVariableCache,
            environment_binding_index
        )),
        global_variable_cache_has_environment_binding: offset(offset_of!(
            GlobalVariableCache,
            has_environment_binding_index
        )),
        global_variable_cache_shape: entry(offset_of!(PropertyLookupCacheEntry, shape)),
        global_variable_cache_dictionary_generation: entry(offset_of!(
            PropertyLookupCacheEntry,
            shape_dictionary_generation
        )),
        global_variable_cache_property_offset: entry(offset_of!(PropertyLookupCacheEntry, property_offset)),
        global_variable_cache_writes_data_property: entry(offset_of!(PropertyLookupCacheEntry, writes_data_property)),
        property_iterator_fast_path: offset(offset_of!(ObjectPropertyIteratorCacheData, fast_path)),
        property_iterator_shape: offset(offset_of!(ObjectPropertyIteratorCacheData, shape)),
        property_iterator_shape_is_dictionary: offset(offset_of!(ObjectPropertyIteratorCacheData, shape_is_dictionary)),
        property_iterator_shape_dictionary_generation: offset(offset_of!(
            ObjectPropertyIteratorCacheData,
            shape_dictionary_generation
        )),
        property_iterator_indexed_property_count: offset(offset_of!(
            ObjectPropertyIteratorCacheData,
            indexed_property_count
        )),
        property_iterator_prototype_chain_validity: offset(offset_of!(
            ObjectPropertyIteratorCacheData,
            prototype_chain_validity
        )),
        property_iterator_property_values: offset(offset_of!(ObjectPropertyIteratorCacheData, property_values.data)),
        property_iterator_property_value_count: offset(offset_of!(
            ObjectPropertyIteratorCacheData,
            property_values.size
        )),
        property_iterator_property_offsets: offset(offset_of!(ObjectPropertyIteratorCacheData, property_offsets)),
        property_iterator_fast_path_plain_named: ObjectPropertyIteratorFastPath::PlainNamed as u8,
        property_iterator_fast_path_packed_indexed: ObjectPropertyIteratorFastPath::PackedIndexed as u8,
        property_lookup_cache_data_pointer_mask: {
            const { assert!(PROPERTY_LOOKUP_CACHE_KEYED_GENERIC_DATA & !PROPERTY_LOOKUP_CACHE_DATA_TAG_MASK == 0) };
            !(PROPERTY_LOOKUP_CACHE_DATA_TAG_MASK as u64)
        },
        property_lookup_cache_entry_type: offset(offset_of!(PropertyLookupCacheEntry, entry_type)),
        property_lookup_cache_entry_property_offset: offset(offset_of!(PropertyLookupCacheEntry, property_offset)),
        property_lookup_cache_entry_dictionary_generation: offset(offset_of!(
            PropertyLookupCacheEntry,
            shape_dictionary_generation
        )),
        property_lookup_cache_entry_writes_data_property: offset(offset_of!(
            PropertyLookupCacheEntry,
            writes_data_property
        )),
        property_lookup_cache_entry_shape: offset(offset_of!(PropertyLookupCacheEntry, shape)),
        property_lookup_cache_entry_prototype: offset(offset_of!(PropertyLookupCacheEntry, prototype)),
        property_lookup_cache_entry_prototype_chain_validity: offset(offset_of!(
            PropertyLookupCacheEntry,
            prototype_chain_validity
        )),
        property_lookup_cache_entry_type_get_missing_property: PropertyLookupCacheEntryType::GetMissingProperty as u32,
        property_lookup_cache_entry_type_add_own_property: PropertyLookupCacheEntryType::AddOwnProperty as u32,
        property_lookup_cache_entry_type_get_own_property: PropertyLookupCacheEntryType::GetOwnProperty as u32,
        property_lookup_cache_entry_type_change_own_property: PropertyLookupCacheEntryType::ChangeOwnProperty as u32,
        property_lookup_cache_entry_type_get_property_in_prototype_chain:
            PropertyLookupCacheEntryType::GetPropertyInPrototypeChain as u32,
        cell_block_mask: !(BLOCK_SIZE as u64 - 1),
        block_class_offset: offset(BLOCK_CLASS_OFFSET),
        block_class_tail_tag: BLOCK_CLASS_TAIL_TAG as u64,
        class_cell_size: offset(offset_of!(Class, type_info.cell_size)),
        class_object_methods: offset(offset_of!(Class, object_methods)),
        object_methods_get_prototype_of: offset(offset_of!(ObjectMethods, internal_get_prototype_of)),
        object_methods_is_extensible: offset(offset_of!(ObjectMethods, internal_is_extensible)),
        property_lookup_cache_polymorphic_tag: PROPERTY_LOOKUP_CACHE_POLYMORPHIC_DATA_TAG as u64,
        property_lookup_cache_polymorphic_entry_count: MAX_NUMBER_OF_SHAPES_TO_REMEMBER as u32,
        property_lookup_cache_entry_size: offset(size_of::<PropertyLookupCacheEntry>()),
        property_lookup_cache_entry_key: offset(offset_of!(PropertyLookupCacheEntry, key)),
        property_lookup_cache_entry_new_shape: offset(offset_of!(PropertyLookupCacheEntry, new_shape)),
        property_lookup_cache_megamorphic_tag: MEGAMORPHIC_DATA_TAG as u64,
        property_lookup_cache_megamorphic_primary_entries: offset(MEGAMORPHIC_PRIMARY_ENTRIES_OFFSET),
        property_lookup_cache_megamorphic_secondary_entries: offset(MEGAMORPHIC_SECONDARY_ENTRIES_OFFSET),
        property_lookup_cache_megamorphic_vm_cache_lessons: offset(MEGAMORPHIC_VM_CACHE_LESSONS_OFFSET),
        property_lookup_cache_megamorphic_max_vm_cache_lessons: MAX_MEGAMORPHIC_VM_CACHE_LESSONS,
        property_lookup_cache_megamorphic_index_bits: MEGAMORPHIC_INDEX_BITS,
        property_lookup_cache_megamorphic_hash_multiplier: MEGAMORPHIC_HASH_MULTIPLIER,
        // NB: Filled in by runtime_info().
        try_get_by_id_cache: 0,
        try_put_by_id_cache: 0,
        keyed_lookup_cache_entries: 0,
        keyed_store_cache_entries: 0,
        keyed_lookup_cache_index_bits: 0,
        keyed_lookup_cache_entry_size: 0,
        keyed_lookup_cache_entry_type: 0,
        keyed_lookup_cache_property_offset: 0,
        keyed_lookup_cache_dictionary_generation: 0,
        keyed_lookup_cache_shape: 0,
        keyed_lookup_cache_name: 0,
        keyed_lookup_cache_prototype: 0,
        keyed_lookup_cache_prototype_chain_validity: 0,
        keyed_lookup_cache_new_shape: 0,
    }
}

// NB: The compiler has its own copy of the bits of the interpreter's feedback.
const _: () = {
    assert!(libjs_jit::snapshot::value_feedback::INT32 == crate::layout::feedback::value_feedback::INT32);
    assert!(libjs_jit::snapshot::arith_feedback::INT32 == crate::layout::feedback::arith_feedback::INT32);
    assert!(libjs_jit::snapshot::arith_feedback::DOUBLE == crate::layout::feedback::arith_feedback::DOUBLE);
    assert!(
        libjs_jit::snapshot::arith_feedback::INT32_OVERFLOW == crate::layout::feedback::arith_feedback::INT32_OVERFLOW
    );
    assert!(libjs_jit::snapshot::arith_feedback::STRING == crate::layout::feedback::arith_feedback::STRING);
    assert!(libjs_jit::snapshot::arith_feedback::BIG_INT == crate::layout::feedback::arith_feedback::BIG_INT);
    assert!(libjs_jit::snapshot::arith_feedback::OTHER == crate::layout::feedback::arith_feedback::OTHER);
    assert!(libjs_jit::snapshot::arith_feedback::OBJECT_PAIR == crate::layout::feedback::arith_feedback::OBJECT_PAIR);
    assert!(libjs_jit::snapshot::arith_feedback::BOOLEAN == crate::layout::feedback::arith_feedback::BOOLEAN);
    assert!(
        libjs_jit::snapshot::call_feedback_flags::POLYMORPHIC
            == crate::layout::feedback::call_feedback_flags::POLYMORPHIC
    );
    assert!(
        libjs_jit::snapshot::call_feedback_flags::FORWARDED_CLOSURES
            == crate::layout::feedback::call_feedback_flags::FORWARDED_CLOSURES
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::INT32_INDEX
            == crate::layout::feedback::keyed_feedback_bits::INT32_INDEX
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::STRING_KEY
            == crate::layout::feedback::keyed_feedback_bits::STRING_KEY
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::SYMBOL_KEY
            == crate::layout::feedback::keyed_feedback_bits::SYMBOL_KEY
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::OTHER_KEY == crate::layout::feedback::keyed_feedback_bits::OTHER_KEY
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::KEY_KINDS_MASK
            == crate::layout::feedback::keyed_feedback_bits::KEY_KINDS_MASK
    );
    assert!(libjs_jit::snapshot::keyed_feedback_bits::PACKED == crate::layout::feedback::keyed_feedback_bits::PACKED);
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::MAGICAL_LENGTH
            == crate::layout::feedback::keyed_feedback_bits::MAGICAL_LENGTH
    );
    assert!(libjs_jit::snapshot::keyed_feedback_bits::HOLEY == crate::layout::feedback::keyed_feedback_bits::HOLEY);
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::OTHER_ELEMENTS
            == crate::layout::feedback::keyed_feedback_bits::OTHER_ELEMENTS
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::OUT_OF_BOUNDS
            == crate::layout::feedback::keyed_feedback_bits::OUT_OF_BOUNDS
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::TYPED_ARRAY_SHIFT
            == crate::layout::feedback::keyed_feedback_bits::TYPED_ARRAY_SHIFT
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::ARRAY_ITERATOR
            == crate::layout::feedback::keyed_feedback_bits::ARRAY_ITERATOR
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::MAP_ITERATOR
            == crate::layout::feedback::keyed_feedback_bits::MAP_ITERATOR
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::SET_ITERATOR
            == crate::layout::feedback::keyed_feedback_bits::SET_ITERATOR
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::STRING_ITERATOR
            == crate::layout::feedback::keyed_feedback_bits::STRING_ITERATOR
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::OTHER_ITERATOR
            == crate::layout::feedback::keyed_feedback_bits::OTHER_ITERATOR
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::FAST_ARRAY_MODE
            == crate::layout::feedback::keyed_feedback_bits::FAST_ARRAY_MODE
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::ITERATOR_KINDS_MASK
            == crate::layout::feedback::keyed_feedback_bits::ITERATOR_KINDS_MASK
    );
    assert!(
        libjs_jit::snapshot::keyed_feedback_bits::ITERATED_ITERATOR
            == crate::layout::feedback::keyed_feedback_bits::ITERATED_ITERATOR
    );
};

// NB: JIT code reads the cells of the fly string cache as words, null if empty.
const _: () = assert!(size_of::<core::cell::Cell<Option<Gc<PrimitiveString>>>>() == size_of::<u64>());

/// The runtime info of a compile job for code of `realm`, with what JIT code needs to allocate cells itself (which
/// refers to the cells in `allocation.cells`).
pub fn runtime_info(
    vm: &Vm,
    realm: Gc<Realm>,
    allocation: AllocationInfos<'_>,
    _defer_gc: &DeferGc<'_>,
) -> RuntimeInfo {
    let addresses = vm.jit.runtime_function_addresses();
    let mut layout = runtime_layout();
    layout.try_get_by_id_cache = addresses.try_get_by_id_cache;
    layout.try_put_by_id_cache = addresses.try_put_by_id_cache;
    let keyed_lookup_cache = vm.keyed_property_lookup_cache().jit_layout();
    layout.keyed_lookup_cache_entries = keyed_lookup_cache.entries;
    layout.keyed_store_cache_entries = vm.keyed_property_store_cache().jit_layout().entries;
    layout.keyed_lookup_cache_index_bits = keyed_lookup_cache.index_bits;
    layout.keyed_lookup_cache_entry_size = keyed_lookup_cache.entry_size;
    layout.keyed_lookup_cache_entry_type = keyed_lookup_cache.entry_type;
    layout.keyed_lookup_cache_property_offset = keyed_lookup_cache.property_offset;
    layout.keyed_lookup_cache_dictionary_generation = keyed_lookup_cache.shape_dictionary_generation;
    layout.keyed_lookup_cache_shape = keyed_lookup_cache.shape;
    layout.keyed_lookup_cache_name = keyed_lookup_cache.property_name;
    layout.keyed_lookup_cache_prototype = keyed_lookup_cache.prototype;
    layout.keyed_lookup_cache_prototype_chain_validity = keyed_lookup_cache.prototype_chain_validity;
    layout.keyed_lookup_cache_new_shape = keyed_lookup_cache.new_shape;
    layout.single_ascii_character_strings = vm.single_ascii_character_strings_address();
    layout.utf16_static_string_data = ak::static_string_data_address().expose_provenance() as u64;
    layout.fly_string_cache = vm.fly_string_cache().as_ptr().expose_provenance() as u64;
    layout.key_concatenation_cache = vm.key_concatenation_cache().as_ptr().expose_provenance() as u64;
    layout.numeric_string_cache = vm.numeric_string_cache().as_ptr().expose_provenance() as u64;
    layout.large_numeric_string_cache = vm.large_numeric_string_cache().as_ptr().expose_provenance() as u64;
    let strings = vm.cached_strings();
    let string = |string| Value::from_string(string).0;
    layout.empty_string = string(vm.empty_string());
    layout.typeof_strings = TypeofStrings {
        number: string(strings.number),
        undefined: string(strings.undefined),
        object: string(strings.object),
        string: string(strings.string),
        symbol: string(strings.symbol),
        boolean: string(strings.boolean),
        bigint: string(strings.bigint),
        function: string(strings.function),
    };
    let mut info = RuntimeInfo {
        no_htmldda_objects: !vm.jit.htmldda_objects_exist(),
        slow_paths: addresses.slow_paths,
        direct_indexed_getter: vm.host_classes().borrow().direct_indexed_getter(),
        jit_call: jit_function_address!(super::calls::libjs_jit_call),
        call_forwarding_arguments: jit_function_address!(super::calls::libjs_jit_call_forwarding_arguments),
        finish_direct_call: jit_function_address!(super::calls::libjs_jit_finish_direct_call),
        finish_async_call: jit_function_address!(super::calls::libjs_jit_finish_async_call),
        prepare_construct: jit_function_address!(super::calls::libjs_jit_prepare_construct),
        construct_result_error: jit_function_address!(super::calls::libjs_jit_construct_result_error),
        proxy_get_may_report_any_value: jit_function_address!(super::calls::libjs_jit_proxy_get_may_report_any_value),
        check_proxy_get_result: jit_function_address!(super::calls::libjs_jit_check_proxy_get_result),
        finish_direct_construct: jit_function_address!(super::calls::libjs_jit_finish_direct_construct),
        construct_stub: 0,
        construct_this: jit_function_address!(super::calls::libjs_jit_construct_this),
        throw_call_stack_size_exceeded: jit_function_address!(super::calls::libjs_jit_throw_call_stack_size_exceeded),
        raw_native_exception: addresses.raw_native_exception,
        push_inlined_call_frames: jit_function_address!(super::entry_exit::libjs_jit_push_inlined_call_frames),
        finish_inlined_direct_call: jit_function_address!(super::entry_exit::libjs_jit_finish_inlined_direct_call),
        raw_native_result: RAW_NATIVE_RESULT,
        inlined_raw_native_exception: jit_function_address!(super::entry_exit::libjs_jit_inlined_raw_native_exception),
        array_push: jit_function_address!(super::calls::libjs_jit_array_push),
        array_splice: jit_function_address!(super::intrinsics::libjs_jit_array_splice),
        store_holey_element: jit_function_address!(super::calls::libjs_jit_store_holey_element),
        slice_arguments: jit_function_address!(super::calls::libjs_jit_slice_arguments),
        open_property_iteration: jit_function_address!(super::intrinsics::libjs_jit_open_property_iteration),
        open_array_iteration: jit_function_address!(super::intrinsics::libjs_jit_open_array_iteration),
        // NB: Filled in by capture_snapshot(), which lists the cells as embedded cells.
        array_iterator_next: None,
        map_iterator_next: None,
        set_iterator_next: None,
        string_iterator_next: None,
        array_iterator_return_watchpoint_set: None,
        string_iteration_watchpoint_set: None,
        map_iteration_watchpoint_set: None,
        set_iteration_watchpoint_set: None,
        array_iterator_iteration_watchpoint_set: None,
        array_iterator_next_watchpoint_set_address: None,
        array_iterator_method_watchpoint_set_address: None,
        jit_exit: jit_function_address!(super::entry_exit::libjs_jit_exit),
        to_boolean: addresses.to_boolean,
        strictly_equals: addresses.strictly_equals,
        primitive_to_string: jit_function_address!(super::calls::libjs_jit_primitive_to_string),
        helper_calls: HelperCallAddresses(super::helper_calls::address),
        big_int_operations: BigIntOperationAddresses(super::big_int_operations::address),
        float64_functions: Float64FunctionAddresses(super::calls::float64_function_address),
        to_object: jit_function_address!(super::calls::libjs_jit_to_object),
        remember_vm_cache_get: jit_function_address!(super::calls::libjs_jit_remember_vm_cache_get),
        array_create: jit_function_address!(super::calls::libjs_jit_array_create),
        intrinsic_helpers: IntrinsicHelpers {
            has_own_property: jit_function_address!(super::intrinsics::libjs_jit_has_own_property),
            has_property: jit_function_address!(super::intrinsics::libjs_jit_has_property),
        },
        create_arguments: jit_function_address!(super::entry_exit::libjs_jit_create_arguments),
        object_allocation: allocation.object,
        array_allocation: allocation.array,
        rope_allocation: allocation.rope,
        function_allocation: allocation.function,
        create_lexical_environment: jit_function_address!(super::allocation::libjs_jit_create_lexical_environment),
        realm: CellId::from_address(realm.as_ptr() as u64),
        array_prototype: CellId::from_address(realm.array_prototype().as_ptr() as u64),
        object_prototype: CellId::from_address(realm.object_prototype().as_ptr() as u64),
        array_constructor: CellId::from_address(realm.intrinsics().array_constructor(vm).as_ptr() as u64),
        heap_region_base: vm.head.heap_region_base.get() as u64,
        heap_region_offset_mask: HEAP_REGION_OFFSET_MASK,
        card_table: vm.head.card_table.get() as u64,
        card_shift: libgc_api::layout::CARD_SHIFT as u8,
        primitive_storage_cage_base: vm.head.primitive_storage_cage_base.get() as u64,
        shifted_is_cell_pattern: nan_box::SHIFTED_IS_CELL_PATTERN,
        object_flag_is_function: object_flag::IS_FUNCTION,
        offsets: runtime_offsets(),
        layout,
        dynamic_calls: dynamic_call_layout(vm),
    };
    info.dynamic_calls.call_stub = vm.jit.call_stub(&info);
    info.construct_stub = vm.jit.construct_stub(&info);
    info
}

/// How raw native functions give their completion to JIT code that calls them: in two registers on most targets, and
/// through a pointer where a RawNativeFunctionPointer takes one.
const RAW_NATIVE_RESULT: RawNativeResult = if cfg!(any(
    all(target_arch = "x86_64", target_vendor = "apple"),
    target_os = "windows"
)) {
    RawNativeResult::Memory
} else {
    RawNativeResult::Registers
};

fn dynamic_call_layout(vm: &Vm) -> DynamicCallLayout {
    let entry_table = vm
        .jit
        .entry_table
        .as_ref()
        .expect("the VM has a JIT entry table while the JIT is on");
    DynamicCallLayout {
        object_flag_is_ecmascript_function: object_flag::IS_ECMASCRIPT_FUNCTION_OBJECT,
        ecmascript_function_shared_data: offset(ECMASCRIPT_FUNCTION_OBJECT_SHARED_DATA_OFFSET),
        shared_data_executable: offset(offset_of!(SharedFunctionInstanceData, executable)),
        shared_data_asm_call_metadata: offset(offset_of!(SharedFunctionInstanceData, asm_call_metadata)),
        executable_jit_entry_slot: offset(offset_of!(ExecutableHead, jit_entry_slot)),
        jit_entry_table: entry_table.address(),
        jit_entry_slot_mask: JIT_ENTRY_SLOT_MASK,
        jit_entry_table_owners: offset(JIT_ENTRY_TABLE_OWNERS_OFFSET),
        metadata_can_inline_call: asm_call_metadata::CAN_INLINE_CALL,
        metadata_can_inline_async_call: asm_call_metadata::CAN_INLINE_ASYNC_CALL,
        no_yield_continuation: ExecutionContext::NO_YIELD_CONTINUATION,
        metadata_function_environment_needed: asm_call_metadata::FUNCTION_ENVIRONMENT_NEEDED,
        metadata_uses_this: asm_call_metadata::USES_THIS,
        metadata_strict: asm_call_metadata::STRICT,
        executable_registers_and_locals_and_constants_count: offset(offset_of!(
            ExecutableHead,
            registers_and_locals_and_constants_count
        )),
        shape_realm: offset(offset_of!(Shape, realm)),
        bound_function_class: core::ptr::from_ref(BoundFunction::CLASS) as u64,
        bound_function_target: offset(BoundFunction::TARGET_OFFSET),
        bound_function_this: offset(BoundFunction::THIS_OFFSET),
        bound_function_argument_count: offset(BoundFunction::ARGUMENT_COUNT_OFFSET),
        object_flag_is_raw_native_function: object_flag::IS_RAW_NATIVE_FUNCTION,
        raw_native_function_index: offset(offset_of!(NativeFunction, raw_native_function_index)),
        vm_native_function_table: offset(offset_of!(VmHead, native_function_table_data)),
        native_function_table_index_mask: NATIVE_FUNCTION_TABLE_INDEX_MASK,
        native_function_table_entry_size: offset(size_of::<NativeFunctionTableEntry>()),
        native_function_table_entry_function: offset(offset_of!(NativeFunctionTableEntry, function)),
        prepare_call_environment: jit_function_address!(super::calls::libjs_jit_prepare_call_environment),
        shared_data_call_environment_template: offset(offset_of!(
            SharedFunctionInstanceData,
            call_environment_template
        )),
        call_environment_template_size_class: offset(offset_of!(CallEnvironmentTemplate, size_class)),
        function_environment_free_lists: vm.jit.function_environment_free_lists.address(vm),
        function_environment_size_class_mask: offset(FUNCTION_ENVIRONMENT_FREE_LIST_COUNT - 1),
        call_environment_template_cell_size: offset(offset_of!(CallEnvironmentTemplate, cell_size)),
        call_environment_template_binding_values_offset: offset(offset_of!(
            CallEnvironmentTemplate,
            binding_values_offset
        )),
        call_environment_template_initial_values: offset(offset_of!(CallEnvironmentTemplate, initial_values)),
        call_environment_template_binds_this: offset(offset_of!(CallEnvironmentTemplate, binds_this)),
        call_environment_template_has_function_fields: offset(offset_of!(CallEnvironmentTemplate, has_function_fields)),
        call_environment_template_words: offset(offset_of!(CallEnvironmentTemplate, words)),
        function_environment_words: offset(FUNCTION_ENVIRONMENT_WORDS),
        declarative_environment_words: offset(size_of::<DeclarativeEnvironment>() / 8),
        function_environment_binding_values: offset(offset_of!(DeclarativeEnvironment, binding_values)),
        function_environment_outer: offset(offset_of!(Environment, outer)),
        function_environment_function_object: offset(FUNCTION_ENVIRONMENT_FUNCTION_OBJECT_OFFSET),
        function_environment_this_value: offset(FUNCTION_ENVIRONMENT_THIS_VALUE_OFFSET),
        call_stub: 0,
    }
}
