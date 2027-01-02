/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The global functions the runtime tests call besides the harness, and the hook that runs the test262 parser tests
//! instead of the runtime tests.

use core::cell::Cell;
use core::ops::ControlFlow;
use core::ptr::NonNull;
use std::ffi::{CStr, CString};

use ak::{Utf16FlyString, Utf16String};

use libjs_rust::api::{
    HostObject, JS_HOST_CLASS_OBJECT, JSCompletion, JSGetCacheMetadata, JSHostClass, JSHostObjectHooks, JSObject,
    JSPropertyKey, JSValue, completion_into_abi, host_data_of, object_from_abi,
};
use libjs_rust::ast::ProgramType;
use libjs_rust::bytecode::executable::Executable;
use libjs_rust::bytecode::flushing::{ALL_FLUSH_LAYERS, FlushLayer};
use libjs_rust::bytecode::property_access::Strict;
use libjs_rust::embedding::compile::EmbedderProgram;
use libjs_rust::gc::class::{Extends, ExternalMemorySize, GcCell};
use libjs_rust::gc::embedder_cell::EmbedderClass;
use libjs_rust::gc::foreign::ForeignCellSlot;
use libjs_rust::gc::gc_ref_cell::GcRefCell;
use libjs_rust::gc::owned::{Owned, OwnedRefCell, OwnedSlot};
use libjs_rust::gc::visitor::{EdgeStores, Trace, Visitor};
use libjs_rust::interpreter::vm::Vm;
use libjs_rust::layout::accessor::Accessor;
use libjs_rust::layout::cell::Gc;
use libjs_rust::layout::environment::DeclarativeEnvironment;
use libjs_rust::layout::environment::EnvironmentShape;
use libjs_rust::layout::environment::GlobalEnvironment;
use libjs_rust::layout::function_object::NativeFunction;
use libjs_rust::layout::member::{NullableMember, RecordedCell};
use libjs_rust::layout::object::Object;
use libjs_rust::layout::object::TypedArrayBase;
use libjs_rust::layout::primitive_string::InlineString;
use libjs_rust::layout::realm::Realm;
use libjs_rust::layout::shape::Shape;
use libjs_rust::layout::shape::WatchpointSet;
use libjs_rust::layout::value::Value;
use libjs_rust::layout_forward::RawNativeFunctionPointer;
use libjs_rust::raw_native;
use libjs_rust::runtime::abstract_operations::{call, can_be_held_weakly};
use libjs_rust::runtime::accessor::NativeAccessor;
use libjs_rust::runtime::arguments_object::ArgumentsObject;
use libjs_rust::runtime::array::Array;
use libjs_rust::runtime::array_buffer::{ArrayBuffer, Order, detach_array_buffer};
use libjs_rust::runtime::big_int::BigInt;
use libjs_rust::runtime::bound_function::BoundFunction;
use libjs_rust::runtime::completion::ThrowCompletionOr;
use libjs_rust::runtime::date::clear_system_time_zone_cache;
use libjs_rust::runtime::descriptor_array::DescriptorArray;
use libjs_rust::runtime::ecmascript_function_object::EcmascriptFunctionObject;
use libjs_rust::runtime::error::ErrorKind;
use libjs_rust::runtime::error_types::ErrorType;
use libjs_rust::runtime::finalization_registry::FinalizationRegistry;
use libjs_rust::runtime::function_environment::FunctionEnvironment;
use libjs_rust::runtime::indexed_properties::IndexedDictionary;
use libjs_rust::runtime::map::Map;
use libjs_rust::runtime::primitive_string::PrimitiveString;
use libjs_rust::runtime::primitive_string::RopeString;
use libjs_rust::runtime::primitive_string::Substring;
use libjs_rust::runtime::private_environment::PrivateEnvironment;
use libjs_rust::runtime::set::Set;
use libjs_rust::runtime::special_property_cache::SpecialPropertyCache;
use libjs_rust::runtime::symbol::{GlobalSymbolRegistry, Symbol};
use libjs_rust::runtime::typed_array::{Uint8Array, typed_array_from};
use libjs_rust::runtime::value_storage::ValueStorage;
use libjs_rust::runtime::weak_map::WeakMap;
use libjs_rust::runtime::weak_set::WeakSet;
use libjs_rust::script::Script;
use libjs_rust::source_code::SourceCode;
use libjs_rust::unicode::time_zone as unicode_time_zone;
use libjs_rust::utf16::Utf16View;
use libtest_rust::javascript_test_host::{RunFileContext, RunFileHookResult};
use libtest_rust::javascript_test_runner::{JSFileResult, call_after_moving_collection, parse_module, parse_script};
use libtest_rust::test_runner::{Case, Suite, TestResult, get_time_in_ms, relative_path};

