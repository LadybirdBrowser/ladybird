/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Gives entities the state that they had in another process, for an embedder that saves pages to disk. The state is
//! what the core specification keeps in the store, https://webassembly.github.io/spec/core/exec/runtime.html.
//!
//! What else a store has is the embedder's to save, or to refuse: calls that are suspended, shared memories that
//! another agent has as well, and the embedder's objects that cells keep alive (see `heap::set_host_object()`).
//!
//! Entities refer to each other in circles, so the embedder goes over all of them three times:
//!
//! 1. `allocate_unfilled*()` makes a cell for each, which others can refer to from then on.
//! 2. `restore_*()` gives each its state: first the tags, then everything else, and the instances last.
//! 3. `check_*()` finds out whether each has its state, and whether what it refers to is of the type it has to be of.
//!    For functions, memories and tags, `Handle::is_filled()` is enough. No code may run before that.
//!
//! A struct or an array that gets no state stays all zero, and passes the check if its type allows that.
//!
//! Restoring an instance is not instantiating its module: nothing is imported, no segment is copied, and the start
//! function does not run.
//!
//! The state may be damaged in any way, and then one of these functions says so. They only trust addresses and
//! references: each has to be that of a live cell of the store, and a reference has to be of the hierarchy that
//! `hierarchy_of()` tells for its type. As the collector does not follow unfilled cells, the embedder defers garbage
//! collection until the end.

use super::entity::{self, Entity, Handle};
use super::gc::{self, ArrayElements};
use super::heap::TRACE_FUNCTION;
use super::{
    ExternValue, FunctionAddress, GlobalAddress, GlobalInstance, HostCallback, InstanceAddress, MAX_TABLE_SIZE,
    MemoryAddress, MemoryInstance, Store, TableAddress, TableInstance, TagAddress, TagInstance, Value, canonical_type,
    exports_of, jit, refresh_instance_data, values_match,
};
use crate::abi::Segment;
use crate::module::{ElementMode, ImportDescription, Module};
use crate::types::{CompositeType, FuncType, GlobalType, HeapType, MemoryType, RefType, TableType, ValType};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// What an instance has besides what follows from its module.
pub struct InstanceState {
    pub module: Arc<Module>,
    pub imported_functions: Vec<FunctionAddress>,
    /// The unfilled cells of those functions of the module that something refers to, by their index. The others get
    /// cells of their own.
    pub defined_functions: HashMap<u32, FunctionAddress>,
    // Those that the module imports come first in each of these.
    pub tables: Vec<TableAddress>,
    pub memories: Vec<MemoryAddress>,
    pub globals: Vec<GlobalAddress>,
    pub tags: Vec<TagAddress>,
    /// The references of each element segment. One that is dropped has none, which includes all that are not passive.
    pub element_segments: Vec<Vec<u64>>,
    /// For each data segment, whether it is dropped. An active one is not if instantiation trapped before it was copied,
    /// and functions of the instance can be in an imported table by then.
    pub dropped_data_segments: Vec<bool>,
}

/// What the bits of a reference say depends on which of these its type is in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hierarchy {
    Function,
    /// A reference keeps its bits when it is converted between the two.
    AnyOrExtern,
    Exception,
}

/// What is wrong with a state.
pub type Damage = &'static str;

const NO_MEMORY_FOR_OBJECT: Damage = "a WebAssembly object is too large";
const UNKNOWN_TYPE: Damage = "a WebAssembly type is none of the store";
const VALUES_OF_OTHER_TYPES: Damage = "a WebAssembly entity has values of other types than it has to have";

fn check(is_sound: bool, damage: Damage) -> Result<(), Damage> {
    if is_sound { Ok(()) } else { Err(damage) }
}

fn fill<T: Entity>(address: Handle<T>, entity: T) -> Result<(), Damage> {
    check(address.fill(entity), "a WebAssembly entity has its state twice")
}

fn check_filled<T: Entity>(addresses: &[Handle<T>]) -> Result<(), Damage> {
    check(
        addresses.iter().all(|address| address.is_filled()),
        "a WebAssembly entity has no state",
    )
}

/// Whether each entity that a module defines, as opposed to imports, is another one than all others of its instance.
/// The compiler relies on that.
fn defined_ones_are_distinct<T: Entity>(addresses: &[Handle<T>], defined_count: usize) -> bool {
    let (imported, defined) = addresses.split_at(addresses.len() - defined_count);
    let mut known: HashSet<_> = imported.iter().collect();
    defined.iter().all(|address| known.insert(address))
}

