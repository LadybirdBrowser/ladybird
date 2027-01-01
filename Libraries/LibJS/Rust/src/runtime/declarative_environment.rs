/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! JS::DeclarativeEnvironment, whose bindings live where the interpreter reads them: the values in binding_values,
//! indexed like the environment coordinates the bytecode carries, and the flags either in the environment's shape,
//! shared by every environment that one piece of code creates, or in the rare data for bindings the shape does not
//! cover.

use core::cell::{Cell, RefCell};
use std::collections::HashMap;

use ak::Utf16FlyString;
use libgc_api::Trace;
use libsnapshot_rust::{Field, Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::gc::class::{Class, GcCell, define_cell};
use crate::gc::defer_gc::{DeferGc, Deferred};
use crate::gc::gc_ref_cell::GcRefCell;
use crate::gc::visitor::{EdgeStores, Visitor};
use crate::interpreter::vm::Vm;
use crate::jit::dependencies::{CellId, Dependency};
use crate::layout::buffer::InterpreterBuffer;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::environment::{
    BINDING_FLAG_CAN_BE_DELETED, BINDING_FLAG_INITIALIZED_TO_UNDEFINED, BINDING_FLAG_MUTABLE, BINDING_FLAG_STRICT,
    EnvironmentShape,
};
pub use crate::layout::environment::{
    DeclarativeEnvironment, DeclarativeEnvironmentRareData, GlobalDeclarativeEnvironment,
};
use crate::layout::member::NullableMember;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{DisposeCapability, add_disposable_resource};
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::environment::ThisBindingStatus;
use crate::runtime::environment::{ENVIRONMENT_METHODS, Environment, EnvironmentMethods, InitializeBindingHint};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::module_environment::ModuleEnvironment;
use crate::runtime::value_storage;
use crate::snapshot::{RealmLoader, expect, read_name, write_name};
use crate::utf16::Utf16View;

/// A binding an environment holds itself, by index, or an import, which a module environment resolves when it is read.
pub(crate) enum Binding<'a> {
    Direct(usize),
    Indirect(&'a ModuleEnvironment),
}

/// What the specification says about a binding. The value is None until the binding is initialized.
pub(crate) struct BindingDescription {
    pub name: Utf16FlyString,
    pub is_mutable: bool,
    pub value: Option<Value>,
}

/// Extra state for dynamic bindings, disposal and JIT dependencies.
#[derive(Default, Trace)]
pub struct DeclarativeEnvironmentRareDataStorage {
    #[gc(untraced)]
    binding_names: RefCell<Vec<Utf16FlyString>>,
    #[gc(untraced)]
    bindings_assoc: RefCell<HashMap<Utf16FlyString, usize, foldhash::fast::RandomState>>,
    dispose_capability: GcRefCell<DisposeCapability>,
    /// Whether the environment notes which bindings are assigned (see `track_binding_assignments()`).
    tracks_assignments: Cell<bool>,
    /// The bindings that were assigned since their initialization, if the environment tracks assignments.
    #[gc(untraced)]
    assigned_bindings: RefCell<Vec<u8>>,
    /// Whether JIT code depends on the environment getting no bindings and on its bindings staying unassigned.
    has_dependent_code: Cell<bool>,
}

impl DeclarativeEnvironmentRareData {
    fn is_empty(&self) -> bool {
        let storage = &self.storage;
        storage.binding_names.borrow().is_empty()
            && self.binding_flags.is_empty()
            && storage.bindings_assoc.borrow().is_empty()
            && storage.dispose_capability.borrow().disposable_resource_stack.is_none()
            && !storage.tracks_assignments.get()
            && !storage.has_dependent_code.get()
    }
}

// SAFETY: The flags hold no cells.
libgc_api::trace_fields!(unsafe DeclarativeEnvironmentRareData { storage; untraced: header, binding_flags });

define_cell!(DeclarativeEnvironmentRareData, Other);

impl Drop for DeclarativeEnvironmentRareData {
    fn drop(&mut self) {
        self.binding_flags.clear();
    }
}

/// Mirrors AK::Vector's growth policy.
fn padded_binding_capacity(capacity: usize) -> usize {
    4 + capacity + capacity / 4
}

/// The binding values of an environment, which it keeps in its cell or in a ValueStorage cell (see value_storage). A
/// collection can rewrite the values in a cell where they are, so the cells they name can move, as with the properties
/// of objects.
struct BindingValues<'a> {
    environment: &'a DeclarativeEnvironment,
}

