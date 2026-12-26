/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The abstract operations that the runtime's objects, environments and built-ins share.

use core::cell::Cell;
use core::ptr::NonNull;
use std::collections::{HashMap, HashSet};

use ak::{ScopeGuard, Utf16FlyString, Utf16String};
use indexmap::IndexSet;
use num_bigint::Sign;
use num_integer::Integer;
use num_traits::{Signed, Zero};

use crate::bytecode::dump_options::should_dump_bytecode;
use crate::bytecode::executable::{Executable, PropertyLookupCache, StaticPropertyLookupCacheSite};
use crate::bytecode::property_access::cached_property_slot;
use crate::compile::{CompiledEval, EvalContext};
use crate::gc::class::{Extends, GcCell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::gc_ref_cell::GcRefCell;
use crate::gc::root::MarkedVec;
use crate::interpreter::runtime_functions::unimplemented_runtime_function;
use crate::interpreter::vm::{CompilationType, EvalMode, Vm};
use crate::layout::cell::Gc;
use crate::layout::execution_context::ScriptOrModule;
use crate::layout::function_object::{EcmascriptFunctionObject, FunctionObject, RawNativeFunction};
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::accessor::Accessor;
use crate::runtime::arguments_object::ArgumentsObject;
use crate::runtime::big_int::SignedBigInteger;
use crate::runtime::bound_function::BoundFunction;
use crate::runtime::canonical_index::{CanonicalIndex, CanonicalIndexType};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Completion, Must, Throw, ThrowCompletionOr};
use crate::runtime::cyclic_module::CyclicModule;
use crate::runtime::declarative_environment::DeclarativeEnvironment;
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;
use crate::runtime::environment::{Environment, InitializeBindingHint, ThisBindingStatus};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_environment::FunctionEnvironment;
use crate::runtime::global_environment::GlobalEnvironment;
use crate::runtime::indexed_properties::ValueAndAttributes;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::iterator::{IteratorHint, get_iterator, iterator_step_value, try_or_close_iterator};
use crate::runtime::module_loading::{ImportedModulePayload, ImportedModuleReferrer};
use crate::runtime::module_request::{ImportAttribute, ModuleRequest};
use crate::runtime::native_function::{NativeFunction, raw_native};
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, Object, PropertyKind, StackFrameInfo};
use crate::runtime::object_environment::{IsWithEnvironment, ObjectEnvironment};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::private_environment::PrivateEnvironment;
use crate::runtime::promise_capability::{new_promise_capability, try_or_reject};
use crate::runtime::property_attributes::PropertyAttributes;
use crate::runtime::property_descriptor::PropertyDescriptor;
use crate::runtime::property_key::{NonSymbolPropertyKey, PropertyKey};
use crate::runtime::proxy_object::ProxyObject;
use crate::runtime::realm::Realm;
use crate::runtime::shared_function_instance_data::{
    ClassFieldInitializerName, ConstructorKind, SharedFunctionInstanceData, ThisMode,
};
use crate::runtime::string_conversions::parse_number_f64;
use crate::runtime::string_prototype::string_index_of;
use crate::runtime::suppressed_error::SuppressedError;
use crate::runtime::temporal::abstract_operations::to_integer_with_truncation;
use crate::runtime::value::{number_to_utf16_string, same_value};
use crate::runtime::value_conversions::MAX_ARRAY_LIKE_INDEX;
use crate::script::LexicalBinding;
use crate::source_code::SourceCode;
use crate::utf16::{Utf16Display, Utf16StringBuilder, Utf16View, to_utf16_fly_string};
use libgc_api::Trace;

/// The Object a function object starts with.
pub fn function_object_as_object(function: Gc<FunctionObject>) -> Gc<Object> {
    function.upcast()
}

pub const MAX_JS_STRING_LENGTH: u32 = crate::utf16::MAX_STRING_LENGTH as u32;

pub fn max_js_string_length() -> usize {
    MAX_JS_STRING_LENGTH as usize
}

pub fn checked_js_string_length_sum(
    vm: &Vm,
    addend_a: usize,
    addend_b: usize,
    error_type: ErrorType,
) -> ThrowCompletionOr<usize> {
    match addend_a.checked_add(addend_b) {
        Some(sum) if sum <= max_js_string_length() => Ok(sum),
        _ => vm.throw_completion(ErrorKind::RangeError, error_type, &[]),
    }
}

pub fn checked_js_string_length_product(
    vm: &Vm,
    factor_a: usize,
    factor_b: usize,
    error_type: ErrorType,
) -> ThrowCompletionOr<usize> {
    match factor_a.checked_mul(factor_b) {
        Some(product) if product <= max_js_string_length() => Ok(product),
        _ => vm.throw_completion(ErrorKind::RangeError, error_type, &[]),
    }
}

// 7.2.1 RequireObjectCoercible ( argument ), https://tc39.es/ecma262/#sec-requireobjectcoercible
pub fn require_object_coercible(vm: &Vm, value: Value) -> ThrowCompletionOr<Value> {
    if value.is_nullish() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotObjectCoercible, &[&value]);
    }
    Ok(value)
}

// 7.2.4 IsConstructor ( argument ), https://tc39.es/ecma262/#sec-isconstructor
pub fn is_constructor(argument: Value) -> bool {
    argument.is_constructor()
}

fn frame_info_for_call(vm: &Vm, function: &Object, arguments_list: &[Value]) -> ThrowCompletionOr<StackFrameInfo> {
    let mut info = StackFrameInfo {
        argument_count: u32::try_from(arguments_list.len()).expect("the argument count fits in u32"),
        ..Default::default()
    };
    function.get_stack_frame_info(vm, &mut info)?;
    Ok(info)
}

/// Allocates the callee's frame on the interpreter stack and frees it when `body` returns.
#[inline]
fn with_callee_context<T>(
    vm: &Vm,
    function: &Object,
    arguments_list: &[Value],
    stack_frame_info: StackFrameInfo,
    body: impl FnOnce(&crate::layout::execution_context::ExecutionContext) -> ThrowCompletionOr<T>,
) -> ThrowCompletionOr<T> {
    let stack = vm.interpreter_stack();
    let stack_mark = stack.top.get();
    let (registers_and_locals_count, constant_count, argument_count) = (
        stack_frame_info.registers_and_locals_count,
        stack_frame_info.constant_count,
        stack_frame_info.argument_count,
    );
    let callee_context = stack
        .allocate(registers_and_locals_count, constant_count, argument_count)
        .or_else(|| {
            function
                .ignores_stack_space_limit()
                .then(|| stack.allocate_past_limit(registers_and_locals_count, constant_count, argument_count))
                .flatten()
        });
    let Some(callee_context) = callee_context else {
        return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
    };
    let _deallocate_guard = ScopeGuard::new(|| stack.deallocate(stack_mark));

    // SAFETY: The frame was just allocated and stays allocated until the guard frees it.
    let callee_context = unsafe { callee_context.as_ref() };
    // NB: The frame has a slot for every parameter, and for every argument past those.
    let (passed, missing) = callee_context.arguments().split_at(arguments_list.len());
    for (slot, argument) in passed.iter().zip(arguments_list) {
        slot.set(*argument);
    }
    for slot in missing {
        slot.set(Value::UNDEFINED);
    }
    callee_context.passed_argument_count.set(arguments_list.len() as u32);

    body(callee_context)
}

/// Calling a raw native function as a getter needs no argument or bytecode slots. Allocate its empty frame directly, keeping
/// the usual native call boundary even for a getter that runs script or throws.
pub(crate) fn call_getter(vm: &Vm, getter: Gc<FunctionObject>, receiver: Value) -> ThrowCompletionOr<Value> {
    let object = function_object_as_object(getter);
    if let Some(raw) = object.downcast::<RawNativeFunction>() {
        return with_callee_context(vm, &object, &[], StackFrameInfo::default(), |context| {
            raw.call_getter(vm, context, receiver)
        });
    }
    call_function_object(vm, getter, receiver, &[])
}

/// Call(F, V, argumentsList) of the raw native function `function`, with `steps` in place of the steps of the function:
/// they run in the frame Call gives it, with its realm, as part of it. For a builtin that goes on with the steps of
/// another builtin that it would otherwise call, where it has taken the first of them itself.
pub(crate) fn call_native_function_with_steps(
    vm: &Vm,
    function: Gc<RawNativeFunction>,
    this_value: Value,
    arguments_list: &[Value],
    steps: impl FnOnce(&Vm) -> ThrowCompletionOr<Value>,
) -> ThrowCompletionOr<Value> {
    let object: Gc<Object> = function.upcast();
    let info = frame_info_for_call(vm, &object, arguments_list)?;
    with_callee_context(vm, &object, arguments_list, info, |context| {
        function.call_with_steps(vm, context, this_value, steps)
    })
}

// 7.3.14 Call ( F, V [ , argumentsList ] ), https://tc39.es/ecma262/#sec-call
pub fn call(vm: &Vm, function: Value, this_value: Value, arguments_list: &[Value]) -> ThrowCompletionOr<Value> {
    // 1. If argumentsList is not present, set argumentsList to a new empty List.

    // 2. If IsCallable(F) is false, throw a TypeError exception.
    if !function.is_function() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&function]);
    }

    // 3. Return ? F.[[Call]](V, argumentsList).
    call_function_object(vm, function.as_function(), this_value, arguments_list)
}

// 7.3.14 Call ( F, V [ , argumentsList ] ), https://tc39.es/ecma262/#sec-call
pub fn call_function_object(
    vm: &Vm,
    function: Gc<FunctionObject>,
    this_value: Value,
    arguments_list: &[Value],
) -> ThrowCompletionOr<Value> {
    // 1. If argumentsList is not present, set argumentsList to a new empty List.

    // 2. If IsCallable(F) is false, throw a TypeError exception.
    // Note: Called with a FunctionObject ref

    // 3. Return ? F.[[Call]](V, argumentsList).
    let function = function_object_as_object(function);
    // OPTIMIZATION: For an already compiled ordinary function that needs neither a new environment nor a
    //               this binding, the same executable sizes the frame and runs it. Nothing between those
    //               steps can collect and flush its code. Keep the native caller's execution context boundary.
    let direct = function.downcast::<EcmascriptFunctionObject>().and_then(|callee| {
        let executable = callee.shared_data().direct_call_executable()?;
        Some((callee, executable))
    });
    let info = match direct {
        Some((callee, executable)) => callee.frame_info_for_executable(&executable, arguments_list.len()),
        None => frame_info_for_call(vm, &function, arguments_list)?,
    };
    with_callee_context(vm, &function, arguments_list, info, |context| {
        if let Some((callee, executable)) = direct {
            // NB: The fresh frame already has undefined as new.target. With no new function
            //     environment, the context gets its variable environment from the function.
            context.function.set(Some(callee.upcast()));
            context.lexical_environment.set(callee.environment());
            vm.push_execution_context_in_realm(NonNull::from(context), Some(callee.shape().realm()));
            let result = vm.run_executable(NonNull::from(context), executable, 0);
            vm.pop_execution_context();
            return result.map_err(Throw::new);
        }
        let Some(internal_call) = function.internal_call_method() else {
            unimplemented_runtime_function(&format!("[[Call]] of a {}", function.class().name), 0);
        };
        internal_call(&function, vm, context, this_value)
    })
}

// 7.3.15 Construct ( F [ , argumentsList [ , newTarget ] ] ), https://tc39.es/ecma262/#sec-construct
pub fn construct(
    vm: &Vm,
    function: Gc<FunctionObject>,
    arguments_list: &[Value],
    new_target: Option<Gc<FunctionObject>>,
) -> ThrowCompletionOr<Gc<Object>> {
    // 1. If newTarget is not present, set newTarget to F.
    let new_target = new_target.unwrap_or(function);

    // 2. If argumentsList is not present, set argumentsList to a new empty List.

    // 3. Return ? F.[[Construct]](argumentsList, newTarget).
    let function = function_object_as_object(function);
    let Some(internal_construct) = function.internal_construct_method() else {
        unimplemented_runtime_function(&format!("[[Construct]] of a {}", function.class().name), 0);
    };
    let info = frame_info_for_call(vm, &function, arguments_list)?;
    with_callee_context(vm, &function, arguments_list, info, |callee_context| {
        internal_construct(&function, vm, callee_context, new_target)
    })
}

// 7.3.19 LengthOfArrayLike ( obj ), https://tc39.es/ecma262/#sec-lengthofarraylike
pub fn length_of_array_like(vm: &Vm, object: &Object) -> ThrowCompletionOr<u64> {
    // OPTIMIZATION: For Array objects with a magical "length" property, it should always reflect the size of indexed property storage.
    if object.has_magical_length_property() {
        return Ok(u64::from(object.indexed_array_like_size()));
    }

    // 1. Return ℝ(? ToLength(? Get(obj, "length"))).
    object
        .get_with_cache(
            vm,
            &NAMES.length,
            vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::LengthOfArrayLike),
        )?
        .to_length(vm)
}

// 7.3.20 CreateListFromArrayLike ( obj [ , elementTypes ] ), https://tc39.es/ecma262/#sec-createlistfromarraylike
pub fn create_list_from_array_like<'vm>(
    vm: &'vm Vm,
    value: Value,
    check_value: Option<&dyn Fn(Value) -> ThrowCompletionOr<()>>,
) -> ThrowCompletionOr<MarkedVec<'vm, Value>> {
    // 1. If elementTypes is not present, set elementTypes to « Undefined, Null, Boolean, String, Symbol, Number, BigInt, Object ».

    // 2. If Type(obj) is not Object, throw a TypeError exception.
    if !value.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
    }

    let array_like = value.as_object();

    // 3. Let len be ? LengthOfArrayLike(obj).
    let length = length_of_array_like(vm, &array_like)?;

    list_from_array_like(vm, &array_like, length, check_value)
}

/// CreateListFromArrayLike ( obj ), for the arguments of a call: An array-like longer than any call can take throws
/// before any of its elements are read.
pub fn create_argument_list_from_array_like(vm: &Vm, value: Value) -> ThrowCompletionOr<MarkedVec<'_, Value>> {
    if !value.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
    }
    let array_like = value.as_object();
    let length = length_of_array_like(vm, &array_like)?;
    throw_if_too_many_arguments(vm, length)?;
    list_from_array_like(vm, &array_like, length, None)
}

/// Throws where `argument_count` is more arguments than any call can pass.
pub fn throw_if_too_many_arguments(vm: &Vm, argument_count: u64) -> ThrowCompletionOr<()> {
    if argument_count > crate::interpreter::interpreter_stack::MAXIMUM_ARGUMENT_COUNT {
        return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
    }
    Ok(())
}

/// Steps 4 through 7 of CreateListFromArrayLike.
fn list_from_array_like<'vm>(
    vm: &'vm Vm,
    array_like: &Object,
    length: u64,
    check_value: Option<&dyn Fn(Value) -> ThrowCompletionOr<()>>,
) -> ThrowCompletionOr<MarkedVec<'vm, Value>> {
    // 4. Let list be a new empty List.
    // NB: The list grows as its elements are read, past what it reserves: A length no list could hold, such as an
    //     ownKeys trap's, then fails on the elements it reads rather than on the reservation.
    let list = MarkedVec::with_capacity(
        vm,
        length.min(crate::interpreter::interpreter_stack::MAXIMUM_ARGUMENT_COUNT) as usize,
    );

    // 5. Let index be 0.
    // 6. Repeat, while index < len,
    for index in 0..length {
        // a. Let indexName be ! ToString(𝔽(index)).
        let index_name = PropertyKey::from_number(index);

        // b. Let next be ? Get(obj, indexName).
        let next = array_like.get(vm, &index_name)?;

        // c. If Type(next) is not an element of elementTypes, throw a TypeError exception.
        if let Some(check_value) = check_value {
            check_value(next)?;
        }

        // d. Append next as the last element of list.
        list.push(next);
    }

    // 7. Return list.
    Ok(list)
}

/// The @@species getter of the constructors below, which JIT code computes inline: it returns its `this` value.
pub(crate) static SYMBOL_SPECIES_GETTER: RawNativeFunctionPointer = raw_native!(symbol_species_getter);

