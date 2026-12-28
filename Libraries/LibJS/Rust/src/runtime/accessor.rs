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
use crate::layout::member::NullableMember;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::native_function::{DirectGetterFunction, RawNativeFunction};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::regexp_constructor::is_raw_native_function_running;
use crate::runtime::symbol::Symbol;
use libjs_abi::direct_getter::DirectGetter;

define_cell!(Accessor, Accessor);

// SAFETY: The flags are no cells.
libgc_api::trace_fields!(unsafe Accessor { getter, setter, cached_value_key; untraced: header, flags });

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
    #[inline]
    pub fn getter(&self, vm: &Vm) -> Option<Gc<FunctionObject>> {
        if self.flags.get() & accessor_flag::LAZY_GETTER != 0 {
            self.make_lazy_part(vm, AccessorPart::Getter);
        }
        self.getter.get()
    }

    pub fn set_getter(&self, getter: Option<Gc<FunctionObject>>) {
        assert!(!self.is_shared());
        self.flags.set(self.flags.get() & !accessor_flag::LAZY_GETTER);
        self.getter.set(getter);
    }

    /// The setter, which a NativeAccessor makes now if it was not made yet.
    #[inline]
    pub fn setter(&self, vm: &Vm) -> Option<Gc<FunctionObject>> {
        if self.flags.get() & accessor_flag::LAZY_SETTER != 0 {
            self.make_lazy_part(vm, AccessorPart::Setter);
        }
        self.setter.get()
    }

    pub fn set_setter(&self, setter: Option<Gc<FunctionObject>>) {
        assert!(!self.is_shared());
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

    /// Whether the accessor is one that the properties of objects of every realm share (see NativeAccessor). Such an
    /// accessor has no functions, and Object::own_accessor() replaces it in a property before anything makes them.
    pub fn is_shared(&self) -> bool {
        self.flags.get() & accessor_flag::SHARED != 0
    }

    /// Whether the accessor is a shared one or one of whose functions was not made yet, so that reading its functions
    /// for a descriptor makes something.
    pub fn has_unmade_functions(&self) -> bool {
        self.flags.get() & (accessor_flag::SHARED | accessor_flag::LAZY_GETTER | accessor_flag::LAZY_SETTER) != 0
    }

    /// Whether the accessor stands in a property for a native method that no lookup has made yet.
    pub fn is_function_placeholder(&self) -> bool {
        self.flags.get() & accessor_flag::FUNCTION_PLACEHOLDER != 0
    }

    /// Whether the accessor stands in a property of a static property table for a value that no lookup has made yet.
    #[inline]
    pub fn is_static_placeholder(&self) -> bool {
        self.flags.get() & accessor_flag::STATIC_PLACEHOLDER != 0
    }

    /// Makes the native method that this placeholder stands for, in `realm`.
    pub fn make_function_of_placeholder(&self, vm: &Vm, realm: Gc<Realm>) -> Gc<FunctionObject> {
        assert!(self.is_function_placeholder());
        let native_accessor: &NativeAccessor = cast_ref(self);
        vm.native_accessor_records()
            .make_function(vm, native_accessor.record.get(), realm, AccessorPart::Getter)
    }

    /// Whether the getter of the accessor is the raw native function `function`, which makes nothing.
    pub fn getter_is_raw_native_function(&self, vm: &Vm, function: RawNativeFunctionPointer) -> bool {
        if self.flags.get() & accessor_flag::LAZY_GETTER != 0 {
            let native_accessor: &NativeAccessor = cast_ref(self);
            return vm
                .native_accessor_records()
                .getter_is_raw_native_function(native_accessor.record.get(), function);
        }
        self.getter
            .get()
            .is_some_and(|getter| is_raw_native_function_running(vm, getter, function))
    }

    #[cold]
    #[inline(never)]
    fn make_lazy_part(&self, vm: &Vm, part: AccessorPart) {
        let native_accessor: &NativeAccessor = cast_ref(self);
        let realm = native_accessor
            .realm
            .get()
            .expect("the accessor of a property is not a shared one when its functions are made");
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
        assert!(!self.is_shared());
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
        assert!(!self.is_shared());
        assert!(cached_value_key.is_none_or(|cached_value_key| cached_value_key.is_private()));
        self.cached_value_key.set(cached_value_key);
    }
}

