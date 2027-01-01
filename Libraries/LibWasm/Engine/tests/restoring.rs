/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Instances that get the state of those of another store, as from an embedder that saves pages to disk.

#![cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", not(windows))))]

use libwasm_engine::runtime::entity::{Entity, Handle};
use libwasm_engine::runtime::gc::ArrayElements;
use libwasm_engine::runtime::restoring::{Damage, Hierarchy, InstanceState};
use libwasm_engine::runtime::{
    ExternValue, FunctionAddress, FunctionKind, GlobalAddress, HostFunction, HostOutcome, InstanceAddress,
    MarkedValues, MemoryAddress, Store, TableAddress, TagAddress, Trap, Value,
};
use libwasm_engine::types::{
    AddressType, CompositeType, FuncType, GlobalType, HeapType, Limits, MemoryType, RefType, TableType, ValType,
};
use libwasm_engine::{Module, compile};
use std::any::Any;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

fn module(path: &str) -> Arc<Module> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let bytes = std::fs::read(directory.join(path)).expect("the fixture is there");
    Arc::new(compile(&bytes).expect("the fixture is valid"))
}

fn export(store: &Store, instance: InstanceAddress, name: &str) -> ExternValue {
    let value = store.instance(instance).export(name);
    value.unwrap_or_else(|| panic!("there is no export {name}"))
}

fn call(store: &mut Store, instance: InstanceAddress, name: &str, arguments: &[i32]) -> Result<MarkedValues, Trap> {
    let ExternValue::Function(function) = export(store, instance, name) else {
        panic!("{name} is no function");
    };
    let arguments: Vec<_> = arguments.iter().map(|&argument| Value::I32(argument)).collect();
    store.invoke(function, &arguments)
}

fn func_type(params: &[ValType], results: &[ValType]) -> FuncType {
    FuncType {
        params: params.to_vec(),
        results: results.to_vec(),
    }
}

/// Everything that instances of one store refer to, with the cells for it in another store.
struct Copier<'a> {
    from: &'a Store,
    to: Store,
    /// The identity in the other store of each type.
    type_identities: Vec<u32>,
    functions: HashMap<FunctionAddress, FunctionAddress>,
    tables: HashMap<TableAddress, TableAddress>,
    memories: HashMap<MemoryAddress, MemoryAddress>,
    globals: HashMap<GlobalAddress, GlobalAddress>,
    tags: HashMap<TagAddress, TagAddress>,
    structs: HashMap<u64, u64>,
    arrays: HashMap<u64, u64>,
    exceptions: HashMap<u64, u64>,
    /// In the order in which they were met, so that an instance comes before those it imports from.
    instances: Vec<(InstanceAddress, InstanceAddress)>,
}

/// The cell for an entity, and whether it is new.
fn cell_for<T: Entity>(cells: &mut HashMap<Handle<T>, Handle<T>>, to: &mut Store, old: Handle<T>) -> (Handle<T>, bool) {
    let count = cells.len();
    let new = *cells.entry(old).or_insert_with(|| to.allocate_unfilled());
    (new, cells.len() > count)
}

impl<'a> Copier<'a> {
    fn new(from: &'a Store, mut to: Store) -> Self {
        let types = from
            .types_as_module()
            .expect("a module can have the types of the store");
        let types = compile(&types).expect("the types of a store are a valid module");
        let type_identities = to.module_type_identities(&types);
        Self {
            from,
            to,
            type_identities,
            functions: HashMap::new(),
            tables: HashMap::new(),
            memories: HashMap::new(),
            globals: HashMap::new(),
            tags: HashMap::new(),
            structs: HashMap::new(),
            arrays: HashMap::new(),
            exceptions: HashMap::new(),
            instances: Vec::new(),
        }
    }

    fn ty(&self, ty: ValType) -> ValType {
        ty.map_type_indices(&|identity| self.type_identities[identity as usize])
    }

    fn function(&mut self, old: FunctionAddress) -> FunctionAddress {
        let (new, is_new) = cell_for(&mut self.functions, &mut self.to, old);
        if is_new && let FunctionKind::Wasm { instance, .. } = self.from.function(old).kind {
            self.instance(instance);
        }
        new
    }

    fn table(&mut self, old: TableAddress) -> TableAddress {
        let (new, is_new) = cell_for(&mut self.tables, &mut self.to, old);
        if is_new {
            let table = self.from.table(old);
            self.references(&table.elements, table.ty.element);
        }
        new
    }

    fn memory(&mut self, old: MemoryAddress) -> MemoryAddress {
        cell_for(&mut self.memories, &mut self.to, old).0
    }