// 22.2.5.3 get RegExp [ %Symbol.species% ], https://tc39.es/ecma262/#sec-get-regexp-@@species
// 23.1.2.5 get Array [ @@species ], https://tc39.es/ecma262/#sec-get-array-@@species
// 23.2.2.4 get %TypedArray% [ @@species ], https://tc39.es/ecma262/#sec-get-%typedarray%-@@species
// 24.1.2.3 get Map [ @@species ], https://tc39.es/ecma262/#sec-get-map-@@species
// 24.2.2.2 get Set [ @@species ], https://tc39.es/ecma262/#sec-get-set-@@species
// 25.1.5.3 get ArrayBuffer [ @@species ], https://tc39.es/ecma262/#sec-get-arraybuffer-@@species
// 25.2.4.2 get SharedArrayBuffer [ @@species ], https://tc39.es/ecma262/#sec-sharedarraybuffer-@@species
// 27.2.4.10 get Promise [ @@species ], https://tc39.es/ecma262/#sec-get-promise-@@species
#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn symbol_species_getter(vm: &Vm) -> ThrowCompletionOr<Value> {
    // 1. Return the this value.
    Ok(vm.this_value())
}

pub(crate) fn cached_species_getter_is_builtin(vm: &Vm, constructor: Gc<Object>, cache: &PropertyLookupCache) -> bool {
    if constructor.is_proxy_object() {
        return false;
    }
    let Some(species) = cached_property_slot(constructor, cache, 0) else {
        return false;
    };
    species.is_accessor()
        && species
            .as_accessor()
            .getter_is_raw_native_function(vm, SYMBOL_SPECIES_GETTER)
}

// 7.3.23 SpeciesConstructor ( O, defaultConstructor ), https://tc39.es/ecma262/#sec-speciesconstructor
pub fn species_constructor(
    vm: &Vm,
    object: &Object,
    default_constructor: Gc<FunctionObject>,
) -> ThrowCompletionOr<Gc<FunctionObject>> {
    // 1. Let C be ? Get(O, "constructor").
    let constructor = object.get_with_cache(
        vm,
        &NAMES.constructor,
        vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::SpeciesConstructorConstructor),
    )?;

    // 2. If C is undefined, return defaultConstructor.
    if constructor.is_undefined() {
        return Ok(default_constructor);
    }

    // 3. If Type(C) is not Object, throw a TypeError exception.
    if !constructor.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&constructor]);
    }

    // 4. Let S be ? Get(C, @@species).
    let cache = vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::SpeciesConstructorSpecies);
    // OPTIMIZATION: The @@species getter of the builtin constructors returns the this value, so it is not called.
    let species = if cached_species_getter_is_builtin(vm, constructor.as_object(), cache) {
        constructor
    } else {
        constructor
            .as_object()
            .get_with_cache(vm, &PropertyKey::from(vm.well_known_symbols().species), cache)?
    };

    // 5. If S is either undefined or null, return defaultConstructor.
    if species.is_nullish() {
        return Ok(default_constructor);
    }

    // 6. If IsConstructor(S) is true, return S.
    if species.is_constructor() {
        return Ok(species.as_function());
    }

    // 7. Throw a TypeError exception.
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&species])
}

// 7.3.25 GetFunctionRealm ( obj ), https://tc39.es/ecma262/#sec-getfunctionrealm
pub fn get_function_realm(vm: &Vm, function: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Realm>> {
    // 1. If obj has a [[Realm]] internal slot, then
    if let Some(realm) = function.realm() {
        // a. Return obj.[[Realm]].
        return Ok(realm);
    }

    // 2. If obj is a bound function exotic object, then
    if let Some(bound_function) = function.upcast::<Object>().downcast::<BoundFunction>() {
        // a. Let boundTargetFunction be obj.[[BoundTargetFunction]].
        let bound_target_function = bound_function.bound_target_function();

        // b. Return ? GetFunctionRealm(boundTargetFunction).
        return get_function_realm(vm, bound_target_function);
    }

    // 3. If obj is a Proxy exotic object, then
    if let Some(proxy) = function.upcast::<Object>().downcast::<ProxyObject>() {
        // a. a. Perform ? ValidateNonRevokedProxy(obj).
        proxy.validate_non_revoked_proxy(vm)?;

        // b. Let proxyTarget be obj.[[ProxyTarget]].
        let proxy_target = proxy.target();

        // c. Assert: proxyTarget is a function object.
        assert!(proxy_target.is_function());

        // d. Return ? GetFunctionRealm(proxyTarget).
        return get_function_realm(vm, Value::from_object(proxy_target).as_function());
    }

    // 4. Return the current Realm Record.
    Ok(vm.current_realm().expect("there is a current realm"))
}

/// The groups GroupBy collects, in the order their keys first appeared, for the key coercion that tells their keys
/// apart.
pub trait KeyedGroups<'vm> {
    type Key;

    fn new(vm: &'vm Vm) -> Self;

    /// Steps g and h of GroupBy: the key the coercion makes of what the callback returned.
    fn coerce_key(vm: &Vm, key: Value) -> ThrowCompletionOr<Self::Key>;

    // 7.3.35 AddValueToKeyedGroup ( groups, key, value ), https://tc39.es/ecma262/#sec-add-value-to-keyed-group
    fn add_value_to_keyed_group(&mut self, key: Self::Key, value: Value);
}

/// The groups of GroupBy with the property key coercion.
pub struct PropertyKeyGroups<'vm> {
    vm: &'vm Vm,
    keys: MarkedVec<'vm, PropertyKey>,
    elements: Vec<MarkedVec<'vm, Value>>,
    /// Symbol keys are only kept in the marked list of keys and looked up one by one.
    index_of_string_or_number_key: HashMap<NonSymbolPropertyKey, usize>,
}

impl<'vm> PropertyKeyGroups<'vm> {
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn key(&self, index: usize) -> PropertyKey {
        self.keys.get(index).expect("the group exists")
    }

    pub fn elements(&self, index: usize) -> &MarkedVec<'vm, Value> {
        &self.elements[index]
    }

    fn find(&self, key: &PropertyKey) -> Option<usize> {
        if key.is_symbol() {
            return (0..self.keys.len()).find(|&index| self.keys.get(index).as_ref() == Some(key));
        }
        self.index_of_string_or_number_key.get(key).copied()
    }
}

impl<'vm> KeyedGroups<'vm> for PropertyKeyGroups<'vm> {
    type Key = PropertyKey;

    fn new(vm: &'vm Vm) -> Self {
        Self {
            vm,
            keys: MarkedVec::new(vm),
            elements: Vec::new(),
            index_of_string_or_number_key: HashMap::new(),
        }
    }

    fn coerce_key(vm: &Vm, key: Value) -> ThrowCompletionOr<PropertyKey> {
        // g. If keyCoercion is property, then
        //     i. Set key to Completion(ToPropertyKey(key)).
        key.to_property_key(vm)
    }

    fn add_value_to_keyed_group(&mut self, key: PropertyKey, value: Value) {
        // 1. For each Record { [[Key]], [[Elements]] } g of groups, do
        //      a. If SameValue(g.[[Key]], key) is true, then
        //      NOTE: This is performed in KeyedGroupTraits::equals for groupToMap and Traits<JS::PropertyKey>::equals for group.
        if let Some(existing_group) = self.find(&key) {
            // i. Assert: exactly one element of groups meets this criteria.
            // NOTE: This is done on insertion into the hash map, as only `set` tells us if we overrode an entry.

            // ii. Append value as the last element of g.[[Elements]].
            self.elements[existing_group].push(value);

            // iii. Return unused.
            return;
        }

        // 2. Let group be the Record { [[Key]]: key, [[Elements]]: « value » }.
        let new_elements = MarkedVec::new(self.vm);
        new_elements.push(value);

        // 3. Append group as the last element of groups.
        if let Some(key) = NonSymbolPropertyKey::new(key.clone()) {
            self.index_of_string_or_number_key.insert(key, self.keys.len());
        }
        self.keys.push(key);
        self.elements.push(new_elements);

        // 4. Return unused.
    }
}

// 7.3.36 GroupBy ( items, callbackfn, keyCoercion ), https://tc39.es/ecma262/#sec-groupby
pub fn group_by<'vm, Groups: KeyedGroups<'vm>>(
    vm: &'vm Vm,
    items: Value,
    callback_function: Value,
) -> ThrowCompletionOr<Groups> {
    // 1. Perform ? RequireObjectCoercible(items).
    require_object_coercible(vm, items)?;

    // 2. If IsCallable(callbackfn) is false, throw a TypeError exception.
    if !callback_function.is_function() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&callback_function]);
    }

    // 3. Let groups be a new empty List.
    let mut groups = Groups::new(vm);

    // 4. Let iteratorRecord be ? GetIterator(items, sync).
    let iterator_record = get_iterator(vm, items, IteratorHint::Sync)?;

    // 5. Let k be 0.
    let mut k: u64 = 0;

    // 6. Repeat,
    loop {
        // a. If k ≥ 2^53 - 1, then
        if k as f64 >= MAX_ARRAY_LIKE_INDEX {
            // i. Let error be ThrowCompletion(a newly created TypeError object).
            let error: ThrowCompletionOr<()> = vm.throw_completion(ErrorKind::TypeError, ErrorType::ArrayMaxSize, &[]);

            // ii. Return ? IteratorClose(iteratorRecord, error).
            try_or_close_iterator!(vm, &iterator_record, error);
        }

        // b. Let next be ? IteratorStepValue(iteratorRecord).
        let next = iterator_step_value(vm, &iterator_record)?;

        // c. If next is DONE, then
        let Some(value) = next else {
            // i. Return groups.
            return Ok(groups);
        };

        // d. Let value be next.

        // e. Let key be Completion(Call(callbackfn, undefined, « value, 𝔽(k) »)).
        // f. IfAbruptCloseIterator(key, iteratorRecord).
        let key = try_or_close_iterator!(
            vm,
            &iterator_record,
            call(
                vm,
                callback_function,
                Value::UNDEFINED,
                &[value, Value::from_f64(k as f64)]
            )
        );

        // g. If keyCoercion is property, then
        //     ii. IfAbruptCloseIterator(key, iteratorRecord).
        // h. Else,
        //     i. Assert: keyCoercion is zero.
        //     ii. Set key to CanonicalizeKeyedCollectionKey(key).
        let key = try_or_close_iterator!(vm, &iterator_record, Groups::coerce_key(vm, key));

        // i. Perform AddValueToKeyedGroup(groups, key, value).
        groups.add_value_to_keyed_group(key, value);

        // j. Set k to k + 1.
        k += 1;
    }
}

// 10.1.6.2 IsCompatiblePropertyDescriptor ( Extensible, Desc, Current ), https://tc39.es/ecma262/#sec-iscompatiblepropertydescriptor
pub fn is_compatible_property_descriptor(
    vm: &Vm,
    extensible: bool,
    descriptor: &mut PropertyDescriptor,
    current: &Option<PropertyDescriptor>,
) -> bool {
    // 1. Return ValidateAndApplyPropertyDescriptor(undefined, "", Extensible, Desc, Current).
    validate_and_apply_property_descriptor(
        vm,
        None,
        &PropertyKey::from(Utf16FlyString::default()),
        extensible,
        descriptor,
        current,
    )
}

// 10.1.6.3 ValidateAndApplyPropertyDescriptor ( O, P, extensible, Desc, current ), https://tc39.es/ecma262/#sec-validateandapplypropertydescriptor
pub fn validate_and_apply_property_descriptor(
    vm: &Vm,
    object: Option<&Object>,
    property_key: &PropertyKey,
    extensible: bool,
    descriptor: &mut PropertyDescriptor,
    current: &Option<PropertyDescriptor>,
) -> bool {
    // 1. Assert: IsPropertyKey(P) is true.

    // 2. If current is undefined, then
    let Some(current) = current else {
        // a. If extensible is false, return false.
        if !extensible {
            return false;
        }

        // b. If O is undefined, return true.
        let Some(object) = object else {
            return true;
        };

        // c. If IsAccessorDescriptor(Desc) is true, then
        if descriptor.is_accessor_descriptor() {
            // i. Create an own accessor property named P of object O whose [[Get]], [[Set]], [[Enumerable]], and [[Configurable]] attributes are set to the value of the corresponding field in Desc if Desc has that field, or to the attribute's default value otherwise.
            let accessor = Accessor::create(vm, descriptor.get.unwrap_or(None), descriptor.set.unwrap_or(None), None);
            let offset = object.storage_add(
                vm,
                property_key,
                ValueAndAttributes::new(Value::from_accessor(accessor), descriptor.attributes()),
            );
            descriptor.property_offset = offset;
        }
        // d. Else,
        else {
            // i. Create an own data property named P of object O whose [[Value]], [[Writable]], [[Enumerable]], and [[Configurable]] attributes are set to the value of the corresponding field in Desc if Desc has that field, or to the attribute's default value otherwise.
            let value = descriptor.value.unwrap_or(Value::UNDEFINED);
            let offset = object.storage_add(
                vm,
                property_key,
                ValueAndAttributes::new(value, descriptor.attributes()),
            );
            descriptor.property_offset = offset;
        }

        // e. Return true.
        return true;
    };

    // 3. Assert: current is a fully populated Property Descriptor.
    let fully_populated = |field: Option<bool>| field.expect("the current descriptor is fully populated");

    // 4. If Desc does not have any fields, return true.
    if descriptor.is_empty() {
        return true;
    }

    let current_configurable = fully_populated(current.configurable);

    // 5. If current.[[Configurable]] is false, then
    if !current_configurable {
        // a. If Desc has a [[Configurable]] field and Desc.[[Configurable]] is true, return false.
        if descriptor.configurable == Some(true) {
            return false;
        }

        // b. If Desc has an [[Enumerable]] field and SameValue(Desc.[[Enumerable]], current.[[Enumerable]]) is false, return false.
        if descriptor
            .enumerable
            .is_some_and(|enumerable| enumerable != fully_populated(current.enumerable))
        {
            return false;
        }

        // c. If IsGenericDescriptor(Desc) is false and SameValue(IsAccessorDescriptor(Desc), IsAccessorDescriptor(current)) is false, return false.
        if !descriptor.is_generic_descriptor()
            && (descriptor.is_accessor_descriptor() != current.is_accessor_descriptor())
        {
            return false;
        }

        // d. If IsAccessorDescriptor(current) is true, then
        if current.is_accessor_descriptor() {
            // i. If Desc has a [[Get]] field and SameValue(Desc.[[Get]], current.[[Get]]) is false, return false.
            if descriptor
                .get
                .is_some_and(|get| get != current.get.expect("the current descriptor is fully populated"))
            {
                return false;
            }

            // ii. If Desc has a [[Set]] field and SameValue(Desc.[[Set]], current.[[Set]]) is false, return false.
            if descriptor
                .set
                .is_some_and(|set| set != current.set.expect("the current descriptor is fully populated"))
            {
                return false;
            }
        }
        // e. Else if current.[[Writable]] is false, then
        else if !fully_populated(current.writable) {
            // i. If Desc has a [[Writable]] field and Desc.[[Writable]] is true, return false.
            if descriptor.writable == Some(true) {
                return false;
            }

            // ii. If Desc has a [[Value]] field and SameValue(Desc.[[Value]], current.[[Value]]) is false, return false.
            if descriptor.value.is_some_and(|value| {
                !same_value(value, current.value.expect("the current descriptor is fully populated"))
            }) {
                return false;
            }
        }
    }

    // 6. If O is not undefined, then
    if let Some(object) = object {
        // a. If IsDataDescriptor(current) is true and IsAccessorDescriptor(Desc) is true, then
        if current.is_data_descriptor() && descriptor.is_accessor_descriptor() {
            // i. If Desc has a [[Configurable]] field, let configurable be Desc.[[Configurable]], else let configurable be current.[[Configurable]].
            let configurable = descriptor.configurable.unwrap_or(current_configurable);

            // ii. If Desc has a [[Enumerable]] field, let enumerable be Desc.[[Enumerable]], else let enumerable be current.[[Enumerable]].
            let enumerable = descriptor.enumerable.unwrap_or(fully_populated(current.enumerable));

            // iii. Replace the property named P of object O with an accessor property having [[Configurable]] and [[Enumerable]] attributes set to configurable and enumerable, respectively, and each other attribute set to its corresponding value in Desc if present, otherwise to its default value.
            let accessor = Accessor::create(vm, descriptor.get.unwrap_or(None), descriptor.set.unwrap_or(None), None);
            let mut attributes = PropertyAttributes::default();
            attributes.set_enumerable(enumerable);
            attributes.set_configurable(configurable);
            let offset = object.storage_set(
                vm,
                property_key,
                ValueAndAttributes::new(Value::from_accessor(accessor), attributes),
            );
            descriptor.property_offset = offset;
        }
        // b. Else if IsAccessorDescriptor(current) is true and IsDataDescriptor(Desc) is true, then
        else if current.is_accessor_descriptor() && descriptor.is_data_descriptor() {
            // i. If Desc has a [[Configurable]] field, let configurable be Desc.[[Configurable]], else let configurable be current.[[Configurable]].
            let configurable = descriptor.configurable.unwrap_or(current_configurable);

            // ii. If Desc has a [[Enumerable]] field, let enumerable be Desc.[[Enumerable]], else let enumerable be current.[[Enumerable]].
            let enumerable = descriptor.enumerable.unwrap_or(fully_populated(current.enumerable));

            // iii. Replace the property named P of object O with a data property having [[Configurable]] and [[Enumerable]] attributes set to configurable and enumerable, respectively, and each other attribute set to its corresponding value in Desc if present, otherwise to its default value.
            let value = descriptor.value.unwrap_or(Value::UNDEFINED);
            let mut attributes = PropertyAttributes::default();
            attributes.set_writable(descriptor.writable.unwrap_or(false));
            attributes.set_enumerable(enumerable);
            attributes.set_configurable(configurable);
            let offset = object.storage_set(vm, property_key, ValueAndAttributes::new(value, attributes));
            descriptor.property_offset = offset;
        }
        // c. Else,
        else {
            // i. For each field of Desc, set the corresponding attribute of the property named P of object O to the value of the field.
            let value = if descriptor.is_accessor_descriptor()
                || (current.is_accessor_descriptor() && !descriptor.is_data_descriptor())
            {
                let getter = descriptor.get.unwrap_or(current.get.unwrap_or(None));
                let setter = descriptor.set.unwrap_or(current.set.unwrap_or(None));
                Value::from_accessor(Accessor::create(vm, getter, setter, None))
            } else {
                descriptor.value.unwrap_or(current.value.unwrap_or(Value::UNDEFINED))
            };
            let mut attributes = PropertyAttributes::default();
            attributes.set_writable(descriptor.writable.unwrap_or(current.writable.unwrap_or(false)));
            attributes.set_enumerable(descriptor.enumerable.unwrap_or(current.enumerable.unwrap_or(false)));
            attributes.set_configurable(descriptor.configurable.unwrap_or(current.configurable.unwrap_or(false)));
            let offset = object.storage_set(vm, property_key, ValueAndAttributes::new(value, attributes));
            descriptor.property_offset = offset;
        }
    }

    // 7. Return true.
    true
}

