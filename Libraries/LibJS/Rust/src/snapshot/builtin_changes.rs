/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What scripts changed about the objects that every realm has.

use std::collections::HashSet;

use libsnapshot_rust::{Field, Kind, Refusal, Snapshot, SnapshotField, Wire};

use super::builtins::{Builtins, describe_way, object_of};
use super::kinds::header;
use super::loader::next_cell;
use super::object::{
    named_keys, read_length, read_property, wire_of_length, wire_of_property, write_length, write_property,
};
use super::{RealmLoader, RealmWriter, expect};
use crate::console::SavedConsole;
use crate::gc::defer_gc::Deferred;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::runtime::array::Array;
use crate::runtime::console_object::ConsoleObject;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::regexp_constructor::RegExpConstructor;
use crate::runtime::regexp_legacy_static_properties::SavedLegacyStaticProperties;
use crate::runtime::value::same_value;

impl<'a> Builtins<'a> {
    /// The built-in objects that scripts changed.
    pub fn changed_objects(&self) -> impl Iterator<Item = Gc<Object>> {
        let objects = self.objects.iter().filter_map(|object| object.in_realm);
        objects.filter(|&object| !self.changes_of(object).is_empty())
    }

    fn is_same_object(&self, object: Option<Gc<Object>>, new_object: Option<Gc<Object>>) -> bool {
        match (object, new_object) {
            (Some(object), Some(new_object)) => self
                .of_realm
                .get(&object)
                .is_some_and(|&index| self.objects[index as usize].in_new_realm == new_object),
            (None, None) => true,
            _ => false,
        }
    }

    fn is_same_property(&self, object: Gc<Object>, new_object: Gc<Object>, key: &PropertyKey) -> bool {
        let (Some(property), Some(new_property)) = (object.stored_property(key), new_object.stored_property(key))
        else {
            return false;
        };
        if property.attributes != new_property.attributes {
            return false;
        }
        let (value, new_value) = (property.value, new_property.value);
        if !value.is_accessor() {
            return match value.is_object() && new_value.is_object() {
                true => self.is_same_object(Some(value.as_object()), Some(new_value.as_object())),
                false => !new_value.is_accessor() && same_value(value, new_value),
            };
        }
        let accessor = value.as_accessor();
        // NB: Nothing asked for it yet. So it is the one that it was from the start, and the place of any value is taken
        //     by such an accessor as well.
        if accessor.is_shared() {
            return true;
        }
        if !new_value.is_accessor() {
            return false;
        }
        let new_accessor = new_value.as_accessor();
        let is_same = |function: Option<Gc<_>>, new_function: Option<Gc<_>>| {
            (function.is_none() && accessor.has_unmade_functions())
                || self.is_same_object(function.map(Gc::upcast), new_function.map(Gc::upcast))
        };
        is_same(accessor.getter_if_made(), new_accessor.getter_if_made())
            && is_same(accessor.setter_if_made(), new_accessor.setter_if_made())
    }

    /// The properties whose values the file has.
    pub fn keys_to_define(&self, object: Gc<Object>) -> Deferred<'a, Vec<PropertyKey>> {
        self.changes_of(object).defined
    }

    fn changes_of(&self, object: Gc<Object>) -> Changes<'a> {
        let new_object = self.objects[self.of_realm[&object] as usize].in_new_realm;
        let (keys, new_keys) = (
            named_keys(self.defer_gc, &object),
            named_keys(self.defer_gc, &new_object),
        );
        let key_set: HashSet<_> = keys.iter().collect();
        let (kept, deleted): (Vec<&PropertyKey>, Vec<_>) = new_keys.iter().partition(|key| key_set.contains(key));
        // NB: The order of the keys is that of their creation. Where it is another one, they have to be created again.
        let count_in_order = kept
            .iter()
            .zip(keys.iter())
            .take_while(|(one, other)| *one == other)
            .count();
        let deleted = deleted.into_iter().chain(kept[count_in_order..].iter().copied());
        let (in_order, created) = keys.split_at(count_in_order);
        let is_changed = |key: &&PropertyKey| !self.is_same_property(object, new_object, key);
        let indices = object.indexed_indices().into_iter().map(PropertyKey::from);
        let defined = indices
            .chain(in_order.iter().filter(is_changed).cloned())
            .chain(created.iter().cloned());
        Changes {
            has_other_prototype: !self.is_same_object(object.prototype(), new_object.prototype()),
            is_no_longer_extensible: new_object.extensible() && !object.extensible(),
            defined: self.defer_gc.cover(defined.collect()),
            deleted: self.defer_gc.cover(deleted.cloned().collect()),
            length: object
                .downcast::<Array>()
                .filter(|array| array.indexed_array_like_size() != 0 || !array.has_writable_array_length()),
            slots: Slots::of(object),
        }
    }
}