    fn global(&mut self, old: GlobalAddress) -> GlobalAddress {
        let (new, is_new) = cell_for(&mut self.globals, &mut self.to, old);
        if is_new {
            let global = self.from.global(old);
            self.value(global.get(), global.ty.value);
        }
        new
    }

    fn tag(&mut self, old: TagAddress) -> TagAddress {
        cell_for(&mut self.tags, &mut self.to, old).0
    }

    fn instance(&mut self, old: InstanceAddress) -> InstanceAddress {
        if let Some(&(_, new)) = self.instances.iter().find(|(known, _)| *known == old) {
            return new;
        }
        let new = self.to.allocate_unfilled();
        self.instances.push((old, new));
        self.state_of_instance(old);
        new
    }

    fn defined_functions_of(&self, old: InstanceAddress) -> HashMap<u32, FunctionAddress> {
        let index_in_instance = |address| match self.from.function(address).kind {
            FunctionKind::Wasm { instance, index, .. } if instance == old => Some(index),
            _ => None,
        };
        let functions = self.functions.iter();
        functions
            .filter_map(|(&old, &new)| Some((index_in_instance(old)?, new)))
            .collect()
    }

    fn state_of_instance(&mut self, old: InstanceAddress) -> InstanceState {
        let instance = self.from.instance(old);
        let module = &instance.module;
        let imported_functions = &instance.functions[..module.imported_function_count as usize];
        let element_segments = instance.element_segments.iter().zip(&instance.element_storage);
        let data_segments = instance.data_segments.iter().zip(&module.data);
        InstanceState {
            module: module.clone(),
            imported_functions: imported_functions.iter().map(|&old| self.function(old)).collect(),
            defined_functions: self.defined_functions_of(old),
            tables: instance.tables.iter().map(|&old| self.table(old)).collect(),
            memories: instance.memories.iter().map(|&old| self.memory(old)).collect(),
            globals: instance.globals.iter().map(|&old| self.global(old)).collect(),
            tags: instance.tags.iter().map(|&old| self.tag(old)).collect(),
            element_segments: element_segments
                .zip(&module.elements)
                .map(|((segment, references), element)| {
                    let ty = ValType::Ref(element.ty);
                    let ValType::Ref(ty) = ty.map_type_indices(&|index| instance.type_identities[index as usize])
                    else {
                        unreachable!("the type is one of references");
                    };
                    self.references(&references[..segment.length as usize], ty)
                })
                .collect(),
            dropped_data_segments: data_segments
                .map(|(segment, data)| segment.length == 0 && !data.bytes.is_empty())
                .collect(),
        }
    }

    fn reference(&mut self, old: u64, ty: RefType) -> u64 {
        match self.from.hierarchy_of(ty) {
            _ if old == 0 => 0,
            Hierarchy::Function => {
                let old = self.from.function_from_reference(old).expect("it is not null");
                let new = self.function(old);
                self.to.function_reference(new)
            }
            Hierarchy::Exception => {
                if let Some(&new) = self.exceptions.get(&old) {
                    return new;
                }
                let new = self.to.allocate_unfilled_exception();
                self.exceptions.insert(old, new);
                let tag = self.from.exception(old).tag;
                self.tag(tag);
                let values = self.from.exception_values(old);
                for (&value, &ty) in values.iter().zip(&self.from.tag(tag).ty.params) {
                    self.value(value, ty);
                }
                new
            }
            // An i31, or a value of the host.
            Hierarchy::AnyOrExtern if old & 3 != 0 => old,
            Hierarchy::AnyOrExtern => self.object(old),
        }
    }

    fn object(&mut self, old: u64) -> u64 {
        if let Some(&new) = self.structs.get(&old).or_else(|| self.arrays.get(&old)) {
            return new;
        }
        let new_identity = self.type_identities[self.from.type_of_object(old) as usize];
        match self.from.composite_type_of_object(old) {
            CompositeType::Struct(_) => {
                let new = self.to.allocate_unfilled_struct(new_identity).expect("it fits");
                self.structs.insert(old, new);
                for (value, ty) in self.from.fields_of_struct(old) {
                    self.value(value, ty);
                }
                new
            }
            CompositeType::Array(element) => {
                let length = self.from.length_of_array(old);
                let new = self.to.allocate_unfilled_array(new_identity, length);
                let new = new.expect("it fits");
                self.arrays.insert(old, new);
                if let (ArrayElements::References(references), ValType::Ref(ty)) =
                    (self.from.elements_of_array(old), element.storage.unpacked())
                {
                    self.references(references, ty);
                }
                new
            }
            CompositeType::Func(_) => unreachable!("an object is a struct or an array"),
        }
    }