/// A realm's intrinsic object, as one of the accessors of its Intrinsics.
pub type IntrinsicDefaultPrototype = fn(&Intrinsics, &Vm) -> Gc<Object>;

// 10.1.13 OrdinaryCreateFromConstructor ( constructor, intrinsicDefaultProto [ , internalSlotsList ] ), https://tc39.es/ecma262/#sec-ordinarycreatefromconstructor
/// The form of OrdinaryCreateFromConstructor that creates an ordinary object.
pub fn ordinary_create_from_constructor(
    vm: &Vm,
    realm: Gc<Realm>,
    constructor: Gc<FunctionObject>,
    intrinsic_default_prototype: IntrinsicDefaultPrototype,
) -> ThrowCompletionOr<Gc<Object>> {
    ordinary_create_from_constructor_of(vm, realm, constructor, intrinsic_default_prototype, |_, prototype| {
        Object::new_with_prototype(
            vm,
            Object::CLASS,
            realm,
            Some(prototype),
            MayInterfereWithIndexedPropertyAccess::No,
        )
    })
}

// 10.1.13 OrdinaryCreateFromConstructor ( constructor, intrinsicDefaultProto [ , internalSlotsList ] ), https://tc39.es/ecma262/#sec-ordinarycreatefromconstructor
/// The form of OrdinaryCreateFromConstructor that creates an object with the internal slots of a T, which `create`
/// builds from the prototype, as Heap::allocate() does.
#[inline]
pub fn ordinary_create_from_constructor_of<T: GcCell + Extends<Object>>(
    vm: &Vm,
    realm: Gc<Realm>,
    constructor: Gc<FunctionObject>,
    intrinsic_default_prototype: IntrinsicDefaultPrototype,
    create: impl FnOnce(&DeferGc<'_>, Gc<Object>) -> T,
) -> ThrowCompletionOr<Gc<T>> {
    let prototype = get_prototype_from_constructor(vm, constructor, intrinsic_default_prototype)?;
    Ok(realm.create_object(vm, |defer_gc| create(defer_gc, prototype)))
}

// 10.1.14 GetPrototypeFromConstructor ( constructor, intrinsicDefaultProto ), https://tc39.es/ecma262/#sec-getprototypefromconstructor
pub fn get_prototype_from_constructor(
    vm: &Vm,
    constructor: Gc<FunctionObject>,
    intrinsic_default_prototype: IntrinsicDefaultPrototype,
) -> ThrowCompletionOr<Gc<Object>> {
    // 1. Assert: intrinsicDefaultProto is this specification's name of an intrinsic object. The corresponding object must be an intrinsic that is intended to be used as the [[Prototype]] value of an object.

    // 2. Let proto be ? Get(constructor, "prototype").
    let mut prototype = constructor.get_with_cache(
        vm,
        &NAMES.prototype,
        vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::GetPrototypeFromConstructorPrototype),
    )?;

    // 3. If Type(proto) is not Object, then
    if !prototype.is_object() {
        // a. Let realm be ? GetFunctionRealm(constructor).
        let realm = get_function_realm(vm, constructor)?;

        // b. Set proto to realm's intrinsic object named intrinsicDefaultProto.
        prototype = Value::from_object(intrinsic_default_prototype(&realm.intrinsics(), vm));
    }

    // 4. Return proto.
    Ok(prototype.as_object())
}

// 9.2.1.1 NewPrivateEnvironment ( outerPrivEnv ), https://tc39.es/ecma262/#sec-newprivateenvironment
pub fn new_private_environment(vm: &Vm, outer: Option<Gc<PrivateEnvironment>>) -> Gc<PrivateEnvironment> {
    // 1. Let names be a new empty List.
    // 2. Return the PrivateEnvironment Record { [[OuterPrivateEnvironment]]: outerPrivEnv, [[Names]]: names }.
    PrivateEnvironment::create(vm, outer)
}

// 9.1.2.2 NewDeclarativeEnvironment ( E ), https://tc39.es/ecma262/#sec-newdeclarativeenvironment
// 4.1.2.1 NewDeclarativeEnvironment ( E ), https://tc39.es/proposal-explicit-resource-management/#sec-declarative-environment-records-initializebinding-n-v
pub fn new_declarative_environment(vm: &Vm, environment: Gc<Environment>) -> Gc<DeclarativeEnvironment> {
    // 1. Let env be a new Declarative Environment Record containing no bindings.
    // 2. Set env.[[OuterEnv]] to E.
    // 3. Set env.[[DisposeCapability]] to NewDisposeCapability().
    // 4. Return env.
    DeclarativeEnvironment::create(vm, Some(environment))
}

// 9.1.2.3 NewObjectEnvironment ( O, W, E ), https://tc39.es/ecma262/#sec-newobjectenvironment
pub fn new_object_environment(
    vm: &Vm,
    object: Gc<Object>,
    is_with_environment: bool,
    environment: Option<Gc<Environment>>,
) -> Gc<ObjectEnvironment> {
    // 1. Let env be a new Object Environment Record.
    // 2. Set env.[[BindingObject]] to O.
    // 3. Set env.[[IsWithEnvironment]] to W.
    // 4. Set env.[[OuterEnv]] to E.
    // 5. Return env.
    ObjectEnvironment::create(
        vm,
        object,
        if is_with_environment {
            IsWithEnvironment::Yes
        } else {
            IsWithEnvironment::No
        },
        environment,
    )
}

/// The environment of a call of `function`, which needs one: a function environment if the function's code reads
/// anything of one through its environment, and otherwise the same without the fields it would never read.
pub fn new_call_environment(
    vm: &Vm,
    function: Gc<EcmascriptFunctionObject>,
    new_target: Option<Gc<Object>>,
) -> Gc<DeclarativeEnvironment> {
    let shared_data = function.shared_data();
    if shared_data.function_environment_has_this_binding() {
        return new_function_environment(vm, function, new_target).upcast();
    }
    DeclarativeEnvironment::create_with_shape(vm, function.environment(), shared_data.function_environment_shape())
}

// 9.1.2.4 NewFunctionEnvironment ( F, newTarget ), https://tc39.es/ecma262/#sec-newfunctionenvironment
// 4.1.2.2 NewFunctionEnvironment ( F, newTarget ), https://tc39.es/proposal-explicit-resource-management/#sec-newfunctionenvironment
pub fn new_function_environment(
    vm: &Vm,
    function: Gc<EcmascriptFunctionObject>,
    new_target: Option<Gc<Object>>,
) -> Gc<FunctionEnvironment> {
    // 1. Let env be a new function Environment Record containing no bindings.
    // OPTIMIZATION: Allocate the statically known bindings of FunctionDeclarationInstantiation here.
    let env = FunctionEnvironment::create(
        vm,
        function.environment(),
        function.shared_data().function_environment_shape(),
    );

    // 2. Set env.[[FunctionObject]] to F.
    env.set_function_object(function.upcast());

    if function.this_mode() == ThisMode::Lexical {
        // 3. If F.[[ThisMode]] is lexical, set env.[[ThisBindingStatus]] to lexical.
        env.set_this_binding_status(ThisBindingStatus::Lexical);
    } else {
        // 4. Else, set env.[[ThisBindingStatus]] to uninitialized.
        env.set_this_binding_status(ThisBindingStatus::Uninitialized);
    }

    // 5. Set env.[[NewTarget]] to newTarget.
    env.set_new_target(new_target.map_or(Value::UNDEFINED, Value::from_object));

    // 6. Set env.[[OuterEnv]] to F.[[Environment]].
    // 7. Set env.[[DisposeCapability]] to NewDisposeCapability().
    // NOTE: Done in step 1 via the FunctionEnvironment constructor.

    // 8. Return env.
    env
}

// 9.1.2.4 NewFunctionEnvironment ( F, newTarget ), https://tc39.es/ecma262/#sec-newfunctionenvironment
// 4.1.2.2 NewFunctionEnvironment ( F, newTarget ), https://tc39.es/proposal-explicit-resource-management/#sec-newfunctionenvironment
pub fn new_function_environment_for_native_javascript_backed_function(
    vm: &Vm,
    function: Gc<NativeJavaScriptBackedFunction>,
    new_target: Option<Gc<Object>>,
) -> Gc<FunctionEnvironment> {
    // 1. Let env be a new function Environment Record containing no bindings.
    // OPTIMIZATION: Allocate the statically known bindings of FunctionDeclarationInstantiation here.
    let env = FunctionEnvironment::create(vm, None, function.shared_data().function_environment_shape());

    // 2. Set env.[[FunctionObject]] to F.
    env.set_function_object(function.upcast());

    if function.this_mode() == ThisMode::Lexical {
        // 3. If F.[[ThisMode]] is lexical, set env.[[ThisBindingStatus]] to lexical.
        env.set_this_binding_status(ThisBindingStatus::Lexical);
    } else {
        // 4. Else, set env.[[ThisBindingStatus]] to uninitialized.
        env.set_this_binding_status(ThisBindingStatus::Uninitialized);
    }

    // 5. Set env.[[NewTarget]] to newTarget.
    env.set_new_target(new_target.map_or(Value::UNDEFINED, Value::from_object));

    // 6. Set env.[[OuterEnv]] to F.[[Environment]].
    // 7. Set env.[[DisposeCapability]] to NewDisposeCapability().
    // NOTE: Done in step 1 via the FunctionEnvironment constructor.

    // 8. Return env.
    env
}

/// OPTIMIZATION: The function of the running execution context, if its frame answers for `this`, `super` and
/// `new.target` in place of the function environment that GetThisEnvironment() would find. That is the case for an
/// ECMAScript function that is no arrow function and whose calls get no environment with a this binding, because
/// nothing reads those through the environment (no arrow function or direct eval in it uses them). The frame then has
/// the this value (empty while a derived constructor has not called super()) and the new target, and the function has
/// its home object.
pub fn function_with_frame_as_this_environment(vm: &Vm) -> Option<Gc<EcmascriptFunctionObject>> {
    let context = vm.running_execution_context_if_any()?;
    let function = as_ecmascript_function_object(context.function.get()?)?;
    let shared_data = function.shared_data();
    (!shared_data.is_arrow_function() && !shared_data.function_environment_has_this_binding()).then_some(function)
}

// 9.4.3 GetThisEnvironment ( ), https://tc39.es/ecma262/#sec-getthisenvironment
pub fn get_this_environment(vm: &Vm) -> Gc<Environment> {
    let context = vm
        .running_execution_context_if_any()
        .expect("GetThisEnvironment runs in an execution context");

    // 1. Let env be the running execution context's LexicalEnvironment.
    let mut env = context.lexical_environment.get();

    // 2. Repeat,
    while let Some(environment) = env {
        // a. Let exists be env.HasThisBinding().
        // b. If exists is true, return env.
        if environment.has_this_binding() {
            return environment;
        }

        // c. Let outer be env.[[OuterEnv]].
        // d. Assert: outer is not null.
        // e. Set env to outer.
        env = environment.outer_environment();
    }
    unreachable!("the outermost environment has a this binding");
}

// 9.14 CanBeHeldWeakly ( v ), https://tc39.es/proposal-symbols-as-weakmap-keys/#sec-canbeheldweakly-abstract-operation
pub fn can_be_held_weakly(value: Value) -> bool {
    // 1. If Type(v) is Object, return true.
    if value.is_object() {
        return true;
    }

    // 2. If Type(v) is Symbol, then
    if value.is_symbol() {
        // a. For each element e of the GlobalSymbolRegistry List (see 19.4.2.2), do
        //     i. If SameValue(e.[[Symbol]], v) is true, return false.
        // b. Return true.
        return !value.as_symbol().is_global();
    }

    // 3. Return false.
    false
}

/// NB: Not an operation of the spec. Script is about to hold `value` weakly, which makes the identity of an object
///     outlive the references to it, so the embedder must keep the object from then on (Object::preserve_identity()).
pub fn preserve_identity_of_value_held_weakly(value: Value) {
    if value.is_object() {
        value.as_object().preserve_identity();
    }
}

