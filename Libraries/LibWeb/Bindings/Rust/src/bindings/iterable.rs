/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The pair iterators of the interfaces implemented in Rust, https://webidl.spec.whatwg.org/#idl-iterable

use core::cell::Cell;
use core::ops::Deref;

use libjs_rust::api::NAMES;
use libjs_rust::api::{
    Array, Attribute, EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, ErrorType, Gc, HostObject, JSHostClass,
    Must, Object, PropertyAttributes, PropertyKey, RawNativeFunction, RawNativeFunctionPointer, Realm,
    ThrowCompletionOr, Trace, Value, Vm, call, create_iterator_result_object, host_data_of, is_host_instance_of,
};

use crate::bindings::CallContext;
use crate::bindings::conversions::ToJs;
use crate::bindings::interface::{
    Interface, SecurityCheckType, define_operation, perform_a_security_check, this_object,
};
use crate::bindings::intrinsics::ensure_iterator_prototype_object;
use crate::bindings::world::BrandedCallContext;

// https://webidl.spec.whatwg.org/#default-iterator-object-kind
#[derive(Clone, Copy)]
pub(crate) enum IterationKind {
    Key,
    Value,
    KeyAndValue,
}

/// A default iterator object, https://webidl.spec.whatwg.org/#dfn-default-iterator-object, which is the host data of
/// a host object of the iterator class of its interface.
#[derive(Trace)]
pub(crate) struct DefaultIterator<T: PairIterable> {
    target: T::Target,
    #[gc(untraced)]
    kind: IterationKind,
    #[gc(untraced)]
    index: Cell<usize>,
}

/// What the implementation of an interface with a pair iterator implements: its value pairs to iterate over, with
/// Rust types that convert to the key and value types of the iterable declaration.
pub(crate) trait PairIterable: Interface {
    type Key: ToJs + Clone;
    type Value: ToJs + Clone;

    /// What an iteration reads its value pairs from: normally the object, or what the object looked like when the
    /// iteration started, for an interface that does not follow the changes of the object during an iteration.
    type Target: Trace + 'static;

    /// The target of an iteration of the kind over the object that the wrapper wraps.
    fn iteration_target(cx: &BrandedCallContext<'_>, wrapper: Gc<Object>, kind: IterationKind) -> Self::Target;

    // https://webidl.spec.whatwg.org/#dfn-value-pairs-to-iterate-over
    fn value_pairs_to_iterate_over(target: &Self::Target) -> impl Deref<Target = [(Self::Key, Self::Value)]> + '_;
}

/// What the generated bindings of an interface with a pair iterator define: the classes of its default iterator
/// objects.
pub(crate) trait DefaultIteratorClasses: PairIterable {
    /// The class of the cells of the default iterator objects of the interface.
    const ITERATOR_CELL_CLASS: &'static EmbedderClass<DefaultIterator<Self>>;