    fn references(&mut self, old: &[u64], ty: RefType) -> Vec<u64> {
        old.iter().map(|&reference| self.reference(reference, ty)).collect()
    }

    fn value(&mut self, old: Value, ty: ValType) -> Value {
        match (old, ty) {
            (Value::Ref(reference), ValType::Ref(ty)) => Value::Ref(self.reference(reference, ty)),
            _ => old,
        }
    }

    fn values(&mut self, old: impl IntoIterator<Item = (Value, ValType)>) -> Vec<Value> {
        old.into_iter().map(|(value, ty)| self.value(value, ty)).collect()
    }

    /// Restores everything but the instances.
    fn restore_entities(&mut self) -> Result<(), Damage> {
        for (old, new) in self.tags.clone() {
            let identity = self.from.tag(old).type_identity;
            self.to.restore_tag(new, self.type_identities[identity as usize])?;
        }
        for (old, new) in self.functions.clone() {
            let function = self.from.function(old);
            match &function.kind {
                FunctionKind::Wasm { .. } => {}
                FunctionKind::Host(callback) => {
                    let types = |types: &[ValType]| types.iter().map(|&ty| self.ty(ty)).collect::<Vec<_>>();
                    let ty = func_type(&types(&function.ty.params), &types(&function.ty.results));
                    self.to.restore_host_function(new, ty, callback.clone())?;
                }
            }
        }
        for (old, new) in self.memories.clone() {
            let memory = self.from.memory(old);
            let limits = Limits {
                min: memory.pages(),
                ..memory.ty.limits
            };
            self.to.restore_memory(new, MemoryType { limits })?;
            self.to.memory_mut(new).write(0, memory.bytes());
        }
        for (old, new) in self.tables.clone() {
            let table = self.from.table(old);
            let ValType::Ref(element) = self.ty(ValType::Ref(table.ty.element)) else {
                unreachable!("the type is one of references");
            };
            let limits = Limits {
                min: table.elements.len() as u64,
                ..table.ty.limits
            };
            let elements = self.references(&table.elements, table.ty.element);
            self.to.restore_table(new, TableType { element, limits }, elements)?;
        }
        for (old, new) in self.globals.clone() {
            let global = self.from.global(old);
            let value = self.value(global.get(), global.ty.value);
            let ty = GlobalType {
                value: self.ty(global.ty.value),
                ..global.ty
            };
            self.to.restore_global(new, ty, value)?;
        }
        for (old, new) in self.exceptions.clone() {
            let tag = self.from.exception(old).tag;
            let values = self.from.exception_values(old);
            let types = self.from.tag(tag).ty.params.iter().copied();
            let values = self.values(values.iter().copied().zip(types));
            self.to.restore_exception(new, self.tags[&tag], &values)?;
        }
        for (old, new) in self.structs.clone() {
            let fields = self.values(self.from.fields_of_struct(old));
            self.to.restore_struct(new, &fields)?;
        }
        for (old, new) in self.arrays.clone() {
            match (
                self.from.elements_of_array(old),
                self.from.composite_type_of_object(old),
            ) {
                (ArrayElements::References(references), CompositeType::Array(element)) => {
                    let ValType::Ref(ty) = element.storage.unpacked() else {
                        unreachable!("the type is one of references");
                    };
                    let references = self.references(references, ty);
                    self.to.restore_array(new, ArrayElements::References(&references))?;
                }
                (elements, _) => self.to.restore_array(new, elements)?,
            }
        }
        Ok(())
    }

    fn restore(mut self) -> Result<Store, Damage> {
        self.restore_entities()?;
        for (old, new) in self.instances.clone() {
            let state = self.state_of_instance(old);
            self.to.restore_instance(new, state)?;
        }

        self.tables.values().try_for_each(|&new| self.to.check_table(new))?;
        self.globals.values().try_for_each(|&new| self.to.check_global(new))?;
        self.exceptions
            .values()
            .try_for_each(|&new| self.to.check_exception(new))?;
        let mut objects = self.structs.values().chain(self.arrays.values());
        objects.try_for_each(|&new| self.to.check_object(new))?;
        for &(_, new) in &self.instances {
            self.to.check_instance(new)?;
        }
        Ok(self.to)
    }
}

