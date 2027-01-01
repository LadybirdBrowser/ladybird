/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::NullableMember;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::array::Array;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::map::{Map, Position};
use crate::runtime::object::{IterationKind, MayInterfereWithIndexedPropertyAccess, PropertyKind};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints::{inherits_without_own_properties, maps_are_iterated_with_builtin_iterators};

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "MapIterator")]
pub struct MapIterator {
    base: Object,
    #[snapshot("[[IteratedMap]]")]
    map: NullableMember<Map>,
    #[gc(untraced)]
    #[snapshot("[[MapIterationKind]]")]
    iteration_kind: IterationKind,
    #[snapshot("[[MapNextIndex]]")]
    position: Position,
}

define_cell!(MapIterator, Object, extends: [Object]);

impl MapIterator {
    /// Whether GetIterator on the map gets the entries iterator of this realm
    /// and its builtin next method without calling any user code.
    fn uses_builtin_entries(vm: &Vm, realm: Gc<Realm>, map: Gc<Map>) -> bool {
        let map_prototype = realm.intrinsics().map_prototype(vm);
        let iterator_key = PropertyKey::from(vm.well_known_symbols().iterator);
        inherits_without_own_properties(map.upcast(), map_prototype, &[&iterator_key])
            && maps_are_iterated_with_builtin_iterators(vm, realm)
    }

    /// Consume a Map or an iterator of one without running user code.
    /// Only commit the visible iterator to its done state on success.
    pub(super) fn try_consume<R>(
        vm: &Vm,
        realm: Gc<Realm>,
        object: Gc<Object>,
        collect: impl FnOnce(Gc<Map>, PropertyKind, u64) -> Option<R>,
    ) -> Option<R> {
        if let Some(map) = object.downcast::<Map>() {
            if !Self::uses_builtin_entries(vm, realm, map) {
                return None;
            }
            return collect(map, PropertyKind::KeyAndValue, 0);
        }
        let iterator = Self::get_iterator_without_running_code(vm, realm, Value::from_object(object))?;
        iterator.try_consume_remaining(collect)
    }

    pub(super) fn try_consume_remaining<R>(
        &self,
        collect: impl FnOnce(Gc<Map>, PropertyKind, u64) -> Option<R>,
    ) -> Option<R> {
        let result = collect(
            self.map.get()?,
            self.iteration_kind.0,
            self.position.next_insertion_id(),
        )?;
        self.map.set(None);
        Some(result)
    }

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
        if let Some(map) = object.downcast::<Map>() {
            return Self::uses_builtin_entries(vm, realm, map)
                .then(|| MapIterator::create(vm, realm, map, PropertyKind::KeyAndValue));
        }
        let iterator = object.downcast::<MapIterator>()?;
        let iterator_key = PropertyKey::from(vm.well_known_symbols().iterator);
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
            map: NullableMember::new(Some(map)),
            iteration_kind: IterationKind(iteration_kind),
            position: Position::default(),
        })
    }

    /// The value of the next step, or None where the iterator is done or has no entry left, which makes it done. JIT
    /// code steps iterators with this too.
    #[inline(always)]
    pub fn step(&self, vm: &Vm) -> Option<Value> {
        let Some((key, value)) = self.map.get()?.next_entry(&self.position) else {
            self.map.set(None);
            return None;
        };
        if self.iteration_kind.0 == PropertyKind::Key {
            return Some(key);
        }
        if self.iteration_kind.0 == PropertyKind::Value {
            return Some(value);
        }

        let realm = vm.current_realm().expect("an iterator steps in a realm");
        Some(Value::from_object(Array::create_pair(vm, realm, key, value)))
    }
}