/// The global functions the runtime tests call besides the harness, in the order they are registered in.
pub const EXPOSED_GLOBAL_FUNCTIONS: &[(&str, RawNativeFunctionPointer)] = &[
    ("canParseSource", raw_native!(can_parse_source)),
    ("haveSameShape", raw_native!(have_same_shape)),
    ("shapeChainLength", raw_native!(shape_chain_length)),
    (
        "getStringExternalMemorySize",
        raw_native!(get_string_external_memory_size),
    ),
    ("getExternalMemorySize", raw_native!(get_external_memory_size)),
    ("setDictionaryGeneration", raw_native!(set_dictionary_generation)),
    ("gc", raw_native!(collect_garbage)),
    ("gcYoung", raw_native!(collect_young_garbage)),
    ("classesThatMissStores", raw_native!(classes_that_miss_stores)),
    ("typesWithWrongEdgeStores", raw_native!(types_with_wrong_edge_stores)),
    ("flushCode", raw_native!(flush_code)),
    ("isCodeFlushed", raw_native!(is_code_flushed)),
    ("scrubUnusedStack", raw_native!(scrub_unused_stack_function)),
    ("parkSourceTexts", raw_native!(park_source_texts)),
    (
        "collectGarbageOnEveryAllocation",
        raw_native!(collect_garbage_on_every_allocation),
    ),
    ("createRealm", raw_native!(create_realm)),
    ("addEnginePrivateProperty", raw_native!(add_engine_private_property)),
    ("evaluateSource", raw_native!(evaluate_source)),
    ("evaluateSourceTwice", raw_native!(evaluate_source_twice)),
    ("evaluateModule", raw_native!(evaluate_module)),
    ("runQueuedPromiseJobs", raw_native!(run_queued_promise_jobs)),
    ("runAsyncWaitJobs", raw_native!(run_async_wait_jobs)),
    ("clearKeptObjects", raw_native!(clear_kept_objects)),
    (
        "runQueuedFinalizationRegistryCleanupJobs",
        raw_native!(run_queued_finalization_registry_cleanup_jobs),
    ),
    ("getWeakSetSize", raw_native!(get_weak_set_size)),
    ("getWeakMapSize", raw_native!(get_weak_map_size)),
    ("markAsGarbage", raw_native!(mark_as_garbage)),
    (
        "cleanupFinalizationRegistry",
        raw_native!(cleanup_finalization_registry),
    ),
    ("detachArrayBuffer", raw_native!(detach_array_buffer_function)),
    ("setTimeZone", raw_native!(set_time_zone)),
    ("toUTF8Bytes", raw_native!(to_utf8_bytes)),
    ("createDefaultTypedArray", raw_native!(create_default_typed_array)),
    ("createObjectWithGetHook", raw_native!(create_object_with_get_hook)),
    ("runAfterMovingCollection", raw_native!(run_after_moving_collection)),
    ("addressOf", raw_native!(address_of)),
    ("identityHashOf", raw_native!(identity_hash_of)),
];

/// Calls `callback` once the test file has run, after a collection that moves every cell it can, so that tests can
/// see what they made after it moved.
fn run_after_moving_collection(vm: &Vm) -> ThrowCompletionOr<Value> {
    let callback = vm.argument(0);
    if !callback.is_function() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&callback]);
    }
    call_after_moving_collection(callback.as_object());
    Ok(Value::UNDEFINED)
}

/// The address of the cell `value` holds, which changes when the cell moves.
fn address_of(vm: &Vm) -> ThrowCompletionOr<Value> {
    let value = vm.argument(0);
    if !value.is_cell() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
    }
    Ok(Value::from_f64(value.as_cell().as_ptr().addr() as f64))
}

/// The identity hash of the cell `value` holds, which stays the same when the cell moves.
fn identity_hash_of(vm: &Vm) -> ThrowCompletionOr<Value> {
    let value = vm.argument(0);
    if !value.is_cell() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
    }
    // SAFETY: The value holds a live cell.
    let hash = unsafe { libjs_rust::layout_forward::cell_identity_hash(value.as_cell().as_ptr().cast()) };
    Ok(Value::from_f64(f64::from(hash)))
}

