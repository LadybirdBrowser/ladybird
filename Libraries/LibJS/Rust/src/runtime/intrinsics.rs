/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String};
use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::gc::gc_ref_cell::GcRefCell;
use crate::gc::root::MarkedVec;
use crate::interpreter::runtime_functions::unimplemented_runtime_function;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::host_class::JSHostClass;
use crate::layout::member::NullableMember;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::construct;
use crate::runtime::accessor::Accessor;
use crate::runtime::aggregate_error_constructor::AggregateErrorConstructor;
use crate::runtime::aggregate_error_prototype::AggregateErrorPrototype;
use crate::runtime::array::copy_packed_array_abstract_operation;
use crate::runtime::array_buffer_constructor::ArrayBufferConstructor;
use crate::runtime::array_buffer_prototype::ArrayBufferPrototype;
use crate::runtime::array_constructor::ArrayConstructor;
use crate::runtime::array_iterator::close_array_iterator_and_throw_abstract_operation;
use crate::runtime::array_iterator_prototype::ArrayIteratorPrototype;
use crate::runtime::array_prototype::{ArrayPrototype, array_species_create};
use crate::runtime::async_disposable_stack_constructor::AsyncDisposableStackConstructor;
use crate::runtime::async_disposable_stack_prototype::AsyncDisposableStackPrototype;
use crate::runtime::async_from_sync_iterator_prototype::AsyncFromSyncIteratorPrototype;
use crate::runtime::async_function_constructor::AsyncFunctionConstructor;
use crate::runtime::async_function_prototype::AsyncFunctionPrototype;
use crate::runtime::async_generator_function_constructor::AsyncGeneratorFunctionConstructor;
use crate::runtime::async_generator_function_prototype::AsyncGeneratorFunctionPrototype;
use crate::runtime::async_generator_prototype::AsyncGeneratorPrototype;
use crate::runtime::async_iterator_prototype::AsyncIteratorPrototype;
use crate::runtime::atomics_object::AtomicsObject;
use crate::runtime::big_int_constructor::BigIntConstructor;
use crate::runtime::big_int_prototype::BigIntPrototype;
use crate::runtime::boolean_constructor::BooleanConstructor;
use crate::runtime::boolean_prototype::BooleanPrototype;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::console_object::ConsoleObject;
use crate::runtime::data_view_constructor::DataViewConstructor;
use crate::runtime::data_view_prototype::DataViewPrototype;
use crate::runtime::date_constructor::DateConstructor;
use crate::runtime::date_prototype::DatePrototype;
use crate::runtime::disposable_stack_constructor::DisposableStackConstructor;
use crate::runtime::disposable_stack_prototype::DisposableStackPrototype;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_constructor::{
    ErrorConstructor, EvalErrorConstructor, InternalErrorConstructor, RangeErrorConstructor, ReferenceErrorConstructor,
    SyntaxErrorConstructor, TypeErrorConstructor, URIErrorConstructor,
};
use crate::runtime::error_prototype::{
    ErrorPrototype, EvalErrorPrototype, InternalErrorPrototype, RangeErrorPrototype, ReferenceErrorPrototype,
    SyntaxErrorPrototype, TypeErrorPrototype, URIErrorPrototype,
};
use crate::runtime::error_types::ErrorType;
use crate::runtime::finalization_registry_constructor::FinalizationRegistryConstructor;
use crate::runtime::finalization_registry_prototype::FinalizationRegistryPrototype;
use crate::runtime::function_constructor::FunctionConstructor;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::function_prototype::FunctionPrototype;
use crate::runtime::generator_function_constructor::GeneratorFunctionConstructor;
use crate::runtime::generator_function_prototype::GeneratorFunctionPrototype;
use crate::runtime::generator_prototype::GeneratorPrototype;
use crate::runtime::global_object::GlobalObject;
use crate::runtime::intl::collator::Collator;
use crate::runtime::intl::collator_constructor::CollatorConstructor;
use crate::runtime::intl::collator_prototype::CollatorPrototype;
use crate::runtime::intl::date_time_format_constructor::DateTimeFormatConstructor;
use crate::runtime::intl::date_time_format_prototype::DateTimeFormatPrototype;
use crate::runtime::intl::display_names_constructor::DisplayNamesConstructor;
use crate::runtime::intl::display_names_prototype::DisplayNamesPrototype;
use crate::runtime::intl::duration_format_constructor::DurationFormatConstructor;
use crate::runtime::intl::duration_format_prototype::DurationFormatPrototype;
use crate::runtime::intl::intl::Intl;
use crate::runtime::intl::list_format_constructor::ListFormatConstructor;
use crate::runtime::intl::list_format_prototype::ListFormatPrototype;
use crate::runtime::intl::locale_constructor::LocaleConstructor;
use crate::runtime::intl::locale_prototype::LocalePrototype;
use crate::runtime::intl::number_format_constructor::NumberFormatConstructor;
use crate::runtime::intl::number_format_prototype::NumberFormatPrototype;
use crate::runtime::intl::plural_rules_constructor::PluralRulesConstructor;
use crate::runtime::intl::plural_rules_prototype::PluralRulesPrototype;
use crate::runtime::intl::relative_time_format_constructor::RelativeTimeFormatConstructor;
use crate::runtime::intl::relative_time_format_prototype::RelativeTimeFormatPrototype;
use crate::runtime::intl::segment_iterator_prototype::SegmentIteratorPrototype;
use crate::runtime::intl::segmenter_constructor::SegmenterConstructor;
use crate::runtime::intl::segmenter_prototype::SegmenterPrototype;
use crate::runtime::intl::segments_prototype::SegmentsPrototype;
use crate::runtime::iterator_constructor::IteratorConstructor;
use crate::runtime::iterator_helper_prototype::IteratorHelperPrototype;
use crate::runtime::iterator_prototype::IteratorPrototype;
use crate::runtime::json_object::JSONObject;
use crate::runtime::map_constructor::MapConstructor;
use crate::runtime::map_iterator_prototype::MapIteratorPrototype;
use crate::runtime::map_prototype::MapPrototype;
use crate::runtime::math_object::MathObject;
use crate::runtime::native_function::{NativeFunction, RawNativeFunction, raw_native};
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::number_constructor::NumberConstructor;
use crate::runtime::number_prototype::NumberPrototype;
use crate::runtime::object::{Object, allocate_object};
use crate::runtime::object_constructor::ObjectConstructor;
use crate::runtime::object_prototype::ObjectPrototype;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::promise_constructor::PromiseConstructor;
use crate::runtime::promise_prototype::PromisePrototype;
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::{PropertyKey, StringMayBeNumber};
use crate::runtime::proxy_constructor::ProxyConstructor;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::reflect_object::ReflectObject;
use crate::runtime::regexp_constructor::RegExpConstructor;
use crate::runtime::regexp_prototype::RegExpPrototype;
use crate::runtime::regexp_string_iterator_prototype::RegExpStringIteratorPrototype;
use crate::runtime::set_constructor::SetConstructor;
use crate::runtime::set_iterator_prototype::SetIteratorPrototype;
use crate::runtime::set_prototype::SetPrototype;
use crate::runtime::shape::Shape;
use crate::runtime::shared_array_buffer_constructor::SharedArrayBufferConstructor;
use crate::runtime::shared_array_buffer_prototype::SharedArrayBufferPrototype;
use crate::runtime::shared_function_instance_data::SharedFunctionInstanceData;
use crate::runtime::string_constructor::StringConstructor;
use crate::runtime::string_iterator_prototype::StringIteratorPrototype;
use crate::runtime::string_prototype::StringPrototype;
use crate::runtime::suppressed_error_constructor::SuppressedErrorConstructor;
use crate::runtime::suppressed_error_prototype::SuppressedErrorPrototype;
use crate::runtime::symbol_constructor::SymbolConstructor;
use crate::runtime::symbol_prototype::SymbolPrototype;
use crate::runtime::temporal::duration_constructor::DurationConstructor;
use crate::runtime::temporal::duration_prototype::DurationPrototype;
use crate::runtime::temporal::instant_constructor::InstantConstructor;
use crate::runtime::temporal::instant_prototype::InstantPrototype;
use crate::runtime::temporal::plain_date_constructor::PlainDateConstructor;
use crate::runtime::temporal::plain_date_prototype::PlainDatePrototype;
use crate::runtime::temporal::plain_date_time_constructor::PlainDateTimeConstructor;
use crate::runtime::temporal::plain_date_time_prototype::PlainDateTimePrototype;
use crate::runtime::temporal::plain_month_day_constructor::PlainMonthDayConstructor;
use crate::runtime::temporal::plain_month_day_prototype::PlainMonthDayPrototype;
use crate::runtime::temporal::plain_time_constructor::PlainTimeConstructor;
use crate::runtime::temporal::plain_time_prototype::PlainTimePrototype;
use crate::runtime::temporal::plain_year_month_constructor::PlainYearMonthConstructor;
use crate::runtime::temporal::plain_year_month_prototype::PlainYearMonthPrototype;
use crate::runtime::temporal::temporal::Temporal;
use crate::runtime::temporal::zoned_date_time_constructor::ZonedDateTimeConstructor;
use crate::runtime::temporal::zoned_date_time_prototype::ZonedDateTimePrototype;
use crate::runtime::typed_array::{
    BigInt64ArrayConstructor, BigInt64ArrayPrototype, BigUint64ArrayConstructor, BigUint64ArrayPrototype,
    Float16ArrayConstructor, Float16ArrayPrototype, Float32ArrayConstructor, Float32ArrayPrototype,
    Float64ArrayConstructor, Float64ArrayPrototype, Int8ArrayConstructor, Int8ArrayPrototype, Int16ArrayConstructor,
    Int16ArrayPrototype, Int32ArrayConstructor, Int32ArrayPrototype, Uint8ArrayConstructor, Uint8ArrayPrototype,
    Uint8ClampedArrayConstructor, Uint8ClampedArrayPrototype, Uint16ArrayConstructor, Uint16ArrayPrototype,
    Uint32ArrayConstructor, Uint32ArrayPrototype,
};
use crate::runtime::typed_array_constructor::TypedArrayConstructor;
use crate::runtime::typed_array_prototype::{
    TypedArrayPrototype, typed_array_species_create_abstract_operation, validate_typed_array_abstract_operation,
};
use crate::runtime::weak_map_constructor::WeakMapConstructor;
use crate::runtime::weak_map_prototype::WeakMapPrototype;
use crate::runtime::weak_ref_constructor::WeakRefConstructor;
use crate::runtime::weak_ref_prototype::WeakRefPrototype;
use crate::runtime::weak_set_constructor::WeakSetConstructor;
use crate::runtime::weak_set_prototype::WeakSetPrototype;
use crate::runtime::wrap_for_valid_iterator_prototype::WrapForValidIteratorPrototype;
use crate::source_code::SourceCode;

pub(crate) static IS_NAN_FUNCTION: crate::layout_forward::RawNativeFunctionPointer = raw_native!(GlobalObject::is_nan);
pub(crate) static IS_FINITE_FUNCTION: crate::layout_forward::RawNativeFunctionPointer =
    raw_native!(GlobalObject::is_finite);
/// %parseInt%, which is also `Number.parseInt`, and which JIT code calls inline.
pub(crate) static PARSE_INT_FUNCTION: crate::layout_forward::RawNativeFunctionPointer =
    raw_native!(GlobalObject::parse_int);

/// The root shape of the host objects of a host class whose own lookup answers for names (see
/// `Intrinsics::shape_for_new_host_object_answering_for_names()`).
#[derive(Trace)]
struct HostClassRootShape {
    /// The address of a host class table, which is static.
    host_class: usize,
    root: Gc<Shape>,
}