/// A new store with the instance and everything that it refers to.
fn copy(from: &Store, instance: InstanceAddress) -> (Store, InstanceAddress) {
    // The identities of the types are others than in the store that they are from.
    let mut to = Store::new();
    to.allocate_tag(func_type(&[ValType::F32, ValType::F32], &[]));
    let mut copier = Copier::new(from, to);
    let instance = copier.instance(instance);
    (copier.restore().expect("the state is sound"), instance)
}

fn instantiate_every_entity(store: &mut Store) -> InstanceAddress {
    let add = store.allocate_host_function(
        func_type(&[ValType::I32], &[ValType::I32]),
        Rc::new(|_: &mut Store, arguments: &[Value]| {
            let [Value::I32(value)] = arguments else {
                panic!("the argument is an i32");
            };
            Ok(MarkedValues::without_references(&[Value::I32(value + 1000)]))
        }),
    );
    let module = module("Engine/tests/fixtures/every_entity.wasm");
    let instance = store.instantiate(module, &[ExternValue::Function(add)]);
    instance.expect("the module has its import")
}

#[test]
fn a_restored_instance_goes_on_where_the_other_was() {
    let mut before = Store::new();
    let old = instantiate_every_entity(&mut before);
    call(&mut before, old, "count", &[]).expect("it returns");
    call(&mut before, old, "change", &[]).expect("it returns");

    let (mut after, new) = copy(&before, old);
    for (store, instance) in [(&mut before, old), (&mut after, new)] {
        let mut check = |name: &str, arguments: &[i32], expected: Result<i32, Trap>| {
            let result = call(store, instance, name, arguments).map(|values| values.to_vec());
            assert_eq!(result, expected.map(|value| vec![Value::I32(value)]), "{name}");
        };
        // The start function ran once, before the first call.
        check("count", &[], Ok(8));
        check("memory_size", &[], Ok(2));
        check("load", &[8], Ok(i32::from(b'x')));
        check("load", &[65536], Ok(42));
        check("load_shared", &[7], Ok(43));
        check("call", &[0], Err(Trap::UninitializedElement));
        check("call", &[1], Ok(9));
        check("call", &[2], Ok(77));
        check("describe_node", &[], Ok(77_108_255));
        check("describe_array", &[], Ok(165_530));
        check("rethrow", &[], Ok(42));
        check("call_host", &[5], Ok(1005));

        let mut initialize = |name: &str| call(store, instance, name, &[]).map(|values| values.len());
        assert_eq!(initialize("init_kept_elements"), Ok(0));
        assert_eq!(initialize("init_kept_data"), Ok(0));
        assert_eq!(initialize("init_dropped_elements"), Err(Trap::TableOutOfBounds));
        assert_eq!(initialize("init_dropped_data"), Err(Trap::MemoryOutOfBounds));
        let mut check = |name: &str, argument: i32, expected: i32| {
            let result = call(store, instance, name, &[argument]).expect("it returns");
            assert_eq!(*result, [Value::I32(expected)], "{name}");
        };
        check("call", 0, 10);
        check("call", 1, 77);
        check("load", 100, i32::from(b'a'));

        let ExternValue::Global(constant) = export(store, instance, "constant") else {
            panic!("it is a global");
        };
        assert_eq!(store.global(constant).get(), Value::F64(1.5_f64.to_bits()));
        let ExternValue::Memory(memory) = export(store, instance, "memory") else {
            panic!("it is a memory");
        };
        assert_eq!(store.grow_memory(memory, 1), Some(2));
        assert_eq!(store.grow_memory(memory, 1), None);
        let ExternValue::Table(functions) = export(store, instance, "functions") else {
            panic!("it is a table");
        };
        assert_eq!(store.grow_table(functions, 2, 0), Some(3));
        assert_eq!(store.grow_table(functions, 1, 0), None);
    }
}

#[test]
fn a_restored_instance_calls_into_another_that_is_restored_after_it() {
    let mut before = Store::new();
    let callee = module("Tests/Fixtures/Modules/global-cross-module-callee.wasm");
    let callee = before.instantiate(callee, &[]).expect("it has no imports");
    let touch = export(&before, callee, "touch");
    let caller = module("Tests/Fixtures/Modules/global-cross-module-caller.wasm");
    let caller = before.instantiate(caller, &[touch]).expect("it has its import");

    let (mut after, caller) = copy(&before, caller);
    let result = call(&mut after, caller, "call_and_read", &[]).expect("it returns");
    assert_eq!(*result, [Value::I32(42)]);
    let touch = after.instance(caller).functions[0];
    let FunctionKind::Wasm { instance: callee, .. } = after.function(touch).kind else {
        panic!("the callee is an instance");
    };
    let result = call(&mut after, callee, "read", &[]).expect("it returns");
    assert_eq!(*result, [Value::I32(99)]);
}