/// An accessor whose getter and setter are native functions that are only made when something asks for them: a call of
/// the accessor, or code that looks at the functions, like Object.getOwnPropertyDescriptor(). Until then all the
/// accessor holds of them is the index of the record that says how to make them.
///
/// A property is defined with the shared accessor of its record, which the properties of objects of every realm of the
/// VM hold, so a property that nothing uses costs its realm no cell at all. A shared accessor never changes: the first
/// lookup of a property that reads its functions gives the property an accessor of its own (see
/// Object::own_accessor()). The functions are made in the fields of the Accessor that one starts with, and from then
/// on it is like any other accessor.
///
/// Machine code reads those fields only for accessors it found through a property lookup cache, and takes a getter
/// that was not made yet for a miss, as the code that reads the caches takes a shared accessor.
#[repr(C)]
pub struct NativeAccessor {
    base: Accessor,
    /// The realm the functions are made in, which a shared accessor has none of.
    realm: NullableMember<Realm>,
    /// The index of the record in the VM's NativeAccessorRecords.
    record: Cell<u32>,
}

const _: () = assert!(size_of::<NativeAccessor>() == 32);

define_cell!(NativeAccessor, Accessor, extends: [Accessor]);

// SAFETY: The record is a number.
libgc_api::trace_fields!(unsafe NativeAccessor { base, realm; untraced: record });

impl NativeAccessor {
    fn new(vm: &Vm, realm: Option<Gc<Realm>>, record: u32, flags: u8) -> Gc<NativeAccessor> {
        let flags = flags | vm.native_accessor_records().lazy_flags(record);
        Self::new_with_flags(vm, realm, record, flags)
    }

    fn new_with_flags(vm: &Vm, realm: Option<Gc<Realm>>, record: u32, flags: u8) -> Gc<NativeAccessor> {
        vm.heap().allocate(|_| NativeAccessor {
            base: Accessor {
                header: CellHeader::for_class(Self::CLASS),
                getter: NullableMember::new(None),
                setter: NullableMember::new(None),
                flags: Cell::new(flags),
                cached_value_key: NullableMember::new(None),
            },
            realm: NullableMember::new(realm),
            record: Cell::new(record),
        })
    }

    /// The accessor that the properties of `record` share, for a global object or for another object.
    pub fn shared(vm: &Vm, record: u32, of_global_object: bool) -> Gc<NativeAccessor> {
        if let Some(accessor) = vm.native_accessor_records().shared_accessor(record, of_global_object) {
            return accessor;
        }
        let global_object_flag = if of_global_object {
            accessor_flag::OF_GLOBAL_OBJECT
        } else {
            0
        };
        let accessor = Self::new(vm, None, record, accessor_flag::SHARED | global_object_flag);
        vm.native_accessor_records()
            .set_shared_accessor(record, of_global_object, accessor);
        accessor
    }

    /// The placeholder of the native method `key` that runs `function`, which the properties of every realm share.
    pub fn function_placeholder(
        vm: &Vm,
        key: &PropertyKey,
        function: RawNativeFunctionPointer,
        length: i32,
    ) -> Gc<NativeAccessor> {
        let record = vm
            .native_accessor_records()
            .index_of_source(key, RecordSource::Method { function, length });
        if let Some(placeholder) = vm.native_accessor_records().shared_accessor(record, false) {
            return placeholder;
        }
        let placeholder = Self::new(
            vm,
            None,
            record,
            accessor_flag::SHARED | accessor_flag::FUNCTION_PLACEHOLDER,
        );
        vm.native_accessor_records()
            .set_shared_accessor(record, false, placeholder);
        placeholder
    }

    /// The placeholder that the properties of every static property table hold (see StaticPropertyTable).
    pub fn static_placeholder(vm: &Vm) -> Gc<NativeAccessor> {
        let slot = &vm.native_accessor_records().static_placeholder;
        if let Some(placeholder) = slot.get() {
            return placeholder;
        }
        // NB: The flags of the functions send the code that finds the placeholder where a cache led it to the lookup
        //     without the cache, which makes the value.
        let placeholder = Self::new_with_flags(
            vm,
            None,
            NO_RECORD,
            accessor_flag::SHARED
                | accessor_flag::STATIC_PLACEHOLDER
                | accessor_flag::LAZY_GETTER
                | accessor_flag::LAZY_SETTER,
        );
        slot.set(Some(placeholder));
        placeholder
    }