/// Declares the intrinsics' slots, which all start out empty.
macro_rules! define_intrinsics {
    ($($slot:ident: $type:ty,)*) => {
        #[repr(C)]
        #[derive(Trace)]
        pub struct Intrinsics {
            header: CellHeader,
            realm: Gc<Realm>,
            $($slot: $type,)*
        }

        impl Intrinsics {
            #[cfg_attr(
                ladybird_gc_lints,
                expect(gc_container_on_stack, reason = "new intrinsics have no root shapes of host classes yet")
            )]
            fn new(realm: Gc<Realm>) -> Self {
                Self {
                    header: CellHeader::for_class(Self::CLASS),
                    realm,
                    $($slot: Default::default(),)*
                }
            }
        }
    };
}

define_intrinsics! {
    empty_object_shape: NullableMember<Shape>,
    new_object_shape: NullableMember<Shape>,
    new_regexp_object_shape: NullableMember<Shape>,
    new_array_shape: NullableMember<Shape>,
    new_promise_shape: NullableMember<Shape>,
    raw_json_object_shape: NullableMember<Shape>,
    // NB: Two objects share a shape only if their own lookups answer for the same names. Property lookup caches apply
    //     what they found for one object to every object of its shape, so an object whose own lookup answers for a
    //     name itself, before its prototype chain does, must not share a shape with an object that left that name to
    //     its prototype chain. Each class of such objects starts from a root shape of its own, which no object of
    //     another class reaches.
    typed_array_root_shape: NullableMember<Shape>,
    host_class_root_shapes: GcRefCell<Vec<HostClassRootShape>>,
    bound_function_shape: NullableMember<Shape>,
    proxy_object_shape: NullableMember<Shape>,

    data_property_descriptor_shape: NullableMember<Shape>,
    accessor_property_descriptor_shape: NullableMember<Shape>,

    iterator_result_object_shape: NullableMember<Shape>,
    iterator_result_object_value_offset: Cell<u32>,
    iterator_result_object_done_offset: Cell<u32>,

    normal_function_prototype_shape: NullableMember<Shape>,
    normal_function_prototype_constructor_offset: Cell<u32>,

    normal_function_shape: NullableMember<Shape>,
    normal_constructor_function_shape: NullableMember<Shape>,
    generator_function_length_offset: Cell<u32>,
    generator_function_name_offset: Cell<u32>,

    async_function_shape: NullableMember<Shape>,
    generator_function_shape: NullableMember<Shape>,
    async_generator_function_shape: NullableMember<Shape>,
    generator_function_prototype_property_offset: Cell<u32>,

    native_function_shape: NullableMember<Shape>,
    native_function_length_offset: Cell<u32>,
    native_function_name_offset: Cell<u32>,

    unmapped_arguments_object_shape: NullableMember<Shape>,
    unmapped_arguments_object_length_offset: Cell<u32>,
    unmapped_arguments_object_well_known_symbol_iterator_offset: Cell<u32>,
    unmapped_arguments_object_callee_offset: Cell<u32>,

    mapped_arguments_object_shape: NullableMember<Shape>,
    mapped_arguments_object_length_offset: Cell<u32>,
    mapped_arguments_object_well_known_symbol_iterator_offset: Cell<u32>,
    mapped_arguments_object_callee_offset: Cell<u32>,

    regexp_builtin_exec_array_shape: NullableMember<Shape>,
    regexp_builtin_exec_array_index_offset: Cell<u32>,
    regexp_builtin_exec_array_input_offset: Cell<u32>,
    regexp_builtin_exec_array_groups_offset: Cell<u32>,

    throw_type_error_accessor: NullableMember<Accessor>,

    // Not included in JS_ENUMERATE_NATIVE_OBJECTS due to missing distinct prototype
    proxy_constructor: NullableMember<ProxyConstructor>,

    // Not included in JS_ENUMERATE_NATIVE_OBJECTS due to missing distinct constructor
    async_from_sync_iterator_prototype: NullableMember<Object>,
    async_generator_prototype: NullableMember<Object>,
    generator_prototype: NullableMember<Object>,
    wrap_for_valid_iterator_prototype: NullableMember<Object>,

    // Not included in JS_ENUMERATE_INTL_OBJECTS due to missing distinct constructor
    intl_segments_prototype: NullableMember<Object>,

    // Global object functions
    eval_function: NullableMember<FunctionObject>,
    is_finite_function: NullableMember<FunctionObject>,
    is_nan_function: NullableMember<FunctionObject>,
    parse_float_function: NullableMember<FunctionObject>,
    parse_int_function: NullableMember<FunctionObject>,
    decode_uri_function: NullableMember<FunctionObject>,
    decode_uri_component_function: NullableMember<FunctionObject>,
    encode_uri_function: NullableMember<FunctionObject>,
    encode_uri_component_function: NullableMember<FunctionObject>,
    escape_function: NullableMember<FunctionObject>,
    unescape_function: NullableMember<FunctionObject>,

    // Namespace/constructor object functions
    array_prototype_values_function: NullableMember<FunctionObject>,
    date_constructor_now_function: NullableMember<FunctionObject>,
    generator_prototype_next_function: NullableMember<FunctionObject>,
    json_parse_function: NullableMember<FunctionObject>,
    json_stringify_function: NullableMember<FunctionObject>,
    object_prototype_to_string_function: NullableMember<FunctionObject>,

    // JS_ENUMERATE_BUILTIN_TYPES
    aggregate_error_constructor: NullableMember<AggregateErrorConstructor>,
    aggregate_error_prototype: NullableMember<Object>,
    array_constructor: NullableMember<ArrayConstructor>,
    array_prototype: NullableMember<Object>,
    array_buffer_constructor: NullableMember<FunctionObject>,
    array_buffer_prototype: NullableMember<Object>,
    async_disposable_stack_constructor: NullableMember<AsyncDisposableStackConstructor>,
    async_disposable_stack_prototype: NullableMember<Object>,
    async_function_constructor: NullableMember<AsyncFunctionConstructor>,
    async_function_prototype: NullableMember<Object>,
    async_generator_function_constructor: NullableMember<AsyncGeneratorFunctionConstructor>,
    async_generator_function_prototype: NullableMember<Object>,
    bigint_constructor: NullableMember<BigIntConstructor>,
    bigint_prototype: NullableMember<Object>,
    boolean_constructor: NullableMember<BooleanConstructor>,
    boolean_prototype: NullableMember<Object>,
    data_view_constructor: NullableMember<FunctionObject>,
    data_view_prototype: NullableMember<Object>,
    date_constructor: NullableMember<FunctionObject>,
    date_prototype: NullableMember<Object>,
    disposable_stack_constructor: NullableMember<DisposableStackConstructor>,
    disposable_stack_prototype: NullableMember<Object>,
    error_constructor: NullableMember<ErrorConstructor>,
    error_prototype: NullableMember<Object>,
    finalization_registry_constructor: NullableMember<FinalizationRegistryConstructor>,
    finalization_registry_prototype: NullableMember<Object>,
    function_constructor: NullableMember<FunctionConstructor>,
    function_prototype: NullableMember<Object>,
    generator_function_constructor: NullableMember<GeneratorFunctionConstructor>,
    generator_function_prototype: NullableMember<Object>,
    iterator_constructor: NullableMember<IteratorConstructor>,
    iterator_prototype: NullableMember<Object>,
    map_constructor: NullableMember<MapConstructor>,
    map_prototype: NullableMember<Object>,
    number_constructor: NullableMember<NumberConstructor>,
    number_prototype: NullableMember<Object>,
    object_constructor: NullableMember<ObjectConstructor>,
    object_prototype: NullableMember<Object>,
    promise_constructor: NullableMember<PromiseConstructor>,
    promise_prototype: NullableMember<Object>,
    regexp_constructor: NullableMember<RegExpConstructor>,
    regexp_prototype: NullableMember<Object>,
    set_constructor: NullableMember<SetConstructor>,
    set_prototype: NullableMember<Object>,
    shared_array_buffer_constructor: NullableMember<FunctionObject>,
    shared_array_buffer_prototype: NullableMember<Object>,
    string_constructor: NullableMember<StringConstructor>,
    string_prototype: NullableMember<Object>,
    suppressed_error_constructor: NullableMember<SuppressedErrorConstructor>,
    suppressed_error_prototype: NullableMember<Object>,
    symbol_constructor: NullableMember<SymbolConstructor>,
    symbol_prototype: NullableMember<Object>,
    weak_map_constructor: NullableMember<WeakMapConstructor>,
    weak_map_prototype: NullableMember<Object>,
    weak_ref_constructor: NullableMember<WeakRefConstructor>,
    weak_ref_prototype: NullableMember<Object>,
    weak_set_constructor: NullableMember<WeakSetConstructor>,
    weak_set_prototype: NullableMember<Object>,
    typed_array_constructor: NullableMember<FunctionObject>,
    typed_array_prototype: NullableMember<Object>,
    eval_error_constructor: NullableMember<EvalErrorConstructor>,
    eval_error_prototype: NullableMember<Object>,
    internal_error_constructor: NullableMember<InternalErrorConstructor>,
    internal_error_prototype: NullableMember<Object>,
    range_error_constructor: NullableMember<RangeErrorConstructor>,
    range_error_prototype: NullableMember<Object>,
    reference_error_constructor: NullableMember<ReferenceErrorConstructor>,
    reference_error_prototype: NullableMember<Object>,
    syntax_error_constructor: NullableMember<SyntaxErrorConstructor>,
    syntax_error_prototype: NullableMember<Object>,
    type_error_constructor: NullableMember<TypeErrorConstructor>,
    type_error_prototype: NullableMember<Object>,
    uri_error_constructor: NullableMember<URIErrorConstructor>,
    uri_error_prototype: NullableMember<Object>,
    uint8_array_constructor: NullableMember<FunctionObject>,
    uint8_array_prototype: NullableMember<Object>,
    uint8_clamped_array_constructor: NullableMember<FunctionObject>,
    uint8_clamped_array_prototype: NullableMember<Object>,
    uint16_array_constructor: NullableMember<FunctionObject>,
    uint16_array_prototype: NullableMember<Object>,
    uint32_array_constructor: NullableMember<FunctionObject>,
    uint32_array_prototype: NullableMember<Object>,
    big_uint64_array_constructor: NullableMember<FunctionObject>,
    big_uint64_array_prototype: NullableMember<Object>,
    int8_array_constructor: NullableMember<FunctionObject>,
    int8_array_prototype: NullableMember<Object>,
    int16_array_constructor: NullableMember<FunctionObject>,
    int16_array_prototype: NullableMember<Object>,
    int32_array_constructor: NullableMember<FunctionObject>,
    int32_array_prototype: NullableMember<Object>,
    big_int64_array_constructor: NullableMember<FunctionObject>,
    big_int64_array_prototype: NullableMember<Object>,
    float16_array_constructor: NullableMember<FunctionObject>,
    float16_array_prototype: NullableMember<Object>,
    float32_array_constructor: NullableMember<FunctionObject>,
    float32_array_prototype: NullableMember<Object>,
    float64_array_constructor: NullableMember<FunctionObject>,
    float64_array_prototype: NullableMember<Object>,

    // JS_ENUMERATE_INTL_OBJECTS
    intl_collator_constructor: NullableMember<FunctionObject>,
    intl_collator_prototype: NullableMember<Object>,
    intl_date_time_format_constructor: NullableMember<FunctionObject>,
    intl_date_time_format_prototype: NullableMember<Object>,
    intl_display_names_constructor: NullableMember<FunctionObject>,
    intl_display_names_prototype: NullableMember<Object>,
    intl_duration_format_constructor: NullableMember<FunctionObject>,
    intl_duration_format_prototype: NullableMember<Object>,
    intl_list_format_constructor: NullableMember<FunctionObject>,
    intl_list_format_prototype: NullableMember<Object>,
    intl_locale_constructor: NullableMember<FunctionObject>,
    intl_locale_prototype: NullableMember<Object>,
    intl_number_format_constructor: NullableMember<FunctionObject>,
    intl_number_format_prototype: NullableMember<Object>,
    intl_plural_rules_constructor: NullableMember<FunctionObject>,
    intl_plural_rules_prototype: NullableMember<Object>,
    intl_relative_time_format_constructor: NullableMember<FunctionObject>,
    intl_relative_time_format_prototype: NullableMember<Object>,
    intl_segmenter_constructor: NullableMember<FunctionObject>,
    intl_segmenter_prototype: NullableMember<Object>,

    // JS_ENUMERATE_TEMPORAL_OBJECTS
    temporal_duration_constructor: NullableMember<FunctionObject>,
    temporal_duration_prototype: NullableMember<Object>,
    temporal_instant_constructor: NullableMember<FunctionObject>,
    temporal_instant_prototype: NullableMember<Object>,
    temporal_plain_date_constructor: NullableMember<FunctionObject>,
    temporal_plain_date_prototype: NullableMember<Object>,
    temporal_plain_date_time_constructor: NullableMember<FunctionObject>,
    temporal_plain_date_time_prototype: NullableMember<Object>,
    temporal_plain_month_day_constructor: NullableMember<FunctionObject>,
    temporal_plain_month_day_prototype: NullableMember<Object>,
    temporal_plain_time_constructor: NullableMember<FunctionObject>,
    temporal_plain_time_prototype: NullableMember<Object>,
    temporal_plain_year_month_constructor: NullableMember<FunctionObject>,
    temporal_plain_year_month_prototype: NullableMember<Object>,
    temporal_zoned_date_time_constructor: NullableMember<FunctionObject>,
    temporal_zoned_date_time_prototype: NullableMember<Object>,

    // JS_ENUMERATE_BUILTIN_NAMESPACE_OBJECTS
    atomics_object: NullableMember<Object>,
    console_object: NullableMember<ConsoleObject>,
    intl_object: NullableMember<Object>,
    json_object: NullableMember<Object>,
    math_object: NullableMember<Object>,
    reflect_object: NullableMember<Object>,
    temporal_object: NullableMember<Object>,

    // JS_ENUMERATE_ITERATOR_PROTOTYPES
    array_iterator_prototype: NullableMember<Object>,
    async_iterator_prototype: NullableMember<Object>,
    intl_segment_iterator_prototype: NullableMember<Object>,
    iterator_helper_prototype: NullableMember<Object>,
    map_iterator_prototype: NullableMember<Object>,
    regexp_string_iterator_prototype: NullableMember<Object>,
    set_iterator_prototype: NullableMember<Object>,
    string_iterator_prototype: NullableMember<Object>,

    // JS_ENUMERATE_NATIVE_JAVASCRIPT_BACKED_ABSTRACT_OPERATIONS
    async_iterator_close_abstract_operation_function: NullableMember<NativeJavaScriptBackedFunction>,
    get_method_abstract_operation_function: NullableMember<NativeJavaScriptBackedFunction>,
    get_iterator_direct_abstract_operation_function: NullableMember<NativeJavaScriptBackedFunction>,
    get_iterator_from_method_abstract_operation_function: NullableMember<NativeJavaScriptBackedFunction>,
    iterator_complete_abstract_operation_function: NullableMember<NativeJavaScriptBackedFunction>,
    map_array_iterator_values_abstract_operation_function: NullableMember<NativeJavaScriptBackedFunction>,
    map_to_typed_array_abstract_operation_function: NullableMember<NativeJavaScriptBackedFunction>,
    sort_items_abstract_operation_function: NullableMember<NativeJavaScriptBackedFunction>,

    // JS_ENUMERATE_NATIVE_JAVASCRIPT_BACKED_ARRAY_CONSTRUCTOR_FUNCTIONS
    from_async_array_constructor_function: NullableMember<NativeJavaScriptBackedFunction>,

    // JS_ENUMERATE_NATIVE_JAVASCRIPT_BACKED_ARRAY_PROTOTYPE_FUNCTIONS
    every_array_prototype_function: NullableMember<NativeJavaScriptBackedFunction>,
    filter_array_prototype_function: NullableMember<NativeJavaScriptBackedFunction>,
    find_array_prototype_function: NullableMember<NativeJavaScriptBackedFunction>,
    find_index_array_prototype_function: NullableMember<NativeJavaScriptBackedFunction>,
    find_last_array_prototype_function: NullableMember<NativeJavaScriptBackedFunction>,
    find_last_index_array_prototype_function: NullableMember<NativeJavaScriptBackedFunction>,
    for_each_array_prototype_function: NullableMember<NativeJavaScriptBackedFunction>,
    map_array_prototype_function: NullableMember<NativeJavaScriptBackedFunction>,
    reduce_array_prototype_function: NullableMember<NativeJavaScriptBackedFunction>,
    reduce_right_array_prototype_function: NullableMember<NativeJavaScriptBackedFunction>,
    some_array_prototype_function: NullableMember<NativeJavaScriptBackedFunction>,

    array_species_create_abstract_operation_function: NullableMember<FunctionObject>,
    close_array_iterator_and_throw_abstract_operation_function: NullableMember<FunctionObject>,
    copy_packed_array_abstract_operation_function: NullableMember<FunctionObject>,
    typed_array_species_create_abstract_operation_function: NullableMember<FunctionObject>,
    validate_typed_array_abstract_operation_function: NullableMember<FunctionObject>,

    default_collator: NullableMember<Collator>,
}