#[test]
fn the_instance_of_each_fixture_module_can_be_restored() {
    let mut count = 0;
    for directory in ["Engine/tests/fixtures", "Tests/Fixtures/Modules"] {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(directory);
        for entry in std::fs::read_dir(directory).expect("the directory is there") {
            let path = entry.expect("it can be read").path();
            if path.extension().is_none_or(|extension| extension != "wasm") {
                continue;
            }
            let Ok(module) = compile(&std::fs::read(&path).expect("it can be read")) else {
                continue;
            };
            let mut before = Store::new();
            let Ok(old) = before.instantiate(Arc::new(module), &[]) else {
                continue;
            };
            let (after, new) = copy(&before, old);
            assert_eq!(after.instance(new).exports.len(), before.instance(old).exports.len());
            count += 1;
        }
    }
    assert!(count >= 20, "{count}");
}

const TO_I32: u32 = 0;
const NODE: u32 = 2;
const NUMBERS: u32 = 3;
const REFERENCES: u32 = 4;
const PAYLOAD: u32 = 5;
const UNKNOWN: u32 = 1000;

/// A store that has the types of `every_entity.wasm` and nothing else, so that their identities are their indices.
fn store_with_types() -> Store {
    let mut store = Store::new();
    store.module_type_identities(&module("Engine/tests/fixtures/every_entity.wasm"));
    store
}

fn reference_to(nullable: bool, type_identity: u32) -> RefType {
    RefType::new(nullable, HeapType::Concrete(type_identity))
}

fn limits(min: u64, max: Option<u64>) -> Limits {
    Limits {
        min,
        max,
        address_type: AddressType::I32,
        shared: false,
    }
}

fn host_function(store: &mut Store, params: &[ValType], results: &[ValType]) -> FunctionAddress {
    let callback = |_: &mut Store, _: &[Value]| Err(Trap::Host("it is not called".to_string()));
    store.allocate_host_function(func_type(params, results), Rc::new(callback))
}

#[test]
fn a_cell_tells_the_kind_of_its_entity_before_it_has_one() {
    let mut store = store_with_types();
    let tag: TagAddress = store.allocate_unfilled();
    let cell = tag.cell().cast();
    // SAFETY: The store keeps the cell for as long as it lives.
    let entities_of_cell = || unsafe {
        (
            TagAddress::from_cell(cell),
            TagAddress::from_cell_that_may_be_unfilled(cell),
            GlobalAddress::from_cell_that_may_be_unfilled(cell),
        )
    };
    assert_eq!(entities_of_cell(), (None, Some(tag), None));
    assert_eq!(store.restore_tag(tag, PAYLOAD), Ok(()));
    assert_eq!(entities_of_cell(), (Some(tag), Some(tag), None));
}

#[test]
fn an_embedder_recognizes_its_host_functions() {
    struct Constant(i32);
    impl HostFunction for Constant {
        fn call(&self, _: &mut Store, _: &[Value]) -> Result<HostOutcome, Trap> {
            let results = MarkedValues::without_references(&[Value::I32(self.0)]);
            Ok(HostOutcome::Return(results))
        }
    }

    let mut store = Store::new();
    let constant = store.allocate_host_function(func_type(&[], &[ValType::I32]), Rc::new(Constant(7)));
    let another = host_function(&mut store, &[], &[]);
    let value_of_constant = |function| {
        let FunctionKind::Host(callback) = &store.function(function).kind else {
            panic!("it is a host function");
        };
        let callback: &dyn Any = &**callback;
        callback.downcast_ref::<Constant>().map(|constant| constant.0)
    };
    assert_eq!(value_of_constant(constant), Some(7));
    assert_eq!(value_of_constant(another), None);
}

#[test]
fn restoring_refuses_a_damaged_tag_or_function() {
    let mut store = store_with_types();
    let tag = store.allocate_unfilled();
    assert!(store.restore_tag(tag, TO_I32).is_err());
    assert!(store.restore_tag(tag, NODE).is_err());
    assert!(store.restore_tag(tag, UNKNOWN).is_err());
    assert_eq!(store.restore_tag(tag, PAYLOAD), Ok(()));
    assert!(store.restore_tag(tag, PAYLOAD).is_err());

    let host = host_function(&mut store, &[], &[]);
    let FunctionKind::Host(callback) = &store.function(host).kind else {
        panic!("it is a host function");
    };
    let callback = callback.clone();
    let function = store.allocate_unfilled();
    let unknown = ValType::Ref(reference_to(true, UNKNOWN));
    for ty in [func_type(&[unknown], &[]), func_type(&[], &[unknown])] {
        assert!(store.restore_host_function(function, ty, callback.clone()).is_err());
    }
    let mut restore = || store.restore_host_function(function, func_type(&[], &[]), callback.clone());
    assert_eq!(restore(), Ok(()));
    assert!(restore().is_err());
}