static GET_HOOK: JSHostObjectHooks = JSHostObjectHooks {
    get_prototype_of: None,
    set_prototype_of: None,
    is_extensible: None,
    prevent_extensions: None,
    get_own_property: None,
    define_own_property: None,
    has_property: None,
    get: Some(get_host_data),
    set: None,
    delete_property: None,
    own_property_keys: None,
    is_cacheable_for_inherited_property: None,
    error_data: None,
    get_indexed_value: None,
    has_own_index: None,
    index_of_object: None,
    preserve_identity: None,
};

static OBJECT_WITH_GET_HOOK_CLASS: JSHostClass = JSHostClass::new(
    JS_HOST_CLASS_OBJECT,
    "ObjectWithGetHook",
    None,
    (&raw const GET_HOOK).cast(),
    0,
);

unsafe extern "C" fn get_host_data(
    object: *mut JSObject,
    _: JSPropertyKey,
    _: JSValue,
    _: *mut JSGetCacheMetadata,
    _: u8,
) -> JSCompletion {
    // SAFETY: The runtime lends the hook a live object of its class, whose host data is an object.
    let value = unsafe {
        let host_data = host_data_of(&object_from_abi(object)).expect("the object has host data");
        object_from_abi(host_data.as_ptr().cast())
    };
    completion_into_abi(Ok(Value::from_object(value)))
}

/// An object without a prototype that is ordinary except for its [[Get]], a hook that gives the object in the argument
/// for every property.
fn create_object_with_get_hook(vm: &Vm) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("createObjectWithGetHook runs in a realm");
    let value = vm.argument(0).to_object(vm)?;
    // SAFETY: The class is of kind JS_HOST_CLASS_OBJECT, and the host data is a live cell of the heap.
    let object = unsafe {
        HostObject::create(
            vm,
            realm,
            &OBJECT_WITH_GET_HOOK_CLASS,
            None,
            None,
            NonNull::new(value.as_ptr().cast()),
        )
    };
    Ok(Value::from_object(object))
}

/// Value::as_if<T>(): the object `value` is, if it is a T.
fn as_if<T: GcCell + Extends<Object>>(value: Value) -> Option<Gc<T>> {
    if !value.is_object() {
        return None;
    }
    value.as_object().downcast::<T>()
}

/// The global object of a new realm.
fn create_realm(vm: &Vm) -> ThrowCompletionOr<Value> {
    let root_execution_context = Realm::initialize_host_defined_realm(vm, None, None)?;
    let realm = vm.current_realm().expect("the context of the new realm is running");
    vm.pop_execution_context();
    drop(root_execution_context);
    Ok(Value::from_object(realm.global_object()))
}

fn have_same_shape(vm: &Vm) -> ThrowCompletionOr<Value> {
    let (lhs, rhs) = (vm.argument(0), vm.argument(1));
    for argument in [lhs, rhs] {
        if !argument.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&argument]);
        }
    }
    Ok(Value::from_bool(lhs.as_object().shape() == rhs.as_object().shape()))
}

fn shape_chain_length(vm: &Vm) -> ThrowCompletionOr<Value> {
    let mut shape = vm.argument(0).to_object(vm)?.shape();
    let mut length = 1;
    while let Some(previous) = shape.previous.get() {
        shape = previous;
        length += 1;
    }
    Ok(Value::from_f64(f64::from(length)))
}

fn get_string_external_memory_size(vm: &Vm) -> ThrowCompletionOr<Value> {
    let string = vm.argument(0).to_primitive_string(vm)?;
    Ok(Value::from_f64(string.external_memory_size() as f64))
}

fn get_external_memory_size(vm: &Vm) -> ThrowCompletionOr<Value> {
    let object = vm.argument(0).to_object(vm)?;
    let size = object
        .class()
        .type_info
        .external_memory_size
        // SAFETY: The entry of the object's class takes cells of that class.
        .map_or(0, |external_memory_size| unsafe {
            external_memory_size(object.as_ptr().cast())
        });
    Ok(Value::from_f64(size as f64))
}

