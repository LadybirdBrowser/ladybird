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
use crate::runtime::function_object::FunctionObject;
use crate::runtime::iterator::BuiltinIteratorNext;
use crate::runtime::object::{
    MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, PropertyKind, define_object_class,
};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints::{inherits_without_own_properties, sets_are_iterated_with_builtin_iterators};
use crate::runtime::set::{ConstIterator, Set};
use crate::runtime::set_prototype::SetPrototype;

/// Returns true if iterating a Set with iterator_method cannot be observed: iterator_method is this realm's original
/// Set.prototype.values, and %SetIteratorPrototype%.next is still the original data property. Walking the Set's
/// storage with a live set::ConstIterator then produces the same values as the iterator protocol.
pub fn set_iteration_is_unobservable(vm: &Vm, realm: Gc<Realm>, iterator_method: Gc<FunctionObject>) -> bool {
    let set_prototype = realm
        .intrinsics()
        .set_prototype(vm)
        .downcast::<SetPrototype>()
        .expect("%Set.prototype% is a SetPrototype");
    if iterator_method != set_prototype.values_function(vm) {
        return false;
    }

    // NB: Inspect the intrinsic prototype's own property without invoking it. An accessor or a replacement method
    //     is observable, so it makes the caller take the generic path.
    let next_method = get_own_property_without_side_effects(
        vm,
        &realm.intrinsics().set_iterator_prototype(),
        &NAMES.next,
        vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::SetIterationIsUnobservableNextMethod),
    );
    next_method.is_function() && {
        let next_function = next_method.as_function();
        next_function.as_native_function().is_some() && next_function.is_set_prototype_next_builtin()
    }
}

#[repr(C)]
#[derive(Trace)]
pub struct SetIterator {
    base: Object,
    set: Gc<Set>,
    done: Cell<bool>,
    #[gc(untraced)]
    iteration_kind: PropertyKind,
    iterator: ConstIterator,
}

define_object_class!(SetIterator, extends: [Object], methods: {
    as_builtin_iterator_if_next_is_not_redefined: SetIterator::as_builtin_iterator_if_next_is_not_redefined,
    ..ORDINARY_OBJECT_METHODS
});

impl SetIterator {
    /// Whether GetIterator on the set gets the values iterator of this realm
    /// and its builtin next method without calling any user code.
    fn uses_builtin_values(vm: &Vm, realm: Gc<Realm>, set: Gc<Set>) -> bool {
        let set_prototype = realm.intrinsics().set_prototype(vm);
        let iterator_key = PropertyKey::from(vm.well_known_symbols().iterator);
        inherits_without_own_properties(set.upcast(), set_prototype, &[&iterator_key])
            && sets_are_iterated_with_builtin_iterators(vm, realm)
    }

    /// Consume a Set or an iterator of one without running user code.
    /// Only commit the visible iterator to its done state on success.
    pub(super) fn try_consume<R>(
        vm: &Vm,
        realm: Gc<Realm>,
        object: Gc<Object>,
        collect: impl FnOnce(Gc<Set>, PropertyKind, u64) -> Option<R>,
    ) -> Option<R> {
        if let Some(set) = object.downcast::<Set>() {
            if !Self::uses_builtin_values(vm, realm, set) {
                return None;
            }
            return collect(set, PropertyKind::Value, 0);
        }
        let iterator = Self::get_iterator_without_running_code(vm, realm, Value::from_object(object))?;
        if iterator.done.get() {
            return None;
        }
        let result = collect(
            iterator.set,
            iterator.iteration_kind,
            iterator.iterator.next_insertion_id(),
        )?;
        iterator.done.set(true);
        Some(result)
    }

    /// The Set iterator that GetIterator gets for `value` without running any code, whose next method is the builtin
    /// %SetIteratorPrototype%.next of `realm`: a new iterator of the values of a Set that inherits from %Set.prototype%
    /// of the realm without an own @@iterator, as %Set.prototype.values% makes it, or a Set iterator that inherits from
    /// %SetIteratorPrototype% without an own @@iterator or `next`, which %IteratorPrototype%[@@iterator] returns (see
    /// `realm_watchpoints::sets_are_iterated_with_builtin_iterators()`). None for other values.
    pub fn get_iterator_without_running_code(vm: &Vm, realm: Gc<Realm>, value: Value) -> Option<Gc<SetIterator>> {
        if !value.is_object() {
            return None;
        }
        let object = value.as_object();
        if let Some(set) = object.downcast::<Set>() {
            return Self::uses_builtin_values(vm, realm, set)
                .then(|| SetIterator::create(vm, realm, set, PropertyKind::Value));
        }
        let iterator = object.downcast::<SetIterator>()?;
        let iterator_key = PropertyKey::from(vm.well_known_symbols().iterator);
        let iterator_prototype = realm.intrinsics().set_iterator_prototype();
        (inherits_without_own_properties(object, iterator_prototype, &[&iterator_key, &NAMES.next])
            && sets_are_iterated_with_builtin_iterators(vm, realm))
        .then_some(iterator)
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>, set: Gc<Set>, iteration_kind: PropertyKind) -> Gc<SetIterator> {
        realm.create_object(vm, |_| SetIterator {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.intrinsics().set_iterator_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            set,
            done: Cell::new(false),
            iteration_kind,
            iterator: set.begin(),
        })
    }

    fn as_builtin_iterator_if_next_is_not_redefined(_: &Object, next_method: Value) -> Option<BuiltinIteratorNext> {
        if next_method.is_function() {
            let next_function = next_method.as_function();
            if next_function.as_native_function().is_some() && next_function.is_set_prototype_next_builtin() {
                return Some(|object, vm| {
                    let iterator = object
                        .as_gc()
                        .downcast::<SetIterator>()
                        .expect("the builtin step of a SetIterator steps a SetIterator");
                    Ok(iterator.step(vm).into())
                });
            }
        }
        None
    }

    /// The value of the next step, or None where the iterator is done or has no value left, which makes it done. JIT
    /// code steps iterators with this too.
    #[inline(always)]
    pub fn step(&self, vm: &Vm) -> Option<Value> {
        if self.done.get() {
            return None;
        }
        if self.iterator.is_end() {
            self.done.set(true);
            return None;
        }

        assert!(self.iteration_kind != PropertyKind::Key);

        let value = self.iterator.current();
        self.iterator.advance();
        if self.iteration_kind == PropertyKind::Value {
            return Some(value);
        }

        let realm = vm.current_realm().expect("an iterator steps in a realm");
        Some(Value::from_object(Array::create_pair(vm, realm, value, value)))
    }
}