impl BindingValues<'_> {
    fn size(&self) -> usize {
        self.environment.binding_count.get() as usize
    }

    fn capacity(&self) -> usize {
        if self.environment.binding_values_are_inline() {
            return usize::from(self.environment.inline_binding_capacity.get());
        }
        let data = self.environment.binding_values.get();
        if data.is_null() {
            return 0;
        }
        // SAFETY: Binding values that are not in the environment's cell are value storage.
        unsafe { value_storage::capacity(data) as usize }
    }

    fn get(&self, index: usize) -> Value {
        assert!(index < self.size(), "the binding exists");
        // SAFETY: The first `size` values are initialized.
        unsafe { self.environment.binding_values.get().add(index).read() }
    }

    fn set(&self, index: usize, value: Value) {
        assert!(index < self.size(), "the binding exists");
        // SAFETY: The value is in bounds, and nothing borrows the values.
        unsafe { value_storage::store(self.environment.binding_values.get().add(index), value) };
    }

    fn append(&self, value: Value) {
        let size = self.size();
        if size == self.capacity() {
            self.reallocate(padded_binding_capacity(size + 1));
        }
        // SAFETY: There is room for one more value.
        unsafe { value_storage::store(self.environment.binding_values.get().add(size), value) };
        self.environment
            .binding_count
            .set(u32::try_from(size + 1).expect("the binding count fits in u32"));
    }

    fn shrink_to_fit(&self) {
        if self.size() != self.capacity() {
            self.reallocate(self.size());
        }
    }

    fn reallocate(&self, new_capacity: usize) {
        let size = self.size();
        assert!(new_capacity >= size);
        let old_data = self.environment.binding_values.get();
        let new_data = if new_capacity == 0 {
            core::ptr::null_mut()
        } else {
            let capacity = u32::try_from(new_capacity).expect("the binding count fits in u32");
            // NB: Allocating value storage never collects garbage, so the old values stay where they are meanwhile.
            let new_data = value_storage::allocate(Vm::of_cell(self.environment).heap(), capacity, Value::UNDEFINED);
            if size != 0 {
                // SAFETY: The new storage has room for `new_capacity` values, of which `size` come from the old storage,
                //         which is other memory.
                unsafe { core::ptr::copy_nonoverlapping(old_data, new_data, size) };
            }
            new_data
        };
        value_storage::install(&self.environment.binding_values, new_data);
        self.environment.inline_binding_capacity.set(0);
    }
}

define_cell!(DeclarativeEnvironment, Other, extends: [Environment]);

// SAFETY: Visits the outer environment and the shape (in the Environment), the rare data and every binding value.
unsafe impl Trace for DeclarativeEnvironment {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.base.trace(visitor);
        self.rare_data.trace(visitor);
        let binding_values = self.binding_values.get();
        // SAFETY: The first `binding_count` values are initialized, and nothing writes them while they are visited.
        let values = unsafe { ak::slice_from_raw_parts(binding_values, self.binding_count.get() as usize) };
        if self.binding_values_are_inline() {
            visitor.visit_self_pointer(&self.binding_values);
            visitor.visit_values(values);
        } else if !binding_values.is_null() {
            // SAFETY: Binding values that are not in the environment's cell are value storage.
            let storage = unsafe { value_storage::cell(binding_values) };
            // NB: The pointer to the storage is visited as a slot, so that a collection that moves the environment or
            //     its storage cell keeps it pointing into it.
            visitor.visit_interior_pointer(&self.binding_values, storage);
            visitor.visit_values(values);
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: The shape and the rare data are members, and the barriers of the runtime, the interpreter and the JIT
        //         record the stores of binding values and the changes of their storage.
        unsafe { EdgeStores::assume_recorded() }
    }
}

/// How many binding values the size classes of an environment class have room for after the fields of the class.
/// Environments with more bindings keep them in value storage.
pub const INLINE_BINDING_CAPACITIES: [u8; 8] = [1, 2, 3, 4, 6, 8, 12, 16];

/// The cell sizes of the size classes of an environment class whose cells are `cell_size` bytes.
pub const fn inline_binding_cell_sizes(cell_size: usize) -> [u32; INLINE_BINDING_CAPACITIES.len()] {
    let mut cell_sizes = [0; INLINE_BINDING_CAPACITIES.len()];
    let mut index = 0;
    while index < cell_sizes.len() {
        cell_sizes[index] = (cell_size + INLINE_BINDING_CAPACITIES[index] as usize * size_of::<Value>()) as u32;
        index += 1;
    }
    cell_sizes
}

/// The size class (an index into INLINE_BINDING_CAPACITIES) of environments with room for `binding_capacity` binding
/// values, or None if they need none or more than any size class has.
pub fn inline_binding_size_class(binding_capacity: usize) -> Option<usize> {
    if binding_capacity == 0 {
        return None;
    }
    INLINE_BINDING_CAPACITIES
        .iter()
        .position(|&capacity| binding_capacity <= capacity as usize)
}

