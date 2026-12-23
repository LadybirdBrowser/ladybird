/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The runtime class of each host class table.
//!
//! The process derives a class for a table the first time a VM sees it, and all VMs share it. The class extends the class of the table's parent, or
//! the root class of its kind for a table without a parent of its kind, so that Class::is_subclass_of() follows the
//! chain of tables. Its name is the table's, and its internal methods come from the table's hooks.

use libjs_abi::direct_getter::DirectIndexedGetter;
use libjs_abi::host_member::HostMember;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, OnceLock};

use crate::embedding::host::host_array::{HostArray, derive_host_array_class};
use crate::embedding::host::host_function::{HostFunction, derive_host_function_class};
use crate::embedding::host::host_module::{HostModule, derive_host_module_class};
use crate::embedding::host::host_object::{HostObject, derive_host_object_class};
use crate::gc::class::{Class, GcCell};
use crate::gc::heap::RuntimeClassAllocator;
use crate::interpreter::vm::Vm;
use crate::layout::host_class::{
    JS_HOST_CLASS_ARRAY, JS_HOST_CLASS_FUNCTION, JS_HOST_CLASS_MODULE, JS_HOST_CLASS_OBJECT, JSHostClass,
};

/// The members that the embedder registered, by the address of their native functions.
struct HostMembersByNative {
    /// The address of the list the embedder registered.
    list: usize,
    /// The members and the addresses of their native functions, in the order of those addresses.
    by_native: Box<[(usize, &'static HostMember)]>,
}

/// OPTIMIZATION: A snapshot for the JIT looks up each native function that it records, most of which are no member, so
///               the lookup is a binary search rather than a walk of the list. The process sorts the list once, for all
///               its VMs.
static HOST_MEMBERS_BY_NATIVE: OnceLock<HostMembersByNative> = OnceLock::new();

/// What the VM derived for a host class table.
#[derive(Clone, Copy)]
pub struct RegisteredHostClass {
    class: &'static Class,
    /// The allocator of the table's cells, which the first of them creates. A table that only ever is the parent of
    /// others has none.
    allocator: Option<RuntimeClassAllocator>,
}

/// The number of bits of the index of an entry of the allocator cache of a HostClassRegistry.
const ALLOCATOR_CACHE_INDEX_BITS: u32 = 6;

/// A host class table whose runtime class and allocator a HostClassRegistry has in its allocator cache, by its
/// address.
#[derive(Clone, Copy)]
struct CachedAllocator {
    identity: usize,
    class: &'static Class,
    allocator: RuntimeClassAllocator,
}

/// The classes of a VM, by the address of their JSHostClass.
pub struct HostClassRegistry {
    classes: HashMap<usize, RegisteredHostClass, foldhash::fast::RandomState>,
    direct_indexed_getter: Option<&'static DirectIndexedGetter>,
    /// The members of the host interfaces that have entries, by the address of their native functions, in the order of
    /// those addresses.
    host_members: &'static [(usize, &'static HostMember)],
    /// OPTIMIZATION: Each host object, such as each new wrapper of a DOM object, needs the runtime class and the
    ///               allocator of its table, which this direct-mapped cache gives without hashing the address of the
    ///               table and probing the map. It is boxed, so that the Vm stays within VM_SIZE.
    allocator_cache: Box<[Option<CachedAllocator>; 1 << ALLOCATOR_CACHE_INDEX_BITS]>,
}

impl Default for HostClassRegistry {
    fn default() -> Self {
        Self {
            classes: HashMap::default(),
            direct_indexed_getter: None,
            host_members: &[],
            allocator_cache: Box::new([None; 1 << ALLOCATOR_CACHE_INDEX_BITS]),
        }
    }
}

impl HostClassRegistry {
    /// The embedder registers the layout before the VM runs script.
    pub fn set_direct_indexed_getter(&mut self, getter: &'static DirectIndexedGetter) {
        assert!(self.direct_indexed_getter.is_none() && !getter.classes.is_empty());
        for &class in getter.classes {
            // SAFETY: The classes of a DirectIndexedGetter are the addresses of static host class tables.
            let table = unsafe { &*(class as usize as *const JSHostClass) };
            assert!(
                table.kind == JS_HOST_CLASS_OBJECT,
                "a direct indexed getter reads host objects"
            );
            let hooks = table.host_object_hooks();
            assert!(
                hooks.get_prototype_of.is_none() && hooks.get.is_none() && hooks.has_property.is_none(),
                "compiled code walks the stored prototype chain of a direct indexed getter's receiver"
            );
        }
        self.direct_indexed_getter = Some(getter);
    }