define_cell!(Intrinsics, Other);

/// The intrinsic in `slot`, which CreateIntrinsics creates unless it comes with a part of the runtime that does not
/// exist yet.
fn created_intrinsic<T>(slot: &NullableMember<T>, name: &str) -> Gc<T> {
    slot.get()
        .unwrap_or_else(|| unimplemented_runtime_function(&format!("the realm intrinsic {name}"), 0))
}

/// Accessors for the intrinsics CreateIntrinsics creates up front, and the property offsets of its premade shapes.
macro_rules! created_intrinsics {
    (cells { $($name:ident: $type:ty => $description:literal,)* } offsets { $($offset:ident,)* }) => {
        impl Intrinsics {
            $(
                pub fn $name(&self) -> Gc<$type> {
                    created_intrinsic(&self.$name, $description)
                }
            )*
            $(
                pub fn $offset(&self) -> u32 {
                    self.$offset.get()
                }
            )*
        }
    };
}

created_intrinsics! {
    cells {
        empty_object_shape: Shape => "empty object shape",
        new_object_shape: Shape => "new object shape",
        iterator_result_object_shape: Shape => "iterator result object shape",
        normal_function_prototype_shape: Shape => "normal function prototype shape",
        normal_function_shape: Shape => "normal function shape",
        normal_constructor_function_shape: Shape => "normal constructor function shape",
        async_function_shape: Shape => "async function shape",
        generator_function_shape: Shape => "generator function shape",
        async_generator_function_shape: Shape => "async generator function shape",
        native_function_shape: Shape => "native function shape",
        unmapped_arguments_object_shape: Shape => "unmapped arguments object shape",
        mapped_arguments_object_shape: Shape => "mapped arguments object shape",
        regexp_builtin_exec_array_shape: Shape => "RegExpBuiltinExec array shape",
        throw_type_error_accessor: Accessor => "%ThrowTypeError% accessor",
        proxy_constructor: ProxyConstructor => "%Proxy%",
        async_from_sync_iterator_prototype: Object => "%AsyncFromSyncIteratorPrototype%",
        async_generator_prototype: Object => "%AsyncGeneratorPrototype%",
        generator_prototype: Object => "%GeneratorPrototype%",
        wrap_for_valid_iterator_prototype: Object => "%WrapForValidIteratorPrototype%",
        intl_segments_prototype: Object => "%IntlSegmentsPrototype%",
        eval_function: FunctionObject => "%eval%",
        is_finite_function: FunctionObject => "%isFinite%",
        is_nan_function: FunctionObject => "%isNaN%",
        parse_float_function: FunctionObject => "%parseFloat%",
        parse_int_function: FunctionObject => "%parseInt%",
        decode_uri_function: FunctionObject => "%decodeURI%",
        decode_uri_component_function: FunctionObject => "%decodeURIComponent%",
        encode_uri_function: FunctionObject => "%encodeURI%",
        encode_uri_component_function: FunctionObject => "%encodeURIComponent%",
        escape_function: FunctionObject => "%escape%",
        unescape_function: FunctionObject => "%unescape%",
        array_prototype_values_function: FunctionObject => "%Array.prototype.values%",
        date_constructor_now_function: FunctionObject => "%Date.now%",
        generator_prototype_next_function: FunctionObject => "%GeneratorFunction.prototype.prototype.next%",
        json_parse_function: FunctionObject => "%JSON.parse%",
        json_stringify_function: FunctionObject => "%JSON.stringify%",
        object_prototype_to_string_function: FunctionObject => "%Object.prototype.toString%",
        array_iterator_prototype: Object => "%ArrayIteratorPrototype%",
        async_iterator_prototype: Object => "%AsyncIteratorPrototype%",
        intl_segment_iterator_prototype: Object => "%IntlSegmentIteratorPrototype%",
        iterator_helper_prototype: Object => "%IteratorHelperPrototype%",
        map_iterator_prototype: Object => "%MapIteratorPrototype%",
        regexp_string_iterator_prototype: Object => "%RegExpStringIteratorPrototype%",
        set_iterator_prototype: Object => "%SetIteratorPrototype%",
        string_iterator_prototype: Object => "%StringIteratorPrototype%",
    }
    offsets {
        iterator_result_object_value_offset,
        iterator_result_object_done_offset,
        normal_function_prototype_constructor_offset,
        generator_function_length_offset,
        generator_function_name_offset,
        generator_function_prototype_property_offset,
        native_function_length_offset,
        native_function_name_offset,
        unmapped_arguments_object_length_offset,
        unmapped_arguments_object_well_known_symbol_iterator_offset,
        unmapped_arguments_object_callee_offset,
        mapped_arguments_object_length_offset,
        mapped_arguments_object_well_known_symbol_iterator_offset,
        mapped_arguments_object_callee_offset,
        regexp_builtin_exec_array_index_offset,
        regexp_builtin_exec_array_input_offset,
        regexp_builtin_exec_array_groups_offset,
    }
}

/// The lazy accessors of a constructor and its prototype, which create both the first time either is asked for.
macro_rules! builtin_type_accessors {
    ($($prototype:ident, $constructor:ident: $constructor_type:ty, $initialize:ident;)*) => {
        impl Intrinsics {
            $(
                pub fn $constructor(&self, vm: &Vm) -> Gc<$constructor_type> {
                    if self.$constructor.get().is_none() {
                        self.$initialize(vm);
                    }
                    self.$constructor.get().expect("initializing a builtin type creates its constructor")
                }

                pub fn $prototype(&self, vm: &Vm) -> Gc<Object> {
                    if self.$prototype.get().is_none() {
                        self.$initialize(vm);
                    }
                    self.$prototype.get().expect("initializing a builtin type creates its prototype")
                }
            )*
        }
    };
}

