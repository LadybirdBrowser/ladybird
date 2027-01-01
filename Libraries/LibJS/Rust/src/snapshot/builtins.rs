/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects that every realm has, such as `Math` and `Array.prototype`.
//!
//! The loading process makes them with its own realm, so the file has only the way to each that something refers to, and
//! what scripts changed about them, which is in `builtin_changes`. To see that, the writer walks the realm and a new one
//! side by side. So nothing here lists what the properties of a built-in object are.
//!
//! A realm makes most of its functions when something first asks for them. Those that nothing asked for are as new, so
//! the writer makes those of the new realm, and hardly any of the page, which would grow by them as it is saved.

use core::any::TypeId;
use core::cmp::Reverse;
use core::ptr;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use ak::Utf16FlyString;
use foldhash::fast::RandomState;
use libsnapshot_rust::Refusal;
use libsnapshot_rust::stream::{ByteReader, ByteWriter};

use super::builtin_changes::BUILTIN;
use super::embedder::{EmbedderWithPage, HiddenObject, MayBeMade};
use super::fields::describe_key;
use super::kinds::KindWithHead;
use super::object::named_keys;
use super::{RealmLoader, RealmWriter};
use crate::gc::class::{Class, class_of};
use crate::gc::class_id::ClassId;
use crate::gc::defer_gc::{DeferGc, Deferred};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::object::Object;
use crate::layout::realm::Realm;
use crate::runtime::native_function::NativeFunction;
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::symbol::WellKnownSymbol;
use crate::source_code::SourceCode;

/// A step from one built-in object to another.
#[derive(Clone, PartialEq, Eq)]
pub enum Step {
    Value(PropertyKey),
    Getter(PropertyKey),
    Setter(PropertyKey),
    Prototype,
}

/// The first way to an object that a walk over a new realm finds.
#[derive(Clone)]
enum Way {
    /// The global object, an intrinsic by the name of its slot, or a hidden object of the embedder.
    Root(&'static str),
    From(u32, Step),
}

const GLOBAL_OBJECT: &str = "globalThis";

pub struct BuiltinObject {
    way: Way,
    pub in_new_realm: Gc<Object>,
    /// None if the realm has not made it yet, or if scripts took it away from where it was.
    pub in_realm: Option<Gc<Object>>,
}

/// What is the same about a built-in object in every realm. Scripts can change all else about one.
#[derive(PartialEq, Eq, Hash)]
struct Sort {
    /// NB: The host objects of an embedder have classes that share an ID.
    class: *const Class,
    code: Code,
}

/// What a function of the engine runs, as far as its class does not say it.
#[derive(PartialEq, Eq, Hash)]
enum Code {
    None,
    Native {
        index: u32,
        type_of_steps: Option<TypeId>,
        initial_name: Option<Utf16FlyString>,
    },
    JavaScript {
        /// Realms share the source of each file with functions of theirs.
        file: *const SourceCode,
        name: Utf16FlyString,
    },
}

impl Sort {
    fn of(object: Gc<Object>) -> Self {
        let code = if let Some(function) = object.downcast::<NativeJavaScriptBackedFunction>() {
            let shared_data = function.shared_data();
            Code::JavaScript {
                file: shared_data.source_code().map_or(ptr::null(), |file| Rc::as_ptr(&file)),
                name: shared_data.name(),
            }
        } else if let Some(function) = object.downcast::<NativeFunction>() {
            Code::Native {
                index: function.raw_native_function_index.get(),
                type_of_steps: NativeFunction::type_of_steps(&object),
                initial_name: function.initial_name(),
            }
        } else {
            Code::None
        };
        Self {
            class: class_of(object),
            code,
        }
    }
}

pub struct Builtins<'a> {
    vm: &'a Vm,
    pub defer_gc: &'a DeferGc<'a>,
    realm: Gc<Realm>,
    pub objects: Deferred<'a, Vec<BuiltinObject>>,
    of_sort: HashMap<Sort, Vec<u32>, RandomState>,
    of_new_realm: Deferred<'a, HashMap<Gc<Object>, u32, RandomState>>,
    pub of_realm: Deferred<'a, HashMap<Gc<Object>, u32, RandomState>>,
}