fn set_dictionary_generation(vm: &Vm) -> ThrowCompletionOr<Value> {
    let shape = vm.argument(0).to_object(vm)?.shape();
    if !shape.is_dictionary() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"dictionary"]);
    }
    shape.dictionary_generation.set(vm.argument(1).to_u32(vm)?);
    Ok(Value::UNDEFINED)
}

fn can_parse_source(vm: &Vm) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("canParseSource runs in a realm");
    let source = vm.argument(0).to_utf16_string(vm)?;
    let script = Script::parse(vm, &source, realm);
    Ok(Value::from_bool(script.is_ok()))
}

/// The names of the classes, of some whose fields should all record their stores, that a minor collection visits every
/// cell of. That is safe but slow, so nothing else notices when one gets a field that does not.
#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn classes_that_miss_stores(vm: &Vm) -> ThrowCompletionOr<Value> {
    let names: Vec<&str> = [
        Accessor::CLASS,
        ArgumentsObject::CLASS,
        Array::CLASS,
        BigInt::CLASS,
        BoundFunction::CLASS,
        DeclarativeEnvironment::CLASS,
        DescriptorArray::CLASS,
        EcmascriptFunctionObject::CLASS,
        EnvironmentShape::CLASS,
        Executable::CLASS,
        FunctionEnvironment::CLASS,
        GlobalEnvironment::CLASS,
        GlobalSymbolRegistry::CLASS,
        HostObject::CLASS,
        IndexedDictionary::CLASS,
        InlineString::CLASS,
        Map::CLASS,
        NativeAccessor::CLASS,
        NativeFunction::CLASS,
        Object::CLASS,
        PrimitiveString::CLASS,
        PrivateEnvironment::CLASS,
        Realm::CLASS,
        RopeString::CLASS,
        Set::CLASS,
        Shape::CLASS,
        SpecialPropertyCache::CLASS,
        Substring::CLASS,
        TypedArrayBase::CLASS,
        ValueStorage::CLASS,
        WatchpointSet::CLASS,
    ]
    .iter()
    .filter(|class| !class.has_write_barriers())
    .map(|class| class.name)
    .collect();
    Ok(Value::from_string(PrimitiveString::create(
        vm,
        Utf16String::from_utf8(&names.join(" ")),
    )))
}

/// A value of an embedder that has external memory, and no cells.
struct WithExternalMemory;

// SAFETY: The value holds no cells.
unsafe impl Trace for WithExternalMemory {
    fn trace<'c>(&'c self, _: &mut Visitor<'c>) {}

    fn edge_stores() -> EdgeStores {
        <()>::edge_stores()
    }
}

impl ExternalMemorySize for WithExternalMemory {
    fn external_memory_size(&self) -> usize {
        0
    }
}

/// The types that are wrong about whether they record every store, of some that hold references in memory that a cell
/// owns outside the heap, and of some classes of an embedder. The unit tests of LibJS do not build these types.
#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn types_with_wrong_edge_stores(vm: &Vm) -> ThrowCompletionOr<Value> {
    type Pointer = Option<Gc<Object>>;
    type Pointers = Vec<Gc<Object>>;

    static RECORDED: EmbedderClass<RecordedCell<Pointer>> = EmbedderClass::new("Recorded");
    static UNRECORDED: EmbedderClass<Cell<Pointer>> = EmbedderClass::new("Unrecorded");
    static WITHOUT_SIZE: EmbedderClass<WithExternalMemory> = EmbedderClass::new("WithoutSize");
    static WITH_SIZE: EmbedderClass<WithExternalMemory> = EmbedderClass::new_with_external_memory_size("WithSize");

    let mut wrong = Vec::new();
    let mut expect = |name: &str, are_recorded: bool, expected: bool| {
        if are_recorded != expected {
            wrong.push(name.to_owned());
        }
    };
    macro_rules! expect_types {
        ($expected:literal: $($type:ty),+ $(,)?) => {
            $(expect(stringify!($type), <$type>::edge_stores().are_recorded(), $expected);)+
        };
    }
    expect_types!(true:
        Owned<Pointer>,
        Owned<OwnedSlot<Pointer>>,
        Owned<OwnedRefCell<Pointers>>,
        Owned<(Vec<OwnedSlot<Pointer>>, u32)>,
        (Owned<OwnedSlot<Pointer>>, NullableMember<Object>),
        OwnedSlot<u32>,
    );
    // Slots that dirty the card they are in, or none, record nothing in memory outside the heap.
    expect_types!(false:
        Owned<NullableMember<Object>>,
        Owned<GcRefCell<Pointers>>,
        Owned<Cell<Pointer>>,
        Owned<(OwnedSlot<Pointer>, NullableMember<Object>)>,
        Owned<Owned<OwnedSlot<Pointer>>>,
        Owned<OwnedRefCell<Vec<NullableMember<Object>>>>,
        Owned<GcRefCell<OwnedSlot<Pointer>>>,
    );
    // Slots of owned state record nothing without the Owned.
    expect_types!(false:
        OwnedSlot<Pointer>,
        OwnedRefCell<Pointers>,
        (OwnedSlot<Pointer>, NullableMember<Object>),
        GcRefCell<OwnedSlot<Pointer>>,
        Vec<OwnedSlot<Pointer>>,
    );
    expect("class Recorded", RECORDED.class().has_write_barriers(), true);
    expect("class Unrecorded", UNRECORDED.class().has_write_barriers(), false);
    expect("class WithoutSize", WITHOUT_SIZE.class().has_write_barriers(), true);
    expect("class WithSize", WITH_SIZE.class().has_write_barriers(), false);
    Ok(Value::from_string(PrimitiveString::create(
        vm,
        Utf16String::from_utf8(&wrong.join(", ")),
    )))
}

