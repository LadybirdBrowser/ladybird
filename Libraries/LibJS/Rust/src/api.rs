/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The embedding API of the runtime for embedders written in Rust: what a crate that implements host objects and
//! native functions on this runtime uses, as LibJS's C++ API is what a C++ embedder uses. Code outside LibJS reaches
//! the runtime only through this module (Meta/Linters/check_libjs_rust_api.py), so the rest of the crate stays the
//! runtime's own business.

pub use libgc_api::capi::GC_PRIMITIVE_STORAGE_NULL_HANDLE;

pub use crate::ast::{FunctionKind, ProgramType};
pub use crate::breakpoint_positions::breakpoint_positions_for_source;
pub use crate::bytecode::property_access::Strict;
pub use crate::console::{
    Console, ConsoleClient, ConsoleClientMethods, Group as ConsoleGroup, PrinterArguments as ConsolePrinterArguments,
    Trace as ConsoleTrace, TraceFrame as ConsoleTraceFrame,
};
pub use crate::console_log_level::ConsoleLogLevel;
pub use crate::debugger::{
    Debugger, FrameBinding, PauseInfo as DebuggerPauseInfo, PauseOnExceptions, PauseReason, ResumeMode,
    UpdateOriginalBindings,
};
pub use crate::embedding::abi_types::{completion_from_abi, completion_into_abi, object_from_abi, vm_from_abi};
pub use crate::embedding::async_wait::{AsyncWaitHostHooks, AsyncWaitQueue};
pub use crate::embedding::compile::{EmbedderCompiledProgram, EmbedderProgram, HintSource, clear_jit_hints};
pub use crate::embedding::completion::{log_exception_if_enabled, set_log_all_exceptions};
pub use crate::embedding::function::{compile_function_now, functions_share_code};
pub use crate::embedding::host::hook_arguments::{
    append_to_sink_of_hook, get_cache_metadata_lent_to_hook, lookup_phase_lent_to_hook, property_descriptor_for_hook,
    property_descriptor_lent_to_hook, property_key_lent_to_hook, set_cache_metadata_lent_to_hook,
};
pub use crate::embedding::host::host_array::HostArray;
pub use crate::embedding::host::host_function::HostFunction;
pub use crate::embedding::host::host_module::{HostModule, host_class_of as host_module_class_of};
pub use crate::embedding::host::host_object::{
    HostObject, HostObjectAllocator, host_class_of, host_data_of, is_host_instance_of, set_host_data, wrappable_of,
};
pub use crate::gc::class::{Class, Extends, ExternalMemorySize, block_class_pointer_at, class_of};
pub use crate::gc::defer_gc::{DeferGc, Deferred};
pub use crate::gc::embedder_cell::{EmbedderCell, EmbedderClass, EmbedderValue};
pub use crate::gc::foreign::{ForeignCellMember, ForeignCellSlot};
pub use crate::gc::gc_ref_cell::{GcRefCell, GcRefMut, ref_cell_for_trace};
pub use crate::gc::heap_function::HeapFunction;
pub use crate::gc::root::{CellRoot, MarkedVec, Root};
pub use crate::gc::shared_memory::{
    AsSharedMemory, NO_DESCRIPTOR, OwnedSharedMemory, RawDescriptor, borrowed_from_raw_descriptor, into_raw_descriptor,
    owned_from_raw_descriptor, raw_descriptor,
};
pub use crate::gc::weak::GcWeak;
pub use crate::interpreter::execution_context::OwnedExecutionContext;
pub use crate::interpreter::vm::{
    CompilationType, HandledByHost, MINIMUM_THREAD_STACK_SIZE, TypeErrorRealmScope, Vm,
    default_host_grow_shared_array_buffer, default_host_resize_array_buffer,
};
pub use crate::layout::cell::{CellHeader, CellKind, Gc};
pub use crate::layout::environment::{DeclarativeEnvironment, Environment, GlobalEnvironment};
pub use crate::layout::execution_context::{ExecutionContext, ScriptOrModule};
pub use crate::layout::function_object::{EcmascriptFunctionObject, FunctionObject, SharedFunctionInstanceData};
pub use crate::layout::host_class::{
    JS_HOST_CLASS_ARRAY, JS_HOST_CLASS_FUNCTION, JS_HOST_CLASS_HAS_CONSTRUCTOR, JS_HOST_CLASS_IMMUTABLE_PROTOTYPE,
    JS_HOST_CLASS_IS_GLOBAL_OBJECT, JS_HOST_CLASS_IS_HTMLDDA, JS_HOST_CLASS_IS_PLATFORM_OBJECT,
    JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS, JS_HOST_CLASS_MODULE,
    JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS, JS_HOST_CLASS_NOT_CACHEABLE_FOR_INDEXED_PROPERTY_ABSENCE,
    JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE,
    JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH, JS_HOST_CLASS_OBJECT,
    JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY, JS_RESOLVED_BINDING_BINDING_NAME, JS_RESOLVED_BINDING_NULL,
    JSCompletion, JSGetCacheMetadata, JSHostArrayHooks, JSHostClass, JSHostFunctionHooks, JSHostModuleHooks,
    JSHostObjectHooks, JSModule, JSObject, JSPromiseCapability, JSPropertyDescriptor, JSPropertyKey, JSResolvedBinding,
    JSSetCacheMetadata, JSStringSink, JSVM, JSValue, JSValueSink,
};
pub use crate::layout::host_object::{JS_HOST_OBJECT_HOST_DATA_OFFSET, JS_HOST_OBJECT_WRAPPABLE_OFFSET};
pub use crate::layout::member::{Member, NullableMember};
pub use crate::layout::member::{RecordedCell, RecordedOnceCell};
pub use crate::layout::value::Value;
pub use crate::layout_forward::{RawNativeFunctionPointer, RawNativeFunctionResult};
pub use crate::parser_error::ParserError;
pub use crate::runtime::abstract_operations::{
    CanonicalIndexMode, call, can_be_held_weakly, canonical_numeric_index_string, construct,
    create_list_from_array_like, get_function_realm, length_of_array_like, max_js_string_length,
    new_object_environment,
};
pub use crate::runtime::accessor::{AccessorPart, NativeAccessorFunctionMaker, NativeAccessorFunctions};
pub use crate::runtime::agent::{AgentRecord, agent_can_suspend};
pub use crate::runtime::array::Array;
pub use crate::runtime::array_buffer::{
    ArrayBuffer, DataBlock, DataBlockStorage, ExternalPrimitiveStorage, Order as ArrayBufferOrder, OutOfMemory,
    OwnedBackingStore, Shared as ArrayBufferShared, clone_array_buffer, create_byte_data_block, detach_array_buffer,
};
pub use crate::runtime::array_iterator::{iterated_array_like_element, packed_array_iteration_is_unobservable};
pub use crate::runtime::async_generator::AsyncGenerator;
pub use crate::runtime::big_int::BigInt;
pub use crate::runtime::big_int_object::BigIntObject;
pub use crate::runtime::boolean_object::BooleanObject;
pub use crate::runtime::bound_function::BoundFunction;
pub use crate::runtime::byte_length::ByteLength;
pub use crate::runtime::canonical_index::CanonicalIndex;
pub use crate::runtime::common_property_names::NAMES;
pub use crate::runtime::completion::{Must, Throw, ThrowCompletionOr};
pub use crate::runtime::console_object::ConsoleObject;
pub use crate::runtime::data_view::{
    DataView, DataViewWithBufferWitness, get_view_byte_length, is_view_out_of_bounds,
    make_data_view_with_buffer_witness_record,
};
pub use crate::runtime::date::{
    Date, clear_system_time_zone_cache, date_from_time, hour_from_time, local_time, make_date, make_day, make_time,
    min_from_time, month_from_time, sec_from_time, time_clip, year_from_time,
};
pub use crate::runtime::environment::InitializeBindingHint;
pub use crate::runtime::error::{Error, ErrorKind};
pub use crate::runtime::error_data::{CompactTraceback, ErrorData, ErrorDataCell, StackFrameSyntax};
pub use crate::runtime::error_types::ErrorType;
pub use crate::runtime::finalization_registry::FinalizationRegistry;
pub use crate::runtime::function_constructor::compile_dynamic_function;
pub use crate::runtime::function_environment::FunctionEnvironment;
pub use crate::runtime::function_prototype::NativeFunctionSourceSyntax;
pub use crate::runtime::generator_object::GeneratorObject;
pub use crate::runtime::global_object::global_property_table;
pub use crate::runtime::intrinsics::Intrinsics;
pub use crate::runtime::iterator::{
    IteratorHint, IteratorRecord, create_iterator_result_object, get_iterator, get_iterator_from_method_impl,
    iterator_complete, iterator_next, iterator_step_value, iterator_to_list, iterator_value,
};
pub use crate::runtime::job_callback::JobCallback;
pub use crate::runtime::json_object::JSONObject;
pub use crate::runtime::map::Map;
pub use crate::runtime::map_iterator::MapIterator;
pub use crate::runtime::module::{Module, finish_loading_imported_module};
pub use crate::runtime::module_environment::ModuleEnvironment;
pub use crate::runtime::module_loading::{ImportedModulePayload, ImportedModuleReferrer};
pub use crate::runtime::module_request::ModuleRequest;
pub use crate::runtime::native_function::{DirectGetterFunction, NativeClosure, NativeFunction, RawNativeFunction};
pub use crate::runtime::number_object::NumberObject;
pub use crate::runtime::object::{
    CacheableGetPropertyMetadata, CacheableSetPropertyMetadata, IntegrityLevel, NativeIntrinsicAccessor, Object,
    PropertyKind, PropertyLookupPhase, SetResult, ShouldThrowExceptions,
};
pub use crate::runtime::object_environment::ObjectEnvironment;
pub use crate::runtime::primitive_string::{INLINE_STRING_CAPACITY, PrimitiveString};
pub use crate::runtime::print::{PrintContext, print};
pub use crate::runtime::promise::{Promise, PromiseState, RejectionOperation, promise_resolve, safe_promise_resolve};
pub use crate::runtime::promise_capability::{PromiseCapability, new_promise_capability};
pub use crate::runtime::promise_jobs::PromiseJob;
pub use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
pub use crate::runtime::property_descriptor::{PropertyDescriptor, from_property_descriptor, to_property_descriptor};
pub use crate::runtime::property_key::{NonSymbolPropertyKey, PropertyKey};
pub use crate::runtime::proxy_object::ProxyObject;
pub use crate::runtime::realm::{DefaultGlobalBindings, Realm, SharedArrayBufferBinding};
pub use crate::runtime::regexp_object::{RegExpObject, regexp_create};
pub use crate::runtime::set::Set;
pub use crate::runtime::set_iterator::SetIterator;
pub use crate::runtime::shape::Shape;
pub use crate::runtime::shared_backing_store::{
    SharedBackingStore, SharedByMessage, SharedStoreLifeline, SharedStorePin, duplicate_lifeline_from_raw_descriptor,
    lifeline_from_raw_descriptor, lifeline_into_raw_descriptor, release_stores_of_lost_messages,
};
pub use crate::runtime::source_text_module::SourceTextModule;
pub use crate::runtime::static_properties;
pub use crate::runtime::string_object::StringObject;
pub use crate::runtime::synthetic_module::{SyntheticModule, create_text_module, parse_json_module};
pub use crate::runtime::typed_array::{
    Kind as TypedArrayKind, TypedArrayBase, TypedArrayWithBufferWitness, Uint8Array, create_typed_array,
    create_typed_array_on_buffer, is_typed_array_out_of_bounds, make_typed_array_with_buffer_witness_record,
    typed_array_byte_length, typed_array_length,
};
pub use crate::runtime::value::{number_to_ascii_utf16_string, number_to_string, same_value};
pub use crate::runtime::value_conversions::string_to_bigint;
pub use crate::runtime::weak_map::WeakMap;
pub use crate::runtime::weak_set::WeakSet;
pub use crate::script::Script;
pub use crate::snapshot;
pub use crate::source_code::SourceCode;
pub use crate::standard_output;
pub use crate::terminal::escape_for_terminal;
pub use crate::token::TokenCategory;
pub use crate::tokenize::{SourceToken, tokenize};
pub use crate::unicode::intl::parse_unicode_locale_id;
pub use crate::utf16::{
    Utf16Display, Utf16View, to_well_formed, utf16_formatted, utf16_from_wtf8, utf16_string_external_memory_size,
};
pub use crate::utilities::js::{error_code_to_string, system_error_string};
pub use crate::{raw_native, raw_native_returning_result};
pub use libgc_api::{Trace, Visitor};
pub use libjs_abi::direct_getter::{
    ClassIdRange, DirectGetter, DirectGetterClass, DirectIndexedGetter, FixedIndexedStorage, WrapperOffsets,
};
pub use libjs_abi::host_member::{HostAddress, HostMember, HostMemberKind, HostReceiver, NodeClassIds};