// 13.3.7.2 GetSuperConstructor ( ), https://tc39.es/ecma262/#sec-getsuperconstructor
pub fn get_super_constructor(vm: &Vm) -> Option<Gc<Object>> {
    // OPTIMIZATION: The running function is envRec.[[FunctionObject]] if its frame answers for the environment.
    if let Some(active_function) = function_with_frame_as_this_environment(vm) {
        return active_function.internal_get_prototype_of(vm).must();
    }

    // 1. Let envRec be GetThisEnvironment().
    let env = get_this_environment(vm);

    // 2. Assert: envRec is a function Environment Record.
    // 3. Let activeFunction be envRec.[[FunctionObject]].
    // 4. Assert: activeFunction is an ECMAScript function object.
    let active_function = env
        .downcast::<FunctionEnvironment>()
        .expect("GetSuperConstructor runs in a function environment")
        .function_object();

    // 5. Let superConstructor be ! activeFunction.[[GetPrototypeOf]]().
    // 6. Return superConstructor.
    active_function.internal_get_prototype_of(vm).must()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallerMode {
    Strict,
    NonStrict,
}

// 19.2.1.1 PerformEval ( x, strictCaller, direct ), https://tc39.es/ecma262/#sec-performeval
// 3 PerformEval ( x, strictCaller, direct ), https://tc39.es/proposal-dynamic-code-brand-checks/#sec-performeval
pub fn perform_eval(vm: &Vm, x: Value, strict_caller: CallerMode, direct: EvalMode) -> ThrowCompletionOr<Value> {
    // 1. Assert: If direct is false, then strictCaller is also false.
    assert!(direct == EvalMode::Direct || strict_caller == CallerMode::NonStrict);

    let code_string;

    // 2. If x is a String, then
    if x.is_string() {
        // a. Let xStr be x.
        code_string = x.as_string();
    }
    // 3. Else if x is an Object, then
    else if x.is_object() {
        // a. Let code be HostGetCodeForEval(x).
        let code = vm.host_get_code_for_eval()(vm, &x.as_object());

        // b. If code is a String, let xStr be code.
        if let Some(code) = code {
            code_string = code;
        }
        // c. Else, return x.
        else {
            return Ok(x);
        }
    }
    // 4. Else,
    else {
        // a. Return x.
        return Ok(x);
    }

    // 5. Let evalRealm be the current Realm Record.
    let eval_realm = vm.current_realm().expect("eval runs in a realm");

    // 6. NOTE: In the case of a direct eval, evalRealm is the realm of both the caller of eval and of the eval function itself.
    // 7. Perform ? HostEnsureCanCompileStrings(evalRealm, « », xStr, xStr, direct, « », x).
    let code = code_string.utf16_string();
    let compilation_type = if direct == EvalMode::Direct {
        CompilationType::DirectEval
    } else {
        CompilationType::IndirectEval
    };
    vm.host_ensure_can_compile_strings()(
        vm,
        eval_realm,
        &[],
        Utf16View::of_string(&code),
        Utf16View::of_string(&code),
        compilation_type,
        &[],
        x,
    )?;

    // 8. Let inFunction be false.
    let mut in_function = false;

    // 9. Let inMethod be false.
    let mut in_method = false;

    // 10. Let inDerivedConstructor be false.
    let mut in_derived_constructor = false;

    // 11. Let inClassFieldInitializer be false.
    let mut in_class_field_initializer = false;

    // 12. If direct is true, then
    if direct == EvalMode::Direct {
        // a. Let thisEnvRec be GetThisEnvironment().
        let this_environment_record = get_this_environment(vm);

        // b. If thisEnvRec is a function Environment Record, then
        if let Some(this_function_environment_record) = this_environment_record.downcast::<FunctionEnvironment>() {
            // i. Let F be thisEnvRec.[[FunctionObject]].
            let function = as_ecmascript_function_object(this_function_environment_record.function_object())
                .expect("a function environment's function is an ECMAScript function");

            // ii. Set inFunction to true.
            in_function = true;

            // iii. Set inMethod to thisEnvRec.HasSuperBinding().
            in_method = this_function_environment_record.has_super_binding();

            // iv. If F.[[ConstructorKind]] is derived, set inDerivedConstructor to true.
            if function.constructor_kind() == ConstructorKind::Derived {
                in_derived_constructor = true;
            }

            // v. Let classFieldInitializerName be F.[[ClassFieldInitializerName]].
            let class_field_initializer_name = function.class_field_initializer_name();

            // vi. If classFieldInitializerName is not empty, set inClassFieldInitializer to true.
            if !matches!(class_field_initializer_name, ClassFieldInitializerName::Empty) {
                in_class_field_initializer = true;
            }
        }
    }

    // 13. Perform the following substeps in an implementation-defined order, possibly interleaving parsing and error detection:
    //     a. Let script be ParseText(StringToCodePoints(x), Script).
    //     c. If script Contains ScriptBody is false, return undefined.
    //     d. Let body be the ScriptBody of script.
    //     NOTE: We do these next steps by passing initial state to the parser.
    //     e. If inFunction is false, and body Contains NewTarget, throw a SyntaxError exception.
    //     f. If inMethod is false, and body Contains SuperProperty, throw a SyntaxError exception.
    //     g. If inDerivedConstructor is false, and body Contains SuperCall, throw a SyntaxError exception.
    //     h. If inClassFieldInitializer is true, and ContainsArguments of body is true, throw a SyntaxError exception.
    let eval_result = match compile_eval(
        vm,
        code,
        strict_caller,
        in_function,
        in_method,
        in_derived_constructor,
        in_class_field_initializer,
    ) {
        Ok(eval_result) => eval_result,
        Err(error_message) => return vm.throw_completion_with_message(ErrorKind::SyntaxError, error_message),
    };
    let executable = eval_result.executable;
    let strict_eval = eval_result.is_strict_mode;
    let eval_declaration_data = eval_result.declaration_data;

    // 16. Let runningContext be the running execution context.
    // 17. NOTE: If direct is true, runningContext will be the execution context that performed the direct eval. If direct is false, runningContext will be the execution context for the invocation of the eval function.
    let running_context = vm
        .running_execution_context_if_any()
        .expect("eval runs in an execution context");

    let lexical_environment: Gc<Environment>;
    let mut variable_environment: Gc<Environment>;
    let private_environment: Option<Gc<PrivateEnvironment>>;

    // 18. If direct is true, then
    if direct == EvalMode::Direct {
        // a. Let lexEnv be NewDeclarativeEnvironment(runningContext's LexicalEnvironment).
        lexical_environment = new_declarative_environment(
            vm,
            running_context
                .lexical_environment
                .get()
                .expect("the running execution context has a LexicalEnvironment"),
        )
        .upcast();

        // b. Let varEnv be runningContext's VariableEnvironment.
        variable_environment = running_context
            .variable_environment()
            .expect("the running execution context has a VariableEnvironment");

        // c. Let privateEnv be runningContext's PrivateEnvironment.
        private_environment = running_context.private_environment();
    }
    // 19. Else,
    else {
        // a. Let lexEnv be NewDeclarativeEnvironment(evalRealm.[[GlobalEnv]]).
        lexical_environment = new_declarative_environment(vm, eval_realm.global_environment().upcast()).upcast();

        // b. Let varEnv be evalRealm.[[GlobalEnv]].
        variable_environment = eval_realm.global_environment().upcast();

        // c. Let privateEnv be null.
        private_environment = None;
    }

    // 20. If strictEval is true, set varEnv to lexEnv.
    if strict_eval {
        variable_environment = lexical_environment;
    }

    if direct == EvalMode::Direct && !strict_eval {
        // NOTE: Non-strict direct eval() forces us to deoptimize variable accesses.
        //       Mark the variable environment chain as screwed since we will not be able
        //       to rely on cached environment coordinates from this point on.
        variable_environment.set_permanently_screwed_by_eval();
    }

    // 21. If runningContext is not already suspended, suspend runningContext.
    // NOTE: Done by the push on step 29.

    // NOTE: Spec steps are rearranged in order to compute number of registers+constants+locals before construction of the execution context.

    // 30. Let result be Completion(EvalDeclarationInstantiation(body, varEnv, lexEnv, privateEnv, strictEval)).
    eval_declaration_instantiation(
        vm,
        &eval_declaration_data,
        executable,
        variable_environment,
        lexical_environment,
        private_environment,
        strict_eval,
    )?;

    if should_dump_bytecode() {
        executable.dump(None);
    }

    // 22. Let evalContext be a new ECMAScript code execution context.
    let stack = vm.interpreter_stack();
    let stack_mark = stack.top.get();
    let constant_count = executable.constant_count();
    let Some(eval_context_pointer) = stack.allocate(executable.registers_and_locals_count(), constant_count, 0) else {
        return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
    };
    // SAFETY: The context was just allocated, and stays allocated until the pop guard below frees it.
    let eval_context = unsafe { eval_context_pointer.as_ref() };

    // 23. Set evalContext's Function to null.
    // NOTE: This was done in the construction of eval_context.

    // 24. Set evalContext's Realm to evalRealm.
    eval_context.set_realm(Some(eval_realm));

    // 25. Set evalContext's ScriptOrModule to runningContext's ScriptOrModule.
    eval_context.set_script_or_module(running_context.script_or_module());

    // 26. Set evalContext's VariableEnvironment to varEnv.
    eval_context.set_variable_environment(Some(variable_environment));

    // 27. Set evalContext's LexicalEnvironment to lexEnv.
    eval_context.lexical_environment.set(Some(lexical_environment));

    // 28. Set evalContext's PrivateEnvironment to privateEnv.
    eval_context.set_private_environment(private_environment);

    // 29. Push evalContext onto the execution context stack; evalContext is now the running execution context.
    // NB: A push that fails leaves the context allocated, until the frame that called eval frees the interpreter stack
    //     above its own mark.
    vm.push_execution_context_checking_stack_space(eval_context_pointer)?;

    // NOTE: We use a ScopeGuard to automatically pop the execution context when any of the `TRY`s below return a throw completion.
    let _pop_guard = ScopeGuard::new(|| {
        // 33. Suspend evalContext and remove it from the execution context stack.
        // 34. Resume the context that is now on the top of the execution context stack as the running execution context.
        vm.pop_execution_context();
        stack.deallocate(stack_mark);
    });

    let result = vm
        .run_executable(eval_context_pointer, executable, 0)
        .map_err(Throw::new)?;

    // 32. If result.[[Type]] is normal and result.[[Value]] is empty, then
    //     a. Set result to NormalCompletion(undefined).
    // NOTE: Step 33 and 34 is handled by `pop_guard` above.
    // 35. Return ? result.
    // NOTE: Step 35 is also performed with each use of `TRY` above.
    // NB: An empty result is returned as it is rather than replaced with undefined.
    Ok(result)
}

/// What EvalDeclarationInstantiation needs from the body of an eval, which the frontend extracts as it compiles it.
pub struct EvalDeclarationData<'vm> {
    pub var_names: Vec<Utf16FlyString>,

    pub functions_to_initialize: MarkedVec<'vm, Gc<SharedFunctionInstanceData>>,
    pub declared_function_names: HashSet<Utf16FlyString>,

    pub annex_b_candidate_names: Vec<Utf16FlyString>,

    pub lexical_bindings: Vec<LexicalBinding>,

    pub referenced_private_names: Vec<Utf16FlyString>,
}

/// RustIntegration::EvalResult.
struct EvalResult<'vm> {
    executable: Gc<Executable>,
    is_strict_mode: bool,
    declaration_data: EvalDeclarationData<'vm>,
}

/// RustIntegration::compile_eval(): parses and compiles the code of an eval, or returns the message of its first
/// parse error.
#[allow(
    clippy::fn_params_excessive_bools,
    reason = "the flags are the ones PerformEval works out"
)]
fn compile_eval(
    vm: &Vm,
    code: Utf16String,
    strict_caller: CallerMode,
    in_function: bool,
    in_method: bool,
    in_derived_constructor: bool,
    in_class_field_initializer: bool,
) -> Result<EvalResult<'_>, String> {
    let context = EvalContext {
        starts_in_strict_mode: strict_caller == CallerMode::Strict,
        in_eval_function_context: in_function,
        allow_super_property_lookup: in_method,
        allow_super_constructor_call: in_derived_constructor,
        in_class_field_initializer,
    };
    let CompiledEval {
        executable,
        declarations,
        is_strict,
        private_names,
        source_url,
    } = crate::compile::compile_eval(&code, context).map_err(|errors| {
        errors
            .first()
            .map(|error| format!("{} (line: {}, column: {})", error.message, error.line, error.column))
            .unwrap_or_default()
    })?;

    let source_code = SourceCode::create_for_dynamic_code(source_url, &code);
    source_code.set_has_muted_errors(vm.is_running_code_with_muted_errors());
    let executable = Executable::create_with_source_code(vm, executable, Some(&source_code));
    executable.set_name(Utf16FlyString::from_utf8("eval"));

    let functions_to_initialize = MarkedVec::with_capacity(vm, declarations.functions_to_initialize.len());
    let mut declared_function_names = HashSet::new();
    for function in declarations.functions_to_initialize {
        let shared_data =
            SharedFunctionInstanceData::create_from_owned_description(vm, function, is_strict, Some(&source_code));
        declared_function_names.insert(shared_data.name());
        functions_to_initialize.push(shared_data);
    }

    let declaration_data = EvalDeclarationData {
        var_names: declarations.var_names,
        functions_to_initialize,
        declared_function_names,
        annex_b_candidate_names: declarations.annex_b_candidate_names,
        lexical_bindings: declarations.lexical_bindings,
        referenced_private_names: private_names,
    };

    Ok(EvalResult {
        executable,
        // If the caller is strict, the eval is always strict regardless of what Rust reported.
        is_strict_mode: is_strict || strict_caller == CallerMode::Strict,
        declaration_data,
    })
}

