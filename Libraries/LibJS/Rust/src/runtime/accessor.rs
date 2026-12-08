/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use crate::gc::class::{GcCell, define_cell};
use crate::gc::visitor::{Trace, Visitor};
use crate::interpreter::vm::Vm;
use std::cell::RefCell;
use std::collections::HashMap;

use crate::gc::class::cast_ref;
use crate::gc::gc_ref_cell::ref_cell_for_trace;
pub use crate::layout::accessor::{Accessor, AccessorPart, accessor_flag};
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::function_object::FunctionObject;
use crate::layout::member::{Member, NullableMember};
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::native_function::RawNativeFunction;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::symbol::Symbol;

define_cell!(Accessor, Accessor);

// SAFETY: Visits the getter, the setter and the key of the cached value, which are all the cells an accessor holds.
unsafe impl Trace for Accessor {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.getter.trace(visitor);
        self.setter.trace(visitor);
        self.cached_value_key.trace(visitor);
    }
}

impl Accessor {
    pub fn create(
        vm: &Vm,
        getter: Option<Gc<FunctionObject>>,
        setter: Option<Gc<FunctionObject>>,
        cached_value_key: Option<Gc<Symbol>>,
    ) -> Gc<Accessor> {
        assert!(cached_value_key.is_none_or(|cached_value_key| cached_value_key.is_private()));
        vm.heap().allocate(|_| Accessor {
            header: CellHeader::for_class(Self::CLASS),
            getter: NullableMember::new(getter),
            setter: NullableMember::new(setter),
            flags: Cell::new(0),
            cached_value_key: NullableMember::new(cached_value_key),
        })
    }

    /// The getter, which a NativeAccessor makes now if it was not made yet.
    pub fn getter(&self, vm: &Vm) -> Option<Gc<FunctionObject>> {
        if self.flags.get() & accessor_flag::LAZY_GETTER != 0 {
            self.make_lazy_part(vm, AccessorPart::Getter);
        }
        self.getter.get()
    }

    pub fn set_getter(&self, getter: Option<Gc<FunctionObject>>) {
        self.flags.set(self.flags.get() & !accessor_flag::LAZY_GETTER);
        self.getter.set(getter);
    }

    /// The setter, which a NativeAccessor makes now if it was not made yet.
    pub fn setter(&self, vm: &Vm) -> Option<Gc<FunctionObject>> {
        if self.flags.get() & accessor_flag::LAZY_SETTER != 0 {
            self.make_lazy_part(vm, AccessorPart::Setter);
        }
        self.setter.get()
    }

    pub fn set_setter(&self, setter: Option<Gc<FunctionObject>>) {
        self.flags.set(self.flags.get() & !accessor_flag::LAZY_SETTER);
        self.setter.set(setter);
    }

    /// The getter, if the accessor has one that was made already. Code that only looks at accessors that were called
    /// before, like the compiler of JIT code, reads it here, as calling an accessor makes the function it calls.
    pub fn getter_if_made(&self) -> Option<Gc<FunctionObject>> {
        self.getter.get()
    }

    /// The setter, if the accessor has one that was made already (see getter_if_made()).
    pub fn setter_if_made(&self) -> Option<Gc<FunctionObject>> {
        self.setter.get()
    }

    #[cold]
    #[inline(never)]
    fn make_lazy_part(&self, vm: &Vm, part: AccessorPart) {
        let native_accessor: &NativeAccessor = cast_ref(self);
        let realm = native_accessor.realm.get();
        let function = vm
            .native_accessor_records()
            .make_function(vm, native_accessor.record.get(), realm, part);
        if self.flags.get() & accessor_flag::OF_GLOBAL_OBJECT != 0 {
            function.set_is_global_object_accessor();
        }
        // NB: Making the function may collect garbage, but it runs no code that could have set the part.
        debug_assert!(self.flags.get() & part.lazy_flag() != 0);
        match part {
            AccessorPart::Getter => self.set_getter(Some(function)),
            AccessorPart::Setter => self.set_setter(Some(function)),
        }
    }

    pub fn cache_on_receiver(&self) -> bool {
        self.flags.get() & accessor_flag::CACHE_ON_RECEIVER != 0
    }

    pub fn set_cache_on_receiver(&self, cache_on_receiver: bool) {
        let other_parts = self.flags.get() & !accessor_flag::CACHE_ON_RECEIVER;
        self.flags.set(
            other_parts
                | if cache_on_receiver {
                    accessor_flag::CACHE_ON_RECEIVER
                } else {
                    0
                },
        );
    }

    pub fn cached_value_key(&self) -> Option<Gc<Symbol>> {
        self.cached_value_key.get()
    }

    pub fn set_cached_value_key(&self, cached_value_key: Option<Gc<Symbol>>) {
        assert!(cached_value_key.is_none_or(|cached_value_key| cached_value_key.is_private()));
        self.cached_value_key.set(cached_value_key);
    }
}

/// An accessor whose getter and setter are native functions that are only made when something asks for them: a call of
/// the accessor, or code that looks at the functions, like Object.getOwnPropertyDescriptor(). Until then all the
/// accessor holds of them is the index of the record that says how to make them, which every realm of the VM shares,
/// so a property that nothing uses costs its realm this cell and no function.
///
/// The functions are made in the fields of the Accessor this starts with, and from then on the accessor is like any
/// other. Machine code reads those fields only for accessors it found through a property lookup cache, which were
/// called before.
#[repr(C)]
pub struct NativeAccessor {
    base: Accessor,
    /// The realm the functions are made in.
    realm: Member<Realm>,
    /// The index of the record in the VM's NativeAccessorRecords.
    record: Cell<u32>,
}