    /// An accessor of `record` whose functions are made in `realm`, for one property.
    pub fn create(vm: &Vm, realm: Gc<Realm>, record: u32, of_global_object: bool) -> Gc<NativeAccessor> {
        let global_object_flag = if of_global_object {
            accessor_flag::OF_GLOBAL_OBJECT
        } else {
            0
        };
        Self::new(vm, Some(realm), record, global_object_flag)
    }

    /// The accessor of its own that a property holding this shared accessor gets, in the realm of its object.
    pub fn own_copy(&self, vm: &Vm, realm: Gc<Realm>) -> Gc<NativeAccessor> {
        assert!(self.base.is_shared() && !self.base.is_static_placeholder());
        Self::new(
            vm,
            Some(realm),
            self.record.get(),
            self.base.flags.get() & accessor_flag::OF_GLOBAL_OBJECT,
        )
    }
}

/// Makes the getter or the setter of the property `key` in a realm, from the payload of its record.
pub type NativeAccessorFunctionMaker = fn(&Vm, Gc<Realm>, &PropertyKey, u32, AccessorPart) -> Gc<FunctionObject>;

/// Gives the behaviour and the field description of a direct getter.
pub type DirectGetterMaker = fn() -> (RawNativeFunctionPointer, &'static DirectGetter);

/// How to make the functions of a native accessor.
#[derive(Clone, Copy)]
pub enum NativeAccessorFunctions {
    /// Raw native functions. A part without a function pointer is undefined.
    Raw {
        getter: RawNativeFunctionPointer,
        setter: RawNativeFunctionPointer,
    },
    /// A getter with a field description and an optional ordinary native setter. Build the description only
    /// when the getter is first requested, without storing it in every native accessor record.
    Direct {
        getter: DirectGetterMaker,
        setter: RawNativeFunctionPointer,
    },
    /// Functions that an embedder makes, both of which exist.
    Made {
        maker: NativeAccessorFunctionMaker,
        payload: u32,
    },
}

impl NativeAccessorFunctions {
    pub(crate) fn make_function(
        self,
        vm: &Vm,
        realm: Gc<Realm>,
        key: &PropertyKey,
        part: AccessorPart,
    ) -> Option<Gc<FunctionObject>> {
        match (self, part) {
            (Self::Made { maker, payload }, _) => Some(maker(vm, realm, key, payload, part)),
            (Self::Direct { getter, .. }, AccessorPart::Getter) => {
                let (getter, descriptor) = getter();
                Some(DirectGetterFunction::create(vm, realm, getter, 0, key, descriptor, Some("get")).upcast())
            }
            (Self::Raw { getter, .. }, AccessorPart::Getter) => getter.map(|getter| {
                RawNativeFunction::create(vm, Some(getter), 0, key, Some(realm), Some("get"), None).upcast()
            }),
            (Self::Raw { setter, .. } | Self::Direct { setter, .. }, AccessorPart::Setter) => setter.map(|setter| {
                RawNativeFunction::create(vm, Some(setter), 1, key, Some(realm), Some("set"), None).upcast()
            }),
        }
    }
}

/// What the cells of a record are made from.
#[derive(Clone, Copy)]
enum RecordSource {
    Accessor(NativeAccessorFunctions),
    /// The native method that a function placeholder stands for.
    Method {
        function: RawNativeFunctionPointer,
        length: i32,
    },
}

/// What a NativeAccessor makes its functions from: the name of its property and how to make them.
struct NativeAccessorRecord {
    key: PropertyKey,
    source: RecordSource,
    /// The accessor that the properties of the record share, once one was defined: that of the properties of objects
    /// that are no global object, then that of the properties of global objects.
    shared_accessors: [NullableMember<NativeAccessor>; 2],
}

/// What a record is found by: its key and the addresses and payload of its functions.
type RecordIdentity = (PropertyKey, usize, usize, u32);

/// The record index of the static placeholder, which has no record.
const NO_RECORD: u32 = u32::MAX;

/// The records of the native accessors of a VM. A property defined in many realms has one record.
#[derive(Default)]
pub struct NativeAccessorRecords {
    records: RefCell<Vec<NativeAccessorRecord>>,
    /// The index of each record, by its key and the addresses and payload of its functions.
    /// NB: Functions that share an address run the same code, so one record serves them, and a function that has
    ///     more than one address only gets a record for each.
    indices: RefCell<HashMap<RecordIdentity, u32, foldhash::fast::RandomState>>,
    /// See NativeAccessor::static_placeholder().
    static_placeholder: NullableMember<NativeAccessor>,
}

// SAFETY: Visits the key and the shared accessors of every record, which are all the cells the records hold. The keys
//         of the indices are those of the records.
unsafe impl Trace for NativeAccessorRecords {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Nothing adds a record while a collection traces them.
        for record in unsafe { ref_cell_for_trace(&self.records) } {
            record.key.trace(visitor);
            for shared_accessor in &record.shared_accessors {
                shared_accessor.trace(visitor);
            }
        }
        self.static_placeholder.trace(visitor);
    }
}