impl Store {
    /// The hierarchy of a type that the store knows (see `knows_type()`).
    pub fn hierarchy_of(&self, ty: RefType) -> Hierarchy {
        match ty.heap {
            HeapType::Exn | HeapType::NoExn => Hierarchy::Exception,
            _ if self.trace_of(ValType::Ref(ty)) == TRACE_FUNCTION => Hierarchy::Function,
            _ => Hierarchy::AnyOrExtern,
        }
    }

    pub fn allocate_unfilled<T: Entity>(&mut self) -> Handle<T> {
        entity::allocate_unfilled(&self.heap)
    }

    pub fn allocate_unfilled_exception(&mut self) -> u64 {
        gc::allocate_unfilled_exception(&self.heap)
    }

    /// A struct whose fields are all zero.
    pub fn allocate_unfilled_struct(&mut self, type_identity: u32) -> Result<u64, Damage> {
        let Some(CompositeType::Struct(_)) = self.type_with_identity(type_identity).map(|ty| &ty.composite) else {
            return Err("the type of a WebAssembly struct is none of structs");
        };
        let object = self.allocate_struct(type_identity, &[]);
        check(object != 0, NO_MEMORY_FOR_OBJECT)?;
        Ok(object)
    }

    /// An array whose elements are all zero.
    pub fn allocate_unfilled_array(&mut self, type_identity: u32, length: u32) -> Result<u64, Damage> {
        let Some(CompositeType::Array(_)) = self.type_with_identity(type_identity).map(|ty| &ty.composite) else {
            return Err("the type of a WebAssembly array is none of arrays");
        };
        let array = self.allocate_filled_array(type_identity, Value::I64(0), length);
        check(array != 0, NO_MEMORY_FOR_OBJECT)?;
        Ok(array)
    }

    pub fn restore_tag(&mut self, address: TagAddress, type_identity: u32) -> Result<(), Damage> {
        let ty = self.type_with_identity(type_identity).and_then(|ty| ty.as_func());
        let Some(ty) = ty.filter(|ty| ty.results.is_empty()).cloned() else {
            return Err("the type of a WebAssembly tag is none of functions without results");
        };
        fill(address, TagInstance { ty, type_identity })
    }

    pub fn restore_host_function(
        &mut self,
        address: FunctionAddress,
        ty: FuncType,
        callback: HostCallback,
    ) -> Result<(), Damage> {
        let mut types = ty.params.iter().chain(&ty.results);
        check(types.all(|&ty| self.knows_type(ty)), UNKNOWN_TYPE)?;
        let mut function = self.host_function(ty, callback);
        function.header.host = address.as_ptr().cast_const().cast();
        fill(address, function)
    }

    /// Restores a memory of the minimum size that the type says. It is all zero, for the embedder to write to.
    /// No other agent has it, even if it is shared.
    pub fn restore_memory(&mut self, address: MemoryAddress, ty: MemoryType) -> Result<(), Damage> {
        let is_valid = crate::validator::check_memory_type(&ty).is_ok();
        check(is_valid, "the limits of a WebAssembly memory are out of bounds")?;
        let Some(memory) = MemoryInstance::new(ty, &self.heap) else {
            return Err("there is no room for a WebAssembly memory");
        };
        let size = memory.size();
        fill(address, memory)?;
        self.heap.did_allocate_external_memory_without_collecting(size);
        Ok(())
    }

    /// Restores a table of the minimum size that the type says.
    pub fn restore_table(&mut self, address: TableAddress, ty: TableType, elements: Vec<u64>) -> Result<(), Damage> {
        check(self.knows_type(ValType::Ref(ty.element)), UNKNOWN_TYPE)?;
        let (size, limits) = (elements.len() as u64, &ty.limits);
        let is_valid = crate::validator::check_table_limits(limits).is_ok() && !limits.shared;
        check(
            is_valid && size == limits.min && size <= MAX_TABLE_SIZE,
            "the limits of a WebAssembly table are not those of its elements",
        )?;
        let table = TableInstance::new(ty, elements, self.trace_of(ValType::Ref(ty.element)));
        let size = table.external_memory_size();
        fill(address, table)?;
        self.heap.did_allocate_external_memory_without_collecting(size);
        Ok(())
    }

    pub fn restore_global(&mut self, address: GlobalAddress, ty: GlobalType, value: Value) -> Result<(), Damage> {
        check(self.knows_type(ty.value), UNKNOWN_TYPE)?;
        check(value.matches(ty.value), VALUES_OF_OTHER_TYPES)?;
        let mut global = GlobalInstance {
            value: [0; 2],
            ty,
            trace: self.trace_of(ty.value),
        };
        global.set(value);
        fill(address, global)
    }