impl<'a> Builtins<'a> {
    /// Finds the built-in objects of `realm` that it has by now, by comparing it with `new_realm`, which no script ran
    /// in.
    pub fn compare(
        vm: &'a Vm,
        defer_gc: &'a DeferGc<'a>,
        realm: Gc<Realm>,
        new_realm: Gc<Realm>,
        embedder: Option<EmbedderWithPage>,
    ) -> Self {
        let mut builtins = Self {
            vm,
            defer_gc,
            realm,
            objects: defer_gc.cover(Vec::new()),
            of_sort: HashMap::default(),
            of_new_realm: defer_gc.cover(HashMap::default()),
            of_realm: defer_gc.cover(HashMap::default()),
        };
        let mut hidden_objects = defer_gc.cover(Vec::new());
        for &HiddenObject { name, find } in hidden_objects_of(embedder) {
            if let Some(object) = find(vm, realm, MayBeMade::No)
                && let Some(new_object) = find(vm, new_realm, MayBeMade::Yes)
            {
                hidden_objects.push((name, object, new_object));
            }
        }
        let mut steps = defer_gc.cover(Vec::new());
        let new_hidden_objects = hidden_objects.iter().map(|&(name, _, object)| (name, object));
        builtins.walk(new_realm, new_hidden_objects, &mut steps);

        builtins.pair(0, realm.global_object());
        for &(_, object, new_object) in hidden_objects.iter() {
            builtins.pair(builtins.of_new_realm[&new_object], object);
        }
        let mut new_intrinsics = defer_gc.cover(Vec::new());
        new_realm
            .intrinsics()
            .for_each_slot(|_, object| new_intrinsics.push(object));
        let mut intrinsics = defer_gc.cover(Vec::new());
        realm.intrinsics().for_each_slot(|_, object| intrinsics.push(object));
        for (object, new_object) in intrinsics.iter().zip(new_intrinsics.iter()) {
            if let (Some(object), Some(new_object)) = (*object, *new_object)
                && let Some(&index) = builtins.of_new_realm.get(&new_object)
            {
                builtins.pair(index, object);
            }
        }
        builtins.pair_along(&steps);
        while builtins.make_values_to_define() {
            builtins.pair_along(&steps);
        }
        builtins
    }

    /// Pairs what the same steps lead to in both realms.
    fn pair_along(&mut self, steps: &[(u32, Step, u32)]) {
        // NB: An object that scripts took away from one place may still be in another.
        loop {
            let count = self.of_realm.len();
            for (from, step, to) in steps {
                if let Some(from) = self.objects[*from as usize].in_realm
                    && let Some(object) = object_after(from, step)
                {
                    self.pair(*to, object);
                }
            }
            if self.of_realm.len() == count {
                return;
            }
        }
    }

    /// Makes the values that nothing asked for yet of properties that the file has to define. That happens if only the
    /// order of the properties is another one. False if there are none.
    fn make_values_to_define(&self) -> bool {
        let mut has_made_any = false;
        for object in self.objects.iter().filter_map(|object| object.in_realm) {
            for key in self.keys_to_define(object).iter() {
                let value = object.stored_property(key).expect("the object has the property").value;
                if value.is_accessor() && value.as_accessor().has_unmade_functions() {
                    make_value(self.vm, object, key);
                    has_made_any = true;
                }
            }
        }
        has_made_any
    }