builtin_type_accessors! {
    aggregate_error_prototype, aggregate_error_constructor: AggregateErrorConstructor, initialize_aggregate_error;
    array_prototype, array_constructor: ArrayConstructor, initialize_array;
    array_buffer_prototype, array_buffer_constructor: FunctionObject, initialize_array_buffer;
    async_disposable_stack_prototype, async_disposable_stack_constructor: AsyncDisposableStackConstructor, initialize_async_disposable_stack;
    async_function_prototype, async_function_constructor: AsyncFunctionConstructor, initialize_async_function;
    async_generator_function_prototype, async_generator_function_constructor: AsyncGeneratorFunctionConstructor, initialize_async_generator_function;
    bigint_prototype, bigint_constructor: BigIntConstructor, initialize_bigint;
    boolean_prototype, boolean_constructor: BooleanConstructor, initialize_boolean;
    data_view_prototype, data_view_constructor: FunctionObject, initialize_data_view;
    date_prototype, date_constructor: FunctionObject, initialize_date;
    disposable_stack_prototype, disposable_stack_constructor: DisposableStackConstructor, initialize_disposable_stack;
    error_prototype, error_constructor: ErrorConstructor, initialize_error;
    finalization_registry_prototype, finalization_registry_constructor: FinalizationRegistryConstructor, initialize_finalization_registry;
    function_prototype, function_constructor: FunctionConstructor, initialize_function;
    generator_function_prototype, generator_function_constructor: GeneratorFunctionConstructor, initialize_generator_function;
    iterator_prototype, iterator_constructor: IteratorConstructor, initialize_iterator;
    map_prototype, map_constructor: MapConstructor, initialize_map;
    number_prototype, number_constructor: NumberConstructor, initialize_number;
    object_prototype, object_constructor: ObjectConstructor, initialize_object;
    promise_prototype, promise_constructor: PromiseConstructor, initialize_promise;
    regexp_prototype, regexp_constructor: RegExpConstructor, initialize_regexp;
    set_prototype, set_constructor: SetConstructor, initialize_set;
    shared_array_buffer_prototype, shared_array_buffer_constructor: FunctionObject, initialize_shared_array_buffer;
    string_prototype, string_constructor: StringConstructor, initialize_string;
    suppressed_error_prototype, suppressed_error_constructor: SuppressedErrorConstructor, initialize_suppressed_error;
    symbol_prototype, symbol_constructor: SymbolConstructor, initialize_symbol;
    weak_map_prototype, weak_map_constructor: WeakMapConstructor, initialize_weak_map;
    weak_ref_prototype, weak_ref_constructor: WeakRefConstructor, initialize_weak_ref;
    weak_set_prototype, weak_set_constructor: WeakSetConstructor, initialize_weak_set;
    typed_array_prototype, typed_array_constructor: FunctionObject, initialize_typed_array;
    eval_error_prototype, eval_error_constructor: EvalErrorConstructor, initialize_eval_error;
    internal_error_prototype, internal_error_constructor: InternalErrorConstructor, initialize_internal_error;
    range_error_prototype, range_error_constructor: RangeErrorConstructor, initialize_range_error;
    reference_error_prototype, reference_error_constructor: ReferenceErrorConstructor, initialize_reference_error;
    syntax_error_prototype, syntax_error_constructor: SyntaxErrorConstructor, initialize_syntax_error;
    type_error_prototype, type_error_constructor: TypeErrorConstructor, initialize_type_error;
    uri_error_prototype, uri_error_constructor: URIErrorConstructor, initialize_uri_error;
    uint8_array_prototype, uint8_array_constructor: FunctionObject, initialize_uint8_array;
    uint8_clamped_array_prototype, uint8_clamped_array_constructor: FunctionObject, initialize_uint8_clamped_array;
    uint16_array_prototype, uint16_array_constructor: FunctionObject, initialize_uint16_array;
    uint32_array_prototype, uint32_array_constructor: FunctionObject, initialize_uint32_array;
    big_uint64_array_prototype, big_uint64_array_constructor: FunctionObject, initialize_big_uint64_array;
    int8_array_prototype, int8_array_constructor: FunctionObject, initialize_int8_array;
    int16_array_prototype, int16_array_constructor: FunctionObject, initialize_int16_array;
    int32_array_prototype, int32_array_constructor: FunctionObject, initialize_int32_array;
    big_int64_array_prototype, big_int64_array_constructor: FunctionObject, initialize_big_int64_array;
    float16_array_prototype, float16_array_constructor: FunctionObject, initialize_float16_array;
    float32_array_prototype, float32_array_constructor: FunctionObject, initialize_float32_array;
    float64_array_prototype, float64_array_constructor: FunctionObject, initialize_float64_array;
    intl_collator_prototype, intl_collator_constructor: FunctionObject, initialize_intl_collator;
    intl_date_time_format_prototype, intl_date_time_format_constructor: FunctionObject, initialize_intl_date_time_format;
    intl_display_names_prototype, intl_display_names_constructor: FunctionObject, initialize_intl_display_names;
    intl_duration_format_prototype, intl_duration_format_constructor: FunctionObject, initialize_intl_duration_format;
    intl_list_format_prototype, intl_list_format_constructor: FunctionObject, initialize_intl_list_format;
    intl_locale_prototype, intl_locale_constructor: FunctionObject, initialize_intl_locale;
    intl_number_format_prototype, intl_number_format_constructor: FunctionObject, initialize_intl_number_format;
    intl_plural_rules_prototype, intl_plural_rules_constructor: FunctionObject, initialize_intl_plural_rules;
    intl_relative_time_format_prototype, intl_relative_time_format_constructor: FunctionObject, initialize_intl_relative_time_format;
    intl_segmenter_prototype, intl_segmenter_constructor: FunctionObject, initialize_intl_segmenter;
    temporal_duration_prototype, temporal_duration_constructor: FunctionObject, initialize_temporal_duration;
    temporal_instant_prototype, temporal_instant_constructor: FunctionObject, initialize_temporal_instant;
    temporal_plain_date_prototype, temporal_plain_date_constructor: FunctionObject, initialize_temporal_plain_date;
    temporal_plain_date_time_prototype, temporal_plain_date_time_constructor: FunctionObject, initialize_temporal_plain_date_time;
    temporal_plain_month_day_prototype, temporal_plain_month_day_constructor: FunctionObject, initialize_temporal_plain_month_day;
    temporal_plain_time_prototype, temporal_plain_time_constructor: FunctionObject, initialize_temporal_plain_time;
    temporal_plain_year_month_prototype, temporal_plain_year_month_constructor: FunctionObject, initialize_temporal_plain_year_month;
    temporal_zoned_date_time_prototype, temporal_zoned_date_time_constructor: FunctionObject, initialize_temporal_zoned_date_time;
}

/// Intrinsics::initialize_snake_name() for the builtin types whose constructor and prototype create no other
/// intrinsics: creates the prototype and the constructor, and links them with initialize_constructor().
macro_rules! initialize_builtin_types {
    ($($initialize:ident: $prototype:ident: $prototype_type:ty, $constructor:ident: $constructor_type:ty, $name:ident;)*) => {
        impl Intrinsics {
            $(
                fn $initialize(&self, vm: &Vm) {
                    assert!(self.$prototype.get().is_none());
                    assert!(self.$constructor.get().is_none());
                    let prototype = <$prototype_type>::create(vm, self.realm);
                    self.$prototype.set(Some(prototype.upcast()));
                    let constructor = <$constructor_type>::create(vm, self.realm);
                    self.$constructor.set(Some(constructor));

                    initialize_constructor(
                        vm,
                        &NAMES.$name,
                        &constructor,
                        Some(prototype.upcast()),
                        PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE),
                    );
                }
            )*
        }
    };
}

initialize_builtin_types! {
    initialize_aggregate_error: aggregate_error_prototype: AggregateErrorPrototype, aggregate_error_constructor: AggregateErrorConstructor, AggregateError;
    initialize_array: array_prototype: ArrayPrototype, array_constructor: ArrayConstructor, Array;
    initialize_async_disposable_stack: async_disposable_stack_prototype: AsyncDisposableStackPrototype, async_disposable_stack_constructor: AsyncDisposableStackConstructor, AsyncDisposableStack;
    initialize_async_function: async_function_prototype: AsyncFunctionPrototype, async_function_constructor: AsyncFunctionConstructor, AsyncFunction;
    initialize_async_generator_function: async_generator_function_prototype: AsyncGeneratorFunctionPrototype, async_generator_function_constructor: AsyncGeneratorFunctionConstructor, AsyncGeneratorFunction;
    initialize_bigint: bigint_prototype: BigIntPrototype, bigint_constructor: BigIntConstructor, BigInt;
    initialize_boolean: boolean_prototype: BooleanPrototype, boolean_constructor: BooleanConstructor, Boolean;
    initialize_disposable_stack: disposable_stack_prototype: DisposableStackPrototype, disposable_stack_constructor: DisposableStackConstructor, DisposableStack;
    initialize_error: error_prototype: ErrorPrototype, error_constructor: ErrorConstructor, Error;
    initialize_finalization_registry: finalization_registry_prototype: FinalizationRegistryPrototype, finalization_registry_constructor: FinalizationRegistryConstructor, FinalizationRegistry;
    initialize_function: function_prototype: FunctionPrototype, function_constructor: FunctionConstructor, Function;
    initialize_generator_function: generator_function_prototype: GeneratorFunctionPrototype, generator_function_constructor: GeneratorFunctionConstructor, GeneratorFunction;
    initialize_map: map_prototype: MapPrototype, map_constructor: MapConstructor, Map;
    initialize_number: number_prototype: NumberPrototype, number_constructor: NumberConstructor, Number;
    initialize_object: object_prototype: ObjectPrototype, object_constructor: ObjectConstructor, Object;
    initialize_promise: promise_prototype: PromisePrototype, promise_constructor: PromiseConstructor, Promise;
    initialize_regexp: regexp_prototype: RegExpPrototype, regexp_constructor: RegExpConstructor, RegExp;
    initialize_set: set_prototype: SetPrototype, set_constructor: SetConstructor, Set;
    initialize_string: string_prototype: StringPrototype, string_constructor: StringConstructor, String;
    initialize_suppressed_error: suppressed_error_prototype: SuppressedErrorPrototype, suppressed_error_constructor: SuppressedErrorConstructor, SuppressedError;
    initialize_symbol: symbol_prototype: SymbolPrototype, symbol_constructor: SymbolConstructor, Symbol;
    initialize_weak_map: weak_map_prototype: WeakMapPrototype, weak_map_constructor: WeakMapConstructor, WeakMap;
    initialize_weak_ref: weak_ref_prototype: WeakRefPrototype, weak_ref_constructor: WeakRefConstructor, WeakRef;
    initialize_weak_set: weak_set_prototype: WeakSetPrototype, weak_set_constructor: WeakSetConstructor, WeakSet;
    initialize_eval_error: eval_error_prototype: EvalErrorPrototype, eval_error_constructor: EvalErrorConstructor, EvalError;
    initialize_internal_error: internal_error_prototype: InternalErrorPrototype, internal_error_constructor: InternalErrorConstructor, InternalError;
    initialize_range_error: range_error_prototype: RangeErrorPrototype, range_error_constructor: RangeErrorConstructor, RangeError;
    initialize_reference_error: reference_error_prototype: ReferenceErrorPrototype, reference_error_constructor: ReferenceErrorConstructor, ReferenceError;
    initialize_syntax_error: syntax_error_prototype: SyntaxErrorPrototype, syntax_error_constructor: SyntaxErrorConstructor, SyntaxError;
    initialize_type_error: type_error_prototype: TypeErrorPrototype, type_error_constructor: TypeErrorConstructor, TypeError;
    initialize_uri_error: uri_error_prototype: URIErrorPrototype, uri_error_constructor: URIErrorConstructor, URIError;
}