    pub fn restore_exception(&mut self, exception: u64, tag: TagAddress, values: &[Value]) -> Result<(), Damage> {
        check_filled(&[tag])?;
        check(values_match(values, &self.tag(tag).ty.params), VALUES_OF_OTHER_TYPES)?;
        // SAFETY: The reference is that of a live exception, which has neither a tag nor a payload if it is unfilled.
        unsafe {
            check(
                !gc::is_filled_exception(exception),
                "a WebAssembly exception has its state twice",
            )?;
            let payload = Value::operand_slots_of(values);
            gc::fill_exception(exception as *mut u8, tag, &payload, &self.traces_of_payload(tag));
        }
        Ok(())
    }

    pub fn restore_struct(&mut self, object: u64, values: &[Value]) -> Result<(), Damage> {
        let is_struct = matches!(self.composite_type_of_object(object), CompositeType::Struct(_));
        check(is_struct, VALUES_OF_OTHER_TYPES)?;
        let fields = self.fields_of_struct(object);
        let have_types_of_fields =
            values.len() == fields.len() && values.iter().zip(fields).all(|(value, (_, ty))| value.matches(ty));
        check(have_types_of_fields, VALUES_OF_OTHER_TYPES)?;
        // SAFETY: The struct is live, and has as many fields as there are values.
        unsafe { gc::set_fields(object, self.rtt(self.type_of_object(object)), values) };
        Ok(())
    }

    pub fn restore_array(&mut self, array: u64, elements: ArrayElements<'_>) -> Result<(), Damage> {
        let is_array = matches!(self.composite_type_of_object(array), CompositeType::Array(_));
        check(
            is_array && self.set_elements_of_array(array, elements),
            VALUES_OF_OTHER_TYPES,
        )
    }

    /// Restores an instance and the functions that its module defines. It may import functions that are unfilled still,
    /// as those of another instance.
    pub fn restore_instance(&mut self, address: InstanceAddress, state: InstanceState) -> Result<(), Damage> {
        let InstanceState {
            module,
            imported_functions,
            mut defined_functions,
            tables,
            memories,
            globals,
            tags,
            element_segments,
            dropped_data_segments,
        } = state;
        let has_elements_of_module = |(segment, element): (&Vec<u64>, &crate::module::Element)| {
            segment.is_empty() || segment.len() == element.items.len() && matches!(element.mode, ElementMode::Passive)
        };
        let function_indices = module.imported_function_count..module.total_function_count();
        check(
            imported_functions.len() == module.imported_function_count as usize
                && defined_functions.keys().all(|index| function_indices.contains(index))
                && tables.len() == module.table_space.len()
                && memories.len() == module.memory_space.len()
                && globals.len() == module.global_space.len()
                && tags.len() == module.tag_space.len()
                && dropped_data_segments.len() == module.data.len()
                && element_segments.len() == module.elements.len()
                && element_segments
                    .iter()
                    .zip(&module.elements)
                    .all(has_elements_of_module),
            "a WebAssembly instance does not have what its module declares",
        )?;
        check(
            defined_ones_are_distinct(&tables, module.tables.len())
                && defined_ones_are_distinct(&memories, module.memories.len())
                && defined_ones_are_distinct(&globals, module.globals.len())
                && defined_ones_are_distinct(&tags, module.tags.len()),
            "a WebAssembly instance has one entity in place of two",
        )?;
        check_filled(&tables)?;
        check_filled(&memories)?;
        check_filled(&globals)?;
        check_filled(&tags)?;

        let type_identities = self.module_type_identities_of(&module);
        let mut instance = self.instance_without_entities(&module, &type_identities);
        instance.functions = imported_functions;
        for (offset, index) in function_indices.enumerate() {
            let function = self.defined_function(&module, offset, address, &type_identities);
            let cell = match defined_functions.remove(&index) {
                Some(cell) => {
                    fill(cell, function)?;
                    cell
                }
                None => entity::allocate(&self.heap, function),
            };
            instance.functions.push(cell);
        }
        instance.tables = tables;
        instance.memories = memories;
        instance.globals = globals;
        instance.tags = tags;
        instance.exports = exports_of(&instance);
        refresh_instance_data(&mut instance);

        instance.element_traces = self.traces_of_element_segments(&module, &type_identities);
        instance.element_storage = element_segments;
        let element_segments = instance.element_storage.iter();
        instance.element_segments = element_segments
            .map(|references| Segment {
                contents: references.as_ptr().cast(),
                length: references.len() as u64,
            })
            .collect();
        for (segment, is_dropped) in instance.data_segments.iter_mut().zip(dropped_data_segments) {
            if is_dropped {
                segment.length = 0;
            }
        }
        instance.data.element_segments = instance.element_segments.as_ptr();
        instance.data.data_segments = instance.data_segments.as_ptr();
        fill(address, instance)
    }