    /// Finds all objects of a new realm, and the steps between them.
    fn walk(
        &mut self,
        realm: Gc<Realm>,
        hidden_objects: impl Iterator<Item = (&'static str, Gc<Object>)>,
        steps: &mut Vec<(u32, Step, u32)>,
    ) {
        self.add(realm.global_object(), Way::Root(GLOBAL_OBJECT));
        let mut next = self.walk_from(0, steps);
        // NB: Some objects are in no property of another one, like the prototype of the iterators of arrays.
        let mut roots = self.defer_gc.cover(Vec::new());
        realm.intrinsics().for_each_slot(|name, object| {
            if let Some(object) = object
                && !is_out_of_reach_of_scripts(name)
            {
                roots.push((name, object));
            }
        });
        roots.extend(hidden_objects);
        for &(name, object) in roots.iter() {
            if !self.of_new_realm.contains_key(&object) {
                self.add(object, Way::Root(name));
                next = self.walk_from(next, steps);
            }
        }
    }

    /// Goes on with the object at `next`, and returns where the next walk starts.
    fn walk_from(&mut self, mut next: usize, steps: &mut Vec<(u32, Step, u32)>) -> usize {
        // NB: Prototypes come last, so that an object is called `Function.prototype` and not `Object.[[Prototype]]`.
        let mut prototypes = self.defer_gc.cover(VecDeque::new());
        loop {
            while let Some(object) = self.objects.get(next).map(|object| object.in_new_realm) {
                let from = next as u32;
                for key in named_keys(self.defer_gc, &object).iter() {
                    let property = object.storage_get(self.vm, key).expect("the object has the property");
                    if property.value.is_object() {
                        self.step(from, Step::Value(key.clone()), property.value.as_object(), steps);
                    } else if property.value.is_accessor() {
                        let offset = property.property_offset.expect("the property has a name");
                        let accessor = object.own_accessor(self.vm, offset);
                        if let Some(getter) = accessor.getter(self.vm) {
                            self.step(from, Step::Getter(key.clone()), getter.upcast(), steps);
                        }
                        if let Some(setter) = accessor.setter(self.vm) {
                            self.step(from, Step::Setter(key.clone()), setter.upcast(), steps);
                        }
                    }
                }
                prototypes.extend(object.prototype().map(|prototype| (from, prototype)));
                next += 1;
            }
            let Some((from, prototype)) = prototypes.pop_front() else {
                return next;
            };
            self.step(from, Step::Prototype, prototype, steps);
        }
    }

    fn step(&mut self, from: u32, step: Step, to: Gc<Object>, steps: &mut Vec<(u32, Step, u32)>) {
        let index = match self.of_new_realm.get(&to) {
            Some(&index) => index,
            None => self.add(to, Way::From(from, step.clone())),
        };
        steps.push((from, step, index));
    }

    fn add(&mut self, in_new_realm: Gc<Object>, way: Way) -> u32 {
        let index = self.objects.len() as u32;
        self.of_sort.entry(Sort::of(in_new_realm)).or_default().push(index);
        self.objects.push(BuiltinObject {
            way,
            in_new_realm,
            in_realm: None,
        });
        self.of_new_realm.insert(in_new_realm, index);
        index
    }

    /// Takes `object` for the built-in object at `index` if it can be that one.
    fn pair(&mut self, index: u32, object: Gc<Object>) {
        let builtin = &mut self.objects[index as usize];
        if builtin.in_realm.is_none()
            && is_same_sort(object, builtin.in_new_realm)
            && !self.of_realm.contains_key(&object)
        {
            builtin.in_realm = Some(object);
            self.of_realm.insert(object, index);
        }
    }

    /// The index of the cell if it is a built-in object.
    pub fn find(&mut self, cell: Gc<CellHeader>) -> Option<u32> {
        let object = cell.downcast::<Object>()?;
        if let Some(&index) = self.of_realm.get(&object) {
            return Some(index);
        }
        if object.downcast::<NativeFunction>()?.realm() != self.realm {
            return None;
        }
        // NB: Scripts took the function away from its place, for example to put one there that calls it. Some places
        //     have a function each that does the same, like `get %Map[Symbol.species]%` and that of %Set%.
        let of_sort = self.of_sort.get(&Sort::of(object))?;
        let lost = of_sort
            .iter()
            .filter_map(|&index| Some((self.has_lost_its_place(index)?, index)));
        let (_, index) = lost.max_by_key(|&(has_lost_its_place, index)| (has_lost_its_place, Reverse(index)))?;
        self.pair(index, object);
        Some(index)
    }

    /// Whether another object, or none, is where the one at `index` was. None if the realm has not made that one yet.
    /// False if nothing tells.
    fn has_lost_its_place(&self, index: u32) -> Option<bool> {
        let object = &self.objects[index as usize];
        if object.in_realm.is_some() {
            return None;
        }
        let Way::From(from, step) = &object.way else {
            return Some(false);
        };
        let Some(from) = self.objects[*from as usize].in_realm else {
            return Some(false);
        };
        (!is_unmade_after(from, step)).then_some(true)
    }

    /// The root and the steps that lead to an object.
    pub fn way_to(&self, object: Gc<Object>) -> (&'static str, Deferred<'a, Vec<Step>>) {
        let mut steps = self.defer_gc.cover(Vec::new());
        let mut index = self.of_realm[&object];
        loop {
            match &self.objects[index as usize].way {
                Way::Root(name) => {
                    steps.reverse();
                    return (name, steps);
                }
                Way::From(from, step) => {
                    steps.push(step.clone());
                    index = *from;
                }
            }
        }
    }
}

/// Where a step leads if it leads to an object that was made already.
fn object_after(object: Gc<Object>, step: &Step) -> Option<Gc<Object>> {
    let (Step::Value(key) | Step::Getter(key) | Step::Setter(key)) = step else {
        return object.prototype();
    };
    let value = object.stored_property(key)?.value;
    match step {
        Step::Value(_) => value.is_object().then(|| value.as_object()),
        _ if !value.is_accessor() => None,
        Step::Getter(_) => value.as_accessor().getter_if_made().map(Gc::upcast),
        _ => value.as_accessor().setter_if_made().map(Gc::upcast),
    }
}

/// Whether nothing has asked yet for what a step leads to.
fn is_unmade_after(object: Gc<Object>, step: &Step) -> bool {
    let (Step::Value(key) | Step::Getter(key) | Step::Setter(key)) = step else {
        return false;
    };
    let value = object.stored_property(key).map(|property| property.value);
    value.filter(|value| value.is_accessor()).is_some_and(|value| {
        let accessor = value.as_accessor();
        accessor.is_shared() || (accessor.has_unmade_functions() && object_after(object, step).is_none())
    })
}

/// Makes what a property has if nothing has asked for it yet.
fn make_value(vm: &Vm, object: Gc<Object>, key: &PropertyKey) {
    let property = object.storage_get(vm, key);
    if let Some(property) = property.filter(|property| property.value.is_accessor())
        && let Some(offset) = property.property_offset
    {
        let accessor = object.own_accessor(vm, offset);
        let _ = (accessor.getter(vm), accessor.setter(vm));
    }
}

/// Whether two objects of two realms can be the same built-in object.
fn is_same_sort(object: Gc<Object>, new_object: Gc<Object>) -> bool {
    class_of(object).id != ClassId::Array && Sort::of(object) == Sort::of(new_object)
}

fn hidden_objects_of(embedder: Option<EmbedderWithPage>) -> &'static [HiddenObject] {
    embedder.map_or(&[], |embedder| embedder.embedder.hidden_objects)
}