// 19.2.1.4 EvalDeclarationInstantiation ( body, variableEnv, lexicalEnv, privateEnv, strict ), https://tc39.es/ecma262/#sec-evaldeclarationinstantiation
pub fn eval_declaration_instantiation(
    vm: &Vm,
    data: &EvalDeclarationData<'_>,
    executable: Gc<Executable>,
    variable_environment: Gc<Environment>,
    lexical_environment: Gc<Environment>,
    private_environment: Option<Gc<PrivateEnvironment>>,
    strict: bool,
) -> ThrowCompletionOr<()> {
    let realm = vm.current_realm().expect("eval runs in a realm");
    let global_var_environment = variable_environment.downcast::<GlobalEnvironment>();

    // 1. Let variableNames be the VarDeclaredNames of body.
    // 2. Let variableDecls be the VarScopedDeclarations of body.
    // 3. If strict is false, then
    if !strict {
        // a. If variableEnv is a Global Environment Record, then
        if let Some(global_var_environment) = global_var_environment {
            // i. For each element name of variableNames, do
            for name in &data.var_names {
                // 1. If HasLexicalDeclaration(variableEnv, name) is true, throw a SyntaxError exception.
                if global_var_environment.has_lexical_declaration(name) {
                    return vm.throw_completion(
                        ErrorKind::SyntaxError,
                        ErrorType::TopLevelVariableAlreadyDeclared,
                        &[name],
                    );
                }

                // 2. NOTE: `eval` will not create a global var declaration that would be shadowed by a global lexical declaration.
            }
        }

        // b. Let thisEnv be lexicalEnv.
        let mut this_environment = lexical_environment;
        // c. Assert: The following loop will terminate.

        // d. Repeat, while thisEnv and variableEnv are not the same Environment Record,
        while this_environment != variable_environment {
            // i. If thisEnv is not an Object Environment Record, then
            if !this_environment.is_object_environment() {
                // 1. NOTE: The environment of with statements cannot contain any lexical declaration so it doesn't need to be checked for var/let hoisting conflicts.
                // 2. For each element name of variableNames, do
                for name in &data.var_names {
                    // a. If ! thisEnv.HasBinding(name) is true, then
                    if this_environment.has_binding(vm, name, None).must() {
                        // i. If the host is a web browser or otherwise supports VariableStatements in Catch Blocks, then
                        //     1. If thisEnv is not the Environment Record for a Catch clause, throw a SyntaxError exception.
                        // ii. Else,
                        //     1. Throw a SyntaxError exception.
                        // AD-HOC: We are a web browser, so we only implement the web browser branch.
                        if !this_environment.is_catch_environment() {
                            return vm.throw_completion(
                                ErrorKind::SyntaxError,
                                ErrorType::EvalVarHoistingConflict,
                                &[name],
                            );
                        }
                    }
                    // b. NOTE: A direct eval will not hoist var declaration over a like-named lexical declaration.
                }
            }

            // ii. Set thisEnv to thisEnv.[[OuterEnv]].
            this_environment = this_environment
                .outer_environment()
                .expect("the variable environment encloses the lexical environment");
        }
    }

    // 4. Let privateIdentifiers be a new empty List.
    // 5. Let pointer be privateEnv.
    // 6. Repeat, while pointer is not null,
    //     a. For each Private Name binding of pointer.[[Names]], do
    //         i. If privateIdentifiers does not contain binding.[[Description]], append binding.[[Description]] to privateIdentifiers.
    //     b. Set pointer to pointer.[[OuterPrivateEnvironment]].
    // 7. If AllPrivateIdentifiersValid of body with argument privateIdentifiers is false, throw a SyntaxError exception.
    for name in &data.referenced_private_names {
        if !private_environment.is_some_and(|private_environment| private_environment.contains_private_identifier(name))
        {
            return vm.throw_completion(ErrorKind::SyntaxError, ErrorType::PrivateFieldNotDeclared, &[name]);
        }
    }

    // 8. Let funcsToInitialize be a new empty List.
    // 9. Let declaredFuncNames be a new empty List.
    // 10. For each element variableDecl of variableDecls, in reverse List order, do
    //     a. If variableDecl is not either a VariableDeclaration, a ForBinding, or a BindingIdentifier, then
    //         i. Assert: variableDecl is either a FunctionDeclaration, a GeneratorDeclaration, an AsyncFunctionDeclaration, or an AsyncGeneratorDeclaration.
    //         ii. NOTE: If there are multiple function declarations for the same name, the last declaration is used.
    //         iii. Let funcName be the sole element of the BoundNames of variableDecl.
    //         iv. If declaredFuncNames does not contain funcName, then
    // NB: funcsToInitialize and declaredFuncNames are worked out when the eval is compiled.
    for function in data.functions_to_initialize.values().iter() {
        // 1. If variableEnv is a Global Environment Record, then
        if let Some(global_var_environment) = global_var_environment {
            // a. Let funcDefinable be ? CanDeclareGlobalFunction(variableEnv, funcName).
            let name = function.name();
            let function_definable = global_var_environment.can_declare_global_function(vm, &name)?;

            // b. If funcDefinable is false, throw a TypeError exception.
            if !function_definable {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::CannotDeclareGlobalFunction, &[&name]);
            }
        }
        // 2. Append funcName to declaredFuncNames.
        // 3. Insert variableDecl as the first element of funcsToInitialize.
    }

    // 11. Let declaredVariableNames be a new empty List.
    let mut declared_var_names = IndexSet::new();

    // 12. For each element variableDecl of variableDecls, do
    //     a. If variableDecl is either a VariableDeclaration, a ForBinding, or a BindingIdentifier, then
    //         i. For each String name of the BoundNames of variableDecl, do
    for name in &data.var_names {
        // 1. If declaredFuncNames does not contain name, then
        if !data.declared_function_names.contains(name) {
            // a. If variableEnv is a Global Environment Record, then
            if let Some(global_var_environment) = global_var_environment {
                // i. Let variableDefinable be ? CanDeclareGlobalVar(variableEnv, name).
                let variable_definable = global_var_environment.can_declare_global_var(vm, name)?;

                // ii. If variableDefinable is false, throw a TypeError exception.
                if !variable_definable {
                    return vm.throw_completion(ErrorKind::TypeError, ErrorType::CannotDeclareGlobalVariable, &[name]);
                }
            }

            // b. If declaredVariableNames does not contain name, then
            //     i. Append name to declaredVariableNames.
            declared_var_names.insert(name.clone());
        }
    }

    // 13. If strict is false and the host is a web browser or otherwise supports Block-Level Function Declarations Web Legacy Compatibility Semantics, then
    if !strict {
        // a. Let declaredFuncOrVariableNames be the list-concatenation of declaredFuncNames and declaredVariableNames.
        // NB: The names that step 13.b.ii.7.a.iii appends to it go into hoisted_functions.
        let mut hoisted_functions = HashSet::new();

        // b. For each FunctionDeclaration funcDecl that is directly contained in the StatementList of any Block, CaseClause, or DefaultClause x such that body Contains x is true, do
        for (candidate, function_name) in data.annex_b_candidate_names.iter().enumerate() {
            // i. Let funcName be the StringValue of the BindingIdentifier of funcDecl.

            // ii. If replacing the FunctionDeclaration funcDecl with a VariableStatement that has funcName as a BindingIdentifier would not produce any Early Errors for body, then
            // NB: The parser only lists the functions that this holds for.

            // 1. Let bindingExists be false.
            // 2. Set thisEnv to lexicalEnv.
            let mut this_environment = lexical_environment;

            // 3. Assert: The following loop will terminate.

            // 4. Repeat, while thisEnv is not variableEnv,
            let mut binding_exists = false;
            while this_environment != variable_environment {
                // a. If thisEnv is not an Object Environment Record, then
                //     i. If ! thisEnv.HasBinding(funcName) is true, then
                //         1. If the host is a web browser or otherwise supports VariableStatements in Catch Blocks, then
                //             a. If thisEnv is not the Environment Record for a Catch clause, set bindingExists to true.
                //         2. Else,
                //             a. Set bindingExists to true.
                // AD-HOC: We are a web browser, so we only implement the web browser branch.
                if !this_environment.is_object_environment()
                    && this_environment.has_binding(vm, function_name, None).must()
                    && !this_environment.is_catch_environment()
                {
                    binding_exists = true;
                    break;
                }

                // b. Set thisEnv to thisEnv.[[OuterEnv]].
                this_environment = this_environment
                    .outer_environment()
                    .expect("the variable environment encloses the lexical environment");
            }

            if binding_exists {
                continue;
            }

            // 5. If bindingExists is false and variableEnv is a Global Environment Record, then
            if let Some(global_var_environment) = global_var_environment {
                // a. If HasLexicalDeclaration(variableEnv, funcName) is false, then
                if !global_var_environment.has_lexical_declaration(function_name) {
                    // i. Let funcDefinable be ? CanDeclareGlobalVar(variableEnv, funcName).
                    if !global_var_environment.can_declare_global_var(vm, function_name)? {
                        continue;
                    }
                }
                // b. Else,
                else {
                    // i. Let funcDefinable be false.
                    continue;
                }
            }
            // 6. Else,
            //     a. Let funcDefinable be true.

            // 7. If bindingExists is false and funcDefinable is true, then
            // a. If declaredFuncOrVariableNames does not contain funcName, then
            if !data.declared_function_names.contains(function_name)
                && !declared_var_names.contains(function_name)
                && !hoisted_functions.contains(function_name)
            {
                // i. If variableEnv is a Global Environment Record, then
                if let Some(global_var_environment) = global_var_environment {
                    // 1. Perform ? CreateGlobalVarBinding(variableEnv, funcName, true).
                    global_var_environment.create_global_var_binding(vm, function_name, true)?;
                }
                // ii. Else,
                else {
                    // 1. Set bindingExists to ! variableEnv.HasBinding(funcName).
                    // 2. If bindingExists is false, then
                    if !variable_environment.has_binding(vm, function_name, None).must() {
                        // a. Perform ! variableEnv.CreateMutableBinding(funcName, true).
                        variable_environment
                            .create_mutable_binding(vm, function_name, true)
                            .must();
                        // b. Perform ! variableEnv.InitializeBinding(funcName, undefined).
                        variable_environment
                            .initialize_binding(vm, function_name, Value::UNDEFINED, InitializeBindingHint::Normal)
                            .must();
                    }
                }

                // iii. Append funcName to declaredFuncOrVariableNames.
                hoisted_functions.insert(function_name.clone());
            }

            executable.enable_block_function(candidate);

            // b. When the FunctionDeclaration funcDecl is evaluated, perform the following steps in place of the FunctionDeclaration Evaluation algorithm provided in 15.2.6:
            //     i. Let globalEnv be the running execution context's VariableEnvironment.
            //     ii. Let blockEnv be the running execution context's LexicalEnvironment.
            //     iii. Let funcObj be ! blockEnv.GetBindingValue(funcName, false).
            //     iv. Perform ? globalEnv.SetMutableBinding(funcName, funcObj, false).
            //     v. Return unused.
            // NB: The bytecode of the function does this with SetVariableBindingOfBlockFunction.
        }
    }

    // 14. NOTE: No abnormal terminations occur after this algorithm step unless variableEnv is a Global Environment Record and the global object is a Proxy exotic object.

    // 15. Let lexicalDecls be the LexicallyScopedDeclarations of body.
    // 16. For each element lexicalDecl of lexicalDecls, do
    //     a. NOTE: Lexically declared names are only instantiated here but not initialized.
    //     b. For each element name of the BoundNames of lexicalDecl, do
    for binding in &data.lexical_bindings {
        // i. If IsConstantDeclaration of lexicalDecl is true, then
        if binding.is_constant {
            // 1. Perform ! lexicalEnv.CreateImmutableBinding(name, true).
            lexical_environment.create_immutable_binding(vm, &binding.name, true)?;
        }
        // ii. Else,
        else {
            // 1. Perform ! lexicalEnv.CreateMutableBinding(name, false).
            lexical_environment.create_mutable_binding(vm, &binding.name, false)?;
        }
    }

    // 17. For each Parse Node funcDecl of funcsToInitialize, do
    for &shared_data in data.functions_to_initialize.values().iter() {
        // a. Let funcName be the sole element of the BoundNames of funcDecl.
        let name = shared_data.name();
        // b. Let funcObj be InstantiateFunctionDeclaration of funcDecl with arguments lexicalEnv and privateEnv.
        let function = EcmascriptFunctionObject::create_from_function_data(
            vm,
            realm,
            shared_data,
            Some(lexical_environment),
            private_environment,
        );

        // c. If variableEnv is a Global Environment Record, then
        if let Some(global_var_environment) = global_var_environment {
            // i. Perform ? CreateGlobalFunctionBinding(variableEnv, funcName, funcObj, true).
            global_var_environment.create_global_function_binding(vm, &name, Value::from_object(function), true)?;
        }
        // d. Else,
        else {
            // i. Let bindingExists be ! variableEnv.HasBinding(funcName).
            let binding_exists = variable_environment.has_binding(vm, &name, None).must();

            // ii. If bindingExists is false, then
            if !binding_exists {
                // 1. NOTE: The following invocation cannot return an abrupt completion because of the validation preceding step 14.
                // 2. Perform ! variableEnv.CreateMutableBinding(funcName, true).
                variable_environment.create_mutable_binding(vm, &name, true).must();

                // 3. Perform ! variableEnv.InitializeBinding(funcName, funcObj).
                variable_environment
                    .initialize_binding(vm, &name, Value::from_object(function), InitializeBindingHint::Normal)
                    .must();
            }
            // iii. Else,
            else {
                // 1. Perform ! variableEnv.SetMutableBinding(funcName, funcObj, false).
                variable_environment
                    .set_mutable_binding(vm, &name, Value::from_object(function), false)
                    .must();
            }
        }
    }

    // 18. For each String variableName of declaredVariableNames, do
    for var_name in &declared_var_names {
        // a. If variableEnv is a Global Environment Record, then
        if let Some(global_var_environment) = global_var_environment {
            // i. Perform ? CreateGlobalVarBinding(variableEnv, variableName, true).
            global_var_environment.create_global_var_binding(vm, var_name, true)?;
        }
        // b. Else,
        else {
            // i. Let bindingExists be ! variableEnv.HasBinding(variableName).
            let binding_exists = variable_environment.has_binding(vm, var_name, None).must();

            // ii. If bindingExists is false, then
            if !binding_exists {
                // 1. NOTE: The following invocation cannot return an abrupt completion because of the validation preceding step 14.
                // 2. Perform ! variableEnv.CreateMutableBinding(variableName, true).
                variable_environment.create_mutable_binding(vm, var_name, true).must();

                // 3. Perform ! variableEnv.InitializeBinding(variableName, undefined).
                variable_environment
                    .initialize_binding(vm, var_name, Value::UNDEFINED, InitializeBindingHint::Normal)
                    .must();
            }
        }
    }

    // 19. Return unused.
    Ok(())
}

// 10.4.4.6 CreateUnmappedArgumentsObject ( argumentsList ), https://tc39.es/ecma262/#sec-createunmappedargumentsobject
pub fn create_unmapped_arguments_object(vm: &Vm, arguments: &[Cell<Value>]) -> Gc<Object> {
    let realm = vm.current_realm().expect("there is a current realm");

    // 1. Let len be the number of elements in argumentsList.
    let length = arguments.len();

    // 2. Let obj be OrdinaryObjectCreate(%Object.prototype%, « [[ParameterMap]] »).
    // 3. Set obj.[[ParameterMap]] to undefined.
    let object = Object::create_with_premade_shape_for_indexed_elements(vm, realm.unmapped_arguments_object_shape());

    // 4. Perform ! DefinePropertyOrThrow(obj, "length", PropertyDescriptor { [[Value]]: 𝔽(len), [[Writable]]: true, [[Enumerable]]: false, [[Configurable]]: true }).
    object.initialize_direct(
        realm.unmapped_arguments_object_length_offset(),
        Value::from_f64(length as f64),
    );

    // 5. Let index be 0.
    // 6. Repeat, while index < len,
    //    a. Let val be argumentsList[index].
    //    b. Perform ! CreateDataPropertyOrThrow(obj, ! ToString(𝔽(index)), val).
    //    c. Set index to index + 1.
    set_arguments_as_indexed_elements(&object, arguments);

    // 7. Perform ! DefinePropertyOrThrow(obj, @@iterator, PropertyDescriptor { [[Value]]: %Array.prototype.values%, [[Writable]]: true, [[Enumerable]]: false, [[Configurable]]: true }).
    let array_prototype_values = realm.array_prototype_values_function();
    object.initialize_direct(
        realm.unmapped_arguments_object_well_known_symbol_iterator_offset(),
        Value::from_object(array_prototype_values),
    );

    // 8. Perform ! DefinePropertyOrThrow(obj, "callee", PropertyDescriptor { [[Get]]: %ThrowTypeError%, [[Set]]: %ThrowTypeError%, [[Enumerable]]: false, [[Configurable]]: false }).
    object.initialize_direct(
        realm.unmapped_arguments_object_callee_offset(),
        Value::from_accessor(realm.throw_type_error_accessor()),
    );

    // 9. Return obj.
    object
}

/// OPTIMIZATION: The arguments become default data properties of an object without indexed properties, which is
///               packed indexed storage made in one step.
fn set_arguments_as_indexed_elements(object: &Object, arguments: &[Cell<Value>]) {
    let length = u32::try_from(arguments.len()).expect("the argument count fits in u32");
    if length == 0 {
        return;
    }
    object.set_indexed_property_elements_to_undefined(length);
    for (index, argument) in arguments.iter().enumerate() {
        object.set_packed_indexed_element(index as u32, argument.get());
    }
}

// 10.4.4.7 CreateMappedArgumentsObject ( func, formals, argList, envRecord ), https://tc39.es/ecma262/#sec-createmappedargumentsobject
pub fn create_mapped_arguments_object(
    vm: &Vm,
    function: Gc<FunctionObject>,
    shared_data: Gc<SharedFunctionInstanceData>,
    arguments: &[Cell<Value>],
    environment: Gc<Environment>,
) -> Gc<Object> {
    let realm = vm.current_realm().expect("there is a current realm");

    // 1. Assert: formals does not contain a rest parameter, any binding patterns, or any initializers. It may contain duplicate identifiers.

    // 2. Let length be the number of elements in argList.
    let length = i32::try_from(arguments.len()).expect("the argument count fits in i32");

    // 3. Let obj be MakeBasicObject(« [[Prototype]], [[Extensible]], [[ParameterMap]] »).
    // 4. Set obj.[[GetOwnProperty]] as specified in 10.4.4.1.
    // 5. Set obj.[[DefineOwnProperty]] as specified in 10.4.4.2.
    // 6. Set obj.[[Get]] as specified in 10.4.4.3.
    // 7. Set obj.[[Set]] as specified in 10.4.4.4.
    // 8. Set obj.[[Delete]] as specified in 10.4.4.5.
    // 9. Set obj.[[Prototype]] to %Object.prototype%.
    let object = ArgumentsObject::create(vm, realm, environment, shared_data.mapped_argument_names().is_empty());

    // 10. Let map be OrdinaryObjectCreate(null).
    // 11. Set obj.[[ParameterMap]] to map.
    // 12. Let paramNames be the BoundNames of formals.
    // 13. Let paramCount be the number of elements in paramNames.
    // OPTIMIZATION: ArgumentsObject implements the parameter map internally. The function supplies the cached mapping.

    // 14. Let index be 0.
    // 15. Repeat, while index < length,
    //     a. Let value be argList[index].
    //     b. Perform ! CreateDataPropertyOrThrow(obj, ! ToString(𝔽(index)), value).
    //     c. Set index to index + 1.
    set_arguments_as_indexed_elements(&object, arguments);

    // 16. Perform ! DefinePropertyOrThrow(obj, "length", PropertyDescriptor { [[Value]]: 𝔽(length), [[Writable]]: true, [[Enumerable]]: false, [[Configurable]]: true }).
    object.initialize_direct(realm.mapped_arguments_object_length_offset(), Value::from_i32(length));

    // OPTIMIZATION: We take a different route here than what the spec suggests.
    //               The spec would have us allocate a new object for the parameter map,
    //               and then populate it with getters and setters for each mapped parameter.
    //               That would be 1 GC allocation for the parameter map and 2 more for each
    //               parameter's getter/setter pair.
    //               Instead, we allocate the ArgumentsObject and let it implement the parameter map
    //               and getter/setter behavior itself without extra GC allocations.

    // 17. Let mappedNames be a new empty List.
    // 18. Set index to paramCount - 1.
    // 19. Repeat, while index ≥ 0,
    //     a. Let name be paramNames[index].
    //     b. If mappedNames does not contain name, then
    //         i. Append name to mappedNames.
    //         ii. If index < length, then
    //             1. Let getter be MakeArgGetter(name, envRecord).
    //             2. Let setter be MakeArgSetter(name, envRecord).
    //             3. Perform ! map.[[DefineOwnProperty]](! ToString(𝔽(index)), PropertyDescriptor { [[Setter]]: setter, [[Getter]]: getter, [[Enumerable]]: false, [[Configurable]]: true }).
    //     c. Set index to index - 1.
    // OPTIMIZATION: Share the precomputed names and limit mapping to indices below the argument count. The arguments
    //               object's internal methods implement the binding access without creating getters and setters.
    let mapped_count = shared_data.mapped_argument_names().len().min(arguments.len());
    object.set_parameter_map(shared_data, mapped_count);

    // 20. Perform ! DefinePropertyOrThrow(obj, %Symbol.iterator%, PropertyDescriptor { [[Value]]: %Array.prototype.values%, [[Writable]]: true, [[Enumerable]]: false, [[Configurable]]: true }).
    let array_prototype_values = realm.array_prototype_values_function();
    object.initialize_direct(
        realm.mapped_arguments_object_well_known_symbol_iterator_offset(),
        Value::from_object(array_prototype_values),
    );

    // 21. Perform ! DefinePropertyOrThrow(obj, "callee", PropertyDescriptor { [[Value]]: func, [[Writable]]: true, [[Enumerable]]: false, [[Configurable]]: true }).
    object.initialize_direct(
        realm.mapped_arguments_object_callee_offset(),
        Value::from_object(function),
    );

    // 22. Return obj.
    object.upcast()
}