    /// The class of the default iterator objects of the interface.
    fn iterator_class() -> &'static JSHostClass;
}

impl<T: DefaultIteratorClasses> EmbedderValue for DefaultIterator<T> {
    const CLASS: &'static EmbedderClass<Self> = T::ITERATOR_CELL_CLASS;
}

// https://webidl.spec.whatwg.org/#define-the-iteration-methods
pub(crate) fn define_pair_iterator_properties(
    vm: &Vm,
    realm: Gc<Realm>,
    target: Gc<Object>,
    entries: RawNativeFunctionPointer,
    keys: RawNativeFunctionPointer,
    values: RawNativeFunctionPointer,
    for_each: RawNativeFunctionPointer,
) {
    // 2. Otherwise, if definition has a pair iterator, then:
    //     1. Define the %Symbol.iterator% and entries methods:
    //         1. Let steps be the following series of steps:
    //         2. Let F be CreateBuiltinFunction(steps, 0, "entries", « », realm).
    let f = Value::from_object(RawNativeFunction::create(
        vm,
        entries,
        0,
        &NAMES.entries,
        Some(realm),
        None,
        None,
    ));

    //         3. Perform DefineMethodProperty(target, %Symbol.iterator%, F, false).
    target.define_direct_property(
        vm,
        &PropertyKey::from(vm.well_known_symbols().iterator),
        f,
        PropertyAttributes::new(Attribute::CONFIGURABLE | Attribute::WRITABLE),
    );

    //         4. Perform ! CreateDataPropertyOrThrow(target, "entries", F).
    target.create_data_property_or_throw(vm, &NAMES.entries, f).must();

    //     2. Define the keys method:
    //         1. Let steps be the following series of steps:
    //         2. Let F be CreateBuiltinFunction(steps, 0, "keys", « », realm).
    //         3. Perform ! CreateDataPropertyOrThrow(target, "keys", F).
    define_operation(vm, realm, target, "keys", keys, 0);

    //     3. Define the values method:
    //         1. Let steps be the following series of steps:
    //         2. Let F be CreateBuiltinFunction(steps, 0, "values", « », realm).
    //         3. Perform ! CreateDataPropertyOrThrow(target, "values", F).
    define_operation(vm, realm, target, "values", values, 0);

    //     4. Define the forEach method:
    //         1. Let steps be the following series of steps, given function argument values callback and thisArg:
    //         2. Let F be CreateBuiltinFunction(steps, 1, "forEach", « », realm).
    //         3. Perform ! CreateDataPropertyOrThrow(target, "forEach", F).
    define_operation(vm, realm, target, "forEach", for_each, 1);
}

/// A newly created default iterator object for the interface, with the object as its target, the kind, and index set
/// to 0, in the realm of the call context.
pub(crate) fn create_default_iterator<T: DefaultIteratorClasses>(
    cx: &BrandedCallContext<'_>,
    wrapper: Gc<Object>,
    kind: IterationKind,
) -> Value {
    let vm = cx.vm();
    let realm = cx.realm();
    let target = cx.with_brand(|cx| T::iteration_target(cx, wrapper, kind));
    let iterator = T::ITERATOR_CELL_CLASS.allocate(vm, |_| DefaultIterator {
        target,
        kind,
        index: Cell::new(0),
    });
    let prototype = ensure_iterator_prototype_object(vm, realm, T::INTERFACE_NAME);
    // SAFETY: The iterator class has no hooks, and the host data is a live cell.
    let object = unsafe {
        HostObject::create(
            vm,
            realm,
            T::iterator_class(),
            Some(prototype),
            None,
            Some(iterator.as_non_null().cast()),
        )
    };
    Value::from_object(object.upcast::<Object>())
}

/// The "next" method of the iterator prototype object of the interface,
/// https://webidl.spec.whatwg.org/#es-iterator-prototype-object
pub(crate) fn iterator_next<T: DefaultIteratorClasses>(vm: &Vm) -> ThrowCompletionOr<Value> {
    // 1. Let interface be the interface for which the iterator prototype object exists.
    // 2. Let thisValue be the this value.
    // 3. Let object be ? ToObject(thisValue).
    let object = vm.this_value().to_object(vm)?;

    // 4. If object is a platform object, then perform a security check, passing:
    //     * the platform object object,
    //     * the identifier "next", and
    //     * the type "method".
    // 5. If object is not a default iterator object for interface, then throw a TypeError.
    let Some(iterator) = default_iterator_of::<T>(object) else {
        // NB: This runs after the check above, which no Window or Location object passes.
        perform_a_security_check(vm, Value::from_object(object), "next", SecurityCheckType::Method)?;
        let name = format!("{}Iterator", T::NAME);
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&name]);
    };
    let realm = object.shape().realm();

    // 6. Let index be object's index.
    let index = iterator.index.get();

    // 7. Let kind be object's kind.
    let kind = iterator.kind;

    let pair = {
        // 8. Let values be object's target's value pairs to iterate over.
        let values = T::value_pairs_to_iterate_over(&iterator.target);

        // 9. Let len be the length of values.
        let len = values.len();

        // 10. If index is greater than or equal to len, then return CreateIteratorResultObject(undefined, true).
        if index >= len {
            return Ok(Value::from_object(create_iterator_result_object(
                vm,
                realm,
                Value::UNDEFINED,
                true,
            )));
        }

        // 11. Let pair be the entry in values at index index.
        values[index].clone()
    };

    // 12. Set object's index to index + 1.
    iterator.index.set(index + 1);

    // 13. Return the iterator result for pair and kind.
    let cx = CallContext::new(vm, realm);
    iterator_result(&cx, pair, kind)
}