/// Whether the intrinsic in a slot with the name is only for the engine itself.
fn is_out_of_reach_of_scripts(name: &str) -> bool {
    name.ends_with("_abstract_operation_function") || name == "default_collator"
}

/// The name of a built-in object, like `%Array.prototype.map%` or `get %Map.prototype.size%`.
pub fn describe_way(root: &str, steps: &[Step]) -> String {
    let (mut prefix, mut name) = ("", root.to_string());
    for step in steps {
        let key = match step {
            Step::Value(key) => describe_key(key),
            Step::Getter(key) => {
                prefix = "get ";
                describe_key(key)
            }
            Step::Setter(key) => {
                prefix = "set ";
                describe_key(key)
            }
            Step::Prototype => ".[[Prototype]]".into(),
        };
        if name == GLOBAL_OBJECT && *step != Step::Prototype {
            name.clear();
        } else if !key.starts_with(['[', '.']) {
            name.push('.');
        }
        name.push_str(&key);
    }
    match name.as_str() {
        GLOBAL_OBJECT => name,
        _ => format!("{prefix}%{name}%"),
    }
}

mod step_tag {
    pub const VALUE: u8 = 0;
    pub const GETTER: u8 = 1;
    pub const SETTER: u8 = 2;
    pub const PROTOTYPE: u8 = 3;
}