/// Intrinsics::initialize_snake_name() for the builtin types whose constructor slot holds a FunctionObject.
macro_rules! initialize_builtin_function_types {
    ($($initialize:ident: $prototype:ident: $prototype_type:ty, $constructor:ident: $constructor_type:ty, $name:ident;)*) => {
        impl Intrinsics {
            $(
                fn $initialize(&self, vm: &Vm) {
                    assert!(self.$prototype.get().is_none());
                    assert!(self.$constructor.get().is_none());
                    let prototype = <$prototype_type>::create(vm, self.realm);
                    self.$prototype.set(Some(prototype.upcast()));
                    let constructor = <$constructor_type>::create(vm, self.realm);
                    self.$constructor.set(Some(constructor.upcast()));

                    initialize_constructor(
                        vm,
                        &NAMES.$name,
                        &constructor,
                        Some(prototype.upcast()),
                        PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE),
                    );
                }
            )*
        }
    };
}

initialize_builtin_function_types! {
    initialize_array_buffer: array_buffer_prototype: ArrayBufferPrototype, array_buffer_constructor: ArrayBufferConstructor, ArrayBuffer;
    initialize_data_view: data_view_prototype: DataViewPrototype, data_view_constructor: DataViewConstructor, DataView;
    initialize_date: date_prototype: DatePrototype, date_constructor: DateConstructor, Date;
    initialize_shared_array_buffer: shared_array_buffer_prototype: SharedArrayBufferPrototype, shared_array_buffer_constructor: SharedArrayBufferConstructor, SharedArrayBuffer;
    initialize_typed_array: typed_array_prototype: TypedArrayPrototype, typed_array_constructor: TypedArrayConstructor, TypedArray;
    initialize_intl_collator: intl_collator_prototype: CollatorPrototype, intl_collator_constructor: CollatorConstructor, Collator;
    initialize_intl_date_time_format: intl_date_time_format_prototype: DateTimeFormatPrototype, intl_date_time_format_constructor: DateTimeFormatConstructor, DateTimeFormat;
    initialize_intl_display_names: intl_display_names_prototype: DisplayNamesPrototype, intl_display_names_constructor: DisplayNamesConstructor, DisplayNames;
    initialize_intl_duration_format: intl_duration_format_prototype: DurationFormatPrototype, intl_duration_format_constructor: DurationFormatConstructor, DurationFormat;
    initialize_intl_list_format: intl_list_format_prototype: ListFormatPrototype, intl_list_format_constructor: ListFormatConstructor, ListFormat;
    initialize_intl_locale: intl_locale_prototype: LocalePrototype, intl_locale_constructor: LocaleConstructor, Locale;
    initialize_intl_number_format: intl_number_format_prototype: NumberFormatPrototype, intl_number_format_constructor: NumberFormatConstructor, NumberFormat;
    initialize_intl_plural_rules: intl_plural_rules_prototype: PluralRulesPrototype, intl_plural_rules_constructor: PluralRulesConstructor, PluralRules;
    initialize_intl_relative_time_format: intl_relative_time_format_prototype: RelativeTimeFormatPrototype, intl_relative_time_format_constructor: RelativeTimeFormatConstructor, RelativeTimeFormat;
    initialize_intl_segmenter: intl_segmenter_prototype: SegmenterPrototype, intl_segmenter_constructor: SegmenterConstructor, Segmenter;
    initialize_temporal_duration: temporal_duration_prototype: DurationPrototype, temporal_duration_constructor: DurationConstructor, Duration;
    initialize_temporal_instant: temporal_instant_prototype: InstantPrototype, temporal_instant_constructor: InstantConstructor, Instant;
    initialize_temporal_plain_date: temporal_plain_date_prototype: PlainDatePrototype, temporal_plain_date_constructor: PlainDateConstructor, PlainDate;
    initialize_temporal_plain_date_time: temporal_plain_date_time_prototype: PlainDateTimePrototype, temporal_plain_date_time_constructor: PlainDateTimeConstructor, PlainDateTime;
    initialize_temporal_plain_month_day: temporal_plain_month_day_prototype: PlainMonthDayPrototype, temporal_plain_month_day_constructor: PlainMonthDayConstructor, PlainMonthDay;
    initialize_temporal_plain_time: temporal_plain_time_prototype: PlainTimePrototype, temporal_plain_time_constructor: PlainTimeConstructor, PlainTime;
    initialize_temporal_plain_year_month: temporal_plain_year_month_prototype: PlainYearMonthPrototype, temporal_plain_year_month_constructor: PlainYearMonthConstructor, PlainYearMonth;
    initialize_temporal_zoned_date_time: temporal_zoned_date_time_prototype: ZonedDateTimePrototype, temporal_zoned_date_time_constructor: ZonedDateTimeConstructor, ZonedDateTime;
}

/// Intrinsics::initialize_snake_name() for the typed arrays, whose prototypes and constructors extend %TypedArray%'s.
macro_rules! initialize_typed_array_types {
    ($($initialize:ident: $prototype:ident: $prototype_type:ty, $constructor:ident: $constructor_type:ty, $name:ident;)*) => {
        impl Intrinsics {
            $(
                fn $initialize(&self, vm: &Vm) {
                    assert!(self.$prototype.get().is_none());
                    assert!(self.$constructor.get().is_none());
                    let prototype = <$prototype_type>::create(vm, self.realm, self.typed_array_prototype(vm));
                    self.$prototype.set(Some(prototype.upcast()));
                    let constructor =
                        <$constructor_type>::create(vm, self.realm, self.typed_array_constructor(vm).upcast());
                    self.$constructor.set(Some(constructor.upcast()));

                    initialize_constructor(
                        vm,
                        &NAMES.$name,
                        &constructor,
                        Some(prototype.upcast()),
                        PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE),
                    );
                }
            )*
        }
    };
}

initialize_typed_array_types! {
    initialize_uint8_array: uint8_array_prototype: Uint8ArrayPrototype, uint8_array_constructor: Uint8ArrayConstructor, Uint8Array;
    initialize_uint8_clamped_array: uint8_clamped_array_prototype: Uint8ClampedArrayPrototype, uint8_clamped_array_constructor: Uint8ClampedArrayConstructor, Uint8ClampedArray;
    initialize_uint16_array: uint16_array_prototype: Uint16ArrayPrototype, uint16_array_constructor: Uint16ArrayConstructor, Uint16Array;
    initialize_uint32_array: uint32_array_prototype: Uint32ArrayPrototype, uint32_array_constructor: Uint32ArrayConstructor, Uint32Array;
    initialize_big_uint64_array: big_uint64_array_prototype: BigUint64ArrayPrototype, big_uint64_array_constructor: BigUint64ArrayConstructor, BigUint64Array;
    initialize_int8_array: int8_array_prototype: Int8ArrayPrototype, int8_array_constructor: Int8ArrayConstructor, Int8Array;
    initialize_int16_array: int16_array_prototype: Int16ArrayPrototype, int16_array_constructor: Int16ArrayConstructor, Int16Array;
    initialize_int32_array: int32_array_prototype: Int32ArrayPrototype, int32_array_constructor: Int32ArrayConstructor, Int32Array;
    initialize_big_int64_array: big_int64_array_prototype: BigInt64ArrayPrototype, big_int64_array_constructor: BigInt64ArrayConstructor, BigInt64Array;
    initialize_float16_array: float16_array_prototype: Float16ArrayPrototype, float16_array_constructor: Float16ArrayConstructor, Float16Array;
    initialize_float32_array: float32_array_prototype: Float32ArrayPrototype, float32_array_constructor: Float32ArrayConstructor, Float32Array;
    initialize_float64_array: float64_array_prototype: Float64ArrayPrototype, float64_array_constructor: Float64ArrayConstructor, Float64Array;
}

/// The lazy accessors of the namespace objects, which create the object the first time it is asked for.
macro_rules! namespace_object_accessors {
    ($($name:ident: $type:ty;)*) => {
        impl Intrinsics {
            $(
                pub fn $name(&self, vm: &Vm) -> Gc<Object> {
                    if self.$name.get().is_none() {
                        self.$name.set(Some(<$type>::create(vm, self.realm).upcast()));
                    }
                    self.$name.get().expect("the namespace object was just created")
                }
            )*
        }
    };
}

namespace_object_accessors! {
    atomics_object: AtomicsObject;
    intl_object: Intl;
    json_object: JSONObject;
    math_object: MathObject;
    temporal_object: Temporal;
}

fn abstract_operations_source() -> &'static str {
    include_str!("../../../Runtime/JavaScriptImplementations/AbstractOperations.js")
}

fn array_constructor_source() -> &'static str {
    include_str!("../../../Runtime/JavaScriptImplementations/ArrayConstructor.js")
}

fn array_prototype_source() -> &'static str {
    include_str!("../../../Runtime/JavaScriptImplementations/ArrayPrototype.js")
}

/// The shared data of each named function a builtin file declares at its top level, in source order.
pub(crate) fn parse_builtin_file<'vm>(
    vm: &'vm Vm,
    script_text: &'static str,
) -> MarkedVec<'vm, Gc<SharedFunctionInstanceData>> {
    // Every realm on this thread declares the same builtin files, so each is parsed once and its parse shared.
    type BuiltinFile = (Rc<SourceCode>, Vec<crate::compile::SharedFunctionDescription>);
    thread_local! {
        static PARSED_BUILTIN_FILES: RefCell<HashMap<(usize, usize), Rc<BuiltinFile>>> =
            RefCell::new(HashMap::new());
    }
    let parsed_file = PARSED_BUILTIN_FILES.with(|files| {
        files
            .borrow_mut()
            .entry((script_text.as_ptr() as usize, script_text.len()))
            .or_insert_with(|| {
                let code = SourceCode::create(
                    Utf16String::from_utf8("BuiltinFile"),
                    Utf16String::from_utf8(script_text),
                );
                let parsed = crate::compile::parse_builtin_file(&code.code());
                Rc::new((code, parsed))
            })
            .clone()
    });
    let (code, descriptions) = &*parsed_file;

    let shared_data_list = MarkedVec::new(vm);
    for description in descriptions {
        shared_data_list.push(SharedFunctionInstanceData::create(vm, description, true, Some(code)));
    }
    shared_data_list
}

/// The accessors of the functions a builtin file written in JavaScript declares. The first time one of them is asked
/// for, `$create` parses the file once and creates all of them.
macro_rules! native_javascript_backed_function_accessors {
    ($source:ident, $create:ident { $($name:ident: $function_name:literal, $length:literal;)* }) => {
        impl Intrinsics {
            fn $create(&self, vm: &Vm) {
                let shared_data_list = parse_builtin_file(vm, $source());
                for &shared_data in shared_data_list.values().iter() {
                    let function_name = shared_data.name();
                    $(
                        if function_name == Utf16FlyString::from_utf8($function_name) {
                            self.$name.set(Some(NativeJavaScriptBackedFunction::create(
                                vm,
                                self.realm,
                                shared_data,
                                &PropertyKey::from_fly_string(function_name.clone(), StringMayBeNumber::No),
                                $length,
                            )));
                        }
                    )*
                }
            }

            $(
                pub fn $name(&self, vm: &Vm) -> Gc<NativeJavaScriptBackedFunction> {
                    if self.$name.get().is_none() {
                        self.$create(vm);
                    }
                    self.$name.get().expect(concat!("the builtin file declares ", $function_name))
                }
            )*
        }
    };
}

// JS_ENUMERATE_NATIVE_JAVASCRIPT_BACKED_ABSTRACT_OPERATIONS
native_javascript_backed_function_accessors!(abstract_operations_source, create_abstract_operation_functions {
    async_iterator_close_abstract_operation_function: "AsyncIteratorClose", 3;
    get_method_abstract_operation_function: "GetMethod", 2;
    get_iterator_direct_abstract_operation_function: "GetIteratorDirect", 1;
    get_iterator_from_method_abstract_operation_function: "GetIteratorFromMethod", 2;
    iterator_complete_abstract_operation_function: "IteratorComplete", 1;
    map_array_iterator_values_abstract_operation_function: "MapArrayIteratorValues", 5;
    map_to_typed_array_abstract_operation_function: "MapToTypedArray", 5;
    sort_items_abstract_operation_function: "SortItems", 2;
});