/// Check each part as it becomes available when producing the replacement can run user code.
pub fn append_replacement_part(vm: &Vm, result: &mut Utf16StringBuilder, part: Utf16View<'_>) -> ThrowCompletionOr<()> {
    checked_js_string_length_sum(
        vm,
        result.len(),
        part.length_in_code_units(),
        ErrorType::StringSizeMustNotOverflow,
    )?;
    result.append(part);
    Ok(())
}

/// The captures GetSubstitution reads, as values or where they are in the string.
trait SubstitutionCaptures {
    fn count(&self) -> usize;

    /// The capture at `index`, or None for undefined.
    fn capture(&self, vm: &Vm, index: usize) -> ThrowCompletionOr<Option<SubstitutionPart<'_>>>;
}

/// A piece of a substitution, borrowed from the input or template, or made by ToString.
enum SubstitutionPart<'a> {
    View(Utf16View<'a>),
    String(Utf16String),
}

impl SubstitutionPart<'_> {
    fn view(&self) -> Utf16View<'_> {
        match self {
            SubstitutionPart::View(view) => *view,
            SubstitutionPart::String(string) => Utf16View::of_string(string),
        }
    }
}

/// Captures that are values, as GetSubstitution takes them.
struct CaptureValues<'a>(&'a [Value]);

impl SubstitutionCaptures for CaptureValues<'_> {
    fn count(&self) -> usize {
        self.0.len()
    }

    fn capture(&self, vm: &Vm, index: usize) -> ThrowCompletionOr<Option<SubstitutionPart<'_>>> {
        let capture = self.0[index];
        if capture.is_undefined() {
            return Ok(None);
        }
        Ok(Some(SubstitutionPart::String(capture.to_utf16_string(vm)?)))
    }
}

/// The captures of a match that ran natively, as the start and end of each in the string, or -1 for undefined.
struct CapturePositions<'a> {
    string: Utf16View<'a>,
    slots: &'a [i32],
}

impl SubstitutionCaptures for CapturePositions<'_> {
    fn count(&self) -> usize {
        self.slots.len() / 2
    }

    fn capture(&self, _: &Vm, index: usize) -> ThrowCompletionOr<Option<SubstitutionPart<'_>>> {
        let (start, end) = (self.slots[index * 2], self.slots[index * 2 + 1]);
        if start < 0 || end < 0 {
            return Ok(None);
        }
        Ok(Some(SubstitutionPart::View(
            self.string.substring_view(start as usize, (end - start) as usize),
        )))
    }
}

/// A match and its unnamed captures, all referring to the original input.
#[derive(Clone)]
pub struct TemplateMatch<'a> {
    pub start: usize,
    pub end: usize,
    pub capture_slots: &'a [i32],
}

/// Apply a replacement string to non-observable matches. Only measure the exact result if it could exceed the string
/// length limit. Reading these matches twice is safe because all captures are slices of the input and there are no
/// named capture getters or replacer callbacks.
pub fn replace_with_template<'a>(
    vm: &Vm,
    string: Utf16View<'_>,
    template: Utf16View<'_>,
    matches: impl ExactSizeIterator<Item = TemplateMatch<'a>> + Clone,
) -> ThrowCompletionOr<Utf16String> {
    // NB: Each template code unit contributes at most one copy of the input or a single literal unit.
    let input_length = string.length_in_code_units();
    let maximum_length = matches
        .len()
        .saturating_mul(template.length_in_code_units())
        .saturating_mul(input_length.max(1))
        .saturating_add(input_length);
    let capacity = if maximum_length > max_js_string_length() {
        let mut length = 0;
        for_each_replacement_part(vm, string, template, matches.clone(), |part| {
            length = checked_js_string_length_sum(
                vm,
                length,
                part.length_in_code_units(),
                ErrorType::StringSizeMustNotOverflow,
            )?;
            Ok(())
        })?;
        length
    } else {
        // NB: Most results are about as long as the input. The string made in the end has no spare capacity.
        input_length
    };

    let mut result = Utf16StringBuilder::with_capacity(capacity);
    for_each_replacement_part(vm, string, template, matches, |part| {
        result.append(part);
        Ok(())
    })?;
    Ok(result.to_utf16_string())
}

fn for_each_replacement_part<'a>(
    vm: &Vm,
    string: Utf16View<'_>,
    template: Utf16View<'_>,
    matches: impl Iterator<Item = TemplateMatch<'a>>,
    mut append: impl FnMut(Utf16View<'_>) -> ThrowCompletionOr<()>,
) -> ThrowCompletionOr<()> {
    let mut next_source_position = 0;
    for matched in matches {
        if matched.start < next_source_position {
            continue;
        }
        append(string.substring_view(next_source_position, matched.start - next_source_position))?;
        get_substitution(
            vm,
            string.substring_view(matched.start, matched.end - matched.start),
            string,
            matched.start,
            &CapturePositions {
                string,
                slots: matched.capture_slots,
            },
            Value::UNDEFINED,
            template,
            |part| append(part.view()),
        )?;
        next_source_position = matched.end;
    }
    append(string.substring_view(
        next_source_position,
        string.length_in_code_units() - next_source_position,
    ))
}

// 22.1.3.19.1 GetSubstitution, steps 5.g.iii.3-6, https://tc39.es/ecma262/#sec-getsubstitution
fn get_named_capture(vm: &Vm, named_captures: Value, group_name: Utf16View<'_>) -> ThrowCompletionOr<Utf16String> {
    // 3. Assert: namedCaptures is an Object.
    assert!(named_captures.is_object());

    // 4. Let capture be ? Get(namedCaptures, groupName).
    let capture = named_captures
        .as_object()
        .get(vm, &PropertyKey::from(&group_name.to_utf16_string()))?;

    // 5. If capture is undefined, then
    if capture.is_undefined() {
        // a. Let refReplacement be the empty String.
        Ok(Utf16String::default())
    }
    // 6. Else,
    else {
        // a. Let refReplacement be ? ToString(capture).
        capture.to_utf16_string(vm)
    }
}

/// Append the intervening text and the substitution to the result of @@replace.
/// Even if the match is ignored or the result is too long, evaluate all named capture getters and conversions.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_substitution_with_captures(
    vm: &Vm,
    matched: Utf16View<'_>,
    string: Utf16View<'_>,
    position: usize,
    captures: &[Value],
    named_captures: Value,
    template: Utf16View<'_>,
    result: &mut Utf16StringBuilder,
    prefix: Option<Utf16View<'_>>,
) -> ThrowCompletionOr<()> {
    let captures = CaptureValues(captures);
    let keep_replacement = prefix.is_some();
    let prefix = prefix.unwrap_or(Utf16View::EMPTY);
    let mut length = result.len() + prefix.length_in_code_units();
    let mut deferred = Vec::new();
    let mut pending = Utf16StringBuilder::new();
    get_substitution(
        vm,
        matched,
        string,
        position,
        &captures,
        named_captures,
        template,
        |part| {
            if !keep_replacement || length > max_js_string_length() {
                return Ok(());
            }
            let view = part.view();
            length += view.length_in_code_units();
            if length > max_js_string_length() {
                deferred.clear();
                pending = Utf16StringBuilder::new();
                return Ok(());
            }

            // Defer the prefix and large expansions until the getters succeed and the result fits.
            // Collect the short runs between them in one buffer, with at most one entry in the
            // list for every 1024 code units of output.
            if view.length_in_code_units() >= 1024 {
                deferred.push((pending.len(), part));
            } else if prefix.is_empty() && deferred.is_empty() {
                result.append(view);
            } else {
                pending.append(view);
            }
            Ok(())
        },
    )?;
    if length > max_js_string_length() {
        return vm.throw_completion(ErrorKind::RangeError, ErrorType::StringSizeMustNotOverflow, &[]);
    }
    result.append(prefix);
    let pending = pending.as_view();
    let mut start = 0;
    for (end, part) in deferred {
        result.append(pending.substring_view(start, end - start));
        result.append(part.view());
        start = end;
    }
    result.append(pending.substring_view(start, pending.length_in_code_units() - start));
    Ok(())
}

// 22.1.3.19.1 GetSubstitution ( matched, str, position, captures, namedCaptures, replacementTemplate ), https://tc39.es/ecma262/#sec-getsubstitution
// NB: Pass each part of the result to the caller as it is produced.
#[allow(clippy::too_many_arguments)]
fn get_substitution<'a>(
    vm: &Vm,
    matched: Utf16View<'a>,
    str: Utf16View<'a>,
    position: usize,
    captures: &'a impl SubstitutionCaptures,
    named_captures: Value,
    replacement_template: Utf16View<'a>,
    mut append: impl FnMut(SubstitutionPart<'a>) -> ThrowCompletionOr<()>,
) -> ThrowCompletionOr<()> {
    // 1. Let stringLength be the length of str.
    let string_length = str.length_in_code_units();

    // 2. Assert: position ≤ stringLength.
    assert!(position <= string_length);

    // 3. Let result be the empty String.
    // NB: The caller accumulates the result.

    // 4. Let templateRemainder be replacementTemplate.
    let mut template_remainder = replacement_template;

    // OPTIMIZATION: A "$<" is literal text without named captures, and once no ">" is left. So from then on, step 5.g.i
    //               doesn't search the rest of the template for one.
    let mut should_search_for_greater_than = !named_captures.is_undefined();

    // 5. Repeat, while templateRemainder is not the empty String,
    while !template_remainder.is_empty() {
        // a. NOTE: The following steps isolate ref (a prefix of templateRemainder), determine refReplacement (its replacement), and then append that replacement to result.

        let ref_length;

        // b. If templateRemainder starts with "$$", then
        let ref_replacement = if template_remainder.starts_with(Utf16View::Ascii(b"$$")) {
            // i. Let ref be "$$".
            ref_length = 2;

            // ii. Let refReplacement be "$".
            SubstitutionPart::View(Utf16View::Ascii(b"$"))
        }
        // c. Else if templateRemainder starts with "$`", then
        else if template_remainder.starts_with(Utf16View::Ascii(b"$`")) {
            // i. Let ref be "$`".
            ref_length = 2;

            // ii. Let refReplacement be the substring of str from 0 to position.
            SubstitutionPart::View(str.substring_view(0, position))
        }
        // d. Else if templateRemainder starts with "$&", then
        else if template_remainder.starts_with(Utf16View::Ascii(b"$&")) {
            // i. Let ref be "$&".
            ref_length = 2;

            // ii. Let refReplacement be matched.
            SubstitutionPart::View(matched)
        }
        // e. Else if templateRemainder starts with "$'" (0x0024 (DOLLAR SIGN) followed by 0x0027 (APOSTROPHE)), then
        else if template_remainder.starts_with(Utf16View::Ascii(b"$'")) {
            // i. Let ref be "$'".
            ref_length = 2;

            // ii. Let matchLength be the length of matched.
            let match_length = matched.length_in_code_units();

            // iii. Let tailPos be position + matchLength.
            let tail_pos = position + match_length;

            // iv. Let refReplacement be the substring of str from min(tailPos, stringLength).
            // v. NOTE: tailPos can exceed stringLength only if this abstract operation was invoked by a call to the intrinsic @@replace method of %RegExp.prototype% on an object whose "exec" property is not the intrinsic %RegExp.prototype.exec%.
            let tail_start = tail_pos.min(string_length);
            SubstitutionPart::View(str.substring_view(tail_start, string_length - tail_start))
        }
        // f. Else if templateRemainder starts with "$" followed by 1 or more decimal digits, then
        else if template_remainder.starts_with(Utf16View::Ascii(b"$"))
            && template_remainder.length_in_code_units() > 1
            && is_ascii_digit_code_unit(template_remainder.code_unit_at(1))
        {
            // i. If templateRemainder starts with "$" followed by 2 or more decimal digits, let digitCount be 2. Otherwise, let digitCount be 1.
            let mut digit_count = 1;

            if template_remainder.length_in_code_units() > 2
                && is_ascii_digit_code_unit(template_remainder.code_unit_at(2))
            {
                digit_count = 2;
            }

            // ii. Let digits be the substring of templateRemainder from 1 to 1 + digitCount.
            let digits = template_remainder.substring_view(1, digit_count);

            // iii. Let index be ℝ(StringToNumber(digits)).
            let mut index = decimal_digits_value(digits);

            // iv. Assert: 0 ≤ index ≤ 99.
            assert!(index <= 99);

            // v. Let captureLen be the number of elements in captures.
            let capture_length = captures.count();

            // vi. If index > captureLen and digitCount = 2, then
            if index > capture_length && digit_count == 2 {
                // 1. NOTE: When a two-digit replacement pattern specifies an index exceeding the count of capturing groups, it is treated as a one-digit replacement pattern followed by a literal digit.

                // 2. Set digitCount to 1.
                digit_count = 1;

                // 3. Set digits to the substring of digits from 0 to 1.
                let digits = digits.substring_view(0, 1);

                // 4. Set index to ℝ(StringToNumber(digits)).
                index = decimal_digits_value(digits);
            }

            // vii. Let ref be the substring of templateRemainder from 0 to 1 + digitCount.
            ref_length = 1 + digit_count;

            // viii. If 1 ≤ index ≤ captureLen, then
            if 1 <= index && index <= capture_length {
                // 1. Let capture be captures[index - 1].
                match captures.capture(vm, index - 1)? {
                    // 2. If capture is undefined, then
                    // a. Let refReplacement be the empty String.
                    None => SubstitutionPart::View(Utf16View::EMPTY),
                    // 3. Else,
                    // a. Let refReplacement be capture.
                    Some(capture) => capture,
                }
            }
            // ix. Else,
            else {
                // 1. Let refReplacement be ref.
                SubstitutionPart::View(template_remainder.substring_view(0, ref_length))
            }
        }
        // g. Else if templateRemainder starts with "$<", then
        else if template_remainder.starts_with(Utf16View::Ascii(b"$<")) {
            // i. Let gtPos be StringIndexOf(templateRemainder, ">", 0).
            // NOTE: We can actually start at index 2 because we know the string starts with "$<".
            let greater_than_position = should_search_for_greater_than
                .then(|| string_index_of(template_remainder, Utf16View::Ascii(b">"), 2))
                .flatten();
            should_search_for_greater_than = greater_than_position.is_some();

            // ii. If gtPos = -1 or namedCaptures is undefined, then
            match greater_than_position {
                None => {
                    // 1. Let ref be "$<".
                    ref_length = 2;

                    // 2. Let refReplacement be ref.
                    SubstitutionPart::View(Utf16View::Ascii(b"$<"))
                }
                // iii. Else,
                Some(greater_than_position) => {
                    // 1. Let ref be the substring of templateRemainder from 0 to gtPos + 1.
                    ref_length = greater_than_position + 1;

                    // 2. Let groupName be the substring of templateRemainder from 2 to gtPos.
                    let group_name = template_remainder.substring_view(2, greater_than_position - 2);

                    SubstitutionPart::String(get_named_capture(vm, named_captures, group_name)?)
                }
            }
        }
        // h. Else,
        else {
            // i. Let ref be the substring of templateRemainder from 0 to 1.
            ref_length = 1;

            // ii. Let refReplacement be ref.
            SubstitutionPart::View(template_remainder.substring_view(0, 1))
        };

        // i. Let refLength be the length of ref.

        // k. Set result to the string-concatenation of result and refReplacement.
        append(ref_replacement)?;

        // j. Set templateRemainder to the substring of templateRemainder from refLength.
        // NOTE: We do this step last because refReplacement may point to templateRemainder.
        template_remainder =
            template_remainder.substring_view(ref_length, template_remainder.length_in_code_units() - ref_length);
    }

    // 6. Return result.
    Ok(())
}