/// Allocate the entire record at once. The shape owns the static prefix, and sloppy
/// eval can still append bindings in rare data after that prefix.
pub fn allocate_environment<T: GcCell>(
    vm: &Vm,
    environment: T,
    shape: Option<Gc<EnvironmentShape>>,
    cell_sizes: &[u32; INLINE_BINDING_CAPACITIES.len()],
    declarative: fn(&T) -> &DeclarativeEnvironment,
) -> Gc<T> {
    let heap = vm.heap();
    let Some(shape) = shape else {
        return heap.allocate(|_| environment);
    };
    let count = shape.binding_count;
    let environment = if let Some(size_class) = inline_binding_size_class(shape.size()) {
        let environment =
            heap.allocate_with_size_class(heap.size_classes(cell_sizes)[size_class], environment, Value::EMPTY);
        let record = declarative(&environment);
        // SAFETY: The size class has room for the bindings after T.
        let values = unsafe { environment.as_ptr().cast::<u8>().add(size_of::<T>()) }.cast::<Value>();
        record.binding_values.set(values);
        record
            .inline_binding_capacity
            .set(INLINE_BINDING_CAPACITIES[size_class]);
        let mut mask = shape.inline_undefined_mask;
        while mask != 0 {
            // SAFETY: Each set bit denotes one of the slots in this size class.
            unsafe { values.add(mask.trailing_zeros() as usize).write(Value::UNDEFINED) };
            mask &= mask - 1;
        }
        environment
    } else {
        let environment = heap.allocate(|_| environment);
        // Value storage allocation does not collect.
        let values = value_storage::allocate(heap, count, Value::EMPTY);
        value_storage::install(&declarative(&environment).binding_values, values);
        for (index, flags) in shape.storage.flags.iter().enumerate() {
            if flags & BINDING_FLAG_INITIALIZED_TO_UNDEFINED != 0 {
                // SAFETY: The storage has one slot per flag.
                unsafe { values.add(index).write(Value::UNDEFINED) };
            }
        }
        environment
    };
    let record = declarative(&environment);
    record.shape.set(Some(shape));
    record.binding_count.set(count);
    environment
}

define_cell!(GlobalDeclarativeEnvironment, Other, extends: [DeclarativeEnvironment, Environment]);

// SAFETY: The serial number is no cell.
libgc_api::trace_fields!(unsafe GlobalDeclarativeEnvironment { base; untraced: serial_number });

impl GlobalDeclarativeEnvironment {
    pub fn create(vm: &Vm) -> Gc<DeclarativeEnvironment> {
        vm.heap()
            .allocate(|_| Self {
                base: DeclarativeEnvironment::new(Self::CLASS, None),
                serial_number: Cell::new(0),
            })
            .upcast()
    }
}

/// The cell sizes of the size classes of declarative environments.
pub const DECLARATIVE_ENVIRONMENT_CELL_SIZES: [u32; INLINE_BINDING_CAPACITIES.len()] =
    inline_binding_cell_sizes(size_of::<DeclarativeEnvironment>());

fn declarative(environment: &Environment) -> &DeclarativeEnvironment {
    environment
        .as_declarative_environment()
        .expect("only declarative environments have the declarative environment methods")
}

/// The methods JS::DeclarativeEnvironment overrides.
pub const DECLARATIVE_ENVIRONMENT_METHODS: EnvironmentMethods = EnvironmentMethods {
    has_binding: |environment, _, name, out_index| declarative(environment).has_binding(name, out_index),
    create_mutable_binding: |environment, vm, name, can_be_deleted| {
        declarative(environment).create_mutable_binding(vm, name, can_be_deleted)
    },
    create_immutable_binding: |environment, vm, name, strict| {
        declarative(environment).create_immutable_binding(vm, name, strict)
    },
    initialize_binding: |environment, vm, name, value, hint| {
        declarative(environment).initialize_binding(vm, name, value, hint)
    },
    set_mutable_binding: |environment, vm, name, value, strict| {
        declarative(environment).set_mutable_binding(vm, name, value, strict)
    },
    get_binding_value: |environment, vm, name, strict| declarative(environment).get_binding_value(vm, name, strict),
    delete_binding: |environment, vm, name| declarative(environment).delete_binding(vm, name),
    ..ENVIRONMENT_METHODS
};

impl DeclarativeEnvironment {
    /// A new environment of `class`, which is DeclarativeEnvironment or a class that extends it, with no bindings.
    pub fn new(class: &'static Class, outer_environment: Option<Gc<Environment>>) -> Self {
        Self {
            base: Environment::new(class, outer_environment, true),
            binding_values: Cell::new(core::ptr::null_mut()),
            binding_count: Cell::new(0),
            rare_data: NullableMember::null(),
        }
    }

    pub fn create(vm: &Vm, outer_environment: Option<Gc<Environment>>) -> Gc<DeclarativeEnvironment> {
        vm.heap().allocate(|_| Self::new(Self::CLASS, outer_environment))
    }

    pub fn create_with_shape(
        vm: &Vm,
        outer_environment: Option<Gc<Environment>>,
        shape: Option<Gc<EnvironmentShape>>,
    ) -> Gc<DeclarativeEnvironment> {
        allocate_environment(
            vm,
            Self::new(Self::CLASS, outer_environment),
            shape,
            &DECLARATIVE_ENVIRONMENT_CELL_SIZES,
            |environment| environment,
        )
    }