#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn collect_young_garbage(vm: &Vm) -> ThrowCompletionOr<Value> {
    vm.heap().collect_young_garbage();
    Ok(Value::UNDEFINED)
}

#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn collect_garbage(vm: &Vm) -> ThrowCompletionOr<Value> {
    vm.heap().collect_garbage();
    Ok(Value::UNDEFINED)
}

/// Zeroes the 64 KiB of stack below its caller, like GC::scrub_stack_for_testing() does for C++ tests.
#[inline(never)]
fn scrub_unused_stack() {
    core::hint::black_box(&mut [0u8; 64 * 1024]);
}

/// Keeps what earlier calls left on the stack out of the frames of later ones, which may not initialize all of theirs.
#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn scrub_unused_stack_function(_vm: &Vm) -> ThrowCompletionOr<Value> {
    scrub_unused_stack();
    Ok(Value::UNDEFINED)
}

/// Runs collections that flush the code of every function that nothing but the function holds, whatever its age:
/// only the JIT code if the argument is "jit", only the executables without JIT code that needs them if it is
/// "bytecode", and all of both otherwise.
fn flush_code(vm: &Vm) -> ThrowCompletionOr<Value> {
    let layers = if vm.argument(0).is_undefined() {
        ALL_FLUSH_LAYERS
    } else {
        match vm.argument(0).to_primitive_string(vm)?.to_utf8().as_str() {
            "jit" => 1 << FlushLayer::Jit as u8,
            "bytecode" => 1 << FlushLayer::Bytecode as u8,
            _ => ALL_FLUSH_LAYERS,
        }
    };
    // NB: A compile job holds its executable, which would keep the code from being flushed.
    libjs_rust::jit::tier_up::wait_for_compile_jobs(vm);
    // NB: The collector scans the stack conservatively, and its own frames do not overwrite all of what earlier calls
    //     left there.
    scrub_unused_stack();
    vm.code_flushing.flush_at_next_collection(layers);
    vm.heap().collect_garbage();
    // NB: JIT code holds its executable until it is flushed after the first collection, so the second one can flush
    //     the bytecode too.
    if layers != 1 << FlushLayer::Jit as u8 {
        vm.code_flushing.flush_at_next_collection(layers);
        vm.heap().collect_garbage();
    }
    Ok(Value::UNDEFINED)
}

/// Compresses every source text that is large enough for that, whatever its age, and returns how many there are.
#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn park_source_texts(_vm: &Vm) -> ThrowCompletionOr<Value> {
    Ok(Value::from_f64(
        libjs_rust::source_text::park_all_source_texts_now() as f64
    ))
}

/// Whether the code of a function was flushed, and not compiled again yet.
fn is_code_flushed(vm: &Vm) -> ThrowCompletionOr<Value> {
    let Some(function) = as_if::<EcmascriptFunctionObject>(vm.argument(0)) else {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&vm.argument(0)]);
    };
    let shared_data = function.shared_data();
    Ok(Value::from_bool(
        shared_data.executable().is_none() && shared_data.has_flushed_code(),
    ))
}