fn default_iterator_of<T: DefaultIteratorClasses>(object: Gc<Object>) -> Option<Gc<EmbedderCell<DefaultIterator<T>>>> {
    if !is_host_instance_of(&object, T::iterator_class()) {
        return None;
    }
    let host_data = host_data_of(&object).expect("a default iterator object holds its cell");
    // SAFETY: The object is a host object of the iterator class, whose host data is the cell of a default iterator.
    unsafe { T::ITERATOR_CELL_CLASS.downcast(host_data) }
}

/// https://webidl.spec.whatwg.org/#iterator-result
fn iterator_result<K: ToJs, V: ToJs>(cx: &CallContext, pair: (K, V), kind: IterationKind) -> ThrowCompletionOr<Value> {
    let (key, value) = pair;
    let result = match kind {
        // 1. Let result be a value determined by the value of kind:
        // -> "key"
        //     1. Let idlKey be pair's key.
        //     2. Let key be the result of converting idlKey to a JavaScript value.
        //     3. result is key.
        IterationKind::Key => cx.with_brand(|cx| key.to_js(cx))?,
        // -> "value"
        //     1. Let idlValue be pair's value.
        //     2. Let value be the result of converting idlValue to a JavaScript value.
        //     3. result is value.
        IterationKind::Value => cx.with_brand(|cx| value.to_js(cx))?,
        // -> "key+value"
        //     1. Let idlKey be pair's key.
        //     2. Let idlValue be pair's value.
        //     3. Let key be the result of converting idlKey to a JavaScript value.
        //     4. Let value be the result of converting idlValue to a JavaScript value.
        //     5. Let array be ! ArrayCreate(2).
        //     6. Perform ! CreateDataPropertyOrThrow(array, "0", key).
        //     7. Perform ! CreateDataPropertyOrThrow(array, "1", value).
        //     8. result is array.
        IterationKind::KeyAndValue => {
            let key = cx.with_brand(|cx| key.to_js(cx))?;
            let value = cx.with_brand(|cx| value.to_js(cx))?;
            Value::from_object(Array::create_from(cx.vm(), cx.realm(), &[key, value]).upcast::<Object>())
        }
    };

    // 2. Return CreateIteratorResultObject(result, false).
    Ok(Value::from_object(create_iterator_result_object(
        cx.vm(),
        cx.realm(),
        result,
        false,
    )))
}

/// The steps of the %Symbol.iterator% and "entries" methods of the interface prototype object,
/// https://webidl.spec.whatwg.org/#define-the-iteration-methods
pub(crate) fn entries<T: DefaultIteratorClasses>(vm: &Vm) -> ThrowCompletionOr<Value> {
    // 1. Let jsValue be ? ToObject(this value).
    // 2. If jsValue is a platform object, then perform a security check, passing jsValue, "%Symbol.iterator%", and
    //    "method".
    // 3. If jsValue does not implement definition, then throw a TypeError.
    let (js_value, realm) = this_object(
        vm,
        T::wrapper_class(),
        T::NAME,
        "%Symbol.iterator%",
        SecurityCheckType::Method,
    )?;

    // 4. Return a newly created default iterator object for definition, with jsValue as its target, "key+value" as its
    //    kind, and index set to 0.
    Ok(CallContext::new(vm, realm)
        .with_brand(|cx| create_default_iterator::<T>(cx, js_value, IterationKind::KeyAndValue)))
}