impl NativeAccessorRecords {
    /// The index of the record of the property `key` with `functions`. The key must be a string, which the record
    /// keeps alive by itself.
    pub fn index_of(&self, key: &PropertyKey, functions: NativeAccessorFunctions) -> u32 {
        self.index_of_source(key, RecordSource::Accessor(functions))
    }

    fn index_of_source(&self, key: &PropertyKey, source: RecordSource) -> u32 {
        assert!(key.is_string());
        let address = |function: RawNativeFunctionPointer| function.map_or(0, |function| function as usize);
        let identity = match source {
            RecordSource::Accessor(NativeAccessorFunctions::Raw { getter, setter }) => {
                (key.clone(), address(getter), address(setter), 0)
            }
            RecordSource::Accessor(NativeAccessorFunctions::Direct { getter, setter }) => {
                (key.clone(), getter as usize, address(setter), 1)
            }
            RecordSource::Accessor(NativeAccessorFunctions::Made { maker, payload }) => {
                (key.clone(), maker as usize, usize::MAX, payload)
            }
            RecordSource::Method { function, length } => {
                (key.clone(), address(function), usize::MAX - 1, length as u32)
            }
        };
        *self.indices.borrow_mut().entry(identity).or_insert_with(|| {
            let mut records = self.records.borrow_mut();
            let index = u32::try_from(records.len()).expect("the native accessor record count fits in u32");
            records.push(NativeAccessorRecord {
                key: key.clone(),
                source,
                shared_accessors: [NullableMember::new(None), NullableMember::new(None)],
            });
            index
        })
    }

    /// The flags of the parts that an accessor of the record has, none of which is made yet.
    fn lazy_flags(&self, index: u32) -> u8 {
        let (has_getter, has_setter) = match self.records.borrow()[index as usize].source {
            RecordSource::Accessor(NativeAccessorFunctions::Raw { getter, setter }) => {
                (getter.is_some(), setter.is_some())
            }
            RecordSource::Accessor(NativeAccessorFunctions::Direct { setter, .. }) => (true, setter.is_some()),
            RecordSource::Accessor(NativeAccessorFunctions::Made { .. }) => (true, true),
            // NB: The flag sends the code that finds a placeholder where a cache led it to the lookup without the
            //     cache, which makes the method.
            RecordSource::Method { .. } => (true, false),
        };
        (if has_getter { accessor_flag::LAZY_GETTER } else { 0 })
            | (if has_setter { accessor_flag::LAZY_SETTER } else { 0 })
    }

    fn shared_accessor(&self, index: u32, of_global_object: bool) -> Option<Gc<NativeAccessor>> {
        self.records.borrow()[index as usize].shared_accessors[usize::from(of_global_object)].get()
    }

    fn set_shared_accessor(&self, index: u32, of_global_object: bool, accessor: Gc<NativeAccessor>) {
        self.records.borrow()[index as usize].shared_accessors[usize::from(of_global_object)].set(Some(accessor));
    }

    fn getter_is_raw_native_function(&self, index: u32, function: RawNativeFunctionPointer) -> bool {
        match self.records.borrow()[index as usize].source {
            RecordSource::Accessor(NativeAccessorFunctions::Raw { getter, .. }) => match (getter, function) {
                (Some(getter), Some(function)) => core::ptr::fn_addr_eq(getter, function),
                _ => false,
            },
            _ => false,
        }
    }

    fn make_function(&self, vm: &Vm, index: u32, realm: Gc<Realm>, part: AccessorPart) -> Gc<FunctionObject> {
        // NB: Making a function may define the accessors of other objects, so no borrow is held while it runs.
        let (key, source) = {
            let records = self.records.borrow();
            let record = &records[index as usize];
            (record.key.clone(), record.source)
        };
        match source {
            RecordSource::Accessor(functions) => functions
                .make_function(vm, realm, &key, part)
                .expect("a lazy accessor part has a function"),
            RecordSource::Method { function, length } => {
                RawNativeFunction::create(vm, function, length, &key, Some(realm), None, None).upcast()
            }
        }
    }
}