fn collect_garbage_on_every_allocation(vm: &Vm) -> ThrowCompletionOr<Value> {
    let heap = vm.heap();
    let previous = heap.should_collect_on_every_allocation();
    heap.set_should_collect_on_every_allocation(true);
    let result = call(vm, vm.argument(0), Value::UNDEFINED, &[]);
    heap.set_should_collect_on_every_allocation(previous);
    result
}

fn add_engine_private_property(vm: &Vm) -> ThrowCompletionOr<Value> {
    let object = vm.argument(0).to_object(vm)?;
    let key = Symbol::create_private(vm);
    object.set_engine_private_property(vm, key, vm.argument(1));
    Ok(Value::UNDEFINED)
}

// Based on $262.evalScript
fn evaluate_source(vm: &Vm) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("evaluateSource runs in a realm");

    let source = vm.argument(0).to_utf16_string(vm)?;

    let script = match Script::parse(vm, &source, realm) {
        Ok(script) => script,
        Err(errors) => return vm.throw_completion_with_message(ErrorKind::SyntaxError, errors[0].to_string()),
    };

    vm.run_script(script, None)
}

/// Runs two scripts that share the code they compile to, like those that a browser gets from its cache of compiled
/// scripts, and returns the completion value of the second one.
fn evaluate_source_twice(vm: &Vm) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("evaluateSourceTwice runs in a realm");

    let source = vm.argument(0).to_utf16_string(vm)?;
    let program = EmbedderProgram::parse_and_compile(&source, ProgramType::Script, 1, None);
    let Some(compiled) = program.compiled() else {
        return vm.throw_completion_with_message(ErrorKind::SyntaxError, "the source has syntax errors".to_owned());
    };
    compiled.set_retains_compiled_functions(true);

    let run = || {
        let script = EmbedderProgram::from_compiled(compiled.clone())
            .create_script(
                vm,
                realm,
                SourceCode::create(Utf16String::default(), source.clone()),
                "",
                ForeignCellSlot::empty(),
            )
            .unwrap_or_else(|_| unreachable!("the source has no syntax errors"));
        vm.run_script(script, None)
    };
    run()?;
    run()
}

fn evaluate_module(vm: &Vm) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("evaluateModule runs in a realm");

    let path = Utf16View::of_string(&vm.argument(0).to_utf16_string(vm)?).to_wtf8();
    let module = match parse_module(vm, &String::from_utf8_lossy(&path), realm) {
        Ok(module) => module,
        Err(error) => return vm.throw_completion_with_message(ErrorKind::SyntaxError, error.error.to_string()),
    };

    vm.run_module(module).map(Value::from_object)
}

#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn run_queued_promise_jobs(vm: &Vm) -> ThrowCompletionOr<Value> {
    vm.run_queued_promise_jobs();
    Ok(Value::UNDEFINED)
}

fn run_async_wait_jobs(vm: &Vm) -> ThrowCompletionOr<Value> {
    if vm.is_running_promise_jobs() {
        return vm.throw_completion_with_message(
            ErrorKind::Error,
            "runAsyncWaitJobs cannot run inside a promise job".to_owned(),
        );
    }
    vm.run_async_wait_jobs_until(|| false)?;
    Ok(Value::UNDEFINED)
}

#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn clear_kept_objects(vm: &Vm) -> ThrowCompletionOr<Value> {
    // NB: Testing that a target dies needs this in the middle of a job.
    vm.clear_kept_objects();
    Ok(Value::UNDEFINED)
}

#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn run_queued_finalization_registry_cleanup_jobs(vm: &Vm) -> ThrowCompletionOr<Value> {
    vm.run_queued_finalization_registry_cleanup_jobs();
    Ok(Value::UNDEFINED)
}

fn get_weak_set_size(vm: &Vm) -> ThrowCompletionOr<Value> {
    let object = vm.argument(0).to_object(vm)?;
    let Some(weak_set) = object.downcast::<WeakSet>() else {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"WeakSet"]);
    };
    Ok(Value::from_f64(weak_set.weak_set_size() as f64))
}

fn get_weak_map_size(vm: &Vm) -> ThrowCompletionOr<Value> {
    let object = vm.argument(0).to_object(vm)?;
    let Some(weak_map) = object.downcast::<WeakMap>() else {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"WeakMap"]);
    };
    Ok(Value::from_f64(weak_map.weak_map_size() as f64))
}