struct Changes<'a> {
    has_other_prototype: bool,
    is_no_longer_extensible: bool,
    /// This comes before `defined`, which can have the same keys.
    deleted: Deferred<'a, Vec<PropertyKey>>,
    defined: Deferred<'a, Vec<PropertyKey>>,
    length: Option<Gc<Array>>,
    slots: Option<Slots>,
}

impl Changes<'_> {
    fn is_empty(&self) -> bool {
        !self.has_other_prototype
            && !self.is_no_longer_extensible
            && self.deleted.is_empty()
            && self.defined.is_empty()
            && self.length.is_none()
            && self.slots.is_none()
    }
}

/// What a built-in object has besides its properties. The functions that %Map.prototype% and %Set.prototype% remember are
/// not here, as the realm that a page is loaded into has them too.
#[derive(Snapshot)]
enum Slots {
    #[snapshot("console")]
    Console(SavedConsole),
    #[snapshot("%RegExp%")]
    RegExp(SavedLegacyStaticProperties),
}

impl Slots {
    /// None if they are as they are in a new realm.
    fn of(object: Gc<Object>) -> Option<Self> {
        if let Some(console) = object.downcast::<ConsoleObject>() {
            return console.console().saved().map(Self::Console);
        }
        let constructor = object.downcast::<RegExpConstructor>()?;
        constructor.legacy_static_properties().saved().map(Self::RegExp)
    }

    fn load(self, object: Gc<Object>) -> Result<(), Refusal> {
        let other_object = || Refusal::damaged("a built-in object has the slots of another one");
        match self {
            Self::Console(saved) => {
                let console = object.downcast::<ConsoleObject>().ok_or_else(other_object)?;
                console.console().load(saved)
            }
            Self::RegExp(saved) => {
                let constructor = object.downcast::<RegExpConstructor>().ok_or_else(other_object)?;
                constructor.legacy_static_properties().load(saved)
            }
        }
    }
}

pub static BUILTIN: Kind = Kind {
    name: "BuiltIn",
    fields: || {
        vec![
            Field::new("new [[Prototype]]", Wire::optional(Wire::optional(Wire::Reference))),
            Field::new("is no longer extensible", Wire::Boolean),
            Field::new("deleted", Wire::list(PropertyKey::wire())),
            Field::new("defined", Wire::list(wire_of_property())),
            Field::new("new length", Wire::optional(wire_of_length())),
            Field::new("slots", Option::<Slots>::wire()),
        ]
    },
    write: |cell, writer| {
        let (context, object) = (RealmWriter::of(writer), object_of(header(cell)));
        let changes = context.builtins.borrow().changes_of(object);
        writer.name_cell(|| {
            let (root, steps) = context.builtins.borrow().way_to(object);
            describe_way(root, &steps)
        });
        writer.enter_field("[[Prototype]]");
        changes.has_other_prototype.then(|| object.prototype()).write(writer);
        writer.write_boolean(changes.is_no_longer_extensible);
        writer.write_unsigned(changes.deleted.len() as u64);
        for key in changes.deleted.iter() {
            key.write(writer);
        }
        writer.write_unsigned(changes.defined.len() as u64);
        for key in changes.defined.iter() {
            write_property(&object, key, writer);
        }
        writer.write_boolean(changes.length.is_some());
        if let Some(array) = changes.length {
            write_length(&array, writer);
        }
        writer.enter_field("slots");
        changes.slots.write(writer);
    },
    holds_weakly: false,
    make: |loader| next_cell(loader, &BUILTIN),
    read: |cell, loader| {
        let (context, object) = (RealmLoader::of(loader), object_of(header(cell)));
        let vm = context.vm;
        if let Some(prototype) = Option::<Option<Gc<Object>>>::read(loader)? {
            context.set_prototype_in_the_end(object, prototype);
        }
        let is_no_longer_extensible = loader.read_boolean()?;
        for _ in 0..loader.read_count()? {
            let key = PropertyKey::read(loader)?;
            expect(object.storage_has(&key), "scripts deleted a property that is not there")?;
            object.storage_delete(vm, &key);
        }
        for _ in 0..loader.read_count()? {
            let (key, property) = read_property(loader)?;
            object.storage_set(vm, &key, property);
        }
        if loader.read_boolean()? {
            let array = object.downcast::<Array>();
            let array = array.ok_or_else(|| Refusal::damaged("an object that is no array has a length"))?;
            read_length(&array, loader)?;
        }
        if let Some(slots) = Option::<Slots>::read(loader)? {
            slots.load(object)?;
        }
        if is_no_longer_extensible {
            object.set_non_extensible(vm);
        }
        Ok(())
    },
    after_load: |_, _| Ok(()),
};