    fn rare_data(&self) -> Option<Gc<DeclarativeEnvironmentRareData>> {
        self.rare_data.get()
    }

    fn ensure_rare_data(&self) -> Gc<DeclarativeEnvironmentRareData> {
        if let Some(rare_data) = self.rare_data() {
            return rare_data;
        }
        let rare_data = Vm::of_cell(self).heap().allocate(|_| DeclarativeEnvironmentRareData {
            header: CellHeader::for_class(DeclarativeEnvironmentRareData::CLASS),
            binding_flags: InterpreterBuffer::new(),
            storage: DeclarativeEnvironmentRareDataStorage::default(),
        });
        self.rare_data.set(Some(rare_data));
        rare_data
    }

    fn drop_rare_data_if_empty(&self) {
        if self.rare_data().is_some_and(|rare_data| rare_data.is_empty()) {
            self.free_rare_data();
        }
    }

    fn free_rare_data(&self) {
        self.rare_data.set(None);
    }

    pub fn binding_values_are_inline(&self) -> bool {
        self.inline_binding_capacity.get() != 0
    }

    fn binding_values(&self) -> BindingValues<'_> {
        BindingValues { environment: self }
    }

    fn increment_environment_serial_number(&self, vm: &Vm) {
        let Some(global_environment) = self.downcast_ref::<GlobalDeclarativeEnvironment>() else {
            return;
        };
        let serial = global_environment.serial_number.get();
        global_environment.serial_number.set(serial + 1);
        if self.has_dependent_code() {
            crate::jit::dependencies::invalidate_dependents(
                vm,
                Dependency::GlobalDeclarations {
                    environment: CellId::from_address(core::ptr::from_ref(self) as u64),
                    serial,
                },
            );
        }
    }

    /// Makes the environment note which bindings are assigned after their initialization, which JIT code may treat
    /// as constants until then. Only the global declarative environment does, which no static environment coordinate
    /// reaches: nothing but `set_mutable_binding_direct()` and SetGlobal, which notes the bindings its caches find,
    /// assigns its bindings.
    pub fn track_binding_assignments(&self) {
        self.ensure_rare_data().storage.tracks_assignments.set(true);
    }

    /// Whether binding `index` may have been assigned since its initialization.
    pub fn binding_may_have_been_assigned(&self, index: usize) -> bool {
        let Some(rare_data) = self
            .rare_data()
            .filter(|rare_data| rare_data.storage.tracks_assignments.get())
        else {
            return true;
        };
        let assigned = rare_data.storage.assigned_bindings.borrow();
        assigned
            .get(index / 8)
            .is_some_and(|byte| byte & (1 << (index % 8)) != 0)
    }

    /// Notes that binding `index` is assigned, or is about to be by code that does not tell the environment, which
    /// invalidates JIT code that depends on it staying unassigned.
    pub fn note_binding_assignment(&self, vm: &Vm, index: usize) {
        let Some(rare_data) = self
            .rare_data()
            .filter(|rare_data| rare_data.storage.tracks_assignments.get())
        else {
            return;
        };
        {
            let mut assigned = rare_data.storage.assigned_bindings.borrow_mut();
            let byte = index / 8;
            let bit = 1 << (index % 8);
            if byte >= assigned.len() {
                assigned.resize(byte + 1, 0);
            } else if assigned[byte] & bit != 0 {
                return;
            }
            assigned[byte] |= bit;
        }
        if rare_data.storage.has_dependent_code.get() {
            crate::jit::dependencies::invalidate_dependents(
                vm,
                Dependency::GlobalBindingUnassigned {
                    environment: CellId::from_address(core::ptr::from_ref(self) as u64),
                    index: u32::try_from(index).expect("binding indices fit in u32"),
                },
            );
        }
    }

    /// Notes that the runtime stores to binding `index`, which no store that the bytecode compiler emitted accounts for
    /// (see `EnvironmentLayout::binding_may_be_assigned()`).
    pub fn note_layout_binding_assignment(&self, vm: &Vm, index: usize) {
        if let Some(shape) = self.shape.get()
            && index < shape.size()
        {
            crate::jit::dependencies::note_layout_binding_assignment(vm, &shape.storage, index);
        }
    }

    /// The value of binding `index`, if it has the last value it ever gets, unless its layout says otherwise later on.
    pub fn final_binding_value(&self, vm: &Vm, index: usize) -> Option<Value> {
        let shape = self.shape.get().filter(|shape| index < shape.size())?;
        let value = self.get_initialized_binding_value_direct(index);
        let is_final = !value.is_empty()
            && (shape.binding_flags(index) & BINDING_FLAG_MUTABLE == 0
                || (!value.is_undefined() && !shape.storage.binding_may_be_assigned(vm, index)));
        is_final.then_some(value)
    }

    fn has_dependent_code(&self) -> bool {
        self.rare_data()
            .is_some_and(|rare_data| rare_data.storage.has_dependent_code.get())
    }

    /// Notes that JIT code depends on the environment getting no bindings, or on bindings of it staying unassigned.
    pub fn set_has_dependent_code(&self) {
        self.ensure_rare_data().storage.has_dependent_code.set(true);
    }

    pub fn environment_serial_number(&self) -> u64 {
        self.downcast_ref::<GlobalDeclarativeEnvironment>()
            .expect("only global declarative environments have a serial number")
            .serial_number
            .get()
    }

    pub fn dispose_capability(&self) -> &GcRefCell<DisposeCapability> {
        let rare_data = self.ensure_rare_data();
        // SAFETY: The environment keeps its rare data alive, and only lets it go when it is empty, which having a
        //         disposable resource stack keeps it from being.
        &unsafe { &*rare_data.as_ptr() }.storage.dispose_capability
    }

    pub fn dispose_capability_if_exists(&self) -> Option<&GcRefCell<DisposeCapability>> {
        let rare_data = self.rare_data()?;
        // SAFETY: As for dispose_capability().
        let dispose_capability = &unsafe { &*rare_data.as_ptr() }.storage.dispose_capability;
        let exists = dispose_capability.borrow().disposable_resource_stack.is_some();
        exists.then_some(dispose_capability)
    }

    fn shape_binding_count(&self) -> usize {
        self.shape.get().map_or(0, |shape| shape.size())
    }

    pub(crate) fn describe_bindings<'a>(&self, defer_gc: &'a DeferGc<'a>) -> Deferred<'a, Vec<BindingDescription>> {
        let descriptions = (0..self.binding_count()).map(|index| BindingDescription {
            name: self.binding_name(index),
            is_mutable: self.binding_is_mutable(index),
            value: self
                .binding_is_initialized(index)
                .then(|| self.binding_values().get(index)),
        });
        defer_gc.cover(descriptions.collect())
    }

    fn binding_count(&self) -> usize {
        self.binding_values().size()
    }

    fn local_binding_index(&self, index: usize) -> usize {
        index - self.shape_binding_count()
    }

    fn append_binding(&self, name: &Utf16FlyString, flags: u8) {
        let index = self.binding_values().size();
        debug_assert!(index >= self.shape_binding_count());
        let rare_data = self.ensure_rare_data();
        rare_data
            .storage
            .bindings_assoc
            .borrow_mut()
            .insert(name.clone(), index);
        rare_data.storage.binding_names.borrow_mut().push(name.clone());
        rare_data.binding_flags.append(flags);

        self.binding_values().append(Value::EMPTY);
    }

    fn clear_binding(&self, name: &Utf16FlyString, index: usize) {
        // Bindings declared by the compiler cannot be deleted.
        assert!(index >= self.shape_binding_count());
        let rare_data = self
            .rare_data()
            .expect("bindings outside the shape are in the rare data");
        rare_data.storage.bindings_assoc.borrow_mut().remove(name);
        let local_index = self.local_binding_index(index);
        rare_data.storage.binding_names.borrow_mut()[local_index] = Utf16FlyString::default();
        self.binding_values().set(index, Value::EMPTY);
        rare_data.binding_flags.set(local_index, 0);
    }

    fn binding_name(&self, index: usize) -> Utf16FlyString {
        if let Some(shape) = self.shape.get()
            && index < shape.size()
        {
            return shape.binding_name(index).clone();
        }
        let rare_data = self
            .rare_data()
            .expect("bindings outside the shape are in the rare data");
        rare_data.storage.binding_names.borrow()[self.local_binding_index(index)].clone()
    }

    fn binding_flags(&self, index: usize) -> u8 {
        if let Some(shape) = self.shape.get()
            && index < shape.size()
        {
            return shape.binding_flags(index);
        }
        let rare_data = self
            .rare_data()
            .expect("bindings outside the shape are in the rare data");
        rare_data.binding_flags.get(self.local_binding_index(index))
    }

    fn binding_is_strict(&self, index: usize) -> bool {
        (self.binding_flags(index) & BINDING_FLAG_STRICT) != 0
    }

    pub(crate) fn binding_is_mutable(&self, index: usize) -> bool {
        (self.binding_flags(index) & BINDING_FLAG_MUTABLE) != 0
    }

    fn binding_can_be_deleted(&self, index: usize) -> bool {
        (self.binding_flags(index) & BINDING_FLAG_CAN_BE_DELETED) != 0
    }

    fn binding_is_initialized(&self, index: usize) -> bool {
        !self.binding_values().get(index).is_empty()
    }

    pub(crate) fn find_binding(&self, name: &Utf16FlyString) -> Option<Binding<'_>> {
        if let Some(index) = self.binding_index(name) {
            return Some(Binding::Direct(index));
        }
        let module = self.downcast_ref::<ModuleEnvironment>()?;
        module.has_indirect_binding(name).then_some(Binding::Indirect(module))
    }

    /// Whether a mapped arguments object can read and write the binding.
    pub(super) fn has_binding_of_parameter(&self, name: &Utf16FlyString) -> bool {
        self.binding_index(name)
            .is_some_and(|index| self.binding_is_initialized(index) && self.binding_is_mutable(index))
    }

    /// The index of a binding the environment holds itself.
    pub(super) fn binding_index(&self, name: &Utf16FlyString) -> Option<usize> {
        if let Some(shape) = self.shape.get()
            && let Some(index) = shape.find_binding(name)
        {
            return Some(index);
        }
        self.rare_data()?.storage.bindings_assoc.borrow().get(name).copied()
    }

    // 9.1.1.1.1 HasBinding ( name ), https://tc39.es/ecma262/#sec-declarative-environment-records-hasbinding-n
    pub fn has_binding(&self, name: &Utf16FlyString, out_index: Option<&mut Option<usize>>) -> ThrowCompletionOr<bool> {
        let Some(binding) = self.find_binding(name) else {
            return Ok(false);
        };
        if !self.is_permanently_screwed_by_eval()
            && let Some(out_index) = out_index
            && let Binding::Direct(index) = binding
        {
            *out_index = Some(index);
        }
        Ok(true)
    }

    // 9.1.1.1.2 CreateMutableBinding ( name, deletable ), https://tc39.es/ecma262/#sec-declarative-environment-records-createmutablebinding-n-d
    pub fn create_mutable_binding(
        &self,
        vm: &Vm,
        name: &Utf16FlyString,
        can_be_deleted: bool,
    ) -> ThrowCompletionOr<()> {
        // 1. Assert: envRecord does not already have a binding for name.
        debug_assert!(self.find_binding(name).is_none());

        // 2. Create a mutable binding in envRecord for name and record that it is uninitialized. If deletable is true, record that the newly created binding may be deleted by a subsequent DeleteBinding call.
        self.append_binding(
            name,
            BINDING_FLAG_MUTABLE | if can_be_deleted { BINDING_FLAG_CAN_BE_DELETED } else { 0 },
        );
        self.increment_environment_serial_number(vm);

        // 3. Return unused.
        Ok(())
    }

    // 9.1.1.1.3 CreateImmutableBinding ( name, strict ), https://tc39.es/ecma262/#sec-declarative-environment-records-createimmutablebinding-n-s
    pub fn create_immutable_binding(&self, vm: &Vm, name: &Utf16FlyString, strict: bool) -> ThrowCompletionOr<()> {
        // 1. Assert: envRecord does not already have a binding for name.
        debug_assert!(self.find_binding(name).is_none());

        // 2. Create an immutable binding in envRecord for name and record that it is uninitialized. If strict is true, record that the newly created binding is a strict binding.
        self.append_binding(name, if strict { BINDING_FLAG_STRICT } else { 0 });
        self.increment_environment_serial_number(vm);

        // 3. Return unused.
        Ok(())
    }

    // 9.1.1.1.4 InitializeBinding ( N, V ), https://tc39.es/ecma262/#sec-declarative-environment-records-initializebinding-n-v
    // 4.1.1.1.1 InitializeBinding ( N, V, hint ), https://tc39.es/proposal-explicit-resource-management/#sec-declarative-environment-records
    pub fn initialize_binding(
        &self,
        vm: &Vm,
        name: &Utf16FlyString,
        value: Value,
        hint: InitializeBindingHint,
    ) -> ThrowCompletionOr<()> {
        let index = self
            .binding_index(name)
            .expect("InitializeBinding is only performed on a binding of the environment itself");
        self.note_layout_binding_assignment(vm, index);
        self.initialize_binding_direct(vm, index, value, hint)
    }

    pub fn initialize_binding_direct(
        &self,
        vm: &Vm,
        index: usize,
        value: Value,
        hint: InitializeBindingHint,
    ) -> ThrowCompletionOr<()> {
        // 1. Assert: envRec must have an uninitialized binding for N.
        assert!(!self.binding_is_initialized(index));
        assert!(!value.is_empty());

        // 2. If hint is not normal, perform ? AddDisposableResource(envRec.[[DisposeCapability]], V, hint).
        if hint != InitializeBindingHint::Normal {
            add_disposable_resource(vm, self.dispose_capability(), value, hint, None)?;
        }

        // 3. Set the bound value for N in envRec to V.
        self.binding_values().set(index, value);

        // 5. Return unused.
        Ok(())
    }

    // 9.1.1.1.5 SetMutableBinding ( name, value, strict ), https://tc39.es/ecma262/#sec-declarative-environment-records-setmutablebinding-n-v-s
    pub fn set_mutable_binding(
        &self,
        vm: &Vm,
        name: &Utf16FlyString,
        value: Value,
        strict: bool,
    ) -> ThrowCompletionOr<()> {
        // 1. If envRecord does not have a binding for name, then
        let Some(binding) = self.find_binding(name) else {
            // a. If strict is true, throw a ReferenceError exception.
            if strict {
                return vm.throw_completion(ErrorKind::ReferenceError, ErrorType::UnknownIdentifier, &[name]);
            }

            // b. Perform ! envRecord.CreateMutableBinding(name, true).
            self.create_mutable_binding(vm, name, true)
                .expect("CreateMutableBinding cannot fail");

            // c. Perform ! envRecord.InitializeBinding(name, value).
            self.initialize_binding(vm, name, value, InitializeBindingHint::Normal)
                .expect("a normal InitializeBinding cannot fail");

            // d. Return unused.
            return Ok(());
        };

        // 2-5. (extracted into a non-standard function below)
        match binding {
            Binding::Direct(index) => self.set_mutable_binding_direct(vm, index, value, strict)?,
            // NB: An import is initialized and immutable even while its target is in the dead zone.
            Binding::Indirect(_) if strict => {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::InvalidAssignToConst, &[]);
            }
            Binding::Indirect(_) => {}
        }

        // 6. Return unused.
        Ok(())
    }

    pub fn set_mutable_binding_direct(
        &self,
        vm: &Vm,
        index: usize,
        value: Value,
        strict: bool,
    ) -> ThrowCompletionOr<()> {
        self.note_binding_assignment(vm, index);
        self.note_layout_binding_assignment(vm, index);
        let strict = strict || self.binding_is_strict(index);

        if !self.binding_is_initialized(index) {
            return vm.throw_completion(
                ErrorKind::ReferenceError,
                ErrorType::BindingNotInitialized,
                &[&self.binding_name(index)],
            );
        }

        if self.binding_is_mutable(index) {
            self.binding_values().set(index, value);
        } else if strict {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::InvalidAssignToConst, &[]);
        }

        Ok(())
    }

    // 9.1.1.1.6 GetBindingValue ( name, strict ), https://tc39.es/ecma262/#sec-declarative-environment-records-getbindingvalue-n-s
    pub fn get_binding_value(&self, vm: &Vm, name: &Utf16FlyString, strict: bool) -> ThrowCompletionOr<Value> {
        // 1. Assert: envRecord has a binding for name.
        let binding = self
            .find_binding(name)
            .expect("GetBindingValue is only performed on a binding the environment has");

        // 2-3. (extracted into a non-standard function below)
        match binding {
            Binding::Direct(index) => self.get_binding_value_direct(vm, index),
            Binding::Indirect(module) => module.get_binding_value(vm, name, strict),
        }
    }

    pub fn get_binding_value_direct(&self, vm: &Vm, index: usize) -> ThrowCompletionOr<Value> {
        // 2. If the binding for name in envRecord is an uninitialized binding, throw a ReferenceError exception.
        if !self.binding_is_initialized(index) {
            return vm.throw_completion(
                ErrorKind::ReferenceError,
                ErrorType::BindingNotInitialized,
                &[&self.binding_name(index)],
            );
        }

        // 3. Return the value currently bound to name in envRecord.
        Ok(self.binding_values().get(index))
    }

    pub fn get_initialized_binding_value_direct(&self, index: usize) -> Value {
        self.binding_values().get(index)
    }

    // 9.1.1.1.7 DeleteBinding ( name ), https://tc39.es/ecma262/#sec-declarative-environment-records-deletebinding-n
    pub fn delete_binding(&self, vm: &Vm, name: &Utf16FlyString) -> ThrowCompletionOr<bool> {
        // 1. Assert: envRecord has a binding for name.
        let binding = self
            .find_binding(name)
            .expect("DeleteBinding is only performed on a binding the environment has");

        // 2. If the binding for name in envRecord cannot be deleted, return false.
        let Binding::Direct(index) = binding else {
            return Ok(false);
        };

        if !self.binding_can_be_deleted(index) {
            return Ok(false);
        }

        // 3. Remove the binding for name from envRecord.
        // NOTE: We keep the entry in the parallel vectors to avoid disturbing indices.
        self.clear_binding(name, index);

        self.increment_environment_serial_number(vm);

        // 4. Return true.
        Ok(true)
    }

    /// This is not a method defined in the spec! Do not use this in any LibJS (or other spec related) code.
    pub fn bindings(&self) -> Vec<Utf16FlyString> {
        let mut names = Vec::with_capacity(self.binding_count());

        if let Some(shape) = self.shape.get() {
            names.extend(shape.storage.names.iter().cloned());
        }

        if let Some(rare_data) = self.rare_data() {
            for name in rare_data.storage.binding_names.borrow().iter() {
                if !name.is_empty() {
                    names.push(name.clone());
                }
            }
        }

        names
    }

    pub fn binding_is_mutable_by_name(&self, name: &Utf16FlyString) -> bool {
        match self
            .find_binding(name)
            .expect("the environment has a binding for the name")
        {
            Binding::Direct(index) => self.binding_is_mutable(index),
            Binding::Indirect(_) => false,
        }
    }

    pub fn shrink_to_fit(&self) {
        if !self.binding_values_are_inline() {
            self.binding_values().shrink_to_fit();
        }

        let Some(rare_data) = self.rare_data() else {
            return;
        };

        rare_data.storage.binding_names.borrow_mut().shrink_to_fit();
        rare_data.binding_flags.shrink_to_fit();

        self.drop_rare_data_if_empty();
    }
}