fn mark_as_garbage(vm: &Vm) -> ThrowCompletionOr<Value> {
    let argument = vm.argument(0);
    if !argument.is_string() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAString, &[&argument]);
    }

    let variable_name = argument.as_string();

    // In native functions we don't have a lexical environment so get the outer via the execution stack.
    let mut outer_environment = None;
    vm.for_each_execution_context_top_to_bottom(|execution_context| {
        outer_environment = execution_context.lexical_environment.get();
        if outer_environment.is_some() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    let Some(outer_environment) = outer_environment else {
        return vm.throw_completion(
            ErrorKind::ReferenceError,
            ErrorType::UnknownIdentifier,
            &[&variable_name.to_utf8()],
        );
    };

    let name: Utf16FlyString = variable_name.utf16_string_view().to_utf16_fly_string();
    let reference = vm.resolve_binding(&name, Strict::No, Some(outer_environment))?;

    let value = reference.get_value(vm)?;

    if !can_be_held_weakly(value) {
        let description = format!("Variable with name {}", variable_name.to_utf8());
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::CannotBeHeldWeakly, &[&description]);
    }

    reference.put_value(vm, Value::UNDEFINED)?;
    reference.delete_(vm)?;
    vm.heap().uproot_cell(value.as_cell());

    Ok(Value::UNDEFINED)
}

fn cleanup_finalization_registry(vm: &Vm) -> ThrowCompletionOr<Value> {
    let Some(finalization_registry) = as_if::<FinalizationRegistry>(vm.argument(0)) else {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::NotAnObjectOfType,
            &[&"FinalizationRegistry"],
        );
    };

    let callback = vm.argument(1);
    if vm.argument_count() > 1 && !callback.is_function() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&callback]);
    }

    let cleanup_callback = if callback.is_undefined() {
        None
    } else {
        Some(vm.host_make_job_callback()(vm, callback.as_function()))
    };

    finalization_registry.cleanup(vm, cleanup_callback)?;
    Ok(Value::UNDEFINED)
}

fn detach_array_buffer_function(vm: &Vm) -> ThrowCompletionOr<Value> {
    let Some(array_buffer) = as_if::<ArrayBuffer>(vm.argument(0)) else {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"ArrayBuffer"]);
    };
    if array_buffer.is_shared_array_buffer() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::SharedArrayBuffer, &[]);
    }

    detach_array_buffer(vm, array_buffer, Some(vm.argument(1)))?;
    Ok(Value::NULL)
}

/// Core::TimeZone::set_current_time_zone(): the time zone of LibUnicode, and the TZ environment variable of the
/// process.
fn set_current_time_zone(time_zone: Utf16View<'_>) -> Result<(), String> {
    if !unicode_time_zone::set_current_time_zone(time_zone) {
        return Err("Unable to find the provided time zone".to_string());
    }
    let mut time_zone_utf8 = time_zone.to_wtf8();
    // NB: Like the null-terminated string Core::Environment::set() passes on, this ends at the first NUL.
    if let Some(nul_index) = time_zone_utf8.iter().position(|&byte| byte == 0) {
        time_zone_utf8.truncate(nul_index);
    }
    let time_zone_utf8 = CString::new(time_zone_utf8).expect("the time zone has no NUL left");
    set_time_zone_environment_variable(&time_zone_utf8)
}

#[cfg(unix)]
fn set_time_zone_environment_variable(time_zone: &CStr) -> Result<(), String> {
    unsafe extern "C" {
        fn tzset();
    }

    // SAFETY: Both strings are NUL-terminated, and the runner has no other threads that read the environment.
    unsafe {
        if libc::setenv(c"TZ".as_ptr(), time_zone.as_ptr(), 1) != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        tzset();
    }
    Ok(())
}

/// Core::Environment::set() on Windows, which sets the variable in the environment of the C runtime, where _tzset()
/// reads it.
#[cfg(windows)]
fn set_time_zone_environment_variable(time_zone: &CStr) -> Result<(), String> {
    // SAFETY: Both strings are NUL-terminated, and the runner has no other threads that read the environment.
    unsafe {
        let error = libc::putenv_s(c"TZ".as_ptr(), time_zone.as_ptr());
        if error != 0 {
            return Err(format!("_putenv_s failed with error {error}"));
        }
        libc::tzset();
    }
    Ok(())
}