    /// Whether a value of the kind and the hierarchy of the type is of the type itself, and can be used.
    fn is_of_type(&self, value: Value, ty: ValType) -> bool {
        let (Value::Ref(reference), ValType::Ref(ty)) = (value, ty) else {
            return value.matches(ty);
        };
        if reference == 0 {
            return ty.nullable;
        }
        let is_filled = match self.hierarchy_of(ty) {
            Hierarchy::Function => self
                .function_from_reference(reference)
                .is_some_and(|function| function.is_filled()),
            // SAFETY: A reference of the hierarchy is that of a live exception.
            Hierarchy::Exception => unsafe { gc::is_filled_exception(reference) },
            Hierarchy::AnyOrExtern => true,
        };
        is_filled && self.reference_matches(reference, ty.heap)
    }

    fn check_references(&self, references: &[u64], ty: RefType) -> Result<(), Damage> {
        let mut references = references.iter().map(|&reference| Value::Ref(reference));
        check(
            references.all(|reference| self.is_of_type(reference, ValType::Ref(ty))),
            VALUES_OF_OTHER_TYPES,
        )
    }

    pub fn check_table(&self, address: TableAddress) -> Result<(), Damage> {
        check_filled(&[address])?;
        let table = self.table(address);
        self.check_references(&table.elements, table.ty.element)
    }

    pub fn check_global(&self, address: GlobalAddress) -> Result<(), Damage> {
        check_filled(&[address])?;
        let global = self.global(address);
        check(self.is_of_type(global.get(), global.ty.value), VALUES_OF_OTHER_TYPES)
    }

    pub fn check_exception(&self, exception: u64) -> Result<(), Damage> {
        // SAFETY: The reference is that of a live exception.
        let is_filled = unsafe { gc::is_filled_exception(exception) };
        check(is_filled, "a WebAssembly exception has no state")?;
        let types = &self.tag(self.exception(exception).tag).ty.params;
        let values = self.exception_values(exception);
        let mut values = values.iter().zip(types);
        check(
            values.all(|(&value, &ty)| self.is_of_type(value, ty)),
            VALUES_OF_OTHER_TYPES,
        )
    }

    /// Checks a struct or an array.
    pub fn check_object(&self, object: u64) -> Result<(), Damage> {
        match self.composite_type_of_object(object) {
            CompositeType::Struct(_) => {
                let mut fields = self.fields_of_struct(object);
                check(
                    fields.all(|(value, ty)| self.is_of_type(value, ty)),
                    VALUES_OF_OTHER_TYPES,
                )
            }
            CompositeType::Array(element) => match (self.elements_of_array(object), element.storage.unpacked()) {
                (ArrayElements::References(references), ValType::Ref(ty)) => self.check_references(references, ty),
                _ => Ok(()),
            },
            CompositeType::Func(_) => unreachable!("an object is a struct or an array"),
        }
    }

    pub fn check_instance(&mut self, address: InstanceAddress) -> Result<(), Damage> {
        check_filled(&[address])?;
        // SAFETY: The instance is live, and nothing below changes it.
        let instance = unsafe { address.get() };
        check_filled(&instance.functions)?;
        let (module, type_identities) = (&instance.module, &instance.type_identities);
        let functions = instance.functions.iter().zip(&module.function_space);
        let tables = instance.tables.iter().zip(&module.table_space);
        let memories = instance.memories.iter().zip(&module.memory_space);
        let globals = instance.globals.iter().zip(&module.global_space);
        let tags = instance.tags.iter().zip(&module.tag_space);
        let mut entities = functions
            .map(|(&address, &ty)| (ExternValue::Function(address), ImportDescription::Function(ty)))
            .chain(tables.map(|(&address, &ty)| (ExternValue::Table(address), ImportDescription::Table(ty))))
            .chain(memories.map(|(&address, &ty)| (ExternValue::Memory(address), ImportDescription::Memory(ty))))
            .chain(globals.map(|(&address, &ty)| (ExternValue::Global(address), ImportDescription::Global(ty))))
            .chain(tags.map(|(&address, &ty)| (ExternValue::Tag(address), ImportDescription::Tag(ty))));
        check(
            entities.all(|(entity, declaration)| self.is_of_declared_type(&entity, &declaration, type_identities)),
            "a WebAssembly instance has an entity of another type than its module declares",
        )?;
        for (references, element) in instance.element_storage.iter().zip(&module.elements) {
            let ValType::Ref(ty) = canonical_type(ValType::Ref(element.ty), type_identities) else {
                unreachable!("the elements of a segment are references");
            };
            self.check_references(references, ty)?;
        }
        jit::instantiated(self, address);
        Ok(())
    }
}