// JS_ENUMERATE_NATIVE_JAVASCRIPT_BACKED_ARRAY_CONSTRUCTOR_FUNCTIONS
native_javascript_backed_function_accessors!(array_constructor_source, create_array_constructor_functions {
    from_async_array_constructor_function: "fromAsync", 1;
});

// JS_ENUMERATE_NATIVE_JAVASCRIPT_BACKED_ARRAY_PROTOTYPE_FUNCTIONS
native_javascript_backed_function_accessors!(array_prototype_source, create_array_prototype_functions {
    every_array_prototype_function: "every", 1;
    filter_array_prototype_function: "filter", 1;
    find_array_prototype_function: "find", 1;
    find_index_array_prototype_function: "findIndex", 1;
    find_last_array_prototype_function: "findLast", 1;
    find_last_index_array_prototype_function: "findLastIndex", 1;
    for_each_array_prototype_function: "forEach", 1;
    map_array_prototype_function: "map", 1;
    reduce_array_prototype_function: "reduce", 1;
    reduce_right_array_prototype_function: "reduceRight", 1;
    some_array_prototype_function: "some", 1;
});

/// The accessors of the native functions behind abstract operations in builtin files, which are made when asked for.
macro_rules! native_abstract_operation_accessors {
    ($($accessor:ident: $name:literal, $function:expr, $length:literal;)*) => {
        impl Intrinsics {
            $(
                pub fn $accessor(&self, vm: &Vm) -> Gc<FunctionObject> {
                    if let Some(function) = self.$accessor.get() {
                        return function;
                    }
                    let name = PropertyKey::from(Utf16FlyString::from_utf8($name));
                    let function =
                        RawNativeFunction::create(vm, $function, $length, &name, Some(self.realm), None, None).upcast();
                    self.$accessor.set(Some(function));
                    function
                }
            )*
        }
    };
}

native_abstract_operation_accessors! {
    array_species_create_abstract_operation_function: "ArraySpeciesCreate", ARRAY_SPECIES_CREATE_FUNCTION, 2;
    close_array_iterator_and_throw_abstract_operation_function:
        "CloseArrayIteratorAndThrow", raw_native!(close_array_iterator_and_throw_abstract_operation), 3;
    copy_packed_array_abstract_operation_function:
        "CopyPackedArray", raw_native!(copy_packed_array_abstract_operation), 1;
    typed_array_species_create_abstract_operation_function:
        "TypedArraySpeciesCreate", raw_native!(typed_array_species_create_abstract_operation), 2;
    validate_typed_array_abstract_operation_function:
        "ValidateTypedArray", raw_native!(validate_typed_array_abstract_operation), 1;
}

/// The function behind `ArraySpeciesCreate()` in builtin files.
pub(crate) static ARRAY_SPECIES_CREATE_FUNCTION: crate::layout_forward::RawNativeFunctionPointer =
    raw_native!(array_species_create_abstract_operation);

/// The largest array whose elements ArraySpeciesCreate() in builtin files makes room for up front.
const MAX_RESERVED_SPECIES_CAPACITY: u32 = 1 << 16;

/// ArraySpeciesCreate ( originalArray, length ), for builtin files.
fn array_species_create_abstract_operation(vm: &Vm) -> ThrowCompletionOr<Value> {
    let original_array = vm.argument(0).as_object();
    let length = vm.argument(1).as_f64() as u64;
    let array = array_species_create(vm, &original_array, length)?;
    reserve_species_array_elements(&array, length);
    Ok(Value::from_object(array))
}

/// OPTIMIZATION: Array.prototype.map fills in the elements of the array it creates in order, so its storage gets room
///               for them up front, unless that is a lot of memory for an array that may be mostly holes.
#[inline]
pub(crate) fn reserve_species_array_elements(array: &Object, length: u64) {
    if let Ok(capacity) = u32::try_from(length)
        && capacity <= MAX_RESERVED_SPECIES_CAPACITY
    {
        array.reserve_indexed_elements(capacity);
    }
}

impl Intrinsics {
    pub fn reflect_object(&self, vm: &Vm) -> Gc<Object> {
        if let Some(reflect_object) = self.reflect_object.get() {
            return reflect_object;
        }
        let reflect_object = ReflectObject::create(vm, self.realm).upcast();
        self.reflect_object.set(Some(reflect_object));
        reflect_object
    }

    pub fn console_object(&self, vm: &Vm) -> Gc<ConsoleObject> {
        if self.console_object.get().is_none() {
            self.console_object.set(Some(ConsoleObject::create(vm, self.realm)));
        }
        self.console_object.get().expect("the console object was just created")
    }

    /// The default collator, if the realm has made it (see `default_collator()`).
    pub fn made_default_collator(&self) -> Option<Gc<Collator>> {
        self.default_collator.get()
    }

    pub fn default_collator(&self, vm: &Vm) -> ThrowCompletionOr<Gc<Collator>> {
        if self.default_collator.get().is_none() {
            let collator = construct(
                vm,
                self.intl_collator_constructor(vm),
                &[Value::UNDEFINED, Value::UNDEFINED],
                None,
            )?;
            self.default_collator.set(Some(
                collator
                    .downcast::<Collator>()
                    .expect("the Intl.Collator constructor creates an Intl.Collator"),
            ));
        }
        Ok(self
            .default_collator
            .get()
            .expect("the default collator was just created"))
    }
}

impl Intrinsics {
    fn initialize_iterator(&self, vm: &Vm) {
        assert!(self.iterator_prototype.get().is_none());
        assert!(self.iterator_constructor.get().is_none());
        let prototype = IteratorPrototype::create(vm, self.realm);
        self.iterator_prototype.set(Some(prototype.upcast()));
        let constructor = IteratorConstructor::create(vm, self.realm);
        self.iterator_constructor.set(Some(constructor));

        initialize_constructor(
            vm,
            &NAMES.Iterator,
            &constructor,
            None,
            PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE),
        );
    }
}

/// The prototypes CreateIntrinsics creates, which the object model asks the realm for without having to create them.
macro_rules! created_prototypes_of_realm {
    ($($name:ident => $slot:ident: $description:literal,)*) => {
        impl Realm {
            $(
                pub fn $name(&self) -> Gc<Object> {
                    created_intrinsic(&self.intrinsics().$slot, $description)
                }
            )*
        }
    };
}

created_prototypes_of_realm! {
    object_prototype => object_prototype: "%Object.prototype%",
    function_prototype => function_prototype: "%Function.prototype%",
    array_prototype => array_prototype: "%Array.prototype%",
    generator_function_prototype => generator_function_prototype: "%GeneratorFunction.prototype%",
    async_function_prototype => async_function_prototype: "%AsyncFunction.prototype%",
    async_generator_function_prototype => async_generator_function_prototype: "%AsyncGeneratorFunction.prototype%",
    // Aliases for the Generator and AsyncGenerator Prototype Objects used by the spec.
    generator_function_prototype_prototype => generator_prototype: "%GeneratorFunction.prototype.prototype%",
    async_generator_function_prototype_prototype => async_generator_prototype: "%AsyncGeneratorFunction.prototype.prototype%",
}

fn initialize_constructor(
    vm: &Vm,
    property_key: &PropertyKey,
    constructor: &Object,
    prototype: Option<Gc<Object>>,
    constructor_property_attributes: PropertyAttributes,
) {
    constructor.define_direct_property(
        vm,
        &NAMES.name,
        Value::from_string(PrimitiveString::create_from_fly_string(vm, property_key.as_string())),
        PropertyAttributes::new(Attribute::CONFIGURABLE),
    );
    if let Some(prototype) = prototype {
        prototype.define_direct_property(
            vm,
            &NAMES.constructor,
            Value::from_object(constructor.as_gc()),
            constructor_property_attributes,
        );
    }
}

impl Intrinsics {
    // 9.3.2 CreateIntrinsics ( realmRec ), https://tc39.es/ecma262/#sec-createintrinsics
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<Intrinsics> {
        // 1. Set realmRec.[[Intrinsics]] to a new Record.
        let intrinsics = vm.heap().allocate(|_| Intrinsics::new(realm));
        realm.set_intrinsics(intrinsics);

        // 2. Set fields of realmRec.[[Intrinsics]] with the values listed in Table 6.
        //    The field names are the names listed in column one of the table.
        //    The value of each field is a new object value fully and recursively populated
        //    with property values as defined by the specification of each object in
        //    clauses 19 through 28. All object property values are newly created object
        //    values. All values that are built-in function objects are created by performing
        //    CreateBuiltinFunction(steps, length, name, slots, realmRec, prototype)
        //    where steps is the definition of that function provided by this specification,
        //    name is the initial value of the function's "name" property, length is the
        //    initial value of the function's "length" property, slots is a list of the
        //    names, if any, of the function's specified internal slots, and prototype
        //    is the specified value of the function's [[Prototype]] internal slot. The
        //    creation of the intrinsics and their properties must be ordered to avoid
        //    any dependencies upon objects that have not yet been created.
        intrinsics.initialize_intrinsics(vm, realm);

        // 3. Perform AddRestrictedFunctionProperties(realmRec.[[Intrinsics]].[[%Function.prototype%]], realmRec).
        // INTEROP: All major engines give %Function.prototype% accessors that work for sloppy functions instead, see
        //          FunctionPrototype::initialize().

        realm_watchpoints::arm(vm, realm);

        // 4. Return unused.
        intrinsics
    }