    pub(crate) fn direct_indexed_getter(&self) -> Option<&'static DirectIndexedGetter> {
        self.direct_indexed_getter
    }

    /// The embedder registers the members with entries before the VM runs script. Every VM of the process registers the
    /// same list.
    pub fn set_host_members(&mut self, members: &'static [&'static HostMember]) {
        assert!(self.host_members.is_empty());
        let registered = HOST_MEMBERS_BY_NATIVE.get_or_init(|| {
            let mut by_native: Vec<_> = members
                .iter()
                .map(|&member| (member.native().address() as usize, member))
                .collect();
            by_native.sort_unstable_by_key(|&(native, _)| native);
            assert!(
                by_native.windows(2).all(|pair| pair[0].0 != pair[1].0),
                "each member has its own native"
            );
            HostMembersByNative {
                list: members.as_ptr() as usize,
                by_native: by_native.into_boxed_slice(),
            }
        });
        assert_eq!(
            registered.list,
            members.as_ptr() as usize,
            "every VM registers the same members"
        );
        self.host_members = &registered.by_native;
    }

    /// The member whose native function is `native`, if it has an entry.
    pub fn host_member(&self, native: *const ()) -> Option<&'static HostMember> {
        let index = self
            .host_members
            .binary_search_by_key(&(native as usize), |&(address, _)| address)
            .ok()?;
        Some(self.host_members[index].1)
    }

    fn allocator_cache_index(identity: usize) -> usize {
        ((identity as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - ALLOCATOR_CACHE_INDEX_BITS)) as usize
    }

    fn cached_allocator(&self, identity: usize) -> Option<(&'static Class, RuntimeClassAllocator)> {
        let entry = self.allocator_cache[Self::allocator_cache_index(identity)]?;
        (entry.identity == identity).then_some((entry.class, entry.allocator))
    }

    fn cache_allocator(&mut self, identity: usize, class: &'static Class, allocator: RuntimeClassAllocator) {
        self.allocator_cache[Self::allocator_cache_index(identity)] = Some(CachedAllocator {
            identity,
            class,
            allocator,
        });
    }
}

/// The classes derived for host class tables so far, by the address of their JSHostClass. A class lives as long as the
/// process, and a cell may outlive the VM that allocated it in a block that another VM reuses, so each table must have
/// one class in all VMs.
static DERIVED_CLASSES: LazyLock<Mutex<HashMap<usize, &'static Class, foldhash::fast::RandomState>>> =
    LazyLock::new(Mutex::default);

fn root_class_of_kind(kind: u8) -> &'static Class {
    match kind {
        JS_HOST_CLASS_OBJECT => HostObject::CLASS,
        JS_HOST_CLASS_FUNCTION => HostFunction::CLASS,
        JS_HOST_CLASS_ARRAY => HostArray::CLASS,
        JS_HOST_CLASS_MODULE => HostModule::CLASS,
        kind => panic!("{kind} is not a kind of host class"),
    }
}

fn derive_class_of_kind(table: &'static JSHostClass, parent: &'static Class) -> &'static Class {
    match table.kind {
        JS_HOST_CLASS_OBJECT => derive_host_object_class(table, parent),
        JS_HOST_CLASS_FUNCTION => derive_host_function_class(table, parent),
        JS_HOST_CLASS_ARRAY => derive_host_array_class(table, parent),
        JS_HOST_CLASS_MODULE => derive_host_module_class(table, parent),
        kind => panic!("{kind} is not a kind of host class"),
    }
}

/// The runtime class of `table`.
pub fn runtime_class_of_host_class(vm: &Vm, table: &'static JSHostClass) -> &'static Class {
    let registered = vm.host_classes().borrow().classes.get(&table.identity()).copied();
    if let Some(registered) = registered {
        return registered.class;
    }

    table.validate(table.kind);
    let parent = match table.parent_class() {
        Some(parent) if parent.kind == table.kind => runtime_class_of_host_class(vm, parent),
        _ => root_class_of_kind(table.kind),
    };
    let class = *DERIVED_CLASSES
        .lock()
        .expect("deriving a class does not panic")
        .entry(table.identity())
        .or_insert_with(|| derive_class_of_kind(table, parent));
    vm.host_classes()
        .borrow_mut()
        .classes
        .insert(table.identity(), RegisteredHostClass { class, allocator: None });
    class
}

/// The runtime class of `table`, which must be of `kind`, and the allocator its cells come from: the one that all
/// the host classes of the kind share. Their cells have one layout, that of the root class of the kind, and each cell
/// keeps its class, so no cell can be taken for one with another layout. The class extends the root class of the kind
/// and has cells of its size, which Heap::shared_runtime_class_allocator() asserts once, when it creates the allocator,
/// so that allocations from the allocator do not need to check it again.
pub fn runtime_class_and_allocator_of_host_class(
    vm: &Vm,
    table: &'static JSHostClass,
    kind: u8,
) -> (&'static Class, RuntimeClassAllocator) {
    assert!(
        table.kind == kind,
        "the host class {} is of kind {}, not {kind}",
        table.class_name(),
        table.kind
    );
    let identity = table.identity();
    if let Some(cached) = vm.host_classes().borrow().cached_allocator(identity) {
        return cached;
    }

    let registered = vm.host_classes().borrow().classes.get(&identity).copied();
    let (class, allocator) = if let Some(RegisteredHostClass {
        class,
        allocator: Some(allocator),
    }) = registered
    {
        (class, allocator)
    } else {
        let class = runtime_class_of_host_class(vm, table);
        let allocator = vm
            .heap()
            .shared_runtime_class_allocator(root_class_of_kind(kind), class);
        vm.host_classes()
            .borrow_mut()
            .classes
            .get_mut(&identity)
            .expect("the class was registered above")
            .allocator = Some(allocator);
        (class, allocator)
    };
    vm.host_classes()
        .borrow_mut()
        .cache_allocator(identity, class, allocator);
    (class, allocator)
}