fn is_ascii_digit_code_unit(code_unit: u16) -> bool {
    (u16::from(b'0')..=u16::from(b'9')).contains(&code_unit)
}

/// ℝ(StringToNumber(digits)) of the one or two decimal digits of a replacement pattern.
fn decimal_digits_value(digits: Utf16View<'_>) -> usize {
    digits.code_units().fold(0, |value, code_unit| {
        value * 10 + usize::from(code_unit - u16::from(b'0'))
    })
}

// 2.1.1 DisposeCapability Records, https://tc39.es/proposal-explicit-resource-management/#sec-disposecapability-records
#[derive(Default, Trace)]
pub struct DisposeCapability {
    pub disposable_resource_stack: Option<Vec<DisposableResource>>, // [[DisposableResourceStack]]
}

// 2.1.2 DisposableResource Records, https://tc39.es/proposal-explicit-resource-management/#sec-disposableresource-records
#[derive(Clone, Copy, Trace)]
pub struct DisposableResource {
    pub resource_value: Value, // [[ResourceValue]]
    #[gc(untraced)]
    pub hint: InitializeBindingHint, // [[Hint]]
    pub dispose_method: Option<Gc<FunctionObject>>, // [[DisposeMethod]]
}

// 2.1.3 NewDisposeCapability ( ), https://tc39.es/proposal-explicit-resource-management/#sec-newdisposecapability
#[cfg_attr(
    ladybird_gc_lints,
    expect(gc_container_on_stack, reason = "a new capability holds no resources")
)]
pub fn new_dispose_capability() -> DisposeCapability {
    // 1. Let stack be a new empty List.
    // 2. Return the DisposeCapability Record { [[DisposableResourceStack]]: stack }.
    DisposeCapability::default()
}

// 2.1.4 AddDisposableResource ( disposeCapability, V, hint [ , method ] ), https://tc39.es/proposal-explicit-resource-management/#sec-adddisposableresource-disposable-v-hint-disposemethod
pub fn add_disposable_resource(
    vm: &Vm,
    dispose_capability: &GcRefCell<DisposeCapability>,
    value: Value,
    hint: InitializeBindingHint,
    method: Option<Gc<FunctionObject>>,
) -> ThrowCompletionOr<()> {
    let resource = match method {
        // 1. If method is not present then,
        None => {
            // a. If V is either null or undefined and hint is sync-dispose, then
            if value.is_nullish() && hint == InitializeBindingHint::SyncDispose {
                // i. Return unused.
                return Ok(());
            }

            // b. NOTE: When V is either null or undefined and hint is async-dispose, we record that the resource was evaluated
            //    to ensure we will still perform an Await when resources are later disposed.

            // c. Let resource be ? CreateDisposableResource(V, hint).
            create_disposable_resource(vm, value, hint, None)?
        }
        // 2. Else,
        Some(method) => {
            // a. Assert: V is undefined.
            assert!(value.is_undefined());

            // b. Let resource be ? CreateDisposableResource(undefined, hint, method).
            create_disposable_resource(vm, Value::UNDEFINED, hint, Some(method))?
        }
    };

    // 3. Append resource to disposeCapability.[[DisposableResourceStack]].
    // NB: Creating the resource can run JavaScript, so the capability is only borrowed to append to it.
    dispose_capability
        .borrow_mut(vm)
        .disposable_resource_stack
        .get_or_insert_with(Vec::new)
        .push(resource);

    // 4. Return unused.
    Ok(())
}

// 2.1.5 CreateDisposableResource ( V, hint [ , method ] ), https://tc39.es/proposal-explicit-resource-management/#sec-createdisposableresource
pub fn create_disposable_resource(
    vm: &Vm,
    value: Value,
    hint: InitializeBindingHint,
    method: Option<Gc<FunctionObject>>,
) -> ThrowCompletionOr<DisposableResource> {
    let mut value = value;
    let mut method = method;

    // 1. If method is not present, then
    if method.is_none() {
        // a. If V is either null or undefined, then
        if value.is_nullish() {
            // i. Set V to undefined.
            value = Value::UNDEFINED;

            // ii. Set method to undefined.
        }
        // b. Else,
        else {
            // i. If V is not an Object, throw a TypeError exception.
            if !value.is_object() {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
            }

            // ii. Set method to ? GetDisposeMethod(V, hint).
            method = get_dispose_method(vm, value, hint)?;

            // iii. If method is undefined, throw a TypeError exception.
            if method.is_none() {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::NoDisposeMethod, &[&value]);
            }
        }
    }
    // 2. Else,
    //    a. If IsCallable(method) is false, throw a TypeError exception.
    //    NOTE: This is guaranteed to never occur due to its type.

    // 3. Return the DisposableResource Record { [[ResourceValue]]: V, [[Hint]]: hint, [[DisposeMethod]]: method }.
    Ok(DisposableResource {
        resource_value: value,
        hint,
        dispose_method: method,
    })
}

// 2.1.6 GetDisposeMethod ( V, hint ), https://tc39.es/proposal-explicit-resource-management/#sec-getdisposemethod
pub fn get_dispose_method(
    vm: &Vm,
    value: Value,
    hint: InitializeBindingHint,
) -> ThrowCompletionOr<Option<Gc<FunctionObject>>> {
    // 1. If hint is async-dispose, then
    if hint == InitializeBindingHint::AsyncDispose {
        // a. Let method be ? GetMethod(V, @@asyncDispose).
        let method = value.get_method(vm, &PropertyKey::from(vm.well_known_symbols().async_dispose))?;

        // b. If method is undefined, then
        if method.is_none() {
            // i. Set method to ? GetMethod(V, @@dispose).
            let method = value.get_method(vm, &PropertyKey::from(vm.well_known_symbols().dispose))?;

            // ii. If method is not undefined, then
            if let Some(method) = method {
                let realm = vm.current_realm().expect("there is a current realm");

                // 1. Let closure be a new Abstract Closure with no parameters that captures method and performs the
                //    following steps when called:
                // 2. NOTE: This function is not observable to user code. It is used to ensure that a Promise returned
                //    from a synchronous @@dispose method will not be awaited and that any exception thrown will not be
                //    thrown synchronously.
                // 3. Return CreateBuiltinFunction(closure, 0, "", « »).
                let closure = NativeFunction::create_anonymous(
                    vm,
                    (realm, method),
                    |vm, &(realm, method): &(Gc<Realm>, Gc<FunctionObject>)| {
                        // a. Let O be the this value.
                        let object = vm.this_value();

                        // b. Let promiseCapability be ! NewPromiseCapability(%Promise%).
                        let promise_capability =
                            new_promise_capability(vm, Value::from_object(realm.intrinsics().promise_constructor(vm)))
                                .must();

                        // c. Let result be Completion(Call(method, O)).
                        // d. IfAbruptRejectPromise(result, promiseCapability).
                        try_or_reject!(vm, promise_capability, call_function_object(vm, method, object, &[]));

                        // e. Perform ? Call(promiseCapability.[[Resolve]], undefined, « undefined »).
                        call_function_object(vm, promise_capability.resolve(), Value::UNDEFINED, &[Value::UNDEFINED])?;

                        // f. Return promiseCapability.[[Promise]].
                        Ok(Value::from_object(promise_capability.promise()))
                    },
                    0,
                );
                return Ok(Some(closure.upcast()));
            }
            return Ok(None);
        }

        // 3. Return method.
        return Ok(method);
    }

    // 2. Else,
    //    a. Let method be ? GetMethod(V, @@dispose).
    // 3. Return method.
    value.get_method(vm, &PropertyKey::from(vm.well_known_symbols().dispose))
}

// 7.5.4 DisposeResources ( disposableResourceStack, completion ), https://tc39.es/ecma262/#sec-disposeresources
pub fn dispose_resources(
    vm: &Vm,
    dispose_capability: &GcRefCell<DisposeCapability>,
    completion: Completion,
) -> Completion {
    // 1. Let needsAwait be false.
    // 2. Let hasAwaited be false.
    // NB: Every resource here has the sync-dispose kind, so neither changes and no step awaits. Resources that need an
    //     Await are disposed of by DisposableResourceStack::async_dispose_resources_step().

    // 3. Let outputCompletion be completion.
    let mut output_completion = completion;

    // 4. For each element resource of disposableResourceStack, in reverse List order, do
    // NB: Disposing runs JavaScript, so each resource is copied out of the stack before it is disposed of. Nothing adds
    //     to or takes from the stack meanwhile: a DisposableStack is marked as disposed before its resources are
    //     disposed of, which no JavaScript can undo.
    let resource_count = dispose_capability
        .borrow()
        .disposable_resource_stack
        .as_ref()
        .map_or(0, Vec::len);
    for index in (0..resource_count).rev() {
        let resource = dispose_capability
            .borrow()
            .disposable_resource_stack
            .as_ref()
            .and_then(|stack| stack.get(index).copied())
            .expect("the disposable resource stack does not change while it is disposed of");

        // a. Let value be resource.[[ResourceValue]].
        let value = resource.resource_value;

        // b. Let kind be resource.[[Kind]].
        let kind = resource.hint;
        assert!(kind == InitializeBindingHint::SyncDispose);

        // c. Let method be resource.[[DisposeMethod]].
        let method = resource.dispose_method;

        // d. If kind is sync-dispose, needsAwait is true, and hasAwaited is false, then
        //    i. Perform ! Await(undefined).
        //    ii. Set needsAwait to false.

        // e. If method is not undefined, then
        if let Some(method) = method {
            // i. Let result be Completion(Call(method, value)).
            let result = call_function_object(vm, method, value, &[]);

            // ii. If result is a normal completion and kind is async-dispose, then
            //    1. Set result to Completion(Await(result.[[Value]])).
            //    2. Set hasAwaited to true.

            // iii. If result is a throw completion, then
            if let Err(throw) = result {
                // 1. If outputCompletion is a throw completion, then
                if output_completion.is_error() {
                    // a. Set result to result.[[Value]].
                    let result = throw.value();

                    // b. Let suppressed be outputCompletion.[[Value]].
                    let suppressed = output_completion.value();

                    // c. Let error be a newly created SuppressedError object.
                    let error =
                        SuppressedError::create(vm, vm.current_realm().expect("DisposeResources runs in a realm"));

                    // d. Perform CreateNonEnumerableDataPropertyOrThrow(error, "error", result).
                    error.create_non_enumerable_data_property_or_throw(vm, &NAMES.error, result);

                    // e. Perform CreateNonEnumerableDataPropertyOrThrow(error, "suppressed", suppressed).
                    error.create_non_enumerable_data_property_or_throw(vm, &NAMES.suppressed, suppressed);

                    // f. Set outputCompletion to ThrowCompletion(error).
                    crate::embedding::completion::log_exception_if_enabled(vm, Value::from_object(error));
                    output_completion = Throw::new(Value::from_object(error)).into();
                }
                // 2. Else,
                else {
                    // a. Set outputCompletion to result.
                    output_completion = throw.into();
                }
            }
        }
        // f. Else,
        else {
            // i. Assert: kind is async-dispose.
            // ii. Set needsAwait to true.
            // iii. NOTE: This can only indicate a case where either null or undefined was the initialized value of an
            //      await using declaration.
            unreachable!("a sync-dispose resource has a dispose method");
        }
    }

    // 5. If needsAwait is true and hasAwaited is false, then
    //    a. Perform ! Await(undefined).

    // 6. NOTE: At this point disposableResourceStack will never be used again. The contents of disposableResourceStack
    //    can be discarded in implementations, such as by garbage collection.
    dispose_capability.borrow_mut(vm).disposable_resource_stack = None;

    // 7. Return ? outputCompletion.
    output_completion
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanonicalIndexMode {
    DetectNumericRoundtrip,
    IgnoreNumericRoundtrip,
}

// 7.1.21 CanonicalNumericIndexString ( argument ), https://tc39.es/ecma262/#sec-canonicalnumericindexstring
pub fn canonical_numeric_index_string(property_key: &PropertyKey, mode: CanonicalIndexMode) -> CanonicalIndex {
    // NOTE: If the property name is a number type (An implementation-defined optimized
    // property key type), it can be treated as a string property that has already been
    // converted successfully into a canonical numeric index.

    assert!(property_key.is_string() || property_key.is_number());

    if property_key.is_number() {
        return CanonicalIndex::new(CanonicalIndexType::Index, property_key.as_number());
    }

    if mode != CanonicalIndexMode::DetectNumericRoundtrip {
        return CanonicalIndex::new(CanonicalIndexType::Undefined, 0);
    }

    let argument = Utf16View::of_fly_string(property_key.as_string());
    let is_code_unit = |index: usize, character: u8| argument.code_unit_at(index) == u16::from(character);

    // Handle trivial cases without a full round trip test
    // We do not need to check for argument == "0" at this point because we
    // already covered it with the is_number() == true path.
    if argument.is_empty() {
        return CanonicalIndex::new(CanonicalIndexType::Undefined, 0);
    }

    let mut current_index = 0;

    if is_code_unit(current_index, b'-') {
        current_index += 1;
        if current_index == argument.length_in_code_units() {
            return CanonicalIndex::new(CanonicalIndexType::Undefined, 0);
        }
    }

    if is_code_unit(current_index, b'0') {
        current_index += 1;
        if current_index == argument.length_in_code_units() {
            return CanonicalIndex::new(CanonicalIndexType::Numeric, 0);
        }
        if !is_code_unit(current_index, b'.') {
            return CanonicalIndex::new(CanonicalIndexType::Undefined, 0);
        }
        current_index += 1;
        if current_index == argument.length_in_code_units() {
            return CanonicalIndex::new(CanonicalIndexType::Undefined, 0);
        }
    }

    // Short circuit a few common cases
    if argument == "Infinity" || argument == "-Infinity" || argument == "NaN" {
        return CanonicalIndex::new(CanonicalIndexType::Numeric, 0);
    }

    // Short circuit any string that doesn't start with digits
    let first_non_zero = argument.code_unit_at(current_index);
    if first_non_zero < u16::from(b'0') || first_non_zero > u16::from(b'9') {
        return CanonicalIndex::new(CanonicalIndexType::Undefined, 0);
    }

    // 2. Let n be ! ToNumber(argument).
    let code_units: Vec<u16> = argument.code_units().collect();
    let Some(number) = parse_number_f64(&code_units) else {
        return CanonicalIndex::new(CanonicalIndexType::Undefined, 0);
    };

    // 3. If SameValue(! ToString(n), argument) is true, return n.
    if Utf16View::Utf16(&number_to_utf16_string(number)) == argument {
        // NB: Array index keys are numbers, so the only integer a u32 holds that reaches here is 2^32 - 1, the last
        //     index of a typed array of 2^32 elements. Other numbers are never valid integer indices.
        if number == f64::from(u32::MAX) {
            return CanonicalIndex::new(CanonicalIndexType::Index, u32::MAX);
        }
        return CanonicalIndex::new(CanonicalIndexType::Numeric, 0);
    }

    // 4. Return undefined.
    CanonicalIndex::new(CanonicalIndexType::Undefined, 0)
}

// 16.2.1.12 AllImportAttributesSupported ( attributes ), https://tc39.es/ecma262/#sec-AllImportAttributesSupported
pub fn all_import_attributes_supported(vm: &Vm, attributes: &[ImportAttribute]) -> bool {
    // 1. Let supported be HostGetSupportedImportAttributes().
    let supported = vm.host_get_supported_import_attributes()(vm);

    // 2. For each ImportAttribute Record attribute of attributes, do
    for attribute in attributes {
        // a. If supported does not contain attribute.[[Key]], return false.
        if !supported.contains(&attribute.key) {
            return false;
        }
    }

    // 3. Return true.
    true
}

// 13.3.10.2 EvaluateImportCall ( specifierExpression [ , optionsExpression ] ), https://tc39.es/ecma262/#sec-evaluate-import-call
pub fn perform_import_call(vm: &Vm, specifier: Value, options: Value) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("an import call runs in a realm");

    // 1. Let referrer be GetActiveScriptOrModule().
    let referrer = match vm.get_active_script_or_module() {
        // 2. If referrer is null, set referrer to the current Realm Record.
        ScriptOrModule::Empty => ImportedModuleReferrer::Realm(realm),
        ScriptOrModule::Script(script) => ImportedModuleReferrer::Script(script),
        ScriptOrModule::Module(module) => ImportedModuleReferrer::CyclicModule(
            module
                .downcast::<CyclicModule>()
                .expect("only the code of Cyclic Module Records runs"),
        ),
    };

    // 3. Let specifierRef be ? Evaluation of specifierExpression.
    // 4. Let specifier be ? GetValue(specifierRef).
    // 5. If optionsExpression is present, then
    //     a. Let optionsRef be ? Evaluation of optionsExpression.
    //     b. Let options be ? GetValue(optionsRef).
    // 6. Else,
    //    a. Let options be undefined.

    // 7. Let promiseCapability be ! NewPromiseCapability(%Promise%).
    let promise_capability =
        new_promise_capability(vm, Value::from_object(realm.intrinsics().promise_constructor(vm))).must();

    let reject_with_type_error = |error_type: ErrorType, arguments: &[&dyn Utf16Display]| {
        let error = vm
            .throw_completion::<()>(ErrorKind::TypeError, error_type, arguments)
            .expect_err("throw_completion throws");
        call_function_object(vm, promise_capability.reject(), Value::UNDEFINED, &[error.value()]).must();
        Value::from_object(promise_capability.promise())
    };

    // 8. Let specifierString be Completion(ToString(specifier)).
    // 9. IfAbruptRejectPromise(specifierString, promiseCapability).
    let specifier_string = try_or_reject!(vm, promise_capability, specifier.to_utf16_string(vm));

    // 10. Let attributes be a new empty List.
    let mut attributes = Vec::new();

    // 11. If options is not undefined, then
    if !options.is_undefined() {
        // a. If options is not an Object, then
        if !options.is_object() {
            // i. Perform ! Call(promiseCapability.[[Reject]], undefined, « a newly created TypeError object »).
            // ii. Return promiseCapability.[[Promise]].
            return Ok(reject_with_type_error(ErrorType::NotAnObject, &[&"options"]));
        }

        // b. Let attributesObj be Completion(Get(options, "with")).
        // c. IfAbruptRejectPromise(attributesObj, promiseCapability).
        let attributes_obj = try_or_reject!(vm, promise_capability, options.get(vm, &NAMES.with));

        // d. If attributesObj is not undefined, then
        if !attributes_obj.is_undefined() {
            // i. If attributesObj is not an Object, then
            if !attributes_obj.is_object() {
                // 1. Perform ! Call(promiseCapability.[[Reject]], undefined, « a newly created TypeError object »).
                // 2. Return promiseCapability.[[Promise]].
                return Ok(reject_with_type_error(ErrorType::NotAnObject, &[&"with"]));
            }

            // ii. Let entries be Completion(EnumerableOwnPropertyNames(attributesObj, KEY+VALUE)).
            // iii. IfAbruptRejectPromise(entries, promiseCapability).
            let entries = try_or_reject!(
                vm,
                promise_capability,
                attributes_obj
                    .as_object()
                    .enumerable_own_property_names(vm, PropertyKind::KeyAndValue)
            );

            // iv. For each element entry of entries, do
            for index in 0..entries.len() {
                let entry = entries.get(index).expect("the index is in bounds");

                // 1. Let key be ! Get(entry, "0").
                let key = entry.get(vm, &PropertyKey::from_number(0)).must();

                // 2. Let value be ! Get(entry, "1").
                let value = entry.get(vm, &PropertyKey::from_number(1)).must();

                // 3. If key is a String, then
                if key.is_string() {
                    // a. If value is not a String, then
                    if !value.is_string() {
                        // i. Perform ! Call(promiseCapability.[[Reject]], undefined, « a newly created TypeError object »).
                        // ii. Return promiseCapability.[[Promise]].
                        return Ok(reject_with_type_error(
                            ErrorType::NotAnObject,
                            &[&"Import attribute value"],
                        ));
                    }

                    // b. Append the ImportAttribute Record { [[Key]]: key, [[Value]]: value } to attributes.
                    attributes.push(ImportAttribute::new(
                        key.as_string().utf16_string(),
                        value.as_string().utf16_string(),
                    ));
                }
            }
        }

        // e. If AllImportAttributesSupported(attributes) is false, then
        if !all_import_attributes_supported(vm, &attributes) {
            // i. Perform ! Call(promiseCapability.[[Reject]], undefined, « a newly created TypeError object »).
            // ii. Return promiseCapability.[[Promise]].
            return Ok(reject_with_type_error(ErrorType::ImportAttributeUnsupported, &[]));
        }

        // f. Sort attributes according to the lexicographic order of their [[Key]] field, treating the value of each
        //    such field as a sequence of UTF-16 code unit values. NOTE: This sorting is observable only in that hosts
        //    are prohibited from changing behaviour based on the order in which attributes are enumerated.
        // NOTE: This is done when constructing the ModuleRequest.
    }

    // 12. Let moduleRequest be a new ModuleRequest Record { [[Specifier]]: specifierString, [[Attributes]]: attributes }.
    let request = ModuleRequest::new_with_attributes(to_utf16_fly_string(&specifier_string), attributes);

    // 13. Perform HostLoadImportedModule(referrer, moduleRequest, EMPTY, promiseCapability).
    vm.host_load_imported_module()(
        vm,
        referrer,
        &request,
        None,
        ImportedModulePayload::PromiseCapability(promise_capability),
    );

    // 13. Return promiseCapability.[[Promise]].
    Ok(Value::from_object(promise_capability.promise()))
}