    fn initialize_intrinsics(&self, vm: &Vm, realm: Gc<Realm>) {
        let names = &NAMES;
        let attributes = PropertyAttributes::new;
        let configurable = attributes(Attribute::CONFIGURABLE);
        let writable_configurable = attributes(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        let writable_configurable_enumerable =
            attributes(Attribute::WRITABLE | Attribute::CONFIGURABLE | Attribute::ENUMERABLE);
        let offset_of = |shape: Gc<Shape>, property_key: &PropertyKey| {
            shape
                .lookup(property_key)
                .expect("the premade shape has the property")
                .offset
        };

        // These are done first since other prototypes depend on their presence.
        self.empty_object_shape.set(Some(Shape::create(vm, realm)));
        let object_prototype = allocate_object(vm, |_| ObjectPrototype::new(vm, realm));
        self.object_prototype.set(Some(object_prototype.upcast()));
        object_prototype.convert_to_prototype_if_needed(vm);
        let function_prototype = allocate_object(vm, |_| FunctionPrototype::new(vm, realm));
        self.function_prototype.set(Some(function_prototype.upcast()));
        function_prototype.convert_to_prototype_if_needed(vm);
        let object_prototype: Gc<Object> = object_prototype.upcast();
        let function_prototype: Gc<Object> = function_prototype.upcast();

        let new_object_shape = Shape::create(vm, realm);
        new_object_shape.set_prototype_without_transition(vm, object_prototype);
        self.new_object_shape.set(Some(new_object_shape));

        // OPTIMIZATION: A lot of runtime algorithms create an "iterator result" object.
        //               We pre-bake a shape for these objects and remember the property offsets.
        //               This allows us to construct them very quickly.
        let iterator_result_object_shape = Shape::create(vm, realm);
        iterator_result_object_shape.set_prototype_without_transition(vm, object_prototype);
        iterator_result_object_shape.add_property_without_transition(
            vm,
            &names.value,
            writable_configurable_enumerable,
        );
        iterator_result_object_shape.add_property_without_transition(vm, &names.done, writable_configurable_enumerable);
        self.iterator_result_object_value_offset
            .set(offset_of(iterator_result_object_shape, &names.value));
        self.iterator_result_object_done_offset
            .set(offset_of(iterator_result_object_shape, &names.done));
        self.iterator_result_object_shape
            .set(Some(iterator_result_object_shape));

        let normal_function_prototype_shape = Shape::create(vm, realm);
        normal_function_prototype_shape.set_prototype_without_transition(vm, object_prototype);
        normal_function_prototype_shape.add_property_without_transition(vm, &names.constructor, writable_configurable);
        self.normal_function_prototype_constructor_offset
            .set(offset_of(normal_function_prototype_shape, &names.constructor));
        self.normal_function_prototype_shape
            .set(Some(normal_function_prototype_shape));

        let normal_function_shape = Shape::create(vm, realm);
        normal_function_shape.set_prototype_without_transition(vm, function_prototype);
        self.normal_function_shape.set(Some(normal_function_shape));

        let normal_constructor_function_shape = Shape::create(vm, realm);
        normal_constructor_function_shape.set_prototype_without_transition(vm, function_prototype);
        self.normal_constructor_function_shape
            .set(Some(normal_constructor_function_shape));

        let native_function_shape = Shape::create(vm, realm);
        native_function_shape.set_prototype_without_transition(vm, function_prototype);
        native_function_shape.add_property_without_transition(vm, &names.length, configurable);
        native_function_shape.add_property_without_transition(vm, &names.name, configurable);
        self.native_function_length_offset
            .set(offset_of(native_function_shape, &names.length));
        self.native_function_name_offset
            .set(offset_of(native_function_shape, &names.name));
        self.native_function_shape.set(Some(native_function_shape));

        let iterator = PropertyKey::from(vm.well_known_symbols().iterator);

        let unmapped_arguments_object_shape = Shape::create(vm, realm);
        unmapped_arguments_object_shape.set_prototype_without_transition(vm, object_prototype);
        unmapped_arguments_object_shape.set_has_parameter_map();
        unmapped_arguments_object_shape.add_property_without_transition(vm, &names.length, writable_configurable);
        unmapped_arguments_object_shape.add_property_without_transition(vm, &iterator, writable_configurable);
        unmapped_arguments_object_shape.add_property_without_transition(vm, &names.callee, attributes(0));
        self.unmapped_arguments_object_length_offset
            .set(offset_of(unmapped_arguments_object_shape, &names.length));
        self.unmapped_arguments_object_well_known_symbol_iterator_offset
            .set(offset_of(unmapped_arguments_object_shape, &iterator));
        self.unmapped_arguments_object_callee_offset
            .set(offset_of(unmapped_arguments_object_shape, &names.callee));
        self.unmapped_arguments_object_shape
            .set(Some(unmapped_arguments_object_shape));

        let mapped_arguments_object_shape = Shape::create(vm, realm);
        mapped_arguments_object_shape.set_prototype_without_transition(vm, object_prototype);
        mapped_arguments_object_shape.set_has_parameter_map();
        mapped_arguments_object_shape.add_property_without_transition(vm, &names.length, writable_configurable);
        mapped_arguments_object_shape.add_property_without_transition(vm, &iterator, writable_configurable);
        mapped_arguments_object_shape.add_property_without_transition(vm, &names.callee, writable_configurable);
        self.mapped_arguments_object_length_offset
            .set(offset_of(mapped_arguments_object_shape, &names.length));
        self.mapped_arguments_object_well_known_symbol_iterator_offset
            .set(offset_of(mapped_arguments_object_shape, &iterator));
        self.mapped_arguments_object_callee_offset
            .set(offset_of(mapped_arguments_object_shape, &names.callee));
        self.mapped_arguments_object_shape
            .set(Some(mapped_arguments_object_shape));

        // Normally Realm::create() takes care of this, but these are allocated via Heap::allocate().
        function_prototype.initialize(vm, realm);
        object_prototype.initialize(vm, realm);

        // JS_ENUMERATE_ITERATOR_PROTOTYPES
        assert!(self.array_iterator_prototype.get().is_none());
        self.array_iterator_prototype
            .set(Some(ArrayIteratorPrototype::create(vm, realm).upcast()));
        assert!(self.async_iterator_prototype.get().is_none());
        self.async_iterator_prototype
            .set(Some(AsyncIteratorPrototype::create(vm, realm).upcast()));
        assert!(self.intl_segment_iterator_prototype.get().is_none());
        self.intl_segment_iterator_prototype
            .set(Some(SegmentIteratorPrototype::create(vm, realm).upcast()));
        assert!(self.iterator_helper_prototype.get().is_none());
        self.iterator_helper_prototype
            .set(Some(IteratorHelperPrototype::create(vm, realm).upcast()));
        assert!(self.map_iterator_prototype.get().is_none());
        self.map_iterator_prototype
            .set(Some(MapIteratorPrototype::create(vm, realm).upcast()));
        assert!(self.regexp_string_iterator_prototype.get().is_none());
        self.regexp_string_iterator_prototype
            .set(Some(RegExpStringIteratorPrototype::create(vm, realm).upcast()));
        assert!(self.set_iterator_prototype.get().is_none());
        self.set_iterator_prototype
            .set(Some(SetIteratorPrototype::create(vm, realm).upcast()));
        assert!(self.string_iterator_prototype.get().is_none());
        self.string_iterator_prototype
            .set(Some(StringIteratorPrototype::create(vm, realm).upcast()));

        // These must be initialized separately as they have no companion constructor
        self.async_from_sync_iterator_prototype
            .set(Some(AsyncFromSyncIteratorPrototype::create(vm, realm).upcast()));
        self.async_generator_prototype
            .set(Some(AsyncGeneratorPrototype::create(vm, realm).upcast()));
        self.generator_prototype
            .set(Some(GeneratorPrototype::create(vm, realm).upcast()));
        self.intl_segments_prototype
            .set(Some(SegmentsPrototype::create(vm, realm).upcast()));
        self.wrap_for_valid_iterator_prototype
            .set(Some(WrapForValidIteratorPrototype::create(vm, realm).upcast()));

        // These must be initialized before allocating...
        // - AggregateErrorPrototype, which uses ErrorPrototype as its prototype
        // - AggregateErrorConstructor, which uses ErrorConstructor as its prototype
        // - AsyncFunctionConstructor, which uses FunctionConstructor as its prototype
        self.error_prototype
            .set(Some(ErrorPrototype::create(vm, realm).upcast()));
        self.error_constructor.set(Some(ErrorConstructor::create(vm, realm)));
        self.function_constructor
            .set(Some(FunctionConstructor::create(vm, realm)));

        // Not included in JS_ENUMERATE_NATIVE_OBJECTS due to missing distinct prototype
        self.proxy_constructor.set(Some(ProxyConstructor::create(vm, realm)));

        // Global object functions
        self.eval_function.set(Some(
            RawNativeFunction::create(
                vm,
                raw_native!(GlobalObject::eval),
                1,
                &names.eval,
                Some(realm),
                None,
                None,
            )
            .upcast(),
        ));
        let global_object_functions = [
            (&self.is_finite_function, IS_FINITE_FUNCTION, 1, &names.isFinite),
            (&self.is_nan_function, IS_NAN_FUNCTION, 1, &names.isNaN),
            (
                &self.parse_float_function,
                raw_native!(GlobalObject::parse_float),
                1,
                &names.parseFloat,
            ),
            (&self.parse_int_function, PARSE_INT_FUNCTION, 2, &names.parseInt),
            (
                &self.decode_uri_function,
                raw_native!(GlobalObject::decode_uri),
                1,
                &names.decodeURI,
            ),
            (
                &self.decode_uri_component_function,
                raw_native!(GlobalObject::decode_uri_component),
                1,
                &names.decodeURIComponent,
            ),
            (
                &self.encode_uri_function,
                raw_native!(GlobalObject::encode_uri),
                1,
                &names.encodeURI,
            ),
            (
                &self.encode_uri_component_function,
                raw_native!(GlobalObject::encode_uri_component),
                1,
                &names.encodeURIComponent,
            ),
            (
                &self.escape_function,
                raw_native!(GlobalObject::escape),
                1,
                &names.escape,
            ),
            (
                &self.unescape_function,
                raw_native!(GlobalObject::unescape),
                1,
                &names.unescape,
            ),
        ];
        for (slot, function, length, name) in global_object_functions {
            slot.set(Some(
                RawNativeFunction::create(vm, function, length, name, Some(realm), None, None).upcast(),
            ));
        }

        self.object_constructor.set(Some(ObjectConstructor::create(vm, realm)));

        // 10.2.4.1 %ThrowTypeError% ( ), https://tc39.es/ecma262/#sec-%throwtypeerror%
        let throw_type_error_function = NativeFunction::create(
            vm,
            (),
            |vm, _| vm.throw_completion(ErrorKind::TypeError, ErrorType::RestrictedFunctionPropertiesAccess, &[]),
            0,
            &PropertyKey::from(Utf16FlyString::default()),
            Some(realm),
            None,
            None,
        );
        throw_type_error_function.define_direct_property(vm, &names.length, Value::from_i32(0), attributes(0));
        throw_type_error_function.define_direct_property(
            vm,
            &names.name,
            Value::from_string(vm.empty_string()),
            attributes(0),
        );
        throw_type_error_function.internal_prevent_extensions(vm).must();

        self.throw_type_error_accessor.set(Some(Accessor::create(
            vm,
            Some(throw_type_error_function.upcast()),
            Some(throw_type_error_function.upcast()),
            None,
        )));

        initialize_constructor(
            vm,
            &names.Error,
            &self.error_constructor(vm),
            Some(self.error_prototype(vm)),
            writable_configurable,
        );
        initialize_constructor(
            vm,
            &names.Function,
            &self.function_constructor(vm),
            Some(function_prototype),
            writable_configurable,
        );
        initialize_constructor(
            vm,
            &names.Object,
            &self.object_constructor(vm),
            Some(object_prototype),
            writable_configurable,
        );
        initialize_constructor(vm, &names.Proxy, &self.proxy_constructor(), None, writable_configurable);

        initialize_constructor(
            vm,
            &names.GeneratorFunction,
            &self.generator_function_constructor(vm),
            Some(self.generator_function_prototype(vm)),
            configurable,
        );
        initialize_constructor(
            vm,
            &names.AsyncGeneratorFunction,
            &self.async_generator_function_constructor(vm),
            Some(self.async_generator_function_prototype(vm)),
            configurable,
        );
        initialize_constructor(
            vm,
            &names.AsyncFunction,
            &self.async_function_constructor(vm),
            Some(self.async_function_prototype(vm)),
            configurable,
        );

        // 27.5.1.1 Generator.prototype.constructor, https://tc39.es/ecma262/#sec-generator.prototype.constructor
        self.generator_prototype().define_direct_property(
            vm,
            &names.constructor,
            Value::from_object(self.generator_function_prototype(vm)),
            configurable,
        );

        // 27.6.1.1 AsyncGenerator.prototype.constructor, https://tc39.es/ecma262/#sec-asyncgenerator-prototype-constructor
        self.async_generator_prototype().define_direct_property(
            vm,
            &names.constructor,
            Value::from_object(self.async_generator_function_prototype(vm)),
            configurable,
        );

        // NB: Like normal functions, async functions make their properties lazily.
        let async_function_shape = Shape::create(vm, realm);
        async_function_shape.set_prototype_without_transition(vm, self.async_function_prototype(vm));
        self.async_function_shape.set(Some(async_function_shape));

        // OPTIMIZATION: Generator functions start from a premade shape with their own properties already in spec order,
        //               so creating one only has to store the property values.
        let create_function_shape = |prototype: Gc<Object>| {
            let shape = Shape::create(vm, realm);
            shape.set_prototype_without_transition(vm, prototype);
            shape.add_property_without_transition(vm, &names.length, configurable);
            shape.add_property_without_transition(vm, &names.name, configurable);
            shape.add_property_without_transition(vm, &names.prototype, attributes(Attribute::WRITABLE));
            self.generator_function_length_offset
                .set(offset_of(shape, &names.length));
            self.generator_function_name_offset.set(offset_of(shape, &names.name));
            shape
        };
        let generator_function_shape = create_function_shape(self.generator_function_prototype(vm));
        self.generator_function_shape.set(Some(generator_function_shape));
        let async_generator_function_shape = create_function_shape(self.async_generator_function_prototype(vm));
        self.async_generator_function_shape
            .set(Some(async_generator_function_shape));
        self.generator_function_prototype_property_offset
            .set(offset_of(generator_function_shape, &names.prototype));
        assert!(
            offset_of(async_generator_function_shape, &names.prototype)
                == self.generator_function_prototype_property_offset.get()
        );

        self.array_prototype_values_function.set(Some(
            self.array_prototype(vm)
                .get_without_side_effects(vm, &names.values)
                .as_function(),
        ));
        self.object_prototype_to_string_function.set(Some(
            self.object_prototype(vm)
                .get_without_side_effects(vm, &names.toString)
                .as_function(),
        ));
        self.json_parse_function.set(Some(
            self.json_object(vm)
                .get_without_side_effects(vm, &names.parse)
                .as_function(),
        ));
        self.json_stringify_function.set(Some(
            self.json_object(vm)
                .get_without_side_effects(vm, &names.stringify)
                .as_function(),
        ));
        self.date_constructor_now_function.set(Some(
            self.date_constructor(vm)
                .get_without_side_effects(vm, &names.now)
                .as_function(),
        ));
        self.generator_prototype_next_function.set(Some(
            self.generator_prototype()
                .get_without_side_effects(vm, &names.next)
                .as_function(),
        ));

        assert!(self.array_prototype(vm).indexed_array_like_size() == 0);
        assert!(self.object_prototype(vm).indexed_array_like_size() == 0);

        // OPTIMIZATION: Every array created with %Array.prototype% starts out with this shape, so creating one does not
        //               have to look up the prototype transition of the empty object shape.
        let new_array_shape = Shape::create(vm, realm);
        new_array_shape.set_prototype_without_transition(vm, realm.intrinsics().array_prototype(vm));
        self.new_array_shape.set(Some(new_array_shape));

        let regexp_builtin_exec_array_shape = Shape::create(vm, realm);
        regexp_builtin_exec_array_shape.set_prototype_without_transition(vm, realm.intrinsics().array_prototype(vm));
        regexp_builtin_exec_array_shape.add_property_without_transition(
            vm,
            &names.index,
            writable_configurable_enumerable,
        );
        regexp_builtin_exec_array_shape.add_property_without_transition(
            vm,
            &names.input,
            writable_configurable_enumerable,
        );
        regexp_builtin_exec_array_shape.add_property_without_transition(
            vm,
            &names.groups,
            writable_configurable_enumerable,
        );
        self.regexp_builtin_exec_array_index_offset
            .set(offset_of(regexp_builtin_exec_array_shape, &names.index));
        self.regexp_builtin_exec_array_input_offset
            .set(offset_of(regexp_builtin_exec_array_shape, &names.input));
        self.regexp_builtin_exec_array_groups_offset
            .set(offset_of(regexp_builtin_exec_array_shape, &names.groups));
        self.regexp_builtin_exec_array_shape
            .set(Some(regexp_builtin_exec_array_shape));
    }

    /// The shape of a RegExp object with %RegExp.prototype% and its "lastIndex" property, which is looked up the first
    /// time a regular expression literal is evaluated. It is the shape the transitions of a RegExp object that the
    /// RegExp constructor creates end up at, so the objects of both share it.
    // NB: Inlined into RegExpBuiltinExec, which asks on every call.
    #[inline]
    pub fn new_regexp_object_shape(&self, vm: &Vm) -> Gc<Shape> {
        if let Some(shape) = self.new_regexp_object_shape.get() {
            return shape;
        }
        let shape = self
            .empty_object_shape()
            .create_prototype_transition(vm, Some(self.regexp_prototype(vm)))
            .create_put_transition(vm, &NAMES.lastIndex, PropertyAttributes::new(Attribute::WRITABLE));
        self.new_regexp_object_shape.set(Some(shape));
        shape
    }

    /// The shape of new_regexp_object_shape(), if it has been made.
    #[inline(always)]
    pub fn new_regexp_object_shape_if_made(&self) -> Option<Gc<Shape>> {
        self.new_regexp_object_shape.get()
    }

    pub fn raw_json_object_shape(&self, vm: &Vm) -> Gc<Shape> {
        if let Some(shape) = self.raw_json_object_shape.get() {
            return shape;
        }
        let shape = self
            .empty_object_shape()
            .create_put_transition(vm, &NAMES.rawJSON, PropertyAttributes::new(Attribute::ENUMERABLE))
            .create_non_extensible_transition(vm);
        self.raw_json_object_shape.set(Some(shape));
        shape
    }

    pub fn new_promise_shape(&self, vm: &Vm) -> Gc<Shape> {
        if let Some(shape) = self.new_promise_shape.get() {
            return shape;
        }
        let shape = self
            .empty_object_shape()
            .create_prototype_transition(vm, Some(self.promise_prototype(vm)));
        self.new_promise_shape.set(Some(shape));
        shape
    }

    /// The shape of a new typed array with `prototype`. Typed arrays of every kind answer for all canonical numeric
    /// strings themselves, whatever their prototype chain holds, so they start from a root shape of their own (see
    /// the NB at `typed_array_root_shape`).
    pub fn shape_for_new_typed_array(&self, vm: &Vm, prototype: Gc<Object>) -> Gc<Shape> {
        let root = self.typed_array_root_shape.get().unwrap_or_else(|| {
            let root = Shape::create(vm, self.realm);
            self.typed_array_root_shape.set(Some(root));
            root
        });
        root.create_prototype_transition(vm, Some(prototype))
    }

    /// The shape of a new host object of `host_class`, whose own lookup answers for names itself, with `prototype`.
    /// Host classes answer for different names, like DOMStringMap for those of data- attributes and HTMLFormElement
    /// for those of its controls, so each of them starts from a root shape of its own (see the NB at
    /// `typed_array_root_shape`).
    pub(crate) fn shape_for_new_host_object_answering_for_names(
        &self,
        vm: &Vm,
        host_class: &'static JSHostClass,
        prototype: Option<Gc<Object>>,
    ) -> Gc<Shape> {
        let host_class = core::ptr::from_ref(host_class).addr();
        let known_root = self
            .host_class_root_shapes
            .borrow()
            .iter()
            .find(|root_shape| root_shape.host_class == host_class)
            .map(|root_shape| root_shape.root);
        let root = known_root.unwrap_or_else(|| {
            let root = Shape::create(vm, self.realm);
            self.host_class_root_shapes
                .borrow_mut(vm)
                .push(HostClassRootShape { host_class, root });
            root
        });
        match prototype {
            Some(prototype) => root.create_prototype_transition(vm, Some(prototype)),
            None => root,
        }
    }

    /// The shape of a new promise with %Promise.prototype%, once something has made a promise with it.
    pub fn new_promise_shape_if_created(&self) -> Option<Gc<Shape>> {
        self.new_promise_shape.get()
    }

    /// The shape of a new array with %Array.prototype%, once CreateIntrinsics has created it.
    pub fn new_array_shape_if_created(&self) -> Option<Gc<Shape>> {
        self.new_array_shape.get()
    }

    /// %Boolean.prototype%, once something has asked for it (see `boolean_prototype()`).
    pub fn boolean_prototype_if_created(&self) -> Option<Gc<Object>> {
        self.boolean_prototype.get()
    }

    /// %BigInt.prototype%, once something has asked for it (see `bigint_prototype()`).
    pub fn bigint_prototype_if_created(&self) -> Option<Gc<Object>> {
        self.bigint_prototype.get()
    }

    /// %Symbol.prototype%, once something has asked for it (see `symbol_prototype()`).
    pub fn symbol_prototype_if_created(&self) -> Option<Gc<Object>> {
        self.symbol_prototype.get()
    }

    /// The shape of a bound function that Function.prototype.bind creates for a target with the given prototype: its
    /// "length" and "name" properties, in that order, which is the shape the transitions of SetFunctionLength and
    /// SetFunctionName end up at.
    #[inline(always)]
    pub fn bound_function_shape(&self, vm: &Vm, prototype: Option<Gc<Object>>) -> Gc<Shape> {
        // OPTIMIZATION: Most functions have %Function.prototype% as their prototype, so keep the shape for that one.
        let is_function_prototype = prototype == Some(self.realm.function_prototype());
        if is_function_prototype && let Some(shape) = self.bound_function_shape.get() {
            return shape;
        }
        self.make_bound_function_shape(vm, prototype, is_function_prototype)
    }

    #[cold]
    fn make_bound_function_shape(
        &self,
        vm: &Vm,
        prototype: Option<Gc<Object>>,
        is_function_prototype: bool,
    ) -> Gc<Shape> {
        let attributes = PropertyAttributes::new(Attribute::CONFIGURABLE);
        let shape = self
            .empty_object_shape()
            .create_prototype_transition(vm, prototype)
            .create_put_transition(vm, &NAMES.length, attributes)
            .create_put_transition(vm, &NAMES.name, attributes);
        if is_function_prototype {
            self.bound_function_shape.set(Some(shape));
        }
        shape
    }

    pub(super) fn data_property_descriptor_shape(&self, vm: &Vm) -> Gc<Shape> {
        self.property_descriptor_shape(vm, &self.data_property_descriptor_shape, &NAMES.value, &NAMES.writable)
    }

    pub(super) fn accessor_property_descriptor_shape(&self, vm: &Vm) -> Gc<Shape> {
        self.property_descriptor_shape(vm, &self.accessor_property_descriptor_shape, &NAMES.get, &NAMES.set)
    }

    pub(super) fn data_property_descriptor_shape_if_made(&self) -> Option<Gc<Shape>> {
        self.data_property_descriptor_shape.get()
    }

    pub(super) fn accessor_property_descriptor_shape_if_made(&self) -> Option<Gc<Shape>> {
        self.accessor_property_descriptor_shape.get()
    }

    /// The shape the four CreateDataProperty calls in FromPropertyDescriptor reach for a complete descriptor.
    fn property_descriptor_shape(
        &self,
        vm: &Vm,
        slot: &NullableMember<Shape>,
        first: &PropertyKey,
        second: &PropertyKey,
    ) -> Gc<Shape> {
        if let Some(shape) = slot.get() {
            return shape;
        }
        let shape = self
            .new_object_shape()
            .create_put_transition(vm, first, DEFAULT_ATTRIBUTES)
            .create_put_transition(vm, second, DEFAULT_ATTRIBUTES)
            .create_put_transition(vm, &NAMES.enumerable, DEFAULT_ATTRIBUTES)
            .create_put_transition(vm, &NAMES.configurable, DEFAULT_ATTRIBUTES);
        slot.set(Some(shape));
        shape
    }

    /// The shape of every Proxy object. No other object has it and no transition leads to or from it, so that a
    /// property lookup cache entry for the shape of an ordinary object can never match a Proxy object.
    pub fn proxy_object_shape(&self, vm: &Vm) -> Gc<Shape> {
        if let Some(shape) = self.proxy_object_shape.get() {
            return shape;
        }
        let shape = Shape::create(vm, self.realm);
        self.proxy_object_shape.set(Some(shape));
        shape
    }

    pub fn realm(&self) -> Gc<Realm> {
        self.realm
    }
}