#[test]
fn restoring_refuses_a_damaged_memory() {
    let mut store = Store::new();
    let memory = store.allocate_unfilled();
    for limits in [
        limits(65537, None),
        limits(1, Some(65537)),
        limits(2, Some(1)),
        Limits {
            shared: true,
            ..limits(1, None)
        },
        Limits {
            address_type: AddressType::I64,
            ..limits(u64::MAX, None)
        },
    ] {
        assert!(store.restore_memory(memory, MemoryType { limits }).is_err());
    }
    assert!(!memory.is_filled());
    let limits = limits(1, None);
    assert_eq!(store.restore_memory(memory, MemoryType { limits }), Ok(()));
    assert!(store.restore_memory(memory, MemoryType { limits }).is_err());
}

#[test]
fn restoring_refuses_a_damaged_table() {
    let mut store = store_with_types();
    let table = store.allocate_unfilled();
    let mut restore = |element, limits, elements: &[u64]| {
        let restored = store.restore_table(table, TableType { element, limits }, elements.to_vec());
        restored.map(|()| store.check_table(table))
    };
    let funcref = RefType::FUNCREF;
    assert!(restore(funcref, limits(1, None), &[0, 0]).is_err());
    assert!(restore(funcref, limits(2, Some(1)), &[0, 0]).is_err());
    assert!(restore(funcref, limits(2, Some(1 << 32)), &[0, 0]).is_err());
    for max in [None, Some(20_000_000)] {
        assert!(restore(funcref, limits(10_000_001, max), &vec![0; 10_000_001]).is_err());
    }
    let shared = Limits {
        shared: true,
        ..limits(2, None)
    };
    assert!(restore(funcref, shared, &[0, 0]).is_err());
    assert!(restore(reference_to(true, UNKNOWN), limits(2, None), &[0, 0]).is_err());
    assert_eq!(restore(funcref, limits(2, Some(2)), &[0, 0]), Ok(Ok(())));
    assert!(restore(funcref, limits(2, Some(2)), &[0, 0]).is_err());
}

#[test]
fn checking_finds_references_of_other_types() {
    let mut store = store_with_types();
    let function = host_function(&mut store, &[], &[ValType::I32]);
    let function = store.function_reference(function);
    let unfilled_function = store.allocate_unfilled();
    let unfilled_function = store.function_reference(unfilled_function);
    let node = store.allocate_unfilled_struct(NODE).expect("it fits");
    let numbers = store.allocate_unfilled_array(NUMBERS, 3).expect("it fits");
    let unfilled_exception = store.allocate_unfilled_exception();
    let i31 = 1;

    let abstract_type = |nullable, heap| RefType::new(nullable, heap);
    for (ty, reference, is_sound) in [
        (RefType::FUNCREF, 0, true),
        (RefType::FUNCREF, function, true),
        (RefType::FUNCREF, unfilled_function, false),
        (reference_to(true, TO_I32), function, true),
        (reference_to(true, TO_I32), unfilled_function, false),
        (reference_to(true, PAYLOAD), function, false),
        (abstract_type(true, HeapType::NoFunc), function, false),
        (reference_to(true, NODE), node, true),
        (reference_to(true, NODE), numbers, false),
        (reference_to(true, NODE), i31, false),
        (reference_to(false, NODE), 0, false),
        (abstract_type(true, HeapType::Struct), numbers, false),
        (abstract_type(true, HeapType::Array), numbers, true),
        (abstract_type(true, HeapType::I31), node, false),
        (abstract_type(true, HeapType::Eq), i31, true),
        (abstract_type(true, HeapType::Any), node, true),
        (RefType::EXNREF, unfilled_exception, false),
    ] {
        let table = store.allocate_unfilled();
        let table_type = TableType {
            element: ty,
            limits: limits(2, None),
        };
        let other = if ty.nullable { 0 } else { reference };
        let restored = store.restore_table(table, table_type, vec![other, reference]);
        assert_eq!(restored, Ok(()));
        assert_eq!(store.check_table(table).is_ok(), is_sound, "{ty:?} {reference:#x}");

        let global = store.allocate_unfilled();
        let global_type = GlobalType {
            value: ValType::Ref(ty),
            mutable: true,
        };
        let restored = store.restore_global(global, global_type, Value::Ref(reference));
        assert_eq!(
            restored.and_then(|()| store.check_global(global)).is_ok(),
            is_sound,
            "{ty:?} {reference:#x}"
        );
    }
    let table = store.allocate_unfilled();
    assert!(store.check_table(table).is_err());
}