// 7.3.36 GetOptionsObject ( options ), https://tc39.es/ecma262/#sec-getoptionsobject
pub fn get_options_object(vm: &Vm, options: Value) -> ThrowCompletionOr<Gc<Object>> {
    let realm = vm.current_realm().expect("GetOptionsObject runs in a realm");

    // 1. If options is undefined, then
    if options.is_undefined() {
        // a. Return OrdinaryObjectCreate(null).
        return Ok(Object::create(vm, realm, None));
    }

    // 2. If options is an Object, then
    if options.is_object() {
        // a. Return options.
        return Ok(options.as_object());
    }

    // 3. Throw a TypeError exception.
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&"Options"])
}

/// OptionType, the type GetOption converts an option to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionType {
    Boolean,
    String,
}

/// OptionDefault, the default of GetOption: REQUIRED, undefined (Empty), or a value.
#[derive(Clone, Copy, Debug)]
pub enum OptionDefault<'a> {
    Required,
    Empty,
    Boolean(bool),
    String(Utf16View<'a>),
    Number(f64),
}

impl OptionDefault<'static> {
    /// The default of an option whose default is the ASCII string `string`.
    pub const fn string(string: &'static str) -> Self {
        Self::String(Utf16View::Ascii(string.as_bytes()))
    }
}

// 14.5.2.1 GetOption ( options, property, type, values, default ), https://tc39.es/proposal-temporal/#sec-getoption
pub fn get_option(
    vm: &Vm,
    options: &Object,
    property: &PropertyKey,
    type_: OptionType,
    values: &[&str],
    default: OptionDefault<'_>,
) -> ThrowCompletionOr<Value> {
    assert!(property.is_string());

    // 1. Let value be ? Get(options, property).
    let mut value = options.get(vm, property)?;

    // 2. If value is undefined, then
    if value.is_undefined() {
        return match default {
            // a. If default is REQUIRED, throw a RangeError exception.
            OptionDefault::Required => vm.throw_completion(
                ErrorKind::RangeError,
                ErrorType::OptionIsNotValidValue,
                &[&"undefined", property],
            ),
            // b. Return default.
            OptionDefault::Empty => Ok(Value::UNDEFINED),
            OptionDefault::Boolean(default) => Ok(Value::from_bool(default)),
            OptionDefault::Number(default) => Ok(Value::from_f64(default)),
            OptionDefault::String(default) => {
                Ok(Value::from_string(PrimitiveString::create_from_utf16_view(vm, default)))
            }
        };
    }

    // 3. If type is BOOLEAN, then
    if type_ == OptionType::Boolean {
        // a. Set value to ToBoolean(value).
        value = Value::from_bool(value.to_boolean());
    }
    // 4. Else,
    else {
        // a. Assert: type is STRING.
        assert!(type_ == OptionType::String);

        // b. Set value to ? ToString(value).
        let value_string = value.to_utf16_string(vm)?;

        // 5. If values is not EMPTY and values does not contain value, throw a RangeError exception.
        if !values.is_empty() {
            let value_string_view = Utf16View::of_string(&value_string);
            if !values.iter().any(|allowed_value| value_string_view == *allowed_value) {
                return vm.throw_completion(
                    ErrorKind::RangeError,
                    ErrorType::OptionIsNotValidValue,
                    &[&value_string, property],
                );
            }
        }

        value = Value::from_string(PrimitiveString::create(vm, value_string));
    }

    // 6. Return value.
    Ok(value)
}

// https://tc39.es/proposal-temporal/#table-temporal-rounding-modes
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoundingMode {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfExpand,
    HalfTrunc,
    HalfEven,
}

const ROUNDING_MODE_STRING_IDENTIFIERS: [&str; 9] = [
    "ceil",
    "floor",
    "expand",
    "trunc",
    "halfCeil",
    "halfFloor",
    "halfExpand",
    "halfTrunc",
    "halfEven",
];

const ROUNDING_MODES: [RoundingMode; 9] = [
    RoundingMode::Ceil,
    RoundingMode::Floor,
    RoundingMode::Expand,
    RoundingMode::Trunc,
    RoundingMode::HalfCeil,
    RoundingMode::HalfFloor,
    RoundingMode::HalfExpand,
    RoundingMode::HalfTrunc,
    RoundingMode::HalfEven,
];

// 14.5.2.3 GetRoundingModeOption ( options, fallback ), https://tc39.es/proposal-temporal/#sec-temporal-getroundingmodeoption
pub fn get_rounding_mode_option(vm: &Vm, options: &Object, fallback: RoundingMode) -> ThrowCompletionOr<RoundingMode> {
    // 1. Let allowedStrings be the List of Strings from the "String Identifier" column of Table 26.
    let allowed_strings = ROUNDING_MODE_STRING_IDENTIFIERS;

    // 2. Let stringFallback be the value from the "String Identifier" column of the row with fallback in its "Rounding Mode" column.
    let string_fallback = ROUNDING_MODE_STRING_IDENTIFIERS[fallback as usize];

    // 3. Let stringValue be ? GetOption(options, "roundingMode", STRING, allowedStrings, stringFallback).
    let string_value = get_option(
        vm,
        options,
        &NAMES.roundingMode,
        OptionType::String,
        &allowed_strings,
        OptionDefault::String(Utf16View::Ascii(string_fallback.as_bytes())),
    )?;

    // 4. Return the value from the "Rounding Mode" column of the row with stringValue in its "String Identifier" column.
    let string = string_value.as_string();
    let string = string.utf16_string_view();
    let index = allowed_strings
        .iter()
        .position(|identifier| string == *identifier)
        .expect("GetOption only returns allowed strings");
    Ok(ROUNDING_MODES[index])
}

// 14.5.2.4 GetRoundingIncrementOption ( options ), https://tc39.es/proposal-temporal/#sec-temporal-getroundingincrementoption
pub fn get_rounding_increment_option(vm: &Vm, options: &Object) -> ThrowCompletionOr<u64> {
    // 1. Let value be ? Get(options, "roundingIncrement").
    let value = options.get(vm, &NAMES.roundingIncrement)?;

    // 2. If value is undefined, return 1𝔽.
    if value.is_undefined() {
        return Ok(1);
    }

    // 3. Let integerIncrement be ? ToIntegerWithTruncation(value).
    let integer_increment = to_integer_with_truncation(
        vm,
        value,
        ErrorType::OptionIsNotValidValue,
        &[&value, &"roundingIncrement"],
    )?;

    // 4. If integerIncrement < 1 or integerIncrement > 10**9, throw a RangeError exception.
    if !(1.0..=1_000_000_000.0).contains(&integer_increment) {
        return vm.throw_completion(
            ErrorKind::RangeError,
            ErrorType::OptionIsNotValidValue,
            &[&value, &"roundingIncrement"],
        );
    }

    // 5. Return integerIncrement.
    Ok(integer_increment as u64)
}

// AD-HOC:
// FIXME: We should add a generic floor() method to our BigInt classes. But for now, since we know we are only dividing
//        by powers of 10, we can implement a very situationally specific method to compute the floor of a division.
pub fn big_floor(numerator: &SignedBigInteger, denominator: &SignedBigInteger) -> SignedBigInteger {
    let (quotient, remainder) = numerator.div_rem(denominator);

    if remainder.is_zero() {
        return quotient;
    }
    if quotient.sign() != Sign::Minus && remainder.is_positive() {
        return quotient;
    }

    quotient - 1
}

// x modulo y, https://tc39.es/ecma262/#eqn-modulo
/// The notation “x modulo y” (y must be finite and non-zero) computes a value k of the same sign as y (or zero) such
/// that abs(k) < abs(y) and x - k = q × y for some integer q.
pub fn modulo(x: f64, y: f64) -> f64 {
    assert!(y != 0.0 && y.is_finite());

    // OPTIMIZATION: The operands are usually integers that an i64 holds exactly, and their integer remainder is far
    //               cheaper than the fmod() call that the remainder of doubles compiles to.
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    let is_safe_integer = |value: f64| value.abs() <= MAX_SAFE_INTEGER && (value as i64) as f64 == value;
    if is_safe_integer(x) && is_safe_integer(y) {
        let y = y as i64;
        let r = (x as i64) % y;
        return (if r < 0 { r + y } else { r }) as f64;
    }

    let r = x % y;
    if r < 0.0 { r + y } else { r }
}

/// modulo() of integral operands, computed as ((x % y) + y) % y.
pub fn integer_modulo(x: i64, y: i64) -> i64 {
    assert!(y != 0);
    ((x % y) + y) % y
}

/// modulo() of BigInt operands.
pub fn big_modulo(x: &SignedBigInteger, y: &SignedBigInteger) -> SignedBigInteger {
    assert!(!y.is_zero());
    let result = x % y;
    if result.sign() == Sign::Minus {
        result + y
    } else {
        result
    }
}

// remainder(x, y), https://tc39.es/proposal-temporal/#eqn-remainder
/// The mathematical function remainder(x, y) produces the mathematical value whose sign is the sign of x and whose
/// magnitude is abs(x) modulo y.
pub fn remainder(x: f64, y: f64) -> f64 {
    assert!(y != 0.0 && y.is_finite());
    x % y
}

// 14.5.1.1 ToIntegerIfIntegral ( argument ), https://tc39.es/proposal-temporal/#sec-tointegerifintegral
pub fn to_integer_if_integral(
    vm: &Vm,
    argument: Value,
    error_type: ErrorType,
    arguments: &[&dyn Utf16Display],
) -> ThrowCompletionOr<f64> {
    // 1. Let number be ? ToNumber(argument).
    let number = argument.to_number(vm)?;

    // 2. If number is not an integral Number, throw a RangeError exception.
    if !number.is_integral_number() {
        return vm.throw_completion(ErrorKind::RangeError, error_type, arguments);
    }

    // 3. Return ℝ(number).
    Ok(number.as_f64())
}