fn write_step(step: &Step, context: &RealmWriter<'_>, output: &mut ByteWriter) {
    let (tag, key) = match step {
        Step::Value(key) => (step_tag::VALUE, key),
        Step::Getter(key) => (step_tag::GETTER, key),
        Step::Setter(key) => (step_tag::SETTER, key),
        Step::Prototype => return output.byte(step_tag::PROTOTYPE),
    };
    output.byte(tag);
    output.boolean(key.is_symbol());
    match key.is_symbol() {
        true => {
            let well_known = key.as_symbol().well_known_symbol();
            output.byte(well_known.expect("built-in objects have no other symbols") as u8);
        }
        false => output.unsigned(u64::from(context.number_of_name(key.as_string()))),
    }
}

fn read_step(context: &RealmLoader<'_>, input: &mut ByteReader<'_>) -> Result<Step, Refusal> {
    let tag = input.byte()?;
    if tag == step_tag::PROTOTYPE {
        return Ok(Step::Prototype);
    }
    let key = match input.boolean()? {
        true => {
            let symbol = WellKnownSymbol::ALL.get(usize::from(input.byte()?));
            let symbol = *symbol.ok_or_else(|| Refusal::damaged("there is no such well-known symbol"))?;
            PropertyKey::from(context.vm.well_known_symbols().get(symbol))
        }
        false => PropertyKey::from(context.name(input.index()?)?),
    };
    Ok(match tag {
        step_tag::VALUE => Step::Value(key),
        step_tag::GETTER => Step::Getter(key),
        step_tag::SETTER => Step::Setter(key),
        _ => return Err(Refusal::unknown_choice()),
    })
}

pub fn object_of(cell: Gc<CellHeader>) -> Gc<Object> {
    cell.downcast().expect("built-in cells are objects")
}

/// The head is the way to the object.
pub const BUILTIN_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &BUILTIN,
    write_head: |cell, context, output| {
        let (root, steps) = context.builtins.borrow().way_to(object_of(cell));
        output.name(root);
        output.unsigned(steps.len() as u64);
        for step in steps.iter() {
            write_step(step, context, output);
        }
    },
    make: |context, input| {
        let (vm, realm, root) = (context.vm, context.realm, input.name()?);
        let mut object = (root == GLOBAL_OBJECT).then(|| realm.global_object());
        realm.intrinsics().for_each_slot(|name, intrinsic| {
            if name == root {
                object = intrinsic;
            }
        });
        if let Some(hidden) = hidden_objects_of(context.embedder)
            .iter()
            .find(|hidden| hidden.name == root)
        {
            object = (hidden.find)(vm, realm, MayBeMade::Yes);
        }
        let mut steps = context.defer_gc.cover(Vec::new());
        for _ in 0..input.count()? {
            let step = read_step(context, input)?;
            if let (Some(object), Step::Value(key) | Step::Getter(key) | Step::Setter(key)) = (object, &step) {
                make_value(vm, object, key);
            }
            object = object.and_then(|object| object_after(object, &step));
            steps.push(step);
        }
        let object = object
            .ok_or_else(|| Refusal::damaged(&format!("there is no built-in object {}", describe_way(root, &steps))))?;
        Ok(object.upcast())
    },
};