// SAFETY: The environment is whole before read_state() gets it. Its shape goes with the code that made it.
unsafe impl Snapshot for Environment {
    const KIND: &'static str = "Environment";

    fn fields(fields: &mut Vec<Field>) {
        fields.push(Field::new("[[OuterEnv]]", Wire::Reference));
        fields.push(Field::new("[[ThisBindingStatus]]", ThisBindingStatus::wire()));
        fields.push(Field::new("a direct eval can add bindings", Wire::Boolean));
    }

    fn write_state(&self, writer: &mut Writer<'_>) {
        let Self {
            outer,
            shape: _,
            header: _,
            this_binding_status,
            permanently_screwed_by_eval,
            declarative: _,
            inline_binding_capacity: _,
        } = self;
        writer.enter_field("[[OuterEnv]]");
        match outer.get() {
            Some(outer) => outer.write(writer),
            None => writer.refuse("an environment without an [[OuterEnv]]"),
        }
        ThisBindingStatus::from_raw(this_binding_status.get()).write(writer);
        writer.write_boolean(permanently_screwed_by_eval.get());
    }

    unsafe fn read_state(this: *mut Self, loader: &mut Loader<'_>) -> Result<(), Refusal> {
        // SAFETY: The caller passes a whole environment.
        let environment = unsafe { &*this };
        let outer = Gc::<Self>::read(loader)?;
        environment.outer.set(Some(outer));
        let others = &RealmLoader::of(loader).outer_environments;
        others.borrow_mut().insert(outer);
        environment
            .this_binding_status
            .set(ThisBindingStatus::read(loader)? as u8);
        environment.permanently_screwed_by_eval.set(loader.read_boolean()?);
        Ok(())
    }