#[test]
fn restoring_refuses_a_damaged_global() {
    let mut store = store_with_types();
    let global = store.allocate_unfilled();
    assert!(store.check_global(global).is_err());
    let mut restore = |value, content| {
        let ty = GlobalType { value, mutable: true };
        store.restore_global(global, ty, content)
    };
    assert!(restore(ValType::I32, Value::I64(1)).is_err());
    assert!(restore(ValType::I64, Value::Ref(0)).is_err());
    assert!(restore(ValType::FUNCREF, Value::I64(1)).is_err());
    assert!(restore(ValType::Ref(reference_to(true, UNKNOWN)), Value::Ref(0)).is_err());
    assert_eq!(restore(ValType::I32, Value::I32(1)), Ok(()));
    assert!(restore(ValType::I32, Value::I32(1)).is_err());
}

#[test]
fn restoring_refuses_a_damaged_exception() {
    let mut store = store_with_types();
    let exception = store.allocate_unfilled_exception();
    assert!(store.check_exception(exception).is_err());
    let unfilled_tag = store.allocate_unfilled();
    assert!(store.restore_exception(exception, unfilled_tag, &[]).is_err());

    let node = ValType::Ref(reference_to(true, NODE));
    let tag = store.allocate_tag(func_type(&[node, ValType::V128], &[]));
    for values in [&[][..], &[Value::Ref(0)], &[Value::Ref(0), Value::I64(1)]] {
        assert!(store.restore_exception(exception, tag, values).is_err());
    }
    let numbers = store.allocate_unfilled_array(NUMBERS, 1).expect("it fits");
    let values = [Value::Ref(numbers), Value::V128(1)];
    assert_eq!(store.restore_exception(exception, tag, &values), Ok(()));
    assert!(store.check_exception(exception).is_err());
    assert!(store.restore_exception(exception, tag, &values).is_err());
}

#[test]
fn restoring_refuses_a_damaged_struct_or_array() {
    let mut store = store_with_types();
    for identity in [TO_I32, NUMBERS, UNKNOWN] {
        assert!(store.allocate_unfilled_struct(identity).is_err());
    }
    for identity in [TO_I32, NODE, UNKNOWN] {
        assert!(store.allocate_unfilled_array(identity, 1).is_err());
    }
    assert!(store.allocate_unfilled_array(NUMBERS, u32::MAX).is_err());

    let node = store.allocate_unfilled_struct(NODE).expect("it fits");
    let numbers = store.allocate_unfilled_array(NUMBERS, 3).expect("it fits");
    let references = store.allocate_unfilled_array(REFERENCES, 2).expect("it fits");

    let sound = [Value::Ref(node), Value::I32(0x1ff), Value::V128(2), Value::Ref(0)];
    assert!(store.restore_struct(node, &sound[..3]).is_err());
    assert!(store.restore_struct(node, &[&sound[..], &sound[..1]].concat()).is_err());
    let other_type = [Value::Ref(node), Value::I64(1), Value::V128(2), Value::Ref(0)];
    assert!(store.restore_struct(node, &other_type).is_err());
    assert!(store.restore_struct(numbers, &[]).is_err());
    assert_eq!(store.restore_struct(node, &sound), Ok(()));
    assert_eq!(store.check_object(node), Ok(()));
    let fields: Vec<_> = store.fields_of_struct(node).map(|(value, _)| value).collect();
    assert_eq!(fields, [sound[0], Value::I32(0xff), sound[2], sound[3]]);
    let other_reference = [Value::Ref(numbers), sound[1], sound[2], sound[3]];
    assert_eq!(store.restore_struct(node, &other_reference), Ok(()));
    assert!(store.check_object(node).is_err());

    assert!(store.restore_array(numbers, ArrayElements::Numbers(&[1; 5])).is_err());
    assert!(
        store
            .restore_array(numbers, ArrayElements::References(&[0; 3]))
            .is_err()
    );
    assert!(
        store
            .restore_array(references, ArrayElements::Numbers(&[1; 16]))
            .is_err()
    );
    assert!(
        store
            .restore_array(references, ArrayElements::References(&[0; 3]))
            .is_err()
    );
    assert!(store.restore_array(node, ArrayElements::Numbers(&[])).is_err());
    let elements = ArrayElements::Numbers(&[1, 2, 3, 4, 5, 6]);
    assert_eq!(store.restore_array(numbers, elements), Ok(()));
    assert_eq!(store.elements_of_array(numbers), elements);
    assert_eq!(store.check_object(numbers), Ok(()));
}