const _: () = assert!(size_of::<NativeAccessor>() == 32);

define_cell!(NativeAccessor, Accessor, extends: [Accessor]);

// SAFETY: Visits the cells of the Accessor and the realm, which are all the cells a native accessor holds.
unsafe impl Trace for NativeAccessor {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.base.trace(visitor);
        self.realm.trace(visitor);
    }
}

impl NativeAccessor {
    /// Makes an accessor whose functions `record` describes, for a property of an object of `realm`.
    pub fn create(vm: &Vm, realm: Gc<Realm>, record: u32, of_global_object: bool) -> Gc<NativeAccessor> {
        let mut flags = vm.native_accessor_records().lazy_flags(record);
        if of_global_object {
            flags |= accessor_flag::OF_GLOBAL_OBJECT;
        }
        vm.heap().allocate(|_| NativeAccessor {
            base: Accessor {
                header: CellHeader::for_class(Self::CLASS),
                getter: NullableMember::new(None),
                setter: NullableMember::new(None),
                flags: Cell::new(flags),
                cached_value_key: NullableMember::new(None),
            },
            realm: Member::new(realm),
            record: Cell::new(record),
        })
    }
}

/// Makes the getter or the setter of the property `key` in a realm, from the payload of its record.
pub type NativeAccessorFunctionMaker = fn(&Vm, Gc<Realm>, &PropertyKey, u32, AccessorPart) -> Gc<FunctionObject>;

/// How to make the functions of a native accessor.
#[derive(Clone, Copy)]
pub enum NativeAccessorFunctions {
    /// Raw native functions. A part without a function pointer is undefined.
    Raw {
        getter: RawNativeFunctionPointer,
        setter: RawNativeFunctionPointer,
    },
    /// Functions that an embedder makes, both of which exist.
    Made {
        maker: NativeAccessorFunctionMaker,
        payload: u32,
    },
}

/// What a NativeAccessor makes its functions from: the name of its property and how to make them.
#[derive(Clone)]
struct NativeAccessorRecord {
    key: PropertyKey,
    functions: NativeAccessorFunctions,
}

/// What a record is found by: its key and the addresses and payload of its functions.
type RecordIdentity = (PropertyKey, usize, usize, u32);

/// The records of the native accessors of a VM. A property defined in many realms has one record.
#[derive(Default)]
pub struct NativeAccessorRecords {
    records: RefCell<Vec<NativeAccessorRecord>>,
    /// The index of each record, by its key and the addresses and payload of its functions.
    /// NB: Functions that share an address run the same code, so one record serves them, and a function that has
    ///     more than one address only gets a record for each.
    indices: RefCell<HashMap<RecordIdentity, u32, foldhash::fast::RandomState>>,
}

// SAFETY: Visits the key of every record, which are all the cells the records hold. The keys of the indices are those
//         of the records.
unsafe impl Trace for NativeAccessorRecords {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Nothing adds a record while a collection traces them.
        for record in unsafe { ref_cell_for_trace(&self.records) } {
            record.key.trace(visitor);
        }
    }
}

impl NativeAccessorRecords {
    /// The index of the record of the property `key` with `functions`. The key must be a string, which the record
    /// keeps alive by itself.
    pub fn index_of(&self, key: &PropertyKey, functions: NativeAccessorFunctions) -> u32 {
        assert!(key.is_string());
        let address = |function: RawNativeFunctionPointer| function.map_or(0, |function| function as usize);
        let identity = match functions {
            NativeAccessorFunctions::Raw { getter, setter } => (key.clone(), address(getter), address(setter), 0),
            NativeAccessorFunctions::Made { maker, payload } => (key.clone(), maker as usize, usize::MAX, payload),
        };
        *self.indices.borrow_mut().entry(identity).or_insert_with(|| {
            let mut records = self.records.borrow_mut();
            let index = u32::try_from(records.len()).expect("the native accessor record count fits in u32");
            records.push(NativeAccessorRecord {
                key: key.clone(),
                functions,
            });
            index
        })
    }

    /// The flags of the parts that an accessor of the record has, none of which is made yet.
    fn lazy_flags(&self, index: u32) -> u8 {
        match self.records.borrow()[index as usize].functions {
            NativeAccessorFunctions::Raw { getter, setter } => {
                (if getter.is_some() {
                    accessor_flag::LAZY_GETTER
                } else {
                    0
                }) | (if setter.is_some() {
                    accessor_flag::LAZY_SETTER
                } else {
                    0
                })
            }
            NativeAccessorFunctions::Made { .. } => accessor_flag::LAZY_GETTER | accessor_flag::LAZY_SETTER,
        }
    }

    fn make_function(&self, vm: &Vm, index: u32, realm: Gc<Realm>, part: AccessorPart) -> Gc<FunctionObject> {
        // NB: Making a function may define the accessors of other objects, so no borrow is held while it runs.
        let record = self.records.borrow()[index as usize].clone();
        match record.functions {
            NativeAccessorFunctions::Raw { getter, setter } => match part {
                AccessorPart::Getter => {
                    RawNativeFunction::create(vm, getter, 0, &record.key, Some(realm), Some("get"), None).upcast()
                }
                AccessorPart::Setter => {
                    RawNativeFunction::create(vm, setter, 1, &record.key, Some(realm), Some("set"), None).upcast()
                }
            },
            NativeAccessorFunctions::Made { maker, payload } => maker(vm, realm, &record.key, payload, part),
        }
    }
}