/// The steps of the "keys" method of the interface prototype object,
/// https://webidl.spec.whatwg.org/#define-the-iteration-methods
pub(crate) fn keys<T: DefaultIteratorClasses>(vm: &Vm) -> ThrowCompletionOr<Value> {
    // 1. Let jsValue be ? ToObject(this value).
    // 2. If jsValue is a platform object, then perform a security check, passing jsValue, "keys", and "method".
    // 3. If jsValue does not implement definition, then throw a TypeError.
    let (js_value, realm) = this_object(vm, T::wrapper_class(), T::NAME, "keys", SecurityCheckType::Method)?;

    // 4. Return a newly created default iterator object for definition, with jsValue as its target, "key" as its kind,
    //    and index set to 0.
    Ok(CallContext::new(vm, realm).with_brand(|cx| create_default_iterator::<T>(cx, js_value, IterationKind::Key)))
}

/// The steps of the "values" method of the interface prototype object,
/// https://webidl.spec.whatwg.org/#define-the-iteration-methods
pub(crate) fn values<T: DefaultIteratorClasses>(vm: &Vm) -> ThrowCompletionOr<Value> {
    // 1. Let jsValue be ? ToObject(this value).
    // 2. If jsValue is a platform object, then perform a security check, passing jsValue, "values", and "method".
    // 3. If jsValue does not implement definition, then throw a TypeError.
    let (js_value, realm) = this_object(vm, T::wrapper_class(), T::NAME, "values", SecurityCheckType::Method)?;

    // 4. Return a newly created default iterator object for definition, with jsValue as its target, "value" as its
    //    kind, and index set to 0.
    Ok(CallContext::new(vm, realm).with_brand(|cx| create_default_iterator::<T>(cx, js_value, IterationKind::Value)))
}

/// The steps of the "forEach" method of the interface prototype object,
/// https://webidl.spec.whatwg.org/#define-the-iteration-methods
pub(crate) fn for_each<T: DefaultIteratorClasses>(vm: &Vm) -> ThrowCompletionOr<Value> {
    let callback = vm.argument(0);
    let this_arg = vm.argument(1);

    // 1. Let jsValue be ? ToObject(this value).
    // 2. If jsValue is a platform object, then perform a security check, passing jsValue, "forEach", and "method".
    // 3. If jsValue does not implement definition, then throw a TypeError.
    let (js_value, realm) = this_object(vm, T::wrapper_class(), T::NAME, "forEach", SecurityCheckType::Method)?;
    let cx = CallContext::new(vm, realm);

    // 4. Let idlCallback be callback, converted to a Function.
    if !callback.is_function() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&callback]);
    }

    // 5. Let idlObject be the IDL interface type value that represents a reference to jsValue.
    let idl_object = cx.with_brand(|cx| T::iteration_target(cx, js_value, IterationKind::KeyAndValue));

    // 6. Let pairs be idlObject's list of value pairs to iterate over.
    // 7. Let i be 0.
    let mut i = 0;

    // 8. While i < pairs's size:
    loop {
        // NB: The pairs are read once per step, since some interfaces compute them on each read. The borrow ends
        //     before the callback runs, as the callback may change them.
        let (key, value) = {
            let pairs = T::value_pairs_to_iterate_over(&idl_object);
            if i >= pairs.len() {
                break;
            }

            // 1. Let pair be pairs[i].
            pairs[i].clone()
        };

        // 2. Invoke idlCallback with « pair's value, pair's key, idlObject » and with thisArg as the callback this
        //    value.
        let value = cx.with_brand(|cx| value.to_js(cx))?;
        let key = cx.with_brand(|cx| key.to_js(cx))?;
        call(vm, callback, this_arg, &[value, key, Value::from_object(js_value)])?;

        // 3. Set pairs to idlObject's current list of value pairs to iterate over. (It might have changed.)
        // 4. Set i to i + 1.
        i += 1;
    }

    Ok(Value::UNDEFINED)
}