/// What restoring an instance of `every_entity.wasm` comes to, and what checking it does, after `damage` has changed
/// the state.
fn restore_and_check(damage: fn(&mut Store, &mut InstanceState)) -> (Result<(), Damage>, Result<(), Damage>) {
    let mut before = Store::new();
    let old = instantiate_every_entity(&mut before);
    let mut copier = Copier::new(&before, Store::new());
    let new = copier.instance(old);
    let mut state = copier.state_of_instance(old);
    copier.restore_entities().expect("the state is sound");
    let mut after = copier.to;
    damage(&mut after, &mut state);
    (after.restore_instance(new, state), after.check_instance(new))
}

#[test]
fn restoring_refuses_an_instance_that_does_not_have_what_its_module_declares() {
    assert_eq!(restore_and_check(|_, _| {}), (Ok(()), Ok(())));
    let trapped_before_copying_data = |_: &mut Store, state: &mut InstanceState| state.dropped_data_segments[0] = false;
    assert_eq!(restore_and_check(trapped_before_copying_data), (Ok(()), Ok(())));
    let damages: &[fn(&mut Store, &mut InstanceState)] = &[
        |_, state| state.imported_functions.clear(),
        |_, state| state.tables.truncate(1),
        |_, state| state.memories.truncate(1),
        |_, state| state.globals.truncate(4),
        |_, state| state.tags.clear(),
        |_, state| state.element_segments.truncate(3),
        |_, state| state.dropped_data_segments.truncate(2),
        |_, state| state.element_segments[1].truncate(1),
        |_, state| {
            let another = state.element_segments[1][0];
            state.element_segments[1].push(another);
        },
        // The first segment is active, and the last one is declarative.
        |_, state| state.element_segments[0] = state.element_segments[1][..1].to_vec(),
        |_, state| state.element_segments[3] = state.element_segments[1][..1].to_vec(),
        |_, state| state.globals[1] = state.globals[0],
        |_, state| state.tables[1] = state.tables[0],
        |_, state| state.memories[1] = state.memories[0],
        |store, state| {
            state.defined_functions.insert(0, store.allocate_unfilled());
        },
        |store, state| {
            state.defined_functions.insert(17, store.allocate_unfilled());
        },
        |_, state| {
            let of_another_index = state.defined_functions[&2];
            state.defined_functions.insert(4, of_another_index);
        },
        |store, state| state.tables[0] = store.allocate_unfilled(),
        |store, state| state.memories[0] = store.allocate_unfilled(),
        |store, state| state.globals[0] = store.allocate_unfilled(),
        |store, state| state.tags[0] = store.allocate_unfilled(),
    ];
    for (index, &damage) in damages.iter().enumerate() {
        let (restored, checked) = restore_and_check(damage);
        assert!(restored.is_err() && checked.is_err(), "damage {index}");
    }
}

#[test]
fn checking_finds_entities_of_other_types_than_the_module_declares() {
    let damages: &[fn(&mut Store, &mut InstanceState)] = &[
        |store, state| state.imported_functions[0] = store.allocate_unfilled(),
        |store, state| state.imported_functions[0] = host_function(store, &[], &[]),
        |_, state| state.tables.swap(0, 1),
        |_, state| state.memories.swap(0, 1),
        |store, state| {
            let limits = limits(0, Some(3));
            state.memories[0] = store.allocate_memory(MemoryType { limits }).expect("there is room");
        },
        |_, state| state.globals.swap(0, 4),
        |_, state| state.globals.swap(1, 2),
        |store, state| state.tags[0] = store.allocate_tag(func_type(&[], &[])),
        |_, state| state.element_segments[1][0] = 0,
        |store, state| {
            let unfilled = store.allocate_unfilled();
            state.element_segments[1][0] = store.function_reference(unfilled);
        },
    ];
    for (index, &damage) in damages.iter().enumerate() {
        let (restored, checked) = restore_and_check(damage);
        assert!(restored.is_ok() && checked.is_err(), "damage {index}");
    }
}