fn set_time_zone(vm: &Vm) -> ThrowCompletionOr<Value> {
    let current_time_zone = unicode_time_zone::current_time_zone();
    let current_time_zone_string = PrimitiveString::create(vm, current_time_zone);
    let time_zone = vm.argument(0).to_utf16_string(vm)?;

    if let Err(error) = set_current_time_zone(Utf16View::of_string(&time_zone)) {
        return vm.throw_completion_with_message(ErrorKind::InternalError, format!("Could not set time zone: {error}"));
    }

    clear_system_time_zone_cache();
    Ok(Value::from_string(current_time_zone_string))
}

fn to_utf8_bytes(vm: &Vm) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("toUTF8Bytes runs in a realm");

    let string = Utf16View::of_string(&vm.argument(0).to_utf16_string(vm)?).to_wtf8();
    let typed_array = Uint8Array::create(vm, realm, string.len())?;

    for (i, &byte) in string.iter().enumerate() {
        typed_array.set_value_in_buffer(vm, i, Value::from_i32(i32::from(byte)), Order::SeqCst);
    }

    Ok(Value::from_object(typed_array))
}

fn create_default_typed_array(vm: &Vm) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("createDefaultTypedArray runs in a realm");

    let typed_array = typed_array_from(vm, vm.argument(0))?;
    let length = vm.argument(1).to_index(vm)?;
    let Ok(length) = usize::try_from(length) else {
        return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"typed array"]);
    };

    Ok(Value::from_object(typed_array.create_default(vm, realm, length)?))
}

#[derive(Clone, Copy)]
enum Expectation {
    Early,
    Fail,
    Pass,
    ExplicitPass,
}

/// With --test262-parser-tests, a file only has to parse, or fail to parse, as the
/// directory it is in says. Builds without the JIT skip the tests of the JIT in jit directories, which use the jit
/// object.
pub fn run_file(
    vm: &Vm,
    context: &RunFileContext<'_>,
    test_file: &str,
    realm: Gc<Realm>,
) -> Result<JSFileResult, RunFileHookResult> {
    let test262_parser_tests = context.program_flag;
    if !libjs_rust::jit::BUILT && test_file.contains("/jit/") {
        return Err(RunFileHookResult::SkipFile);
    }
    if !test262_parser_tests {
        return Err(RunFileHookResult::RunAsNormal);
    }

    let start_time = get_time_in_ms();

    let dirname = lexical_path_dirname(test_file);
    let expectation = if dirname.ends_with("early") {
        Expectation::Early
    } else if dirname.ends_with("fail") {
        Expectation::Fail
    } else if dirname.ends_with("pass-explicit") {
        Expectation::ExplicitPass
    } else if dirname.ends_with("pass") {
        Expectation::Pass
    } else {
        return Err(RunFileHookResult::SkipFile);
    };

    let is_module = test_file
        .rsplit('/')
        .next()
        .is_some_and(|basename| basename.ends_with(".module.js"));
    let parse_succeeded = if is_module {
        parse_module(vm, test_file, realm).is_ok()
    } else {
        parse_script(vm, test_file, realm).is_ok()
    };

    let (expectation_string, test_passed, message) = match expectation {
        Expectation::Early | Expectation::Fail => (
            "File should not parse",
            !parse_succeeded,
            "Expected the file to fail parsing, but it did not",
        ),
        Expectation::Pass | Expectation::ExplicitPass => (
            "File should parse",
            parse_succeeded,
            "Expected the file to parse, but it did not",
        ),
    };
    let message = if test_passed { "" } else { message };

    let test_result = if test_passed {
        TestResult::Pass
    } else {
        TestResult::Fail
    };
    let test_path = relative_path(test_file, context.test_root).expect("the test file is below the test root");
    let duration_ms = get_time_in_ms() - start_time;
    Ok(JSFileResult {
        name: test_path.clone(),
        error: None,
        time_taken: duration_ms,
        most_severe_test_result: test_result,
        suites: vec![Suite {
            path: test_path,
            name: b"Parse file".to_vec(),
            most_severe_test_result: test_result,
            tests: vec![Case {
                name: expectation_string.as_bytes().to_vec(),
                result: test_result,
                details: message.as_bytes().to_vec(),
                duration_us: (duration_ms as u64).wrapping_mul(1000),
            }],
        }],
        logged_messages: Vec::new(),
    })
}

/// LexicalPath::dirname() of an absolute path.
fn lexical_path_dirname(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(index) => &path[..index],
        None => ".",
    }
}
