/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;

use crate::bytecode::executable::StaticPropertyLookupCacheSite;
use crate::bytecode::property_access::get_own_property_without_side_effects;
use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::array::Array;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::iterator::{BuiltinIteratorNext, BuiltinIteratorStep};
use crate::runtime::map::{ConstIterator, Map};
use crate::runtime::map_prototype::MapPrototype;
use crate::runtime::object::{
    MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, PropertyKind, define_object_class,
};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints::{inherits_without_own_properties, maps_are_iterated_with_builtin_iterators};

/// Returns true if iterating a Map with iterator_method cannot be observed: iterator_method is this realm's original
/// Map.prototype.entries, and %MapIteratorPrototype%.next is still the original data property. Walking the Map's
/// storage with a live map::ConstIterator then produces the same entries as the iterator protocol.
pub fn map_iteration_is_unobservable(vm: &Vm, realm: Gc<Realm>, iterator_method: Gc<FunctionObject>) -> bool {
    let map_prototype = realm
        .intrinsics()
        .map_prototype(vm)
        .downcast::<MapPrototype>()
        .expect("%Map.prototype% is a MapPrototype");
    if iterator_method != map_prototype.entries_function() {
        return false;
    }

    // NB: Inspect the intrinsic prototype's own property without invoking it. An accessor or a replacement method
    //     is observable, so it makes the caller take the generic path.
    let next_method = get_own_property_without_side_effects(
        &realm.intrinsics().map_iterator_prototype(),
        &NAMES.next,
        vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::MapIterationIsUnobservableNextMethod),
    );
    next_method.is_function() && {
        let next_function = next_method.as_function();
        next_function.as_native_function().is_some()
            && next_function.realm() == Some(realm)
            && next_function.is_map_prototype_next_builtin()
    }
}

#[repr(C)]
#[derive(Trace)]
pub struct MapIterator {
    base: Object,
    map: Gc<Map>,
    done: Cell<bool>,
    #[gc(untraced)]
    iteration_kind: PropertyKind,
    iterator: ConstIterator,
}

define_object_class!(MapIterator, extends: [Object], methods: {
    as_builtin_iterator_if_next_is_not_redefined: MapIterator::as_builtin_iterator_if_next_is_not_redefined,
    ..ORDINARY_OBJECT_METHODS
});

impl MapIterator {
    /// The Map iterator that GetIterator gets for `value` without running any code, whose next method is the builtin
    /// %MapIteratorPrototype%.next of `realm`: a new iterator of the entries of a Map that inherits from %Map.prototype%
    /// of the realm without an own @@iterator, as %Map.prototype.entries% makes it, or a Map iterator that inherits from
    /// %MapIteratorPrototype% without an own @@iterator or `next`, which %IteratorPrototype%[@@iterator] returns (see
    /// `realm_watchpoints::maps_are_iterated_with_builtin_iterators()`). None for other values.
    pub fn get_iterator_without_running_code(vm: &Vm, realm: Gc<Realm>, value: Value) -> Option<Gc<MapIterator>> {
        if !value.is_object() {
            return None;
        }
        let object = value.as_object();
        let iterator_key = PropertyKey::from(vm.well_known_symbols().iterator);
        if let Some(map) = object.downcast::<Map>() {
            let map_prototype = realm.intrinsics().map_prototype(vm);
            return (inherits_without_own_properties(object, map_prototype, &[&iterator_key])
                && maps_are_iterated_with_builtin_iterators(vm, realm))
            .then(|| MapIterator::create(vm, realm, map, PropertyKind::KeyAndValue));
        }
        let iterator = object.downcast::<MapIterator>()?;
        let iterator_prototype = realm.intrinsics().map_iterator_prototype();
        (inherits_without_own_properties(object, iterator_prototype, &[&iterator_key, &NAMES.next])
            && maps_are_iterated_with_builtin_iterators(vm, realm))
        .then_some(iterator)
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>, map: Gc<Map>, iteration_kind: PropertyKind) -> Gc<MapIterator> {
        realm.create_object(vm, |_| MapIterator {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.intrinsics().map_iterator_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            map,
            done: Cell::new(false),
            iteration_kind,
            iterator: map.begin(),
        })
    }

    fn as_builtin_iterator_if_next_is_not_redefined(_: &Object, next_method: Value) -> Option<BuiltinIteratorNext> {
        // NB: Only functions are native functions, so this only needs to look at functions.
        if next_method.is_function() {
            let next_function = next_method.as_function();
            if next_function.as_native_function().is_some() && next_function.is_map_prototype_next_builtin() {
                return Some(MapIterator::builtin_next);
            }
        }
        None
    }

    fn builtin_next(object: &Object, vm: &Vm) -> ThrowCompletionOr<BuiltinIteratorStep> {
        let mut done = false;
        let mut value = Value::UNDEFINED;
        object
            .as_gc()
            .downcast::<MapIterator>()
            .expect("the builtin step of a MapIterator steps a MapIterator")
            .next(vm, &mut done, &mut value)?;
        Ok(BuiltinIteratorStep::from_done_and_value(done, value))
    }

    #[allow(
        clippy::unnecessary_wraps,
        reason = "the step of a builtin iterator can throw for other iterators"
    )]
    pub fn next(&self, vm: &Vm, done: &mut bool, value: &mut Value) -> ThrowCompletionOr<()> {
        let Some(step) = self.step(vm) else {
            *done = true;
            *value = Value::UNDEFINED;
            return Ok(());
        };
        *value = step;
        Ok(())
    }

    /// The value of the next step, or None where the iterator is done or has no entry left, which makes it done. JIT
    /// code steps iterators with this too.
    #[inline]
    pub fn step(&self, vm: &Vm) -> Option<Value> {
        if self.done.get() {
            return None;
        }
        if self.iterator.is_end() {
            self.done.set(true);
            return None;
        }

        let entry = self.iterator.current();
        self.iterator.advance();
        if self.iteration_kind == PropertyKind::Key {
            return Some(entry.key);
        }
        if self.iteration_kind == PropertyKind::Value {
            return Some(entry.value);
        }

        let realm = vm.current_realm().expect("an iterator steps in a realm");
        Some(Value::from_object(Array::create_from(
            vm,
            realm,
            &[entry.key, entry.value],
        )))
    }
}