    fn after_load(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        Ok(())
    }
}

/// The bindings that the code around an environment declares come first, in the order of its layout.
// SAFETY: As for an Environment.
unsafe impl Snapshot for DeclarativeEnvironment {
    const KIND: &'static str = "DeclarativeEnvironment";

    fn fields(fields: &mut Vec<Field>) {
        Environment::fields(fields);
        let value = ("value, if it is initialized", Wire::optional(Value::wire()));
        fields.push(Field::new("bindings", Wire::list(value.1.clone())));
        fields.push(Field::new(
            "bindings that were added",
            Wire::list(Wire::Record(vec![
                Field::new("name", Wire::Unsigned),
                Field::new("flags", Wire::Unsigned),
                Field::new(value.0, value.1),
            ])),
        ));
    }

    fn write_state(&self, writer: &mut Writer<'_>) {
        let Self {
            base,
            binding_values: _,
            binding_count: _,
            rare_data: _,
        } = self;
        base.write_state(writer);
        if self.dispose_capability_if_exists().is_some() {
            writer.refuse("an environment with resources to dispose of");
        }
        let value = |index| Some(self.binding_values().get(index)).filter(|value| !value.is_empty());
        let count_of_declared = self.shape_binding_count();
        writer.write_unsigned(count_of_declared as u64);
        for index in 0..count_of_declared {
            writer.enter_entry(|| Utf16View::of_fly_string(&self.binding_name(index)).to_utf8());
            value(index).write(writer);
        }
        // NB: One that was deleted has no name anymore.
        let added = (count_of_declared..self.binding_count()).filter(|&index| !self.binding_name(index).is_empty());
        writer.write_unsigned(added.clone().count() as u64);
        for index in added {
            let name = self.binding_name(index);
            writer.enter_entry(|| Utf16View::of_fly_string(&name).to_utf8());
            write_name(&name, writer);
            self.binding_flags(index).write(writer);
            value(index).write(writer);
        }
    }

    unsafe fn read_state(this: *mut Self, loader: &mut Loader<'_>) -> Result<(), Refusal> {
        // SAFETY: The caller passes a whole environment.
        let environment = unsafe { &*this };
        // SAFETY: As above.
        unsafe { Environment::read_state((&raw const environment.base).cast_mut(), loader) }?;
        let count = loader.read_count()?;
        let is_complete = count == environment.shape_binding_count();
        expect(is_complete, "an environment has more or fewer values than names")?;
        for index in 0..count {
            let value = Option::<Value>::read(loader)?;
            environment.binding_values().set(index, value.unwrap_or(Value::EMPTY));
        }
        for _ in 0..loader.read_count()? {
            let (name, flags) = (read_name(loader)?, u8::read(loader)?);
            let is_new = !name.is_empty() && environment.binding_index(&name).is_none();
            expect(is_new, "an environment has a binding twice")?;
            environment.append_binding(&name, flags);
            let value = Option::<Value>::read(loader)?;
            let index = environment.binding_count() - 1;
            environment.binding_values().set(index, value.unwrap_or(Value::EMPTY));
        }
        Ok(())
    }

    fn after_load(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        Ok(())
    }
}
